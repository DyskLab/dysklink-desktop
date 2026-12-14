#!/bin/bash
# Tests the Rust build against dysklink-android's Kotlin core (the phone side) over real TLS on this machine.
# The PC runs headless with its own port and folders, shows the code 123456, and sends a file to the phone once paired.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# dysklink-android: next to this repository (as in the workspace), or DYSKLINK_ANDROID_DIR.
ANDROID_DIR="${DYSKLINK_ANDROID_DIR:-}"
if [ -z "$ANDROID_DIR" ]; then
    for candidate in "$ROOT/../android" "$ROOT/../dysklink-android"; do
        [ -x "$candidate/gradlew" ] && ANDROID_DIR="$(cd "$candidate" && pwd)" && break
    done
fi
if [ ! -x "${ANDROID_DIR:-/nonexistent}/gradlew" ]; then
    echo "Can't find dysklink-android. Clone it next to this repository or set DYSKLINK_ANDROID_DIR." >&2
    exit 2
fi
TEST_DIR="$ANDROID_DIR/core/src/test/kotlin/id/phonelink/android/core"
TEST_FILE="$TEST_DIR/RustPcInteropTest.kt"
if [ -e "$TEST_FILE" ]; then
    echo "$TEST_FILE already exists; remove it first." >&2
    exit 2
fi

WORK="$(mktemp -d)"
PORT=47998
LOG="$WORK/pc.log"
mkdir -p "$WORK/data" "$WORK/downloads"
head -c 200000 /dev/urandom > "$WORK/dari-pc.bin"
cleanup() {
    [ -n "${PC_PID:-}" ] && kill "$PC_PID" 2>/dev/null && wait "$PC_PID" 2>/dev/null
    rm -f "$TEST_FILE"
    [ -n "${KEEP_LOG:-}" ] && cp "$LOG" "$KEEP_LOG"
    rm -rf "${WORK:?}"
}
trap cleanup EXIT

cd "$ROOT"
cargo build --no-default-features 2>&1 | grep -E "^error|warning: unused" ; true
DYSKLINK_DATA_DIR="$WORK/data" DYSKLINK_PORT=$PORT DYSKLINK_DOWNLOAD_DIR="$WORK/downloads" DYSKLINK_SCANS_DIR="$WORK/scans" DYSKLINK_NO_MDNS=1 \
DYSKLINK_TEST_CODE=123456 DYSKLINK_TEST_PHONE_DATA=1 DYSKLINK_TEST_SEND_FILE="$WORK/dari-pc.bin" DYSKLINK_NAME=RustPC \
    "$ROOT/target/debug/dysklink" --headless > "$LOG" 2>&1 &
PC_PID=$!

for _ in $(seq 1 40); do
    nc -z 127.0.0.1 $PORT 2>/dev/null && break
    perl -e 'select(undef,undef,undef,0.25)'
done

cp "$ROOT/tests/interop/RustPcInteropTest.kt" "$TEST_FILE"
cd "$ANDROID_DIR"
JAVA_HOME="${JAVA_HOME:-$(/usr/libexec/java_home -v 17 2>/dev/null)}" \
DYSKLINK_RS_PORT=$PORT DYSKLINK_RS_DOWNLOADS="$WORK/downloads" DYSKLINK_RS_SENT_FILE="$WORK/dari-pc.bin" DYSKLINK_RS_SCANS="$WORK/scans" \
    ./gradlew :core:test --tests '*RustPcInteropTest*' --rerun-tasks --console=plain 2>&1 \
    | sed 's/\x1b\[[0-9;]*m//g' | grep -E "^e: |FAILED|BUILD|AssertionError|Exception|tests completed"
RESULT=${PIPESTATUS[0]}

python3 - core/build/test-results/test <<'EOF'
import glob, sys, xml.etree.ElementTree as E
for path in sorted(glob.glob(sys.argv[1] + "/*RustPcInterop*.xml")):
    root = E.parse(path).getroot()
    print(f"{root.get('name').split('.')[-1]}: {root.get('tests')} tests, "
          f"{root.get('failures')} failed, {root.get('errors')} errors, {root.get('skipped')} skipped")
    for case in root.iter("testcase"):
        for problem in list(case.iter("failure")) + list(case.iter("error")):
            print("  ", case.get("name"), ":", (problem.get("message") or "")[:300])
EOF

check() {
    if grep -qF "$1" "$LOG"; then echo "OK  log: $1"; else echo "FAILED log lacks: $1"; RESULT=1; fi
}
check "PAIRED Tes"
check "CLIPBOARD halo dari hp ✓"
check "PAIRING_CODE 123456"
check "NOTIFICATION WhatsApp: Budi"
check "CALL ringing 0812"
check "USAGE 12 min, 1 apps"
check "LAST_CALL ringing 0812"
check "SMS_LOADED 3 in 2 threads, newest with Budi Santoso"
check "CONTACTS_LOADED 2, 0812 finds Budi Santoso"
check "SMS_SENT true to 081234567890"
check "SMS_NEW from +6281234567890: masuk baru"
check "GALLERY_LOADED 2, end true, newest IMG_11.jpg"
check "FOLDER_LOADED / DCIM,Download"
check "SCREEN_FRAME 720X1600"
check "CAMERA_ERROR Update DyskLink on the phone"
check "INPUT move Some(3.5) Some(-2.0)"
check "INPUT click right"
check "INPUT text ketik ✓"
check "INPUT key return"
check "INPUT shortcut cmd+shift+4 as "
check "MEDIA Next"
check "NOTCH_ACTION todo.add"
check "NOTCH_ACTION note.set"
check "COMMAND_RUN Halo"
check "SCAN_SAVED Scan 1.pdf"
check "COMMAND_REFUSED tidak-ada"
check "TERMINAL_OPENED t1"
check "TERMINAL_NOTICE"
check "TERMINAL_CLOSED t1 exit 7"
check "SCREEN_VIEWED"
check "SCREEN_POINTER click 640 360"
check "SCREEN_POINTER right 1280 599"
check "SCREEN_OUT_STOPPED"
check "SOUND_HEARD"
check "SOUND_OUT_STARTED"
check "SOUND_OUT_STOPPED"
refute() {
    if grep -qF "$1" "$LOG"; then echo "FAILED log has: $1"; RESULT=1; else echo "OK  log lacks: $1"; fi
}
refute "NOTIFICATION Sebelum"
refute "NOTIFICATION Lama"
refute "tidak boleh"
refute "MEDIA Mute"
refute "apa-saja"
refute "TERMINAL_OPENED asing"
refute "SCREEN_POINTER swipe"
exit $RESULT
