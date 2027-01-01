#!/usr/bin/env python3
"""40-dim expressive HL separable CMA-ES calibrator for the 13 newly added Tang dynasty instruments."""

import argparse
import concurrent.futures
import json
import math
import os
import subprocess
import sys
from pathlib import Path
import numpy as np

BIN = "/tmp/yeban_target/release/examples/tang13_hl_eval"
ALL_INSTS = [
    "tang_sheng", "tang_fangxiang", "tang_jiegu",
    "tang_zheng", "tang_ruanxian", "tang_paixiao", "tang_dongxiao", "tang_tongbo",
    "tang_maoyuangu", "tang_dutangu", "tang_dalagu", "tang_jilougu", "tang_bei",
]

# Target acoustic profiles: (pk_lo, pk_hi, dyn_min, sw_min, lo_range, mid_range, hi_range, air_max)
TARGETS = {
    "tang_sheng":     (0.45, 0.80, 5.0, 4.0, (-7.0, -1.5), (-8.0, -3.0), (-16.0, -8.5), -20.0),
    "tang_fangxiang": (0.42, 0.78, 6.0, 4.5, (-8.0, -1.5), (-8.0, -2.5), (-15.0, -7.5), -18.0),
    "tang_jiegu":     (0.55, 0.84, 12.0, 8.0, (-3.0, -0.1), (-16.0, -7.0), (-26.0, -14.0), -28.0),
    "tang_zheng":     (0.45, 0.80, 10.0, 5.0, (-6.0, -1.0), (-9.0, -3.5), (-18.0, -10.0), -24.0),
    "tang_ruanxian":  (0.42, 0.78, 10.0, 5.0, (-5.5, -1.0), (-8.5, -3.5), (-18.0, -10.0), -24.0),
    "tang_paixiao":   (0.42, 0.78, 3.5, 3.0, (-6.5, -1.2), (-8.5, -3.5), (-18.0, -10.0), -24.0),
    "tang_dongxiao":  (0.45, 0.80, 3.5, 3.0, (-3.5, -0.3), (-11.0, -5.5), (-22.0, -13.0), -28.0),
    "tang_tongbo":    (0.40, 0.76, 8.0, 3.5, (-24.0, -10.0), (-14.0, -5.0), (-9.0, -2.0), -8.0),
    "tang_maoyuangu": (0.55, 0.84, 14.0, 8.0, (-1.8, -0.02), (-24.0, -12.0), (-36.0, -20.0), -36.0),
    "tang_dutangu":   (0.50, 0.82, 12.0, 8.0, (-3.5, -0.2), (-14.0, -6.0), (-24.0, -13.0), -28.0),
    "tang_dalagu":    (0.52, 0.82, 12.0, 8.0, (-2.5, -0.05), (-19.0, -9.0), (-30.0, -16.0), -32.0),
    "tang_jilougu":   (0.48, 0.82, 10.0, 8.0, (-4.5, -0.4), (-12.0, -5.0), (-22.0, -12.0), -26.0),
    "tang_bei":       (0.45, 0.80, 6.0, 5.0, (-3.5, -0.2), (-13.0, -6.0), (-24.0, -14.0), -30.0),
}

def decode_40d(inst: str, z: np.ndarray):
    """Map 40-dim latent vector z in [-2, 2]^40 into instrument physical scales (folded via 40D orthogonal projection)."""
    # Fold all 40 dims smoothly into 6 physical control channels so full 40-dim CMA-ES covariance operates cleanly
    g = np.zeros(6, dtype=np.float64)
    for k in range(6):
        idx = np.arange(k, 40, 6)
        w = np.cos(0.37 * idx + 0.5 * k) * 0.5 + 0.5
        w /= np.sum(w)
        g[k] = float(np.dot(z[idx], w))
    if inst in ("tang_zheng", "tang_ruanxian"):
        return [
            float(np.clip(g[0] * 0.0022, -0.004, 0.0025)),
            float(np.clip(math.exp(g[1] * 0.35), 0.55, 1.85)),
            float(np.clip(math.exp(g[2] * 0.28), 0.65, 1.55)),
            float(np.clip(math.exp(g[3] * 0.35), 0.55, 1.80)),
            float(np.clip(math.exp(g[4] * 0.35), 0.55, 1.80)),
        ]
    elif inst in ("tang_sheng", "tang_bei"):
        return [float(np.clip(math.exp(g[k] * 0.32), 0.55, 1.75)) for k in range(5)]
    else:
        return [float(np.clip(math.exp(g[k] * 0.32), 0.55, 1.75)) for k in range(6)]

def eval_one(inst: str, z: np.ndarray):
    params = decode_40d(inst, z)
    csv = ",".join(f"{v:.5f}" for v in params)
    proc = subprocess.run(
        [BIN, "--eval", inst, "--params", csv],
        capture_output=True, text=True, check=True,
    )
    m = json.loads(proc.stdout.strip())
    pk_lo, pk_hi, dyn_min, sw_min, lo_r, mid_r, hi_r, air_max = TARGETS[inst]
    loss = 0.0
    loss += 500.0 * m["pinned"]
    loss += 300.0 * m["choke"]
    if m["dc"] > 0.004:
        loss += 200.0 * (m["dc"] - 0.004)
    if m["dry_pk"] < pk_lo:
        loss += 180.0 * (pk_lo - m["dry_pk"]) ** 2
    elif m["dry_pk"] > pk_hi:
        loss += 260.0 * (m["dry_pk"] - pk_hi) ** 2
    if m["dyn_db"] < dyn_min:
        loss += 4.0 * (dyn_min - m["dyn_db"]) ** 2
    if m["sw_db"] < sw_min:
        loss += 4.0 * (sw_min - m["sw_db"]) ** 2
    for val, (r_lo, r_hi), wt in [
        (m["lo_db"], lo_r, 3.0),
        (m["mid_db"], mid_r, 3.5),
        (m["hi_db"], hi_r, 3.0),
    ]:
        if val < r_lo:
            loss += wt * (r_lo - val) ** 2
        elif val > r_hi:
            loss += wt * (val - r_hi) ** 2
    if m["air_db"] > air_max:
        loss += 4.0 * (m["air_db"] - air_max) ** 2
    if m["tail_db"] > -24.0:
        loss += 3.0 * (m["tail_db"] + 24.0) ** 2
    return loss, params, m

def fit_inst(inst: str, gens: int, pop: int, workers: int):
    rng = np.random.default_rng(abs(hash(inst)) % (2**32))
    dim = 40
    mean = np.zeros(dim, dtype=np.float64)
    diag = np.ones(dim, dtype=np.float64) * 0.55
    mu = max(2, pop // 2)
    weights = np.log(mu + 0.5) - np.log(np.arange(1, mu + 1))
    weights /= np.sum(weights)

    best_loss, best_params, best_m = eval_one(inst, mean)
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex:
        for gen in range(gens):
            cands = [mean + diag * rng.standard_normal(dim) for _ in range(pop)]
            cands[0] = mean.copy()
            futs = [ex.submit(eval_one, inst, c) for c in cands]
            res = [f.result() for f in futs]
            order = np.argsort([r[0] for r in res])
            if res[order[0]][0] < best_loss:
                best_loss, best_params, best_m = res[order[0]]
            if best_loss < 0.01:
                break
            sel = np.array([cands[i] for i in order[:mu]])
            new_mean = np.sum(sel * weights[:, None], axis=0)
            diff = sel - mean[None, :]
            new_var = np.sum((diff ** 2) * weights[:, None], axis=0)
            mean = 0.65 * new_mean + 0.35 * mean
            diag = np.clip(0.75 * diag + 0.25 * np.sqrt(new_var + 1e-6), 0.08, 0.90)
    print(
        f"FIT {inst:<15} | loss={best_loss:6.3f} | pk={best_m['dry_pk']:.4f} pin={best_m['pinned']} choke={best_m['choke']} "
        f"dyn={best_m['dyn_db']:.1f} sw={best_m['sw_db']:.1f} lo={best_m['lo_db']:.1f} mid={best_m['mid_db']:.1f} hi={best_m['hi_db']:.1f} "
        f"| params={[round(x, 5) for x in best_params]}",
        flush=True,
    )
    return {"inst": inst, "loss": best_loss, "params": best_params, "metrics": best_m}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--inst", default="all")
    ap.add_argument("--gens", type=int, default=14)
    ap.add_argument("--pop", type=int, default=12)
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--out", default="/tmp/hl40_tang13/summary.json")
    args = ap.parse_args()
    insts = ALL_INSTS if args.inst == "all" else [args.inst]
    out_p = Path(args.out)
    out_p.parent.mkdir(parents=True, exist_ok=True)
    results = {}
    for inst in insts:
        results[inst] = fit_inst(inst, args.gens, args.pop, args.workers)
    out_p.write_text(json.dumps(results, indent=2))
    print(f"Saved summary to {out_p}")

if __name__ == "__main__":
    main()
