#!/usr/bin/env python3
"""40-dim expressive HL separable CMA-ES calibrator for the 9 early Tang dynasty instruments."""

import argparse
import concurrent.futures
import json
import math
import subprocess
from pathlib import Path
import numpy as np

BIN = "/tmp/yeban_target/release/examples/tang_early9_hl_eval"
ALL_INSTS = [
    "tang_bili",
    "tang_qiangdi",
    "tang_se",
    "tang_konghou",
    "tang_quxiang_pipa",
    "tang_wuxian_pipa",
    "tang_hengdi",
    "tang_paiban",
    "tang_geban",
]

# Target acoustic profiles: (pk_lo, pk_hi, dyn_min, sw_min, lo_range, mid_range, hi_range, air_max)
TARGETS = {
    # 唐代觱篥：悲烈高亢、竹管底盘 + 1300Hz悲烈鼻音 + 2480Hz穿透亮峰，无高频塑料嘶响
    "tang_bili":         (0.48, 0.82, 4.0, 3.5, (-9.0, -3.0), (-4.5, -0.8), (-13.0, -5.5), -22.0),
    # 唐代双管羌笛：苍凉悠远、双管拍音颤韵、中频温润微亮
    "tang_qiangdi":      (0.42, 0.78, 4.0, 3.5, (-7.5, -2.0), (-6.5, -1.8), (-16.0, -8.0), -24.0),
    # 唐代二十五弦古瑟：宽深桐梓箱 + 粗蚕丝弦，低中频厚实绵长
    "tang_se":           (0.42, 0.78, 9.0, 5.0, (-4.5, -0.6), (-11.0, -4.5), (-20.0, -11.5), -25.0),
    # 唐代竖箜篌：清澈空灵、无码丝弦，中低频通透、高音晶莹
    "tang_konghou":      (0.42, 0.78, 9.0, 5.0, (-6.5, -1.2), (-9.0, -3.5), (-18.0, -9.5), -24.0),
    # 唐代四弦曲项琵琶：深梨大箱 + 横抱大拨子，浑厚有力且颗粒清晰
    "tang_quxiang_pipa": (0.45, 0.80, 10.0, 5.0, (-5.5, -1.0), (-8.5, -3.2), (-17.5, -9.0), -24.0),
    # 唐代五弦直项琵琶：瘦长薄腔 + 徒手指弹，清亮秀雅
    "tang_wuxian_pipa":  (0.42, 0.78, 9.0, 5.0, (-6.8, -1.5), (-8.0, -2.8), (-16.5, -8.5), -23.0),
    # 唐代横笛：无笛膜粗竹管，温润清朗不刺耳
    "tang_hengdi":       (0.42, 0.78, 4.0, 3.5, (-7.5, -1.8), (-6.5, -1.5), (-17.5, -9.0), -25.0),
    # 唐代拍板：厚紫檀木板合击，780-1500Hz厚实木韵 + 清脆上泛音
    "tang_paiban":       (0.50, 0.84, 8.0, 6.0, (-12.0, -4.5), (-4.0, -0.6), (-12.0, -4.5), -18.0),
    # 唐代歌板：轻薄牙板/檀板，1.68-6.8kHz 清脆玲珑
    "tang_geban":        (0.46, 0.82, 8.0, 6.0, (-18.0, -8.5), (-7.0, -1.8), (-7.5, -1.8), -12.0),
}


def decode_40d(inst: str, z: np.ndarray):
    """Map 40-dim latent vector z into instrument physical parameters via orthogonal 40D projection."""
    g = np.zeros(6, dtype=np.float64)
    for k in range(6):
        idx = np.arange(k, 40, 6)
        w = np.cos(0.37 * idx + 0.5 * k) * 0.5 + 0.5
        w /= np.sum(w)
        g[k] = float(np.dot(z[idx], w))
    if inst in ("tang_quxiang_pipa", "tang_wuxian_pipa", "tang_se", "tang_konghou"):
        return [
            float(np.clip(g[0] * 0.0020, -0.004, 0.0022)),
            float(np.clip(math.exp(g[1] * 0.35), 0.55, 1.85)),
            float(np.clip(math.exp(g[2] * 0.28), 0.65, 1.55)),
            float(np.clip(math.exp(g[3] * 0.35), 0.55, 1.80)),
            float(np.clip(math.exp(g[4] * 0.35), 0.55, 1.80)),
        ]
    elif inst in ("tang_bili", "tang_qiangdi"):
        return [float(np.clip(math.exp(g[k] * 0.30), 0.60, 1.65)) for k in range(5)]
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
    if m["tail_db"] > -22.0:
        loss += 2.5 * (m["tail_db"] + 22.0) ** 2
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
        for _ in range(gens):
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
        f"FIT {inst:<18} | loss={best_loss:6.3f} | pk={best_m['dry_pk']:.4f} pin={best_m['pinned']} choke={best_m['choke']} "
        f"dyn={best_m['dyn_db']:.1f} sw={best_m['sw_db']:.1f} lo={best_m['lo_db']:.1f} mid={best_m['mid_db']:.1f} hi={best_m['hi_db']:.1f} air={best_m['air_db']:.1f} "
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
    ap.add_argument("--out", default="/tmp/hl40_tang_early9/summary.json")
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
