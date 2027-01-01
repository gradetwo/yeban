#!/usr/bin/env python3
"""
Whole-Piece Expressive Heuristic Learning (40-dim CMA-ES) for Dizi 《姑苏行》.

Warm-started from the 26-dim optimum and expanded to 40 dimensions (matching Suona R4):
  - 0..25 : Engine articulation, breath architecture, valley-aligned tonguing, vibrato/flutter/scoop
  - 26..33: Phrase attack, opening dimo bloom boost, fast-tongue/ornament levels, register tightness
            slope, scoop/rebound timing, and physical dimo coupling (chi_dimo scale)
  - 34..39: Agogic rubato, fast-run momentum, breath gap elasticity, organic micro-breath vitality,
            messa di voce pitch buoyancy, and Jiangnan phrase-end pitch shading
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
BIN_PATH = Path("/tmp/yeban_target/release/examples/dizi_hl_eval")
OUT_JSON = Path("/tmp/dizi_hl40_best.json")

ROLE_LONG_LYRICAL = 0
ROLE_STRONG = 1
ROLE_WEAK = 2
ROLE_FAST_TONGUE = 3
ROLE_ORNAMENT = 4
ROLE_FLUTTER = 5

NAMES = [
    # 0..5: Engine articulation & tongue damping
    "pm_atk_alpha",
    "pm_rel_alpha",
    "tongue_tau_s",
    "f0_tongue_tau_s",
    "f0_legato_tau_s",
    "tongue_damp_coeff",
    # 6..12: Breath architecture & swell
    "breath_base_low",
    "breath_base_mid",
    "breath_base_high",
    "dyn_strong_boost",
    "dyn_weak_atten",
    "swell_amp",
    "swell_peak_u",
    # 13..17: Valley-aligned tonguing & finger slap
    "pre_tongue_ms",
    "tongue_peak",
    "tongue_rel_ms",
    "tongue_rebound_amp",
    "slap_gain",
    # 18..25: Embouchure, vibrato, flutter, scoop
    "tight_base",
    "tight_dyn_slope",
    "vib_rate_hz",
    "vib_onset_u",
    "vib_pm_depth",
    "vib_pitch_cents",
    "flutter_scale",
    "scoop_scale",
    # 26..33: Phrasing, note-role hierarchy & dimo acoustic coupling
    "atk_s_phrase",
    "first_swell_boost",
    "fast_tongue_dyn",
    "orn_dyn",
    "reg_tight_slope",
    "scoop_dur_ms",
    "rebound_dur_ms",
    "dimo_chi_scale",
    # 34..39: Agogic micro-timing, organic breath & Jiangnan pitch shading
    "lyrical_rubato",
    "fast_run_push",
    "breath_gap_scale",
    "micro_breath_amp",
    "swell_pitch_cents",
    "tail_fall_cents",
]

BOUNDS = [
    # 0..5
    (0.006, 0.024),   # pm_atk_alpha
    (0.005, 0.020),   # pm_rel_alpha
    (0.0016, 0.0040), # tongue_tau_s
    (0.0012, 0.0032), # f0_tongue_tau_s
    (0.0028, 0.0075), # f0_legato_tau_s
    (0.20, 0.52),     # tongue_damp_coeff
    # 6..12
    (0.66, 0.88),     # breath_base_low
    (0.72, 0.94),     # breath_base_mid
    (0.80, 1.04),     # breath_base_high
    (1.02, 1.20),     # dyn_strong_boost
    (0.72, 0.94),     # dyn_weak_atten
    (0.20, 0.50),     # swell_amp (widened so messa di voce reaches 2.2-3.8 dB)
    (0.54, 0.78),     # swell_peak_u
    # 13..17
    (6.0, 18.0),      # pre_tongue_ms
    (0.65, 0.95),     # tongue_peak
    (3.0, 9.0),       # tongue_rel_ms
    (0.02, 0.14),     # tongue_rebound_amp
    (0.25, 0.70),     # slap_gain
    # 18..25
    (0.34, 0.52),     # tight_base
    (0.06, 0.30),     # tight_dyn_slope
    (4.8, 6.0),       # vib_rate_hz
    (0.16, 0.36),     # vib_onset_u
    (0.045, 0.125),   # vib_pm_depth
    (7.0, 19.0),      # vib_pitch_cents
    (0.85, 1.40),     # flutter_scale
    (0.60, 1.35),     # scoop_scale
    # 26..33
    (0.018, 0.068),   # atk_s_phrase
    (1.20, 2.05),     # first_swell_boost
    (0.84, 1.10),     # fast_tongue_dyn
    (0.78, 1.04),     # orn_dyn
    (0.14, 0.34),     # reg_tight_slope
    (24.0, 75.0),     # scoop_dur_ms
    (16.0, 45.0),     # rebound_dur_ms
    (0.75, 1.35),     # dimo_chi_scale
    # 34..39
    (0.94, 1.16),     # lyrical_rubato
    (0.88, 1.04),     # fast_run_push
    (0.80, 1.35),     # breath_gap_scale
    (0.003, 0.014),   # micro_breath_amp
    (0.0, 9.0),       # swell_pitch_cents
    (-18.0, 8.0),     # tail_fall_cents
]

# Warm-start from 26-dim optimum + musical priors for dims 26..39
INIT_VALS = [
    0.01833, 0.01771, 0.00240, 0.00231, 0.00493, 0.474,
    0.7327, 0.8153, 0.9365, 1.1417, 0.7592, 0.410, 0.740,
    13.23, 0.9336, 7.55, 0.0444, 0.5348,
    0.3632, 0.2156, 5.13, 0.1836, 0.0629, 15.54, 1.24, 0.664,
    # 26..33
    0.032, 1.65, 0.98, 0.92, 0.24, 48.0, 28.0, 1.00,
    # 34..39
    1.03, 0.96, 1.00, 0.007, 3.5, -6.0,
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
            role, midi, i0, i1, g1, h_ton, h_flu, h_slp, h_vib = struct.unpack_from(
                "<IfIIIIIII", meta_raw, k * 36
            )
            metas.append((role, midi, i0, i1, g1, h_ton, h_flu, h_slp, h_vib))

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
                raise RuntimeError("dizi_hl_eval exited unexpectedly")
            buf.extend(ch)
        return bytes(buf)

    def close(self):
        if self.proc.stdin:
            self.proc.stdin.close()
        self.proc.wait(timeout=5)


def estimate_f0_autocorr(seg: np.ndarray, f0_target: float) -> float:
    n = len(seg)
    if n < 256:
        return f0_target
    s = seg - np.mean(seg)
    e = float(np.dot(s, s))
    if e < 1e-8:
        return f0_target
    lag_min = max(14, int(FS / (f0_target * 1.14)))
    lag_max = min(n // 2, int(FS / (f0_target * 0.87)) + 1)
    if lag_max <= lag_min + 2:
        return f0_target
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
    return FS / lag_f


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
    m_fund = (freqs_2048 >= 400.0) & (freqs_2048 <= 1500.0)
    m_dimo = (freqs_2048 >= 1800.0) & (freqs_2048 <= 5200.0)
    m_harsh = (freqs_2048 >= 5500.0) & (freqs_2048 <= 9000.0)

    def evaluate_piece(metas: List[Tuple], x: np.ndarray):
        if len(x) < int(6.0 * FS) or not np.all(np.isfinite(x)):
            return 1000.0, {}
        peak = float(np.max(np.abs(x)))
        if peak < 1e-4:
            return 1000.0, {}
        l_clip = max(0.0, peak - 0.96) * 80.0 + max(0.0, peak - 1.05) * 200.0
        x = x * (0.88 / peak)

        # Pillar A: Click/glitch detector
        d2 = np.abs(x[2:] - 2.0 * x[1:-1] + x[:-2])
        max_d2 = float(np.max(d2))
        step_2ms = 96
        n_blk = len(d2) // step_2ms
        d2_blk = d2[: n_blk * step_2ms].reshape(n_blk, step_2ms).max(axis=1)
        pad = np.pad(d2_blk, (4, 4), mode="edge")
        local_ref = 0.25 * (pad[:-8] + pad[2:-6] + pad[6:-2] + pad[8:]) + 0.015
        n_glitch = int(np.sum((d2_blk > 0.075) & ((d2_blk / local_ref) > 3.2)))
        l_click = max(0.0, max_d2 - 0.145) * 55.0 + 0.90 * n_glitch

        strong_rms_db = []
        weak_rms_db = []
        all_rms_db = []
        all_brill_db = []
        pitch_errs = []
        swell_rms_list = []
        swell_brill_list = []
        vib_early_list = []
        vib_late_list = []
        vib_env_list = []
        tongue_dips_db = []
        pitch_settle_errs = []
        flutter_mod_list = []
        harsh_db_list = []

        for idx_n, (role, midi, i0, i1, g1, h_ton, h_flu, h_slp, h_vib) in enumerate(metas):
            n_note = i1 - i0
            dur_s = n_note / FS
            f0 = 440.0 * (2.0 ** ((midi - 69.0) / 12.0))
            if role == ROLE_ORNAMENT or n_note < 2000:
                continue

            b0 = i0 + min(int(0.045 * FS), n_note // 5)
            b1 = i1 - min(int(0.025 * FS), n_note // 5)
            if b1 <= b0 + 1024:
                continue
            body = x[b0:b1]
            rms_db = 20.0 * math.log10(float(np.sqrt(np.mean(body * body))) + 1e-9)

            mid_c = (b0 + b1) // 2
            s0 = max(b0, mid_c - 1024)
            if s0 + 2048 <= len(x):
                mag = np.abs(np.fft.rfft(x[s0:s0 + 2048] * win_2048)) ** 2 + 1e-18
                e_f = float(np.sum(mag[m_fund]))
                e_d = float(np.sum(mag[m_dimo]))
                e_h = float(np.sum(mag[m_harsh]))
                brill_db = 10.0 * math.log10(e_d / (e_f + 1e-18))
                harsh_db = 10.0 * math.log10(e_h / (e_d + 1e-18))
                harsh_db_list.append(harsh_db)
                all_rms_db.append(rms_db)
                all_brill_db.append(brill_db)

            if role in (ROLE_LONG_LYRICAL, ROLE_STRONG, ROLE_FLUTTER):
                strong_rms_db.append(rms_db)
            elif role == ROLE_WEAK:
                weak_rms_db.append(rms_db)

            if not h_flu and dur_s >= 0.22:
                p0 = i0 + int(0.32 * n_note)
                plen = min(2048, int(0.35 * n_note))
                if plen >= 768 and p0 + plen <= i1:
                    f_est = estimate_f0_autocorr(x[p0:p0 + plen], f0)
                    pitch_errs.append(abs(1200.0 * math.log2(max(f_est, 100.0) / f0)))

            # Swell & dimo bloom on long lyrical notes
            if role == ROLE_LONG_LYRICAL and dur_s >= 0.75:
                e0 = i0 + int(0.14 * n_note)
                e1 = i0 + int(0.30 * n_note)
                p0 = i0 + int(0.55 * n_note)
                p1 = i0 + int(0.76 * n_note)
                if e1 - e0 >= 1024 and p1 - p0 >= 2048:
                    r_e = 20.0 * math.log10(float(np.sqrt(np.mean(x[e0:e1] ** 2))) + 1e-9)
                    r_p = 20.0 * math.log10(float(np.sqrt(np.mean(x[p0:p1] ** 2))) + 1e-9)
                    swell_rms_list.append(r_p - r_e)
                    if e0 + 2048 <= len(x) and p0 + 2048 <= len(x):
                        me = np.abs(np.fft.rfft(x[e0:e0 + 2048] * win_2048)) ** 2 + 1e-18
                        mp = np.abs(np.fft.rfft(x[p0:p0 + 2048] * win_2048)) ** 2 + 1e-18
                        be = 10.0 * math.log10(float(np.sum(me[m_dimo])) / float(np.sum(me[m_fund])))
                        bp = 10.0 * math.log10(float(np.sum(mp[m_dimo])) / float(np.sum(mp[m_fund])))
                        swell_brill_list.append(bp - be)

            # Delayed vibrato
            if h_vib and dur_s >= 0.75:
                hop = int(0.025 * FS)
                wp = int(0.040 * FS)
                ec, lc = [], []
                for pos in range(i0 + int(0.10 * n_note), i0 + int(0.84 * n_note) - wp, hop):
                    up = (pos - i0) / float(n_note)
                    fe = estimate_f0_autocorr(x[pos:pos + wp], f0)
                    c = 1200.0 * math.log2(max(fe, 100.0) / f0)
                    if up <= 0.26:
                        ec.append(c)
                    elif up >= 0.45:
                        lc.append(c)
                if len(ec) >= 3 and len(lc) >= 5:
                    vib_early_list.append(float(np.std(ec)))
                    vib_late_list.append(float(np.std(lc)))
                vseg = np.abs(x[i0 + int(0.45 * n_note):i0 + int(0.85 * n_note)])
                if len(vseg) >= 8192:
                    step = FS // 200
                    env = vseg[:(len(vseg) // step) * step].reshape(-1, step).mean(axis=1)
                    edc = float(np.mean(env)) + 1e-9
                    eac = (env - edc) / edc
                    ef = np.fft.rfftfreq(len(eac), 1.0 / 200.0)
                    em = np.abs(np.fft.rfft(eac * np.hanning(len(eac)))) / (len(eac) * 0.25)
                    vm = (ef >= 4.4) & (ef <= 6.5)
                    if np.any(vm):
                        vib_env_list.append(float(np.max(em[vm])))

            # Valley-aligned tonguing & crisp pitch settling
            if h_ton and idx_n > 0 and i0 >= int(0.045 * FS) and n_note >= int(0.10 * FS):
                p_role, p_midi, p_i0, p_i1, p_g1, _, _, _, _ = metas[idx_n - 1]
                if p_g1 == i0 and (p_i1 - p_i0) >= int(0.06 * FS):
                    vs = max(0, i0 - int(0.015 * FS))
                    ve = min(len(x), i0 + int(0.012 * FS))
                    w3 = int(0.003 * FS)
                    if ve - vs > w3:
                        min_r = 1e9
                        for pv in range(vs, ve - w3, 32):
                            rv = float(np.sqrt(np.mean(x[pv:pv + w3] ** 2))) + 1e-9
                            if rv < min_r:
                                min_r = rv
                        pr = float(np.sqrt(np.mean(x[i0 - int(0.045 * FS):i0 - int(0.016 * FS)] ** 2))) + 1e-9
                        cr = float(np.sqrt(np.mean(x[i0 + int(0.025 * FS):i0 + int(0.065 * FS)] ** 2))) + 1e-9
                        tongue_dips_db.append(20.0 * math.log10(min(pr, cr) / (min_r + 1e-9)))
                    if abs(midi - p_midi) >= 1.5:
                        f_prev = 440.0 * (2.0 ** ((p_midi - 69.0) / 12.0))
                        ps0 = i0 + int(0.010 * FS)
                        ps1 = i0 + int(0.020 * FS)
                        if ps1 <= i1:
                            f_chk = estimate_f0_autocorr(x[ps0:ps1], f0)
                            prog = (f_chk - f_prev) / (f0 - f_prev)
                            pitch_settle_errs.append(max(0.0, 0.92 - prog) + max(0.0, prog - 1.06))

            # Flutter
            if h_flu and dur_s >= 0.35:
                fseg = np.abs(x[i0 + int(0.22 * n_note):i0 + int(0.78 * n_note)])
                if len(fseg) >= 4096:
                    step = FS // 400
                    env = fseg[:(len(fseg) // step) * step].reshape(-1, step).mean(axis=1)
                    edc = float(np.mean(env)) + 1e-9
                    eac = (env - edc) / edc
                    ef = np.fft.rfftfreq(len(eac), 1.0 / 400.0)
                    em = np.abs(np.fft.rfft(eac * np.hanning(len(eac)))) / (len(eac) * 0.25)
                    fm = (ef >= 22.0) & (ef <= 35.0)
                    if np.any(fm):
                        flutter_mod_list.append(float(np.max(em[fm])))

        med_p = float(np.median(pitch_errs)) if pitch_errs else 0.0
        max_p = float(np.max(pitch_errs)) if pitch_errs else 0.0
        l_pitch = max(0.0, med_p - 4.5) * 2.0 + max(0.0, max_p - 13.0) * 0.7

        mean_harsh = float(np.mean(harsh_db_list)) if harsh_db_list else -24.0
        l_harsh = max(0.0, mean_harsh + 14.5) * 2.0

        dyn_c = (float(np.mean(strong_rms_db)) - float(np.mean(weak_rms_db))) if (strong_rms_db and weak_rms_db) else 0.0
        l_dyn = band_loss(dyn_c, 3.0, 5.2, 5.0)

        brill_r, brill_sp = 0.0, 0.0
        if len(all_rms_db) >= 8:
            ar, ab = np.asarray(all_rms_db), np.asarray(all_brill_db)
            if np.std(ar) > 1e-4 and np.std(ab) > 1e-4:
                brill_r = float(np.corrcoef(ar, ab)[0, 1])
            brill_sp = float(np.percentile(ab, 90) - np.percentile(ab, 10))
        l_timbre = max(0.0, 0.75 - brill_r) * 22.0 + max(0.0, 2.8 - brill_sp) * 3.0

        sw_r = float(np.mean(swell_rms_list)) if swell_rms_list else 0.0
        sw_b = float(np.mean(swell_brill_list)) if swell_brill_list else 0.0
        l_swell = band_loss(sw_r, 2.2, 4.5, 5.5) + band_loss(sw_b, 1.0, 3.4, 4.5)

        ve = float(np.mean(vib_early_list)) if vib_early_list else 0.0
        vl = float(np.mean(vib_late_list)) if vib_late_list else 0.0
        venv = float(np.mean(vib_env_list)) if vib_env_list else 0.0
        l_vib = max(0.0, ve - 5.0) * 1.5 + band_loss(vl, 7.5, 14.5, 0.6) + band_loss(venv, 0.050, 0.120, 150.0)

        t_med = float(np.median(tongue_dips_db)) if tongue_dips_db else 0.0
        t_p10 = float(np.percentile(tongue_dips_db, 10)) if tongue_dips_db else 0.0
        ps_err = float(np.mean(pitch_settle_errs)) if pitch_settle_errs else 0.0
        l_tongue = band_loss(t_med, 12.5, 22.0, 0.8) + band_loss(t_p10, 9.5, 19.0, 1.2) + (ps_err * 32.0) ** 2

        flut = float(np.mean(flutter_mod_list)) if flutter_mod_list else 0.0
        l_flut = band_loss(flut, 0.20, 0.38, 130.0)

        total = l_clip + l_click + l_pitch + l_harsh + l_dyn + l_timbre + l_swell + l_vib + l_tongue + l_flut
        info = {
            "loss": round(total, 4),
            "dry_pk": round(peak, 4),
            "max_d2": round(max_d2, 4),
            "n_glitch": n_glitch,
            "pitch_med": round(med_p, 2),
            "dyn_dB": round(dyn_c, 2),
            "brill_r": round(brill_r, 3),
            "brill_sp": round(brill_sp, 2),
            "swell_dB": round(sw_r, 2),
            "swell_br": round(sw_b, 2),
            "vib_e": round(ve, 1),
            "vib_l": round(vl, 1),
            "vib_env": round(venv, 3),
            "tongue_p10": round(t_p10, 2),
            "tongue_med": round(t_med, 2),
            "ps_err": round(ps_err, 3),
            "flut": round(flut, 3),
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
                f"[DIZI40 {eval_cnt[0]:3d} | {time.time()-t0:5.1f}s] BEST={loss:6.4f} | "
                f"dyn={info['dyn_dB']:.2f}dB brill_r={info['brill_r']:.3f} "
                f"sw={info['swell_dB']:.2f}({info['swell_br']:+.2f}) "
                f"vib={info['vib_e']:.1f}->{info['vib_l']:.1f}c({info['vib_env']:.3f}) "
                f"ton={info['tongue_p10']:.1f}/{info['tongue_med']:.1f}dB ps={info['ps_err']:.3f} "
                f"flut={info['flut']:.3f} d2={info['max_d2']:.4f} p={info['pitch_med']:.1f}c",
                flush=True,
            )
        return loss

    u0 = encode_u(INIT_VALS)
    print("Evaluating 40-dim Dizi HL warm-start...", flush=True)
    obj(u0)
    print("Running 40-dim Dizi CMA-ES HL optimization (28 gens x 14 pop)...", flush=True)
    cma_es_optimize(obj, x0=u0, sigma0=0.14, n_gens=28, pop_size=14, seed=2051)
    pipe.close()
    print(f"\n=== DIZI 40-DIM HL COMPLETE | Best={best_loss[0]:.4f} ===")
    print(json.dumps(best_info[0], indent=2))


if __name__ == "__main__":
    main()
