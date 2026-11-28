#!/bin/sh
# Linux USB Mass Storage gadget for Pi Zero W. Must be run as root.
set -eu
BANK=/var/lib/designer1-gotek/bank.img

case "$1" in
    start)
        test -f "$BANK" || { echo "Missing bank image: $BANK" >&2; exit 1; }
        if test -d /sys/module/g_mass_storage; then
            echo "g_mass_storage is already loaded; refusing to reconfigure" >&2
            exit 1
        fi
        modprobe dwc2
        # R/W is intentional: the embroidery machine may write its floppy.
        # Do not mount/edit BANK on the Pi until this gadget is stopped.
        modprobe g_mass_storage "file=$BANK" removable=1 ro=0 stall=0
        ;;
    stop)
        if test -d /sys/module/g_mass_storage; then
            modprobe -r g_mass_storage
        fi
        ;;
    status)
        if test -d /sys/module/g_mass_storage; then
            echo "USB mass storage gadget module loaded"
        else
            echo "USB mass storage gadget module not loaded"
        fi
        ;;
    *)
        echo "Usage: $0 {start|stop|status}" >&2
        exit 2
        ;;
esac
