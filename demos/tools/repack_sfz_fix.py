#!/usr/bin/env python3
"""T-FIX-575：把 demo 容器里悬空的 sampler 引用改绑到清单内的真实 SFZ。

只重写 `project.json` 这一条 entry，其余 entry（history.dag、assets/*）**原字节保留**。
脚本默认把修好的容器写到 `--out`（缺省 `demos-fixed/`），不覆盖原文件。
幂等：已经是目标路径时跳过；每条改绑都按 `(demo, trackId, old)` 精确匹配，
⛔ 不做子串替换，⛔ 不新造不存在的路径。

用法：
    python3 demos/tools/repack_sfz_fix.py --demos demos --out /tmp/demos-fixed
    python3 demos/tools/repack_sfz_fix.py --demos demos --in-place
    python3 demos/tools/repack_sfz_fix.py --demos demos --check   # 只校验映射是否都命中
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
EXTRAS = HERE.parents[1]

EMILY = "assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz"
ERHU = "assets/samples/aliexpress-erhu/Programs/02-erhu_long.sfz"
PIANO = "assets/samples/vsco2ce/UprightPiano.sfz"
BASS = "assets/samples/karoryfer-pastabass/linguine.sfz"
SNARE = "assets/samples/vsco2ce/GM-StylePerc.sfz"
KICK = "assets/samples/vsco2ce/GM-StylePerc.sfz"

# (容器相对路径, trackId, 原路径) -> 目标路径
REBINDS: dict[tuple[str, str, str], str] = {
    # 下一个路口
    (
        "下一个路口/下一个路口_女声.yeban",
        "2AWX9SBPG11Y1K35HTNRR22X34",
        "assets/samples/_suite/emily_basic.sfz",
    ): EMILY,
    (
        "下一个路口/下一个路口_女声.yeban",
        "2BBCMCKC409XAKZM6NWMEWB850",
        "assets/samples/_suite/emily_basic.sfz",
    ): EMILY,
    (
        "下一个路口/下一个路口_女声.yeban",
        "3BBGAFQWS3XB916PYA5W720B67",
        "samples/discord-gm-sitar/Discord GM/Melodic/001-Acoustic Grand Piano.sfz",
    ): PIANO,
    (
        "下一个路口/下一个路口_女声.yeban",
        "3QWS4PSCRQX581NRXEV268ZQY3",
        "samples/discord-gm-sitar/Discord GM/Melodic/034-Electric Bass (finger).sfz",
    ): BASS,
    (
        "下一个路口/下一个路口_女声.yeban",
        "7MZQ5KNX7XV51N6NJFH72XBHH3",
        "samples/_suite/erhu_nv.sfz",
    ): ERHU,
    # 回头路
    (
        "回头路/回头路_男声.yeban",
        "1E3TDNFYG6XPBXQ744ZREQMGX0",
        "samples/discord-gm-sitar/Discord GM/Drums/001-Standard Kit.sfz",
    ): SNARE,
    (
        "回头路/回头路_男声.yeban",
        "3VDC1RXJVQYP55T61MMA46V570",
        "samples/discord-gm-sitar/Discord GM/Drums/001-Standard Kit.sfz",
    ): KICK,
    (
        "回头路/回头路_男声.yeban",
        "2JES362Q19H7BMHMX5F902S8BD",
        "samples/discord-gm-sitar/Discord GM/Melodic/034-Electric Bass (finger).sfz",
    ): BASS,
    (
        "回头路/回头路_男声.yeban",
        "39V6KRX96PVHDH233MV9007WRD",
        "assets/samples/_suite/emily_basic.sfz",
    ): EMILY,
    (
        "回头路/回头路_男声.yeban",
        "3EWQAHQGDK9PCQMK5YMWS31Y1E",
        "assets/samples/_suite/emily_basic.sfz",
    ): EMILY,
    (
        "回头路/回头路_男声.yeban",
        "7TG55DRGRH7N1BQ8HYQ2F61W7A",
        "samples/discord-gm-sitar/Discord GM/Melodic/001-Acoustic Grand Piano.sfz",
    ): PIANO,
    # 那个午后
    (
        "那个午后/那个午后_男声.yeban",
        "0KDCR0MX26KQ77Y67BQ88Q5YY3",
        "samples/discord-gm-sitar/Discord GM/Melodic/001-Acoustic Grand Piano.sfz",
    ): PIANO,
    (
        "那个午后/那个午后_男声.yeban",
        "255374E0NZ5FEV4QNZQK23MHE5",
        "assets/samples/_suite/emily_basic.sfz",
    ): EMILY,
    (
        "那个午后/那个午后_男声.yeban",
        "2E1MC63ZC1JG36VSJQ6FCSQ2N1",
        "assets/samples/_suite/emily_basic.sfz",
    ): EMILY,
    (
        "那个午后/那个午后_男声.yeban",
        "4CDP308CA472C3PTY5RE29ARD6",
        "samples/_suite/erhu_nv.sfz",
    ): ERHU,
    (
        "那个午后/那个午后_男声.yeban",
        "5PB1JRT9YEMW1R8NMBF731AKQ9",
        "samples/discord-gm-sitar/Discord GM/Melodic/034-Electric Bass (finger).sfz",
    ): BASS,
}


def project_of(container: pathlib.Path) -> dict:
    with zipfile.ZipFile(container) as archive:
        return json.loads(archive.read("project.json").decode("utf-8"))


def tracks_of(project: dict) -> dict:
    tracks = project.get("tracks") or {}
    return tracks if isinstance(tracks, dict) else {str(i): t for i, t in enumerate(tracks)}


def apply_project(container: pathlib.Path, project: dict) -> tuple[dict, list[str], list[str]]:
    """返回 (新工程, 实际改绑的行, 未命中的映射行)。"""
    changed: list[str] = []
    missing: list[str] = []
    tracks = tracks_of(project)
    pending = {
        (track_id, old): new
        for (name, track_id, old), new in REBINDS.items()
        if name == container.as_posix()
    }
    for (track_id, old), new in sorted(pending.items()):
        track = tracks.get(track_id)
        if not isinstance(track, dict):
            missing.append(f"{container} | track={track_id} | 轨道不存在（映射未命中）")
            continue
        sampler = track.get("sampler")
        if not isinstance(sampler, dict):
            missing.append(f"{container} | track={track_id} | 没有 sampler（映射未命中）")
            continue
        current = str(sampler.get("path") or "")
        if current == new:
            continue
        if current != old:
            missing.append(
                f"{container} | track={track_id} | 期望旧路径 {old}，实际 {current}（映射未命中）"
            )
            continue
        sampler["path"] = new
        changed.append(
            f"{container} | track={track_id}（{track.get('name')}） | {old} -> {new}"
        )
    return project, changed, missing


def rewrite(container: pathlib.Path, project: dict, target: pathlib.Path) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    payload = json.dumps(project, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    with zipfile.ZipFile(container) as source, zipfile.ZipFile(
        target, "w", compression=zipfile.ZIP_STORED, allowZip64=True
    ) as sink:
        for info in source.infolist():
            data = payload if info.filename == "project.json" else source.read(info)
            sink.writestr(info, data)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--demos", default=str(EXTRAS / "demos"), help="原 demo 根目录")
    parser.add_argument("--out", default=str(EXTRAS / "demos-fixed"), help="修好后的输出根目录")
    parser.add_argument("--in-place", action="store_true", help="直接覆盖原容器（危险，默认禁止）")
    parser.add_argument("--check", action="store_true", help="只检查映射是否全部命中，不写文件")
    args = parser.parse_args(argv)

    root = pathlib.Path(args.demos)
    if not root.is_dir():
        print(f"目录不存在: {root}", file=sys.stderr)
        return 2
    out_root = root if args.in_place else pathlib.Path(args.out)

    containers = sorted(root.rglob("*.yeban"))
    if not containers:
        print(f"目录下没有 .yeban: {root}", file=sys.stderr)
        return 1

    total_changed = 0
    all_missing: list[str] = []
    for container in containers:
        relative = container.relative_to(root).as_posix()
        expected = {key for key in REBINDS if key[0] == relative}
        if not expected:
            continue
        project = project_of(container)
        project, changed, missing = apply_project(pathlib.Path(relative), project)
        total_changed += len(changed)
        all_missing.extend(missing)
        for line in changed:
            print(f"REBIND {line}")
        for line in missing:
            print(f"MISS {line}", file=sys.stderr)
        if not args.check and changed:
            target = out_root / relative
            rewrite(container, project, target)
            print(f"WROTE {target}")

    for line in all_missing:
        print(f"MISS {line}", file=sys.stderr)
    print(f"repack-sfz: changed={total_changed} missing={len(all_missing)}")
    if args.check and total_changed:
        print(f"NEEDS-REBIND {total_changed} 条（--check 只验证映射前提，不写文件）")
    return 1 if all_missing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
