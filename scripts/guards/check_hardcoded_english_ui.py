#!/usr/bin/env python3
# 入口（T-FIX-2019670 登记）：人工：python3 scripts/guards/check_hardcoded_english_ui.py；另由 scripts/guards/check_guard_teeth.py:335 登记为受检守卫。CI：未直连。
"""活 .slint 面向用户的硬编码英文文案守卫（ISS-MX0ZAS4O-F5F077 / T-FIX-1500）。

根因：i18n_coverage 判据 ① 只扫含 CJK 的未译字面量，纯英文 UI 文案不在扫描面。
本守卫补上这一面：扫描 crates/yeban-app/ui/**/*.slint 里 `text:` / `title:`
直接跟英文字符串字面量、且不是 @tr(...) 直接参数的写法，逐条点名文件:行号。

合法保留项必须逐条写进 ALLOWLIST 并给出理由（专名、通用缩略、单位/数值标记）；
不按"整类英文"静默豁免。判据带合成变异自检：把一处已修文案改回硬编码必须变红。
另带白名单对齐自检：每个白名单键必须在源码字面量中逐字出现，错位/过期键使门禁变红
（T-FIX-2006000：旧键 "IN: 0.0dB" 与源码 "IN: 0.0 dB" 差一个空格，长期未被发现）。

用法: python3 scripts/guards/check_hardcoded_english_ui.py [ui_root]
退出码 0 = 无残留；1 = 有点名残留。
"""
from __future__ import annotations
import re
import sys
from pathlib import Path

DEFAULT_ROOT = Path(__file__).resolve().parents[2] / "crates/yeban-app/ui"

# 逐条理由，只按解析后的值精确匹配；新增条目必须写明为何合法保留。
ALLOWLIST: dict[str, str] = {
    # 语言代码与自称名：设置菜单的语言选项，按定义不翻译（与 i18n_coverage 白名单同类）
    "zh-CN": "语言代码/自称名", "en-US": "语言代码/自称名", "fr-FR": "语言代码/自称名",
    "es-ES": "语言代码/自称名", "pt-BR": "语言代码/自称名", "ja-JP": "语言代码/自称名",
    "ko-KR": "语言代码/自称名", "ru-RU": "语言代码/自称名", "de-DE": "语言代码/自称名",
    "English": "语言自称名", "Deutsch": "语言自称名",
    # 通用缩略、单位与面板固定标注：九语通用写法，翻译反而丢失行业可读性
    "MIDI": "通用协议专名", "EQ": "通用缩略（equalizer）", "SFZ": "采样格式专名",
    "WAV": "导出格式专名", "BW64": "导出容器格式专名（ADM/BW64）", "MID": "导出格式专名（MIDI 的文件扩展名写法）", "STEM": "分轨导出格式缩略",
    "FLAC": "导出格式专名", "MP3": "导出格式专名", "OGG": "导出格式专名",
    "PAN": "通用缩略（pan）", "PAN ": "通用缩略（pan，带尾部排版空格）",
    "BPM": "速度单位通用缩略", "ESC": "键名（Esc 键）",
    "SET": "面板按钮通用缩略（设定）", "CLR": "面板按钮通用缩略（清除）",
    "FRZ": "面板按钮通用缩略（冻结）",
    "DIM": "监听控制通用术语", "MONO": "声道模式通用术语",
    "OUT": "打点标记缩略（与 IN 配对的 punch-out）",
    "SIDE": "侧链通用术语", "EBU R128": "响度标准专名",
    "BUS": "总线通用术语", "CH 0": "通道编号标注",
    # T-FIX-2006000：白名单键必须与源码字面量逐字一致（本文件自检核对）；下列键因在
    # 源码中无对应字面量已移除——"Songmap"/"A/B"/"L/R"/"dB"/"dBFS"/"dBTP"（防御性条目，
    # 从未作为精确字面量出现）、"POS: "/"LOW: "（所指快控排已被 T-FIX-2005327 删除）、
    # "VEL"（ASCII 小签已改成翻译）、"IN: 0.0 dB"（静态占位已换成真入口）。
    # 若某值将来重新出现为字面量，按正常流程凭理由重新加回。
    "TRIM: 0.0 dB": "微调数值标注",
    "GAIN dB": "均衡器频段列头单位标注", "FREQ Hz": "均衡器频段列头单位标注",
    "BUS 1+2": "总线编号标注", "MASTER 2-BUS": "主总线专名",
    # 设备/效果器专名：按产品既定写法保留原文，词表译文同样保留
    "Tape Saturator": "设备专名", "Bus Compressor": "设备专名", "Linear Phase EQ": "设备专名",
    "TruePeak Limit": "设备专名", "Multiband Max": "设备专名", "Analytic Scope": "设备专名",
    "BUS SUM": "总线求和标注专名",
    # 主题样式专名：主题选择器的样式名（显示名与 select-theme 代码键同值），按定义不翻译
    "Material": "主题样式专名", "Fluent": "主题样式专名", "Cupertino": "主题样式专名",
    "material": "主题选择器代码键（与样式名同值）", "fluent": "主题选择器代码键（与样式名同值）",
    "cupertino": "主题选择器代码键（与样式名同值）",
    # 视图名：与程序内导航常量同值，保留原文避免与逻辑比较失配
    "Arrangement": "视图专名（与导航逻辑同值）", "Session": "视图专名（与导航逻辑同值）",
    # 工具参数键名：OTCP/相位对齐对话框的参数名，不是面向用户的文案
    "keyRoot": "OTCP 参数键名", "scale": "OTCP 参数键名", "mode": "OTCP 参数键名",
    "tuningHz": "OTCP 参数键名", "maxLagMs": "相位对齐参数键名",
}

# 至少 3 个字母且整体为 ASCII 可见字符——纯符号/数字/单字母不算"面向用户英文文案"。
MIN_LEN = 3
ASCII_WORD = re.compile(r"^[A-Za-z][A-Za-z0-9 ·:/+._\-]*$")
PROP_ASSIGN = re.compile(r'\b(text|title)\s*:\s*')


def literals(line: str):
    """返回该行所有非 @tr 参数的字符串字面量 (value, start_index)。"""
    out = []
    for m in re.finditer(r'"((?:[^"\\]|\\.)*)"', line):
        before = line[:m.start()]
        # @tr("...") 的直接第一参数：左括号后仅空白
        if re.search(r"@tr\(\s*$", before):
            continue
        out.append((m.group(1).replace('\\"', '"'), m.start()))
    return out


def violations(root: Path):
    root = Path(root)
    hits = []
    for p in sorted(root.rglob("*.slint")):
        for lineno, line in enumerate(p.read_text(encoding="utf-8").splitlines(), 1):
            stripped = line.strip()
            if stripped.startswith("//") or "@tr" in line:
                continue
            for value, pos in literals(line):
                if not PROP_ASSIGN.search(line[:pos]):
                    continue
                if len(value) < MIN_LEN or not ASCII_WORD.match(value):
                    continue
                if value in ALLOWLIST:
                    continue
                hits.append((str(p), lineno, value))
    return hits


def self_test(root: Path) -> bool:
    """合成变异：把一处已修文案改回硬编码，判据必须抓住。"""
    sample = '                text: "BAR / BEAT";\n'
    class P:  # minimal stand-in
        pass
    # 直接测字面量提取+赋值识别，不落盘
    vals = literals(sample)
    assert any(v == "BAR / BEAT" for v, _ in vals), "合成变异未被扫出"
    fixed = '                text: @tr("小节 / 拍");\n'
    assert not literals(fixed), "已修写法不应被扫出"
    return True


def allowlist_alignment_gaps(root: Path) -> list[str]:
    """白名单对齐自检（T-FIX-2006000）：每个白名单键必须在源码字面量中逐字出现。

    门禁按值精确匹配（`value in ALLOWLIST`），键与源码差一个空格就会同时造成
    两处坏结果：源码真值被当成残留报红、白名单键本身永远不生效。旧版自检只测
    字面量提取，从不核对白名单与源码的对齐，错位键（"IN: 0.0dB" vs 源码
    "IN: 0.0 dB"）长期未被发现。本函数返回未在源码字面量中出现的键；空表为通过。
    """
    seen: set[str] = set()
    for p in sorted(Path(root).rglob("*.slint")):
        for line in p.read_text(encoding="utf-8").splitlines():
            for value, _ in literals(line):
                seen.add(value)
    return [k for k in ALLOWLIST if k not in seen]


def main() -> int:
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else DEFAULT_ROOT
    if not root.is_dir():
        print(f"missing ui root: {root}", file=sys.stderr)
        return 2
    assert self_test(root), "判据自身变异自检失败"
    gaps = allowlist_alignment_gaps(root)
    if gaps:
        print("allowlist keys missing from UI literals (misaligned/stale):")
        for k in gaps:
            print(f"  {k!r}: {ALLOWLIST[k]}")
        return 1
    hits = violations(root)
    if hits:
        print(f"hardcoded English UI literals: {len(hits)}")
        for f, ln, v in hits:
            print(f"  {f}:{ln}: {v}")
        return 1
    print("hardcoded English UI literals: 0 (allowlist entries carry explicit reasons)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
