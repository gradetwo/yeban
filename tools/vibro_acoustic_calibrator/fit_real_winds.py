#!/usr/bin/env python3
"""
Multi-Register, Subharmonic-Proof Closed-Loop CMA-ES Physical Parameter Calibration
for All 4 Chinese Winds (Suona, Xun, Dizi, Dongxiao) using exact compiled Rust engines.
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
from scipy.io import wavfile

from calibrator import (
    _erb_edges,
    _normalize_rms,
    cma_es_optimize,
    loss_texture,
    loss_tilt_stft,
)

FS = 48000
BIN_PATH = Path("/tmp/yeban-target/release/examples/wind_calibrate_eval")
MULTI_META = Path("/tmp/wind_real/seg/multi_meta.json")
OUT_JSON = Path("/tmp/wind_real/calibrated_wind_params_v2.json")


def load_ref_wav(path: Path, max_s: float = 0.35) -> np.ndarray:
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
    edges = _erb_edges(100.0, 9500.0, n_bands)
    out = np.zeros(n_bands)
    for b in range(n_bands):
        m = (freqs >= edges[b]) & (freqs < edges[b + 1])
        out[b] = math.log10(float(np.sum(p[m])) + 1e-12)
    return out


def full_acoustic_metrics(x: np.ndarray, f0: float, fs: float = FS, n_harm: int = 6):
    nfft = 16384
    seg = x[: min(len(x), nfft)]
    w = seg * np.hanning(len(seg))
    p = np.abs(np.fft.rfft(w, nfft)) ** 2 + 1e-18
    freqs = np.fft.rfftfreq(nfft, 1.0 / fs)
    tot = float(np.sum(p))
    sc = float(np.sum(freqs * p) / tot)
    hf6 = float(np.sum(p[freqs > 6000.0]) / tot)
    hf3 = float(np.sum(p[freqs > 3000.0]) / tot)

    # Subharmonic energy check (30 Hz .. 0.84 * f0) — catches f0/2 and f0/3 period doubling!
    m_sub = (freqs >= 30.0) & (freqs < f0 * 0.84)
    sub_e = float(np.sum(p[m_sub]))
    sub_ratio = sub_e / tot
    sub_peak_db = 10.0 * math.log10(float(np.max(p[m_sub])) + 1e-18) if np.any(m_sub) else -120.0

    # Harmonic profile relative to H1
    dbs = np.zeros(n_harm)
    harm_e = 0.0
    for h in range(1, n_harm + 1):
        fh = h * f0
        m = (freqs >= fh * 0.95) & (freqs <= fh * 1.05)
        if np.any(m):
            dbs[h - 1] = 10.0 * math.log10(float(np.max(p[m])) + 1e-18)
            harm_e += float(np.sum(p[m]))
        else:
            dbs[h - 1] = -90.0
    for h in range(n_harm + 1, 12):
        fh = h * f0
        if fh > 14000.0:
            break
        m = (freqs >= fh * 0.96) & (freqs <= fh * 1.04)
        harm_e += float(np.sum(p[m]))
    harm_ratio = min(harm_e / tot, 1.0)
    sub_rel_h1_db = sub_peak_db - dbs[0]

    # True pitch check via full-range peak near f0
    m_f0 = (freqs >= f0 * 0.86) & (freqs <= f0 * 1.14)
    f_near = float(freqs[np.argmax(p * m_f0)]) if np.any(m_f0) else f0
    cents_err = abs(1200.0 * math.log2(max(f_near, 1.0) / max(f0, 1.0)))
    return dbs - dbs[0], sc, hf3, hf6, harm_ratio, cents_err, sub_ratio, sub_rel_h1_db


class WindEvalPipe:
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
        breath: float,
        params: List[float],
    ) -> Tuple[float, np.ndarray]:
        p12 = list(params) + [0.0] * (12 - len(params))
        payload = struct.pack("<IIff", inst_id, n_samples, float(f0), float(breath)) + np.asarray(
            p12[:12], dtype="<f4"
        ).tobytes()
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(payload)
        self.proc.stdin.flush()

        n_bytes = (n_samples + 1) * 4
        buf = bytearray()
        while len(buf) < n_bytes:
            chunk = self.proc.stdout.read(n_bytes - len(buf))
            if not chunk:
                raise RuntimeError("wind_calibrate_eval exited unexpectedly")
            buf.extend(chunk)
        arr = np.frombuffer(buf, dtype="<f4")
        return float(arr[0]), arr[1:].astype(np.float64)

    def close(self):
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


SPECS = {
    "suona": {
        "inst_id": 0,
        "breath_bounds": (0.55, 0.85),
        "test_pitches": [293.66, 440.4, 592.6],  # D4, A4 (real ref 0), D5 (real ref 1)
        "names": [
            "kappa_apex",
            "r_staple",
            "tau_staple_ratio",
            "g_reed_0",
            "f_reed",
            "zeta_reed",
            "eps_beat",
            "f_c_base",
            "f_bell",
            "q_bell",
            "alpha_wall",
        ],
        "bounds": [
            (14.0, 32.0),      # kappa_apex (real suona steep cone!)
            (0.06, 0.28),      # r_staple
            (0.08, 0.18),      # tau_staple_ratio
            (0.32, 0.72),      # g_reed_0 (prevent period-doubling overdrive!)
            (1600.0, 2700.0),  # f_reed
            (0.28, 0.62),      # zeta_reed
            (0.025, 0.080),    # eps_beat
            (1050.0, 1850.0),  # f_c_base
            (1450.0, 2250.0),  # f_bell (brass horn formant!)
            (2.0, 5.5),        # q_bell
            (0.010, 0.032),    # alpha_wall
        ],
    },
    "xun": {
        "inst_id": 1,
        "breath_bounds": (0.55, 0.85),
        "test_pitches": [196.0, 293.66, 393.4],  # G3, D4, G4 (real ref 0)
        "names": [
            "q_helm_0",
            "r_emb_area",
            "b_jet_soft",
            "eta_bias_0",
            "r_vortex_nl",
            "kappa_turb",
            "fc1_ratio",
            "fc2_ratio",
            "alpha_clay_hf",
        ],
        "bounds": [
            (24.0, 50.0),      # q_helm_0
            (1.4, 3.0),        # r_emb_area
            (0.28, 0.55),      # b_jet_soft (soft saturation -> NO square-wave buzz!)
            (0.06, 0.30),      # eta_bias_0 (nonzero bias -> warm H2 > H3!)
            (0.60, 2.00),      # r_vortex_nl (keeps amplitude smooth, prevents overdriving)
            (0.012, 0.035),    # kappa_turb (gentle warm clay breath halo)
            (2.4, 3.5),        # fc1_ratio
            (3.7, 5.2),        # fc2_ratio
            (0.30, 0.78),      # alpha_clay_hf
        ],
    },
    "dizi": {
        "inst_id": 2,
        "breath_bounds": (0.65, 0.98),
        "test_pitches": [452.8, 587.33, 784.0],  # A#4 (real ref 0), D5, G5
        "names": [
            "r_cork",
            "g_jet_0",
            "b_jet_ratio",
            "f_dimo",
            "zeta_dimo",
            "chi_dimo",
            "p_dimo_th",
            "beta_asym",
            "f_c_holes",
            "alpha_bamboo",
            "kappa_turb",
        ],
        "bounds": [
            (0.02, 0.065),     # r_cork
            (0.65, 1.35),      # g_jet_0
            (0.16, 0.36),      # b_jet_ratio
            (2200.0, 3900.0),  # f_dimo
            (0.07, 0.22),      # zeta_dimo
            (0.07, 0.26),      # chi_dimo (audible singing dimo!)
            (0.10, 0.38),      # p_dimo_th
            (0.45, 1.30),      # beta_asym
            (1700.0, 3100.0),  # f_c_holes
            (0.006, 0.022),    # alpha_bamboo
            (0.010, 0.028),    # kappa_turb
        ],
    },
    "dongxiao": {
        "inst_id": 3,
        "breath_bounds": (0.60, 0.85),
        "test_pitches": [293.66, 444.4, 539.3],  # D4, A4 (real ref 1), C#5 (real ref 2)
        "names": [
            "g_jet_0",
            "b_jet_ratio",
            "f_emb_inertance",
            "f_c_holes",
            "alpha_bamboo",
            "kappa_velvet",
            "f_velvet_lp",
            "kappa_lip",
        ],
        "bounds": [
            (0.58, 1.20),      # g_jet_0 (strong oscillation through B4/C#5!)
            (0.32, 0.54),      # b_jet_ratio
            (1450.0, 2600.0),  # f_emb_inertance (keeps upper register alive!)
            (1200.0, 2200.0),  # f_c_holes
            (0.008, 0.026),    # alpha_bamboo
            (0.032, 0.088),    # kappa_velvet (audible silky bamboo breath!)
            (950.0, 1950.0),   # f_velvet_lp
            (0.06, 0.24),      # kappa_lip
        ],
    },
}


def decode_u(u: np.ndarray, bounds: List[Tuple[float, float]]) -> List[float]:
    return [lo + float(np.clip(ui, 0.0, 1.0)) * (hi - lo) for ui, (lo, hi) in zip(u, bounds)]


def calibrate_wind(pipe: WindEvalPipe, name: str, ref_list: List[Dict], n_gens: int = 24, pop_size: int = 16) -> Dict:
    t0 = time.time()
    spec = SPECS[name]
    inst_id = spec["inst_id"]
    n_samples = int(0.28 * FS)

    # Load primary real reference(s)
    refs = []
    for r in ref_list:
        xr = _normalize_rms(load_ref_wav(Path(r["path"]), max_s=0.28))
        h_db, sc, hf3, hf6, hrat, _, _, _ = full_acoustic_metrics(xr, r["f0"], FS)
        refs.append({
            "f0": r["f0"],
            "xr": xr,
            "erb": erb_log_spectrum(xr, FS),
            "harm": h_db,
            "sc": sc,
            "hf3": hf3,
            "hf6": hf6,
            "hrat": hrat,
        })

    all_bounds = spec["bounds"] + [spec["breath_bounds"]]
    dim = len(all_bounds)
    init_mean = np.full(dim, 0.5, dtype=np.float64)
    state = {"best_loss": 1e9, "best_params": None, "best_breath": 0.7, "best_summary": None, "evals": 0}

    def objective(u: np.ndarray) -> float:
        state["evals"] += 1
        vals = decode_u(u, all_bounds)
        params, breath = vals[:-1], vals[-1]

        rmss = []
        note_losses = []
        summary = []

        for idx_p, f0 in enumerate(spec["test_pitches"]):
            pen, x_sim = pipe.eval_candidate(inst_id, n_samples, f0, breath, params)
            if pen > 0.0:
                return 60.0 + min(pen, 40.0)
            if not np.all(np.isfinite(x_sim)):
                return 55.0
            rms = float(np.sqrt(np.mean(x_sim * x_sim) + 1e-18))
            if rms < 0.015:
                return 45.0 - min(rms * 500.0, 5.0)
            rmss.append(rms)

            xs = _normalize_rms(x_sim)
            max_jump = float(np.max(np.abs(np.diff(xs))))
            p999_jump = float(np.percentile(np.abs(np.diff(xs)), 99.9))
            h_db, sc, hf3, hf6, hrat, cents_err, sub_ratio, sub_rel_h1 = full_acoustic_metrics(xs, f0, FS)

            # HARD subharmonic / period-doubling penalty (critical for Suona!)
            sub_pen = 0.0
            if sub_ratio > 0.015:
                sub_pen += (sub_ratio - 0.015) * 80.0
            if sub_rel_h1 > -24.0:
                sub_pen += (sub_rel_h1 + 24.0) * 0.8

            jump_pen = max(0.0, max_jump - 0.42) * 5.0 + max(0.0, p999_jump - 0.28) * 4.0
            pitch_pen = max(0.0, cents_err - 28.0) * 0.05
            hnr_pen = max(0.0, 0.94 - hrat) * 20.0
            hf6_pen = max(0.0, hf6 - 0.012) * 35.0

            # Instrument-specific spectral & real-recording matching
            spec_loss = 0.0
            if name == "suona":
                # Match real CTIS suona: A4 (idx 1 -> ref 0), D5 (idx 2 -> ref 1)
                if idx_p in (1, 2) and (idx_p - 1) < len(refs):
                    ref = refs[idx_p - 1]
                    sim_erb = erb_log_spectrum(xs, FS)
                    l_erb = float(np.mean(np.abs(ref["erb"] - sim_erb)))
                    l_harm = float(np.mean(np.abs(np.clip(ref["harm"], -35, 25) - np.clip(h_db, -35, 25)))) / 12.0
                    l_sc = abs(math.log2(max(sc, 100.0) / max(ref["sc"], 100.0)))
                    spec_loss = 0.35 * l_erb + 0.45 * l_harm + 0.30 * l_sc
                else:
                    # D4: require strong brassy harmonics (H2, H3 > H1 - 4 dB) & clean sc in 1000..2200 Hz
                    spec_loss = max(0.0, -4.0 - h_db[1]) * 0.08 + max(0.0, 0.0 - h_db[2]) * 0.08 + abs(math.log2(max(sc, 100.0) / 1450.0)) * 0.25
            elif name == "xun":
                # KILL square-wave H3 buzz across ALL registers! Real xun: H2 ~ -17..-21 dB, H3 ~ -30..-40 dB (H2 > H3 + 8 dB!)
                buzz_pen = max(0.0, h_db[2] - (-24.0)) * 0.25 + max(0.0, (h_db[2] - h_db[1]) + 6.0) * 0.22
                h2_loss = abs(h_db[1] - (-18.0)) * 0.04
                sc_target = f0 * 1.04
                l_sc = abs(math.log2(max(sc, 80.0) / sc_target)) * 0.6
                if idx_p == 2 and len(refs) > 0:
                    ref = refs[0]
                    sim_erb = erb_log_spectrum(xs, FS)
                    spec_loss = 0.30 * float(np.mean(np.abs(ref["erb"] - sim_erb))) + buzz_pen + h2_loss + l_sc
                else:
                    spec_loss = buzz_pen + h2_loss + l_sc
            elif name == "dizi":
                # Real singing Dizi: H2 around -6..-13 dB, H3 around -14..-24 dB, bright dimo shimmer!
                if idx_p == 0 and len(refs) > 0:
                    ref = refs[0]
                    sim_erb = erb_log_spectrum(xs, FS)
                    l_erb = float(np.mean(np.abs(ref["erb"] - sim_erb)))
                    l_harm = float(np.mean(np.abs(np.clip(ref["harm"], -40, 15) - np.clip(h_db, -40, 15)))) / 14.0
                    spec_loss = 0.35 * l_erb + 0.35 * l_harm
                else:
                    # Singing D5/G5: want crisp H2 (-6..-12), audible H3 (-14..-22), sc ~ 1.35..1.75 * f0
                    spec_loss = (
                        abs(h_db[1] - (-8.5)) * 0.04
                        + abs(h_db[2] - (-17.5)) * 0.04
                        + abs(math.log2(max(sc, 100.0) / (f0 * 1.48))) * 0.35
                    )
            elif name == "dongxiao":
                # Real Dongxiao: warm H2 (-15..-20 dB), soft H3 (-27..-36 dB), sc ~ 1.06 * f0, silky breath
                if idx_p == 1 and len(refs) > 1:
                    ref = refs[1]
                    sim_erb = erb_log_spectrum(xs, FS)
                    l_erb = float(np.mean(np.abs(ref["erb"] - sim_erb)))
                    l_harm = float(np.mean(np.abs(np.clip(ref["harm"], -45, 10) - np.clip(h_db, -45, 10)))) / 14.0
                    l_sc = abs(math.log2(max(sc, 100.0) / max(ref["sc"], 100.0)))
                    spec_loss = 0.35 * l_erb + 0.35 * l_harm + 0.25 * l_sc
                else:
                    spec_loss = (
                        abs(h_db[1] - (-17.5)) * 0.035
                        + abs(h_db[2] - (-30.0)) * 0.03
                        + abs(math.log2(max(sc, 100.0) / (f0 * 1.08))) * 0.4
                    )

            note_losses.append(spec_loss + sub_pen + jump_pen + pitch_pen + hnr_pen + hf6_pen)
            summary.append({
                "f0": f0, "rms": round(rms, 3), "sc": round(sc, 0),
                "hrat": round(hrat, 3), "sub_db": round(sub_rel_h1, 1),
                "sub_r": round(sub_ratio, 4), "max_j": round(max_jump, 3),
                "H": [round(float(v), 1) for v in h_db[:4]],
            })

        # Cross-register loudness evenness penalty!
        rms_ratio = max(rmss) / max(min(rmss), 1e-6)
        even_pen = max(0.0, rms_ratio - 1.75) * 1.5

        total_loss = float(np.mean(note_losses)) + even_pen
        if total_loss < state["best_loss"]:
            state["best_loss"] = total_loss
            state["best_params"] = dict(zip(spec["names"], params))
            state["best_breath"] = float(breath)
            state["best_summary"] = summary
        return total_loss

    cma_es_optimize(objective, init_mean, sigma0=0.28, n_gens=n_gens, pop_size=pop_size, seed=101 + inst_id)
    dt = time.time() - t0
    print(f"\n[{name.upper()}] done in {dt:.1f}s ({state['evals']} evals) | best_loss={state['best_loss']:.4f} | breath={state['best_breath']:.3f}")
    if state["best_summary"]:
        for s in state["best_summary"]:
            print(f"  f0={s['f0']:6.1f}Hz rms={s['rms']:.3f} sc={s['sc']:5.0f}Hz hnr={s['hrat']:.3f} sub={s['sub_db']:5.1f}dB({s['sub_r']*100:.2f}%) j={s['max_j']:.3f} H1..4={s['H']}")
        print("  PARAMS:")
        for k, v in state["best_params"].items():
            print(f"    {k}: {v:.5f}")
    return {
        "name": name,
        "best_loss": state["best_loss"],
        "best_breath": state["best_breath"],
        "best_params": state["best_params"],
        "best_summary": state["best_summary"],
    }


def main():
    multi_meta = json.loads(MULTI_META.read_text(encoding="utf-8"))
    pipe = WindEvalPipe()
    results = {}
    try:
        for name in ["suona", "xun", "dizi", "dongxiao"]:
            results[name] = calibrate_wind(pipe, name, multi_meta[name], n_gens=24, pop_size=16)
    finally:
        pipe.close()
    OUT_JSON.write_text(json.dumps(results, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"\nSaved multi-register calibrated wind parameters to {OUT_JSON}")


if __name__ == "__main__":
    main()
