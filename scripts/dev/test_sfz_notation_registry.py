"""Tests for the SFZ notation registry generator/validator (stdlib only)."""

from __future__ import annotations

import importlib.util
import struct
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).with_name("sfz_notation_registry.py")
spec = importlib.util.spec_from_file_location("sfz_notation_registry", MODULE_PATH)
assert spec and spec.loader
registry = importlib.util.module_from_spec(spec)
spec.loader.exec_module(registry)


class SpellingTests(unittest.TestCase):
    def test_name_and_number(self):
        self.assertEqual(registry.classify_spelling("c#4"), "name")
        self.assertEqual(registry.classify_spelling("60"), "number")
        self.assertIsNone(registry.classify_spelling("$UNRESOLVED"))

    def test_note_to_midi(self):
        self.assertEqual(registry.note_to_midi("c4"), 60)
        self.assertEqual(registry.note_to_midi("c#4"), 61)
        self.assertEqual(registry.note_to_midi("db4"), 61)
        self.assertIsNone(registry.note_to_midi("c"))


class WavTests(unittest.TestCase):
    def test_smpl_unity_note(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "root.wav"
            smpl = b"smpl" + struct.pack("<I", 36) + struct.pack(
                "<IIIIIIIII", 0, 0, 0, 60, 0, 0, 0, 0, 0
            ) + struct.pack("<IIIIII", 0, 0, 0, 0, 0, 0)
            data = b"WAVE" + smpl
            path.write_bytes(b"RIFF" + struct.pack("<I", len(data)) + data)
            self.assertEqual(registry.read_wav_smpl_root(path), 60)


class RegistryTests(unittest.TestCase):
    def test_generated_registry_validates(self):
        errors = registry.validate_file()
        self.assertEqual(errors, [])

    def test_red_control_three_bad_rows(self):
        self.assertEqual(registry.red_control(), [])

    def test_counts_sum(self):
        rows = registry.load_registry()
        verdicts = {row["verdict"] for row in rows}
        self.assertTrue(verdicts.issubset(registry.ALLOWED_VERDICT))
        self.assertEqual(len(rows), 525)


if __name__ == "__main__":
    unittest.main()
