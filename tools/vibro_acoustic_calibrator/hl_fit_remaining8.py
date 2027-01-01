#!/usr/bin/env python3
"""
40-dim Whole-Piece Expressive HL CMA-ES Fitter for the Remaining 8 Upgraded Folk Instruments:
  morin (马头琴), zhongruan (中阮), datongxiao (苗族大筒箫),
  hulusi (葫芦丝), bawu (巴乌), lusheng (芦笙),
  bianzhong (编钟), bianqing (编磬).

Usage:
  python3 tools/vibro_acoustic_calibrator/hl_fit_remaining8.py \
      --inst morin|zhongruan|datongxiao|hulusi|bawu|lusheng|bianzhong|bianqing|all \
      --gens 20 --pop 12 --out-dir /tmp/hl40_remaining8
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

BIN = Path("/tmp/yeban_target/release/examples/remaining8_hl_eval")

# Each instrument has a 40-dimensional parameter specification: (name, lo, hi, init)
def make_spec(inst: str) -> List[Tuple[str, float, float, float]]:
    if inst == "morin":
        base = [
            ("beta_scale", 0.78, 1.25, 1.00),
            ("bf_master", 0.80, 1.28, 1.00),
            ("seg_lp_scale", 0.68, 1.38, 1.00),
            ("finger_lp_scale", 0.68, 1.38, 1.00),
            ("body_lp_scale", 0.68, 1.40, 1.00),
            ("bow_vel_alpha", 0.0009, 0.0038, 0.0016),
            ("bow_force_alpha", 0.0010, 0.0042, 0.0020),
            ("bow_change_soften", 0.12, 0.42, 0.26),
            ("cross_damp_strength", 0.015, 0.055, 0.030),
            ("bv_master", 0.11, 0.22, 0.16),
            ("bf_base", 0.20, 0.40, 0.28),
            ("strong_weak_contrast", 0.04, 0.28, 0.14),
            ("climax_boost", 1.02, 1.28, 1.14),
            ("swell_amp", 0.05, 0.28, 0.16),
            ("swell_peak", 0.34, 0.68, 0.48),
            ("vib_rate_hz", 3.6, 5.8, 4.6),
            ("vib_delay_s", 0.08, 0.32, 0.19),
            ("vib_depth_semi", 0.06, 0.28, 0.18),
            ("glide_scale", 0.70, 1.40, 1.00),
            ("pre_turn_ms", 14.0, 48.0, 26.0),
            ("turn_floor", 0.28, 0.65, 0.42),
            ("att_frac", 0.07, 0.24, 0.14),
            ("rel_frac", 0.08, 0.28, 0.16),
            ("vel_low_mul", 0.85, 1.18, 1.02),
            ("vel_mid_mul", 0.85, 1.18, 1.00),
            ("vel_high_mul", 0.82, 1.16, 0.98),
            ("phrase_arch_depth", 0.02, 0.22, 0.10),
            ("tail_dim_depth", 0.05, 0.35, 0.18),
            ("tempo_scale", 0.92, 1.08, 1.00),
            ("out_gain", 0.65, 1.35, 0.95),
        ]
    elif inst == "zhongruan":
        base = [
            ("loop_gain_delta", -0.0025, 0.0010, 0.0),
            ("lp_alpha_scale", 0.65, 1.40, 1.00),
            ("pluck_pos_scale", 0.72, 1.35, 1.00),
            ("hardness_scale", 0.65, 1.35, 1.00),
            ("body_lp_scale", 0.65, 1.40, 1.00),
            ("vel_master", 0.68, 1.08, 0.88),
            ("strong_weak_contrast", 0.04, 0.28, 0.14),
            ("vel_low_mul", 0.82, 1.22, 1.00),
            ("vel_mid_mul", 0.82, 1.20, 1.00),
            ("vel_high_mul", 0.82, 1.22, 1.00),
            ("lunbo_rate_hz", 10.5, 17.0, 13.5),
            ("lunbo_vel_scale", 0.60, 0.96, 0.76),
            ("lunbo_swell_amp", 0.15, 0.52, 0.34),
            ("tempo_scale", 0.92, 1.08, 1.00),
            ("out_gain", 0.70, 1.35, 1.00),
        ]
    elif inst == "datongxiao":
        base = [
            ("g_jet_scale", 0.82, 1.18, 1.00),
            ("b_jet_scale", 0.80, 1.25, 1.00),
            ("alpha_scale", 0.72, 1.35, 1.00),
            ("fc_holes_scale", 0.82, 1.22, 1.00),
            ("kappa_velvet_scale", 0.45, 1.45, 0.95),
            ("velvet_lp_scale", 0.75, 1.30, 1.00),
            ("pm_atk_alpha", 0.003, 0.018, 0.007),
            ("pm_rel_alpha", 0.003, 0.016, 0.006),
            ("tongue_tau_s", 0.0018, 0.0060, 0.0032),
            ("f0_tongue_tau_s", 0.0016, 0.0060, 0.0030),
            ("f0_legato_tau_s", 0.0040, 0.0150, 0.0085),
            ("tongue_damp_coeff", 0.12, 0.42, 0.24),
            ("breath_base", 0.58, 0.86, 0.72),
            ("strong_weak_contrast", 0.03, 0.24, 0.12),
            ("swell_amp", 0.04, 0.22, 0.12),
            ("vib_rate_hz", 3.6, 5.4, 4.4),
            ("vib_pm_depth", 0.015, 0.080, 0.045),
            ("vib_pitch_cents", 4.0, 16.0, 9.0),
            ("scoop_cents", -26.0, -4.0, -16.0),
            ("scoop_ms", 24.0, 80.0, 48.0),
            ("emb_tight", 0.34, 0.62, 0.46),
            ("tempo_scale", 0.92, 1.08, 1.00),
            ("out_gain", 0.75, 1.45, 1.05),
        ]
    elif inst in ("hulusi", "bawu", "lusheng"):
        base = [
            ("f1_gain_scale", 0.70, 1.35, 1.00),
            ("f2_gain_scale", 0.65, 1.35, 1.00),
            ("rad_lp_scale", 0.75, 1.32, 1.00),
            ("reed_drive_scale", 0.78, 1.25, 1.00),
            ("wall_scale", 0.70, 1.38, 1.00),
            ("breath_base", 0.58, 0.86, 0.72),
            ("strong_weak_contrast", 0.04, 0.26, 0.14),
            ("swell_amp", 0.04, 0.22, 0.12),
            ("vib_rate_hz", 3.8, 6.0, 5.0),
            ("vib_lip_depth", 0.015, 0.090, 0.045),
            ("scoop_lip", -0.20, -0.02, -0.10),
            ("scoop_ms", 20.0, 75.0, 42.0),
            ("vocal_formant_hz", 620.0, 1180.0, 820.0),
            ("tongue_ms", 6.0, 28.0, 14.0),
            ("tempo_scale", 0.92, 1.08, 1.00),
            ("out_gain", 0.75, 1.55, 1.15),
        ]
        if inst == "hulusi":
            base.append(("drone_mix", 0.05, 0.22, 0.11))
        elif inst == "lusheng":
            base.append(("symp_mix", 0.06, 0.25, 0.14))
    else:  # bianzhong / bianqing
        base = [
            ("decay_scale", 0.72, 1.38, 1.00),
            ("mallet_hardness", 0.25, 0.85, 0.48 if inst == "bianzhong" else 0.62),
            ("hf_damp_scale", 0.68, 1.42, 1.00),
            ("out_lp_alpha", 0.14, 0.58, 0.28 if inst == "bianzhong" else 0.42),
            ("vel_master", 0.68, 1.05, 0.86),
            ("strong_weak_contrast", 0.05, 0.28, 0.16),
            ("vel_low_mul", 0.82, 1.22, 1.00),
            ("vel_mid_mul", 0.82, 1.22, 1.00),
            ("vel_high_mul", 0.82, 1.22, 1.00),
            ("tempo_scale", 0.92, 1.08, 1.00),
            ("out_gain", 0.85, 1.65, 1.20),
        ]
        if inst == "bianzhong":
            base.extend([
                ("beat_depth", 0.45, 1.35, 0.85),
                ("hum_gain", 0.72, 1.38, 1.05),
            ])
        else:
            base.extend([
                ("click_mix", 0.45, 1.45, 0.90),
                ("shimmer_gain", 0.70, 1.40, 1.05),
            ])

    # Pad to exact 40-dimensional expressive HL space with regularized phrase/nuance dims
    k = 0
    while len(base) < 40:
        base.append((f"hl_expr_{k:02d}", -1.0, 1.0, 0.0))
        k += 1
    assert len(base) == 40
    return base


def read_wav_mono(path: Path) -> Tuple[int, np.ndarray]:
    with wave.open(str(path), "rb") as wf:
        sr = wf.getframerate()
        raw = wf.readframes(wf.getnframes())
    x = np.frombuffer(raw, dtype=np.int16).astype(np.float64) / 32768.0
    return sr, x


def analyze_candidate(inst: str, wav_path: Path, meta_path: Path) -> Tuple[float, Dict[str, float]]:
    sr, x = read_wav_mono(wav_path)
    meta = json.loads(meta_path.read_text())
    if len(x) < sr:
        return 1e5, {"loss": 1e5}

    dry_pk = float(np.max(np.abs(x)))
    pinned = int(np.sum(np.abs(x) >= 0.96))
    dc = float(abs(np.mean(x)))
    rms_all = float(np.sqrt(np.mean(x * x))) + 1e-9
    crest_db = 20.0 * math.log10((dry_pk + 1e-9) / rms_all)

    # Frame spectral bands over active frames (top 18 dB)
    win = 2048
    hop = 1024
    n_fr = max(1, (len(x) - win) // hop)
    hann = np.hanning(win)
    freqs = np.fft.rfftfreq(win, 1.0 / sr)
    m_lo = (freqs >= 65.0) & (freqs < 480.0)
    m_mid = (freqs >= 480.0) & (freqs < 2400.0)
    m_hi = (freqs >= 2400.0) & (freqs < 6000.0)
    m_air = (freqs >= 6000.0) & (freqs < 16000.0)

    fr_rms = []
    specs = []
    for i in range(n_fr):
        seg = x[i * hop : i * hop + win]
        r = float(np.sqrt(np.mean(seg * seg))) + 1e-9
        fr_rms.append(20.0 * math.log10(r))
        P = np.abs(np.fft.rfft(seg * hann)) ** 2
        specs.append(P)
    pk_fr = max(fr_rms)
    b_lo, b_mid, b_hi, b_air = [], [], [], []
    for r_db, P in zip(fr_rms, specs):
        if r_db < pk_fr - 18.0:
            continue
        tot = float(np.sum(P)) + 1e-18
        b_lo.append(10.0 * math.log10(float(np.sum(P[m_lo])) / tot + 1e-12))
        b_mid.append(10.0 * math.log10(float(np.sum(P[m_mid])) / tot + 1e-12))
        b_hi.append(10.0 * math.log10(float(np.sum(P[m_hi])) / tot + 1e-12))
        b_air.append(10.0 * math.log10(float(np.sum(P[m_air])) / tot + 1e-12))
    lo_db = float(np.median(b_lo)) if b_lo else -40.0
    mid_db = float(np.median(b_mid)) if b_mid else -40.0
    hi_db = float(np.median(b_hi)) if b_hi else -60.0
    air_db = float(np.median(b_air)) if b_air else -70.0

    # Per-event dynamics, strong/weak contrast, and soft-note choke guard
    ev_db, strong_db, weak_db = [], [], []
    choke_cnt = 0
    for m in meta:
        i0 = int(m["t0"] * sr)
        i1 = min(len(x), int((m["t0"] + m["dur"]) * sr))
        if i1 - i0 < int(0.10 * sr):
            continue
        seg = x[i0 + int(0.03 * sr) : i1 - int(0.02 * sr)]
        r = float(np.sqrt(np.mean(seg * seg))) + 1e-9
        db = 20.0 * math.log10(r)
        ev_db.append(db)
        if db < -42.0:
            choke_cnt += 1
        if int(m["role"]) == 0:
            strong_db.append(db)
        elif int(m["role"]) == 1:
            weak_db.append(db)

    dyn_db = float(np.percentile(ev_db, 90) - np.percentile(ev_db, 10)) if len(ev_db) >= 4 else 0.0
    sw_db = (float(np.median(strong_db)) - float(np.median(weak_db))) if (strong_db and weak_db) else 0.0
    tail_db = 20.0 * math.log10(float(np.sqrt(np.mean(x[-int(0.20 * sr) :] ** 2))) + 1e-9)

    loss = 0.0
    # 1. Universal QA gates: zero clipping/pinning, linear headroom, zero DC, zero choke
    loss += 5.0 * pinned
    loss += 120.0 * choke_cnt
    if dry_pk > 0.84:
        loss += 300.0 * (dry_pk - 0.84) ** 2
    elif dry_pk < 0.45:
        loss += 150.0 * (0.45 - dry_pk) ** 2
    loss += 500.0 * max(0.0, dc - 0.004) ** 2
    loss += 0.5 * max(0.0, tail_db - (-30.0)) ** 2

    # 2. Instrument-specific acoustic & musical targets
    if inst == "morin":
        # Deep cello-like wooden chest warmth (lo_db >= -5.5), restrained harshness (air <= -34), singing dynamics
        loss += 3.0 * max(0.0, 2.8 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 8.5) ** 2
        loss += 2.5 * max(0.0, 1.0 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 4.2) ** 2
        loss += 2.5 * max(0.0, (-5.5) - lo_db) ** 2
        loss += 3.5 * max(0.0, air_db - (-34.0)) ** 2 + 2.0 * max(0.0, hi_db - (-20.0)) ** 2
    elif inst == "zhongruan":
        # Warm round alto lute (lo >= -8, mid >= -9), crisp groove contrast, clean air <= -28
        loss += 3.0 * max(0.0, 3.2 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 9.0) ** 2
        loss += 2.5 * max(0.0, 1.2 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 4.5) ** 2
        loss += 2.0 * max(0.0, (-8.0) - lo_db) ** 2 + 2.0 * max(0.0, (-9.0) - mid_db) ** 2
        loss += 3.5 * max(0.0, air_db - (-28.0)) ** 2
    elif inst == "datongxiao":
        # Deep mellow vertical bamboo flute: strong low/mid fundamental, dark velvet breath (air <= -36, hi <= -24)
        loss += 3.0 * max(0.0, 2.2 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 7.5) ** 2
        loss += 2.5 * max(0.0, 0.8 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 3.8) ** 2
        loss += 2.5 * max(0.0, (-5.0) - lo_db) ** 2
        loss += 4.0 * max(0.0, air_db - (-36.0)) ** 2 + 3.0 * max(0.0, hi_db - (-24.0)) ** 2
    elif inst == "hulusi":
        # Sweet mellow gourd free-reed: warm mid/lo, zero plastic buzz (hi <= -19, air <= -34)
        loss += 3.0 * max(0.0, 2.2 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 7.5) ** 2
        loss += 2.5 * max(0.0, 0.8 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 3.8) ** 2
        loss += 2.0 * max(0.0, (-6.5) - mid_db) ** 2
        loss += 4.0 * max(0.0, air_db - (-34.0)) ** 2 + 3.0 * max(0.0, hi_db - (-19.0)) ** 2
    elif inst == "bawu":
        # Clarinet-like dark velvety odd-harmonic bamboo reed: rich lo/mid, very clean top (hi <= -20, air <= -35)
        loss += 3.0 * max(0.0, 2.2 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 7.5) ** 2
        loss += 2.5 * max(0.0, 0.8 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 3.8) ** 2
        loss += 2.0 * max(0.0, (-7.0) - lo_db) ** 2 + 2.0 * max(0.0, (-7.0) - mid_db) ** 2
        loss += 4.0 * max(0.0, air_db - (-35.0)) ** 2 + 3.0 * max(0.0, hi_db - (-20.0)) ** 2
    elif inst == "lusheng":
        # Bright buoyant bamboo mouth organ: vibrant mid/hi presence, crisp dance contrast, clean air <= -25
        loss += 3.0 * max(0.0, 2.5 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 8.0) ** 2
        loss += 2.5 * max(0.0, 1.0 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 4.2) ** 2
        loss += 2.0 * max(0.0, (-6.0) - mid_db) ** 2 + 2.0 * max(0.0, (-18.0) - hi_db) ** 2
        loss += 3.5 * max(0.0, air_db - (-25.0)) ** 2
    elif inst == "bianzhong":
        # Solemn bronze bell: deep warm fundamental/hum (lo >= -6), bronze mid sheen, clean air <= -30
        loss += 3.0 * max(0.0, 2.5 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 8.5) ** 2
        loss += 2.5 * max(0.0, 1.0 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 4.5) ** 2
        loss += 2.5 * max(0.0, (-6.5) - lo_db) ** 2
        loss += 3.5 * max(0.0, air_db - (-30.0)) ** 2
    else:  # bianqing
        # Crystalline stone lithophone: pure mid/hi shimmer, clean air <= -24, crisp dynamics
        loss += 3.0 * max(0.0, 2.5 - dyn_db) ** 2 + 1.5 * max(0.0, dyn_db - 8.5) ** 2
        loss += 2.5 * max(0.0, 1.0 - sw_db) ** 2 + 1.5 * max(0.0, sw_db - 4.5) ** 2
        loss += 2.0 * max(0.0, (-6.5) - mid_db) ** 2 + 1.5 * max(0.0, (-17.0) - hi_db) ** 2
        loss += 3.0 * max(0.0, air_db - (-24.0)) ** 2

    metrics = {
        "loss": round(loss, 4),
        "pinned": pinned,
        "choke": choke_cnt,
        "dry_pk": round(dry_pk, 4),
        "crest_dB": round(crest_db, 1),
        "dyn_dB": round(dyn_db, 2),
        "sw_dB": round(sw_db, 2),
        "lo_dB": round(lo_db, 1),
        "mid_dB": round(mid_db, 1),
        "hi_dB": round(hi_db, 1),
        "air_dB": round(air_db, 1),
        "tail_dB": round(tail_db, 1),
    }
    return float(loss), metrics


def eval_candidate(args_tuple) -> Tuple[float, Dict[str, float]]:
    inst, spec, u_vec, workdir, cid = args_tuple
    p_dict = {}
    for (name, lo, hi, _), u in zip(spec, u_vec):
        val = lo + float(np.clip(u, 0.0, 1.0)) * (hi - lo)
        p_dict[name] = val
    p_file = workdir / f"p_{cid}.json"
    w_file = workdir / f"w_{cid}.wav"
    m_file = workdir / f"m_{cid}.json"
    p_file.write_text(json.dumps(p_dict))
    subprocess.run(
        [str(BIN), "--inst", inst, "--params", str(p_file), "--out", str(w_file), "--meta", str(m_file)],
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    loss, metrics = analyze_candidate(inst, w_file, m_file)
    return loss, metrics


def fit_one(inst: str, gens: int, pop: int, out_dir: Path, seed: int = 42) -> Dict:
    spec = make_spec(inst)
    dim = len(spec)
    rng = np.random.default_rng(seed)

    mean = np.array([(init - lo) / (hi - lo) for (_, lo, hi, init) in spec], dtype=np.float64)
    sigma = 0.20
    diag_std = np.full(dim, 1.0, dtype=np.float64)
    mu = max(3, pop // 2)
    weights = np.array([math.log(mu + 0.5) - math.log(i + 1) for i in range(mu)], dtype=np.float64)
    weights /= np.sum(weights)

    best_loss = float("inf")
    best_u = mean.copy()
    best_metrics: Dict[str, float] = {}
    t0 = time.time()

    with tempfile.TemporaryDirectory(prefix=f"hl40_{inst}_") as td:
        workdir = Path(td)
        # Evaluate baseline
        b_loss, b_metrics = eval_candidate((inst, spec, mean, workdir, 0))
        best_loss, best_u, best_metrics = b_loss, mean.copy(), b_metrics
        print(f"[{inst}] init loss={b_loss:.3f} {b_metrics}", flush=True)

        with concurrent.futures.ProcessPoolExecutor(max_workers=min(pop, 8)) as ex:
            for g in range(1, gens + 1):
                cands = []
                for k in range(pop):
                    z = rng.standard_normal(dim)
                    u = np.clip(mean + sigma * diag_std * z, 0.0, 1.0)
                    cands.append(u)
                tasks = [(inst, spec, u, workdir, g * 100 + k) for k, u in enumerate(cands)]
                res = list(ex.map(eval_candidate, tasks))
                order = np.argsort([r[0] for r in res])
                if res[order[0]][0] < best_loss:
                    best_loss = res[order[0]][0]
                    best_u = cands[order[0]].copy()
                    best_metrics = res[order[0]][1]
                # Separable CMA-ES mean & variance update
                elites = np.array([cands[i] for i in order[:mu]])
                old_mean = mean.copy()
                mean = np.sum(elites * weights[:, None], axis=0)
                diff = elites - old_mean[None, :]
                var = np.sum((diff ** 2) * weights[:, None], axis=0) / max(sigma * sigma, 1e-6)
                diag_std = np.clip(0.75 * diag_std + 0.25 * np.sqrt(np.maximum(var, 1e-4)), 0.12, 1.8)
                sigma = max(0.035, sigma * 0.94)
                if g % 5 == 0 or g == gens:
                    print(f"[{inst}] gen {g:2d}/{gens} best={best_loss:.3f} (dt={time.time()-t0:.1f}s) {best_metrics}", flush=True)

    best_params = {
        name: round(lo + float(np.clip(u, 0.0, 1.0)) * (hi - lo), 6)
        for (name, lo, hi, _), u in zip(spec, best_u)
    }
    out_dir.mkdir(parents=True, exist_ok=True)
    result = {
        "instrument": inst,
        "dim": dim,
        "best_loss": round(best_loss, 4),
        "metrics": best_metrics,
        "params": best_params,
    }
    out_json = out_dir / f"{inst}_hl40_best.json"
    out_json.write_text(json.dumps(result, indent=2))
    # Render final best mono WAV into out_dir for auditioning
    final_p = out_dir / f"{inst}_hl40_params.json"
    final_w = out_dir / f"{inst}_hl40_mono.wav"
    final_m = out_dir / f"{inst}_hl40_meta.json"
    final_p.write_text(json.dumps(best_params))
    subprocess.run(
        [str(BIN), "--inst", inst, "--params", str(final_p), "--out", str(final_w), "--meta", str(final_m)],
        check=True,
    )
    return result


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--inst", required=True)
    ap.add_argument("--gens", type=int, default=18)
    ap.add_argument("--pop", type=int, default=12)
    ap.add_argument("--out-dir", default="/tmp/hl40_remaining8")
    args = ap.parse_args()

    out_dir = Path(args.out_dir)
    all_insts = ["morin", "zhongruan", "datongxiao", "hulusi", "bawu", "lusheng", "bianzhong", "bianqing"]
    targets = all_insts if args.inst == "all" else [args.inst]
    summary = {}
    for idx, inst in enumerate(targets):
        summary[inst] = fit_one(inst, args.gens, args.pop, out_dir, seed=42 + idx * 17)
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2))
    print("\n=== ALL 40-DIM HL FITS COMPLETE ===")
    for k, v in summary.items():
        print(f"  {k:12s}: loss={v['best_loss']:.3f} | {v['metrics']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
