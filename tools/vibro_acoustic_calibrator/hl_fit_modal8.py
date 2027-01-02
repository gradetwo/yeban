#!/usr/bin/env python3
"""40-dim expressive HL separable CMA-ES calibrator for the 7 newly coupled Western/Modal instruments."""

import argparse
import concurrent.futures
import json
import math
import re
import subprocess
from pathlib import Path
import numpy as np

BIN = "/tmp/yeban_target/release/examples/modal8_hl_eval"
ALL_INSTS = [
    "concert_grand",
    "nylon_guitar",
    "rosewood_marimba",
    "rhodes_tine",
    "chamber_cello",
    "bronze_bell",
    "concert_timpani",
]

DIM_MAP = {
    "concert_grand": 6,
    "nylon_guitar": 6,
    "rosewood_marimba": 6,
    "rhodes_tine": 6,
    "chamber_cello": 4,
    "bronze_bell": 6,
    "concert_timpani": 6,
}

LOSS_RE = re.compile(
    r"LOSS=([0-9.\-+eE]+)\s+pk=([0-9.]+)\s+pin=(\d+)\s+sw=([0-9.\-]+)\s+lo=([0-9.\-]+)\s+mid=([0-9.\-]+)\s+hi=([0-9.\-]+)\s+air=([0-9.\-]+)\s+tail=([0-9.\-]+)"
)


def decode_40d(inst: str, z: np.ndarray):
    """Fold 40-dim latent vector into instrument physical scale channels."""
    n_ch = DIM_MAP[inst]
    g = np.zeros(n_ch, dtype=np.float64)
    for k in range(n_ch):
        idx = np.arange(k, 40, n_ch)
        w = np.cos(0.37 * idx + 0.5 * k) * 0.5 + 0.5
        w /= np.sum(w)
        g[k] = float(np.dot(z[idx], w))
    return [float(np.clip(math.exp(g[k] * 0.36), 0.50, 2.10)) for k in range(n_ch)]


def eval_one(inst: str, z: np.ndarray):
    params = decode_40d(inst, z)
    csv = ",".join(f"{v:.5f}" for v in params)
    proc = subprocess.run(
        [BIN, "--eval", inst, csv],
        capture_output=True,
        text=True,
        check=True,
    )
    line = proc.stdout.strip()
    m = LOSS_RE.search(line)
    if not m:
        raise RuntimeError(f"Unparseable eval output for {inst}: {line}")
    loss = float(m.group(1))
    stats = {
        "loss": loss,
        "pk": float(m.group(2)),
        "pin": int(m.group(3)),
        "sw": float(m.group(4)),
        "lo": float(m.group(5)),
        "mid": float(m.group(6)),
        "hi": float(m.group(7)),
        "air": float(m.group(8)),
        "tail": float(m.group(9)),
    }
    return loss, params, stats


def fit_inst(inst: str, gens: int, pop: int, workers: int):
    rng = np.random.default_rng(abs(hash(inst)) % (2**32))
    dim = 40
    mean = np.zeros(dim, dtype=np.float64)
    diag = np.ones(dim, dtype=np.float64) * 0.65
    mu = max(2, pop // 2)
    weights = np.log(mu + 0.5) - np.log(np.arange(1, mu + 1))
    weights /= np.sum(weights)

    best_loss, best_params, best_st = eval_one(inst, mean)
    init_loss = best_loss
    with concurrent.futures.ThreadPoolExecutor(max_workers=workers) as ex:
        for _ in range(gens):
            cands = [mean + diag * rng.standard_normal(dim) for _ in range(pop)]
            cands[0] = mean.copy()
            futs = [ex.submit(eval_one, inst, c) for c in cands]
            res = [f.result() for f in futs]
            order = np.argsort([r[0] for r in res])
            if res[order[0]][0] < best_loss:
                best_loss, best_params, best_st = res[order[0]]
            if best_loss < 0.05:
                break
            sel = np.array([cands[i] for i in order[:mu]])
            new_mean = np.sum(sel * weights[:, None], axis=0)
            diff = sel - mean[None, :]
            new_var = np.sum(weights[:, None] * (diff * diff), axis=0)
            mean = new_mean
            diag = np.clip(0.75 * diag + 0.25 * np.sqrt(new_var + 1e-6), 0.05, 1.4)

    print(
        f"FIT {inst:17s} | loss {init_loss:6.3f} -> {best_loss:6.3f} | "
        f"pk={best_st['pk']:.4f} pin={best_st['pin']} sw={best_st['sw']:4.1f}dB "
        f"lo={best_st['lo']:5.1f} mid={best_st['mid']:5.1f} hi={best_st['hi']:5.1f} | "
        f"scales={[round(x, 4) for x in best_params]}",
        flush=True,
    )
    return {
        "inst": inst,
        "init_loss": init_loss,
        "best_loss": best_loss,
        "scales": best_params,
        "stats": best_st,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--inst", default="all")
    ap.add_argument("--gens", type=int, default=12)
    ap.add_argument("--pop", type=int, default=10)
    ap.add_argument("--workers", type=int, default=8)
    ap.add_argument("--out", default="/tmp/modal8_hl_fit.json")
    args = ap.parse_args()

    insts = ALL_INSTS if args.inst == "all" else [s.strip() for s in args.inst.split(",")]
    results = {}
    for inst in insts:
        results[inst] = fit_inst(inst, args.gens, args.pop, args.workers)
    Path(args.out).write_text(json.dumps(results, indent=2))
    print(f"Saved fit summary to {args.out}")


if __name__ == "__main__":
    main()
