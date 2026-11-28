#!/usr/bin/env bash
# Launch a verified Raspberry Pi OS image in Imager without auto-writing storage.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
DIST="$ROOT/dist"
APP="$DIST/Raspberry_Pi_Imager-v2.0.12-desktop-x86_64.AppImage"
IMAGE="$DIST/2026-10-06-raspios-trixie-armhf-lite.img.xz"
MANIFEST="$DIST/designer1-pi-os.rpi-imager-manifest"
OS_SHA256=2c302771f34c67a0b7ae7aa2e0dcdd3eac660504be59193c011ba79d412e1632
APP_SHA256=9589b1619b12008de8d2ed9e928d8d58901c1013f3305091c5cc238a5c9691e5

for file in "$APP" "$IMAGE" "$MANIFEST"; do
    if [[ ! -f "$file" ]]; then
        printf 'Missing prepared file: %s\n' "$file" >&2
        exit 1
    fi
done

printf '%s  %s\n%s  %s\n' "$OS_SHA256" "$IMAGE" "$APP_SHA256" "$APP" | sha256sum -c -
python3 - "$MANIFEST" "$IMAGE" <<'PY'
import json
import pathlib
import sys
manifest = json.loads(pathlib.Path(sys.argv[1]).read_text())
image_url = pathlib.Path(sys.argv[2]).resolve().as_uri()
assert len(manifest["os_list"]) == 1
entry = manifest["os_list"][0]
if entry["url"] != image_url or entry["init_format"] != "cloudinit-rpi":
    raise SystemExit("Local manifest metadata mismatch; refusing to launch")
print("Verified image and Trixie cloud-init metadata.")
PY

cat <<'TXT'

Raspberry Pi Imager configuration:
  Device: Raspberry Pi Zero (original / Zero W)
  OS: Raspberry Pi OS Lite (32-bit) [local download]
  Storage: Your REMOVABLE microSD card (NOT internal NVMe)
  Hostname: designer1pi
  Username: jason (or tell the provisioning script which username you chose)
  Wi-Fi: your home 2.4 GHz-capable network (country US)
  SSH: enable public-key authentication (or password authentication)
  Time zone: America/Detroit

Confirm the SD card identity before approving an erase/write operation.
TXT
exec "$APP" --repo "$MANIFEST"
