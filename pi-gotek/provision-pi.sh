#!/usr/bin/env bash
# Copy prebuilt Gotek gadget package to an already booted Raspberry Pi.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
ARCHIVE="$ROOT/dist/designer1-pi-bundle.tar.gz"
TARGET="$(printf '%s' "$*" | sed 's/^ *//;s/ *$//')"
if [[ -z "$TARGET" ]]; then TARGET="jason@designer1pi.local"; fi
if [[ ! -r "$ARCHIVE" ]]; then
    echo "Missing $ARCHIVE: run sh pi-gotek/prepare-bundle.sh first" >&2
    exit 1
fi
if [[ "$TARGET" == -* || "$TARGET" != *@* ]]; then
    echo "Usage: $0 user@pi-hostname.local" >&2
    exit 2
fi
echo "Copying Gotek package to $TARGET"
scp -- "$ARCHIVE" "$TARGET:~/designer1-pi-bundle.tar.gz"
echo "Installing remotely; sudo may request the Pi user password."
ssh -tt "$TARGET" 'tar xzf ~/designer1-pi-bundle.tar.gz && sudo sh ~/pi-gotek/install.sh ~/blank.img'
cat <<TXT

When installation succeeds, reboot:
    ssh $TARGET sudo reboot

Then test USB mass storage against a PC before connecting the Gotek.
Use the Pi Zero W USB DATA port. For a one-cable Gotek test, remove
every other Pi power source to prevent 5V backfeeding.
TXT
