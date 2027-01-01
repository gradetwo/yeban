#!/usr/bin/env python3
"""
40-dim Whole-Piece Expressive HL CMA-ES Fitter for Xun (《楚歌》) and Dongxiao (《平沙落雁》).

Usage:
  python3 tools/vibro_acoustic_calibrator/hl_fit_winds_remaining.py \
      --inst xun|dongxiao --gens 26 --pop 14 --out /tmp/xun_hl40_best.json
"""
from __future__ import annotations

import argparse
import concurrent.futures
import json
import math
import subprocess
import tempfile
import time
import wave
from pathlib import Path
from typing import Dict, List, Tuple

import numpy as np

BIN = Path("/tmp/yeban_target/release/examples/xun_dongxiao_hl_eval")

# (name, lo, hi, init)
XUN_SPEC: List[Tuple[str, float, float, float]] = [
    ("q_helm_scale", 0.72, 1.18, 1.00),
    ("b_jet_scale", 0.75, 1.35, 1.00),
    ("eta_bias_offset", -0.08, 0.12, 0.00),
    ("r_vortex_scale", 0.65, 1.50, 1.00),
    ("kappa_turb_scale", 0.45, 1.65, 1.00),
    ("alpha_clay_scale", 0.70, 1.12, 1.00),
    ("drive_gain_scale", 0.70, 1.15, 0.92),
    ("pm_exp_scale", 0.80, 1.25, 1.00),
    ("rad_lp_scale", 0.75, 1.35, 1.00),
    ("breath_low", 0.60, 0.92, 0.74),
    ("breath_mid", 0.60, 0.92, 0.75),
    ("breath_high", 0.60, 0.95, 0.76),
    ("phrase_start_mul", 0.88, 1.12, 0.98),
    ("phrase_end_mul", 0.88, 1.12, 1.00),
    ("atk_s", 0.035, 0.150, 0.066),
    ("rel_mid_s", 0.25, 0.95, 0.68),
    ("rel_end_s", 0.65, 1.60, 1.20),
    ("legato_dip_depth", 0.01, 0.14, 0.035),
    ("legato_dip_ms", 18.0, 75.0, 39.0),
    ("pre_legato_ms", 10.0, 48.0, 22.0),
    ("gap_scale", 0.65, 1.35, 1.00),
    ("tail_dim_depth", 0.02, 0.28, 0.10),
    ("swell_amp", 0.04, 0.24, 0.10),
    ("swell_peak", 0.30, 0.72, 0.50),
    ("first_swell_boost", 0.90, 2.00, 1.35),
    ("last_swell_boost", 0.70, 1.60, 1.10),
    ("micro_breath_amp", 0.002, 0.024, 0.009),
    ("micro_f1", 1.5, 3.2, 2.1),
    ("micro_f2", 2.5, 4.6, 3.4),
    ("vib_rate_hz", 3.6, 5.4, 4.50),
    ("vib_delay_u", 0.12, 0.36, 0.18),
    ("vib_ramp_u", 0.16, 0.40, 0.28),
    ("vib_pm_depth", 0.020, 0.095, 0.048),
    ("vib_pitch_cents", 4.0, 18.0, 10.0),
    ("swell_pitch_cents", -3.0, 7.0, 2.0),
    ("scoop_cents", -28.0, -4.0, -18.0),
    ("scoop_ms", 28.0, 95.0, 52.5),
    ("shade_scale", 0.2, 1.6, 1.0),
    ("phrase_rubato", 0.92, 1.12, 1.02),
    ("final_hold_scale", 0.88, 1.18, 1.00),
]

DONGXIAO_SPEC: List[Tuple[str, float, float, float]] = [
    ("pm_atk_alpha", 0.003, 0.022, 0.010),
    ("pm_rel_alpha", 0.003, 0.020, 0.009),
    ("tongue_tau_s", 0.0018, 0.0065, 0.0032),
    ("f0_tongue_tau_s", 0.0016, 0.0060, 0.0030),
    ("f0_legato_tau_s", 0.0035, 0.0160, 0.0075),
    ("tongue_damp_coeff", 0.12, 0.45, 0.25),
    ("g_jet_scale", 0.80, 1.25, 1.00),
    ("b_jet_scale", 0.80, 1.16, 1.00),
    ("f_emb_scale", 0.78, 1.28, 1.00),
    ("kappa_velvet_scale", 0.32, 0.65, 0.44),
    ("f_velvet_lp_scale", 0.60, 0.90, 0.76),
    ("kappa_lip_scale", 0.55, 1.45, 1.00),
    ("breath_low", 0.58, 0.92, 0.75),
    ("breath_mid", 0.60, 0.95, 0.79),
    ("breath_high", 0.62, 0.98, 0.83),
    ("strong_mul", 0.95, 1.14, 1.04),
    ("weak_mul", 0.80, 1.02, 0.92),
    ("atk_phrase_s", 0.035, 0.140, 0.070),
    ("legato_dip_depth", 0.02, 0.18, 0.09),
    ("legato_dip_ms", 20.0, 80.0, 45.0),
    ("rel_mid_s", 0.14, 0.40, 0.24),
    ("rel_end_s", 0.30, 0.78, 0.48),
    ("emb_base", 0.24, 0.48, 0.34),
    ("emb_reg_slope", -0.06, 0.20, 0.06),
    ("emb_p_slope", -0.06, 0.18, 0.05),
    ("swell_amp", 0.06, 0.28, 0.14),
    ("swell_peak", 0.30, 0.72, 0.48),
    ("first_swell_boost", 0.90, 1.85, 1.30),
    ("micro_breath_amp", 0.002, 0.022, 0.008),
    ("gap_scale", 0.65, 1.35, 1.00),
    ("vib_rate_hz", 3.8, 5.4, 4.50),
    ("vib_delay_u", 0.12, 0.36, 0.20),
    ("vib_ramp_u", 0.16, 0.42, 0.30),
    ("vib_pm_depth", 0.05, 0.18, 0.12),
    ("vib_pitch_cents", 4.0, 16.0, 9.0),
    ("vib_ref_scale", 0.82, 1.18, 1.00),
    ("scoop_cents", -26.0, -3.0, -14.0),
    ("scoop_ms", 25.0, 85.0, 48.0),
    ("tail_fall_cents", -12.0, 0.0, -5.0),
    ("lyrical_rubato", 0.92, 1.14, 1.03),
]


def load_wav_mono(path: Path) -> Tuple[int, np.ndarray]:
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        raw = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16)
    return sr, raw.astype(np.float64) / 32768.0


def est_f0_autocorr(seg: np.ndarray, sr: int, f_nom: float) -> float:
    if len(seg) < 256:
        return f_nom
    seg = seg - np.mean(seg)
    e = float(np.sum(seg * seg))
    if e < 1e-8:
        return f_nom
    w = np.hanning(len(seg))
    x = seg * w
    nfft = 1 << int(math.ceil(math.log2(len(x) * 2)))
    X = np.fft.rfft(x, n=nfft)
    ac = np.fft.irfft(X * np.conj(X), n=nfft)[: len(x)]
    lo = max(12, int(sr / (f_nom * 1.35)))
    hi = min(len(ac) - 2, int(sr / (f_nom * 0.72)))
    if hi <= lo + 2:
        return f_nom
    pk = lo + int(np.argmax(ac[lo:hi]))
    # parabolic interpolation
    y0, y1, y2 = ac[pk - 1], ac[pk], ac[pk + 1]
    denom = (y0 - 2.0 * y1 + y2)
    delta = 0.5 * (y0 - y2) / denom if abs(denom) > 1e-12 else 0.0
    lag = pk + max(-0.5, min(0.5, delta))
    return float(sr / lag) if lag > 1.0 else f_nom


def pitch_norm_brill_db(seg: np.ndarray, sr: int, f0: float) -> float:
    if len(seg) < 512:
        return -25.0
    w = np.hanning(len(seg))
    P = np.abs(np.fft.rfft(seg * w)) ** 2 + 1e-18
    freqs = np.fft.rfftfreq(len(seg), 1.0 / sr)
    lo = (freqs >= 0.7 * f0) & (freqs <= 2.3 * f0)
    hi = (freqs >= 2.5 * f0) & (freqs <= min(7.5 * f0, 7500.0))
    return float(10.0 * math.log10((float(np.sum(P[hi])) + 1e-18) / (float(np.sum(P[lo])) + 1e-18)))


def evaluate_audio(inst: str, x: np.ndarray, sr: int, meta: List[Dict]) -> Tuple[float, Dict[str, float]]:
    if len(x) < sr or not np.all(np.isfinite(x)):
        return 1e6, {"err": 1.0}

    dry_pk = float(np.max(np.abs(x)))
    dc = float(abs(np.mean(x)))
    d2 = np.abs(np.diff(x, n=2))
    max_d2 = float(np.max(d2)) if len(d2) else 0.0

    # Glitch check: sudden huge d2 spikes relative to RMS
    rms_all = float(np.sqrt(np.mean(x * x))) + 1e-9
    n_glitch = int(np.sum(d2 > max(0.22, 4.5 * rms_all)))

    # Flat-top clipping check
    pinned = int(np.sum(np.abs(x) >= 0.992))

    # HF cleanliness on sustained frames
    win, hop = 4096, 2048
    w = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / sr)
    hf35_list, hf58_list = [], []
    m35 = (freqs >= 3200.0) & (freqs < 5000.0)
    m58 = (freqs >= 5000.0) & (freqs < 8000.0)
    for st in range(0, len(x) - win, hop):
        seg = x[st : st + win]
        r = float(np.sqrt(np.mean(seg * seg)))
        if r < 0.03:
            continue
        P = np.abs(np.fft.rfft(seg * w)) ** 2 + 1e-18
        tot = float(np.sum(P))
        hf35_list.append(10.0 * math.log10(float(np.sum(P[m35])) / tot))
        hf58_list.append(10.0 * math.log10(float(np.sum(P[m58])) / tot))
    hf35 = float(np.median(hf35_list)) if hf35_list else -80.0
    hf58 = float(np.median(hf58_list)) if hf58_list else -80.0

    # Per-note expressive metrics
    note_rms_db = []
    pitch_errs = []
    swell_dbs = []
    swell_brs = []
    vib_early_list = []
    vib_late_list = []
    brill_vals = []
    legato_dips = []

    for idx, m in enumerate(meta):
        i0 = int(m["t0"] * sr)
        i1 = min(len(x), int(m["t1"] * sr))
        f0 = float(m["f0"])
        if i1 - i0 < int(0.25 * sr):
            continue
        seg = x[i0:i1]
        n = len(seg)
        mid = seg[int(0.20 * n) : int(0.75 * n)]
        r_mid = float(np.sqrt(np.mean(mid * mid))) + 1e-9
        note_rms_db.append(20.0 * math.log10(r_mid))

        # Pitch accuracy on steady core
        f_est = est_f0_autocorr(seg[int(0.25 * n) : int(0.55 * n)], sr, f0)
        cents_err = abs(1200.0 * math.log2(max(f_est, 1.0) / f0))
        pitch_errs.append(cents_err)

        # Within-note swell (peak vs early)
        s_early = seg[int(0.10 * n) : int(0.24 * n)]
        s_mid = seg[int(0.35 * n) : int(0.65 * n)]
        r_e = float(np.sqrt(np.mean(s_early * s_early))) + 1e-9
        r_m = float(np.sqrt(np.mean(s_mid * s_mid))) + 1e-9
        swell_dbs.append(20.0 * math.log10(r_m / r_e))

        b_e = pitch_norm_brill_db(s_early, sr, f0)
        b_m = pitch_norm_brill_db(s_mid, sr, f0)
        swell_brs.append(b_m - b_e)
        brill_vals.append(b_m)

        # Vibrato early vs late (pitch std in cents on 45ms windows)
        if n > int(0.85 * sr):
            win_v = int(0.050 * sr)
            hop_v = int(0.020 * sr)
            e_p, l_p = [], []
            for k in range(int(0.08 * n), int(0.24 * n) - win_v, hop_v):
                fe = est_f0_autocorr(seg[k : k + win_v], sr, f0)
                e_p.append(1200.0 * math.log2(max(fe, 1.0) / f0))
            for k in range(int(0.45 * n), int(0.82 * n) - win_v, hop_v):
                fe = est_f0_autocorr(seg[k : k + win_v], sr, f0)
                l_p.append(1200.0 * math.log2(max(fe, 1.0) / f0))
            if len(e_p) >= 2 and len(l_p) >= 4:
                vib_early_list.append(float(np.std(e_p)))
                vib_late_list.append(float(np.std(l_p)))

        # Legato boundary smoothness
        if idx > 0 and abs(m["t0"] - meta[idx - 1]["t1"]) < 0.02:
            b0 = max(0, i0 - int(0.025 * sr))
            b1 = min(len(x), i0 + int(0.025 * sr))
            pre_r = float(np.sqrt(np.mean(x[max(0, i0 - int(0.08 * sr)) : i0 - int(0.03 * sr)] ** 2))) + 1e-9
            dip_r = float(np.min([np.sqrt(np.mean(x[k : k + 240] ** 2)) for k in range(b0, b1 - 240, 120)])) + 1e-9
            legato_dips.append(20.0 * math.log10(pre_r / dip_r))

    pitch_med = float(np.median(pitch_errs)) if pitch_errs else 50.0
    dyn_db = float(np.percentile(note_rms_db, 90) - np.percentile(note_rms_db, 10)) if len(note_rms_db) >= 3 else 0.0
    swell_med = float(np.median(swell_dbs)) if swell_dbs else 0.0
    swell_br_med = float(np.median(swell_brs)) if swell_brs else 0.0
    vib_e = float(np.median(vib_early_list)) if vib_early_list else 0.0
    vib_l = float(np.median(vib_late_list)) if vib_late_list else 0.0
    leg_dip = float(np.median(legato_dips)) if legato_dips else 0.0

    # Loss pillars
    loss = 0.0
    # 1. Glitch & clipping & headroom
    loss += 40.0 * n_glitch
    loss += 0.5 * pinned
    if dry_pk > 0.84:
        loss += 250.0 * (dry_pk - 0.84) ** 2
    elif dry_pk < 0.30:
        loss += 120.0 * (0.30 - dry_pk) ** 2
    loss += 500.0 * max(0.0, dc - 0.005) ** 2
    loss += 60.0 * max(0.0, max_d2 - 0.14) ** 2

    # 2. Pitch accuracy
    loss += 1.2 * max(0.0, pitch_med - 4.0) ** 2

    # 3. Instrument-specific expressive targets
    if inst == "xun":
        # Warm, meditative, deep swell, gentle vibrato, clean HF (<= -38 / -46 dB)
        loss += 3.0 * max(0.0, 2.2 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 6.0) ** 2
        loss += 4.5 * max(0.0, 1.4 - swell_med) ** 2 + 1.5 * max(0.0, swell_med - 4.2) ** 2
        loss += 2.5 * max(0.0, 0.35 - swell_br_med) ** 2
        loss += 0.15 * max(0.0, vib_e - 3.5) ** 2
        loss += 0.08 * max(0.0, 6.5 - vib_l) ** 2 + 0.08 * max(0.0, vib_l - 13.5) ** 2
        loss += 1.8 * max(0.0, 0.8 - leg_dip) ** 2 + 1.5 * max(0.0, leg_dip - 4.5) ** 2
        loss += 4.0 * max(0.0, hf35 - (-38.0)) ** 2 + 4.0 * max(0.0, hf58 - (-46.0)) ** 2
    else:  # dongxiao
        # Velvety breath, expressive abdominal vibrato, wider dynamic & swell range, clean HF (<= -32 / -38 dB)
        loss += 3.0 * max(0.0, 2.8 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 7.5) ** 2
        loss += 4.5 * max(0.0, 1.6 - swell_med) ** 2 + 1.5 * max(0.0, swell_med - 4.8) ** 2
        loss += 2.5 * max(0.0, 0.45 - swell_br_med) ** 2
        loss += 0.15 * max(0.0, vib_e - 3.5) ** 2
        loss += 0.08 * max(0.0, 7.0 - vib_l) ** 2 + 0.08 * max(0.0, vib_l - 15.0) ** 2
        loss += 1.8 * max(0.0, 1.2 - leg_dip) ** 2 + 1.5 * max(0.0, leg_dip - 5.5) ** 2
        loss += 4.0 * max(0.0, hf35 - (-60.0)) ** 2 + 4.0 * max(0.0, hf58 - (-70.0)) ** 2

    metrics = {
        "loss": round(loss, 4),
        "n_glitch": n_glitch,
        "pinned": pinned,
        "dry_pk": round(dry_pk, 4),
        "max_d2": round(max_d2, 4),
        "pitch_med": round(pitch_med, 2),
        "dyn_dB": round(dyn_db, 2),
        "swell_dB": round(swell_med, 2),
        "swell_br": round(swell_br_med, 2),
        "vib_e": round(vib_e, 2),
        "vib_l": round(vib_l, 2),
        "leg_dip": round(leg_dip, 2),
        "hf35": round(hf35, 1),
        "hf58": round(hf58, 1),
    }
    return float(loss), metrics


def eval_candidate(args_tuple) -> Tuple[float, Dict[str, float]]:
    inst, vec, workdir, cid = args_tuple
    p_file = workdir / f"p_{cid}.json"
    w_file = workdir / f"w_{cid}.wav"
    m_file = workdir / f"m_{cid}.json"
    p_file.write_text(json.dumps([float(v) for v in vec]))
    res = subprocess.run(
        [str(BIN), "--inst", inst, "--params", str(p_file), "--out", str(w_file), "--meta", str(m_file)],
        capture_output=True,
        text=True,
    )
    if res.returncode != 0 or not w_file.exists():
        return 1e6, {"err": 1.0}
    sr, x = load_wav_mono(w_file)
    meta = json.loads(m_file.read_text())
    return evaluate_audio(inst, x, sr, meta)


def run_cma(inst: str, spec: List[Tuple[str, float, float, float]], gens: int, pop: int, out_path: Path):
    dim = len(spec)
    lo = np.array([s[1] for s in spec], dtype=np.float64)
    hi = np.array([s[2] for s in spec], dtype=np.float64)
    init = np.array([s[3] for s in spec], dtype=np.float64)
    xmean = np.clip((init - lo) / (hi - lo), 0.02, 0.98)

    sigma = 0.16
    mu = max(4, pop // 2)
    weights = np.log(mu + 0.5) - np.log(np.arange(1, mu + 1))
    weights /= np.sum(weights)
    mueff = 1.0 / np.sum(weights**2)
    cc = (4.0 + mueff / dim) / (dim + 4.0 + 2.0 * mueff / dim)
    cs = (mueff + 2.0) / (dim + mueff + 5.0)
    c1 = 2.0 / ((dim + 1.3) ** 2 + mueff)
    cmu = min(1.0 - c1, 2.0 * (mueff - 2.0 + 1.0 / mueff) / ((dim + 2.0) ** 2 + mueff))
    damps = 1.0 + 2.0 * max(0.0, math.sqrt((mueff - 1.0) / (dim + 1.0)) - 1.0) + cs
    chiN = math.sqrt(dim) * (1.0 - 1.0 / (4.0 * dim) + 1.0 / (21.0 * dim * dim))

    pc = np.zeros(dim)
    ps = np.zeros(dim)
    C_diag = np.ones(dim)
    rng = np.random.default_rng(42 if inst == "xun" else 77)

    with tempfile.TemporaryDirectory(prefix=f"hl40_{inst}_") as td:
        workdir = Path(td)
        # Evaluate warm-start baseline first
        init_loss, init_m = eval_candidate((inst, init, workdir, 9999))
        print(f"[{inst}] INIT loss={init_loss:.4f} metrics={init_m}", flush=True)
        best_loss = init_loss
        best_vec = init.copy()
        best_m = init_m

        t0 = time.time()
        with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, pop)) as pool:
            for g in range(gens):
                D = np.sqrt(C_diag)
                zs = rng.standard_normal((pop, dim))
                xs = np.clip(xmean + sigma * (zs * D), 0.0, 1.0)
                vecs = lo + xs * (hi - lo)
                tasks = [(inst, vecs[k], workdir, k) for k in range(pop)]
                results = list(pool.map(eval_candidate, tasks))
                losses = np.array([r[0] for r in results])
                order = np.argsort(losses)

                if losses[order[0]] < best_loss:
                    best_loss = float(losses[order[0]])
                    best_vec = vecs[order[0]].copy()
                    best_m = results[order[0]][1]

                old_mean = xmean.copy()
                xmean = np.sum(xs[order[:mu]] * weights[:, None], axis=0)
                z_w = (xmean - old_mean) / (sigma * D + 1e-12)
                ps = (1.0 - cs) * ps + math.sqrt(cs * (2.0 - cs) * mueff) * z_w
                hsig = float(np.linalg.norm(ps) / math.sqrt(1.0 - (1.0 - cs) ** (2 * (g + 1))) / chiN < 1.4 + 2.0 / (dim + 1.0))
                pc = (1.0 - cc) * pc + hsig * math.sqrt(cc * (2.0 - cc) * mueff) * (xmean - old_mean) / sigma
                artmp = (xs[order[:mu]] - old_mean) / sigma
                C_diag = (
                    (1.0 - c1 - cmu) * C_diag
                    + c1 * (pc**2 + (1.0 - hsig) * cc * (2.0 - cc) * C_diag)
                    + cmu * np.sum(weights[:, None] * (artmp**2), axis=0)
                )
                C_diag = np.clip(C_diag, 1e-4, 2.5)
                sigma *= math.exp((cs / damps) * (np.linalg.norm(ps) / chiN - 1.0))
                sigma = float(np.clip(sigma, 0.012, 0.35))

                if (g + 1) % 5 == 0 or g == gens - 1:
                    print(
                        f"[{inst}] gen {g+1:02d}/{gens} ({time.time()-t0:.1f}s) "
                        f"best={best_loss:.4f} gen_best={losses[order[0]]:.4f} sig={sigma:.3f} m={best_m}",
                        flush=True,
                    )

    payload = {
        "inst": inst,
        "dim": dim,
        "init_loss": init_loss,
        "init_metrics": init_m,
        "best_loss": best_loss,
        "best_metrics": best_m,
        "params": [float(v) for v in best_vec],
        "named": {spec[i][0]: float(best_vec[i]) for i in range(dim)},
    }
    out_path.write_text(json.dumps(payload, indent=2))
    print(f"[{inst}] Saved best 40-dim params to {out_path}", flush=True)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--inst", required=True, choices=["xun", "dongxiao"])
    ap.add_argument("--gens", type=int, default=26)
    ap.add_argument("--pop", type=int, default=14)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    spec = XUN_SPEC if args.inst == "xun" else DONGXIAO_SPEC
    run_cma(args.inst, spec, args.gens, args.pop, Path(args.out))


if __name__ == "__main__":
    main()
