#!/bin/bash
# Tests "Sync with other computers" against the real Mac app: a debug build of dysklink-mac in its test mode (own port
# and folders, shows the code 123456, touches no real clipboard), and this PC headless with its own port and folders.
# The PC dials the Mac, asks to pair, types the code, and then both send text, a picture, and a file; the PC rings the
# Mac. Only on a Mac, with dysklink-mac next to this repository (or DYSKLINK_MAC_DIR).
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MAC_DIR="${DYSKLINK_MAC_DIR:-$ROOT/../mac}"
if [ ! -f "$MAC_DIR/Package.swift" ]; then
    echo "Can't find dysklink-mac. Clone it next to this repository or set DYSKLINK_MAC_DIR." >&2
    exit 2
fi
MAC_DIR="$(cd "$MAC_DIR" && pwd)"

WORK="$(mktemp -d)"
MAC_PORT=47993
PC_PORT=47997
cleanup() {
    [ -n "${MAC_PID:-}" ] && kill "$MAC_PID" 2>/dev/null && wait "$MAC_PID" 2>/dev/null
    [ -n "${PC_PID:-}" ] && kill "$PC_PID" 2>/dev/null && wait "$PC_PID" 2>/dev/null
    [ -n "${KEEP_LOG:-}" ] && cp "$WORK/mac.log" "$KEEP_LOG.mac" && cp "$WORK/pc.log" "$KEEP_LOG.pc"
    rm -rf "${WORK:?}"
}
trap cleanup EXIT
mkdir -p "$WORK/mac-data" "$WORK/mac-dl" "$WORK/pc-data" "$WORK/pc-dl"
sips -s format png -z 64 96 /System/Library/CoreServices/CoreTypes.bundle/Contents/Resources/GenericDocumentIcon.icns \
    --out "$WORK/pic.png" >/dev/null 2>&1
PIC_BYTES=$(wc -c < "$WORK/pic.png" | tr -d ' ')
printf 'isi dari pc rust' > "$WORK/dari-pc-rust.txt"

cd "$MAC_DIR"
swift build 2>&1 | grep -E "error:|Build complete" | sed 's/\x1b\[[0-9;]*m//g'
MAC_BIN="$(swift build --show-bin-path)/PhoneLinkMac"
cd "$ROOT"
cargo build --no-default-features 2>&1 | grep -E "^error" ; true

PHONELINK_DATA_DIR="$WORK/mac-data" PHONELINK_PORT=$MAC_PORT PHONELINK_DOWNLOAD_DIR="$WORK/mac-dl" PHONELINK_TEST_AUTO_ACCEPT=1 \
PHONELINK_TEST_DRY_RUN=1 PHONELINK_TEST_MAC_SYNC=1 PHONELINK_TEST_SHARE_CLIPBOARD="dari-mac" \
PHONELINK_TEST_SHARE_IMAGE="$WORK/pic.png" "$MAC_BIN" > "$WORK/mac.log" 2>&1 &
MAC_PID=$!
for _ in $(seq 1 60); do
    nc -z 127.0.0.1 $MAC_PORT 2>/dev/null && break
    perl -e 'select(undef,undef,undef,0.25)'
done

# No mDNS here, so the PC finds no other computer than the test Mac.
DYSKLINK_DATA_DIR="$WORK/pc-data" DYSKLINK_PORT=$PC_PORT DYSKLINK_DOWNLOAD_DIR="$WORK/pc-dl" DYSKLINK_NO_MDNS=1 \
DYSKLINK_NAME=RustPC DYSKLINK_COMPUTERS=1 DYSKLINK_TEST_DIAL="127.0.0.1:$MAC_PORT" DYSKLINK_TEST_TYPE_CODE=123456 \
DYSKLINK_TEST_SEND_FILE="$WORK/dari-pc-rust.txt" DYSKLINK_TEST_SEND_IMAGE="$WORK/pic.png" \
    "$ROOT/target/debug/dysklink" --headless > "$WORK/pc.log" 2>&1 &
PC_PID=$!

# Done once both have each other's text and picture and the PC's file arrived, or after 40 seconds.
for _ in $(seq 1 160); do
    if grep -q "CLIPBOARD_IMAGE_SET" "$WORK/pc.log" && grep -q "CLIPBOARD_IMAGE_SET" "$WORK/mac.log" \
        && ls "$WORK/mac-dl" 2>/dev/null | grep -q "dari-pc-rust" && grep -q "RING start" "$WORK/mac.log"; then
        break
    fi
    perl -e 'select(undef,undef,undef,0.25)'
done
perl -e 'select(undef,undef,undef,1)'

RESULT=0
check() { # file, label, text
    if grep -qF "$3" "$1"; then echo "OK  $2: $3"; else echo "FAILED $2 lacks: $3"; RESULT=1; fi
}
check "$WORK/pc.log" PC "PAIRED"
check "$WORK/pc.log" PC "COMPUTER_READY"
check "$WORK/pc.log" PC "CLIPBOARD dari-mac"
check "$WORK/pc.log" PC "CLIPBOARD_IMAGE_SET $PIC_BYTES"
check "$WORK/pc.log" PC "CLIPBOARD_IMAGE_SENT $PIC_BYTES"
check "$WORK/mac.log" Mac "PAIRING_DONE"
check "$WORK/mac.log" Mac "CLIPBOARD_SET dari-pc-rust"
check "$WORK/mac.log" Mac "CLIPBOARD_IMAGE_SET $PIC_BYTES"
check "$WORK/mac.log" Mac "RING start"
check "$WORK/mac.log" Mac "BINARY_IN file.chunk"
if ls "$WORK/mac-dl" | grep -q "^dari-pc-rust.*\.txt$"; then echo "OK  Mac: the PC's file is in Downloads"; else echo "FAILED the PC's file didn't reach the Mac"; RESULT=1; fi
if [ $RESULT -ne 0 ]; then
    echo "--- PC log"; tail -30 "$WORK/pc.log"
    echo "--- Mac log"; grep -vE "^\s*$" "$WORK/mac.log" | tail -30
fi
exit $RESULT
