#!/usr/bin/env python3
"""
End-to-End Heuristic Learning (CMA-ES) for Suona:
Jointly optimizes ALL 32 parameters:
  - 11 Body & Reed Physics (SuonaParams)
  - 12 Radiation / Brass-Bell Horn HPF / Smoothing Dynamics (SuonaRadiationParams)
  -  9 Envelope & Playing Technique Controls (breath, attack, release, tonguing dip, scoop, vibrato)
directly against REAL studio Suona recordings (full 4.60s phrase suona_zhong_0.wav + high-register suona_gao_0.wav)
with ZERO warmup discarded!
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
REF_ZHONG = Path("/tmp/wind_real_hl/suona_zhong_0.wav")
REF_GAO = Path("/tmp/wind_real_hl/suona_gao_0.wav")
OUT_JSON = Path("/tmp/wind_real_hl/suona_full_hl_params.json")


def load_wav(path: Path) -> np.ndarray:
    sr, d = wavfile.read(path)
    assert sr == FS, f"expected {FS}, got {sr}"
    x = d.astype(np.float64) / 32768.0
    if x.ndim == 2:
        x = x.mean(axis=1)
    x_clean, _rep = clean_reference_audio(x, FS, PRIORS["suona"])
    return x_clean


def frame_rms_db(x: np.ndarray, hop: int = 960, win: int = 1920) -> np.ndarray:
    n_f = max(1, (len(x) - win) // hop + 1)
    out = np.zeros(n_f)
    for i in range(n_f):
        seg = x[i * hop : i * hop + win]
        out[i] = 20.0 * math.log10(float(np.sqrt(np.mean(seg * seg))) + 1e-5)
    return out


def mean_erb_and_bands(x: np.ndarray, top_db: float = 10.0, n_bands: int = 24):
    """Extract timbre on sustained high-SNR frames (within top_db of peak frame RMS)
    using frame-wise MEDIAN so breath/silence mic floor never biases >3.5 kHz targets."""
    hop = 2048
    win = 4096
    w = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / FS)
    edges = _erb_edges(120.0, 9500.0, n_bands)
    starts = list(range(0, max(0, len(x) - win), hop))
    rms_l = [float(np.sqrt(np.mean(x[i : i + win] ** 2))) for i in starts]
    if not rms_l:
        return np.full(n_bands, -10.0), np.zeros(5), 0.0
    thresh = max(0.04, max(rms_l) * (10.0 ** (-top_db / 20.0)))
    erb_rows, band_rows, sc_vals = [], [], []
    for i, r in zip(starts, rms_l):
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
            float(np.sum(p_norm[(freqs >= 3500.0) & (freqs < 6500.0)])),
            float(np.sum(p_norm[freqs >= 6500.0])),
        ])
    if not erb_rows:
        return np.full(n_bands, -10.0), np.zeros(5), 0.0
    return (
        np.median(np.asarray(erb_rows), axis=0),
        np.median(np.asarray(band_rows), axis=0),
        float(np.median(sc_vals)),
    )


def mr_stft_log_frames(x: np.ndarray, nfft: int = 2048, hop: int = 1024) -> np.ndarray:
    w = np.hanning(nfft)
    n_f = max(1, (len(x) - nfft) // hop + 1)
    # Downsample to 32 ERB bands per frame for fast, perceptually aligned time-frequency matching
    freqs = np.fft.rfftfreq(nfft, 1.0 / FS)
    edges = _erb_edges(120.0, 9000.0, 24)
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


def check_note_stability(seg: np.ndarray, f0: float) -> Tuple[float, float]:
    """Strict Q1/Q4 fundamental-lock + complete-harmonic check (prevents 2*f0 AND 3*f0 overblow!)."""
    nfft = 8192
    if len(seg) < nfft:
        return 50.0, 50.0
    rms = float(np.sqrt(np.mean(seg * seg)))
    if rms < 0.01:
        return 80.0, 80.0
    w = seg[:nfft] * np.hanning(nfft)
    p = np.abs(np.fft.rfft(w)) ** 2 + 1e-18
    freqs = np.fft.rfftfreq(nfft, 1.0 / FS)

    def pk_db(fc, bw_frac=0.055):
        m = (freqs >= fc * (1.0 - bw_frac)) & (freqs <= fc * (1.0 + bw_frac))
        return 10.0 * math.log10(float(np.max(p[m])) + 1e-18) if np.any(m) else -100.0

    hs = [pk_db(k * f0) for k in range(1, 7)]
    ref = max(hs)
    h_rel = [h - ref for h in hs]

    # 1. Subharmonics (0.5, 1.5, 2.5, 3.5) * f0 must stay < -38 dB
    subs = [pk_db((k + 0.5) * f0) - ref for k in range(4)]
    sub_pen = max(0.0, max(subs) + 38.0) * 2.0

    # 2. True fundamental lock (real suona has H1 around -22..-26 dB, H2 around -15..-22 dB, H3 around -8..-15 dB)
    #    If H1 < -34 dB, or H2 < -28 dB, or H3 < -26 dB -> 2*f0 or 3*f0 overblow!
    h1_pen = max(0.0, -34.0 - h_rel[0]) * 3.0
    h2_pen = max(0.0, -28.0 - h_rel[1]) * 2.5
    h3_pen = max(0.0, -26.0 - h_rel[2]) * 2.0
    overblow_pen = h1_pen + h2_pen + h3_pen
    return sub_pen, overblow_pen


NAMES = [
    # 0..10: SuonaParams
    "kappa_apex", "r_staple", "tau_staple_ratio", "g_reed_0", "f_reed",
    "zeta_reed", "eps_beat", "f_c_base", "f_bell", "q_bell", "alpha_wall",
    # 11..22: SuonaRadiationParams
    "bell_res_gain", "bell_hi_ratio", "brass_drive", "bell_hi_gain",
    "hole_rad_gain", "body_lp_gain", "horn_hp_hz", "horn_hp_q",
    "rad_lp_hz", "pm_atk_alpha", "pm_rel_alpha", "f0_legato_alpha",
    # 23..31: Expression & Playing Technique Envelope
    "breath_base", "atk_s", "rel_s", "tongue_dip_depth", "tongue_dip_s",
    "scoop_cents", "scoop_s", "vib_rate_hz", "vib_pm_depth",
]

BOUNDS = [
    # 0..10: SuonaParams
    (3.5, 14.0),       # kappa_apex
    (0.06, 0.28),      # r_staple
    (0.08, 0.18),      # tau_staple_ratio
    (0.42, 0.64),      # g_reed_0
    (1700.0, 2650.0),  # f_reed
    (0.30, 0.62),      # zeta_reed
    (0.025, 0.080),    # eps_beat
    (950.0, 1550.0),   # f_c_base
    (1200.0, 2350.0),  # f_bell
    (1.6, 5.2),        # q_bell
    (0.010, 0.032),    # alpha_wall
    # 11..22: SuonaRadiationParams
    (0.6, 2.2),        # bell_res_gain
    (1.25, 2.15),      # bell_hi_ratio
    (1.5, 9.0),        # brass_drive
    (0.15, 1.40),      # bell_hi_gain
    (0.05, 0.70),      # hole_rad_gain
    (0.005, 0.055),    # body_lp_gain
    (500.0, 1350.0),   # horn_hp_hz
    (0.55, 1.60),      # horn_hp_q
    (3600.0, 6800.0),  # rad_lp_hz
    (0.004, 0.025),    # pm_atk_alpha
    (0.0015, 0.010),   # pm_rel_alpha
    (0.0025, 0.015),   # f0_legato_alpha
    # 23..31: Expression & Playing Technique Envelope
    (0.58, 0.72),      # breath_base
    (0.012, 0.080),    # atk_s
    (0.14, 0.45),      # rel_s
    (0.10, 0.65),      # tongue_dip_depth
    (0.025, 0.140),    # tongue_dip_s
    (-90.0, 0.0),      # scoop_cents
    (0.015, 0.090),    # scoop_s
    (4.5, 6.8),        # vib_rate_hz
    (0.015, 0.065),    # vib_pm_depth
]

INIT_VALS = [
    7.50000, 0.12000, 0.12000, 0.52000, 2200.00000, 0.45000, 0.04500, 1400.00000, 2000.00000, 2.80000, 0.01500, 1.30000, 1.68000, 4.20000, 0.85000, 0.28000, 0.01500, 760.00000, 0.72000, 5200.00000, 0.01500, 0.00550, 0.00900, 0.64000, 0.03800, 0.24000, 0.32000, 0.05200, -40.00000, 0.03200, 5.60000, 0.04000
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
        payload = struct.pack("<I", 0) + np.asarray(params, dtype="<f4").tobytes()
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
    ref_z = load_wav(REF_ZHONG)
    ref_g = load_wav(REF_GAO)
    n_z = int(4.60 * FS)
    ref_z = ref_z[:n_z]
    ref_z = ref_z / (float(np.sqrt(np.mean(ref_z * ref_z))) + 1e-9) * 0.16
    ref_g = ref_g / (float(np.sqrt(np.mean(ref_g * ref_g))) + 1e-9) * 0.16

    ref_z_rms = frame_rms_db(ref_z)
    ref_z_erb, ref_z_bands, ref_z_sc = mean_erb_and_bands(ref_z)
    ref_z_tf = mr_stft_log_frames(ref_z)
    ref_g_erb, ref_g_bands, ref_g_sc = mean_erb_and_bands(ref_g)

    print(f"Real Zhong target: SC={ref_z_sc:.0f} Hz, bands={[round(x,3) for x in ref_z_bands]}")
    print(f"Real Gao   target: SC={ref_g_sc:.0f} Hz, bands={[round(x,3) for x in ref_g_bands]}")

    pipe = PipeEval()
    t0 = time.time()
    best_loss = [1e9]
    best_params = [INIT_VALS[:]]
    eval_cnt = [0]

    def loss_fn(u: np.ndarray) -> float:
        eval_cnt[0] += 1
        params = decode_u(u)
        pen, audio = pipe.run(params)
        if pen > 0.0 or len(audio) < n_z + int(1.0 * FS):
            return 1000.0 + pen * 50.0
        if not np.all(np.isfinite(audio)):
            return 1200.0

        syn_z = audio[:n_z]
        syn_g = audio[n_z:]

        rms_z = float(np.sqrt(np.mean(syn_z * syn_z)))
        rms_g = float(np.sqrt(np.mean(syn_g * syn_g)))
        if rms_z < 0.003 or rms_g < 0.003:
            return 900.0

        syn_z = syn_z / rms_z * 0.16
        syn_g = syn_g / rms_g * 0.16

        # 1. Whole-phrase 24-ERB Time-Frequency STFT loss (captures attack + sustain + tonguing + vibrato + release!)
        syn_z_tf = mr_stft_log_frames(syn_z)
        m_len = min(len(syn_z_tf), len(ref_z_tf))
        l_tf = float(np.mean(np.abs(syn_z_tf[:m_len] - ref_z_tf[:m_len])))

        # 2. Frame-by-frame RMS temporal envelope loss (dB)
        syn_z_rms = frame_rms_db(syn_z)
        r_len = min(len(syn_z_rms), len(ref_z_rms))
        l_env = float(np.mean(np.abs(syn_z_rms[:r_len] - ref_z_rms[:r_len]))) / 12.0

        # 3. Spectral ERB + 5-band horn distribution loss (Zhong + Gao)
        syn_z_erb, syn_z_bands, syn_z_sc = mean_erb_and_bands(syn_z)
        syn_g_erb, syn_g_bands, syn_g_sc = mean_erb_and_bands(syn_g)
        l_erb_z = float(np.mean(np.abs(syn_z_erb - ref_z_erb)))
        l_erb_g = float(np.mean(np.abs(syn_g_erb - ref_g_erb)))
        l_band_z = float(np.sum(np.abs(syn_z_bands - ref_z_bands)))
        l_band_g = float(np.sum(np.abs(syn_g_bands - ref_g_bands)))
        l_sc = abs(syn_z_sc - ref_z_sc) / 600.0 + 0.6 * abs(syn_g_sc - ref_g_sc) / 800.0

        # 4. Anti-crack / anti-overblow check across BOTH first half AND second half (Q3/Q4) of every note!
        checks = [
            (syn_z[int(0.30 * FS) : int(0.55 * FS)], 293.66),  # D4 Q1/Q2
            (syn_z[int(0.85 * FS) : int(1.12 * FS)], 293.66),  # D4 Q3/Q4
            (syn_z[int(1.40 * FS) : int(1.65 * FS)], 331.40),  # E4 Q1/Q2
            (syn_z[int(1.80 * FS) : int(2.05 * FS)], 331.40),  # E4 Q3/Q4
            (syn_z[int(2.75 * FS) : int(3.05 * FS)], 293.20),  # D4_end Q1/Q2
            (syn_z[int(3.65 * FS) : int(3.95 * FS)], 293.20),  # D4_end Q3/Q4
            (syn_g[int(0.25 * FS) : int(0.52 * FS)], 669.00),  # E5 Q3/Q4
            (syn_g[int(0.85 * FS) : int(1.10 * FS)], 502.00),  # B4 Q3/Q4
        ]
        stab_sum = 0.0
        for seg_c, f0_c in checks:
            sp_c, ob_c = check_note_stability(seg_c, f0_c)
            stab_sum += sp_c + ob_c
        l_stab = 0.09 * stab_sum

        total = (
            2.2 * l_tf
            + 1.6 * l_env
            + 2.4 * l_erb_z
            + 1.4 * l_erb_g
            + 4.5 * l_band_z
            + 3.0 * l_band_g
            + 1.2 * l_sc
            + l_stab
        )
        if total < best_loss[0]:
            best_loss[0] = total
            best_params[0] = params
            print(
                f"  [eval {eval_cnt[0]:4d}, {time.time()-t0:5.1f}s] BEST={total:.3f} "
                f"(tf={l_tf:.2f} env={l_env:.2f} bZ={l_band_z:.2f} bG={l_band_g:.2f} "
                f"scZ={syn_z_sc:.0f} scG={syn_g_sc:.0f} stab={l_stab:.2f}) "
                f"bandsZ={[round(x,2) for x in syn_z_bands]}"
            )
        return total

    u0 = encode_u(INIT_VALS)
    print("Running full 32-dim CMA-ES HL optimization on Suona (body + radiation + techniques + envelope)...")
    best_u, final_loss, _hist = cma_es_optimize(
        loss_fn,
        u0,
        sigma0=0.22,
        n_gens=32,
        pop_size=14,
        seed=2032,
    )
    pipe.close()

    res = {
        "best_loss": float(best_loss[0]),
        "params": {k: round(v, 5) for k, v in zip(NAMES, best_params[0])},
    }
    OUT_JSON.write_text(json.dumps(res, indent=2, ensure_ascii=False))
    print(f"\nDONE! Saved {OUT_JSON} (best_loss={best_loss[0]:.4f})")
    print(json.dumps(res["params"], indent=2))


if __name__ == "__main__":
    main()
