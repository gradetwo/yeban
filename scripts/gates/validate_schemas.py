#!/usr/bin/env python3
"""JSON Schema 契约校验 (schemas/ 目录与 Rust 产出的样本对账)。

规范来源:
  - `schemas/*.json` 是机器校验契约 (MUST-GATE 体系的数据侧)
  - AGENTS.md §3 DoD 3: 需求规范 ID 闭环

做三件事:
  1. 每个 `schemas/*.json` 自身必须是合法的 JSON Schema (Draft 2020-12);
  2. `$id` 必须唯一 (重复的 $id 会让 $ref 解析到错误的文档);
  3. 若提供了 `--samples-dir`, 则把 Rust 侧产出的规范样本逐个对账 ——
     这是**跨实现交叉验证**: serde 写的字节与 Python jsonschema 读的契约必须一致。

样本命名约定 (前缀决定用哪份 schema):

    <prefix>.<name>.json          契约实例 —— 会拿去与 <prefix> 对应的 schema 对账
    <prefix>.<name>.meta.json     文档样本 —— 顶层是统计/清单/快照, **跳过**对账

⚠ 为什么需要 `.meta.`: 有些样本的价值是"把契约缺口机器可读地记下来"(例如错误码并集的缺项清单),
它**本来就不是**契约实例。用同一套 `oneOf` 根去校验它属于类型错误。
但 `.meta.` 必须配一条守卫: **每个前缀至少要有一份真实例**, 否则"全是 meta"意味着该契约
一份都没对账 —— 那是"判据跑起来了但什么都没检查"的假绿(见 docs/DEVELOPMENT_LEDGER.md)。
    project.<name>.json   -> schemas/project.schema.json
    ops.<name>.json       -> schemas/ops.schema.json
    mcp-tools.<name>.json -> schemas/mcp-tools.schema.json
    assets.<name>.json    -> schemas/assets.manifest.schema.json

用法:
    python3 scripts/gates/validate_schemas.py
    python3 scripts/gates/validate_schemas.py --samples-dir target/schema-samples
"""

from __future__ import annotations

import argparse
import hashlib
import pathlib
import json
import os
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]

#: 空文件的 SHA-256（e3b0c442...）。`size_bytes > 0` 却登记这个值 = 占位符漏进清单。
EMPTY_SHA256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
SCHEMAS = REPO / "schemas"


def resolve_samples_dir(raw: str) -> Path:
    """把 `--samples-dir` 解析成绝对路径。

    ⚠ **为什么不是直接 `REPO / raw`**：本仓的执行纪律（`AGENTS.md` §5.2）要求
    **共享 `CARGO_TARGET_DIR`**（私有 target 会重编 Slint），于是 Rust 侧导出的样本
    实际落在 `$CARGO_TARGET_DIR/schema-samples`，而**工作树里的 `target/` 可能根本
    不存在**。文档里那句

        python3 scripts/gates/validate_schemas.py --samples-dir target/schema-samples

    在工作树里因此会 exit=1：`样本目录不存在: <工作树>/target/schema-samples`。
    2026-10-25 三次实测撞上（`#311c`／`#334`／`#336` 各一次），每次都要临时改成
    绝对路径才能跑 —— 一条文档化的门禁命令在自己的纪律下跑不起来，是门禁的缺陷，
    不是使用者的错。

    ⇒ 相对路径的**首段是 `target`** 且 `CARGO_TARGET_DIR` 已设置时，把 `target`
    换成该环境变量；其余情况（含绝对路径、含首段不是 `target` 的相对路径）维持
    以仓库根为基准的老行为 ⇒ ⛔ 不改变任何既有调用方的语义。
    """
    path = Path(raw)
    if path.is_absolute():
        return path.resolve()
    target_env = os.environ.get("CARGO_TARGET_DIR")
    if target_env and path.parts[:1] == ("target",):
        return (Path(target_env) / Path(*path.parts[1:])).resolve()
    return (REPO / path).resolve()

SAMPLE_SCHEMA_MAP = {
    "project": "project.schema.json",
    "ops": "ops.schema.json",
    "mcp-tools": "mcp-tools.schema.json",
    "assets": "assets.manifest.schema.json",
}


def load_json(path: Path) -> object:
    with path.open(encoding="utf-8") as fh:
        return json.load(fh)


def rel(path: pathlib.Path) -> str:
    """相对仓库根的路径(报告里用; 绝对路径太长且会暴露本机目录结构)。"""
    try:
        return str(path.resolve().relative_to(REPO.resolve()))
    except ValueError:
        return str(path)


def verify_manifest_counts(manifest_path: Path, doc: dict, problems: list[str]) -> None:
    """复算清单的**派生计数**并与登记值对账（T-FIX-327：计数生成口径从文档搬进门禁）。

    为什么需要这一步: `assets/samples/manifest.json` 的 `counts` 与
    `instruments[].file_count/total_bytes` 是**生成器在上游 walk 时算出的派生值**,
    生成器原文只存在于 `docs/ledger/samples-attribution-notes.md` 的附录里 ——
    登记事实（`items[]`）后来被逐条修订（许可副本、SFZ 修复都会改 size_bytes）,
    派生值却没人重算, 于是漂移**不会让任何门禁变红**: 实测 `files_registered`
    登记 20594 而 `items[]` 实有 20593（karoryfer-big-rusty-drums 差 1 条）,
    另有三款乐器的 `total_bytes` 与 items 字节和不符。

    ⇒ 口径（与文档生成器同一套算术, 但**只用仓内事实复算**）:
      - `counts.files_registered` = `len(items)`; `bytes_registered` = items 的 size_bytes 和;
      - `counts.instruments_registered/excluded` = `len(instruments)/len(excluded)`;
      - `counts.files_excluded/bytes_excluded` = excluded 的 file_count/total_bytes 和;
      - `counts.files_upstream/bytes_upstream` = registered + excluded（用**复算后**的 registered）;
      - 每款 `instruments[].file_count/total_bytes` = 该乐器 items 的条数 / 字节和
        （按 `items[].instrument == instruments[].id` 归属）。
    只判带 `counts` 块的清单（目前只有 samples）; 声明了的键才判, 缺键不判。
    ⚠ `instruments[].fingerprint` **不在**复算范围: 它是按上游 walk 计算的来源指纹,
    与当前 items 复算不符的五款已在清单的 `counts_reconciled_note` 里登记为待办,
    ⛔ 不许在这里按 items 擅自重算冒充上游指纹。
    """
    counts = doc.get("counts")
    if not isinstance(counts, dict):
        return
    items = [i for i in doc.get("items", []) if isinstance(i, dict)]
    instruments = [i for i in doc.get("instruments", []) if isinstance(i, dict)]
    excluded = [e for e in doc.get("excluded", []) if isinstance(e, dict)]

    def size_of(entry: dict) -> int:
        size = entry.get("size_bytes")
        return size if isinstance(size, int) else 0

    def expect(key: str, actual: int) -> None:
        declared = counts.get(key)
        if isinstance(declared, int) and declared != actual:
            problems.append(
                f"{rel(manifest_path)}: counts.{key} 登记 {declared}, 按 items[]/excluded[] "
                f"复算 {actual} —— 计数是派生值, 必须与登记事实一致（生成口径见本函数）"
            )

    files_registered = len(items)
    bytes_registered = sum(size_of(i) for i in items)
    files_excluded = sum(
        e.get("file_count") if isinstance(e.get("file_count"), int) else 0 for e in excluded
    )
    bytes_excluded = sum(
        e.get("total_bytes") if isinstance(e.get("total_bytes"), int) else 0 for e in excluded
    )
    expect("files_registered", files_registered)
    expect("bytes_registered", bytes_registered)
    expect("instruments_registered", len(instruments))
    expect("instruments_excluded", len(excluded))
    expect("files_excluded", files_excluded)
    expect("bytes_excluded", bytes_excluded)
    expect("files_upstream", files_registered + files_excluded)
    expect("bytes_upstream", bytes_registered + bytes_excluded)

    per_instrument: dict[str, list[int]] = {}
    for item in items:
        slot = per_instrument.setdefault(item.get("instrument"), [0, 0])
        slot[0] += 1
        slot[1] += size_of(item)
    for inst in instruments:
        actual_files, actual_bytes = per_instrument.get(inst.get("id"), [0, 0])
        declared_files = inst.get("file_count")
        if isinstance(declared_files, int) and declared_files != actual_files:
            problems.append(
                f"{rel(manifest_path)}: instruments[{inst.get('id')}].file_count 登记 "
                f"{declared_files}, 按 items[] 复算 {actual_files} —— 派生值必须与登记事实一致"
            )
        declared_bytes = inst.get("total_bytes")
        if isinstance(declared_bytes, int) and declared_bytes != actual_bytes:
            problems.append(
                f"{rel(manifest_path)}: instruments[{inst.get('id')}].total_bytes 登记 "
                f"{declared_bytes}, 按 items[] 复算 {actual_bytes} —— 派生值必须与登记事实一致"
            )


#: Factory preset JSON 的必填字段（assets/presets/*.json 全量实测共有）。
PRESET_REQUIRED_FIELDS = (
    "format", "id", "name", "instrument", "instrument_sfz", "scope",
    "author", "version", "strip", "mix", "sends", "macros",
)


def verify_preset_manifest(manifest_path: Path, doc: dict, root_doc: object,
                           problems: list[str]) -> None:
    """校验工厂预设清单：只查许可/来源登记与预设本身，不做 SHA/字节对账。

    预设文件已在 Git 里，Git 本身有内容哈希；再手维护一份 SHA-256/字节数
    账本只是第二套账（此前 items/files 双表互相漂移正是它造出来的问题）。
    这里保留真正有价值的部分：许可表与根清单 allowed_licenses 对账，
    且每件预设 JSON 可解析、必填字段齐全。新增预设不需要登记任何账目。
    """
    allowed = None
    if isinstance(root_doc, dict):
        for entry in root_doc.get("sub_manifests", []):
            if isinstance(entry, dict) and entry.get("category") == "presets":
                allowed = entry.get("allowed_licenses")
    licenses = doc.get("licenses")
    if not isinstance(licenses, list) or not licenses:
        problems.append(f"{rel(manifest_path)}: licenses 为空 —— 许可与来源登记不能缺席")
        licenses = []
    for entry in licenses:
        if not isinstance(entry, dict):
            problems.append(f"{rel(manifest_path)}: licenses 条目不是对象: {entry!r}")
            continue
        licence = entry.get("license")
        if not licence:
            problems.append(f"{rel(manifest_path)}: licenses 条目没有声明许可")
        elif allowed is not None and licence not in allowed:
            problems.append(
                f"{rel(manifest_path)}: 许可 {licence!r} 不在根清单 allowed_licenses {allowed} 内"
            )
        for field in ("author", "source"):
            if not entry.get(field):
                problems.append(f"{rel(manifest_path)}: licenses 条目缺 {field} 登记")
        if entry.get("commercial_usable") is False:
            problems.append(f"{rel(manifest_path)}: licenses 条目标了 commercial_usable=false")
    preset_files = sorted(
        path for path in manifest_path.parent.glob("*.json")
        if path.name.lower() != "manifest.json"
    )
    if not preset_files:
        problems.append(f"{rel(manifest_path.parent)}: 没有任何预设 JSON")
    for path in preset_files:
        try:
            preset = load_json(path)
        except Exception as error:  # noqa: BLE001 - 报告并继续
            problems.append(f"{rel(path)}: 无法解析为 JSON: {error}")
            continue
        if not isinstance(preset, dict):
            problems.append(f"{rel(path)}: 预设顶层不是对象")
            continue
        missing = [f for f in PRESET_REQUIRED_FIELDS if f not in preset]
        if missing:
            problems.append(f"{rel(path)}: 预设缺必填字段 {missing}")
        for field in ("id", "name"):
            if field in preset and not (isinstance(preset[field], str) and preset[field]):
                problems.append(f"{rel(path)}: 预设 {field} 必须是非空字符串")
    print(f"[ok] {rel(manifest_path)}: {len(preset_files)} 件预设可解析且必填字段齐全, "
          f"许可登记 {len(licenses)} 条（无 SHA/字节账本）")


def verify_repo_asset_manifests(schemas: dict, problems: list[str]) -> None:
    """校验仓库里**自己的**资产清单, 并逐项重算 SHA-256 与磁盘字节对账（presets 除外, 见 verify_preset_manifest）。

    为什么需要这一步: `--samples-dir` 只校验 Rust 侧导出的样本, 而 `assets/**/manifest.json`
    是**仓库自带的**清单 —— 在此之前它们**从来没有被任何门禁读过**
    （`validate_schemas.py` 只把 `assets.manifest.schema.json` 当 schema 校验了语法）。
    于是"资产必须登记许可与 SHA-256"(AGENTS.md 红线 9)这条纪律**没有任何机械保护**:
    清单可以写错、可以漏项、可以指向不存在的文件, 而全部门禁依旧绿。

    这里做三件事:
    1. 用 `assets.manifest.schema.json` 校验清单**本身**的结构;
    2. **逐项重算 SHA-256 与 size_bytes**, 与磁盘上的真实字节比对 —— 这是"登记"与"事实"的对账;
    3. **复算派生计数**（[`verify_manifest_counts`]）—— `counts` 与每款乐器的
       file_count/total_bytes 必须与 `items[]` 当场复算一致（T-FIX-327）。
    """
    from jsonschema import Draft202012Validator

    schema = schemas.get("assets.manifest.schema.json")
    if schema is None:
        problems.append("缺少 assets.manifest.schema.json, 无法校验资产清单")
        return
    validator = Draft202012Validator(schema)
    manifests = sorted(
        path
        for path in (REPO / "assets").rglob("*.json")
        if path.name.lower() == "manifest.json" or path.name == "MANIFEST.json"
    )
    if not manifests:
        problems.append("assets/ 下没有任何清单文件 —— 红线 9 的'登记'没有载体")
        return
    # --- 未登记资产文件检查（红线 9 的机械形式）------------------------------------
    # 为什么要有这一条: "清单逐项对账"只能保证**登记了的**是对的, 它管不住**没登记的**文件 ——
    # 往 `assets/<category>/` 直接丢一个 wav/png 就能绕过"资产必须登记许可与 SHA-256"这条红线,
    # 而所有门禁依旧绿。这里按**根指针清单**声明过的分类逐个目录扫:
    #   目录里有非文档文件 ⇒ 必须有清单, 且每个文件都必须在清单的 items 里出现。
    root_doc = None
    root_file = REPO / "assets" / "manifest.json"
    if root_file.is_file():
        try:
            root_doc = load_json(root_file)
        except Exception:  # noqa: BLE001 - 根清单坏掉时上面已经报过, 这里不重复
            root_doc = None
    if isinstance(root_doc, dict):
        for entry in root_doc.get("sub_manifests", []):
            category = entry.get("category")
            if not category or category == "presets":
                # presets 不维护登记账本（见 verify_preset_manifest），无未登记扫描。
                continue
            category_dir = REPO / "assets" / category
            if not category_dir.is_dir():
                problems.append(f"根清单声明了资产分类 `{category}`, 但目录 assets/{category}/ 不存在")
                continue
            if category == "demo-covers":
                # 豁免表只说明"许可与出处另行登记"，完整性必须由 SHA256SUMS 兜住（T-FIX-2019762）。
                count = verify_demo_covers(category_dir, problems)
                print(f"[ok] assets/demo-covers/: {count} 张封面与 SHA256SUMS 双向一致")
                continue
            if category in EXEMPT_CATEGORIES:
                # 指针 + 豁免表同时存在时，豁免优先但必须响亮（T-FIX-2019719）。
                print(
                    f"[exempt] assets/{category}/: {len(asset_files(category_dir))} 个资产文件按豁免表放行 —— "
                    f"{EXEMPT_CATEGORIES[category]}"
                )
                continue
            files = sorted(
                path
                for path in category_dir.rglob("*")
                if path.is_file()
                and path.suffix.lower() not in {".md", ".json"}
                and not path.name.startswith(".")
            )
            if not files:
                continue
            declared = entry.get("manifest")
            manifest_file = REPO / declared if isinstance(declared, str) else None
            if manifest_file is None or not manifest_file.is_file():
                problems.append(
                    f"assets/{category}/ 下有 {len(files)} 个资产文件, 但根清单没有指向一份存在的清单 "
                    f"(声明的是 {declared!r}) —— 先建清单再放文件"
                )
                continue
            try:
                doc = load_json(manifest_file)
            except Exception as error:  # noqa: BLE001
                problems.append(f"{rel(manifest_file)}: 无法解析为 JSON: {error}")
                continue
            listed = {
                item.get("relative_path")
                for item in doc.get("items", [])
                if isinstance(item, dict)
            }
            for path in files:
                if rel(path) not in listed:
                    problems.append(
                        f"{rel(path)}: 资产文件**未登记**在 {rel(manifest_file)} 里 —— "
                        f"红线 9 要求每个二进制资产都有许可与 SHA-256 记录"
                    )
            # 汇总数若仍写在根清单里，必须与实测相等（T-FIX-2019719，审计 R1738-2 F1）：
            # brand 的 22/204770 就是这么过期的。现行口径是**根清单不写汇总数**，
            # 子清单 items 即真源；这里允许字段存在，但不允许它撒谎。
            declared_count = entry.get("files_count")
            declared_bytes = entry.get("files_total_bytes")
            if declared_count is not None and declared_count != len(files):
                problems.append(
                    f"根清单 {category} 的 files_count={declared_count} 与实测 {len(files)} 个资产文件不一致"
                    "（汇总数不允许过期；要么删掉该字段，要么按实测写）"
                )
            if declared_bytes is not None:
                actual_bytes = sum(path.stat().st_size for path in files)
                if declared_bytes != actual_bytes:
                    problems.append(
                        f"根清单 {category} 的 files_total_bytes={declared_bytes} 与实测 {actual_bytes} 字节不一致"
                    )

    # 根清单**没有**指向、也不在豁免表里的分类目录：资产文件同样会绕过红线 9。
    if isinstance(root_doc, dict):
        declared_categories = {
            entry.get("category") for entry in root_doc.get("sub_manifests", []) if entry.get("category")
        }
        assets_root = REPO / "assets"
        for category_dir in sorted(p for p in assets_root.iterdir() if p.is_dir()):
            category = category_dir.name
            if category in declared_categories:
                continue
            files = asset_files(category_dir)
            if category in EXEMPT_CATEGORIES:
                print(f"[exempt] assets/{category}/: {len(files)} 个资产文件按豁免表放行 —— {EXEMPT_CATEGORIES[category]}")
                continue
            if files:
                problems.append(
                    f"assets/{category}/ 有 {len(files)} 个资产文件，但根清单没有该分类的指针，"
                    "也不在 validate_schemas.py 的 EXEMPT_CATEGORIES 豁免表里 —— "
                    "要么补 sub_manifests 指针与逐项清单，要么在豁免表里点名并写理由"
                )

    for manifest_path in manifests:
        try:
            doc = load_json(manifest_path)
        except Exception as error:  # noqa: BLE001 - 报告并继续, 不因一个坏文件中断全部
            problems.append(f"{rel(manifest_path)}: 无法解析为 JSON: {error}")
            continue
        if "sub_manifests" in doc:
            # 根清单是**指针式**文档: 它自己不列条目, 而是指向各分类清单。
            # 但仍必须校验结构 + 确认被指向的清单真的存在(否则"登记"指向空气)。
            errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
            for err in errors[:5]:
                where = "/".join(str(p) for p in err.path) or "<根>"
                problems.append(f"{rel(manifest_path)}: 违反 assets.manifest.schema.json @ {where}: {err.message}")
            missing = [
                entry.get("manifest")
                for entry in doc.get("sub_manifests", [])
                if entry.get("manifest") and not (REPO / entry["manifest"]).is_file()
            ]
            for target in missing:
                problems.append(f"{rel(manifest_path)}: 指向不存在的子清单: {target}")
            pointer_count = len(doc.get("sub_manifests", []))
            if not missing:
                print(f"[ok] {rel(manifest_path)}: 指针式清单, {pointer_count} 个子清单均存在")
            continue
        if "category" not in doc:
            print(f"[skip] {rel(manifest_path)}: 无 category, 不作为清单校验")
            continue
        errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
        if errors:
            for err in errors[:5]:
                where = "/".join(str(p) for p in err.path) or "<根>"
                problems.append(f"{rel(manifest_path)}: 违反 assets.manifest.schema.json @ {where}: {err.message}")
            continue
        if doc.get("category") == "presets":
            verify_preset_manifest(manifest_path, doc, root_doc, problems)
            continue
        items = doc.get("items", [])
        if not items:
            problems.append(f"{rel(manifest_path)}: items 为空 —— 清单存在但没有登记任何资产")
            continue
        # ⚠ 许可白名单**必须被机械执行**（needs N2，2026-10-05）。
        # 实测过这个洞: 往 items[] 里塞一条结构合法的 `CC-BY-NC-SA`（**非商用**）条目,
        # `--repo-assets` 仍然 EXIT=0 —— 因为当时**全仓没有任何代码读 `license`/`allowed_licenses`**。
        # 红线 2 是"许可合规", 而一条只写在清单里、没人读的白名单等于没有。
        # ⇒ 口径: 用**子清单自己声明的** `licence_whitelist` 逐条判, 并要求它与根清单该 category
        #   的 `allowed_licenses` **一致或为其子集**（两处声明不能各说各话）。
        #
        # T-FIX-327 补漏: 此前只有**自带** `licence_whitelist` 的子清单才会被判 ——
        # screenshots / brand 两份清单没有这个键, 于是它们的条目许可**从未被判过**,
        # 尽管根清单给它们声明了 `allowed_licenses`（brand 甚至根本不在根清单里,
        # 已在本单补上指针）。⇒ 子清单没自带时, 以根清单该 category 的
        # `allowed_licenses` 为白名单判据; 两处都缺（如 models）才跳过。
        # ⚠ 不依赖作用域里的 `root_doc`（它只在处理根清单时被赋值, 子清单轮次可能是 None ——
        # 第一版就踩了这个坑）。这里**自己加载**根清单, 让校验与调用顺序无关。
        root_manifest = REPO / "assets" / "manifest.json"
        root_of_truth = root_doc
        if not isinstance(root_of_truth, dict) and root_manifest.is_file():
            try:
                root_of_truth = json.loads(root_manifest.read_text(encoding="utf-8"))
            except json.JSONDecodeError:
                root_of_truth = None
        root_lists = {
            entry.get("category"): entry.get("allowed_licenses")
            for entry in (root_of_truth or {}).get("sub_manifests", [])
        }
        root_allowed = root_lists.get(doc.get("category"))
        own_whitelist = doc.get("licence_whitelist")
        whitelist = own_whitelist if own_whitelist is not None else root_allowed
        if whitelist is not None:
            if own_whitelist is not None and root_allowed is not None:
                extra = sorted(set(own_whitelist) - set(root_allowed))
                if extra:
                    problems.append(
                        f"{rel(manifest_path)}: 子清单的 licence_whitelist 含根清单 "
                        f"allowed_licenses 之外的许可 {extra} —— 两处声明不一致"
                    )
            for item in items:
                licence = item.get("license") or item.get("licence")
                if licence is None:
                    problems.append(
                        f"{rel(manifest_path)}: 条目 {item.get('id')} 没有声明许可 —— "
                        "素材没有许可是不能用分发的"
                    )
                    continue
                if licence not in whitelist:
                    problems.append(
                        f"{rel(manifest_path)}: 条目 {item.get('id')} 的许可 {licence!r} "
                        f"不在白名单 {whitelist} 内（红线 2: 许可合规）"
                    )
                if item.get("commercial_usable") is False:
                    problems.append(
                        f"{rel(manifest_path)}: 条目 {item.get('id')} 标了 commercial_usable=false "
                        "却仍被登记为可分发素材"
                    )
        # T-FIX-2001991：模板清单里的 `.yeban` 工程是**可分发载体**，不能只靠
        # 模板正文的 note 承诺；每个 `.yeban` item 必须有非空 license。
        # 结构上 schema 已把 license 列为 required；这一条把"类别 x 扩展名"的
        # 契约也钉在现有 manifest 门禁里，未来新增模板时不会因清单重建而漏掉。
        if doc.get("category") == "templates":
            for item in items:
                relative_path = str(item.get("relative_path", ""))
                if relative_path.lower().endswith(".yeban") and not item.get("license"):
                    problems.append(
                        f"{rel(manifest_path)}: 模板条目 {item.get('id')} 是 .yeban 工程，"
                        "但未登记 license —— 模板许可必须随清单走，不能只写在正文 note 里"
                    )
        checked = 0
        optional_missing = 0
        for item in items:
            rel_path = item.get("relative_path", "")
            # 静态摘要纪律（T-FIX-33）：连**不随仓库分发**的 optional 条目也要有可核的预期摘要。
            # `size_bytes > 0` 与空文件哈希同时出现，说明占位符漏进了清单 —— 响亮失败，别等文件到场才发现。
            digest_text = item.get("sha256")
            if (
                not isinstance(digest_text, str)
                or len(digest_text) != 64
                or any(ch not in "0123456789abcdef" for ch in digest_text)
            ):
                problems.append(
                    f"{rel(manifest_path)}: 条目 {item.get('id')} 的 sha256 缺失或不是 64 位小写十六进制"
                )
                continue
            size = item.get("size_bytes")
            if isinstance(size, int) and size > 0 and digest_text == EMPTY_SHA256:
                problems.append(
                    f"{rel(manifest_path)}: 条目 {item.get('id')} 的 size_bytes={size} 却登记空文件哈希 "
                    f"({EMPTY_SHA256}) —— 预期摘要待补录，不能拿空文件占位"
                )
                continue
            # 路径口径 = **仓库根**相对(与根清单的 sub_manifests 一致), 见 schema 的 description。
            target = REPO / rel_path
            if not target.is_file():
                if item.get("optional") is True:
                    # optional=true = 官方仓库不随包分发(例如大权重), 登记义务仍已完成。
                    optional_missing += 1
                    continue
                problems.append(f"{rel(manifest_path)}: 条目 {item.get('id')} 指向不存在的文件: {rel_path}")
                continue
            # 先按磁盘原始字节比；仅当不等时才按 LF 归一重算一次 —— 这样
            # 仓库记账口径（原始字节）与 Windows autocrlf 检出（CRLF）都能对上，
            # 而"真改了一字节"两种口径都不符，照旧响亮红。
            digest = hashlib.sha256(target.read_bytes()).hexdigest()
            if digest != item.get("sha256"):
                digest = sha256_of_asset(target)
            if digest != item.get("sha256"):
                problems.append(
                    f"{rel(manifest_path)}: 条目 {item.get('id')} 的 SHA-256 与磁盘不符 "
                    f"(清单 {str(item.get('sha256'))[:12]}…, 实际 {digest[:12]}…) —— 文件被改过而清单没更新"
                )
                continue
            actual_size = target.stat().st_size
            if isinstance(size, int) and size != actual_size:
                # CRLF 检出会把每行多算一个字节；SHA 已经按 LF 归一确认过内容没变，
                # 这里按同一个柜子重算长度，避免行尾差异把 size 判据变成假红。
                normalised = target.read_bytes().replace(b"\r\n", b"\n")
                if len(normalised) == size:
                    actual_size = size
            if isinstance(size, int) and size != actual_size:
                problems.append(
                    f"{rel(manifest_path)}: 条目 {item.get('id')} 的 size_bytes 不符 "
                    f"(清单 {size}, 实际 {actual_size})"
                )
                continue
            checked += 1
        verify_manifest_counts(manifest_path, doc, problems)
        note = f"(另有 {optional_missing} 项 optional 资产未随仓库分发)" if optional_missing else ""
        print(f"[ok] {rel(manifest_path)}: {checked}/{len(items)} 条资产的 SHA-256 与磁盘一致{note}")


# 资产分类的**显式豁免表**（T-FIX-2019719，审计 R1738-2 F2）。
# 口径：assets/<dir>/ 若不是「逐项登记清单」模式，就必须在这里点名 + 写明理由与出处，
# 让 validate_schemas.py 打印一行 [exempt] 后放行 —— 既不静默跳过，也不逼着为派生美术
# 维护一份没有许可决策价值的 items 账本（presets 账本刚因维护负担被删，同一条教训）。
EXEMPT_CATEGORIES = {
    "demo-covers": (
        "官方 demo 预置封面：来源 gradetwo/yeban-extras 的 demos/<歌名>/<歌名>.png|jpg，"
        "本仓只等比缩放与再压缩，许可随夜半 GPLv3 包再分发；出处/处理/许可口径在 "
        "assets/demo-covers/README.md，文件名与 DEMOS 的 cover 字段一致。"
        "本表**只**说明为什么不进逐项清单：完整性不再靠豁免——"
        "verify_demo_covers 会按 SHA256SUMS 逐行复算并与目录双向对账（T-FIX-2019762）"
    ),
}


def sha256_of_asset(path):
    """资产字节的 sha256；文本资产先按 LF 归一。

    为什么不是裸 `read_bytes()`：Windows 检出 `core.autocrlf=true` 会把仓库里的
    LF 换成 CRLF，逐字节复算就整片假红（审计 R1737-7 实测 1481 条 SHA 不符全是
    CRLF 假阳性、按 git blob 复算 0 条）。这里把 CRLF 归一回 LF 再算——清单记的
    就是 LF 版本的摘要；真改一字节（内容变了）归一后仍然红。
    二进制按是否含 NUL 判定，图片/zip/权重一类不会被行尾替换误伤。
    """
    data = path.read_bytes()
    if b"\x00" not in data:
        data = data.replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()


def verify_demo_covers(category_dir, problems):
    """demo-covers 的账本校验（T-FIX-2019762）：SHA256SUMS 逐行复算 + 双向集合对账。

    此前该分类只在 EXEMPT_CATEGORIES 里放行并打印：替换封面不更新 SHA256SUMS、
    或多塞一张图都不会红。
    """
    sums = category_dir / "SHA256SUMS"
    if not sums.is_file():
        problems.append("assets/demo-covers/SHA256SUMS 缺失 —— 封面完整性没有账本")
        return 0
    declared = {}
    for lineno, line in enumerate(sums.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip():
            continue
        parts = line.split()
        if len(parts) != 2 or len(parts[0]) != 64:
            problems.append(
                f"assets/demo-covers/SHA256SUMS:{lineno}: 不是 `<64 hex>  <name>` 格式: {line!r}"
            )
            continue
        declared[parts[1].lstrip("*")] = parts[0].lower()
    present = {
        path.name
        for path in category_dir.iterdir()
        if path.is_file() and path.suffix.lower() in {".png", ".jpg", ".jpeg"}
    }
    for name in sorted(present - set(declared)):
        problems.append(f"assets/demo-covers/{name}: 目录里有但 SHA256SUMS 没登记")
    for name in sorted(set(declared) - present):
        problems.append(f"assets/demo-covers/{name}: SHA256SUMS 登记了但目录里没有")
    for name in sorted(present & set(declared)):
        digest = sha256_of_asset(category_dir / name)
        if digest != declared[name]:
            problems.append(
                f"assets/demo-covers/{name}: sha256 不符 "
                f"(清单 {declared[name][:12]}…, 实际 {digest[:12]}…) —— 封面被换过而账本没更新"
            )
    return len(present)


def asset_files(category_dir):
    """一个资产目录下的「资产文件」：排除文档与清单本体（.md/.json）与隐藏文件。"""
    return sorted(
        path
        for path in pathlib.Path(category_dir).rglob("*")
        if path.is_file()
        and path.suffix.lower() not in {".md", ".json"}
        and not path.name.startswith(".")
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="校验 schemas/ 与 Rust 产出的样本")
    parser.add_argument(
        "--repo-assets",
        action="store_true",
        help="校验 assets/**/manifest.json(结构 + 逐项 SHA-256/大小与磁盘对账; presets 只查许可登记与预设可解析/必填字段)",
    )
    parser.add_argument("--samples-dir", default=None, help="Rust 侧导出的样本目录")
    args = parser.parse_args()

    try:
        import jsonschema
        from jsonschema import Draft202012Validator
    except ImportError:
        print(
            "缺少 jsonschema 依赖。CI 上安装方式: pip install 'jsonschema>=4.24'\n"
            "本机: python3 -m pip install --user 'jsonschema>=4.24'",
            file=sys.stderr,
        )
        return 2

    schema_files = sorted(SCHEMAS.glob("*.json"))
    if not schema_files:
        print(f"未找到任何 schema: {SCHEMAS}", file=sys.stderr)
        return 1

    problems: list[str] = []
    ids: dict[str, str] = {}
    schemas: dict[str, dict] = {}

    for path in schema_files:
        try:
            doc = load_json(path)
        except json.JSONDecodeError as exc:
            problems.append(f"{path.name}: JSON 解析失败: {exc}")
            continue
        try:
            Draft202012Validator.check_schema(doc)
        except jsonschema.exceptions.SchemaError as exc:
            problems.append(f"{path.name}: 不是合法的 Draft 2020-12 schema: {exc.message}")
            continue
        schemas[path.name] = doc
        schema_id = doc.get("$id")
        if schema_id:
            if schema_id in ids:
                problems.append(f"{path.name}: $id `{schema_id}` 与 {ids[schema_id]} 重复")
            ids[schema_id] = path.name
        print(f"[ok] {path.name}: 合法 JSON Schema ({doc.get('title', '?')})")

    if args.repo_assets:
        verify_repo_asset_manifests(schemas, problems)

    if args.samples_dir:
        samples_dir = resolve_samples_dir(args.samples_dir)
        if not samples_dir.is_dir():
            problems.append(f"样本目录不存在: {samples_dir}")
        else:
            samples = sorted(samples_dir.rglob("*.json"))
            if not samples:
                problems.append(
                    f"样本目录为空: {samples_dir} —— Rust 侧应导出规范样本, 否则这条判据是空转"
                )
            meta_samples = [s for s in samples if ".meta." in s.name]
            real_samples = [s for s in samples if ".meta." not in s.name]
            for sample in meta_samples:
                print(f"[skip] {sample.name}: 文档样本(.meta.), 不对账 schema")
            # 守卫: 每个前缀都必须有真实例, 否则该契约无对账
            real_prefixes = {s.name.split(".", 1)[0] for s in real_samples}
            for prefix in sorted({s.name.split(".", 1)[0] for s in samples} - real_prefixes):
                problems.append(
                    f"前缀 `{prefix}` 只有 .meta. 文档样本, 没有任何真实例 —— "
                    "该契约等于没有对账(全是 meta 就是假绿)"
                )

            for sample in real_samples:
                prefix = sample.name.split(".", 1)[0]
                schema_name = SAMPLE_SCHEMA_MAP.get(prefix)
                if schema_name is None:
                    problems.append(f"{sample.name}: 文件名前缀 `{prefix}` 没有对应 schema 约定")
                    continue
                if schema_name not in schemas:
                    problems.append(f"{sample.name}: 需要 {schema_name}, 但它不存在或非法")
                    continue
                validator = Draft202012Validator(schemas[schema_name])
                errors = sorted(validator.iter_errors(load_json(sample)), key=lambda e: list(e.path))
                if errors:
                    for err in errors[:5]:
                        where = "/".join(str(p) for p in err.path) or "<根>"
                        problems.append(f"{sample.name}: 违反 {schema_name} @ {where}: {err.message}")
                else:
                    print(f"[ok] {sample.name}: 通过 {schema_name}")

    if problems:
        print("\n契约校验未通过:", file=sys.stderr)
        for p in problems:
            print(f"  - {p}", file=sys.stderr)
        return 1

    print(f"\n契约校验通过 ({len(schemas)} 份 schema)。")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
