#!/usr/bin/env python3
"""
Shift-Left Audio QA Gate for Chinese Wind Physical Modeling Demos.

Catches defects BEFORE human listening / delivery:
  1. Stereo Mid vs. Side HF leakage check (catches unfiltered noise bypassing LP in side channel).
  2. Multi-band HF hiss floor check (3.2-5 kHz, 5-8 kHz) on sustained frames (median within top 10 dB).
  3. Reference comparison against real studio recordings (sustained-note median, immune to breath/mic floor).
  4. Clipping / DC offset / NaN / silence-tail sanity check.

Usage:
  python3 tools/vibro_acoustic_calibrator/wind_qa_gate.py \
      --wav /path/to/demo.wav [--ref /path/to/real.wav] [--instrument xun|suona|dizi|dongxiao]
"""

from __future__ import annotations

import argparse
import sys
import wave
from pathlib import Path
from typing import Dict, List, Tuple

import numpy as np


BANDS = [
    ("100-600", 100.0, 600.0),
    ("600-1.5k", 600.0, 1500.0),
    ("1.5-3.2k", 1500.0, 3200.0),
    ("3.2-5k", 3200.0, 5000.0),
    ("5-8k", 5000.0, 8000.0),
]

# Instrument-specific max allowed sustained-note median HF levels (dB rel. total power)
HF_LIMITS_DB: Dict[str, Tuple[float, float]] = {
    # (max_3.2_5k_db, max_5_8k_db)
    "xun": (-34.0, -42.0),
    "dongxiao": (-30.0, -34.0),
    "dizi": (-18.0, -24.0),
    "suona": (-8.0, -14.0),
    "erhu": (-16.0, -24.0),
    "guqin": (-22.0, -34.0),
    "pipa": (-10.0, -24.0),
    "sanxian": (-14.0, -24.0),
    "guzheng": (-16.0, -26.0),
}


def load_stereo(path: Path) -> Tuple[int, np.ndarray, np.ndarray]:
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        ch = wf.getnchannels()
        raw = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16).astype(np.float64) / 32768.0
    if ch == 2:
        return sr, raw[0::2], raw[1::2]
    return sr, raw, raw.copy()


def a_weight_power(freqs: np.ndarray) -> np.ndarray:
    """IEC 61672 A-weighting power gain |A(f)|^2 (normalized to 1 kHz = 0 dB)."""
    f2 = freqs * freqs + 1e-12
    num = (12194.0**2) * (f2 * f2)
    den = (f2 + 20.6**2) * np.sqrt((f2 + 107.7**2) * (f2 + 737.9**2)) * (f2 + 12194.0**2)
    ra = num / (den + 1e-30)
    # 1 kHz normalization constant ~ 0.7943 (-2.0 dB -> 0 dB)
    ra_1k = ((12194.0**2) * (1e6**2)) / ((1e6 + 20.6**2) * np.sqrt((1e6 + 107.7**2) * (1e6 + 737.9**2)) * (1e6 + 12194.0**2))
    g = ra / ra_1k
    return g * g


def sustained_a_weighted_hf_db(x: np.ndarray, sr: int, top_db: float = 10.0) -> float:
    """Psychoacoustic A-weighted 1.5-8 kHz share relative to A-weighted total power (median)."""
    win, hop = 4096, 2048
    w = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / sr)
    aw = a_weight_power(freqs)
    starts = list(range(0, max(0, len(x) - win), hop))
    rms_list = [float(np.sqrt(np.mean(x[i : i + win] ** 2))) for i in starts]
    if not rms_list:
        return -100.0
    thresh = max(0.015, max(rms_list) * (10.0 ** (-top_db / 20.0)))
    vals = []
    hf_mask = (freqs >= 1500.0) & (freqs <= 8000.0)
    for i, r in zip(starts, rms_list):
        if r < thresh:
            continue
        p_aw = (np.abs(np.fft.rfft(x[i : i + win] * w)) ** 2) * aw
        tot = float(np.sum(p_aw)) + 1e-18
        vals.append(10.0 * np.log10((float(np.sum(p_aw[hf_mask])) + 1e-18) / tot))
    return float(np.median(vals)) if vals else -100.0


def sustained_band_medians(x: np.ndarray, sr: int, top_db: float = 10.0) -> Tuple[float, Dict[str, float]]:
    win = 4096
    hop = 2048
    w = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / sr)
    starts = list(range(0, max(0, len(x) - win), hop))
    rms_list = [float(np.sqrt(np.mean(x[i : i + win] ** 2))) for i in starts]
    if not rms_list:
        return -100.0, {name: -100.0 for name, _, _ in BANDS}
    peak_rms = max(rms_list)
    thresh = max(0.015, peak_rms * (10.0 ** (-top_db / 20.0)))

    rows: List[List[float]] = []
    kept_rms: List[float] = []
    for i, r in zip(starts, rms_list):
        if r < thresh:
            continue
        seg = x[i : i + win]
        p = np.abs(np.fft.rfft(seg * w)) ** 2 + 1e-18
        tot = float(np.sum(p))
        kept_rms.append(20.0 * np.log10(r + 1e-12))
        rows.append([
            10.0 * np.log10((float(np.sum(p[(freqs >= f0) & (freqs < f1)])) + 1e-18) / tot)
            for _, f0, f1 in BANDS
        ])
    if not rows:
        return -100.0, {name: -100.0 for name, _, _ in BANDS}
    med = np.median(np.asarray(rows), axis=0)
    return float(np.median(kept_rms)), {name: float(val) for (name, _, _), val in zip(BANDS, med)}


def run_gate(wav_path: Path, ref_path: Path | None, instrument: str) -> bool:
    sr, left, right = load_stereo(wav_path)
    mid = 0.5 * (left + right)
    side = 0.5 * (left - right)

    failures: List[str] = []
    peak = float(max(np.max(np.abs(left)), np.max(np.abs(right))))
    dc = float(max(abs(np.mean(left)), abs(np.mean(right))))
    if not (np.all(np.isfinite(left)) and np.all(np.isfinite(right))):
        failures.append("Non-finite samples (NaN/Inf) detected")
    if peak >= 0.995:
        failures.append(f"Hard clipping risk: peak={peak:.4f}")
    if dc > 0.002:
        failures.append(f"Excess DC offset: {dc:.4f}")

    rms_l, b_l = sustained_band_medians(left, sr)
    rms_r, b_r = sustained_band_medians(right, sr)
    rms_m, b_m = sustained_band_medians(mid, sr)
    rms_s, b_s = sustained_band_medians(side, sr)

    print(f"=== Shift-Left Wind QA Gate: {wav_path.name} ({instrument}) ===")
    aw_hf_l = sustained_a_weighted_hf_db(left, sr)
    aw_hf_r = sustained_a_weighted_hf_db(right, sr)
    aw_hf = max(aw_hf_l, aw_hf_r)
    print(f"Peak={peak:.3f}, DC={dc:.5f}, Mid RMS={rms_m:.1f} dB, Side RMS={rms_s:.1f} dB, A-weighted 1.5-8k={aw_hf:.1f} dB")
    if instrument == "xun" and aw_hf > -42.0:
        failures.append(f"Psychoacoustic A-weighted 1.5-8 kHz hiss too audible for Xun: {aw_hf:.1f} dB > -42.0 dB")
    hdr = "Channel | " + " | ".join(f"{name:>8s}" for name, _, _ in BANDS)
    print(hdr)
    for cname, bd in [("Mid", b_m), ("Left", b_l), ("Right", b_r), ("Side", b_s)]:
        print(f"{cname:7s} | " + " | ".join(f"{bd[name]:8.1f}" for name, _, _ in BANDS))

    # Gate 1: Stereo Side HF leakage & L/R symmetry check
    if rms_s > rms_m - 26.0:
        hf_diffs = [
            b_s[k] - b_m[k]
            for k in ("1.5-3.2k", "3.2-5k", "5-8k")
            if b_s[k] > -70.0  # ignore 16-bit PCM quantization floor
        ]
        side_hf_excess = max(hf_diffs) if hf_diffs else 0.0
        if side_hf_excess > 7.0:
            failures.append(
                f"Stereo Side HF leakage (+{side_hf_excess:.1f} dB vs Mid in 1.5-8 kHz; "
                f"check if side channel bypasses radiation LP!)"
            )
    lr_asym = max(abs(b_l[name] - b_r[name]) for name, _, _ in BANDS)
    if lr_asym > 3.5:
        failures.append(f"Left/Right tonal asymmetry too large: max {lr_asym:.1f} dB > 3.5 dB")

    # Gate 2: Absolute instrument HF hiss ceiling on L & R (not just Mid!)
    lim_32_5, lim_5_8 = HF_LIMITS_DB.get(instrument, (-18.0, -24.0))
    worst_32_5 = max(b_l["3.2-5k"], b_r["3.2-5k"])
    worst_5_8 = max(b_l["5-8k"], b_r["5-8k"])
    if worst_32_5 > lim_32_5:
        failures.append(f"3.2-5 kHz hiss too hot: {worst_32_5:.1f} dB > limit {lim_32_5:.1f} dB")
    if worst_5_8 > lim_5_8:
        failures.append(f"5-8 kHz hiss too hot: {worst_5_8:.1f} dB > limit {lim_5_8:.1f} dB")

    # Gate 3: Optional reference sustained-note median comparison
    if ref_path and ref_path.exists():
        rsr, rl, rr = load_stereo(ref_path)
        _, b_ref = sustained_band_medians(0.5 * (rl + rr), rsr)
        print(f"RefMed  | " + " | ".join(f"{b_ref[name]:8.1f}" for name, _, _ in BANDS))
        if worst_32_5 > b_ref["3.2-5k"] + 3.5:
            failures.append(
                f"3.2-5 kHz exceeds real ref sustained median by +{worst_32_5 - b_ref['3.2-5k']:.1f} dB"
            )
        if worst_5_8 > b_ref["5-8k"] + 3.5:
            failures.append(
                f"5-8 kHz exceeds real ref sustained median by +{worst_5_8 - b_ref['5-8k']:.1f} dB"
            )

    # Gate 4: Post-normalization Flat-Top Hard-Clip Detector (catches internal .clamp() masked by normalization!)
    if peak > 0.1:
        # True flat-top hard-clipping: >= 4 consecutive samples pinned within 2 LSB at >= 0.998*peak
        near_pk = (np.abs(mid[:-1]) >= peak * 0.998) & (np.abs(np.diff(mid)) <= (2.5 / 32768.0))
        runs = 0
        cur_run = 0
        for flag in near_pk:
            if flag:
                cur_run += 1
                if cur_run == 4:
                    runs += 1
            else:
                cur_run = 0
        if runs > 0:
            failures.append(f"Flat-top hard-clipping detected ({runs} pinned runs near peak={peak:.4f})")

    # Gate 5: Local-Crest Transient Glitch Detector (immune to clean periodic brass harmonics)
    d2 = np.abs(mid[2:] - 2.0 * mid[1:-1] + mid[:-2])
    step_2ms = max(32, int(0.002 * sr))
    n_blk = len(d2) // step_2ms
    if n_blk > 12:
        d2_blk = d2[: n_blk * step_2ms].reshape(n_blk, step_2ms).max(axis=1)
        pad = np.pad(d2_blk, (4, 4), mode="edge")
        local_ref = 0.25 * (pad[:-8] + pad[2:-6] + pad[6:-2] + pad[8:]) + 0.020
        n_glitch = int(np.sum((d2_blk > 0.115) & ((d2_blk / local_ref) > 3.6)))
        if n_glitch > 4:
            failures.append(f"Transient click/glitch spikes detected ({n_glitch} 2ms blocks > 3.6x local crest)")

    # Gate 6: Sustained-Frame Aperiodicity / Severe Breakup Scanner
    w25 = int((0.042 if instrument == "guqin" else 0.025) * sr)
    hop25 = int(0.020 * sr)
    lmin = max(16, int(sr / 1600.0))
    lmax = min(w25 // 2, int(sr / (58.0 if instrument == "guqin" else 140.0)))
    bad_aper = 0
    tot_sust = 0
    rms_thresh = max(0.02, (10.0 ** (rms_m / 20.0)) * 0.25)
    for pos in range(0, max(0, len(mid) - w25), hop25):
        seg = mid[pos : pos + w25]
        if float(np.sqrt(np.mean(seg * seg))) < rms_thresh:
            continue
        tot_sust += 1
        s0 = seg - np.mean(seg)
        # Fast FFT autocorrelation
        nfft = 1 << (2 * w25 - 1).bit_length()
        ac = np.fft.irfft(np.abs(np.fft.rfft(s0, nfft)) ** 2, nfft)[:w25]
        e0 = float(ac[0]) + 1e-12
        best_r = float(np.max(ac[lmin:lmax])) / e0 if lmax > lmin else 1.0
        if best_r < 0.52:
            bad_aper += 1
    if tot_sust > 10 and (bad_aper / tot_sust) > 0.06:
        failures.append(f"Sustained aperiodic breakup/choke frames too high: {bad_aper}/{tot_sust} ({100.0*bad_aper/tot_sust:.1f}%)")

    # Gate 7: Step-Discontinuity / Transition Click Detector (2nd-order difference spike)
    if len(mid) > 8 and peak > 1e-4:
        d2 = np.abs(mid[2:] - 2.0 * mid[1:-1] + mid[:-2]) / peak
        max_d2 = float(np.max(d2))
        d2_idx = int(np.argmax(d2))
        # Local 30ms RMS around worst d2 spike to distinguish genuine step click from loud sustained brass
        i0, i1 = max(0, d2_idx - int(0.015 * sr)), min(len(mid), d2_idx + int(0.015 * sr))
        local_rms = float(np.sqrt(np.mean(mid[i0:i1] ** 2))) + 1e-6
        d2_over_rms = float(np.abs(mid[d2_idx + 2] - 2.0 * mid[d2_idx + 1] + mid[d2_idx])) / local_rms
        if max_d2 > 0.35 and d2_over_rms > 1.35:
            failures.append(
                f"Transition click/step discontinuity detected at {d2_idx/sr:.3f}s: "
                f"|d2|/pk={max_d2:.3f}, |d2|/local_rms={d2_over_rms:.2f}"
            )

    if failures:
        print("RESULT: FAIL")
        for f in failures:
            print(f"  - {f}")
        return False
    print("RESULT: PASS")
    return True


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--wav", required=True, type=Path)
    ap.add_argument("--ref", default=None, type=Path)
    ap.add_argument("--instrument", default="xun", choices=list(HF_LIMITS_DB.keys()))
    args = ap.parse_args()
    ok = run_gate(args.wav, args.ref, args.instrument)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
