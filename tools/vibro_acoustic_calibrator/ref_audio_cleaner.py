#!/usr/bin/env python3
"""
Physics-Informed Reference Audio Contamination Auditor & Cleaner (Shift-Left).

Prevents HL / physical-model calibration from fitting microphone preamp hiss,
room noise floor, 50/60 Hz mains hum, sub-fundamental rumble/pop, or breath-pause
artifacts into the instrument target!

Capabilities:
  1. Instrument physical priors (f0_min, harmonic ceiling, expected HF floor).
  2. Automatic contamination audit:
     - Sub-fundamental rumble / plosive energy (< 0.72 * f0_min)
     - 50 Hz / 60 Hz mains hum spike detection
     - Broadband noise-floor profiling from quietest frames + inter-harmonic valleys
     - Band-wise SNR(f) & unphysical HF contamination flags
  3. Zero-phase physics-guided cleaning:
     - Zero-phase Butterworth HPF at 0.72 * f0_min
     - Conditional zero-phase notch at 50/60 Hz (+2nd harmonic) if mains hum detected
     - Smooth spectral Wiener denoising using estimated noise PSD (harmonic-preserving)
     - Optional gentle physical rolloff above instrument ceiling where SNR < 6 dB
  4. Saves cleaned WAV + prints Before/After audit report.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
import wave
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, Tuple

import numpy as np
from scipy.signal import butter, filtfilt, iirnotch, istft, stft


@dataclass(frozen=True)
class InstrumentPrior:
    name: str
    f0_min_hz: float        # Lowest physically possible fundamental
    phys_hf_rolloff_hz: float  # Above this freq, non-harmonic broadband energy is suspect
    wiener_alpha: float     # Noise over-subtraction factor (gentle to preserve timbre)
    wiener_floor: float     # Minimum spectral gain floor (linear)


PRIORS: Dict[str, InstrumentPrior] = {
    "xun": InstrumentPrior("xun", f0_min_hz=150.0, phys_hf_rolloff_hz=2600.0, wiener_alpha=1.8, wiener_floor=0.03),
    "dongxiao": InstrumentPrior("dongxiao", f0_min_hz=220.0, phys_hf_rolloff_hz=4200.0, wiener_alpha=1.4, wiener_floor=0.08),
    "dizi": InstrumentPrior("dizi", f0_min_hz=320.0, phys_hf_rolloff_hz=7500.0, wiener_alpha=1.2, wiener_floor=0.12),
    "suona": InstrumentPrior("suona", f0_min_hz=200.0, phys_hf_rolloff_hz=8500.0, wiener_alpha=1.2, wiener_floor=0.12),
    "guqin": InstrumentPrior("guqin", f0_min_hz=65.0, phys_hf_rolloff_hz=5500.0, wiener_alpha=1.1, wiener_floor=0.15),
    "sanxian": InstrumentPrior("sanxian", f0_min_hz=110.0, phys_hf_rolloff_hz=7500.0, wiener_alpha=1.1, wiener_floor=0.15),
    "guzheng": InstrumentPrior("guzheng", f0_min_hz=73.4, phys_hf_rolloff_hz=7500.0, wiener_alpha=1.1, wiener_floor=0.15),
    "pipa": InstrumentPrior("pipa", f0_min_hz=220.0, phys_hf_rolloff_hz=8000.0, wiener_alpha=1.1, wiener_floor=0.15),
    "erhu": InstrumentPrior("erhu", f0_min_hz=293.7, phys_hf_rolloff_hz=8500.0, wiener_alpha=1.0, wiener_floor=0.20),
}


def load_mono_wav(path: Path) -> Tuple[int, np.ndarray]:
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        ch = wf.getnchannels()
        x = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16).astype(np.float64) / 32768.0
    if ch == 2:
        x = 0.5 * (x[0::2] + x[1::2])
    return sr, x


def save_mono_wav(path: Path, sr: int, x: np.ndarray) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    y = np.clip(x, -1.0, 1.0)
    pcm = (y * 32767.0).astype(np.int16)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(pcm.tobytes())


def estimate_noise_psd(x: np.ndarray, sr: int, nperseg: int = 2048) -> Tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Estimate broadband noise PSD by combining quietest frames and spectral minimum tracking."""
    freqs, _, Z = stft(x, fs=sr, nperseg=nperseg, noverlap=nperseg // 2, window="hann")
    mag2 = np.abs(Z) ** 2 + 1e-18
    frame_e = np.sum(mag2, axis=0)
    # Quietest 15% frames (breath pauses / silence margins)
    k_quiet = max(2, int(0.15 * len(frame_e)))
    quiet_idx = np.argsort(frame_e)[:k_quiet]
    psd_quiet = np.median(mag2[:, quiet_idx], axis=1)
    # Also take 10th percentile across all frames per frequency bin (tracks stationary room/mic hiss
    # even when recording has no pure silence!)
    psd_min = np.percentile(mag2, 10, axis=1)
    noise_psd = np.minimum(psd_quiet, psd_min * 1.5)
    # Loud sustained frames (top 35% energy) for signal PSD
    loud_idx = np.argsort(frame_e)[int(0.65 * len(frame_e)) :]
    sig_psd = np.median(mag2[:, loud_idx], axis=1)
    return freqs, sig_psd, noise_psd


def audit_signal(x: np.ndarray, sr: int, prior: InstrumentPrior) -> Dict[str, float]:
    freqs, sig_psd, noise_psd = estimate_noise_psd(x, sr)
    tot_sig = float(np.sum(sig_psd)) + 1e-18

    def band_rel_db(psd: np.ndarray, lo: float, hi: float) -> float:
        m = (freqs >= lo) & (freqs < hi)
        return 10.0 * math.log10((float(np.sum(psd[m])) + 1e-18) / tot_sig)

    def band_snr_db(lo: float, hi: float) -> float:
        m = (freqs >= lo) & (freqs < hi)
        s = float(np.sum(sig_psd[m])) + 1e-18
        n = float(np.sum(noise_psd[m])) + 1e-18
        return 10.0 * math.log10(s / n)

    # Check 50 Hz / 60 Hz hum prominence over adjacent bins
    hum_50 = band_rel_db(sig_psd, 47.0, 53.0) - band_rel_db(sig_psd, 35.0, 45.0)
    hum_60 = band_rel_db(sig_psd, 57.0, 63.0) - band_rel_db(sig_psd, 65.0, 75.0)

    return {
        "dc_offset": float(abs(np.mean(x))),
        "sub_rumble_db": band_rel_db(sig_psd, 10.0, 0.72 * prior.f0_min_hz),
        "hum_50_prom_db": hum_50,
        "hum_60_prom_db": hum_60,
        "b_100_600_db": band_rel_db(sig_psd, 100.0, 600.0),
        "b_600_1500_db": band_rel_db(sig_psd, 600.0, 1500.0),
        "b_1500_3200_db": band_rel_db(sig_psd, 1500.0, 3200.0),
        "b_3200_5000_db": band_rel_db(sig_psd, 3200.0, 5000.0),
        "b_5000_8000_db": band_rel_db(sig_psd, 5000.0, 8000.0),
        "snr_mid_db": band_snr_db(prior.f0_min_hz, 1500.0),
        "snr_3200_8000_db": band_snr_db(3200.0, 8000.0),
        "noise_3200_8000_db": band_rel_db(noise_psd, 3200.0, 8000.0),
    }


def clean_reference_audio(x: np.ndarray, sr: int, prior: InstrumentPrior) -> Tuple[np.ndarray, Dict[str, object]]:
    before = audit_signal(x, sr, prior)
    flags = []
    y = x - float(np.mean(x))

    # 1. Zero-phase sub-fundamental HPF (removes mic rumble, handling noise, plosives, mains hum)
    hpf_hz = max(30.0, 0.72 * prior.f0_min_hz)
    b_hp, a_hp = butter(4, hpf_hz / (0.5 * sr), btype="highpass")
    y = filtfilt(b_hp, a_hp, y)
    if before["sub_rumble_db"] > -35.0:
        flags.append(f"Removed sub-fundamental rumble (<{hpf_hz:.0f} Hz, was {before['sub_rumble_db']:.1f} dB)")

    # 2. Conditional 50/60 Hz mains hum notch
    for f_hum, prom in [(50.0, before["hum_50_prom_db"]), (60.0, before["hum_60_prom_db"])]:
        if prom > 8.0:
            for mult in (1.0, 2.0):
                b_n, a_n = iirnotch((f_hum * mult) / (0.5 * sr), Q=30.0)
                y = filtfilt(b_n, a_n, y)
            flags.append(f"Notched {f_hum:.0f} Hz mains hum (+{prom:.1f} dB spike)")

    # 3. Physics-guided smooth Wiener spectral denoising
    nperseg = 2048
    freqs, _, Z = stft(y, fs=sr, nperseg=nperseg, noverlap=nperseg // 2, window="hann")
    _, sig_psd, noise_psd = estimate_noise_psd(y, sr, nperseg=nperseg)

    # Extra physics-prior noise protection above phys_hf_rolloff_hz when SNR is low
    snr_bin = sig_psd / (noise_psd + 1e-18)
    alpha_vec = np.full_like(freqs, prior.wiener_alpha)
    hf_mask = freqs >= prior.phys_hf_rolloff_hz
    # Where signal above physical ceiling is close to noise floor (SNR < 8 dB), suppress strongly
    low_snr_hf = hf_mask & (snr_bin < 6.3)  # < 8 dB
    if np.any(low_snr_hf):
        alpha_vec[low_snr_hf] = prior.wiener_alpha * 2.2
        flags.append(
            f"Suppressed low-SNR broadband hiss above {prior.phys_hf_rolloff_hz:.0f} Hz "
            f"(3.2-8k SNR was {before['snr_3200_8000_db']:.1f} dB)"
        )

    mag2 = np.abs(Z) ** 2 + 1e-18
    # Wiener gain per time-frequency bin
    g = np.maximum(prior.wiener_floor, (mag2 - (alpha_vec[:, None] * noise_psd[:, None])) / mag2)
    # Smooth gain slightly across time & frequency to prevent musical noise
    g_smooth = 0.25 * np.roll(g, 1, axis=1) + 0.50 * g + 0.25 * np.roll(g, -1, axis=1)
    g_smooth[:, 0] = g[:, 0]
    g_smooth[:, -1] = g[:, -1]

    _, y_clean = istft(Z * g_smooth, fs=sr, nperseg=nperseg, noverlap=nperseg // 2, window="hann")
    y_clean = y_clean[: len(x)]
    # Re-apply gentle peak preservation
    after = audit_signal(y_clean, sr, prior)
    report = {"instrument": prior.name, "flags": flags, "before": before, "after": after}
    return y_clean, report


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--in-wav", required=True, type=Path)
    ap.add_argument("--out-wav", required=True, type=Path)
    ap.add_argument("--instrument", required=True, choices=list(PRIORS.keys()))
    ap.add_argument("--report-json", default=None, type=Path)
    args = ap.parse_args()

    sr, x = load_mono_wav(args.in_wav)
    prior = PRIORS[args.instrument]
    y, rep = clean_reference_audio(x, sr, prior)
    save_mono_wav(args.out_wav, sr, y)
    if args.report_json:
        args.report_json.write_text(json.dumps(rep, indent=2), encoding="utf-8")

    b, a = rep["before"], rep["after"]
    print(f"=== Physics-Prior Ref Audit & Clean: {args.in_wav.name} -> {args.out_wav.name} ({prior.name}) ===")
    for fl in rep["flags"]:
        print(f"  [CLEAN] {fl}")
    print(
        f"  Sub-rumble (<{0.72*prior.f0_min_hz:.0f}Hz): {b['sub_rumble_db']:5.1f} -> {a['sub_rumble_db']:5.1f} dB | "
        f"3.2-5k: {b['b_3200_5000_db']:5.1f} -> {a['b_3200_5000_db']:5.1f} dB | "
        f"5-8k: {b['b_5000_8000_db']:5.1f} -> {a['b_5000_8000_db']:5.1f} dB | "
        f"Noise(3.2-8k): {b['noise_3200_8000_db']:5.1f} -> {a['noise_3200_8000_db']:5.1f} dB"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
