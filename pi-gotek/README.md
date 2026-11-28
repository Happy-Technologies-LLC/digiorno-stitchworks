# Pi Zero W virtual Gotek USB drive (experimental)

This prototype uses the original Raspberry Pi Zero W (ARMv6) as a USB
Mass Storage *device*, with the Gotek acting as USB host. All Pi-side
code runs on Raspberry Pi OS Lite 32-bit using the Python standard
library and Linux kernel USB gadget support.

Hardware compatibility, power from the Gotek, and remote re-enumeration
have NOT been tested.

## First-boot SD card image (prepared 2026-10-25)

The 16 GB microSD card was flashed and its first 2,785,017,856 bytes
verified by readback against the SHA-256 of the customized OS image.
The customized image already contains:
- Headless SSH (public-key-only) for user jason, hostname designer1pi
- 2.4 GHz-capable Wi-Fi configuration (actual credentials are not in Git)
- A first-boot cloud-init job that installs and starts the Gotek mass-storage
  service from the embedded bundle
- Pi Zero W USB peripheral mode via the **[all]** section of config.txt

This card does not need an additional Pi OS flash or manual installer step.
On first boot, insert the SD into Pi Zero W and power it from a computer
using the Pi's USB **data** port (closest to HDMI). Once online, SSH to
jason@designer1pi.local (or its LAN IP) and check the systemd gadget status.
The network and gadget setup depend on the physical Pi and have not yet
been verified on hardware.

The host-specific prepare-os.py and flash-sd.py are for this setup. The
flash guard targets the explicitly identified original 16 GB USB SD reader,
not a general-purpose device selector. Do NOT run --write on any other drive.
The staging output containing Wi-Fi configuration is private (directory 0700,
image 0600); do not commit or publicly share that image.

## Ready-to-flash preparation (October 2026)

The local pi-gotek/dist/ folder has the **official Raspberry Pi OS Lite
32-bit (2026-10-06)** image and **Raspberry Pi Imager 2.0.12** AppImage.
Both SHA-256 checksums match their published official values. It also has
a local manifest with the correct **cloudinit-rpi** configuration type.
This is essential: choosing 'Use custom' without a manifest for a local
Trixie image would skip the Wi-Fi and SSH customisation options.

When the SD card is connected to the desktop card reader, from the repo:

    bash pi-gotek/launch-flasher.sh

In the GUI, choose Raspberry Pi Zero, Raspberry Pi OS Lite (32-bit), and
the removable microSD card. Set hostname designer1pi, username jason,
America/Detroit time zone, the 2.4 GHz-capable home Wi-Fi, and SSH
(preferably public key authentication with ~/.ssh/id_ed25519.pub).
Enter Wi-Fi credentials in Imager; none are stored in this project.
Confirm the removable device before authorizing erase/write.

After placing the flashed card in the Pi Zero W and booting on power
from a PC or normal USB supply, run on the desktop:

    bash pi-gotek/provision-pi.sh jason@designer1pi.local
    ssh jason@designer1pi.local sudo reboot

This transfers and installs the prepared Gotek USB gadget package over
SSH. A sudo password may be required on the Pi during installation.
Test the Pi's USB Mass Storage gadget on a PC before using the Gotek.

## Important: USB image layout

The current Designer 1 Gotek implementation operates on a RAW USB slot
bank, not the FAT32 stick containing DSKA0001.IMG files used in one
FlashFloppy configuration.

One slot = 1,474,560 bytes FAT12 floppy + 98,304 bytes padding.
Slot N is at offset N * 1,572,864. The default 32-slot bank is 48 MiB.
If the actual Gotek expects a FAT32 image-file drive instead, this bank
format must change before plugging it into the machine.

## Before you have access to the Pi

Run these from the repository root on your desktop:

    cargo run --bin designer1-gotek -- mkimg blank.img --label DESIGNER1
    python3 pi-gotek/bank.py create test-bank.img --template blank.img --slots 32
    python3 pi-gotek/bank.py inspect test-bank.img

Optionally write an existing exported FAT12 disk to slot 1:

    python3 pi-gotek/bank.py write test-bank.img 1 /path/to/disk.img
    python3 pi-gotek/bank.py verify test-bank.img 1 /path/to/disk.img
    cargo run --bin designer1-gotek -- check-device test-bank.img

No root access or connected hardware is needed for these tests.

To prepare one ready-to-copy archive for the Pi, run:

    sh pi-gotek/prepare-bundle.sh

The resulting archive is pi-gotek/dist/designer1-pi-bundle.tar.gz.
On the Pi, extract it in your home directory with:

    tar xzf designer1-pi-bundle.tar.gz

Then run the installer as shown below. The generated archive is ignored by Git.

## Once the Pi is accessible

1. Flash **Raspberry Pi OS Lite 32-bit** to the microSD card using
   Raspberry Pi Imager. Set Wi-Fi (2.4 GHz), username, SSH, and hostname
   (suggested hostname: designer1pi). The original Pi Zero W is ARMv6,
   so use 32-bit Raspberry Pi OS.
2. Boot on a computer or a known-good power supply, not the Gotek.
3. From this repo on the desktop, run:

    scp -r pi-gotek blank.img YOURUSER@designer1pi.local:~
    ssh YOURUSER@designer1pi.local
    sudo sh ~/pi-gotek/install.sh ~/blank.img
    sudo reboot

The installer preserves any existing bank, installs the gadget and
safe-update utilities, enables dwc2 USB peripheral mode in config.txt
where needed, and enables the systemd service. It defaults to 32 blank
slots. It does not configure Wi-Fi/SSH itself or expose an HTTP port.

After reboot:

    ssh YOURUSER@designer1pi.local
    systemctl status designer1-gotek-gadget.service
    sudo /usr/local/sbin/designer1-gotek-gadget status
    journalctl -u designer1-gotek-gadget.service -b --no-pager
    dmesg | grep -Ei 'dwc2|mass_storage|under.voltage'

Connect the USB data port (marked USB, not PWR IN) to a regular
computer first, using a USB-A to Micro-USB *data* cable. Confirm that
the machine sees a removable mass-storage drive of about 48 MiB.
It will typically detect the FAT12 filesystem of slot 0; DO NOT
format the drive just because the computer reports an unusual size.
If g_mass_storage isn't present in the kernel, we may need ConfigFS.

## Updating a floppy slot remotely

From the desktop, upload an existing FAT12 floppy image:

    scp /path/to/disk.img YOURUSER@designer1pi.local:~/slot1.img
    ssh YOURUSER@designer1pi.local
    sudo /usr/local/sbin/designer1-gotek-update 1 ~/slot1.img

The update command checks the image, disconnects the mass-storage
gadget, modifies only the selected slot, verifies it, and reconnects.
If modification/verification fails, the gadget stays disconnected.
The Pi image must NEVER be edited while it is exposed over USB.
Do not update while the Designer 1 is reading or writing the floppy.

The Pi's bank persists machine writes as a real USB flash drive would;
avoid abrupt power loss during writes. The Gotek may need to reselect
the virtual floppy after a remote update.

## Connecting to the Gotek

After computer testing, try one cable from the Gotek's USB-A port
to the Zero W USB data port. With no other power connected, the same
cable *may* power the Pi. **Gotek USB power capacity is unknown.**
Test for boot reliability, Wi-Fi availability, USB enumeration and
undervoltage. Never connect two independent supplies without isolation
that prevents power backfeed.

32 slots is deliberately a small test; we have not established that
the firmware will navigate all 000-999 slots when presented with only
48 MiB of raw media.

## Future stages

- Confirm model/firmware and whether RAW slot bank or FAT32 files apply.
- Measure Gotek VBUS behavior with Pi during startup and writes.
- Verify update/reconnect timing at the sewing machine.
- Add an authenticated wireless UI or HTTP service and integrate the
  Designer 1 desktop GUI; today's SSH approach avoids prematurely
  exposing a root-privileged network service.
- Consider a read-only Pi OS root filesystem if powered down with Gotek.

## Test

    python3 -m unittest discover -s pi-gotek -p 'test_*.py' -v

References:
- Linux Mass Storage Gadget: https://docs.kernel.org/usb/mass-storage.html
- FlashFloppy modes: https://github.com/keirf/flashfloppy/wiki/Image-Navigation-Modes
