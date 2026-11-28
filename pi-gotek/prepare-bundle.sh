#!/bin/sh
# Run on the desktop to produce a ready-to-copy Raspberry Pi bootstrap archive.
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
DIST="$ROOT/pi-gotek/dist"
STAGE="$DIST/stage"
mkdir -p "$STAGE/pi-gotek"

cargo run --quiet --manifest-path "$ROOT/Cargo.toml" \
    --bin designer1-gotek -- mkimg "$STAGE/blank.img" --label DESIGNER1

for file in bank.py gadget.sh install.sh update-slot.sh designer1-gotek-gadget.service README.md; do
    cp "$ROOT/pi-gotek/$file" "$STAGE/pi-gotek/$file"
done

(cd "$STAGE" && tar czf "$DIST/designer1-pi-bundle.tar.gz" blank.img pi-gotek)
echo "Prepared $DIST/designer1-pi-bundle.tar.gz"
echo "Copy with: scp $DIST/designer1-pi-bundle.tar.gz YOURUSER@designer1pi.local:~"
