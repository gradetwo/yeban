#!/usr/bin/env python3
"""
Real-Recording Closed-Loop CMA-ES Physical Parameter Calibration for All 5 Instruments
(Guqin, Erhu, Pipa, Sanxian, Guzheng) using exact compiled Rust engines via binary pipe.
"""

from __future__ import annotations

import json
import math
import struct
import subprocess
import time
from pathlib import Path
from typing import Dict, List, Tuple

import numpy as np
from scipy import signal
from scipy.io import wavfile

from calibrator import (
    _erb_edges,
    _normalize_rms,
    cma_es_optimize,
    emit_rust_preset_fn,
    loss_decay,
    loss_texture,
    loss_tilt_stft,
)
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

FS = 48000
BIN_PATH = Path("/tmp/yeban_target/release/examples/calibrate_eval")
SEG_DIR = Path("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/intermediate/ctis_real/segments")
OUT_JSON = Path("/working_dir/c_a729b79dae89093a/artifacts/file_generation/ttl=63d/intermediate/ctis_real/calibrated_real_params.json")
PRESETS_RS = Path("/working_dir/c_a729b79dae89093a/yeban/crates/yeban-dsp/src/coupled_presets.rs")


def load_ref_wav(path: Path, max_s: float = 0.85) -> np.ndarray:
    sr, data = wavfile.read(path)
    assert sr == FS, f"expected {FS}, got {sr}"
    x = data.astype(np.float64) / 32768.0
    n = min(len(x), int(round(max_s * FS)))
    return x[:n]


def erb_log_spectrum(x: np.ndarray, fs: float = FS, n_bands: int = 24) -> np.ndarray:
    nfft = 16384
    seg = x[: min(len(x), nfft)]
    w = seg * np.hanning(len(seg))
    p = np.abs(np.fft.rfft(w, nfft)) ** 2 + 1e-18
    p = p / (np.sum(p) + 1e-18)
    freqs = np.fft.rfftfreq(nfft, 1.0 / fs)
    edges = _erb_edges(80.0, 9000.0, n_bands)
    out = np.zeros(n_bands)
    for b in range(n_bands):
        m = (freqs >= edges[b]) & (freqs < edges[b + 1])
        out[b] = math.log10(float(np.sum(p[m])) + 1e-12)
    return out


def harmonic_profile(x: np.ndarray, f0: float, fs: float = FS, n_harm: int = 8) -> np.ndarray:
    nfft = 32768
    seg = x[: min(len(x), nfft)]
    w = seg * np.hanning(len(seg))
    p = np.abs(np.fft.rfft(w, nfft)) ** 2 + 1e-18
    freqs = np.fft.rfftfreq(nfft, 1.0 / fs)
    dbs = np.zeros(n_harm)
    for h in range(1, n_harm + 1):
        fh = h * f0
        m = (freqs >= fh * 0.95) & (freqs <= fh * 1.05)
        dbs[h - 1] = 10.0 * math.log10(float(np.max(p[m])) + 1e-18) if np.any(m) else -90.0
    return dbs - dbs[0]


def band_summary(x: np.ndarray, fs: float = FS) -> Tuple[float, float, float, float]:
    nfft = 32768
    seg = x[: min(len(x), nfft)]
    p = np.abs(np.fft.rfft(seg * np.hanning(len(seg)), nfft)) ** 2 + 1e-18
    freqs = np.fft.rfftfreq(nfft, 1.0 / fs)
    tot = float(np.sum(p))
    cent = float(np.sum(freqs * p) / tot)
    el = 10.0 * math.log10(float(np.sum(p[freqs < 500])) / tot + 1e-12)
    em = 10.0 * math.log10(float(np.sum(p[(freqs >= 500) & (freqs < 2500)])) / tot + 1e-12)
    eh = 10.0 * math.log10(float(np.sum(p[freqs >= 2500])) / tot + 1e-12)
    return cent, el, em, eh


class RustEvalPipe:
    def __init__(self):
        self.proc = subprocess.Popen(
            [str(BIN_PATH)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            bufsize=0,
        )

    def eval_candidate(
        self,
        inst_id: int,
        n_samples: int,
        f0: float,
        extra: List[float],
        sys: ModalSystemRT,
    ) -> np.ndarray:
        assert len(extra) == 8
        parts = [
            struct.pack("<IIf", inst_id, n_samples, float(f0)),
            np.asarray(extra, dtype="<f4").tobytes(),
            struct.pack("<fI", float(sys.port_gain), int(sys.port_delay_samples)),
            np.asarray(sys.h_c, dtype="<f4").tobytes(),
            np.asarray(sys.h_s, dtype="<f4").tobytes(),
            np.asarray(sys.b_tilde_0, dtype="<f4").tobytes(),
            np.asarray(sys.b_tilde_1, dtype="<f4").tobytes(),
            np.asarray(sys.c_tilde_0, dtype="<f4").tobytes(),
            np.asarray(sys.c_tilde_1, dtype="<f4").tobytes(),
            np.asarray(sys.w_top_0, dtype="<f4").tobytes(),
            np.asarray(sys.w_top_1, dtype="<f4").tobytes(),
            np.asarray(sys.w_port_0, dtype="<f4").tobytes(),
            np.asarray(sys.w_port_1, dtype="<f4").tobytes(),
            np.asarray(sys.b_plate_0, dtype="<f4").tobytes(),
            np.asarray(sys.b_plate_1, dtype="<f4").tobytes(),
            np.asarray(sys.y_b0, dtype="<f4").tobytes(),
            np.asarray(sys.s_bridge, dtype="<f4").tobytes(),
        ]
        payload = b"".join(parts)
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(payload)
        self.proc.stdin.flush()

        n_bytes = n_samples * 4
        buf = bytearray()
        while len(buf) < n_bytes:
            chunk = self.proc.stdout.read(n_bytes - len(buf))
            if not chunk:
                raise RuntimeError("calibrate_eval exited unexpectedly")
            buf.extend(chunk)
        return np.frombuffer(buf, dtype="<f4").astype(np.float64)

    def close(self):
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


def decode_pluck_extra(u: np.ndarray, bounds: List[Tuple[float, float]]) -> List[float]:
    vals = [lo + float(ui) * (hi - lo) for ui, (lo, hi) in zip(u, bounds)]
    return vals + [0.0, 0.0, 0.0]


def decode_erhu_extra(u: np.ndarray) -> List[float]:
    # [mu_s, mu_d, v0, beta, bow_force_scale, seg_lp, finger_lp_press, body_lp_alpha]
    bounds = [
        (0.65, 1.00),  # mu_s
        (0.20, 0.40),  # mu_d
        (0.09, 0.24),  # v0
        (0.075, 0.165),  # beta
        (0.70, 1.45),  # bow_force_scale
        (0.012, 0.14),  # seg_lp
        (0.04, 0.22),  # finger_lp_press
        (0.08, 0.72),  # body_lp_alpha
    ]
    vals = [lo + float(ui) * (hi - lo) for ui, (lo, hi) in zip(u, bounds)]
    # Ensure mu_s > mu_d + 0.22 for guaranteed Helmholtz stick-slip
    if vals[0] < vals[1] + 0.24:
        vals[0] = min(1.02, vals[1] + 0.24)
    return vals


def calibrate_instrument(
    pipe: RustEvalPipe,
    name: str,
    inst_id: int,
    builder,
    ref_wav: Path,
    f0: float,
    is_bowed: bool,
    pluck_bounds: List[Tuple[float, float]] | None = None,
    n_gens: int = 24,
    pop_size: int = 14,
) -> Dict:
    t0 = time.time()
    x_real = load_ref_wav(ref_wav, max_s=0.80)
    n_samples = len(x_real)
    xr_norm = _normalize_rms(x_real)
    ref_erb = erb_log_spectrum(xr_norm, FS)
    ref_harm = harmonic_profile(xr_norm, f0, FS)
    ref_cent, ref_el, ref_em, ref_eh = band_summary(xr_norm, FS)

    dim = 16 if is_bowed else 13
    init_mean = np.full(dim, 0.5, dtype=np.float64)
    state = {
        "best_loss": 1e9,
        "best_x": init_mean.copy(),
        "best_sys": None,
        "best_extra": None,
        "best_sim": None,
        "evals": 0,
    }

    def eval_x(x: np.ndarray) -> Tuple[float, ModalSystemRT | None, List[float], np.ndarray | None]:
        theta = x[:8]
        extra = decode_erhu_extra(x[8:]) if is_bowed else decode_pluck_extra(x[8:], pluck_bounds)
        try:
            sys = builder(theta)
            aud = audit_system(sys)
            if not aud["passive_ok"] or aud["max_pole_radius"] >= 0.9999:
                return 50.0, None, extra, None
        except Exception:
            return 50.0, None, extra, None

        x_sim = pipe.eval_candidate(inst_id, n_samples, f0, extra, sys)
        if not np.all(np.isfinite(x_sim)):
            return 50.0, None, extra, None
        rms = float(np.sqrt(np.mean(x_sim * x_sim) + 1e-18))
        if rms < 1e-4:
            return 40.0, None, extra, None
        cf = float(np.max(np.abs(x_sim)) / (rms + 1e-12))
        if is_bowed and (rms < 0.004 or cf > 7.5):
            return 30.0 + cf, None, extra, None

        xs_norm = _normalize_rms(x_sim)
        l_tilt = loss_tilt_stft(xr_norm, xs_norm, FS)
        sim_erb = erb_log_spectrum(xs_norm, FS)
        l_erb = float(np.mean(np.abs(ref_erb - sim_erb)))
        sim_harm = harmonic_profile(xs_norm, f0, FS)
        # Clamp harmonic dB diff to avoid -90 dB floor domination
        l_harm = float(np.mean(np.abs(np.clip(ref_harm, -35, 35) - np.clip(sim_harm, -35, 35)))) / 12.0
        l_tex = loss_texture(xr_norm, xs_norm, FS)
        if is_bowed:
            loss = 0.22 * l_tilt + 0.38 * l_erb + 0.28 * l_harm + 0.12 * l_tex
        else:
            l_dec = loss_decay(xr_norm, xs_norm, FS)
            loss = 0.22 * l_tilt + 0.32 * l_erb + 0.22 * l_dec + 0.14 * l_harm + 0.10 * l_tex
        return float(loss), sys, extra, xs_norm

    init_loss, init_sys, init_extra, init_sim = eval_x(init_mean)
    state["best_loss"] = init_loss
    state["best_sys"] = init_sys
    state["best_extra"] = init_extra
    state["best_sim"] = init_sim

    def obj(cand: np.ndarray) -> float:
        val, sys, extra, sim = eval_x(cand)
        state["evals"] += 1
        if val < state["best_loss"] and sys is not None:
            state["best_loss"] = val
            state["best_x"] = cand.copy()
            state["best_sys"] = sys
            state["best_extra"] = extra
            state["best_sim"] = sim
        if state["evals"] % (pop_size * 6) == 0:
            print(f"  [{name:7s}] eval {state['evals']:3d}/{n_gens*pop_size} | init={init_loss:.4f} -> best={state['best_loss']:.4f}")
        return val

    cma_es_optimize(obj, init_mean, sigma0=0.22, n_gens=n_gens, pop_size=pop_size, seed=42 + inst_id * 17)

    best_loss = state["best_loss"]
    best_x = state["best_x"]
    best_sys = state["best_sys"]
    best_extra = state["best_extra"]
    best_sim = state["best_sim"]

    sim_cent, sim_el, sim_em, sim_eh = band_summary(best_sim, FS)
    elapsed = time.time() - t0
    print(f"=== {name.upper()} CALIBRATED in {elapsed:.1f}s | loss: {init_loss:.4f} -> {best_loss:.4f} ===")
    print(f"  REAL: cent={ref_cent:.0f}Hz L/M/H={ref_el:.1f}/{ref_em:.1f}/{ref_eh:.1f} dB")
    print(f"  SIM : cent={sim_cent:.0f}Hz L/M/H={sim_el:.1f}/{sim_em:.1f}/{sim_eh:.1f} dB")
    print(f"  theta={np.round(best_x[:8], 4).tolist()}")
    print(f"  extra={np.round(best_extra, 4).tolist()}")
    return {
        "name": name,
        "f0": f0,
        "init_loss": init_loss,
        "best_loss": best_loss,
        "theta": best_x[:8].tolist(),
        "extra": best_extra,
        "real_stats": {"centroid": ref_cent, "L": ref_el, "M": ref_em, "H": ref_eh},
        "sim_stats": {"centroid": sim_cent, "L": sim_el, "M": sim_em, "H": sim_eh},
        "sys": best_sys,
    }


def main():
    pipe = RustEvalPipe()
    try:
        configs = [
            (
                "guqin", 0, build_guqin_system, SEG_DIR / "ref_guqin_clean.wav", 130.1, False,
                [(0.9965, 0.9994), (0.04, 0.38), (0.10, 0.32), (0.10, 0.78), (0.08, 0.72)],
            ),
            (
                "erhu", 1, build_erhu_system, SEG_DIR / "ref_erhu.wav", 335.7, True,
                None,
            ),
            (
                "pipa", 2, build_pipa_system, SEG_DIR / "ref_pipa.wav", 372.1, False,
                [(0.9920, 0.9988), (0.03, 0.34), (0.09, 0.28), (0.25, 0.92), (0.05, 0.65)],
            ),
            (
                "sanxian", 3, build_sanxian_system, SEG_DIR / "ref_sanxian_clean.wav", 366.4, False,
                [(0.9910, 0.9985), (0.03, 0.34), (0.10, 0.30), (0.25, 0.92), (0.05, 0.65)],
            ),
            (
                "guzheng", 4, build_guzheng_system, SEG_DIR / "ref_guzheng_guzheng_1.wav", 331.0, False,
                [(0.9960, 0.9994), (0.05, 0.42), (0.12, 0.34), (0.10, 0.80), (0.12, 0.78)],
            ),
        ]

        results = {}
        systems = {}
        for name, iid, builder, wav_p, f0, is_bowed, bounds in configs:
            res = calibrate_instrument(pipe, name, iid, builder, wav_p, f0, is_bowed, bounds, n_gens=24, pop_size=14)
            systems[name] = res.pop("sys")
            results[name] = res

        OUT_JSON.write_text(json.dumps(results, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"\nSaved calibration summary -> {OUT_JSON}")
        fn_map = {
            "guqin": "guqin_coupled_body",
            "erhu": "erhu_coupled_body",
            "sanxian": "sanxian_coupled_body",
            "pipa": "pipa_coupled_body",
            "guzheng": "guzheng_coupled_body",
        }
        lines = [
            "//! Auto-generated pre-warped Tustin coupled vibro-acoustic body presets.",
            "//! Calibrated against real CTIS + Wikimedia recordings via CMA-ES (`fit_real_recordings.py`).",
            "//!",
            "//! All presets are unconditionally passive, zero-heap-allocation, and calibrated",
            "//! from the semi-analytical Rayleigh-Ritz gyroscopic vibro-acoustic solver.",
            "",
            "#![allow(clippy::excessive_precision, clippy::large_stack_arrays)]",
            "",
            "use crate::coupled_body::CoupledVibroAcousticBody;",
            "",
        ]
        for k in ("guqin", "erhu", "sanxian", "pipa", "guzheng"):
            info = audit_system(systems[k])
            assert info["passive_ok"], f"Passivity failed for {k}: {info}"
            lines.append(emit_rust_preset_fn(fn_map[k], systems[k]))
        PRESETS_RS.write_text("\n".join(lines), encoding="utf-8")
        print(f"Exported calibrated Rust modal presets -> {PRESETS_RS} ({PRESETS_RS.stat().st_size} bytes)")
    finally:
        pipe.close()


if __name__ == "__main__":
    main()
