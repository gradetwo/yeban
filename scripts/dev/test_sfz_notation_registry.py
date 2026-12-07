"""Tests for the SFZ notation registry generator/validator (stdlib only)."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import struct
import tempfile
import unittest
from pathlib import Path
from unittest import mock

MODULE_PATH = Path(__file__).with_name("sfz_notation_registry.py")
spec = importlib.util.spec_from_file_location("sfz_notation_registry", MODULE_PATH)
assert spec and spec.loader
registry = importlib.util.module_from_spec(spec)
spec.loader.exec_module(registry)


def make_wav(unity_note: int | None) -> bytes:
    """Minimal RIFF/WAVE; a smpl chunk is present only when unity_note is given.

    smpl body layout: manufacturer, product, sample_period, dwMIDIUnityNote
    (offset 12), pitch fraction, SMPTE format, SMPTE offset, loop count,
    sampler data. IPN C4 = 60.
    """
    chunks = b""
    fmt_body = struct.pack("<HHIIHH", 1, 1, 8000, 16000, 2, 16)
    chunks += b"fmt " + struct.pack("<I", len(fmt_body)) + fmt_body
    if unity_note is not None:
        smpl_body = struct.pack("<IIIIIIIII", 0, 0, 0, unity_note, 0, 0, 0, 0, 0)
        chunks += b"smpl" + struct.pack("<I", len(smpl_body)) + smpl_body
    data_body = b"\x00\x00" * 8
    chunks += b"data" + struct.pack("<I", len(data_body)) + data_body
    body = b"WAVE" + chunks
    return b"RIFF" + struct.pack("<I", len(body)) + body


def build_sample_root_fixture(tmp: Path) -> dict:
    """A throwaway mini-repo (manifest + one SFZ) plus a sample root.

    Samples: match.wav (smpl 60, sha ok), mismatch.wav (smpl 72, sha ok),
    badsha.wav (smpl 60 on disk, manifest sha is for other bytes),
    nosmpl.wav (WAV without smpl, sha ok), song.flac (fake FLAC bytes,
    sha ok), gone.wav (manifest only, no bytes anywhere). The SFZ uses
    name spellings (pitch_keycenter/lokey/hikey = c4) plus one numeric
    lokey/hikey pair to prove numbers never become match.
    """
    repo = tmp / "repo"
    inst = repo / "assets" / "samples" / "test-inst"
    inst.mkdir(parents=True)
    root = tmp / "sample-root" / "assets" / "samples" / "test-inst"
    root.mkdir(parents=True)

    on_disk = {
        "match.wav": make_wav(60),
        "mismatch.wav": make_wav(72),
        "badsha.wav": make_wav(60),
        "nosmpl.wav": make_wav(None),
        "song.flac": b"fLaC" + b"\x00" * 64,
    }
    items = []
    for name, data in on_disk.items():
        (root / name).write_bytes(data)
        items.append(
            {
                "id": f"test-inst/{name}",
                "name": name,
                "instrument": "test-inst",
                "relative_path": f"assets/samples/test-inst/{name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "size_bytes": len(data),
                "license": "CC0-1.0",
                "commercial_usable": True,
                "attribution_required": False,
                "optional": True,
            }
        )
    # badsha.wav: manifest records the sha of *other* bytes on purpose.
    for item in items:
        if item["name"] == "badsha.wav":
            item["sha256"] = hashlib.sha256(b"different bytes, not the wav").hexdigest()
    items.append(
        {
            "id": "test-inst/gone.wav",
            "name": "gone.wav",
            "instrument": "test-inst",
            "relative_path": "assets/samples/test-inst/gone.wav",
            "sha256": hashlib.sha256(b"never on disk").hexdigest(),
            "size_bytes": 11,
            "license": "CC0-1.0",
            "commercial_usable": True,
            "attribution_required": False,
            "optional": True,
        }
    )
    manifest_path = repo / "assets" / "samples" / "manifest.json"
    manifest_path.write_text(json.dumps({"items": items}), encoding="utf-8")
    sfz = (
        "<group>\n"
        "<region> pitch_keycenter=c4 lokey=c4 hikey=c4 sample=match.wav\n"
        "<region> pitch_keycenter=c4 lokey=c4 hikey=c4 sample=mismatch.wav\n"
        "<region> pitch_keycenter=c4 lokey=c4 hikey=c4 sample=badsha.wav\n"
        "<region> pitch_keycenter=c4 lokey=c4 hikey=c4 sample=nosmpl.wav\n"
        "<region> pitch_keycenter=c4 lokey=c4 hikey=c4 sample=song.flac\n"
        "<region> pitch_keycenter=c4 lokey=c4 hikey=c4 sample=gone.wav\n"
        "<region> pitch_keycenter=c4 lokey=60 hikey=60 sample=match.wav\n"
    )
    (inst / "Test.sfz").write_text(sfz, encoding="utf-8")
    return {
        "repo": repo,
        "samples_root": repo / "assets" / "samples",
        "manifest": manifest_path,
        "sample_root": tmp / "sample-root",
        "registry_csv": tmp / "registry.csv",
        "report": tmp / "report.md",
    }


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


class SampleRootTests(unittest.TestCase):
    def test_match_and_mismatch_paths_reachable(self):
        with tempfile.TemporaryDirectory() as temp:
            fx = build_sample_root_fixture(Path(temp))
            rows, summary = registry.build_registry(
                fx["samples_root"], fx["manifest"],
                sample_root=fx["sample_root"], repo_root=fx["repo"],
            )
            counts = summary["counts"]
            # 7 regions x 3 key opcodes = 21 rows.
            self.assertEqual(len(rows), 21)
            self.assertEqual(counts["match"], 4)
            self.assertEqual(counts["mismatch"], 3)
            self.assertEqual(counts["unverified"], 14)
            self.assertEqual(counts["sha_checked"], 5)
            self.assertEqual(counts["sha_ok"], 4)
            self.assertEqual(counts["sha_mismatch"], 1)
            self.assertEqual(counts["sample_bytes_missing"], 1)
            self.assertEqual(
                counts["unverified_reasons"],
                {
                    "no-smpl-chunk": 3,
                    "non-wav-no-root-metadata": 3,
                    "number-spelling-not-octave-evidence": 2,
                    "sample-root-missing": 3,
                    "sha256-mismatch": 3,
                },
            )
            by_sample = {}
            for row in rows:
                by_sample.setdefault(row["sample_path"].rsplit("/", 1)[-1], []).append(row)
            # match: written c4 = MIDI 60 (IPN C4=60) vs smpl root 60.
            for row in by_sample["match.wav"]:
                if row["spelling"] == "name":
                    self.assertEqual(row["verdict"], "match")
                    self.assertEqual(row["sample_root_midi"], "60")
                    self.assertEqual(row["octave_shift"], "0")
                    self.assertIn("sha256=ok;format=wav", row["evidence_source"])
            # mismatch: written c4 = 60 vs smpl root 72, one octave up.
            for row in by_sample["mismatch.wav"]:
                self.assertEqual(row["verdict"], "mismatch")
                self.assertEqual(row["sample_root_midi"], "72")
                self.assertEqual(row["octave_shift"], "+12")
                self.assertIn("sha256=ok;format=wav", row["evidence_source"])
            # sha mismatch is rejected as evidence, never match.
            for row in by_sample["badsha.wav"]:
                self.assertEqual(row["verdict"], "unverified")
                self.assertEqual(row["sample_root_midi"], "null")
                self.assertIn("sha256-mismatch", row["evidence_source"])
            self.assertEqual(len(summary["issues"]["sha_mismatches"]), 1)
            self.assertEqual(
                summary["issues"]["sha_mismatches"][0]["sample_path"],
                "assets/samples/test-inst/badsha.wav",
            )
            # WAV without smpl, non-WAV, and missing bytes: distinct reasons.
            for row in by_sample["nosmpl.wav"]:
                self.assertIn("no-smpl-chunk", row["evidence_source"])
            for row in by_sample["song.flac"]:
                self.assertIn("non-wav-no-root-metadata", row["evidence_source"])
                self.assertEqual(row["sample_root_midi"], "null")
            for row in by_sample["gone.wav"]:
                self.assertIn("sample-root-missing", row["evidence_source"])
            self.assertEqual(len(summary["issues"]["missing_sample_bytes"]), 1)

    def test_number_spelling_never_matches_with_root(self):
        with tempfile.TemporaryDirectory() as temp:
            fx = build_sample_root_fixture(Path(temp))
            rows, _ = registry.build_registry(
                fx["samples_root"], fx["manifest"],
                sample_root=fx["sample_root"], repo_root=fx["repo"],
            )
            numeric = [r for r in rows if r["spelling"] == "number"]
            self.assertEqual(len(numeric), 2)
            for row in numeric:
                self.assertEqual(row["verdict"], "unverified")
                self.assertIn(
                    "number-spelling-not-octave-evidence", row["evidence_source"]
                )

    def test_clean_baseline_all_unverified(self):
        with tempfile.TemporaryDirectory() as temp:
            fx = build_sample_root_fixture(Path(temp))
            rows, summary = registry.build_registry(
                fx["samples_root"], fx["manifest"], repo_root=fx["repo"]
            )
            counts = summary["counts"]
            self.assertEqual(len(rows), 21)
            self.assertEqual(counts["match"], 0)
            self.assertEqual(counts["mismatch"], 0)
            self.assertEqual(counts["unverified"], 21)
            self.assertEqual(counts["unverified_reasons"], {"no-audio-bytes": 21})
            self.assertIsNone(counts["sample_root"])
            for row in rows:
                self.assertEqual(row["sample_root_midi"], "null")
                self.assertIn("reason:no-audio-bytes", row["evidence_source"])
                self.assertNotIn("sha256=", row["evidence_source"])

    def test_check_rejects_tampered_match_bytes(self):
        with tempfile.TemporaryDirectory() as temp:
            fx = build_sample_root_fixture(Path(temp))
            rows, _ = registry.build_registry(
                fx["samples_root"], fx["manifest"],
                sample_root=fx["sample_root"], repo_root=fx["repo"],
            )
            registry.write_registry(rows, fx["registry_csv"])
            items, _, _ = registry.load_manifest(fx["manifest"])
            clean = registry.validate_rows(
                rows, items, fx["repo"], sample_root=fx["sample_root"]
            )
            self.assertEqual(clean, [])
            # Tamper the bytes behind a match row: same name, wrong sha.
            (fx["sample_root"] / "assets" / "samples" / "test-inst" / "match.wav").write_bytes(
                make_wav(61)
            )
            errors = registry.validate_rows(
                rows, items, fx["repo"], sample_root=fx["sample_root"]
            )
            self.assertTrue(any("sha256 mismatch" in e for e in errors))
            # Structural check alone (no sample root) still passes: the CSV
            # itself is well-formed; only the byte evidence is stale.
            self.assertEqual(registry.validate_rows(rows, items, fx["repo"]), [])

    def test_cli_generate_and_check_with_sample_root(self):
        with tempfile.TemporaryDirectory() as temp:
            fx = build_sample_root_fixture(Path(temp))
            rc = registry.main(
                [
                    "generate",
                    "--samples-root", str(fx["samples_root"]),
                    "--manifest", str(fx["manifest"]),
                    "--registry", str(fx["registry_csv"]),
                    "--report", str(fx["report"]),
                    "--sample-root", str(fx["sample_root"]),
                ]
            )
            self.assertEqual(rc, 0)
            rows = registry.load_registry(fx["registry_csv"])
            self.assertEqual(
                sum(1 for r in rows if r["verdict"] == "match"), 4
            )
            self.assertIn("sha256-mismatch", fx["report"].read_text())
            rc = registry.main(
                [
                    "check",
                    "--registry", str(fx["registry_csv"]),
                    "--manifest", str(fx["manifest"]),
                    "--sample-root", str(fx["sample_root"]),
                ]
            )
            self.assertEqual(rc, 0)
            # The env var is honored when the flag is absent.
            other_csv = Path(temp) / "registry-env.csv"
            other_report = Path(temp) / "report-env.md"
            with mock.patch.dict(
                os.environ,
                {registry.SAMPLE_ROOT_ENV: str(fx["sample_root"])},
            ):
                rc = registry.main(
                    [
                        "generate",
                        "--samples-root", str(fx["samples_root"]),
                        "--manifest", str(fx["manifest"]),
                        "--registry", str(other_csv),
                        "--report", str(other_report),
                    ]
                )
            self.assertEqual(rc, 0)
            env_rows = registry.load_registry(other_csv)
            self.assertEqual(
                sum(1 for r in env_rows if r["verdict"] == "match"), 4
            )


class UnresolvedMacrosTests(unittest.TestCase):
    def test_unresolved_macros_accumulate_across_files(self):
        """Regression (audit 455 F-01): unresolved macros must accumulate.

        Before the fix, build_registry overwrote unresolved_macros with
        each file's expand_macros return value, so only the LAST file's
        list survived. Here the first file (sorted earlier) carries an
        unresolved macro and the last file carries none; the accumulated
        result must still be non-empty.
        """
        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp) / "repo"
            samples = repo / "assets" / "samples"
            samples.mkdir(parents=True)
            (samples / "a-first.sfz").write_text(
                "<region> key=$HH_OPEN_KEY sample=missing.wav\n",
                encoding="utf-8",
            )
            (samples / "z-last.sfz").write_text(
                "<region> key=60 sample=missing.wav\n",
                encoding="utf-8",
            )
            manifest = samples / "manifest.json"
            manifest.write_text(json.dumps({"items": []}), encoding="utf-8")
            self.assertEqual(
                registry.expand_macros(
                    (samples / "z-last.sfz").read_text(encoding="utf-8"), {}
                )[1],
                [],
            )
            _, summary = registry.build_registry(samples, manifest)
            self.assertIn(
                "$HH_OPEN_KEY", summary["issues"]["unresolved_macros"]
            )
            self.assertEqual(
                summary["counts"]["unresolved_macros"],
                len(summary["issues"]["unresolved_macros"]),
            )
            self.assertGreater(summary["counts"]["unresolved_macros"], 0)


class FullCorpusCountsTests(unittest.TestCase):
    def test_numeric_only_file_counts_but_no_rows(self):
        """Regression (audit 513 F-02): the four counts cover all files.

        Before the fix, build_registry skipped numeric-only files before
        the counting loop, so no_sample / silence / unresolved-sample /
        unparsed-key counts only reflected name-spelling files.
        Numeric-only files must contribute to the counts but never to
        registry rows.
        """
        with tempfile.TemporaryDirectory() as temp:
            repo = Path(temp) / "repo"
            samples = repo / "assets" / "samples"
            samples.mkdir(parents=True)
            (samples / "a-numeric.sfz").write_text(
                "<region> key=60 sample=*silence\n"
                "<region> key=61\n"
                "<region> key=62 sample=gone.wav\n"
                "<region> key=$UNDEF sample=present.wav\n",
                encoding="utf-8",
            )
            (samples / "b-name.sfz").write_text(
                "<region> key=c4 sample=present.wav\n",
                encoding="utf-8",
            )
            manifest = samples / "manifest.json"
            manifest.write_text(
                json.dumps(
                    {
                        "items": [
                            {
                                "id": "present.wav",
                                "name": "present.wav",
                                "instrument": "test",
                                "relative_path": "assets/samples/present.wav",
                                "sha256": hashlib.sha256(b"x").hexdigest(),
                                "size_bytes": 1,
                                "license": "CC0-1.0",
                                "commercial_usable": True,
                                "attribution_required": False,
                                "optional": True,
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            rows, summary = registry.build_registry(samples, manifest)
            counts = summary["counts"]
            self.assertEqual(counts["sfz_scanned"], 2)
            self.assertEqual(counts["sfz_numeric_only_skipped"], 1)
            self.assertEqual(counts["silence_regions"], 1)
            self.assertEqual(counts["no_sample_regions"], 1)
            self.assertEqual(counts["unresolved_samples"], 1)
            self.assertEqual(counts["unparsed_keys"], 1)
            self.assertEqual(len(summary["issues"]["unresolved_samples"]), 1)
            self.assertEqual(len(summary["issues"]["unparsed_keys"]), 1)
            # Only the name-spelling file contributes registry rows.
            self.assertEqual(len(rows), 1)
            self.assertEqual(rows[0]["sfz_path"], "assets/samples/b-name.sfz")


if __name__ == "__main__":
    unittest.main()
