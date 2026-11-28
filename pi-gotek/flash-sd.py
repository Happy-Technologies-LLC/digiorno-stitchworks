#!/usr/bin/env python3
"""Safely flash the identified 16 GB SD card, never a bare /dev/sdX string.

Requires an explicit --write flag. Checks size, USB port topology,
card's prior partition labels, mount status, and verifies readback.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

THIS = Path(__file__).resolve().parent
IMAGE = THIS / "dist/designer1-pi-ready.img"
EXPECTED_SIZE = 15_502_147_584
EXPECTED_IMAGE_SIZE = 2_785_017_856
EXPECTED_IMAGE_SHA256 = "b77268ed0498ac475e514b33c5bf2597f34dbb03e439e8822d37729f4382924e"
EXPECTED_PORT = Path("/dev/disk/by-path/pci-0000:10:00.0-usb-0:4:1.0-scsi-0:0:0:0")

def run(*argv):
    return subprocess.check_output(argv, text=True).strip()

def check_target():
    if not EXPECTED_PORT.exists():
        raise RuntimeError("SD reader disconnected or moved; no write performed")
    target = EXPECTED_PORT.resolve(strict=True)
    data = json.loads(run("lsblk", "--bytes", "--json", "--output",
                          "NAME,SIZE,RO,RM,TRAN,MODEL,TYPE,MOUNTPOINTS,FSTYPE,LABEL",
                          str(target)))
    if len(data["blockdevices"]) != 1:
        raise RuntimeError("Unexpected block device list")
    d = data["blockdevices"][0]
    if not (d["name"] == target.name and d["type"] == "disk"
            and d["size"] == EXPECTED_SIZE
            and d["rm"] and d["tran"] == "usb" and not d["ro"]
            and "Mass-Storage" in d.get("model", "")):
        raise RuntimeError("Target is not the previously identified 16 GB USB SD reader")
    partitions = d.get("children") or []
    if len(partitions) != 2 or [p.get("label") for p in partitions] != ["bootfs", "rootfs"]:
        raise RuntimeError("SD card partition labels changed since identification")
    for item in [d] + partitions:
        if item.get("mountpoints") and any(item["mountpoints"]):
            raise RuntimeError("A target partition is mounted; refusing to write")
    return target

def hash_file(path, length=None):
    h = hashlib.sha256()
    with open(path, "rb", buffering=0) as stream:
        remaining = length
        while remaining is None or remaining > 0:
            to_read = 4 * 1024 * 1024 if remaining is None else min(4 * 1024 * 1024, remaining)
            block = stream.read(to_read)
            if not block:
                if remaining:
                    raise IOError("Unexpected EOF during flash verification")
                break
            h.update(block)
            if remaining is not None:
                remaining -= len(block)
    return h.hexdigest()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="Explicitly allow erasing the identified 16 GB card")
    args = parser.parse_args()
    target = check_target()
    if not IMAGE.exists() or IMAGE.stat().st_size != EXPECTED_IMAGE_SIZE:
        raise RuntimeError("Customized OS image missing or unexpected size")
    print("Verifying prepared image SHA-256...", flush=True)
    source_hash = hash_file(IMAGE)
    if source_hash != EXPECTED_IMAGE_SHA256:
        raise RuntimeError("Prepared image SHA-256 changed; refusing to flash")
    print(f"Confirmed source image {IMAGE.name}: {EXPECTED_IMAGE_SIZE} bytes")
    print(f"Confirmed target: {target}, {EXPECTED_SIZE} bytes; reader path: {EXPECTED_PORT}")
    print("64 GB USB stick and internal NVMe are NOT involved.", flush=True)
    if not args.write:
        print("Dry run only. Supply --write to actually flash.")
        return
    if check_target() != target:
        raise RuntimeError("Reader identity changed just before write")
    print("Writing and verifying SD image (no other device opened for writing)...", flush=True)
    # Keep the same exclusive block-device handle open for both write and readback.
    fd = os.open(target, os.O_RDWR | os.O_EXCL)
    try:
        written = 0
        with IMAGE.open("rb") as source:
            while chunk := source.read(4 * 1024 * 1024):
                view = memoryview(chunk)
                while view:
                    n = os.write(fd, view)
                    if n <= 0:
                        raise IOError("SD write returned zero bytes")
                    view = view[n:]
                written += len(chunk)
                if written % (256 * 1024 * 1024) < 4 * 1024 * 1024:
                    print(f"  wrote {written // (1024 * 1024)} MiB", flush=True)
        os.fsync(fd)
        os.lseek(fd, 0, os.SEEK_SET)
        digest = hashlib.sha256()
        remaining = written
        while remaining:
            block = os.read(fd, min(4 * 1024 * 1024, remaining))
            if not block:
                raise IOError("SD readback stopped early")
            digest.update(block)
            remaining -= len(block)
        if digest.hexdigest() != source_hash:
            raise IOError("SD readback SHA-256 MISMATCH")
    finally:
        os.close(fd)
    print("SUCCESS: entire OS image written and readback SHA-256 verified.")
    print(f"SHA-256: {source_hash}")
    print("Safe to move microSD into the Pi Zero W (eject or wait for kernel buffers to settle).")

if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, subprocess.CalledProcessError) as exc:
        print(f"REFUSED / FAILED: {exc}", file=sys.stderr)
        sys.exit(1)
