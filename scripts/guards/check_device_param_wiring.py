#!/usr/bin/env python3
"""Guard: verify every `*Field` enum in `yeban-dsp/src/device_param.rs` is wired
end-to-end across:
  1. `crates/yeban-engine/src/param.rs` (encode_* / decode_* slot table)
  2. `crates/yeban-engine/src/rt/block.rs` (SetParam real-time dispatch)
  3. `crates/yeban-app/src/engine_host.rs` (`realtime_device_param_slot`)

Variants intentionally excluded from direct RT automation (e.g. tempo-sync or
PDC-latency-changing parameters) must be explicitly documented in
`INTENTIONALLY_NON_RT_VARIANTS` below.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DEVICE_PARAM_RS = ROOT / "crates/yeban-dsp/src/device_param.rs"
ENGINE_PARAM_RS = ROOT / "crates/yeban-engine/src/param.rs"
RT_BLOCK_RS = ROOT / "crates/yeban-engine/src/rt/block.rs"
ENGINE_HOST_RS = ROOT / "crates/yeban-app/src/engine_host.rs"

# Map enum name -> (encode_fn, decode_fn, param_table_const_or_None)
# GateField uses numeric discriminant encoding (`field as u16`) instead of a table.
EXPECTED_WIRING: dict[str, tuple[str, str, str | None]] = {
    "StripField": ("encode_strip_field", "decode_strip_field", None),
    "GateField": ("encode_gate_field", "decode_gate_field", None),
    "ReverbField": ("encode_reverb_field", "decode_reverb_field", "REVERB_FIELDS"),
    "ConvolutionField": ("encode_conv_field", "decode_conv_field", "CONV_FIELDS"),
    "DelayField": ("encode_delay_field", "decode_delay_field", "DELAY_DIRECT_FIELDS"),
    "ModulationField": ("encode_mod_field", "decode_mod_field", "MOD_FIELDS"),
    "SampleDelayField": (
        "encode_sample_delay_field",
        "decode_sample_delay_field",
        "SAMPLE_DELAY_FIELDS",
    ),
    "TapeField": ("encode_tape_field", "decode_tape_field", "TAPE_FIELDS"),
    "ClipperField": ("encode_clipper_field", "decode_clipper_field", "CLIPPER_FIELDS"),
    "AmpCabField": ("encode_amp_cab_field", "decode_amp_cab_field", "AMP_CAB_FIELDS"),
    "MultibandCompField": (
        "encode_multiband_comp_field",
        "decode_multiband_comp_field",
        "MULTIBAND_COMP_FIELDS",
    ),
    "DeEsserField": ("encode_deesser_field", "decode_deesser_field", "DEESSER_FIELDS"),
    "VocalRiderField": (
        "encode_vocal_rider_field",
        "decode_vocal_rider_field",
        "VOCAL_RIDER_DIRECT_FIELDS",
    ),
    "VocalShifterField": (
        "encode_vocal_shifter_field",
        "decode_vocal_shifter_field",
        "VOCAL_SHIFTER_FIELDS",
    ),
    "ExciterField": ("encode_exciter_field", "decode_exciter_field", "EXCITER_FIELDS"),
    "LimiterField": (
        "encode_limiter_field",
        "decode_limiter_field",
        "LIMITER_DIRECT_FIELDS",
    ),
    "TransientField": (
        "encode_transient_field",
        "decode_transient_field",
        "TRANSIENT_FIELDS",
    ),
    "CrusherField": ("encode_crusher_field", "decode_crusher_field", "CRUSHER_FIELDS"),
    "NoiseField": ("encode_noise_field", "decode_noise_field", "NOISE_FIELDS"),
    "CombField": ("encode_comb_field", "decode_comb_field", "COMB_FIELDS"),
}

# Variants intentionally excluded from direct RT SetParam automation.
INTENTIONALLY_NON_RT_VARIANTS: dict[str, set[str]] = {
    "DelayField": {"SyncEnabled", "SyncNum", "SyncDen", "SyncDotted"},
    "VocalRiderField": {"LookaheadMs"},
    "LimiterField": {"Lookahead"},
}


def parse_field_enums(src: str) -> dict[str, list[str]]:
    enums: dict[str, list[str]] = {}
    for m in re.finditer(r"pub enum (\w+Field)\s*\{([^}]+)\}", src, re.S):
        name = m.group(1)
        body = m.group(2)
        variants: list[str] = []
        for line in body.splitlines():
            line = line.split("//", 1)[0].strip()
            if not line or line.startswith("#"):
                continue
            vm = re.match(r"^([A-Z][A-Za-z0-9_]*)\b", line)
            if vm:
                variants.append(vm.group(1))
        enums[name] = variants
    return enums


def parse_const_table_variants(src: str, const_name: str) -> set[str]:
    m = re.search(
        rf"const\s+{re.escape(const_name)}\s*:[^\{{]+\{{(.*?)\}};",
        src,
        re.S,
    )
    if not m:
        return set()
    return set(re.findall(r"\bF::([A-Z][A-Za-z0-9_]*)\b", m.group(1)))


def main() -> int:
    dp_src = DEVICE_PARAM_RS.read_text(encoding="utf-8")
    ep_src = ENGINE_PARAM_RS.read_text(encoding="utf-8")
    rt_src = RT_BLOCK_RS.read_text(encoding="utf-8")
    eh_src = ENGINE_HOST_RS.read_text(encoding="utf-8")

    enums = parse_field_enums(dp_src)
    errors: list[str] = []

    if not enums:
        errors.append("No `*Field` enums found in device_param.rs")

    for enum_name, variants in sorted(enums.items()):
        if enum_name == "DeviceParamField":
            continue
        if enum_name not in EXPECTED_WIRING:
            errors.append(
                f"{enum_name}: missing from EXPECTED_WIRING (wire into param.rs, rt/block.rs, engine_host.rs)"
            )
            continue
        enc_fn, dec_fn, table_const = EXPECTED_WIRING[enum_name]

        if not re.search(rf"pub\s+(?:const\s+)?fn\s+{re.escape(enc_fn)}\(", ep_src):
            errors.append(f"{enum_name}: `pub fn {enc_fn}` not found in yeban-engine/src/param.rs")
        if not re.search(rf"pub\s+(?:const\s+)?fn\s+{re.escape(dec_fn)}\(", ep_src):
            errors.append(f"{enum_name}: `pub fn {dec_fn}` not found in yeban-engine/src/param.rs")
        if f"{dec_fn}(" not in rt_src:
            errors.append(f"{enum_name}: `{dec_fn}(` not dispatched in yeban-engine/src/rt/block.rs")
        if f"{enum_name}::from_name(" not in eh_src or f"{enc_fn}(" not in eh_src:
            errors.append(
                f"{enum_name}: `{enum_name}::from_name` / `{enc_fn}` not wired in yeban-app/src/engine_host.rs"
            )

        if table_const is not None:
            wired = parse_const_table_variants(ep_src, table_const)
            excluded = INTENTIONALLY_NON_RT_VARIANTS.get(enum_name, set())
            missing = sorted(set(variants) - wired - excluded)
            extra = sorted((wired | excluded) - set(variants))
            if missing:
                errors.append(
                    f"{enum_name}: variants missing from {table_const} (and not in INTENTIONALLY_NON_RT_VARIANTS): {missing}"
                )
            if extra:
                errors.append(
                    f"{enum_name}: stale variants in {table_const}/allowlist not in device_param.rs: {extra}"
                )

    if errors:
        print("check_device_param_wiring FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print(f"check_device_param_wiring OK ({len(enums)} *Field enums verified 100%)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
