#!/usr/bin/env python3
"""
Whole-Piece Expressive Heuristic Learning (40-dim CMA-ES) for Erhu 《二泉映月》.

Warm-started from the 24-dim optimum and expanded to 40 dimensions:
  - 0..23 : Engine bow smoothing/softening, register bv/bf calibration, swell/climax, valley turn,
            vibrato/glide/grace/open-string controls
  - 24..32: Symmetric wrist-turn unloading & post-turn ramp, attack/release floors, bow-velocity
            and bow-force envelope depth, dedicated IntroSigh/StrongSing/WeakFlow dynamic tiers
  - 33..39: Free-meter intro rubato, climax rubato, grace timing, organic bow micro-vitality,
            shift-dip window, bow-belly peak tilt, and phrase-end diminuendo

Also upgrades brightness metric to pitch-normalized harmonic brightness (2.5*f0..7.5*f0 vs
0.7*f0..2.2*f0) + within-note dynamic bloom (swell_br) to remove pitch-register confounding.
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

from calibrator import cma_es_optimize

FS = 48000
BIN_PATH = Path("/tmp/yeban_target/release/examples/erhu_hl_eval")
OUT_JSON = Path("/tmp/erhu_hl40_best.json")

ROLE_INTRO_SIGH = 0
ROLE_STRONG_SING = 1
ROLE_WEAK_FLOW = 2
ROLE_HIGH_CLIMAX = 3
ROLE_GRACE = 4
ROLE_BOW_GAP = 5

NAMES = [
    # 0..3: Engine smoothing & softening
    "bow_vel_alpha",
    "bow_force_alpha",
    "bow_change_soften",
    "cross_damp_strength",
    # 4..9: Register bow velocity & force
    "bv_scale_low",
    "bv_scale_mid",
    "bv_scale_high",
    "bf_scale_low",
    "bf_scale_mid",
    "bf_scale_high",
    # 10..14: Swell, attack/release, climax & shift unloading
    "swell_amp",
    "att_frac",
    "rel_frac",
    "climax_boost",
    "shift_dip_depth",
    # 15..17: Valley-aligned bow turn & breath gaps
    "pre_turn_ms",
    "pre_turn_vel_floor",
    "gap_scale",
    # 18..23: Vibrato, glide, grace & open string
    "vib_rate_scale",
    "vib_delay_scale",
    "vib_depth_scale",
    "glide_scale",
    "grace_bv_scale",
    "open_bf_scale",
    # 24..32: Symmetric wrist-turn, floors, env depth & role hierarchy
    "pre_turn_bf_drop",
    "post_turn_ms",
    "att_floor",
    "rel_floor",
    "bv_env_depth",
    "bf_env_depth",
    "intro_sigh_mul",
    "strong_sing_mul",
    "weak_flow_mul",
    # 33..39: Rubato, micro-bow vitality, shift window, belly tilt & phrase tail
    "intro_rubato",
    "climax_rubato",
    "grace_dur_scale",
    "micro_bow_amp",
    "shift_dip_u",
    "swell_peak_shift",
    "tail_dim_depth",
]

BOUNDS = [
    # 0..3
    (0.0010, 0.0042), # bow_vel_alpha
    (0.0012, 0.0048), # bow_force_alpha
    (0.14, 0.44),     # bow_change_soften
    (0.014, 0.055),   # cross_damp_strength
    # 4..9
    (0.82, 1.22),     # bv_scale_low
    (0.86, 1.26),     # bv_scale_mid
    (0.88, 1.28),     # bv_scale_high
    (0.78, 1.16),     # bf_scale_low
    (0.82, 1.20),     # bf_scale_mid
    (0.78, 1.16),     # bf_scale_high
    # 10..14
    (0.24, 0.56),     # swell_amp
    (0.08, 0.24),     # att_frac
    (0.10, 0.26),     # rel_frac
    (1.04, 1.32),     # climax_boost
    (0.04, 0.20),     # shift_dip_depth
    # 15..17
    (12.0, 34.0),     # pre_turn_ms
    (0.08, 0.42),     # pre_turn_vel_floor
    (0.80, 1.35),     # gap_scale
    # 18..23
    (0.88, 1.14),     # vib_rate_scale
    (0.75, 1.30),     # vib_delay_scale
    (0.80, 1.30),     # vib_depth_scale
    (0.75, 1.28),     # glide_scale
    (0.76, 1.12),     # grace_bv_scale
    (0.78, 1.10),     # open_bf_scale
    # 24..32
    (0.15, 0.58),     # pre_turn_bf_drop
    (6.0, 28.0),      # post_turn_ms
    (0.12, 0.36),     # att_floor
    (0.12, 0.36),     # rel_floor
    (0.38, 0.68),     # bv_env_depth
    (0.28, 0.56),     # bf_env_depth
    (0.80, 1.06),     # intro_sigh_mul
    (0.96, 1.18),     # strong_sing_mul
    (0.78, 1.02),     # weak_flow_mul
    # 33..39
    (0.92, 1.18),     # intro_rubato
    (0.94, 1.16),     # climax_rubato
    (0.80, 1.28),     # grace_dur_scale
    (0.004, 0.022),   # micro_bow_amp
    (0.12, 0.30),     # shift_dip_u
    (-0.12, 0.12),    # swell_peak_shift
    (0.0, 0.35),      # tail_dim_depth
]

# Warm-start from 24-dim optimum + musical priors for dims 24..39
INIT_VALS = [
    0.00221, 0.00296, 0.3170, 0.0427,
    1.090, 1.193, 1.163, 0.896, 1.027, 0.870,
    0.340, 0.113, 0.183, 1.107, 0.079,
    21.1, 0.28, 0.943,
    0.967, 0.985, 1.041, 0.805, 0.892, 0.917,
    # 24..32
    0.34, 14.0, 0.20, 0.20, 0.50, 0.38, 0.95, 1.04, 0.94,
    # 33..39
    1.03, 1.04, 1.00, 0.010, 0.20, 0.00, 0.14,
]

assert len(NAMES) == 40 and len(BOUNDS) == 40 and len(INIT_VALS) == 40


def encode_u(vals: List[float]) -> np.ndarray:
    return np.array([
        np.clip((v - lo) / (hi - lo), 0.04, 0.96)
        for v, (lo, hi) in zip(vals, BOUNDS)
    ])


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

    def run(self, params: List[float]) -> Tuple[List[Tuple], np.ndarray]:
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(np.asarray(params, dtype="<f4").tobytes())
        self.proc.stdin.flush()

        n_notes = struct.unpack("<I", self._read_exact(4))[0]
        meta_raw = self._read_exact(n_notes * 36)
        metas = []
        for k in range(n_notes):
            role, midi, i0, i1, g1, h_turn, h_glide, h_slur, h_vib = struct.unpack_from(
                "<IfIIIIIII", meta_raw, k * 36
            )
            metas.append((role, midi, i0, i1, g1, h_turn, h_glide, h_slur, h_vib))

        n_samples = struct.unpack("<I", self._read_exact(4))[0]
        raw = self._read_exact(n_samples * 4)
        samples = np.frombuffer(raw, dtype="<f4").astype(np.float64)
        return metas, samples

    def _read_exact(self, n: int) -> bytes:
        assert self.proc.stdout is not None
        buf = bytearray()
        while len(buf) < n:
            ch = self.proc.stdout.read(n - len(buf))
            if not ch:
                raise RuntimeError("erhu_hl_eval exited unexpectedly")
            buf.extend(ch)
        return bytes(buf)

    def close(self):
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


def estimate_f0_and_r(seg: np.ndarray, f0_target: float) -> Tuple[float, float]:
    n = len(seg)
    if n < 256:
        return f0_target, 1.0
    s = seg - np.mean(seg)
    e = float(np.dot(s, s))
    if e < 1e-8:
        return f0_target, 0.0
    lag_min = max(14, int(FS / (f0_target * 1.15)))
    lag_max = min(n // 2, int(FS / (f0_target * 0.86)) + 1)
    if lag_max <= lag_min + 2:
        return f0_target, 1.0
    vals = np.empty(lag_max - lag_min + 1, dtype=np.float64)
    best_idx = 0
    best_val = -1e18
    for idx, lag in enumerate(range(lag_min, lag_max + 1)):
        v = float(np.dot(s[:-lag], s[lag:]))
        vals[idx] = v
        if v > best_val:
            best_val = v
            best_idx = idx
    best_lag = lag_min + best_idx
    if 0 < best_idx < len(vals) - 1:
        y0, y1, y2 = vals[best_idx - 1], vals[best_idx], vals[best_idx + 1]
        denom = y0 - 2.0 * y1 + y2
        if abs(denom) > 1e-12:
            lag_f = best_lag + float(np.clip(0.5 * (y0 - y2) / denom, -0.5, 0.5))
        else:
            lag_f = float(best_lag)
    else:
        lag_f = float(best_lag)
    return FS / lag_f, best_val / (e + 1e-12)


def band_loss(val: float, lo: float, hi: float, w: float = 1.0) -> float:
    if val < lo:
        return w * (lo - val) ** 2
    if val > hi:
        return w * (val - hi) ** 2
    return 0.0


def main():
    pipe = PipeEval()
    t0 = time.time()
    best_loss = [1e9]
    best_params = [INIT_VALS[:]]
    best_info: List[Dict] = [{}]
    eval_cnt = [0]

    win_2048 = np.hanning(2048)
    freqs_2048 = np.fft.rfftfreq(2048, 1.0 / FS)
    m_sing = (freqs_2048 >= 1200.0) & (freqs_2048 <= 4200.0)
    m_harsh = (freqs_2048 >= 5500.0) & (freqs_2048 <= 9000.0)

    def pitch_norm_brill(seg2048: np.ndarray, f0: float) -> Tuple[float, float]:
        mag = np.abs(np.fft.rfft(seg2048 * win_2048)) ** 2 + 1e-18
        m_lo = (freqs_2048 >= 0.7 * f0) & (freqs_2048 <= 2.3 * f0)
        m_hi = (freqs_2048 >= 2.5 * f0) & (freqs_2048 <= min(7.5 * f0, 5200.0))
        e_lo = float(np.sum(mag[m_lo]))
        e_hi = float(np.sum(mag[m_hi]))
        e_s = float(np.sum(mag[m_sing]))
        e_h = float(np.sum(mag[m_harsh]))
        return 10.0 * math.log10(e_hi / (e_lo + 1e-18)), 10.0 * math.log10(e_h / (e_s + 1e-18))

    def evaluate_piece(metas: List[Tuple], x: np.ndarray):
        if len(x) < int(10.0 * FS) or not np.all(np.isfinite(x)):
            return 1000.0, {}
        peak = float(np.max(np.abs(x)))
        if peak < 1e-4:
            return 1000.0, {}
        l_clip = max(0.0, peak - 0.92) * 80.0 + max(0.0, peak - 0.98) * 250.0
        x = x * (0.86 / peak)

        # Pillar A: Click/glitch detector
        d2 = np.abs(x[2:] - 2.0 * x[1:-1] + x[:-2])
        max_d2 = float(np.max(d2))
        step_2ms = 96
        n_blk = len(d2) // step_2ms
        d2_blk = d2[: n_blk * step_2ms].reshape(n_blk, step_2ms).max(axis=1)
        pad = np.pad(d2_blk, (4, 4), mode="edge")
        local_ref = 0.25 * (pad[:-8] + pad[2:-6] + pad[6:-2] + pad[8:]) + 0.014
        n_glitch = int(np.sum((d2_blk > 0.070) & ((d2_blk / local_ref) > 3.2)))
        l_click = max(0.0, max_d2 - 0.135) * 60.0 + 0.90 * n_glitch

        strong_rms_db = []
        weak_rms_db = []
        climax_rms_db = []
        all_rms_db = []
        all_brill_db = []
        pitch_errs = []
        harm_r_list = []
        swell_rms_list = []
        swell_brill_list = []
        vib_early_list = []
        vib_late_list = []
        turn_dips_db = []
        harsh_db_list = []

        for idx_n, (role, midi, i0, i1, _g1, h_turn, h_glide, _h_slur, h_vib) in enumerate(metas):
            n_note = i1 - i0
            dur_s = n_note / FS
            f0 = 440.0 * (2.0 ** ((midi - 69.0) / 12.0))
            if role in (ROLE_GRACE, ROLE_BOW_GAP) or n_note < 4000:
                continue

            b0 = i0 + min(int(0.10 * FS), n_note // 4)
            b1 = i1 - min(int(0.06 * FS), n_note // 5)
            if b1 <= b0 + 1024:
                continue
            body = x[b0:b1]
            rms_db = 20.0 * math.log10(float(np.sqrt(np.mean(body * body))) + 1e-9)

            mid_c = (b0 + b1) // 2
            s0 = max(b0, mid_c - 1024)
            if s0 + 2048 <= len(x):
                brill_db, harsh_db = pitch_norm_brill(x[s0:s0 + 2048], f0)
                harsh_db_list.append(harsh_db)
                all_rms_db.append(rms_db)
                all_brill_db.append(brill_db)

            if role == ROLE_HIGH_CLIMAX:
                climax_rms_db.append(rms_db)
                strong_rms_db.append(rms_db)
            elif role == ROLE_STRONG_SING:
                strong_rms_db.append(rms_db)
            elif role in (ROLE_WEAK_FLOW, ROLE_INTRO_SIGH):
                weak_rms_db.append(rms_db)

            # Intonation + harmonicity check on steady middle
            if dur_s >= 0.35:
                p0 = i0 + int(0.38 * n_note)
                plen = min(2048, int(0.30 * n_note))
                if plen >= 1024 and p0 + plen <= i1:
                    f_est, r_h = estimate_f0_and_r(x[p0:p0 + plen], f0)
                    harm_r_list.append(r_h)
                    if not h_vib:
                        pitch_errs.append(abs(1200.0 * math.log2(max(f_est, 100.0) / f0)))

            # Swell & within-note dynamic brightness bloom on long notes (same pitch -> zero confounding)
            if dur_s >= 0.80:
                e0 = i0 + int(0.08 * n_note)
                e1 = i0 + int(0.22 * n_note)
                m0 = i0 + int(0.35 * n_note)
                m1 = i0 + int(0.62 * n_note)
                t0_s = i0 + int(0.78 * n_note)
                t1_s = i0 + int(0.94 * n_note)
                if e1 - e0 >= 1024 and m1 - m0 >= 1024 and t1_s - t0_s >= 1024:
                    re = 20.0 * math.log10(float(np.sqrt(np.mean(x[e0:e1] ** 2))) + 1e-9)
                    rm = 20.0 * math.log10(float(np.sqrt(np.mean(x[m0:m1] ** 2))) + 1e-9)
                    rt = 20.0 * math.log10(float(np.sqrt(np.mean(x[t0_s:t1_s] ** 2))) + 1e-9)
                    swell_rms_list.append(rm - min(re, rt))
                    q0 = e0 if re <= rt else t0_s
                    if q0 + 2048 <= len(x) and m0 + 2048 <= len(x):
                        bq, _ = pitch_norm_brill(x[q0:q0 + 2048], f0)
                        bm, _ = pitch_norm_brill(x[m0:m0 + 2048], f0)
                        swell_brill_list.append(bm - bq)

            # Delayed authentic Erhu vibrato
            if h_vib and dur_s >= 0.72:
                hop = int(0.025 * FS)
                wp = int(0.042 * FS)
                ec, lc = [], []
                for pos in range(i0 + int(0.14 * n_note), i0 + int(0.86 * n_note) - wp, hop):
                    up = (pos - i0) / float(n_note)
                    fe, _ = estimate_f0_and_r(x[pos:pos + wp], f0)
                    c = 1200.0 * math.log2(max(fe, 100.0) / f0)
                    if up <= 0.28 and not h_glide:
                        ec.append(c)
                    elif up >= 0.45:
                        lc.append(c)
                if len(lc) >= 5:
                    vib_late_list.append(float(np.std(lc)))
                if len(ec) >= 3:
                    vib_early_list.append(float(np.std(ec)))

            # Valley-aligned bow-turn smoothness
            if h_turn and idx_n > 0 and i0 >= int(0.06 * FS) and n_note >= int(0.15 * FS):
                vs = max(0, i0 - int(0.026 * FS))
                ve = min(len(x), i0 + int(0.026 * FS))
                w5 = int(0.005 * FS)
                if ve - vs > w5:
                    min_r = 1e9
                    for pv in range(vs, ve - w5, 48):
                        rv = float(np.sqrt(np.mean(x[pv:pv + w5] ** 2))) + 1e-9
                        if rv < min_r:
                            min_r = rv
                    pr = float(np.sqrt(np.mean(x[i0 - int(0.060 * FS):i0 - int(0.026 * FS)] ** 2))) + 1e-9
                    cr = float(np.sqrt(np.mean(x[i0 + int(0.032 * FS):i0 + int(0.082 * FS)] ** 2))) + 1e-9
                    turn_dips_db.append(20.0 * math.log10(min(pr, cr) / (min_r + 1e-9)))

        med_p = float(np.median(pitch_errs)) if pitch_errs else 0.0
        max_p = float(np.max(pitch_errs)) if pitch_errs else 0.0
        l_pitch = max(0.0, med_p - 4.5) * 2.0 + max(0.0, max_p - 12.0) * 0.7

        min_r = float(np.min(harm_r_list)) if harm_r_list else 1.0
        l_aper = max(0.0, 0.87 - min_r) * 120.0

        mean_harsh = float(np.mean(harsh_db_list)) if harsh_db_list else -24.0
        l_harsh = max(0.0, mean_harsh + 16.0) * 1.8

        dyn_c = (float(np.mean(strong_rms_db)) - float(np.mean(weak_rms_db))) if (strong_rms_db and weak_rms_db) else 0.0
        climax_c = (float(np.mean(climax_rms_db)) - float(np.mean(weak_rms_db))) if (climax_rms_db and weak_rms_db) else 0.0
        l_dyn = band_loss(dyn_c, 2.5, 4.8, 4.5) + band_loss(climax_c, 4.0, 7.2, 4.0)

        sw_r = float(np.mean(swell_rms_list)) if swell_rms_list else 0.0
        sw_b = float(np.mean(swell_brill_list)) if swell_brill_list else 0.0
        l_swell = band_loss(sw_r, 2.2, 4.8, 4.8) + band_loss(sw_b, 0.6, 3.2, 4.0)

        brill_sp = float(np.percentile(all_brill_db, 90) - np.percentile(all_brill_db, 10)) if len(all_brill_db) >= 8 else 0.0
        l_timbre = max(0.0, 2.2 - brill_sp) * 2.5

        ve = float(np.mean(vib_early_list)) if vib_early_list else 0.0
        vl = float(np.mean(vib_late_list)) if vib_late_list else 0.0
        l_vib = max(0.0, ve - 6.5) * 1.4 + band_loss(vl, 13.0, 24.0, 0.50)

        t_med = float(np.median(turn_dips_db)) if turn_dips_db else 0.0
        t_p10 = float(np.percentile(turn_dips_db, 10)) if turn_dips_db else 0.0
        l_turn = band_loss(t_med, 7.0, 15.5, 0.9) + band_loss(t_p10, 5.0, 13.0, 1.2)

        total = l_clip + l_click + l_pitch + l_aper + l_harsh + l_dyn + l_timbre + l_swell + l_vib + l_turn
        info = {
            "loss": round(total, 4),
            "dry_pk": round(peak, 4),
            "max_d2": round(max_d2, 4),
            "n_glitch": n_glitch,
            "pitch_med": round(med_p, 2),
            "min_r": round(min_r, 3),
            "dyn_dB": round(dyn_c, 2),
            "climax_dB": round(climax_c, 2),
            "swell_dB": round(sw_r, 2),
            "swell_br": round(sw_b, 2),
            "brill_sp": round(brill_sp, 2),
            "vib_e": round(ve, 1),
            "vib_l": round(vl, 1),
            "turn_p10": round(t_p10, 2),
            "turn_med": round(t_med, 2),
        }
        return total, info

    def obj(u: np.ndarray) -> float:
        params = decode_u(u)
        metas, x = pipe.run(params)
        loss, info = evaluate_piece(metas, x)
        eval_cnt[0] += 1
        if loss < best_loss[0]:
            best_loss[0] = loss
            best_params[0] = params[:]
            best_info[0] = info
            OUT_JSON.write_text(json.dumps({
                "best_loss": loss,
                "info": info,
                "params": dict(zip(NAMES, params)),
            }, indent=2))
            print(
                f"[ERHU40 {eval_cnt[0]:3d} | {time.time()-t0:5.1f}s] BEST={loss:6.4f} | "
                f"dyn={info['dyn_dB']:.2f}/{info['climax_dB']:.2f}dB "
                f"sw={info['swell_dB']:.2f}({info['swell_br']:+.2f}) "
                f"vib={info['vib_e']:.1f}->{info['vib_l']:.1f}c "
                f"turn={info['turn_p10']:.1f}/{info['turn_med']:.1f}dB "
                f"r={info['min_r']:.3f} d2={info['max_d2']:.4f} p={info['pitch_med']:.1f}c",
                flush=True,
            )
        return loss

    u0 = encode_u(INIT_VALS)
    print("Evaluating 40-dim Erhu HL warm-start...", flush=True)
    obj(u0)
    print("Running 40-dim Erhu CMA-ES HL optimization (28 gens x 14 pop)...", flush=True)
    cma_es_optimize(obj, x0=u0, sigma0=0.14, n_gens=28, pop_size=14, seed=2052)
    pipe.close()
    print(f"\n=== ERHU 40-DIM HL COMPLETE | Best={best_loss[0]:.4f} ===")
    print(json.dumps(best_info[0], indent=2))


if __name__ == "__main__":
    main()
