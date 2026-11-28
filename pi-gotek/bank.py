#!/usr/bin/env python3
"""Manage a raw Gotek USB bank image (stock 1.44 MB slots + 96 KiB gaps).

Uses Python stdlib only, so it runs on Raspberry Pi OS Lite on a Pi Zero W.
Never writes a block device; the gadget exports this regular file.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import sys

FLOPPY_SIZE = 1_474_560
PADDING_SIZE = 98_304
STRIDE = FLOPPY_SIZE + PADDING_SIZE
MAX_SLOTS = 1000
GADGET_MODULE = Path("/sys/module/g_mass_storage")


def fail(message):
    raise ValueError(message)


def is_floppy(data):
    return (
        len(data) == FLOPPY_SIZE
        and data[510:512] == b"\x55\xaa"
        and data[11:13] == (512).to_bytes(2, "little")
        and data[19:21] == (2880).to_bytes(2, "little")
        and data[54:62] == b"FAT12   "
    )


def load_floppy(path):
    data = Path(path).read_bytes()
    if not is_floppy(data):
        fail(f"{path} is not a valid 1.44 MB FAT12 floppy image")
    return data


def require_offline():
    # Check every update; --force must never override an attached USB gadget.
    if GADGET_MODULE.exists():
        fail("g_mass_storage is loaded; stop designer1-gotek-gadget.service first")


def slot_count(bank):
    size = Path(bank).stat().st_size
    if not size or size % STRIDE:
        fail(f"bank size {size} is not a multiple of the {STRIDE}-byte slot stride")
    count = size // STRIDE
    if count > MAX_SLOTS:
        fail(f"bank has {count} slots; supported maximum is {MAX_SLOTS}")
    return count


def check_slot(bank, slot):
    count = slot_count(bank)
    if slot < 0 or slot >= count:
        fail(f"slot {slot} is outside available range 0..{count - 1}")
    return count


def make_bank(output, template, slots):
    require_offline()
    if slots < 1 or slots > MAX_SLOTS:
        fail(f"slots must be between 1 and {MAX_SLOTS}")
    floppy = load_floppy(template)
    out = Path(output)
    out.parent.mkdir(parents=True, exist_ok=True)
    # x mode guarantees that existing media are never accidentally overwritten.
    with out.open("xb") as dest:
        for _ in range(slots):
            dest.write(floppy)
            dest.write(bytes(PADDING_SIZE))
        dest.flush()
        os.fsync(dest.fileno())
    return {"output": str(out), "slots": slots, "size_bytes": out.stat().st_size}


def read_slot(bank, slot):
    check_slot(bank, slot)
    with Path(bank).open("rb") as source:
        source.seek(slot * STRIDE)
        data = source.read(FLOPPY_SIZE)
    if len(data) != FLOPPY_SIZE:
        fail(f"truncated slot {slot}")
    return data


def replace_slot(bank, slot, image):
    require_offline()
    check_slot(bank, slot)
    floppy = load_floppy(image)
    with Path(bank).open("r+b", buffering=0) as dest:
        dest.seek(slot * STRIDE)
        dest.write(floppy)
        dest.write(bytes(PADDING_SIZE))
        os.fsync(dest.fileno())
    stored = read_slot(bank, slot)
    if stored != floppy:
        fail("write verification failed")
    return {"slot": slot, "sha256": hashlib.sha256(stored).hexdigest(), "verified": True}


def extract_slot(bank, slot, output):
    floppy = read_slot(bank, slot)
    with Path(output).open("xb") as dest:
        dest.write(floppy)
    return {"slot": slot, "output": str(output), "valid_fat12": is_floppy(floppy)}


def inspect(bank):
    count = slot_count(bank)
    first = read_slot(bank, 0)
    return {
        "bank": str(bank),
        "size_bytes": Path(bank).stat().st_size,
        "slots": count,
        "slot0_valid_fat12": is_floppy(first),
        "gadget_module_loaded": GADGET_MODULE.exists(),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    create = sub.add_parser("create", help="Create a new blank Gotek raw USB bank")
    create.add_argument("bank", type=Path)
    create.add_argument("--template", type=Path, required=True, help="1.44 MB FAT12 image from designer1-gotek mkimg")
    create.add_argument("--slots", type=int, default=32)
    show = sub.add_parser("inspect", help="Inspect a bank file")
    show.add_argument("bank", type=Path)
    update = sub.add_parser("write", help="Write a single floppy image (gadget must be detached)")
    update.add_argument("bank", type=Path)
    update.add_argument("slot", type=int)
    update.add_argument("image", type=Path)
    extract = sub.add_parser("extract", help="Copy a slot into a 1.44 MB image")
    extract.add_argument("bank", type=Path)
    extract.add_argument("slot", type=int)
    extract.add_argument("output", type=Path)
    verify = sub.add_parser("verify", help="Compare a slot to a floppy image")
    verify.add_argument("bank", type=Path)
    verify.add_argument("slot", type=int)
    verify.add_argument("image", type=Path)
    args = parser.parse_args(argv)

    try:
        if args.command == "create":
            report = make_bank(args.bank, args.template, args.slots)
        elif args.command == "inspect":
            report = inspect(args.bank)
        elif args.command == "write":
            report = replace_slot(args.bank, args.slot, args.image)
        elif args.command == "extract":
            report = extract_slot(args.bank, args.slot, args.output)
        else:
            expected = load_floppy(args.image)
            actual = read_slot(args.bank, args.slot)
            ok = actual == expected
            report = {"slot": args.slot, "verified": ok,
                      "sha256": hashlib.sha256(actual).hexdigest()}
            print(json.dumps(report, indent=2))
            return 0 if ok else 1
    except (OSError, ValueError) as exc:
        parser.exit(1, f"error: {exc}\n")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
