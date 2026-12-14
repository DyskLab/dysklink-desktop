<p align="center">
  <img src="docs/icon.png" width="88" alt="DyskLink">
</p>

<h1 align="center">DyskLink for Windows and Linux</h1>

<p align="center">Connects your PC and Android phone over local Wi-Fi or USB, with no cloud and no account.</p>

<p align="center">
  <a href="https://github.com/DyskLab/dysklink-desktop/releases/latest"><img src="https://img.shields.io/github/v/release/DyskLab/dysklink-desktop?include_prereleases" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/DyskLab/dysklink-desktop" alt="MIT License"></a>
  <a href="https://dysklab.fanny.dev"><img src="https://img.shields.io/badge/part%20of-DyskLab-2DD4A7" alt="Part of DyskLab"></a>
  <a href="https://buymeacoffee.com/fannydevz"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-support-FFDD00?logo=buymeacoffee&logoColor=000" alt="Buy Me a Coffee"></a>
</p>

![DyskLink on a PC with a phone paired](docs/screenshots/window.png)

DyskLink shares the clipboard and files between your PC and your phone, and rings the phone when you can't find it.
It's a small native app with no runtime to install.

**This is the Windows and Linux app. The phone app is [DyskLink for Android](https://github.com/DyskLab/dysklink-android).**
You need both. Macs use [DyskLink for Mac](https://github.com/DyskLab/dysklink-mac).

> **Version 2 is a rewrite in Rust, published first as a pre-release.** It passes its automated tests but has not yet
> been tried on a real Windows or Linux computer. The latest full release is version 1. Please report problems in
> [Issues](https://github.com/DyskLab/dysklink-desktop/issues).

## Download
Get the installer for your system from [Releases](https://github.com/DyskLab/dysklink-desktop/releases/latest). You need:

- Windows 10 or 11 (64-bit), or a 64-bit Linux desktop (glibc 2.35 or later, Wayland or X11).
- [DyskLink for Android](https://github.com/DyskLab/dysklink-android/releases/latest) 1.5.0 or later on the phone
  (Android 8 or later).
- The phone and the PC on the same network.

| System | Download | How |
| --- | --- | --- |
| Windows | `DyskLink-windows-x64.msi` | Run it. No administrator rights are needed. |
| Debian, Ubuntu | `DyskLink-linux-amd64.deb` | `sudo apt install ./DyskLink-linux-amd64.deb` |
| Fedora, openSUSE | `DyskLink-linux-x86_64.rpm` | `sudo dnf install ./DyskLink-linux-x86_64.rpm` (or `sudo zypper install`) |
| Other Linux | `DyskLink-linux-x64.tar.gz` | Unpack it and run `DyskLink/dysklink`. |

Then open DyskLink for Android on the same network, choose the PC, and type the 6-digit code the PC shows. After
that, they connect by themselves.

To update, install the new version over the old one. Version 2 installs over version 1 and keeps its pairings and
settings, so phones paired before don't need the code again.

## What it does
- Pair a phone with a 6-digit code.
- Clipboard both ways (text). Text copied on the PC goes to paired phones, unless you turn that off.
- Send files both ways, with a history: choose them, or drop them on the window. Files from phones are saved in
  Downloads/DyskLink.
- Phone notifications and calls as notifications on the PC, from phones that share them.
- Ring the phone from the PC, even on silent. When the phone rings the PC, it beeps for up to 30 seconds.
- The phone's battery level in the window.
- Messages, Contacts, Gallery, and Files tabs for each phone: read and send SMS through the phone, search its
  contacts by name or number, save photos and videos, and browse its storage to download files (read-only). The
  phone shares each one only once you turn it on under Phone data for PC in DyskLink there.
- Screen and Camera tabs: see the phone's screen and tap, swipe, and type on it, or see its camera. The phone asks
  every time before it shares either.
- Control this PC from the phone: the touchpad and keyboard, the presentation and media remotes, the Stream Deck's
  shortcuts, and Scan and Voice typing. Turn it off with "Phones can control this PC". On Wayland the desktop asks
  once before a phone may use the pointer and keyboard; on Linux, install `playerctl` for the media remote.
- Commands: save command lines on a phone's Overview, and let that phone run them with a tap. Each phone is off until
  you turn on "Let <phone> run commands"; a command runs as you, for at most a minute.
- Game keys on the phone's screen: in the Screen tab, Game keys maps keyboard keys and the mouse to fingers on the
  phone (taps, joysticks, skill aim, swipes, combos, and aiming with the mouse), with a profile per game. Profiles
  use the Mac's format, so they import and export both ways. On Wayland, aim by dragging with the right button held.
- This PC's screen on the phone: turn on "Let phones see this screen" (off until you do), then open PC screen in
  DyskLink on the phone. It can pick the display, and tap and type while "Phones can control this PC" is on. A
  notice and a banner with Stop show while it's viewed. On Wayland the desktop's screen sharing portal asks you
  once to allow it, and GStreamer with its PipeWire plugin turns the stream into pictures (the window shows the
  install command when they're missing); the first request from the phone only starts the question, so ask again
  after allowing it.
- This PC's sound on the phone: turn on "Let phones hear this PC" (off until you do), then open Sound in DyskLink on
  the phone. What plays on this PC plays on the phone, one phone at a time, with a notice and a banner with Stop. On
  Linux it needs `parec` (PulseAudio) or `pw-record` (PipeWire); the app shows the install command when both are missing.
- Tools: Tools in the sidebar has a Pomodoro (its countdown is in the tray), water with a daily goal and reminders
  between two hours, a Todo list, and a quick note, kept in the data folder as version 1 kept them. Phones see them
  and change them from DyskLink, as with a Mac.
- Terminal: let a phone open a shell on this PC with "Let <phone> open a terminal" (off until you turn it on).
  It runs as you: PowerShell on Windows, your login shell on Linux. "End" closes every open terminal.
- Document scans from the phone go to Documents/DyskLink/Scans, and a PDF opens.
- Sync with other computers (off until you turn it on): Macs and other PCs with DyskLink on the same network show
  up in the list. Pair once by typing the code the other one shows; then copied text and pictures go both ways, and
  you can send files and ring each other. Neither computer can control the other.
- Authenticator: 2FA codes (TOTP) from an `otpauth://` link, a secret key, a QR code in a picture or on the clipboard, or a Google Authenticator export. Codes are kept encrypted, with the key in Windows Credential Manager or the Linux Secret Service (the window says what to install when it's missing). "Sync authenticator codes" is off until you turn it on, and then shares codes with your other paired devices that turned it on; any of them can remove a lost device, which then deletes its codes. Backups are password-protected `.dysklink-2fa` files.
- USB: plug the phone in with USB debugging on, and it uses the cable instead of Wi-Fi (through `adb reverse`).
  DyskLink uses the adb it finds (Android SDK, your system's package, or PATH), or downloads Google's platform tools
  once, at your click.
- A tray icon: closing the window keeps DyskLink reachable. Start at login, in the tray.
- When phones can't reach the PC because of the firewall or a Public network, DyskLink says what to change.
- Clipboard history, a launcher, window tidying with saved layouts, a small island with the Pomodoro and the music,
  keyboard lock, and "Stay active".
- PC care: clear caches and old downloads, find duplicate files, and manage what starts at login. Files go to the
  Recycle Bin or Trash, after you confirm.
- The phone as a second display: on Linux through the desktop (GNOME 46+, KDE Plasma 6.1+, or an X11 virtual output);
  on Windows with the Virtual Display Driver (experimental, off by default, installed from the app as administrator).
- A tray menu whose parts you choose in Settings.
- A daily check for a newer version. Download opens the installer for your system; nothing installs by itself.

## Windows notes
- **SmartScreen:** the installer isn't signed by a known publisher, so Windows may warn about it. Choose
  **More info > Run anyway**.
- **Firewall:** allow DyskLink through Windows Firewall on private networks, or phones can't find the PC. DyskLink
  points to the setting, and tells you when the network is set to Public.
- **USB:** some phones need the maker's USB driver (the Google USB Driver for Pixel phones) before adb sees them.

## Linux notes
- **Tray icon:** works on KDE, Ubuntu, XFCE, and other desktops with StatusNotifierItem. Plain GNOME needs the
  [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/). Without a tray,
  closing the window quits DyskLink.
- **Firewall:** if firewalld or ufw is on, allow TCP port 47821 and mDNS (UDP 5353). DyskLink shows the command.
- **USB:** adb needs udev rules to see phones: install `android-sdk-platform-tools-common` (Debian, Ubuntu) or
  `android-udev-rules` (Arch, Fedora), add yourself to the `plugdev` group, and log in again.
- **Drag and drop:** works on X11. On Wayland, use Send files for now.
- **No OpenGL:** if the window stays blank, run `SLINT_BACKEND=winit-software dysklink`.

## Privacy
- Everything goes straight between your devices on the local network. There is no cloud, no account, and no
  DyskLink server.
- DyskLink only reaches the internet to check GitHub for a newer version, once a day, and to download Android's
  platform tools from Google when you click Download Android tools. To turn the update check off, add
  `update.auto=false` to `settings.properties` in DyskLink's data folder.
- Devices pair with a 6-digit code shown on the PC and typed on the phone, checked with a password-authenticated key
  exchange (CPace), and then talk over TLS with a certificate on each side.

## Build from source
You need [Rust](https://rustup.rs) (stable). On Linux, also `libfontconfig1-dev`, `libxkbcommon-dev`, and
`libasound2-dev` (Debian, Ubuntu) or `fontconfig-devel`, `libxkbcommon-devel`, and `alsa-lib-devel` (Fedora).

```bash
git clone https://github.com/DyskLab/dysklink-desktop.git
cd dysklink-desktop
cargo run                                  # on a Mac, also set DYSKLINK_PORT=47831 next to DyskLink for Mac
cargo test
cargo build --release                      # target/release/dysklink
cargo run -- --snapshot shots              # PNGs of the window; DYSKLINK_SNAPSHOT_APPEARANCE=light or dark
cargo run --no-default-features -- --headless   # no window: the protocol only, logging to the terminal
```

`scripts/interop-test.sh` runs the phone side, the Kotlin `core/` of
[dysklink-android](https://github.com/DyskLab/dysklink-android), against this app over real TLS. It needs a
dysklink-android checkout next to this one (or `DYSKLINK_ANDROID_DIR`) and JDK 17.
`scripts/mac-sync-test.sh` (on a Mac) runs a debug build of
[DyskLink for Mac](https://github.com/DyskLab/dysklink-mac) in its test mode and syncs this app with it: pairing,
text and pictures both ways, a file, and ringing. It needs a dysklink-mac checkout next to this one (or
`DYSKLINK_MAC_DIR`).

GitHub Actions (`.github/workflows/desktop.yml`) runs the tests on Windows and Ubuntu, then builds the installers:
the MSI with [WiX](https://wixtoolset.org) 4 from `packaging/windows/dysklink.wxs`, and the Linux packages with
`cargo deb` and `cargo generate-rpm` from the metadata in `Cargo.toml`. They are uploaded as workflow artifacts and
published by hand as releases here.

The code is in `src/`: the protocol (`proto.rs`, `frames.rs`), pairing (`cpace.rs`, `pairing.rs`), TLS and
connections (`net.rs`, `identity.rs`), the hub that serves phones (`hub.rs`, `transfers.rs`), and the window and
tray (`app.rs`, `ui/app.slint`). All apps speak the protocol in
[docs/PROTOCOL.md](https://github.com/DyskLab/dysklink-mac/blob/main/docs/PROTOCOL.md).

## Support
DyskLink is free and open source under the [MIT License](LICENSE). If it helps you, you can
[buy me a coffee](https://buymeacoffee.com/fannydevz).

## Part of DyskLab
DyskLink is part of [DyskLab](https://dysklab.fanny.dev), alongside
[DyskFlow](https://github.com/DyskLab/dyskflow), [DyskFiles](https://github.com/DyskLab/dyskfiles), and
[DyskFocus](https://github.com/DyskLab/dyskfocus).
