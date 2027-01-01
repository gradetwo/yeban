#!/usr/bin/env python3
"""
40-dim Whole-Piece Expressive HL CMA-ES Fitter for Plucked Chinese Strings:
Guqin (《关山月》), Pipa (《春江花月夜》), Sanxian (《十八板》), Guzheng (《渔舟唱晚》).

Usage:
  python3 tools/vibro_acoustic_calibrator/hl_fit_plucked.py \
      --inst guqin|pipa|sanxian|guzheng --gens 26 --pop 14 --out /tmp/guqin_hl40_best.json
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

BIN = Path("/tmp/yeban_target/release/examples/plucked_hl_eval")

COMMON_22: List[Tuple[str, float, float, float]] = [
    ("loop_gain_delta", -0.0020, 0.0010, 0.0),
    ("lp_alpha_scale", 0.65, 1.40, 1.00),
    ("pluck_pos_scale", 0.72, 1.32, 1.00),
    ("hardness_scale", 0.65, 1.38, 1.00),
    ("body_lp_scale", 0.65, 1.38, 1.00),
    ("vel_master", 0.72, 1.16, 0.94),
    ("vel_low_mul", 0.80, 1.24, 1.00),
    ("vel_mid_mul", 0.82, 1.20, 1.00),
    ("vel_high_mul", 0.80, 1.24, 1.00),
    ("strong_weak_contrast", 0.02, 0.30, 0.12),
    ("tempo_scale", 0.90, 1.10, 1.00),
    ("phrase1_vel", 0.85, 1.15, 0.98),
    ("phrase2_vel", 0.85, 1.18, 1.02),
    ("phrase3_vel", 0.85, 1.20, 1.04),
    ("phrase_arch_depth", 0.02, 0.22, 0.09),
    ("phrase_end_rit", 0.00, 0.20, 0.06),
    ("swing_ratio", -0.06, 0.10, 0.02),
    ("micro_timing_ms", 1.0, 12.0, 4.5),
    ("micro_vel_amp", 0.01, 0.11, 0.045),
    ("cadence_vel_boost", -0.08, 0.20, 0.06),
    ("ascending_vel_slope", -0.08, 0.20, 0.06),
    ("tail_pad_scale", 0.85, 1.30, 1.00),
]

GUQIN_EXTRA: List[Tuple[str, float, float, float]] = [
    ("sanyin_vel", 0.82, 1.18, 1.00),
    ("anyin_vel", 0.82, 1.18, 1.00),
    ("fanyin_vel", 0.82, 1.22, 1.02),
    ("slide_time_scale", 0.72, 1.35, 1.00),
    ("slide_up_scale", 0.78, 1.28, 1.00),
    ("slide_down_scale", 0.78, 1.28, 1.00),
    ("fanyin_tempo_scale", 0.88, 1.18, 1.02),
    ("bass_c2_vel", 0.80, 1.22, 1.00),
    ("p1_rit", 0.00, 0.18, 0.04),
    ("p2_rit", 0.00, 0.18, 0.05),
    ("p3_rit", 0.00, 0.22, 0.08),
    ("pressed_vel_slope", -0.10, 0.18, 0.04),
    ("sanyin_delay_ms", -6.0, 10.0, 0.0),
    ("fanyin_delay_ms", -6.0, 12.0, 2.0),
    ("slide_vel_boost", -0.05, 0.18, 0.06),
    ("open_g2_vel", 0.82, 1.18, 1.00),
    ("mid_breath_ms", -15.0, 65.0, 18.0),
    ("cadence_c3_vel", 0.85, 1.22, 1.02),
]

PIPA_EXTRA: List[Tuple[str, float, float, float]] = [
    ("lunzhi_rate_hz", 12.5, 19.5, 15.5),
    ("lunzhi_vel_scale", 0.76, 1.22, 1.00),
    ("lunzhi_swell_base", 0.44, 0.76, 0.62),
    ("lunzhi_swell_amp", 0.22, 0.58, 0.42),
    ("lunzhi_swell_peak", 0.34, 0.68, 0.50),
    ("finger_vel_0", 0.84, 1.14, 1.02),
    ("finger_vel_1", 0.74, 1.04, 0.88),
    ("finger_vel_2", 0.72, 1.02, 0.85),
    ("finger_vel_3", 0.70, 1.02, 0.83),
    ("finger_vel_4", 0.74, 1.06, 0.89),
    ("finger_step_0", 0.88, 1.14, 1.04),
    ("finger_step_1", 0.88, 1.12, 0.96),
    ("finger_step_2", 0.88, 1.12, 0.98),
    ("finger_step_3", 0.88, 1.12, 1.01),
    ("finger_step_4", 0.88, 1.12, 1.01),
    ("strum_spread_scale", 0.65, 1.50, 1.00),
    ("strum_vel_scale", 0.78, 1.16, 0.96),
    ("lunzhi_dur_scale", 0.88, 1.08, 1.00),
]

SANXIAN_EXTRA: List[Tuple[str, float, float, float]] = [
    ("accent_vel", 0.88, 1.18, 1.04),
    ("offbeat_vel", 0.76, 1.06, 0.92),
    ("bass_open_vel", 0.84, 1.20, 1.02),
    ("high_climax_vel", 0.88, 1.22, 1.05),
    ("sec1_tempo", 0.92, 1.08, 1.00),
    ("sec2_tempo", 0.92, 1.08, 0.98),
    ("sec3_tempo", 0.92, 1.10, 1.01),
    ("syncopation_push_ms", -10.0, 14.0, 2.0),
    ("repeat_note_vel_ratio", 0.75, 1.05, 0.90),
    ("descending_vel_slope", -0.14, 0.14, -0.02),
    ("cadence_snap_vel", 0.88, 1.22, 1.04),
    ("groove_vel_cycle_0", 0.90, 1.14, 1.04),
    ("groove_vel_cycle_1", 0.84, 1.08, 0.94),
    ("groove_vel_cycle_2", 0.88, 1.12, 1.00),
    ("groove_vel_cycle_3", 0.84, 1.08, 0.96),
    ("final_rit", 0.00, 0.22, 0.06),
    ("low_e3_vel", 0.85, 1.18, 1.00),
    ("high_g4_vel", 0.85, 1.20, 1.02),
]

GUZHENG_EXTRA: List[Tuple[str, float, float, float]] = [
    ("gliss_rate_hz", 20.0, 34.0, 26.0),
    ("gliss_accel", 0.72, 1.28, 0.92),
    ("gliss_vel_start", 0.45, 0.78, 0.62),
    ("gliss_vel_end", 0.78, 1.18, 1.02),
    ("octave_bass_vel", 0.76, 1.18, 0.96),
    ("octave_bass_delay_ms", 4.0, 22.0, 9.0),
    ("huazhi_rate_hz", 16.0, 28.0, 20.0),
    ("huazhi_vel", 0.48, 0.86, 0.65),
    ("harm_vel_scale", 0.80, 1.22, 1.00),
    ("harm_timing_scale", 0.82, 1.24, 1.00),
    ("harm_d5_vel", 0.82, 1.18, 1.00),
    ("harm_a5_vel", 0.82, 1.18, 1.00),
    ("harm_d6_vel", 0.82, 1.22, 1.02),
    ("theme_p1_rit", 0.00, 0.16, 0.04),
    ("theme_p2_rit", 0.00, 0.16, 0.04),
    ("theme_p3_rit", 0.00, 0.22, 0.07),
    ("melody_legato_push", -8.0, 12.0, 2.0),
    ("climax_e5_vel", 0.88, 1.22, 1.06),
]

SPECS = {
    "guqin": COMMON_22 + GUQIN_EXTRA,
    "pipa": COMMON_22 + PIPA_EXTRA,
    "sanxian": COMMON_22 + SANXIAN_EXTRA,
    "guzheng": COMMON_22 + GUZHENG_EXTRA,
}


def load_wav_mono(path: Path) -> Tuple[int, np.ndarray]:
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        raw = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16)
    return sr, raw.astype(np.float64) / 32768.0


def evaluate_plucked(inst: str, x: np.ndarray, sr: int, meta: List[Dict]) -> Tuple[float, Dict[str, float]]:
    if len(x) < sr or not np.all(np.isfinite(x)):
        return 1e6, {"err": 1.0}

    dry_pk = float(np.max(np.abs(x)))
    dc = float(abs(np.mean(x)))
    rms_all = float(np.sqrt(np.mean(x * x))) + 1e-9
    crest_db = 20.0 * math.log10(dry_pk / rms_all)
    pinned = int(np.sum(np.abs(x) >= 0.992))

    # Spectral bands on active frames
    win, hop = 4096, 2048
    w = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / sr)
    m_lo = (freqs >= 80.0) & (freqs < 600.0)
    m_mid = (freqs >= 600.0) & (freqs < 2500.0)
    m_hi = (freqs >= 2500.0) & (freqs < 5000.0)
    m_air = (freqs >= 5000.0) & (freqs < 8500.0)

    r_list = [float(np.sqrt(np.mean(x[st : st + win] ** 2))) for st in range(0, len(x) - win, hop)]
    thresh = max(0.012, max(r_list) * 0.25) if r_list else 0.012
    b_lo, b_mid, b_hi, b_air = [], [], [], []
    for st, r in zip(range(0, len(x) - win, hop), r_list):
        if r < thresh:
            continue
        P = np.abs(np.fft.rfft(x[st : st + win] * w)) ** 2 + 1e-18
        tot = float(np.sum(P))
        b_lo.append(10.0 * math.log10(float(np.sum(P[m_lo])) / tot))
        b_mid.append(10.0 * math.log10(float(np.sum(P[m_mid])) / tot))
        b_hi.append(10.0 * math.log10(float(np.sum(P[m_hi])) / tot))
        b_air.append(10.0 * math.log10(float(np.sum(P[m_air])) / tot))
    lo_db = float(np.median(b_lo)) if b_lo else -40.0
    mid_db = float(np.median(b_mid)) if b_mid else -40.0
    hi_db = float(np.median(b_hi)) if b_hi else -60.0
    air_db = float(np.median(b_air)) if b_air else -70.0

    # Per-event dynamic contrast, attack-vs-sustain warmth, and decay smoothness
    ev_rms_db = []
    strong_db = []
    weak_db = []
    att_sus_ratio_db = []
    lunzhi_cv_list = []

    for idx, m in enumerate(meta):
        i0 = int(m["t0"] * sr)
        if i0 + int(0.18 * sr) >= len(x):
            continue
        role = int(m["role"])
        w_att = x[i0 : i0 + int(0.035 * sr)]
        w_sus = x[i0 + int(0.060 * sr) : i0 + int(0.200 * sr)]
        r_att = float(np.sqrt(np.mean(w_att * w_att))) + 1e-9
        r_sus = float(np.sqrt(np.mean(w_sus * w_sus))) + 1e-9
        ev_db = 20.0 * math.log10(r_att)
        ev_rms_db.append(ev_db)
        att_sus_ratio_db.append(20.0 * math.log10(r_att / r_sus))
        if role == 0:
            strong_db.append(ev_db)
        elif role == 1:
            weak_db.append(ev_db)

        # Pipa lunzhi smoothness & spindle swell check (role == 2)
        if inst == "pipa" and role == 2 and i0 + int(0.95 * sr) < len(x):
            seg = x[i0 : i0 + int(0.95 * sr)]
            env = np.array([
                float(np.sqrt(np.mean(seg[k : k + 960] ** 2))) + 1e-9
                for k in range(0, len(seg) - 960, 480)
            ])
            # Mid-section smoothness (coefficient of variation of 20ms RMS)
            mid_env = env[len(env) // 5 : 4 * len(env) // 5]
            if len(mid_env) >= 6:
                lunzhi_cv_list.append(float(np.std(mid_env) / (np.mean(mid_env) + 1e-9)))

    dyn_db = float(np.percentile(ev_rms_db, 90) - np.percentile(ev_rms_db, 10)) if len(ev_rms_db) >= 4 else 0.0
    sw_contrast = (float(np.median(strong_db)) - float(np.median(weak_db))) if (strong_db and weak_db) else 0.0
    att_sus = float(np.median(att_sus_ratio_db)) if att_sus_ratio_db else 0.0
    lunzhi_cv = float(np.median(lunzhi_cv_list)) if lunzhi_cv_list else 0.0

    # Tail decay cleanliness (last 0.4s should fade smoothly without abrupt cut)
    tail_rms_db = 20.0 * math.log10(float(np.sqrt(np.mean(x[-int(0.20 * sr) :] ** 2))) + 1e-9)

    loss = 0.0
    # 1. Headroom, clipping & DC
    loss += 2.0 * pinned
    if dry_pk > 0.85:
        loss += 260.0 * (dry_pk - 0.85) ** 2
    elif dry_pk < 0.42:
        loss += 140.0 * (0.42 - dry_pk) ** 2
    loss += 400.0 * max(0.0, dc - 0.005) ** 2
    loss += 0.6 * max(0.0, tail_rms_db - (-32.0)) ** 2

    # 2. Instrument-specific acoustic & musical targets
    if inst == "guqin":
        # Warm woody resonance, rich low-mid, clean air <= -34 dB, expressive dynamics 4.5-8.5 dB, singing sustain
        loss += 3.0 * max(0.0, 4.5 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 9.0) ** 2
        loss += 2.0 * max(0.0, 2.0 - att_sus) ** 2 + 2.0 * max(0.0, att_sus - 6.5) ** 2
        loss += 3.0 * max(0.0, hi_db - (-22.0)) ** 2 + 4.0 * max(0.0, air_db - (-34.0)) ** 2
        loss += 1.5 * max(0.0, (-8.0) - lo_db) ** 2
        loss += 1.5 * max(0.0, crest_db - 18.5) ** 2 + 1.5 * max(0.0, 12.0 - crest_db) ** 2
    elif inst == "pipa":
        # Crisp pearl-like attack, smooth singing lunzhi (low cv ~0.12-0.24), clear strong/weak contrast, clean air <= -26 dB
        loss += 3.0 * max(0.0, 4.0 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 9.5) ** 2
        loss += 2.5 * max(0.0, 1.2 - sw_contrast) ** 2 + 1.5 * max(0.0, sw_contrast - 4.5) ** 2
        loss += 2.0 * max(0.0, 3.0 - att_sus) ** 2 + 2.0 * max(0.0, att_sus - 8.5) ** 2
        loss += 60.0 * max(0.0, lunzhi_cv - 0.24) ** 2 + 20.0 * max(0.0, 0.08 - lunzhi_cv) ** 2
        loss += 3.0 * max(0.0, air_db - (-26.0)) ** 2
        loss += 1.5 * max(0.0, (-12.0) - mid_db) ** 2
    elif inst == "sanxian":
        # Punchy python-skin snap, crisp downbeat/offbeat groove contrast (1.8-5.0 dB), clean air <= -26 dB
        loss += 3.0 * max(0.0, 3.8 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 8.5) ** 2
        loss += 3.5 * max(0.0, 1.8 - sw_contrast) ** 2 + 1.5 * max(0.0, sw_contrast - 5.2) ** 2
        loss += 2.2 * max(0.0, 3.5 - att_sus) ** 2 + 2.0 * max(0.0, att_sus - 9.0) ** 2
        loss += 3.5 * max(0.0, air_db - (-26.0)) ** 2
        loss += 1.5 * max(0.0, (-10.0) - mid_db) ** 2
        loss += 1.2 * max(0.0, crest_db - 19.5) ** 2
    else:  # guzheng
        # Sparkling pentatonic sheen, lyrical singing sustain, clean air <= -27 dB, expressive strong/weak contrast
        loss += 3.0 * max(0.0, 4.2 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 9.5) ** 2
        loss += 2.5 * max(0.0, 1.0 - sw_contrast) ** 2 + 1.5 * max(0.0, sw_contrast - 4.2) ** 2
        loss += 2.0 * max(0.0, 2.2 - att_sus) ** 2 + 2.0 * max(0.0, att_sus - 7.0) ** 2
        loss += 3.5 * max(0.0, air_db - (-27.0)) ** 2
        loss += 1.5 * max(0.0, (-10.0) - mid_db) ** 2

    metrics = {
        "loss": round(loss, 4),
        "pinned": pinned,
        "dry_pk": round(dry_pk, 4),
        "crest_dB": round(crest_db, 1),
        "dyn_dB": round(dyn_db, 2),
        "sw_dB": round(sw_contrast, 2),
        "att_sus": round(att_sus, 2),
        "lo_dB": round(lo_db, 1),
        "mid_dB": round(mid_db, 1),
        "hi_dB": round(hi_db, 1),
        "air_dB": round(air_db, 1),
        "tail_dB": round(tail_rms_db, 1),
    }
    if inst == "pipa":
        metrics["lunzhi_cv"] = round(lunzhi_cv, 3)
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
    return evaluate_plucked(inst, x, sr, meta)


def run_cma(inst: str, gens: int, pop: int, out_path: Path):
    spec = SPECS[inst]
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
    seed_map = {"guqin": 101, "pipa": 202, "sanxian": 303, "guzheng": 404}
    rng = np.random.default_rng(seed_map[inst])

    with tempfile.TemporaryDirectory(prefix=f"hl40_{inst}_") as td:
        workdir = Path(td)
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
    ap.add_argument("--inst", required=True, choices=["guqin", "pipa", "sanxian", "guzheng"])
    ap.add_argument("--gens", type=int, default=26)
    ap.add_argument("--pop", type=int, default=14)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    run_cma(args.inst, args.gens, args.pop, Path(args.out))


if __name__ == "__main__":
    main()
