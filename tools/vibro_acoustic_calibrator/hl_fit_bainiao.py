#!/usr/bin/env python3
"""
Whole-Piece Heuristic Learning (CMA-ES) for 《百鸟朝凤》 Suona Performance.

Optimizes 28 coupled parameters across:
  - Engine inter-note transition & damping dynamics (5 dims)
  - Multi-register breath support & organic breath granularity (8 dims)
  - Inter-note finger-tongue co-articulation & playing techniques (10 dims)
  - Vibrato, crying bend & flutter-tongue expressiveness (5 dims)

Evaluated directly across ALL 79 notes and 78 transitions of 《百鸟朝凤》 (24.8 s)
for zero clicks/pops, fundamental pitch lock, zero subharmonic buzz, even piercing
register power, crisp authentic tonguing articulation, and organic breath vitality.
"""

from __future__ import annotations

import json
import math
import re
import struct
import subprocess
import time
from pathlib import Path
from typing import List, Tuple

import numpy as np

from calibrator import cma_es_optimize

FS = 48000
BIN_PATH = Path("/tmp/yeban_target/release/examples/suona_bainiao_hl_eval")
SCORE_SRC = Path("crates/yeban-dsp/examples/suona_bainiao_hl_eval.rs")
OUT_JSON = Path("/tmp/bainiao_hl_best.json")

NAMES = [
    # 0..4: Engine transition dynamics
    "pm_atk_alpha",
    "pm_rel_alpha",
    "f0_legato_alpha",
    "trans_damp_coeff",
    "trans_zeta_coeff",
    # 5..12: Breath granularity & register support
    "breath_low",
    "breath_mid",
    "breath_high",
    "atk_s_fast",
    "atk_push_amp",
    "atk_push_s",
    "micro_breath_amp",
    "sustain_arch_amp",
    # 13..22: Inter-note transitions & playing techniques
    "tongue_dip_scale",
    "tongue_s_frac",
    "tongue_asym",
    "finger_lead_ms",
    "pre_dip_s",
    "pre_dip_depth",
    "scoop_scale",
    "scoop_s_scale",
    "rel_s_scale",
    "grace_breath_scale",
    # 23..27: Vibrato, flutter, bend
    "vib_rate_hz",
    "vib_pm_scale",
    "vib_cents",
    "flutter_scale",
    "bend_scale",
]

BOUNDS = [
    # 0..4
    (0.004, 0.018),    # pm_atk_alpha
    (0.0025, 0.014),   # pm_rel_alpha
    (0.0030, 0.013),   # f0_legato_alpha
    (0.08, 0.48),      # trans_damp_coeff
    (0.08, 0.48),      # trans_zeta_coeff
    # 5..12
    (0.66, 0.74),      # breath_low
    (0.66, 0.74),      # breath_mid
    (0.66, 0.75),      # breath_high
    (0.016, 0.042),    # atk_s_fast
    (0.005, 0.065),    # atk_push_amp
    (0.030, 0.090),    # atk_push_s
    (0.006, 0.038),    # micro_breath_amp
    (0.008, 0.052),    # sustain_arch_amp
    # 13..22
    (0.50, 1.50),      # tongue_dip_scale
    (0.10, 0.28),      # tongue_s_frac
    (0.25, 0.68),      # tongue_asym
    (-8.0, 12.0),      # finger_lead_ms
    (0.004, 0.022),    # pre_dip_s
    (0.02, 0.16),      # pre_dip_depth
    (0.45, 1.35),      # scoop_scale
    (0.55, 1.50),      # scoop_s_scale
    (0.70, 1.70),      # rel_s_scale
    (0.88, 1.06),      # grace_breath_scale
    # 23..27
    (5.2, 6.8),        # vib_rate_hz
    (0.45, 1.45),      # vib_pm_scale
    (8.0, 20.0),       # vib_cents
    (0.55, 1.40),      # flutter_scale
    (0.60, 1.35),      # bend_scale
]

INIT_VALS = [
    0.010, 0.0055, 0.0065, 0.26, 0.28,
    0.705, 0.705, 0.710, 0.024, 0.035, 0.050, 0.018, 0.028,
    1.00, 0.18, 0.38, 2.0, 0.010, 0.07, 0.90, 1.00, 1.10, 0.98,
    6.0, 0.95, 14.0, 1.00, 1.00,
]


def parse_score() -> List[Tuple[float, float, float, float, bool]]:
    """Returns list of (midi, dur_s, tongue_dip, gap_after_s, is_grace)."""
    txt = SCORE_SRC.read_text()
    q, e, s = 0.44, 0.22, 0.11
    events = []
    in_loop2 = False
    loop_buf = []
    for ln in txt.splitlines():
        st = ln.strip()
        if "for _ in 0..2" in st:
            in_loop2 = True
            loop_buf = []
            continue
        if in_loop2 and st == "}":
            events.extend(loop_buf)
            events.extend(loop_buf)
            in_loop2 = False
            continue
        m_new = re.search(r"NoteEvent::new\(([^)]+)\)", st)
        m_fast = re.search(r"NoteEvent::fast\(([^)]+)\)", st)
        m_grace = re.search(r"NoteEvent::grace\(([^)]+)\)", st)
        ev = None
        if m_new:
            a = [eval(x.strip(), {"q": q, "e": e, "s": s}) for x in m_new.group(1).split(",")]
            ev = (a[0], a[1], a[5], a[9], False)
        elif m_fast:
            a = [eval(x.strip(), {"q": q, "e": e, "s": s}) for x in m_fast.group(1).split(",")]
            ev = (a[0], a[1], a[2], 0.0, False)
        elif m_grace:
            a = [eval(x.strip(), {"q": q, "e": e, "s": s}) for x in m_grace.group(1).split(",")]
            ev = (a[0], a[1], 0.0, 0.0, True)
        if ev:
            if in_loop2:
                loop_buf.append(ev)
            else:
                events.append(ev)
    return events


def encode_u(vals: List[float]) -> np.ndarray:
    return np.array([
        np.clip((v - lo) / (hi - lo), 0.02, 0.98)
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

    def run(self, params: List[float]) -> np.ndarray:
        assert self.proc.stdin is not None and self.proc.stdout is not None
        self.proc.stdin.write(np.asarray(params, dtype="<f4").tobytes())
        self.proc.stdin.flush()
        n = struct.unpack("<I", self._read_exact(4))[0]
        raw = self._read_exact(n * 4)
        return np.frombuffer(raw, dtype="<f4").astype(np.float64)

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


def main():
    events = parse_score()
    print(f"Parsed {len(events)} notes from 《百鸟朝凤》 score.")

    # Precompute sample indices for every note and gap
    note_spans = []
    t = 0.0
    for idx, (midi, dur, tdip, gap, is_grace) in enumerate(events):
        i0 = int(round(t * FS))
        i1 = int(round((t + dur) * FS))
        g1 = int(round((t + dur + gap) * FS))
        f0 = 440.0 * (2.0 ** ((midi - 69.0) / 12.0))
        note_spans.append((idx, midi, f0, dur, tdip, gap, is_grace, i0, i1, g1))
        t += dur + gap

    # Precompute FFT windows
    win_short = np.hanning(2048)
    freqs_short = np.fft.rfftfreq(2048, 1.0 / FS)
    win_long = np.hanning(4096)
    freqs_long = np.fft.rfftfreq(4096, 1.0 / FS)

    pipe = PipeEval()
    t0 = time.time()
    best_loss = [1e9]
    best_params = [INIT_VALS[:]]
    eval_cnt = [0]

    def evaluate_piece(x: np.ndarray):
        if len(x) < int(20.0 * FS) or not np.all(np.isfinite(x)):
            return 1000.0, {}
        peak = float(np.max(np.abs(x)))
        if peak < 1e-4:
            return 1000.0, {}
        # Normalize to 0.88 peak just like final WAV
        x = x * (0.88 / peak)

        # 1. Whole-piece click/pop smoothness via 2nd finite difference
        d2 = np.abs(x[2:] - 2.0 * x[1:-1] + x[:-2])
        max_d2 = float(np.max(d2))
        n_spikes_10 = int(np.sum(d2 > 0.10))
        n_spikes_14 = int(np.sum(d2 > 0.14))
        l_click = (
            max(0.0, max_d2 - 0.085) * 35.0
            + 0.08 * n_spikes_10
            + 0.45 * n_spikes_14
        )

        # 2. Per-note harmonic purity (subharmonics + H1/H2/H3 lock), register evenness, piercing core, sustain stability
        note_rms_list = []
        note_sc_list = []
        note_pierce_list = []
        sub_pen = 0.0
        overblow_pen = 0.0
        tail_drop_pen = 0.0
        grain_pen = 0.0
        art_pen = 0.0
        gap_pen = 0.0
        worst_sub = -100.0

        prev_gap = 1.0
        for idx, midi, f0, dur, tdip, gap, is_grace, i0, i1, g1 in note_spans:
            if i1 > len(x):
                break
            seg = x[i0:i1]
            ln = len(seg)
            if ln < 800:
                prev_gap = gap
                continue

            # Steady core [28%..78%]
            m0 = int(0.28 * ln)
            m1 = int(0.78 * ln)
            core = seg[m0:m1]
            rms_core = math.sqrt(float(np.mean(core * core)) + 1e-12)
            rms_db = 20.0 * math.log10(rms_core + 1e-6)

            if not is_grace:
                note_rms_list.append(rms_db)

                # Spectral check (use 4096 for dur >= 0.16s, 2048 for shorter notes)
                if len(core) >= 2048:
                    nfft = 4096 if len(core) >= 4096 else 2048
                    w = win_long if nfft == 4096 else win_short
                    fr = freqs_long if nfft == 4096 else freqs_short
                    st_off = (len(core) - nfft) // 2
                    p = np.abs(np.fft.rfft(core[st_off : st_off + nfft] * w)) ** 2 + 1e-18
                    tot = float(np.sum(p))
                    sc = float(np.sum(fr * p) / tot)
                    pierce = float(np.sum(p[(fr >= 1800.0) & (fr <= 5000.0)]) / tot)
                    note_sc_list.append(sc)
                    note_pierce_list.append(pierce)

                    def pk_db(fc: float) -> float:
                        m = (fr >= fc * 0.94) & (fr <= fc * 1.06)
                        return 10.0 * math.log10(float(np.max(p[m])) + 1e-18) if np.any(m) else -100.0

                    hs = [pk_db(k * f0) for k in range(1, 6)]
                    ref = max(hs)
                    h_rel = [h - ref for h in hs]
                    subs = [pk_db((k + 0.5) * f0) - ref for k in range(3)]
                    s_max = max(subs)
                    if s_max > worst_sub:
                        worst_sub = s_max
                    # Penalize any subharmonic above -32 dB (especially -12..-24 dB buzz!)
                    if s_max > -32.0:
                        sub_pen += (s_max + 32.0) ** 1.35 * 0.12
                    # Penalize missing fundamental/H2/H3
                    if h_rel[0] < -30.0:
                        overblow_pen += (-30.0 - h_rel[0]) * 0.25
                    if h_rel[1] < -26.0:
                        overblow_pen += (-26.0 - h_rel[1]) * 0.20

                # Sustained note checks (dur >= 0.45s): no dying tail + organic breath granularity
                if dur >= 0.45 and ln >= int(0.45 * FS):
                    q2 = seg[int(0.22 * ln) : int(0.45 * ln)]
                    q4 = seg[int(0.62 * ln) : int(0.84 * ln)]
                    r2 = 20.0 * math.log10(math.sqrt(float(np.mean(q2 * q2))) + 1e-6)
                    r4 = 20.0 * math.log10(math.sqrt(float(np.mean(q4 * q4))) + 1e-6)
                    if r4 < r2 - 1.2:
                        tail_drop_pen += (r2 - 1.2 - r4) * 1.2
                    # Micro-dynamic breath granularity (15ms frames across middle 60%)
                    hop_g = int(0.015 * FS)
                    sub_s = seg[int(0.18 * ln) : int(0.80 * ln)]
                    nf = (len(sub_s) - hop_g) // hop_g
                    if nf >= 8:
                        f_db = np.array([
                            20.0 * math.log10(math.sqrt(float(np.mean(sub_s[k * hop_g : (k + 1) * hop_g] ** 2))) + 1e-6)
                            for k in range(nf)
                        ])
                        sd = float(np.std(f_db))
                        # Target organic breath micro-variation std in [0.45, 1.55] dB
                        if sd < 0.45:
                            grain_pen += (0.45 - sd) * 3.0
                        elif sd > 1.65:
                            grain_pen += (sd - 1.65) * 2.5

            # 3. Inter-note articulation check (boundary dip depth for tongued vs slurred)
            if prev_gap <= 0.0 and i0 >= 600 and i0 + 1200 < len(x):
                # Measure minimum 10ms RMS around boundary [-12ms, +25ms]
                b0 = i0 - int(0.012 * FS)
                b1 = i0 + int(0.025 * FS)
                w10 = int(0.010 * FS)
                min_b_db = 0.0
                for k in range(b0, b1 - w10, 120):
                    r_b = 20.0 * math.log10(math.sqrt(float(np.mean(x[k : k + w10] ** 2))) + 1e-6)
                    if r_b < min_b_db:
                        min_b_db = r_b
                dip_db = max(0.0, rms_db - min_b_db)
                if tdip >= 0.10 and not is_grace:
                    # Tongued note: want crisp, clear 2.8..7.5 dB articulation dip (not blurred <2 dB, not choked >10 dB)
                    if dip_db < 2.8:
                        art_pen += (2.8 - dip_db) * 0.22
                    elif dip_db > 8.5:
                        art_pen += (dip_db - 8.5) * 0.28
                elif is_grace:
                    # Grace note: smooth connection, avoid deep choke
                    if dip_db > 5.0:
                        art_pen += (dip_db - 5.0) * 0.35

            # 4. Gap silence cleanliness (last 40% of gaps >= 0.12s should be quiet < -38 dB)
            if gap >= 0.12 and g1 <= len(x):
                g_seg = x[i1 + int(0.55 * (g1 - i1)) : g1]
                if len(g_seg) > 200:
                    g_db = 20.0 * math.log10(math.sqrt(float(np.mean(g_seg * g_seg))) + 1e-6)
                    if g_db > -38.0:
                        gap_pen += (g_db + 38.0) * 0.4

            prev_gap = gap

        # Register evenness & piercing copper-bell brilliance
        rms_arr = np.asarray(note_rms_list)
        rms_spread = float(np.percentile(rms_arr, 90) - np.percentile(rms_arr, 10))
        rms_min_gap = float(np.median(rms_arr) - np.min(rms_arr))
        l_even = max(0.0, rms_spread - 2.0) * 1.8 + max(0.0, rms_min_gap - 2.8) * 1.4

        sc_med = float(np.median(note_sc_list)) if note_sc_list else 0.0
        pierce_med = float(np.median(note_pierce_list)) if note_pierce_list else 0.0
        # Target piercing copper-bell core: 1.8-5.0 kHz >= 0.56, SC around 2150..2550 Hz
        l_timbre = max(0.0, 0.56 - pierce_med) * 35.0 + max(0.0, 2120.0 - sc_med) / 250.0 + max(0.0, sc_med - 2650.0) / 300.0

        total = (
            l_click
            + sub_pen
            + overblow_pen
            + tail_drop_pen
            + grain_pen
            + art_pen
            + gap_pen
            + l_even
            + l_timbre
        )
        info = {
            "max_d2": max_d2,
            "sp10": n_spikes_10,
            "w_sub": worst_sub,
            "sub_p": sub_pen,
            "art_p": art_pen,
            "gr_p": grain_pen,
            "ev_p": l_even,
            "sc": sc_med,
            "pierce": pierce_med,
        }
        return total, info

    def loss_fn(u: np.ndarray) -> float:
        eval_cnt[0] += 1
        params = decode_u(u)
        audio = pipe.run(params)
        loss, info = evaluate_piece(audio)
        if loss < best_loss[0]:
            best_loss[0] = loss
            best_params[0] = params
            print(
                f"  [eval {eval_cnt[0]:3d}, {time.time()-t0:5.1f}s] BEST={loss:6.3f} "
                f"(d2={info.get('max_d2',0):.4f} sp10={info.get('sp10',0):2d} "
                f"wSub={info.get('w_sub',0):5.1f}dB subP={info.get('sub_p',0):.2f} "
                f"artP={info.get('art_p',0):.2f} grP={info.get('gr_p',0):.2f} "
                f"evP={info.get('ev_p',0):.2f} SC={info.get('sc',0):.0f}Hz P={info.get('pierce',0)*100:.1f}%)",
                flush=True,
            )
        return loss

    u0 = encode_u(INIT_VALS)
    print("Running 28-dim Whole-Piece CMA-ES HL optimization on 《百鸟朝凤》...", flush=True)
    # Evaluate baseline first
    loss_fn(u0)
    cma_es_optimize(
        loss_fn,
        u0,
        sigma0=0.22,
        n_gens=22,
        pop_size=12,
        seed=2026,
    )
    pipe.close()

    res = {
        "best_loss": float(best_loss[0]),
        "params": {k: round(v, 6) for k, v in zip(NAMES, best_params[0])},
    }
    OUT_JSON.write_text(json.dumps(res, indent=2, ensure_ascii=False))
    print(f"\nDONE! Saved {OUT_JSON} (best_loss={best_loss[0]:.4f})")
    print(json.dumps(res["params"], indent=2))


if __name__ == "__main__":
    main()
