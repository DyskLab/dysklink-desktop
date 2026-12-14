package id.phonelink.android.core

import java.io.File
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.random.Random
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import org.junit.Assume.assumeTrue

/**
 * The phone side (this Kotlin core, JSSE TLS) against the Rust build of DyskLink for Windows and Linux, running
 * headless. Copied into dysklink-android's core tests and run by scripts/interop-test.sh in dysklink-desktop; skipped
 * anywhere else. The PC shows the code 123456 (debug build, DYSKLINK_TEST_CODE).
 */
class RustPcInteropTest {
    private val port = System.getenv("DYSKLINK_RS_PORT")?.toIntOrNull()
    private val downloads = System.getenv("DYSKLINK_RS_DOWNLOADS")?.let(::File)
    private val sentFile = System.getenv("DYSKLINK_RS_SENT_FILE")?.let(::File)
    private val scans = System.getenv("DYSKLINK_RS_SCANS")?.let(::File)

    private class Client(port: Int, dir: File = Files.createTempDirectory("dysk-rs").toFile(), caps: List<String>? = listOf("bin1"), paired: Boolean = false) {
        val identity = LocalIdentity.loadOrCreate(dir)
        val connection = PeerConnection.connect(identity.sslContext(), "127.0.0.1", port)
        val inbox = LinkedBlockingQueue<Envelope>()
        val history = CopyOnWriteArrayList<Envelope>()

        init {
            thread(isDaemon = true) {
                runCatching {
                    connection.readLoop {
                        history.add(it)
                        inbox.put(it)
                    }
                }
            }
            connection.send(Envelope(MessageType.HELLO, hello = Hello("Tes", "android", "JVM", PhoneLinkProtocol.VERSION, paired, "1.6.1", caps)))
        }

        fun await(type: String, seconds: Long = 10, where: (Envelope) -> Boolean = { true }): Envelope? {
            history.firstOrNull { it.type == type && where(it) }?.let { found -> inbox.removeIf { it === found }; return found }
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
            while (true) {
                val left = deadline - System.nanoTime()
                if (left <= 0) return null
                val message = inbox.poll(left, TimeUnit.NANOSECONDS) ?: return null
                if (message.type == type && where(message)) return message
            }
        }

        fun pair(code: String = "123456"): Envelope? {
            val typer = Pake.Typer()
            connection.send(Envelope(MessageType.PAIR_REQUEST, pake = typer.request))
            assertTrue(typer.received(await(MessageType.PAIR_PAKE)?.pake), "PC did not send its CPace share")
            val answer = assertNotNull(typer.answer(code, Pake.channel(identity.deviceId, connection.peerId)))
            connection.send(Envelope(MessageType.PAIR_ACCEPT, pake = answer))
            val reply = listOf(MessageType.PAIR_ACCEPT, MessageType.PAIR_REJECT).firstNotNullOfOrNull { type ->
                history.firstOrNull { it.type == type }
            } ?: run {
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
                var found: Envelope? = null
                while (found == null && System.nanoTime() < deadline) {
                    found = inbox.poll(200, TimeUnit.MILLISECONDS)?.takeIf { it.type == MessageType.PAIR_ACCEPT || it.type == MessageType.PAIR_REJECT }
                }
                found
            }
            if (reply?.type == MessageType.PAIR_ACCEPT) assertTrue(typer.confirms(reply.pake), "PC's confirmation didn't match")
            return reply
        }

        fun sendFile(id: String, name: String, data: ByteArray, sha256: String = sha256Hex(data), kind: String? = null) {
            connection.send(Envelope(MessageType.FILE_OFFER, file = FileMessage(id, name = name, size = data.size.toLong(), kind = kind)))
            data.toList().chunked(100_000).forEach { part ->
                connection.send(Envelope(MessageType.FILE_CHUNK, file = FileMessage(id), raw = part.toByteArray()))
            }
            connection.send(Envelope(MessageType.FILE_DONE, file = FileMessage(id, sha256 = sha256)))
        }
    }

    @Test
    fun aPhonePairsAndSharesWithTheRustPc() {
        assumeTrue(port != null)
        val dir = Files.createTempDirectory("dysk-rs-phone").toFile()
        val client = Client(port!!, dir, caps = listOf("bin1", PhoneLinkProtocol.CAP_PC_SMS, PhoneLinkProtocol.CAP_PC_CONTACTS, PhoneLinkProtocol.CAP_PC_GAMEKEYS))
        val hello = assertNotNull(client.await(MessageType.HELLO)?.hello, "No hello from the PC")
        assertTrue(PhoneLinkProtocol.CAP_PC_SMS in hello.caps.orEmpty(), "The PC should list pc-sms: ${hello.caps}")
        assertTrue(PhoneLinkProtocol.CAP_PC_CONTACTS in hello.caps.orEmpty(), "The PC should list pc-contacts: ${hello.caps}")
        for (cap in listOf(PhoneLinkProtocol.CAP_PC_DECK, PhoneLinkProtocol.CAP_PC_KEYS, PhoneLinkProtocol.CAP_PC_TYPE, PhoneLinkProtocol.CAP_PC_COMMANDS, PhoneLinkProtocol.CAP_PC_SCAN, PhoneLinkProtocol.CAP_PC_TERMINAL)) {
            assertTrue(cap in hello.caps.orEmpty(), "The PC should list $cap: ${hello.caps}")
        }
        assertTrue(hello.platform in setOf("windows", "linux"), hello.platform)
        assertEquals(PhoneLinkProtocol.VERSION, hello.protocolVersion)
        assertFalse(hello.paired)
        assertTrue(BinaryFrames.supports(hello))

        // Nothing passes before pairing.
        client.sendFile("asing", "asing.txt", "tidak boleh masuk".toByteArray())
        client.connection.send(Envelope(MessageType.CLIPBOARD, text = "dari-perangkat-asing", key = "x"))
        client.connection.send(Envelope(MessageType.INPUT, input = InputEvent("text", text = "tidak boleh mengetik")))
        client.connection.send(Envelope(MessageType.MEDIA, media = "mute"))
        client.connection.send(Envelope(MessageType.MACSCREEN_START))
        client.connection.send(Envelope(MessageType.AUDIO_LISTEN))
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("todo.add", text = "dari asing")))
        client.connection.send(Envelope(MessageType.COMMAND_RUN, commandId = "apa-saja"))
        assertNull(client.await(MessageType.COMMAND_RESULT, seconds = 1), "A command answered an unknown device")
        assertNull(client.await(MessageType.MACSCREEN_STARTED, seconds = 0), "An unknown device saw the PC's screen")
        assertNull(client.await(MessageType.AUDIO_STARTED, seconds = 0), "An unknown device heard the PC")
        assertNull(client.await(MessageType.AUDIO_STOPPED, seconds = 0), "An unknown device got an answer about the PC's sound")
        assertNull(client.await(MessageType.NOTCH_STATE, seconds = 0), "An unknown device got the PC's tools")
        client.connection.send(Envelope(MessageType.TERMINAL_OPEN, terminal = TerminalMessage("asing", cols = 80, rows = 24)))
        assertNull(client.await(MessageType.TERMINAL_OPENED, seconds = 1), "A terminal opened for an unknown device")
        assertNull(client.await(MessageType.FILE_RESULT, seconds = 2), "File accepted from an unknown device")
        assertNull(client.await(MessageType.CLIPBOARD_ACK, seconds = 1), "Clipboard taken from an unknown device")
        assertTrue(downloads!!.listFiles().orEmpty().none { it.name == "asing.txt" })

        val accept = assertNotNull(client.pair(), "No answer to pairing")
        assertEquals(MessageType.PAIR_ACCEPT, accept.type, "Pairing refused: ${accept.error}")
        val info = assertNotNull(client.await(MessageType.INFO)?.info, "No info after pairing")
        assertEquals(true, info.inputTrusted, "The PC should say it takes input (DYSKLINK_TEST_PHONE_DATA)")

        // SMS and contacts the PC asks for once the phone is ready (DYSKLINK_TEST_PHONE_DATA). Before the phone says it
        // shares them, its answers are dropped.
        assertNotNull(client.await(MessageType.SMS_LIST), "The PC didn't ask for SMS")
        client.connection.send(Envelope(MessageType.SMS_MESSAGES, sms = listOf(SmsItem(99, 9, "+6281299", "tidak boleh", 9, false)), more = false))
        // Notifications and calls, once the phone says it shares them. Silent ones (old or updated) don't pop up.
        client.connection.send(Envelope(MessageType.NOTIFICATION_POSTED, notification = NotificationItem("n0", "Sebelum", "tidak tampil", time = 1)))
        client.connection.send(Envelope(MessageType.FEATURES, features = listOf("notifications", "calls", "sms", "contacts", "gallery", "files", "screentime")))
        // Screen time is asked for once it's shared; the report back gets a media button press from the PC.
        assertNotNull(client.await(MessageType.USAGE_LIST), "The PC didn't ask for screen time")
        client.connection.send(Envelope(MessageType.USAGE, usage = UsageReport(0, 12 * 60_000L, listOf(UsageApp("a.b", "Peta", 12 * 60_000L)), 3)))
        assertEquals("play_pause", client.await(MessageType.MEDIA)?.media)
        client.connection.send(Envelope(MessageType.SMS_MESSAGES, sms = listOf(
            SmsItem(1, 7, "+62 812-3456-7890", "pagi", 1000, false),
            SmsItem(2, 7, "081234567890", "siang", 3000, true),
        ), more = true))
        client.connection.send(Envelope(MessageType.SMS_MESSAGES, sms = listOf(SmsItem(3, 8, "BANK", "kode 1234", 2000, false)), more = false))
        assertNotNull(client.await(MessageType.CONTACTS_LIST), "The PC didn't ask for contacts")
        client.connection.send(Envelope(MessageType.CONTACTS, contacts = listOf(ContactItem("c1", "Budi Santoso", listOf("0812 3456 7890"))), more = true))
        client.connection.send(Envelope(MessageType.CONTACTS, contacts = listOf(ContactItem("c2", "Ani", listOf("+62 813 1111"))), more = false))
        val send = assertNotNull(client.await(MessageType.SMS_SEND)?.smsSend, "The PC didn't send an SMS")
        assertEquals("081234567890", send.address)
        assertEquals("halo dari pc", send.body)
        client.connection.send(Envelope(MessageType.SMS_RESULT, smsResult = SmsResult(send.id, true, null)))
        client.connection.send(Envelope(MessageType.SMS_NEW, sms = listOf(SmsItem(4, 7, "+6281234567890", "masuk baru", 4000, false))))

        // The gallery: two pages of the first request, then the original of the newest item as a file of kind gallery.
        assertTrue(hello.caps.orEmpty().containsAll(listOf(PhoneLinkProtocol.CAP_PC_GALLERY, PhoneLinkProtocol.CAP_PC_FILES)), "${hello.caps}")
        assertEquals(0, assertNotNull(client.await(MessageType.GALLERY_LIST), "The PC didn't ask for the gallery").offset)
        client.connection.send(Envelope(MessageType.GALLERY, gallery = listOf(GalleryItem(11, "IMG_11.jpg", 5000, 3)), offset = 0, more = true))
        client.connection.send(Envelope(MessageType.GALLERY, gallery = listOf(GalleryItem(10, "VID_10.mp4", 4000, 9, video = true, durationMs = 61_000)), offset = 0, more = false, galleryEnd = true))
        assertEquals(11L, assertNotNull(client.await(MessageType.GALLERY_GET), "The PC didn't ask for an original").galleryId)
        val photo = Random.nextBytes(50_000)
        client.sendFile("g11", "IMG_11.jpg", photo, kind = "gallery")
        assertEquals(true, client.await(MessageType.FILE_RESULT) { it.file?.id == "g11" }?.file?.ok)
        assertContentEquals(photo, File(downloads, "IMG_11.jpg").readBytes())

        // Storage: the top folder, then one file from it.
        val list = assertNotNull(client.await(MessageType.FS_LIST), "The PC didn't open the phone's storage")
        assertEquals("", list.path)
        assertEquals(false, list.hidden)
        client.connection.send(Envelope(MessageType.FS_LISTING, path = "Elsewhere", entries = listOf(FsEntry("bukan", false, 1, 1))))
        client.connection.send(Envelope(MessageType.FS_LISTING, path = "", entries = listOf(FsEntry("DCIM", true, 0, 1), FsEntry("Download", true, 0, 2)), more = false))
        assertEquals("Download/catatan.txt", assertNotNull(client.await(MessageType.FS_GET), "The PC didn't ask for a file").path)
        client.sendFile("fs1", "catatan.txt", "isi catatan".toByteArray())
        assertEquals(true, client.await(MessageType.FILE_RESULT) { it.file?.id == "fs1" }?.file?.ok)
        assertEquals("isi catatan", File(downloads, "catatan.txt").readText())

        // The screen as JPEG frames. A frame without format "jpeg" is dropped; the PC taps, presses Back, types,
        // and stops after the first picture. A power key isn't sent, and the tap is kept inside the screen.
        assertTrue(hello.caps.orEmpty().containsAll(listOf(PhoneLinkProtocol.CAP_PC_SCREEN, PhoneLinkProtocol.CAP_PC_CAMERA)), "${hello.caps}")
        assertNotNull(client.await(MessageType.SCREEN_REQUEST), "The PC didn't ask for the screen")
        client.connection.send(Envelope(MessageType.SCREEN_STARTED, screen = ScreenInfo(720, 1600), format = "jpeg"))
        val picture = java.io.ByteArrayOutputStream().also { out ->
            javax.imageio.ImageIO.write(java.awt.image.BufferedImage(72, 160, java.awt.image.BufferedImage.TYPE_INT_RGB), "jpg", out)
        }.toByteArray()
        client.connection.send(Envelope(MessageType.SCREEN_FRAME, raw = Random.nextBytes(500)))
        client.connection.send(Envelope(MessageType.SCREEN_FRAME, format = "jpeg", raw = picture))
        val down = assertNotNull(client.await(MessageType.CONTROL) { it.control?.kind == "down" }?.control, "No tap from the PC")
        assertEquals(0.25f, down.x)
        assertEquals(1f, down.y)
        assertNotNull(client.await(MessageType.CONTROL) { it.control?.kind == "up" })
        assertEquals("back", client.await(MessageType.CONTROL) { it.control?.kind == "key" }?.control?.key)
        assertEquals("halo", client.await(MessageType.CONTROL) { it.control?.kind == "text" }?.control?.text)
        // Game keys: fingers by number, to a phone that lists pc-gamekeys, from a PC that lists it too.
        assertTrue(PhoneLinkProtocol.CAP_PC_GAMEKEYS in hello.caps.orEmpty(), "${hello.caps}")
        assertTrue(PcRules.allowsControl(hello.platform, hello.caps, "tdown"))
        val finger = assertNotNull(client.await(MessageType.CONTROL) { it.control?.kind == "tdown" }?.control, "No finger from the PC")
        assertEquals("0", finger.key)
        assertEquals(0.3f, finger.x)
        assertEquals(0.35f, client.await(MessageType.CONTROL) { it.control?.kind == "tmove" }?.control?.x)
        assertEquals("0", client.await(MessageType.CONTROL) { it.control?.kind == "tup" }?.control?.key)
        assertNotNull(client.await(MessageType.SCREEN_STOP), "The PC didn't stop the screen")
        assertTrue(client.history.none { it.type == MessageType.CONTROL && it.control?.key == "power" })
        assertTrue(client.history.none { it.type == MessageType.CONTROL && it.control?.key == "x" })

        // A camera answering in H.264 (no format) is a phone app that doesn't know PCs: the PC stops it.
        assertNotNull(client.await(MessageType.CAMERA_REQUEST), "The PC didn't ask for the camera")
        client.connection.send(Envelope(MessageType.CAMERA_STARTED, screen = ScreenInfo(1280, 720), text = "back", rotation = 90))
        assertNotNull(client.await(MessageType.CAMERA_STOP), "The PC took H.264 from the camera")
        client.connection.send(Envelope(MessageType.NOTIFICATION_POSTED, notification = NotificationItem("n1", "WhatsApp", "Budi", "Halo", time = 2)))
        client.connection.send(Envelope(MessageType.NOTIFICATION_POSTED, notification = NotificationItem("n2", "Lama", "senyap", time = 3, silent = true)))
        client.connection.send(Envelope(MessageType.CALL, call = CallEvent("ringing", "0812", 4)))

        // The touchpad, keyboard, deck, and media remote. Unknown media actions are dropped.
        client.connection.send(Envelope(MessageType.INPUT, input = InputEvent("move", dx = 3.5f, dy = -2f)))
        client.connection.send(Envelope(MessageType.INPUT, input = InputEvent("click", button = "right")))
        client.connection.send(Envelope(MessageType.INPUT, input = InputEvent("text", text = "ketik ✓")))
        client.connection.send(Envelope(MessageType.INPUT, input = InputEvent("key", key = "return")))
        client.connection.send(Envelope(MessageType.INPUT, input = InputEvent("shortcut", key = "cmd+shift+4")))
        client.connection.send(Envelope(MessageType.MEDIA, media = "bogus"))
        client.connection.send(Envelope(MessageType.MEDIA, media = "next"))

        // Commands: the list goes out empty at pairing, then with the command once the phone is allowed (the test hook
        // allows it when the phone is ready). Only listed IDs run.
        val listed = assertNotNull(client.await(MessageType.COMMANDS_LIST) { !it.commands.isNullOrEmpty() }?.commands, "No commands for an allowed phone")
        assertEquals(listOf("Halo"), listed.map { it.name })
        client.connection.send(Envelope(MessageType.COMMAND_RUN, commandId = listed[0].id))
        val ran = assertNotNull(client.await(MessageType.COMMAND_RESULT) { it.commandResult?.id == listed[0].id }?.commandResult, "No command result")
        assertEquals(0, ran.exitCode, ran.output)
        assertTrue("halo-perintah" in ran.output, ran.output)
        client.connection.send(Envelope(MessageType.COMMAND_RUN, commandId = "tidak-ada"))
        assertEquals(-1, client.await(MessageType.COMMAND_RESULT) { it.commandResult?.id == "tidak-ada" }?.commandResult?.exitCode)

        // A terminal: a shell on a pseudo terminal, typed into as a terminal does (Return is CR), ending with its code.
        fun type(text: String) = client.connection.send(Envelope(MessageType.TERMINAL_INPUT,
            terminal = TerminalMessage("t1", data = java.util.Base64.getEncoder().encodeToString(text.toByteArray()))))
        client.connection.send(Envelope(MessageType.TERMINAL_OPEN, terminal = TerminalMessage("t1", cols = 100, rows = 30)))
        val opened = assertNotNull(client.await(MessageType.TERMINAL_OPENED, seconds = 15) { it.terminal?.id == "t1" || it.type == MessageType.TERMINAL_CLOSED }, "No terminal")
        client.connection.send(Envelope(MessageType.TERMINAL_RESIZE, terminal = TerminalMessage("t1", cols = 120, rows = 40)))
        assertNull(opened.terminal?.error)
        type("echo halo-$((40+2))-terminal\r")
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(15)
        fun printed() = client.history.filter { it.type == MessageType.TERMINAL_OUTPUT && it.terminal?.id == "t1" }
            .joinToString("") { String(java.util.Base64.getDecoder().decode(it.terminal?.data.orEmpty())) }
        while ("halo-42-terminal" !in printed() && System.nanoTime() < deadline) Thread.sleep(100)
        assertTrue("halo-42-terminal" in printed(), "The shell didn't answer: ${printed().takeLast(300)}")
        type("exit 7\r")
        val ended = assertNotNull(client.await(MessageType.TERMINAL_CLOSED, seconds = 15) { it.terminal?.id == "t1" }?.terminal, "The terminal didn't end")
        assertEquals(7, ended.exitCode, ended.error)

        // A document scan goes to the scans folder, not Downloads.
        val scan = Random.nextBytes(5_000)
        client.sendFile("s1", "Scan 1.pdf", scan, kind = "scan")
        assertEquals(true, client.await(MessageType.FILE_RESULT) { it.file?.id == "s1" }?.file?.ok)
        assertContentEquals(scan, File(scans, "Scan 1.pdf").readBytes())
        assertFalse(File(downloads, "Scan 1.pdf").exists())

        // This PC's own screen (pc-screen-out): JPEG pictures of the display asked for, taps mapped onto its pixels.
        assertTrue(PhoneLinkProtocol.CAP_PC_SCREEN_OUT in hello.caps.orEmpty(), "${hello.caps}")
        assertTrue(PcRules.allows(hello.platform, hello.caps, MessageType.MACSCREEN_FRAME))
        client.connection.send(Envelope(MessageType.MACSCREEN_START, text = "extend"))
        assertNotNull(client.await(MessageType.MACSCREEN_STOPPED) { it.error != null }, "An extra display wasn't refused")
        client.connection.send(Envelope(MessageType.MACSCREEN_START))
        val started = assertNotNull(client.await(MessageType.MACSCREEN_STARTED), "The PC didn't show its screen")
        assertEquals("jpeg", started.format)
        val displays = assertNotNull(started.displays)
        assertEquals(2, displays.size)
        val main = displays.first { it.main }
        assertEquals(main.id, started.displayId)
        assertEquals(ScreenInfo(1280, 720), started.screen)
        val frame = assertNotNull(client.await(MessageType.MACSCREEN_FRAME), "No picture of the PC's screen")
        val image = javax.imageio.ImageIO.read(assertNotNull(JpegFrames.pictureOf(frame), "Not a JPEG frame").inputStream())
        assertEquals(1280 to 720, image.width to image.height)
        client.connection.send(Envelope(MessageType.MACSCREEN_POINTER, control = ControlEvent("click", 0.5f, 0.5f)))
        client.connection.send(Envelope(MessageType.MACSCREEN_POINTER, control = ControlEvent("swipe", 0.5f, 0.5f)))
        client.connection.send(Envelope(MessageType.MACSCREEN_SYNC))
        val other = displays.first { !it.main }
        client.connection.send(Envelope(MessageType.MACSCREEN_START, displayId = other.id))
        val switched = assertNotNull(client.await(MessageType.MACSCREEN_STARTED) { it.displayId == other.id }, "The PC didn't switch displays")
        assertEquals(ScreenInfo(800, 600), switched.screen)
        client.connection.send(Envelope(MessageType.MACSCREEN_POINTER, control = ControlEvent("right", 0f, 1f)))
        client.connection.send(Envelope(MessageType.MACSCREEN_STOP))
        assertNotNull(client.await(MessageType.MACSCREEN_STOPPED) { it.error == null }, "The PC didn't stop its screen")

        // This PC's sound (pc-sound-out): 48 kHz stereo, 40 ms chunks, binary to a bin1 phone.
        assertTrue(PhoneLinkProtocol.CAP_PC_SOUND_OUT in hello.caps.orEmpty(), "${hello.caps}")
        client.connection.send(Envelope(MessageType.AUDIO_LISTEN))
        val heard = assertNotNull(client.await(MessageType.AUDIO_STARTED), "The PC didn't send its sound")
        assertEquals(48_000, heard.audioRate)
        assertEquals(2, heard.audioChannels)
        val chunk = assertNotNull(client.await(MessageType.AUDIO_FRAME), "No sound from the PC")
        assertEquals(7_680, chunk.payload()?.size)
        client.connection.send(Envelope(MessageType.AUDIO_STOP))
        assertNotNull(client.await(MessageType.AUDIO_STOPPED) { it.error == null }, "The PC didn't stop its sound")

        // The notch tools (pc-notch): the state comes after pairing, and every change from the phone comes back.
        assertTrue(PhoneLinkProtocol.CAP_PC_NOTCH in hello.caps.orEmpty(), "${hello.caps}")
        val tools = assertNotNull(client.await(MessageType.NOTCH_STATE)?.notch, "No notch.state after pairing")
        assertTrue(tools.todos.isEmpty(), "A task from before pairing was kept: ${tools.todos}")
        assertEquals(2000, tools.water.goalMl)
        assertEquals("focus", tools.focus.phase)
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("todo.add", text = "Beli susu\nbaris dua")))
        val added = assertNotNull(client.await(MessageType.NOTCH_STATE) { it.notch?.todos?.isNotEmpty() == true }?.notch, "The task didn't come back")
        assertEquals(listOf("Beli susu"), added.todos.map { it.title })
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("todo.toggle", id = added.todos[0].id)))
        assertNotNull(client.await(MessageType.NOTCH_STATE) { it.notch?.todos?.firstOrNull()?.done == true }, "The task wasn't done")
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("water.drink")))
        assertNotNull(client.await(MessageType.NOTCH_STATE) { it.notch?.water?.totalMl == 250 }, "The glass wasn't counted")
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("focus.toggle")))
        val focus = assertNotNull(client.await(MessageType.NOTCH_STATE) { it.notch?.focus?.running == true }?.notch?.focus, "The Pomodoro didn't start")
        assertEquals(25 * 60_000L, focus.lengthMs)
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("note.set", text = "Catatan ✓")))
        val noted = assertNotNull(client.await(MessageType.NOTCH_STATE) { it.notch?.note != null }?.notch, "The note didn't come back")
        assertEquals("Catatan ✓", noted.note)
        assertNotNull(noted.noteTime)
        client.connection.send(Envelope(MessageType.NOTCH_ACTION, notchAction = NotchAction("focus.reset")))
        assertNotNull(client.await(MessageType.NOTCH_STATE) { it.notch?.note != null && it.notch?.focus?.running == false }, "The Pomodoro didn't reset")

        // Ping.
        client.connection.send(Envelope(MessageType.PING))
        assertNotNull(client.await(MessageType.PONG))

        // Clipboard to the PC, with a receipt.
        client.connection.send(Envelope(MessageType.CLIPBOARD, text = "halo dari hp ✓", key = "k1"))
        val ack = assertNotNull(client.await(MessageType.CLIPBOARD_ACK) { it.key == "k1" })
        assertNull(ack.error)

        // A file to the PC, in binary chunks.
        val data = Random.nextBytes(300_000)
        client.sendFile("f1", "../foto.bin", data)
        val result = assertNotNull(client.await(MessageType.FILE_RESULT) { it.file?.id == "f1" })
        assertEquals(true, result.file?.ok, result.file?.error)
        assertContentEquals(data, File(downloads, "foto.bin").readBytes())

        // A damaged one is refused and not kept.
        client.sendFile("f2", "rusak.bin", Random.nextBytes(1000), sha256 = "00".repeat(32))
        assertEquals(false, client.await(MessageType.FILE_RESULT) { it.file?.id == "f2" }?.file?.ok)
        assertFalse(File(downloads, "rusak.bin").exists())

        // The PC sends its clipboard and a file once the phone is paired and connected (DYSKLINK_TEST_SEND_FILE).
        assertEquals("dari-pc-rust", client.await(MessageType.CLIPBOARD)?.text)
        val offer = assertNotNull(client.await(MessageType.FILE_OFFER), "No file from the PC").file!!
        assertEquals(sentFile!!.name, offer.name)
        // The PC sent it right after pairing, so its chunks may have gone by already: read them from the history.
        val done = assertNotNull(client.await(MessageType.FILE_DONE) { it.file?.id == offer.id }, "File from the PC stopped")
        val received = java.io.ByteArrayOutputStream()
        client.history.filter { it.type == MessageType.FILE_CHUNK && it.file?.id == offer.id }.forEach { chunk ->
            assertNotNull(chunk.raw, "A bin1 phone should get binary chunks")
            received.write(chunk.payload()!!)
        }
        assertEquals(sha256Hex(received.toByteArray()), done.file?.sha256)
        assertContentEquals(sentFile.readBytes(), received.toByteArray())
        client.connection.send(Envelope(MessageType.FILE_RESULT, file = FileMessage(offer.id, ok = true)))
        client.connection.close()

        // Coming back: the PC still knows this phone, with no code.
        val again = Client(port, dir, paired = true)
        assertEquals(true, again.await(MessageType.HELLO)?.hello?.paired)
        assertNotNull(again.await(MessageType.INFO))
        val kept = assertNotNull(again.await(MessageType.NOTCH_STATE)?.notch, "No notch.state on reconnecting")
        assertEquals(listOf("Beli susu"), kept.todos.map { it.title })
        assertEquals(250, kept.water.totalMl)
        again.connection.send(Envelope(MessageType.CLIPBOARD, text = "lagi", key = "k2"))
        assertNull(assertNotNull(again.await(MessageType.CLIPBOARD_ACK) { it.key == "k2" }).error)
        again.connection.close()
    }

    @Test
    fun aWrongCodeIsRefused() {
        assumeTrue(port != null)
        val client = Client(port!!)
        assertNotNull(client.await(MessageType.HELLO))
        val reply = assertNotNull(client.pair("000000"))
        assertEquals(MessageType.PAIR_REJECT, reply.type)
        assertEquals(Pairing.WRONG_CODE, reply.error)
        client.connection.send(Envelope(MessageType.PAIR_REJECT))
        client.connection.close()
    }

    @Test
    fun aPhoneWithoutBinaryFramesGetsJson() {
        assumeTrue(port != null)
        val client = Client(port!!, caps = null)
        val hello = assertNotNull(client.await(MessageType.HELLO)).hello!!
        assertTrue(BinaryFrames.supports(hello))
        client.connection.close()
    }
}
