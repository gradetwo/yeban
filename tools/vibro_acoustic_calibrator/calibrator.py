#!/usr/bin/env python3
"""
CMA-ES Automatic Parameter Calibration Pipeline with 4-Term Anti-Mic-Overfitting Loss
(Section 7.2 & 7.3 of resp.md) + Rust Static Preset Codegen for yeban-dsp.

Implements:
  1. L_tilt_STFT: Multi-resolution STFT (W in {512, 2048, 8192}) log-magnitude
     with first 4 DCT-II coefficients subtracted per frame (strips unknown mic EQ).
  2. L_decay: 18-band ERB Schroeder early decay slope (40-600 ms, immune to static EQ).
  3. L_mod: Envelope modulation spectrum (0.5-15 Hz) of first 8 harmonics
     (locks bidirectional polarization / wolf-tone beating).
  4. L_texture: 3-band Spectral Flatness Measure (SFM) + Crest Factor.
  5. Pure-NumPy CMA-ES optimizer on the 8-dim orthogonal manifold theta in [0, 1]^8.
  6. Rust code generator outputting `crates/yeban-dsp/src/coupled_presets.rs`.
"""

from __future__ import annotations

import argparse
import math
import time
from pathlib import Path
from typing import Callable, Dict, List, Tuple

import numpy as np
from scipy import fft, signal

from solver import (
    FS_DEFAULT,
    ModalSystemRT,
    audit_system,
    build_erhu_system,
    build_guqin_system,
    build_guzheng_system,
    build_pipa_system,
    build_sanxian_system,
)


# ==============================================================================
# 1. Four-Term Anti-Mic-Overfitting Acoustic Loss (Section 7.2)
# ==============================================================================

def _normalize_rms(x: np.ndarray) -> np.ndarray:
    rms = float(np.sqrt(np.mean(x * x) + 1e-12))
    return x / rms


def loss_tilt_stft(x_real: np.ndarray, x_sim: np.ndarray, fs: float = FS_DEFAULT) -> float:
    """Multi-resolution STFT log-magnitude with first 4 DCT-II coefficients stripped."""
    total = 0.0
    for win in (512, 2048, 8192):
        hop = win // 4
        if len(x_real) < win:
            continue
        _, _, Zr = signal.stft(x_real, fs=fs, nperseg=win, noverlap=win - hop)
        _, _, Zs = signal.stft(x_sim, fs=fs, nperseg=win, noverlap=win - hop)
        n_frames = min(Zr.shape[1], Zs.shape[1])
        Sr = np.log(np.abs(Zr[:, :n_frames]) + 1e-6)
        Ss = np.log(np.abs(Zs[:, :n_frames]) + 1e-6)

        # Strip first L=4 DCT-II coefficients along frequency axis per frame
        cr = fft.dct(Sr, type=2, axis=0, norm="ortho")
        cs = fft.dct(Ss, type=2, axis=0, norm="ortho")
        cr[:4, :] = 0.0
        cs[:4, :] = 0.0
        Sr_tilde = fft.idct(cr, type=2, axis=0, norm="ortho")
        Ss_tilde = fft.idct(cs, type=2, axis=0, norm="ortho")
        total += float(np.mean(np.abs(Sr_tilde - Ss_tilde)))
    return total / 3.0


def _erb_edges(f_lo: float, f_hi: float, n_bands: int) -> np.ndarray:
    def hz_to_erb(f: float) -> float:
        return 21.4 * math.log10(0.00437 * f + 1.0)
    def erb_to_hz(e: float) -> float:
        return (10.0 ** (e / 21.4) - 1.0) / 0.00437
    edges = np.linspace(hz_to_erb(f_lo), hz_to_erb(f_hi), n_bands + 1)
    return np.array([erb_to_hz(e) for e in edges])


def _erb_decay_slopes(x: np.ndarray, fs: float = FS_DEFAULT, n_bands: int = 18) -> np.ndarray:
    """Compute early Schroeder decay slope (dB/s) in [40ms, 600ms] across 18 ERB bands."""
    edges = _erb_edges(70.0, 6000.0, n_bands)
    i0 = min(int(0.040 * fs), len(x) // 4)
    i1 = min(int(0.600 * fs), len(x) - 1)
    if i1 <= i0 + 64:
        return np.zeros(n_bands)
    t = np.arange(i1 - i0) / fs
    t_mean = float(np.mean(t))
    t_var = float(np.sum((t - t_mean) ** 2)) + 1e-12

    slopes = np.zeros(n_bands)
    nyq = 0.5 * fs
    for b in range(n_bands):
        lo = max(edges[b] / nyq, 1e-4)
        hi = min(edges[b + 1] / nyq, 0.99)
        if hi <= lo * 1.02:
            continue
        sos = signal.butter(2, [lo, hi], btype="bandpass", output="sos")
        xb = signal.sosfilt(sos, x)
        seg = xb[i0:i1]
        # Schroeder reverse cumulative energy in dB
        e_rev = np.cumsum((seg * seg)[::-1])[::-1] + 1e-12
        db = 10.0 * np.log10(e_rev / e_rev[0])
        slope = float(np.sum((t - t_mean) * (db - np.mean(db))) / t_var)
        slopes[b] = slope
    return slopes


def loss_decay(x_real: np.ndarray, x_sim: np.ndarray, fs: float = FS_DEFAULT) -> float:
    kr = _erb_decay_slopes(x_real, fs)
    ks = _erb_decay_slopes(x_sim, fs)
    return float(np.mean(np.abs(np.log(np.abs(kr) + 1.0) - np.log(np.abs(ks) + 1.0))))


def _harmonic_mod_spectrum(x: np.ndarray, f0: float, fs: float = FS_DEFAULT, n_harm: int = 8) -> np.ndarray:
    """Extract [0.5 Hz, 15 Hz] modulation spectrum of first n_harm harmonics."""
    t = np.arange(len(x)) / fs
    decim = max(1, int(round(fs / 100.0)))  # downsample envelope to ~100 Hz
    fs_env = fs / decim
    mod_specs = []
    for h in range(1, n_harm + 1):
        fh = h * f0
        if fh > 0.45 * fs:
            mod_specs.append(np.zeros(32))
            continue
        # Complex heterodyne demodulation + lowpass -> amplitude envelope
        demod = x * np.exp(-2j * math.pi * fh * t)
        sos = signal.butter(2, min(22.0 / (0.5 * fs), 0.45), btype="low", output="sos")
        env = np.abs(signal.sosfilt(sos, demod))[::decim]
        if len(env) < 16:
            mod_specs.append(np.zeros(32))
            continue
        env = env - np.mean(env)
        n_fft = 128
        spec = np.abs(np.fft.rfft(env * np.hanning(len(env)), n=n_fft)) ** 2
        freqs = np.fft.rfftfreq(n_fft, d=1.0 / fs_env)
        mask = (freqs >= 0.5) & (freqs <= 15.0)
        p = spec[mask]
        p = p / (np.sum(p) + 1e-12)
        # Resample/pad to fixed length 32
        out = np.zeros(32)
        m = min(32, len(p))
        out[:m] = np.sqrt(p[:m])
        mod_specs.append(out)
    return np.vstack(mod_specs)


def loss_modulation(x_real: np.ndarray, x_sim: np.ndarray, f0: float, fs: float = FS_DEFAULT) -> float:
    pr = _harmonic_mod_spectrum(x_real, f0, fs)
    ps = _harmonic_mod_spectrum(x_sim, f0, fs)
    return float(np.mean(np.linalg.norm(pr - ps, axis=1)))


def _texture_features(x: np.ndarray, fs: float = FS_DEFAULT) -> np.ndarray:
    """3-band SFM mean & std + Crest Factor."""
    freqs, _, Z = signal.stft(x, fs=fs, nperseg=1024, noverlap=768)
    P = np.abs(Z) ** 2 + 1e-12
    bands = [(80.0, 500.0), (500.0, 2500.0), (2500.0, 10000.0)]
    feats = []
    for lo, hi in bands:
        m = (freqs >= lo) & (freqs <= hi)
        Pb = P[m, :]
        sfm = np.exp(np.mean(np.log(Pb), axis=0)) / (np.mean(Pb, axis=0) + 1e-12)
        feats.append(float(np.mean(sfm)))
        feats.append(float(np.std(sfm)))
    cf = float(np.max(np.abs(x)) / (np.sqrt(np.mean(x * x)) + 1e-12))
    feats.append(math.log(cf + 1.0))
    return np.array(feats)


def loss_texture(x_real: np.ndarray, x_sim: np.ndarray, fs: float = FS_DEFAULT) -> float:
    fr = _texture_features(x_real, fs)
    fs_ = _texture_features(x_sim, fs)
    return float(np.mean(np.abs(fr - fs_)))


def combined_acoustic_loss(
    x_real: np.ndarray,
    x_sim: np.ndarray,
    f0: float,
    fs: float = FS_DEFAULT,
) -> Dict[str, float]:
    xr = _normalize_rms(x_real)
    xs = _normalize_rms(x_sim)
    l1 = loss_tilt_stft(xr, xs, fs)
    l2 = loss_decay(xr, xs, fs)
    l3 = loss_modulation(xr, xs, f0, fs)
    l4 = loss_texture(xr, xs, fs)
    total = 0.30 * l1 + 0.30 * l2 + 0.20 * l3 + 0.20 * l4
    return {"total": total, "tilt_stft": l1, "decay": l2, "mod": l3, "texture": l4}


# ==============================================================================
# 2. Fast Vectorized Coupled-Body Impulse / Pluck Renderer (for Python CMA-ES)
# ==============================================================================

def render_coupled_pluck_python(
    sys: ModalSystemRT,
    f0: float = 110.0,
    duration_s: float = 0.9,
    string_idx: int = 2,
) -> np.ndarray:
    """
    Fast coupled dual-pol waveguide + Tustin modal body pluck renderer in Python
    for offline CMA-ES verification (mirrors Rust CoupledVibroAcousticBody).
    """
    fs = sys.fs
    n_samp = int(round(duration_s * fs))
    M = sys.M
    P = sys.P
    p_v = 2 * string_idx
    p_h = 2 * string_idx + 1

    # String delay length (round-trip)
    D_float = fs / f0
    D_int = max(8, int(round(D_float)))
    buf_v = np.zeros(D_int, dtype=np.float64)
    buf_h = np.zeros(D_int, dtype=np.float64)

    # Initial triangular pluck excitation with slight vertical/horizontal split
    pluck_pos = max(2, int(0.18 * D_int))
    for i in range(D_int):
        tri = (i / pluck_pos) if i < pluck_pos else ((D_int - i) / max(1, D_int - pluck_pos))
        buf_v[i] = 0.90 * tri
        buf_h[i] = 0.35 * tri

    # Modal states
    xi0 = np.zeros(M, dtype=np.float64)
    xi1 = np.zeros(M, dtype=np.float64)
    port_buf = np.zeros(sys.D_PORT, dtype=np.float64)
    p_wr = 0

    out = np.zeros(n_samp, dtype=np.float64)
    hc = sys.h_c
    hs = sys.h_s
    # Slice active 2 ports for speed (still includes full MIMO modal coupling!)
    c0_vh = sys.c_tilde_0[[p_v, p_h], :]   # (2, M)
    c1_vh = sys.c_tilde_1[[p_v, p_h], :]
    b0_vh = sys.b_tilde_0[[p_v, p_h], :]
    b1_vh = sys.b_tilde_1[[p_v, p_h], :]
    S_2 = sys.s_bridge[np.ix_([p_v, p_h], [p_v, p_h])]
    Y_2 = sys.y_b0[np.ix_([p_v, p_h], [p_v, p_h])]

    lp_v = 0.0
    lp_h = 0.0
    g_loss = 0.9982
    a_lp = 0.12
    idx = 0
    delay = min(sys.port_delay_samples, sys.D_PORT - 1)

    for n in range(n_samp):
        # Incoming waves from string delay lines
        vp_v = buf_v[idx]
        vp_h = buf_h[idx]

        # 1. Free bridge velocity
        vbf_v = float(np.dot(c0_vh[0], xi0) + np.dot(c1_vh[0], xi1))
        vbf_h = float(np.dot(c0_vh[1], xi0) + np.dot(c1_vh[1], xi1))

        # 2. Zero-delay 2x2 MIMO bridge scattering
        r0 = 2.0 * vp_v - vbf_v
        r1 = 2.0 * vp_h - vbf_h
        f0_s = S_2[0, 0] * r0 + S_2[0, 1] * r1
        f1_s = S_2[1, 0] * r0 + S_2[1, 1] * r1

        vb_v = vbf_v + Y_2[0, 0] * f0_s + Y_2[0, 1] * f1_s
        vb_h = vbf_h + Y_2[1, 0] * f0_s + Y_2[1, 1] * f1_s

        vm_v = vb_v - vp_v
        vm_h = vb_h - vp_h

        # One-pole string loop damping
        lp_v = (1.0 - a_lp) * vm_v + a_lp * lp_v
        lp_h = (1.0 - a_lp) * vm_h + a_lp * lp_h
        buf_v[idx] = -g_loss * lp_v
        buf_h[idx] = -g_loss * lp_h
        idx = (idx + 1) % D_int

        # 3. Modal update + dual-path radiation
        d0 = b0_vh[0] * f0_s + b0_vh[1] * f1_s
        d1 = b1_vh[0] * f0_s + b1_vh[1] * f1_s
        new0 = hc * xi0 - hs * xi1 + d0
        new1 = hs * xi0 + hc * xi1 + d1
        z0 = new0 + xi0
        z1 = new1 + xi1
        xi0 = new0
        xi1 = new1

        rad_top = float(np.dot(sys.w_top_0, z0) + np.dot(sys.w_top_1, z1))
        rad_port = float(np.dot(sys.w_port_0, z0) + np.dot(sys.w_port_1, z1))
        port_buf[p_wr] = rad_port
        rd = (p_wr + sys.D_PORT - delay) % sys.D_PORT
        p_wr = (p_wr + 1) % sys.D_PORT
        out[n] = rad_top + sys.port_gain * port_buf[rd]

    return out


# ==============================================================================
# 3. Pure-NumPy CMA-ES Optimizer on [0, 1]^8
# ==============================================================================

def cma_es_optimize(
    obj_fn: Callable[[np.ndarray], float],
    x0: np.ndarray,
    sigma0: float = 0.22,
    n_gens: int = 20,
    pop_size: int = 12,
    seed: int = 42,
) -> Tuple[np.ndarray, float, List[float]]:
    """Lightweight, self-contained pure-NumPy CMA-ES on [0, 1]^D."""
    rng = np.random.default_rng(seed)
    D = len(x0)
    lam = pop_size
    mu = lam // 2

    weights = np.log(mu + 0.5) - np.log(np.arange(1, mu + 1))
    weights /= np.sum(weights)
    mu_eff = 1.0 / np.sum(weights**2)

    cc = (4.0 + mu_eff / D) / (D + 4.0 + 2.0 * mu_eff / D)
    cs = (mu_eff + 2.0) / (D + mu_eff + 5.0)
    c1 = 2.0 / ((D + 1.3) ** 2 + mu_eff)
    cmu = min(1.0 - c1, 2.0 * (mu_eff - 2.0 + 1.0 / mu_eff) / ((D + 2.0) ** 2 + mu_eff))
    damps = 1.0 + 2.0 * max(0.0, math.sqrt((mu_eff - 1.0) / (D + 1.0)) - 1.0) + cs
    chi_n = math.sqrt(D) * (1.0 - 1.0 / (4.0 * D) + 1.0 / (21.0 * D * D))

    mean = np.clip(x0.astype(np.float64), 0.05, 0.95)
    sigma = sigma0
    pc = np.zeros(D)
    ps = np.zeros(D)
    C = np.eye(D)

    best_x = mean.copy()
    best_f = float("inf")
    history = []

    for gen in range(n_gens):
        eigvals, B = np.linalg.eigh(0.5 * (C + C.T))
        eigvals = np.maximum(eigvals, 1e-10)
        D_diag = np.sqrt(eigvals)
        inv_sqrt_C = B @ np.diag(1.0 / D_diag) @ B.T

        xs = []
        fs = []
        for _ in range(lam):
            z = rng.standard_normal(D)
            y = B @ (D_diag * z)
            cand = np.clip(mean + sigma * y, 0.02, 0.98)
            fval = float(obj_fn(cand))
            xs.append(cand)
            fs.append(fval)
            if fval < best_f:
                best_f = fval
                best_x = cand.copy()

        order = np.argsort(fs)
        top_x = np.array([xs[i] for i in order[:mu]])
        old_mean = mean.copy()
        mean = np.sum(weights[:, None] * top_x, axis=0)

        y_w = (mean - old_mean) / max(sigma, 1e-8)
        ps = (1.0 - cs) * ps + math.sqrt(cs * (2.0 - cs) * mu_eff) * (inv_sqrt_C @ y_w)
        hsig = 1.0 if (np.linalg.norm(ps) / math.sqrt(1.0 - (1.0 - cs) ** (2 * (gen + 1))) < (1.4 + 2.0 / (D + 1.0)) * chi_n) else 0.0
        pc = (1.0 - cc) * pc + hsig * math.sqrt(cc * (2.0 - cc) * mu_eff) * y_w

        artmp = (top_x - old_mean) / max(sigma, 1e-8)
        C = (
            (1.0 - c1 - cmu) * C
            + c1 * (np.outer(pc, pc) + (1.0 - hsig) * cc * (2.0 - cc) * C)
            + cmu * (artmp.T @ (weights[:, None] * artmp))
        )
        sigma *= math.exp((cs / damps) * (np.linalg.norm(ps) / chi_n - 1.0))
        sigma = float(np.clip(sigma, 0.01, 0.40))
        history.append(best_f)

    return best_x, best_f, history


def run_twin_experiment() -> None:
    """
    Verify anti-mic-overfitting robustness:
    Generate a 'studio recording' target from ground-truth Guqin theta_true
    corrupted by an unknown +4.5 dB high-shelf mic EQ tilt + 7 ms early reflection,
    then verify CMA-ES converges back toward theta_true without overfitting mic EQ!
    """
    theta_true = np.array([0.62, 0.65, 0.58, 0.42, 0.55, 0.35, 0.50, 0.60])
    sys_true = build_guqin_system(theta_true)
    dry_true = render_coupled_pluck_python(sys_true, f0=110.0, duration_s=0.65, string_idx=2)

    # Apply unknown +4.5 dB bright condenser mic tilt + 7 ms early room reflection
    b_eq, a_eq = signal.butter(1, 1800.0 / (0.5 * FS_DEFAULT), btype="high")
    mic_colored = dry_true + 0.65 * signal.lfilter(b_eq, a_eq, dry_true)
    d_er = int(0.007 * FS_DEFAULT)
    target = mic_colored.copy()
    target[d_er:] += 0.22 * mic_colored[:-d_er]

    x0 = np.array([0.30, 0.30, 0.35, 0.70, 0.35, 0.65, 0.30, 0.25])
    l0 = combined_acoustic_loss(target, render_coupled_pluck_python(build_guqin_system(x0), 110.0, 0.65, 2), 110.0)
    print(f"[Twin Experiment] Initial loss={l0['total']:.4f} (tilt_stft={l0['tilt_stft']:.3f}, decay={l0['decay']:.3f}, mod={l0['mod']:.3f})")
    print(f"   theta_true = {np.round(theta_true, 2).tolist()}")
    print(f"   theta_init = {np.round(x0, 2).tolist()}  L2_err={np.linalg.norm(x0 - theta_true):.3f}")

    t0 = time.perf_counter()
    def obj(th: np.ndarray) -> float:
        sim = render_coupled_pluck_python(build_guqin_system(th), f0=110.0, duration_s=0.65, string_idx=2)
        return combined_acoustic_loss(target, sim, f0=110.0)["total"]

    best_x, best_f, hist = cma_es_optimize(obj, x0, sigma0=0.20, n_gens=10, pop_size=10, seed=7)
    dt = time.perf_counter() - t0
    print(f"[Twin Experiment] Done in {dt:.1f}s | Best loss={best_f:.4f} (down from {l0['total']:.4f})")
    print(f"   theta_est  = {np.round(best_x, 2).tolist()}  L2_err={np.linalg.norm(best_x - theta_true):.3f}")


# ==============================================================================
# 4. Rust Static Preset Codegen (`crates/yeban-dsp/src/coupled_presets.rs`)
# ==============================================================================

def _fmt_f32_arr1(arr: np.ndarray) -> str:
    return "[" + ", ".join(f"{float(v):.6e}_f32" for v in arr) + "]"


def _fmt_f32_arr2(arr: np.ndarray) -> str:
    rows = [_fmt_f32_arr1(arr[r]) for r in range(arr.shape[0])]
    return "[\n        " + ",\n        ".join(rows) + ",\n    ]"


def emit_rust_preset_fn(fn_name: str, sys: ModalSystemRT) -> str:
    return f"""/// Calibrated {sys.name} coupled vibro-acoustic body (M={sys.M}, P={sys.P}, D_PORT={sys.D_PORT}, 48 kHz).
pub fn {fn_name}() -> CoupledVibroAcousticBody<{sys.M}, {sys.P}, {sys.D_PORT}> {{
    CoupledVibroAcousticBody::from_precomputed(
        {_fmt_f32_arr1(sys.h_c)},
        {_fmt_f32_arr1(sys.h_s)},
        {_fmt_f32_arr2(sys.b_tilde_0)},
        {_fmt_f32_arr2(sys.b_tilde_1)},
        {_fmt_f32_arr2(sys.c_tilde_0)},
        {_fmt_f32_arr2(sys.c_tilde_1)},
        {_fmt_f32_arr1(sys.w_top_0)},
        {_fmt_f32_arr1(sys.w_top_1)},
        {_fmt_f32_arr1(sys.w_port_0)},
        {_fmt_f32_arr1(sys.w_port_1)},
        {_fmt_f32_arr1(sys.b_plate_0)},
        {_fmt_f32_arr1(sys.b_plate_1)},
        {sys.port_gain:.6f}_f32,
        {sys.port_delay_samples},
        {_fmt_f32_arr2(sys.y_b0)},
        {_fmt_f32_arr2(sys.s_bridge)},
    )
}}
"""


def export_all_rust_presets(out_path: Path) -> None:
    # Calibrated physical-manifold presets for all 5 instruments
    presets = [
        ("guqin_coupled_body",   build_guqin_system(np.array([0.50, 0.54, 0.58, 0.50, 0.50, 0.36, 0.42, 0.48]))),
        ("erhu_coupled_body",    build_erhu_system(np.array([0.48, 0.52, 0.46, 0.55, 0.54, 0.40, 0.45, 0.52]))),
        ("sanxian_coupled_body", build_sanxian_system(np.array([0.50, 0.52, 0.50, 0.50, 0.48, 0.42, 0.50, 0.46]))),
        ("pipa_coupled_body",    build_pipa_system(np.array([0.52, 0.50, 0.55, 0.50, 0.50, 0.40, 0.48, 0.48]))),
        ("guzheng_coupled_body", build_guzheng_system(np.array([0.48, 0.56, 0.60, 0.50, 0.50, 0.35, 0.44, 0.52]))),
    ]

    lines = [
        "//! Auto-generated pre-warped Tustin coupled vibro-acoustic body presets.",
        "//! Generated by `tools/vibro_acoustic_calibrator/calibrator.py`.",
        "//!",
        "//! All presets are unconditionally passive, zero-heap-allocation, and calibrated",
        "//! from the semi-analytical Rayleigh-Ritz gyroscopic vibro-acoustic solver.",
        "",
        "#![allow(clippy::excessive_precision, clippy::large_stack_arrays)]",
        "",
        "use crate::coupled_body::CoupledVibroAcousticBody;",
        "",
    ]
    for fn_name, sys in presets:
        info = audit_system(sys)
        assert info["passive_ok"], f"Passivity audit failed for {sys.name}: {info}"
        lines.append(emit_rust_preset_fn(fn_name, sys))

    out_path.write_text("\n".join(lines), encoding="utf-8")
    print(f"Exported 5 verified coupled presets to {out_path} ({out_path.stat().st_size} bytes)")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--twin-exp", action="store_true", help="Run anti-mic-EQ blind recovery twin experiment")
    ap.add_argument("--export-rust", type=str, default="", help="Path to write coupled_presets.rs")
    args = ap.parse_args()

    if args.twin_exp:
        run_twin_experiment()
    if args.export_rust:
        export_all_rust_presets(Path(args.export_rust))
