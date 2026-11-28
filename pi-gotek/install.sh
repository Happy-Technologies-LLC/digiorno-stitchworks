#!/bin/sh
# Install *on the Pi Zero W* using Raspberry Pi OS Lite (32-bit).
set -eu
if test "$(id -u)" -ne 0; then
    echo "Run with sudo" >&2
    exit 1
fi
if test "$#" -ne 1; then
    echo "Usage: sudo ./install.sh /path/to/blank-1.44MB.img" >&2
    exit 2
fi
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
BANK_DIR=/var/lib/designer1-gotek
mkdir -p "$BANK_DIR" /usr/local/lib/designer1-gotek

# Never overwrite an existing virtual USB drive during reinstall.
if test ! -e "$BANK_DIR/bank.img"; then
    python3 "$SCRIPT_DIR/bank.py" create "$BANK_DIR/bank.img" --template "$1" --slots 32
else
    echo "Preserving existing $BANK_DIR/bank.img"
fi

install -m 0644 "$SCRIPT_DIR/bank.py" /usr/local/lib/designer1-gotek/bank.py
install -m 0755 "$SCRIPT_DIR/gadget.sh" /usr/local/sbin/designer1-gotek-gadget
install -m 0755 "$SCRIPT_DIR/update-slot.sh" /usr/local/sbin/designer1-gotek-update
install -m 0644 "$SCRIPT_DIR/designer1-gotek-gadget.service" /etc/systemd/system/

# Zero W has an OTG-capable USB port; request USB peripheral mode on boot.
CONFIG=/boot/firmware/config.txt
if test ! -f "$CONFIG"; then
    CONFIG=/boot/config.txt
fi
if test ! -f "$CONFIG"; then
    echo "Cannot find Raspberry Pi config.txt; configure dtoverlay=dwc2 manually" >&2
    exit 1
fi
if grep -Eq '^[[:space:]]*dtoverlay=dwc2,dr_mode=peripheral([[:space:]]|$)' "$CONFIG"; then
    : # Already configured
elif grep -Eq '^[[:space:]]*dtoverlay=dwc2([,[:space:]]|$)' "$CONFIG"; then
    sed -i -E 's/^[[:space:]]*dtoverlay=dwc2.*$/dtoverlay=dwc2,dr_mode=peripheral/' "$CONFIG"
    echo "Switched dwc2 to USB device mode in $CONFIG"
else
    printf '\n[all]\n# Designer 1 Gotek USB device mode\ndtoverlay=dwc2,dr_mode=peripheral\n' >> "$CONFIG"
    echo "Enabled dwc2 in $CONFIG"
fi
printf 'dwc2\n' > /etc/modules-load.d/designer1-gotek.conf
systemctl daemon-reload
systemctl enable designer1-gotek-gadget.service
echo "Installed and enabled the gadget service; reboot required."
echo "It will not connect as USB storage until you plug the Pi Zero W USB data port into a USB host."
