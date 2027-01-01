#!/usr/bin/env python3
"""
Round-4 Whole-Piece Expressive Heuristic Learning (40-dim CMA-ES) for 《百鸟朝凤》.

Warm-started from Round-1 optimum and expanded with 6 virtuoso artistry dimensions:
  - swell_pitch_cents: emotional pitch lift at heroic messa di voce peak
  - tail_flick_cents: authentic Chinese folk upward phrase-end flick ("翘尾/甩音")
  - attack_bite_cents: 14 ms crisp double-reed bite on strong/fast-tongued onsets
  - trill_rate_hz: rapid songbird finger-trill rate (9-15 Hz)
  - climax_accel: progressive accelerando into the finale climax
  - pm_pitch_comp: real-time embouchure pitch compensation across big dynamics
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
BIN_PATH = Path("/tmp/yeban_target/release/examples/suona_bainiao_hl_eval")
OUT_JSON = Path("/tmp/bainiao_hl_expr_r4_best.json")

ROLE_HEROIC_LONG = 0
ROLE_STRONG = 1
ROLE_WEAK = 2
ROLE_FAST_TONGUE = 3
ROLE_ORNAMENT = 4
ROLE_CUCKOO = 5
ROLE_ORIOLE = 6
ROLE_ROOSTER = 7

NAMES = [
    # 0..5: Engine articulation & brass coupling
    "pm_atk_alpha",
    "pm_rel_alpha",
    "f0_legato_alpha",
    "trans_damp_coeff",
    "trans_zeta_coeff",
    "brass_drive",
    # 6..13: Dynamic tension & breath architecture
    "breath_base_low",
    "breath_base_mid",
    "breath_base_high",
    "dyn_strong_boost",
    "dyn_weak_atten",
    "swell_amp",
    "swell_peak_u",
    "atk_push_amp",
    # 14..20: Articulation & tonguing
    "atk_s_fast",
    "atk_push_s",
    "tongue_dip_scale",
    "tongue_s_ms",
    "tongue_rebound_amp",
    "pre_dip_ms",
    "grace_breath_scale",
    # 21..28: Vibrato, flutter, slides, vocal formant
    "vib_rate_hz",
    "vib_onset_u",
    "vib_cents_max",
    "vib_pm_depth",
    "flutter_scale",
    "scoop_scale",
    "bend_scale",
    "vocal_formant_bias",
    # 29..33: Agogic micro-timing & organic vitality
    "intro_rubato",
    "strong_agogic",
    "fast_run_push",
    "breath_gap_scale",
    "micro_breath_amp",
    # 34..39: Round-4 Virtuoso Expressive Controls
    "swell_pitch_cents",
    "tail_flick_cents",
    "attack_bite_cents",
    "trill_rate_hz",
    "climax_accel",
    "pm_pitch_comp",
]

BOUNDS = [
    # 0..5
    (0.008, 0.020),    # pm_atk_alpha
    (0.004, 0.015),    # pm_rel_alpha
    (0.018, 0.060),    # f0_legato_alpha (Round 3 crisp discrete finger-hole switching)
    (0.14, 0.44),      # trans_damp_coeff
    (0.16, 0.46),      # trans_zeta_coeff
    (1.35, 2.15),      # brass_drive
    # 6..13
    (0.64, 0.74),      # breath_base_low
    (0.64, 0.74),      # breath_base_mid
    (0.62, 0.74),      # breath_base_high
    (1.02, 1.20),      # dyn_strong_boost
    (0.80, 0.98),      # dyn_weak_atten
    (0.12, 0.34),      # swell_amp (widened for real 2-3 dB messa di voce)
    (0.55, 0.76),      # swell_peak_u
    (0.02, 0.12),      # atk_push_amp
    # 14..20
    (0.011, 0.026),    # atk_s_fast
    (0.022, 0.060),    # atk_push_s
    (2.60, 5.20),      # tongue_dip_scale (Round 3 tongue_contact peak scale -> [0.47, 0.94])
    (2.5, 8.0),        # tongue_s_ms (Round 3 crisp tongue release after t=0)
    (0.02, 0.12),      # tongue_rebound_amp
    (6.0, 18.0),       # pre_dip_ms (Round 3 pre-onset tongue choke before t=0)
    (0.82, 1.00),      # grace_breath_scale
    # 21..28
    (5.1, 6.2),        # vib_rate_hz
    (0.20, 0.38),      # vib_onset_u
    (13.0, 26.0),      # vib_cents_max
    (0.035, 0.115),    # vib_pm_depth
    (0.75, 1.28),      # flutter_scale
    (0.80, 1.40),      # scoop_scale
    (0.75, 1.35),      # bend_scale
    (-60.0, 180.0),    # vocal_formant_bias
    # 29..33
    (1.02, 1.24),      # intro_rubato
    (1.02, 1.15),      # strong_agogic
    (0.88, 1.02),      # fast_run_push
    (0.85, 1.25),      # breath_gap_scale
    (0.004, 0.012),    # micro_breath_amp
    # 34..39
    (1.0, 11.0),       # swell_pitch_cents
    (22.0, 72.0),      # tail_flick_cents
    (2.0, 22.0),       # attack_bite_cents
    (9.5, 14.5),       # trill_rate_hz
    (0.02, 0.14),      # climax_accel
    (-22.0, 22.0),     # pm_pitch_comp
]

# Warm-start from Round-1 winner + musical priors for dims 34..39
INIT_VALS = [
    0.01976, 0.01087, 0.03186, 0.32559, 0.2871, 1.366, 0.71199, 0.642, 0.6224, 1.0236, 0.9764, 0.1244, 0.74071, 0.05304, 0.02027, 0.0415, 3.19166, 4.2524, 0.03307, 8.45151, 0.9964, 5.23027, 0.2849, 14.93202, 0.04294, 0.8821, 0.89565, 1.1354, 122.75915, 1.09056, 1.06262, 0.92705, 1.06022, 0.00948, 9.46925, 32.51419, 5.9131, 13.61547, 0.10828, -18.17894,
]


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
            role, midi, i0, i1, g1, h_ton, h_flu, h_bnd, h_vib = struct.unpack_from(
                "<IfIIIIIII", meta_raw, k * 36
            )
            metas.append((role, midi, i0, i1, g1, h_ton, h_flu, h_bnd, h_vib))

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
                raise RuntimeError("suona_bainiao_hl_eval exited unexpectedly")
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
    lag_min = max(16, int(FS / (f0_target * 1.12)))
    lag_max = min(n // 2, int(FS / (f0_target * 0.89)) + 1)
    if lag_max <= lag_min + 2:
        return f0_target
    best_lag = lag_min
    best_val = -1e18
    vals = np.empty(lag_max - lag_min + 1, dtype=np.float64)
    for idx, lag in enumerate(range(lag_min, lag_max + 1)):
        v = float(np.dot(s[:-lag], s[lag:]))
        vals[idx] = v
        if v > best_val:
            best_val = v
            best_lag = lag
    bi = best_lag - lag_min
    if 0 < bi < len(vals) - 1:
        y0, y1, y2 = vals[bi - 1], vals[bi], vals[bi + 1]
        denom = (y0 - 2.0 * y1 + y2)
        if abs(denom) > 1e-12:
            delta = 0.5 * (y0 - y2) / denom
            lag_f = best_lag + float(np.clip(delta, -0.5, 0.5))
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
    m_low_mid = (freqs_2048 >= 450.0) & (freqs_2048 <= 1500.0)
    m_brass = (freqs_2048 >= 1800.0) & (freqs_2048 <= 4800.0)
    m_harsh = (freqs_2048 >= 5500.0) & (freqs_2048 <= 9000.0)

    def evaluate_piece(metas: List[Tuple], x: np.ndarray):
        if len(x) < int(18.0 * FS) or not np.all(np.isfinite(x)):
            return 1000.0, {}
        peak = float(np.max(np.abs(x)))
        if peak < 1e-4:
            return 1000.0, {}
        l_clip = max(0.0, peak - 0.98) * 60.0 + max(0.0, peak - 1.08) * 180.0
        x = x * (0.88 / peak)

        # PILLAR A: ZERO-DEFECT PHYSICS & INTONATION
        # True transient glitch detector: compare each 2ms peak |d2x| against surrounding 20ms median |d2x|
        # (distinguishes real clicks/clipping from clean periodic 3-4 kHz G5 brass harmonics)
        d2 = np.abs(x[2:] - 2.0 * x[1:-1] + x[:-2])
        max_d2 = float(np.max(d2))
        step_2ms = 96
        n_blk = len(d2) // step_2ms
        d2_blk = d2[: n_blk * step_2ms].reshape(n_blk, step_2ms).max(axis=1)
        # 21-block (~42ms) rolling reference via strided local median approximation (mean of neighbors)
        pad = np.pad(d2_blk, (4, 4), mode="edge")
        local_ref = 0.25 * (pad[:-8] + pad[2:-6] + pad[6:-2] + pad[8:]) + 0.018
        glitch_ratio = d2_blk / local_ref
        n_glitch = int(np.sum((d2_blk > 0.085) & (glitch_ratio > 3.2)))
        l_click = (
            max(0.0, max_d2 - 0.195) * 45.0
            + 0.80 * n_glitch
        )

        strong_rms_db = []
        weak_rms_db = []
        all_mel_rms_db = []
        all_mel_brill_db = []
        cuckoo_rms_db = []
        sub_pen = 0.0
        pitch_errs = []
        gap_pen = 0.0
        swell_rms_list = []
        swell_brill_list = []
        vib_early_std_list = []
        vib_late_std_list = []
        vib_env_mod_list = []
        tongue_dips_db = []
        pitch_settle_errs = []
        flutter_mod_list = []
        harsh_db_list = []

        for idx_n, (role, midi, i0, i1, g1, h_ton, h_flu, h_bnd, h_vib) in enumerate(metas):
            n_note = i1 - i0
            dur_s = n_note / FS
            f0 = 440.0 * (2.0 ** ((midi - 69.0) / 12.0))

            n_gap = g1 - i1
            if n_gap > int(0.06 * FS):
                g_seg = x[i1 + int(0.03 * FS):g1 - int(0.005 * FS)]
                if len(g_seg) > 200:
                    g_db = 20.0 * math.log10(float(np.sqrt(np.mean(g_seg * g_seg))) + 1e-9)
                    if g_db > -42.0:
                        gap_pen += (g_db + 42.0) * 0.4

            if role == ROLE_ORNAMENT or n_note < 1600:
                continue

            b0 = i0 + min(int(0.030 * FS), n_note // 5)
            b1 = i1 - min(int(0.025 * FS), n_note // 5)
            if b1 <= b0 + 1024:
                continue
            body = x[b0:b1]
            rms = float(np.sqrt(np.mean(body * body))) + 1e-9
            rms_db = 20.0 * math.log10(rms)

            mid_c = (b0 + b1) // 2
            s0 = max(b0, mid_c - 1024)
            if s0 + 2048 <= len(x):
                seg = x[s0:s0 + 2048] * win_2048
                mag = np.abs(np.fft.rfft(seg)) ** 2 + 1e-18
                e_lm = float(np.sum(mag[m_low_mid]))
                e_br = float(np.sum(mag[m_brass]))
                e_ha = float(np.sum(mag[m_harsh]))
                brill_db = 10.0 * math.log10(e_br / (e_lm + 1e-18))
                harsh_db = 10.0 * math.log10(e_ha / (e_br + 1e-18))
                harsh_db_list.append(harsh_db)

                if not h_flu and dur_s >= 0.14:
                    df = FS / 2048.0
                    k_f0 = int(round(f0 / df))
                    k_sub = int(round(0.5 * f0 / df))
                    e_f0 = float(np.max(mag[max(1, k_f0 - 2):min(len(mag), k_f0 + 3)]))
                    e_sub = float(np.max(mag[max(1, k_sub - 2):min(len(mag), k_sub + 3)]))
                    sub_db = 10.0 * math.log10((e_sub + 1e-18) / (e_f0 + 1e-18))
                    if sub_db > -30.0:
                        sub_pen += (sub_db + 30.0) * 0.45

                if role in (ROLE_HEROIC_LONG, ROLE_STRONG, ROLE_WEAK, ROLE_FAST_TONGUE, ROLE_CUCKOO):
                    all_mel_rms_db.append(rms_db)
                    all_mel_brill_db.append(brill_db)

            if role in (ROLE_HEROIC_LONG, ROLE_STRONG, ROLE_ROOSTER):
                strong_rms_db.append(rms_db)
            elif role == ROLE_WEAK:
                weak_rms_db.append(rms_db)
            elif role == ROLE_CUCKOO:
                cuckoo_rms_db.append(rms_db)

            if not h_bnd and role in (ROLE_HEROIC_LONG, ROLE_STRONG, ROLE_WEAK, ROLE_CUCKOO) and dur_s >= 0.18:
                p_start = i0 + int(0.30 * n_note)
                p_len = min(2048, int(0.35 * n_note))
                if p_len >= 768 and p_start + p_len <= i1:
                    f_est = estimate_f0_autocorr(x[p_start:p_start + p_len], f0)
                    err_c = abs(1200.0 * math.log2(max(f_est, 50.0) / f0))
                    pitch_errs.append(err_c)

            # PILLAR B: EXPRESSIVENESS, TENSION & TECHNIQUE
            if role == ROLE_HEROIC_LONG and dur_s >= 0.55 and not h_bnd:
                e0 = i0 + int(0.12 * n_note)
                e1 = i0 + int(0.28 * n_note)
                p0 = i0 + int(0.56 * n_note)
                p1 = i0 + int(0.78 * n_note)
                if e1 - e0 >= 1024 and p1 - p0 >= 2048:
                    r_early = 20.0 * math.log10(float(np.sqrt(np.mean(x[e0:e1] ** 2))) + 1e-9)
                    r_peak = 20.0 * math.log10(float(np.sqrt(np.mean(x[p0:p1] ** 2))) + 1e-9)
                    swell_rms_list.append(r_peak - r_early)
                    if e0 + 2048 <= len(x) and p0 + 2048 <= len(x):
                        m_e = np.abs(np.fft.rfft(x[e0:e0 + 2048] * win_2048)) ** 2 + 1e-18
                        m_p = np.abs(np.fft.rfft(x[p0:p0 + 2048] * win_2048)) ** 2 + 1e-18
                        b_e = 10.0 * math.log10(float(np.sum(m_e[m_brass])) / float(np.sum(m_e[m_low_mid])))
                        b_p = 10.0 * math.log10(float(np.sum(m_p[m_brass])) / float(np.sum(m_p[m_low_mid])))
                        swell_brill_list.append(b_p - b_e)

            if role == ROLE_HEROIC_LONG and h_vib and not h_bnd and not h_flu and dur_s >= 0.70:
                hop = int(0.025 * FS)
                win_p = int(0.040 * FS)
                early_c = []
                late_c = []
                for pos in range(i0 + int(0.10 * n_note), i0 + int(0.84 * n_note) - win_p, hop):
                    u_pos = (pos - i0) / float(n_note)
                    fe = estimate_f0_autocorr(x[pos:pos + win_p], f0)
                    c = 1200.0 * math.log2(max(fe, 50.0) / f0)
                    if u_pos <= 0.27:
                        early_c.append(c)
                    elif u_pos >= 0.46:
                        late_c.append(c)
                if len(early_c) >= 3 and len(late_c) >= 5:
                    vib_early_std_list.append(float(np.std(early_c)))
                    vib_late_std_list.append(float(np.std(late_c)))
                vseg = np.abs(x[i0 + int(0.45 * n_note):i0 + int(0.85 * n_note)])
                if len(vseg) >= 8192:
                    step = FS // 200
                    env = vseg[: (len(vseg) // step) * step].reshape(-1, step).mean(axis=1)
                    env_dc = float(np.mean(env)) + 1e-9
                    env_ac = (env - env_dc) / env_dc
                    ef = np.fft.rfftfreq(len(env_ac), 1.0 / 200.0)
                    em = np.abs(np.fft.rfft(env_ac * np.hanning(len(env_ac)))) / (len(env_ac) * 0.25)
                    vm = (ef >= 4.5) & (ef <= 6.8)
                    if np.any(vm):
                        vib_env_mod_list.append(float(np.max(em[vm])))

            if h_ton and idx_n > 0 and i0 >= int(0.045 * FS) and n_note >= int(0.075 * FS):
                p_role, p_midi, p_i0, p_i1, p_g1, _, _, _, _ = metas[idx_n - 1]
                # Measure every contiguous tongued transition (strong->weak, weak->strong, double-tongue)
                if p_g1 == i0 and (p_i1 - p_i0) >= int(0.055 * FS):
                    v_start = max(0, i0 - int(0.014 * FS))
                    v_end = min(len(x), i0 + int(0.010 * FS))
                    win_3ms = int(0.003 * FS)
                    if v_end - v_start > win_3ms:
                        min_r = 1e9
                        for p_v in range(v_start, v_end - win_3ms, 32):
                            r_v = float(np.sqrt(np.mean(x[p_v:p_v + win_3ms] ** 2))) + 1e-9
                            if r_v < min_r:
                                min_r = r_v
                        prev_body_r = float(np.sqrt(np.mean(x[i0 - int(0.042 * FS):i0 - int(0.016 * FS)] ** 2))) + 1e-9
                        cur_body_r = float(np.sqrt(np.mean(x[i0 + int(0.022 * FS):i0 + int(0.060 * FS)] ** 2))) + 1e-9
                        ref_r = min(prev_body_r, cur_body_r)
                        dip_db = 20.0 * math.log10(ref_r / (min_r + 1e-9))
                        tongue_dips_db.append(dip_db)
                    # Check crisp pitch settling at +8..+16 ms (no slow glide or Doppler overshoot)
                    if abs(midi - p_midi) >= 1.5 and role in (ROLE_STRONG, ROLE_WEAK, ROLE_FAST_TONGUE):
                        f_prev = 440.0 * (2.0 ** ((p_midi - 69.0) / 12.0))
                        ps0 = i0 + int(0.008 * FS)
                        ps1 = i0 + int(0.016 * FS)
                        if ps1 <= i1:
                            f_chk = estimate_f0_autocorr(x[ps0:ps1], f0)
                            prog = (f_chk - f_prev) / (f0 - f_prev)
                            # Penalize both sluggish glide (<0.92) and overshoot (>1.05)
                            err_p = max(0.0, 0.93 - prog) + max(0.0, prog - 1.05)
                            pitch_settle_errs.append(err_p)

            if h_flu and dur_s >= 0.30:
                fseg = np.abs(x[i0 + int(0.22 * n_note):i0 + int(0.76 * n_note)])
                if len(fseg) >= 4096:
                    step = FS // 400
                    env = fseg[: (len(fseg) // step) * step].reshape(-1, step).mean(axis=1)
                    env_dc = float(np.mean(env)) + 1e-9
                    env_ac = (env - env_dc) / env_dc
                    ef = np.fft.rfftfreq(len(env_ac), 1.0 / 400.0)
                    em = np.abs(np.fft.rfft(env_ac * np.hanning(len(env_ac)))) / (len(env_ac) * 0.25)
                    fm = (ef >= 22.0) & (ef <= 36.0)
                    if np.any(fm):
                        flutter_mod_list.append(float(np.max(em[fm])))

        med_pitch_err = float(np.median(pitch_errs)) if pitch_errs else 0.0
        max_pitch_err = float(np.max(pitch_errs)) if pitch_errs else 0.0
        l_pitch = max(0.0, med_pitch_err - 4.0) * 1.8 + max(0.0, max_pitch_err - 12.5) * 0.7
        mean_harsh = float(np.mean(harsh_db_list)) if harsh_db_list else -20.0
        l_harsh = max(0.0, mean_harsh + 13.5) * 1.8

        dyn_contrast = (
            (float(np.mean(strong_rms_db)) - float(np.mean(weak_rms_db)))
            if (strong_rms_db and weak_rms_db)
            else 0.0
        )
        l_dyn = band_loss(dyn_contrast, 3.2, 5.0, 5.0)

        echo_contrast = 0.0
        if len(cuckoo_rms_db) >= 4:
            echo_contrast = 0.5 * (cuckoo_rms_db[0] + cuckoo_rms_db[1]) - 0.5 * (cuckoo_rms_db[2] + cuckoo_rms_db[3])
        l_echo = band_loss(echo_contrast, 2.8, 5.5, 2.2)

        brill_corr = 0.0
        brill_spread = 0.0
        if len(all_mel_rms_db) >= 12:
            a_r = np.asarray(all_mel_rms_db)
            a_b = np.asarray(all_mel_brill_db)
            if np.std(a_r) > 1e-4 and np.std(a_b) > 1e-4:
                brill_corr = float(np.corrcoef(a_r, a_b)[0, 1])
            brill_spread = float(np.percentile(a_b, 90) - np.percentile(a_b, 10))
        l_timbre_dyn = max(0.0, 0.72 - brill_corr) * 20.0 + max(0.0, 2.8 - brill_spread) * 3.0

        # Strongly reward real heroic messa di voce swell & brass-bell bloom
        mean_swell_rms = float(np.mean(swell_rms_list)) if swell_rms_list else 0.0
        mean_swell_brill = float(np.mean(swell_brill_list)) if swell_brill_list else 0.0
        l_swell = band_loss(mean_swell_rms, 1.8, 3.4, 6.5) + band_loss(mean_swell_brill, 0.6, 2.6, 5.0)

        vib_early = float(np.mean(vib_early_std_list)) if vib_early_std_list else 0.0
        vib_late = float(np.mean(vib_late_std_list)) if vib_late_std_list else 0.0
        vib_env = float(np.mean(vib_env_mod_list)) if vib_env_mod_list else 0.0
        l_vib = (
            max(0.0, vib_early - 5.0) * 1.5
            + band_loss(vib_late, 8.5, 15.0, 0.55)
            + band_loss(vib_env, 0.045, 0.115, 160.0)
        )

        med_tongue = float(np.median(tongue_dips_db)) if tongue_dips_db else 0.0
        p10_tongue = float(np.percentile(tongue_dips_db, 10)) if tongue_dips_db else 0.0
        mean_ps_err = float(np.mean(pitch_settle_errs)) if pitch_settle_errs else 0.0
        l_tongue = (
            band_loss(med_tongue, 14.0, 24.0, 0.65)
            + band_loss(p10_tongue, 10.5, 20.0, 1.15)
            + (mean_ps_err * 35.0) ** 2
        )

        mean_flut = float(np.mean(flutter_mod_list)) if flutter_mod_list else 0.0
        l_flut = band_loss(mean_flut, 0.20, 0.36, 150.0)

        total = (
            l_click + l_clip + sub_pen + l_pitch + gap_pen + l_harsh
            + l_dyn + l_echo + l_timbre_dyn + l_swell + l_vib + l_tongue + l_flut
        )
        info = {
            "loss": round(total, 3),
            "dry_pk": round(peak, 4),
            "max_d2": round(max_d2, 4),
            "pitch_med": round(med_pitch_err, 2),
            "dyn_dB": round(dyn_contrast, 2),
            "echo_dB": round(echo_contrast, 2),
            "brill_r": round(brill_corr, 3),
            "brill_sp": round(brill_spread, 2),
            "swell_dB": round(mean_swell_rms, 2),
            "swell_br": round(mean_swell_brill, 2),
            "vib_e": round(vib_early, 1),
            "vib_l": round(vib_late, 1),
            "vib_env": round(vib_env, 3),
            "tongue_med": round(med_tongue, 2),
            "tongue_p10": round(p10_tongue, 2),
            "ps_err": round(mean_ps_err, 3),
            "flut": round(mean_flut, 3),
            "sub_pen": round(sub_pen, 2),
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
                f"[eval {eval_cnt[0]:4d} | {time.time()-t0:5.1f}s] NEW BEST={loss:6.3f} | "
                f"dyn={info['dyn_dB']:.2f}dB echo={info['echo_dB']:.2f}dB "
                f"brill_r={info['brill_r']:.2f} swell={info['swell_dB']:.2f}dB({info['swell_br']:+.2f}) "
                f"vib={info['vib_e']:.1f}->{info['vib_l']:.1f}c({info['vib_env']:.3f}) "
                f"ton={info['tongue_p10']:.1f}/{info['tongue_med']:.1f}dB ps={info['ps_err']:.3f} flut={info['flut']:.3f} "
                f"d2={info['max_d2']:.4f} p={info['pitch_med']:.1f}c sub={info['sub_pen']:.2f}",
                flush=True,
            )
        return loss

    u0 = encode_u(INIT_VALS)
    print("Evaluating Round-4 warm-start baseline...", flush=True)
    obj(u0)

    print("Running 40-dim Round-4 Expressive CMA-ES HL optimization...", flush=True)
    cma_es_optimize(
        obj,
        x0=u0,
        sigma0=0.14,
        n_gens=16,
        pop_size=12,
        seed=2031,
    )
    pipe.close()

    print("\n=== ROUND-4 EXPRESSIVE HL COMPLETE ===")
    print(f"Best loss: {best_loss[0]:.4f}")
    print(f"Best metrics: {json.dumps(best_info[0], indent=2)}")
    print(f"Saved to {OUT_JSON}")


if __name__ == "__main__":
    main()
