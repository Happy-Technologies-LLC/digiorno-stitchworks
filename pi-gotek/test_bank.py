from pathlib import Path
import tempfile
import unittest

import bank


class BankTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        # Synthetic boot sector with the same FAT12 validation fields as Rust.
        self.floppy = bytearray(bank.FLOPPY_SIZE)
        self.floppy[11:13] = (512).to_bytes(2, "little")
        self.floppy[19:21] = (2880).to_bytes(2, "little")
        self.floppy[54:62] = b"FAT12   "
        self.floppy[510:512] = b"\x55\xaa"
        self.template = self.root / "blank.img"
        self.template.write_bytes(self.floppy)
        self.bankfile = self.root / "bank.img"

    def test_create_and_read(self):
        report = bank.make_bank(self.bankfile, self.template, 3)
        self.assertEqual(report["size_bytes"], 3 * bank.STRIDE)
        self.assertEqual(bank.slot_count(self.bankfile), 3)
        self.assertEqual(bank.read_slot(self.bankfile, 2), self.floppy)
        self.assertEqual(bank.inspect(self.bankfile)["slots"], 3)
        self.assertEqual(self.bankfile.read_bytes()[bank.FLOPPY_SIZE:bank.STRIDE],
                         bytes(bank.PADDING_SIZE))

    def test_write_preserves_other_slots(self):
        bank.make_bank(self.bankfile, self.template, 4)
        self.floppy[1000] = 137
        replacement = self.root / "new.img"
        replacement.write_bytes(self.floppy)
        bank.replace_slot(self.bankfile, 2, replacement)
        self.assertEqual(bank.read_slot(self.bankfile, 2), self.floppy)
        self.assertEqual(bank.read_slot(self.bankfile, 1), self.template.read_bytes())
        self.assertEqual(bank.read_slot(self.bankfile, 3), self.template.read_bytes())
        self.assertEqual(bank.read_slot(self.bankfile, 0), self.template.read_bytes())

    def test_create_refuses_overwrite(self):
        bank.make_bank(self.bankfile, self.template, 1)
        with self.assertRaises(FileExistsError):
            bank.make_bank(self.bankfile, self.template, 1)

    def test_rejects_bad_image_and_out_of_range(self):
        self.template.write_bytes(b"bad")
        with self.assertRaises(ValueError):
            bank.make_bank(self.bankfile, self.template, 1)
        self.template.write_bytes(self.floppy)
        bank.make_bank(self.bankfile, self.template, 2)
        with self.assertRaises(ValueError):
            bank.read_slot(self.bankfile, 2)

    def test_rejects_misaligned_bank(self):
        self.bankfile.write_bytes(b"hello")
        with self.assertRaises(ValueError):
            bank.inspect(self.bankfile)

    def test_extract_does_not_overwrite(self):
        bank.make_bank(self.bankfile, self.template, 1)
        dest = self.root / "extracted.img"
        bank.extract_slot(self.bankfile, 0, dest)
        self.assertEqual(dest.read_bytes(), self.template.read_bytes())
        with self.assertRaises(FileExistsError):
            bank.extract_slot(self.bankfile, 0, dest)


if __name__ == "__main__":
    unittest.main()
