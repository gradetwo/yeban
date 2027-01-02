#!/usr/bin/env python3
"""Yeban DSP Shift-Left Acoustic QA Gate.

Scans 48 kHz mono audition WAVs (preferably dry) for defects that coarse
macro-metrics miss:
  1. Peak / Clipping / DC offset
  2. Subharmonic / period-doubling energy (0.5*f0, 1.5*f0 vs f0)
  3. Harmonic-to-Noise Ratio (HNR) on steady voiced frames
  4. Crest factor on steady frames (detects soft-clipping squaring)
  5. 20 ms short-window transition continuity (choke dips & sudden max_dx jumps)
"""

import sys
import wave
import numpy as np


def load_wav_mono(path: str):
    with wave.open(path, "rb") as wf:
        ch = wf.getnchannels()
        sr = wf.getframerate()
        sw = wf.getsampwidth()
        n = wf.getnframes()
        raw = wf.readframes(n)
    if sw == 2:
        x = np.frombuffer(raw, dtype=np.int16).astype(np.float64) / 32768.0
    elif sw == 4:
        x = np.frombuffer(raw, dtype=np.int32).astype(np.float64) / 2147483648.0
    else:
        raise ValueError(f"Unsupported sample width {sw}")
    if ch > 1:
        x = x.reshape(-1, ch).mean(axis=1)
    return sr, x


def estimate_f0_hnr(frame: np.ndarray, sr: int, fmin: float = 170.0, fmax: float = 1200.0):
    w = frame - np.mean(frame)
    energy = float(np.dot(w, w))
    if energy < 1e-10:
        return 0.0, 0.0
    n = len(w)
    fft_n = 1 << (2 * n - 1).bit_length()
    spec = np.fft.rfft(w, n=fft_n)
    acf = np.fft.irfft(spec * np.conj(spec), n=fft_n)[:n]
    # Unbiased normalization so finite frame length doesn't cap HNR at ~11 dB
    counts = np.arange(n, 0, -1, dtype=np.float64)
    acf_unbiased = (acf / counts) / (acf[0] / n + 1e-12)
    lag_min = max(1, int(sr / fmax))
    lag_max = min(n // 2, int(sr / fmin))
    if lag_max <= lag_min:
        return 0.0, 0.0
    seg = acf_unbiased[lag_min:lag_max]
    rel_idx = int(np.argmax(seg))
    lag = lag_min + rel_idx
    # Exact normalized correlation at chosen lag
    a, b = w[:-lag], w[lag:]
    r = float(np.clip(np.dot(a, b) / (np.sqrt(np.dot(a, a) * np.dot(b, b)) + 1e-12), 0.0, 0.999999))
    if 1 <= lag < n - 1:
        y0, y1, y2 = acf_unbiased[lag - 1], acf_unbiased[lag], acf_unbiased[lag + 1]
        denom = (y0 - 2 * y1 + y2)
        delta = 0.5 * (y0 - y2) / denom if abs(denom) > 1e-12 else 0.0
        lag_refined = lag + np.clip(delta, -0.5, 0.5)
    else:
        lag_refined = float(lag)
    f0 = sr / lag_refined
    hnr_db = 10.0 * np.log10(max(r, 1e-6) / max(1.0 - r, 1e-6))
    return f0, hnr_db


def subharmonic_db(frame: np.ndarray, sr: int, f0: float):
    if f0 < 150.0:
        return -99.0
    n = len(frame)
    win = np.hanning(n)
    fft_n = max(8192, 1 << ((n - 1).bit_length() + 1))
    mag = np.abs(np.fft.rfft((frame - np.mean(frame)) * win, n=fft_n))
    freqs = np.fft.rfftfreq(fft_n, 1.0 / sr)

    def band_peak(target_hz: float, rel_bw: float = 0.045):
        lo = target_hz * (1.0 - rel_bw)
        hi = target_hz * (1.0 + rel_bw)
        mask = (freqs >= lo) & (freqs <= hi)
        if not np.any(mask):
            return 1e-12
        return float(np.max(mag[mask]))

    p_f0 = band_peak(f0)
    p_2f0 = band_peak(2.0 * f0)
    ref = max(p_f0, p_2f0, 1e-9)
    p_half = band_peak(0.5 * f0)
    p_15 = band_peak(1.5 * f0)
    sub = max(p_half, p_15)
    return 20.0 * np.log10(max(sub, 1e-12) / ref)


def analyze_file(path: str):
    sr, x = load_wav_mono(path)
    dur = len(x) / sr
    peak = float(np.max(np.abs(x)))
    dc = float(np.abs(np.mean(x)))
    pinned = int(np.sum(np.abs(x) >= 0.945))

    # 20 ms window, 10 ms hop for envelope & discontinuity scan
    win20 = int(0.020 * sr)
    hop10 = int(0.010 * sr)
    n_frames = max(0, (len(x) - win20) // hop10 + 1)
    rms_arr = np.zeros(n_frames)
    dx_arr = np.zeros(n_frames)
    times = np.zeros(n_frames)
    for i in range(n_frames):
        s = i * hop10
        seg = x[s : s + win20]
        rms_arr[i] = float(np.sqrt(np.mean(seg * seg) + 1e-14))
        dx_arr[i] = float(np.max(np.abs(np.diff(seg))))
        times[i] = (s + win20 * 0.5) / sr

    active_thresh = max(0.04 * np.max(rms_arr), 0.008)
    active = rms_arr > active_thresh

    # 50 ms steady voiced frames for HNR, Subharmonics, Crest
    win50 = int(0.050 * sr)
    hop25 = int(0.025 * sr)
    hnrs = []
    subs = []
    crests = []
    sub_events = []
    hnr_events = []
    crest_events = []

    for s in range(0, len(x) - win50, hop25):
        seg = x[s : s + win50]
        r = float(np.sqrt(np.mean(seg * seg) + 1e-14))
        if r < active_thresh * 1.5:
            continue
        # Skip rapid attack/release edges
        r_prev = float(np.sqrt(np.mean(x[max(0, s - hop25) : max(win50, s - hop25 + win50)] ** 2) + 1e-14))
        r_next = float(np.sqrt(np.mean(x[min(len(x) - win50, s + hop25) : min(len(x), s + hop25 + win50)] ** 2) + 1e-14))
        if abs(20.0 * np.log10((r + 1e-9) / (r_prev + 1e-9))) > 3.0:
            continue
        if abs(20.0 * np.log10((r_next + 1e-9) / (r + 1e-9))) > 3.0:
            continue

        t = (s + win50 * 0.5) / sr
        f0, hnr = estimate_f0_hnr(seg, sr)
        if f0 <= 0.0:
            continue
        sub = subharmonic_db(seg, sr, f0)
        cr = float(np.max(np.abs(seg)) / (r + 1e-12))

        hnrs.append(hnr)
        subs.append(sub)
        crests.append(cr)
        if sub > -28.0:
            sub_events.append((t, f0, sub))
        if hnr < 16.0:
            hnr_events.append((t, f0, hnr))
        if cr < 2.5:
            crest_events.append((t, cr))

    # Detect short choke holes (20-60ms RMS dip > 2.8 dB inside sustained active regions)
    choke_holes = []
    for i in range(4, n_frames - 4):
        if not (active[i - 3] and active[i - 2] and active[i + 2] and active[i + 3]):
            continue
        ref_rms = min(np.mean(rms_arr[i - 4 : i - 1]), np.mean(rms_arr[i + 2 : i + 5]))
        if ref_rms < active_thresh * 1.5:
            continue
        dip_db = 20.0 * np.log10((rms_arr[i] + 1e-9) / (ref_rms + 1e-9))
        if dip_db < -2.8:
            choke_holes.append((times[i], dip_db))

    # Detect sudden max_dx jumps > 2.2x inside steady active regions
    dx_jumps = []
    for i in range(3, n_frames - 3):
        if not (active[i - 2] and active[i - 1] and active[i] and active[i + 1]):
            continue
        prev_dx = float(np.median(dx_arr[i - 3 : i]))
        if prev_dx > 1e-4 and rms_arr[i - 1] > active_thresh * 1.5:
            ratio = dx_arr[i] / prev_dx
            if ratio > 2.2:
                dx_jumps.append((times[i], ratio))

    med_hnr = float(np.median(hnrs)) if hnrs else 0.0
    p10_hnr = float(np.percentile(hnrs, 10)) if hnrs else 0.0
    max_sub = float(np.max(subs)) if subs else -99.0
    p95_sub = float(np.percentile(subs, 95)) if subs else -99.0
    p10_crest = float(np.percentile(crests, 10)) if crests else 0.0
    med_crest = float(np.median(crests)) if crests else 0.0

    checks = [
        ("Peak < 0.945 & Pin=0", peak < 0.945 and pinned == 0, f"peak={peak:.3f}, pin={pinned}, dc={dc:.4f}"),
        ("Subharmonic p95 < -30 dB", p95_sub < -30.0, f"p95={p95_sub:.1f} dB, max={max_sub:.1f} dB, hits={len(sub_events)}"),
        ("HNR median >= 18 dB", med_hnr >= 18.0 and p10_hnr >= 14.0, f"med={med_hnr:.1f} dB, p10={p10_hnr:.1f} dB, hits={len(hnr_events)}"),
        ("Crest p10 >= 2.55", p10_crest >= 2.55, f"med={med_crest:.2f}, p10={p10_crest:.2f}, hits={len(crest_events)}"),
        ("No 20ms choke holes (<-2.8 dB)", len(choke_holes) == 0, f"holes={len(choke_holes)}"),
        ("No sudden max_dx jumps (>2.2x)", len(dx_jumps) == 0, f"jumps={len(dx_jumps)}"),
    ]

    print(f"=== QA GATE: {path} (dur={dur:.2f}s, frames={len(hnrs)}) ===")
    all_ok = True
    for name, ok, detail in checks:
        tag = "PASS" if ok else "FAIL"
        if not ok:
            all_ok = False
        print(f"  [{tag}] {name:32s} | {detail}")
    if sub_events:
        print("  -> Subharmonic spikes:", [(round(t, 2), round(f, 1), round(s, 1)) for t, f, s in sub_events[:5]])
    if hnr_events:
        print("  -> Low HNR frames:", [(round(t, 2), round(f, 1), round(h, 1)) for t, f, h in hnr_events[:5]])
    if choke_holes:
        print("  -> Choke holes:", [(round(t, 2), round(d, 2)) for t, d in choke_holes[:5]])
    if dx_jumps:
        print("  -> max_dx jumps:", [(round(t, 2), round(r, 2)) for t, r in dx_jumps[:5]])
    return all_ok


def main():
    if len(sys.argv) < 2:
        print("Usage: dsp_qa_gate.py <wav1> [wav2 ...]")
        sys.exit(2)
    ok_all = True
    for p in sys.argv[1:]:
        if not analyze_file(p):
            ok_all = False
    sys.exit(0 if ok_all else 1)


if __name__ == "__main__":
    main()
