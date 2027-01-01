#!/usr/bin/env python3
"""
End-to-End Heuristic Learning (CMA-ES) for Xun (陶埙):
Jointly optimizes ALL 32 parameters:
  -  9 Body & Helmholtz Cavity Physics (XunParams)
  - 14 Acoustic Radiation, Silky Edge-Tone Air-Halo, Register Balance & Smoothing (XunRadiationParams)
  -  9 Envelope & Playing Technique Controls (breath, attack, release, legato dip, scoop, vibrato)
directly against REAL studio Xun recording (full 5.96s phrase xun_0.wav) + low-G3 register balance & Q1..Q4 purity!
"""

from __future__ import annotations

import json
import math
import struct
import subprocess
import time
from pathlib import Path
from typing import List, Tuple

import numpy as np
from scipy.io import wavfile

from calibrator import _erb_edges, cma_es_optimize
from ref_audio_cleaner import PRIORS, clean_reference_audio

FS = 48000
BIN_PATH = Path("/tmp/yeban_target/release/examples/wind_hl_phrase_eval")
REF_XUN = Path("/tmp/wind_real_hl/xun_0.wav")
OUT_JSON = Path("/tmp/wind_real_hl/xun_full_hl_params.json")


def load_wav(path: Path) -> np.ndarray:
    sr, d = wavfile.read(path)
    assert sr == FS, f"expected {FS}, got {sr}"
    x = d.astype(np.float64) / 32768.0
    if x.ndim == 2:
        x = x.mean(axis=1)
    x_clean, _rep = clean_reference_audio(x, FS, PRIORS["xun"])
    return x_clean


def frame_rms_db(x: np.ndarray, hop: int = 960, win: int = 1920) -> np.ndarray:
    n_f = max(1, (len(x) - win) // hop + 1)
    out = np.zeros(n_f)
    for i in range(n_f):
        seg = x[i * hop : i * hop + win]
        out[i] = 20.0 * math.log10(float(np.sqrt(np.mean(seg * seg))) + 1e-5)
    return out


def mean_erb_and_bands_xun(x: np.ndarray, top_db: float = 10.0, n_bands: int = 24):
    """Extract timbre on sustained high-SNR frames (within top_db of peak frame RMS)
    using frame-wise MEDIAN so quiet breath/mic-floor frames never inflate >3.5 kHz targets."""
    hop = 2048
    win = 4096
    w = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / FS)
    edges = _erb_edges(120.0, 8000.0, n_bands)
    frame_rms = []
    starts = list(range(0, max(0, len(x) - win), hop))
    for i in starts:
        seg = x[i : i + win]
        frame_rms.append(float(np.sqrt(np.mean(seg * seg))))
    if not frame_rms:
        return np.full(n_bands, -10.0), np.zeros(4), 0.0
    peak_rms = max(frame_rms)
    thresh = max(0.04, peak_rms * (10.0 ** (-top_db / 20.0)))

    erb_rows = []
    band_rows = []
    sc_vals = []
    for i, r in zip(starts, frame_rms):
        if r < thresh:
            continue
        seg = x[i : i + win]
        p = np.abs(np.fft.rfft(seg * w)) ** 2 + 1e-18
        tot = float(np.sum(p))
        p_norm = p / tot
        sc_vals.append(float(np.sum(freqs * p_norm)))
        erb_rows.append([
            math.log10(float(np.sum(p_norm[(freqs >= edges[b]) & (freqs < edges[b + 1])])) + 1e-10)
            for b in range(n_bands)
        ])
        band_rows.append([
            float(np.sum(p_norm[freqs < 600.0])),
            float(np.sum(p_norm[(freqs >= 600.0) & (freqs < 1500.0)])),
            float(np.sum(p_norm[(freqs >= 1500.0) & (freqs < 3500.0)])),
            float(np.sum(p_norm[freqs >= 3500.0])),
        ])
    if not erb_rows:
        return np.full(n_bands, -10.0), np.zeros(4), 0.0
    return (
        np.median(np.asarray(erb_rows), axis=0),
        np.median(np.asarray(band_rows), axis=0),
        float(np.median(sc_vals)),
    )


def mr_stft_log_frames(x: np.ndarray, nfft: int = 2048, hop: int = 1024) -> np.ndarray:
    w = np.hanning(nfft)
    n_f = max(1, (len(x) - nfft) // hop + 1)
    freqs = np.fft.rfftfreq(nfft, 1.0 / FS)
    edges = _erb_edges(120.0, 8000.0, 24)
    mat = np.zeros((n_f, 24))
    for i in range(n_f):
        seg = x[i * hop : i * hop + nfft]
        if len(seg) < nfft:
            break
        p = np.abs(np.fft.rfft(seg * w)) ** 2 + 1e-14
        for b in range(24):
            m = (freqs >= edges[b]) & (freqs < edges[b + 1])
            mat[i, b] = math.log10(float(np.sum(p[m])) + 1e-10)
    return mat


def check_xun_purity(seg: np.ndarray, f0: float) -> Tuple[float, float, float]:
    """Check fundamental dominance, clay purity (no buzz H2/H3), and zero subharmonics."""
    nfft = 8192
    if len(seg) < nfft:
        return 40.0, 40.0, -60.0
    rms = float(np.sqrt(np.mean(seg * seg)))
    rms_db = 20.0 * math.log10(rms + 1e-9)
    if rms < 0.006:
        return 60.0, 60.0, rms_db
    w = seg[:nfft] * np.hanning(nfft)
    p = np.abs(np.fft.rfft(w)) ** 2 + 1e-18
    freqs = np.fft.rfftfreq(nfft, 1.0 / FS)

    def pk_db(fc, bw_frac=0.06):
        m = (freqs >= fc * (1.0 - bw_frac)) & (freqs <= fc * (1.0 + bw_frac))
        return 10.0 * math.log10(float(np.max(p[m])) + 1e-18) if np.any(m) else -100.0

    h1 = pk_db(f0)
    h2 = pk_db(2.0 * f0)
    h3 = pk_db(3.0 * f0)
    ref = max(h1, h2, h3)

    # Fundamental must dominate (H1 == 0 dB)
    fund_pen = max(0.0, -1.0 - (h1 - ref)) * 5.0
    # Real Xun clay purity: H2 around -20..-40 dB (penalize buzz H2 > -17 dB), H3 < -22 dB
    h2_pen = max(0.0, (h2 - ref) + 17.0) * 1.8
    h3_pen = max(0.0, (h3 - ref) + 22.0) * 2.2
    # Subharmonics (0.5, 1.5, 2.5)*f0 must stay < -44 dB
    subs = [pk_db((k + 0.5) * f0) - ref for k in range(3)]
    sub_pen = max(0.0, max(subs) + 44.0) * 2.0
    return sub_pen, fund_pen + h2_pen + h3_pen, rms_db


NAMES = [
    # 0..8: XunParams
    "q_helm_0", "r_emb_area", "b_jet_soft", "eta_bias_0", "r_vortex_nl",
    "kappa_turb", "fc1_ratio", "fc2_ratio", "alpha_clay_hf",
    # 9..22: XunRadiationParams
    "drive_gain_scale", "pm_exp", "mode_fb_gain", "clay_rad_gain",
    "du_dt_gain", "p_cav_gain", "reg_bal_exp", "air_band_hz",
    "air_band_q", "air_halo_gain", "rad_lp_hz", "pm_atk_alpha",
    "pm_rel_alpha", "hole_legato_alpha",
    # 23..31: Envelope & Playing Technique Controls
    "breath_base", "atk_s", "rel_s", "legato_dip_depth", "legato_dip_s",
    "scoop_cents", "scoop_s", "vib_rate_hz", "vib_pm_depth",
]

BOUNDS = [
    # 0..8: XunParams
    (50.0, 62.0),       # q_helm_0 (high-Q clay cavity ringdown)
    (1.4, 3.4),         # r_emb_area
    (0.20, 0.54),       # b_jet_soft
    (-0.22, 0.28),      # eta_bias_0
    (0.25, 0.80),       # r_vortex_nl (low damping for long tail)
    (0.001, 0.0045),    # kappa_turb (zero hiss physical ceiling)
    (2.3, 3.5),         # fc1_ratio
    (3.6, 5.2),         # fc2_ratio
    (0.15, 0.85),       # alpha_clay_hf
    # 9..22: XunRadiationParams
    (0.38, 0.52),       # drive_gain_scale (low extinction threshold)
    (0.55, 0.92),       # pm_exp
    (0.005, 0.055),     # mode_fb_gain
    (0.02, 0.28),       # clay_rad_gain
    (0.10, 0.65),       # du_dt_gain
    (0.30, 0.90),       # p_cav_gain
    (0.40, 1.85),       # reg_bal_exp
    (700.0, 1400.0),    # air_band_hz (warm cavity breath only, never 2-4 kHz hiss)
    (0.50, 1.40),       # air_band_q
    (0.0, 0.0002),      # air_halo_gain (disabled synthetic hiss bypass)
    (1800.0, 2450.0),   # rad_lp_hz (closed clay vessel acoustic cutoff)
    (0.0012, 0.012),    # pm_atk_alpha
    (0.0006, 0.005),    # pm_rel_alpha
    (0.003, 0.022),     # hole_legato_alpha
    # 23..31: Envelope & Playing Technique Controls
    (0.58, 0.92),       # breath_base
    (0.04, 0.22),       # atk_s
    (0.22, 0.85),       # rel_s
    (0.02, 0.32),       # legato_dip_depth
    (0.03, 0.14),       # legato_dip_s
    (-40.0, 10.0),      # scoop_cents
    (0.025, 0.16),      # scoop_s
    (3.6, 5.8),         # vib_rate_hz
    (0.02, 0.13),       # vib_pm_depth
]

INIT_VALS = [
    46.0, 2.6, 0.34, 0.08, 0.65, 0.022, 3.05, 3.95, 0.65,
    0.34, 0.72, 0.028, 0.12, 0.35, 0.65, 1.05, 2600.0, 0.90, 0.055, 4800.0, 0.004, 0.0018, 0.011,
    0.78, 0.10, 0.48, 0.12, 0.07, -14.0, 0.06, 4.6, 0.055,
]


def encode_u(vals: List[float]) -> np.ndarray:
    u = np.zeros(len(BOUNDS))
    for i, (v, (lo, hi)) in enumerate(zip(vals, BOUNDS)):
        u[i] = np.clip((v - lo) / (hi - lo), 0.02, 0.98)
    return u


def decode_u(u: np.ndarray) -> List[float]:
    return [lo + float(np.clip(ui, 0.0, 1.0)) * (hi - lo) for ui, (lo, hi) in zip(u, BOUNDS)]


class PipeEval:
    def __init__(self):
        self.proc = subprocess.Popen(
            [str(BIN_PATH)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            bufsize=0,
        )

    def run(self, params: List[float]) -> Tuple[float, np.ndarray]:
        payload = struct.pack("<I", 1) + np.asarray(params, dtype="<f4").tobytes()
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(payload)
        self.proc.stdin.flush()
        hdr = self._read_exact(8)
        pen, n = struct.unpack("<fI", hdr)
        if n == 0:
            return pen, np.zeros(0, dtype=np.float64)
        raw = self._read_exact(n * 4)
        return pen, np.frombuffer(raw, dtype="<f4").astype(np.float64)

    def _read_exact(self, n: int) -> bytes:
        assert self.proc.stdout is not None
        buf = bytearray()
        while len(buf) < n:
            ch = self.proc.stdout.read(n - len(buf))
            if not ch:
                raise RuntimeError("wind_hl_phrase_eval exited unexpectedly")
            buf.extend(ch)
        return bytes(buf)

    def close(self):
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


def main():
    ref = load_wav(REF_XUN)
    n_a = int(5.96 * FS)
    ref = ref[:n_a]
    ref = ref / (float(np.sqrt(np.mean(ref * ref))) + 1e-9) * 0.14

    ref_rms = frame_rms_db(ref)
    ref_erb, ref_bands, ref_sc = mean_erb_and_bands_xun(ref)
    ref_tf = mr_stft_log_frames(ref)
    ref_log_bands = np.log10(ref_bands + 1e-6)

    print(
        f"Real Xun target: SC={ref_sc:.0f} Hz, "
        f"bands={[round(x, 5) for x in ref_bands]}, "
        f"log10={[round(x, 2) for x in ref_log_bands]}"
    )

    pipe = PipeEval()
    t0 = time.time()
    best_loss = [1e9]
    best_params = [INIT_VALS[:]]
    eval_cnt = [0]

    def loss_fn(u: np.ndarray) -> float:
        eval_cnt[0] += 1
        params = decode_u(u)
        pen, audio = pipe.run(params)
        if pen > 0.0 or len(audio) < n_a + int(2.2 * FS):
            return 1000.0 + pen * 50.0
        if not np.all(np.isfinite(audio)):
            return 1200.0

        syn_a = audio[:n_a]
        syn_b = audio[n_a:]

        rms_a = float(np.sqrt(np.mean(syn_a * syn_a)))
        rms_b = float(np.sqrt(np.mean(syn_b * syn_b)))
        if rms_a < 0.004 or rms_b < 0.004:
            return 900.0

        syn_a = syn_a / rms_a * 0.14
        syn_b = syn_b / rms_b * 0.14

        # 1. Whole-phrase 24-ERB Time-Frequency STFT loss
        syn_tf = mr_stft_log_frames(syn_a)
        m_len = min(len(syn_tf), len(ref_tf))
        l_tf = float(np.mean(np.abs(syn_tf[:m_len] - ref_tf[:m_len])))

        # 2. Frame-by-frame RMS envelope loss
        syn_rms = frame_rms_db(syn_a)
        r_len = min(len(syn_rms), len(ref_rms))
        l_env = float(np.mean(np.abs(syn_rms[:r_len] - ref_rms[:r_len]))) / 12.0

        # 3. Spectral ERB + log-band distribution (captures silky 1.5-8k air-halo!)
        syn_erb, syn_bands, syn_sc = mean_erb_and_bands_xun(syn_a)
        l_erb = float(np.mean(np.abs(syn_erb - ref_erb)))
        syn_log_bands = np.log10(syn_bands + 1e-6)
        l_log_band = float(np.mean(np.abs(syn_log_bands - ref_log_bands)))
        l_sc = abs(syn_sc - ref_sc) / 250.0

        # 4. Q1/Q4 purity & stability on Phrase A + Phrase B (low G3..E4)
        checks_a = [
            (syn_a[int(0.25 * FS) : int(0.50 * FS)], 505.0),
            (syn_a[int(2.30 * FS) : int(2.60 * FS)], 440.0),
            (syn_a[int(3.50 * FS) : int(3.85 * FS)], 528.0),
            (syn_a[int(4.30 * FS) : int(4.65 * FS)], 528.0),
            (syn_a[int(5.10 * FS) : int(5.45 * FS)], 390.0),
        ]
        checks_b = [
            (syn_b[int(0.18 * FS) : int(0.52 * FS)], 196.00),  # G3
            (syn_b[int(0.78 * FS) : int(1.12 * FS)], 261.63),  # C4
            (syn_b[int(1.38 * FS) : int(1.72 * FS)], 293.66),  # D4
            (syn_b[int(1.98 * FS) : int(2.28 * FS)], 329.63),  # E4
        ]
        stab_sum = 0.0
        for seg_c, f0_c in checks_a:
            sp_c, pu_c, _ = check_xun_purity(seg_c, f0_c)
            stab_sum += sp_c + pu_c
        reg_rms = []
        for seg_c, f0_c in checks_b:
            sp_c, pu_c, rdb = check_xun_purity(seg_c, f0_c)
            stab_sum += 1.4 * (sp_c + pu_c)
            reg_rms.append(rdb)

        # 5. Low-G3 register loudness flatness (prevent +10 dB C4 jump over G3!)
        reg_span = max(reg_rms) - min(reg_rms)
        l_reg = max(0.0, reg_span - 2.5) * 0.65

        l_stab = 0.08 * stab_sum
        # Shift-left HF hiss ceiling: never exceed clean sustained-note >3.5 kHz floor by >2 dB
        syn_hf_db = 10.0 * math.log10(float(syn_bands[3]) + 1e-10)
        ref_hf_db = 10.0 * math.log10(float(ref_bands[3]) + 1e-10)
        l_hiss = max(0.0, syn_hf_db - min(ref_hf_db + 2.0, -34.0)) * 0.8

        total = (
            2.2 * l_tf
            + 1.6 * l_env
            + 2.8 * l_erb
            + 2.4 * l_log_band
            + 1.2 * l_sc
            + l_reg
            + l_stab
            + l_hiss
        )
        if total < best_loss[0]:
            best_loss[0] = total
            best_params[0] = params
            print(
                f"  [eval {eval_cnt[0]:4d}, {time.time()-t0:5.1f}s] BEST={total:.3f} "
                f"(tf={l_tf:.2f} env={l_env:.2f} erb={l_erb:.2f} logB={l_log_band:.2f} "
                f"sc={syn_sc:.0f} regSpan={reg_span:.1f}dB stab={l_stab:.2f}) "
                f"b2+3={syn_bands[2]+syn_bands[3]:.4f}"
            )
        return total

    u0 = encode_u(INIT_VALS)
    print("Running full 32-dim CMA-ES HL optimization on Xun (body + radiation/air-halo + register + techniques)...")
    best_u, final_loss, _hist = cma_es_optimize(
        loss_fn,
        u0,
        sigma0=0.22,
        n_gens=30,
        pop_size=14,
        seed=2033,
    )
    pipe.close()

    res = {
        "best_loss": float(best_loss[0]),
        "params": {k: float(v) for k, v in zip(NAMES, best_params[0])},
    }
    OUT_JSON.write_text(json.dumps(res, indent=2), encoding="utf-8")
    print(f"\nSaved optimal 32-dim Xun parameters to {OUT_JSON} (loss={best_loss[0]:.4f})")
    for k, v in res["params"].items():
        print(f"  {k:20s} = {v:.5f}")


if __name__ == "__main__":
    main()
