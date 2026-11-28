#!/usr/bin/env python3
"""Prepare a Raspberry Pi OS Trixie disk image with Wi-Fi, SSH, and Gotek gadget.

Writes only to a *regular file* in ignored pi-gotek/dist, never a block device.
Secrets must be supplied in a chmod-0600 file; they are not printed.
"""
import argparse
import base64
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys

import yaml

BOOT_OFFSET = 16_384 * 512
OS_IMAGE = "raspios-trixie-armhf-lite.img"
OUTPUT_IMAGE = "designer1-pi-ready.img"

def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()

def replace_boot(image, name, value, staging):
    input_path = staging / ("pi-boot-" + name)
    input_path.write_bytes(value if isinstance(value, bytes) else value.encode())
    input_path.chmod(0o600)
    subprocess.run([
        "mcopy", "-o", "-i", f"{image}@@{BOOT_OFFSET}",
        str(input_path), f"::{name}"
    ], check=True, capture_output=True)
    # Verify the actual bytes stored in the FAT32 boot partition.
    back = staging / ("pi-check-" + name)
    subprocess.run([
        "mcopy", "-n", "-i", f"{image}@@{BOOT_OFFSET}",
        f"::{name}", str(back)
    ], check=True, capture_output=True)
    if back.read_bytes() != input_path.read_bytes():
        raise RuntimeError(f"{name} writeback check failed")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wifi-password-file", type=Path, required=True)
    parser.add_argument("--ssid", default="Dogetown")
    parser.add_argument("--username", default="jason")
    parser.add_argument("--hostname", default="designer1pi")
    args = parser.parse_args()
    directory = Path(__file__).resolve().parent / "dist"
    directory.mkdir(mode=0o700, exist_ok=True)
    base = directory / OS_IMAGE
    output = directory / OUTPUT_IMAGE
    archive = directory / "designer1-pi-bundle.tar.gz"
    keypath = Path.home() / ".ssh/id_ed25519.pub"
    staging = directory / "private"
    staging.mkdir(mode=0o700, exist_ok=True)
    staging.chmod(0o700)

    if output.exists():
        raise SystemExit(f"Prepared image already exists: {output}")
    if not base.exists() or not archive.exists() or not keypath.exists():
        raise SystemExit("Missing uncompressed OS, Gotek archive, or user SSH key")
    secret = args.wifi_password_file.read_text().strip()
    if not secret or len(secret) < 8 or len(secret) > 63:
        raise SystemExit("Invalid Wi-Fi WPA passphrase length")
    public_key = keypath.read_text().strip()
    if not public_key.startswith("ssh-ed25519 "):
        raise SystemExit("Expected an ed25519 SSH public key")

    user_data = {
        "hostname": args.hostname,
        "manage_etc_hosts": True,
        "timezone": "America/Detroit",
        "users": [{
            "name": args.username,
            "groups": "users,adm,dialout,audio,netdev,video,plugdev,cdrom,games,input,gpio,spi,i2c,render,sudo",
            "shell": "/bin/bash",
            "lock_passwd": True,
            "ssh_authorized_keys": [public_key],
            "sudo": ["ALL=(ALL) NOPASSWD:ALL"],
        }],
        "enable_ssh": True,
        "ssh_pwauth": False,
        "disable_root": True,
        "package_update": False,
        "package_upgrade": False,
        # Do NOT enable Raspberry Pi's built-in USB Ethernet gadget.
        # This project needs the port for USB *mass storage* instead.
        "write_files": [{
            "path": "/opt/designer1-pi-bundle.tar.gz",
            "content": base64.b64encode(archive.read_bytes()).decode("ascii"),
            "encoding": "b64",
            "owner": "root:root",
            "permissions": "0600",
        }],
        "runcmd": [
            ["/bin/mkdir", "-p", "/opt/designer1-bootstrap"],
            ["/bin/tar", "xzf", "/opt/designer1-pi-bundle.tar.gz", "-C", "/opt/designer1-bootstrap"],
            ["/bin/sh", "/opt/designer1-bootstrap/pi-gotek/install.sh",
             "/opt/designer1-bootstrap/blank.img"],
            ["/usr/bin/systemctl", "start", "designer1-gotek-gadget.service"],
        ]
    }
    network = {
        "network": {
            "version": 2,
            "ethernets": {"eth0": {"dhcp4": True, "optional": True}},
            "wifis": {
                "wlan0": {
                    "dhcp4": True,
                    "optional": True,
                    "regulatory-domain": "US",
                    "access-points": {args.ssid: {"password": secret}},
                }
            }
        }
    }
    config = subprocess.run(
        ["mcopy", "-n", "-i", f"{base}@@{BOOT_OFFSET}", "::config.txt", "-"],
        check=True, capture_output=True
    ).stdout.decode()
    peripheral_overlay = "dtoverlay=dwc2,dr_mode=peripheral"
    # Raspberry Pi firmware applies section filters! The default dwc2
    # overlay belongs to [cm5], not the Pi Zero. Append to [all].
    if not config.rstrip().endswith("[all]"):
        raise SystemExit("Unexpected boot config: missing trailing [all] section")
    config += "\n# Designer 1 USB mass-storage gadget (Pi Zero W)\n" + peripheral_overlay + "\n"
    shutil.copyfile(base, output)
    output.chmod(0o600)
    replace_boot(output, "config.txt", config, staging)
    replace_boot(output, "user-data", "#cloud-config\n" + yaml.safe_dump(user_data, sort_keys=False), staging)
    replace_boot(output, "network-config", yaml.safe_dump(network, sort_keys=False), staging)
    # Validate local input independently of just writing a YAML string.
    parsed_user = yaml.safe_load((staging / "pi-check-user-data").read_text())
    parsed_net = yaml.safe_load((staging / "pi-check-network-config").read_text())
    assert parsed_user["enable_ssh"] and parsed_user["ssh_pwauth"] is False
    assert parsed_user["users"][0]["name"] == args.username
    assert parsed_net["network"]["wifis"]["wlan0"]["access-points"][args.ssid]["password"] == secret
    assert peripheral_overlay in (staging / "pi-check-config.txt").read_text()
    print(f"Prepared image: {output}")
    print(f"Size: {output.stat().st_size} bytes")
    print(f"SHA-256: {sha256(output)}")
    print(f"Wi-Fi SSID configured: {args.ssid}")
    print(f"SSH key configured for: {args.username}")
    print("Gotek gadget first-boot installer embedded: yes")
    print("Embedded Wi-Fi password: [redacted]")
    print("This is only a local file; microSD not yet written.")

if __name__ == "__main__":
    main()
