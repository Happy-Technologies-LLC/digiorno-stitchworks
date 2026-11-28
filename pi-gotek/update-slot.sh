#!/bin/sh
# Safely detach the USB gadget before replacing a single floppy slot.
# Run as root: designer1-gotek-update SLOT /path/to/floppy.img
set -eu
if test "$#" -ne 2; then
    echo "Usage: $0 SLOT 1.44MB_FAT12_IMAGE" >&2
    exit 2
fi

UNIT=designer1-gotek-gadget.service
BANK=/var/lib/designer1-gotek/bank.img
PY=/usr/local/lib/designer1-gotek/bank.py

# Validate input before interrupting the USB connection.
python3 "$PY" verify "$BANK" "$1" "$2" >/dev/null 2>&1 && {
    echo "Slot already matches requested image; no disconnect required"
    exit 0
}

# Ensure supplied data are legitimate before disconnecting the gadget.
python3 - "$2" <<'PY'
import sys
sys.path.insert(0, "/usr/local/lib/designer1-gotek")
from bank import load_floppy
load_floppy(sys.argv[1])
PY

# A stopped service must NOT cause a surprise reattach.
was_active=0
if systemctl is-active --quiet "$UNIT"; then
    was_active=1
    systemctl stop "$UNIT"
else
    test ! -d /sys/module/g_mass_storage || {
        echo "Unmanaged g_mass_storage gadget is loaded; refusing to modify exported media" >&2
        exit 1
    }
fi

# If the write fails, leave the gadget offline so the operator can inspect it.
python3 "$PY" write "$BANK" "$1" "$2"
python3 "$PY" verify "$BANK" "$1" "$2"

if test "$was_active" -eq 1; then
    systemctl start "$UNIT"
fi
echo "Slot updated. Re-select/reload the floppy on the Gotek if needed."
