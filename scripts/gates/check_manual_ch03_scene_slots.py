#!/usr/bin/env python3
# 入口（T-FIX-2019815 登记）：本机 rc=0；CI 接线见 .github/workflows/ci.yml「文档契约」步。
"""T-FIX-2019815: nine-language ch03 scene-slot / launch-scene registry guard.

Red on the pre-fix tree: every language still claimed the project stores slot
references (there is no write surface at all) and the launch-scene paragraph
never said the MCP tool takes no `quantization` parameter.

Narrow by design — only these three facts:
  1. ch03 says `SceneV3.slots` is a reserved field with no write surface;
  2. ch03 says `yeban_launch_scene` has no `quantization` parameter and echoes the
     project setting back in `data.quantization`;
  3. the old unqualified "project stores ... slot references" claim is gone.
Plus the generated tool page lists all 11 `data` keys of a successful launch.
"""
import argparse
import sys
from pathlib import Path

LANGS = ["zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru"]

NO_WRITE_SURFACE = {
    "zh": "当前没有任何写入面",
    "en": "no write surface at",
    "de": "keine Schreibfläche",
    "es": "ninguna superficie de escritura",
    "fr": "aucune surface d'écriture",
    "ja": "書き込み面は",
    "ko": "쓰기 면이 전혀 없습니다",
    "pt-BR": "nenhuma superfície de escrita",
    "ru": "поверхности записи нет вовсе",
}

NO_QUANTIZATION_PARAM = {
    "zh": "没有 \\texttt{quantization} 入参",
    "en": "takes no \\texttt{quantization} parameter",
    "de": "keinen Parameter \\texttt{quantization}",
    "es": "no acepta un parámetro \\texttt{quantization}",
    "fr": "n'accepte aucun paramètre \\texttt{quantization}",
    "ja": "\\texttt{quantization} 入力はなく",
    "ko": "\\texttt{quantization} 입력이 없고",
    "pt-BR": "não aceita parâmetro \\texttt{quantization}",
    "ru": "нет параметра \\texttt{quantization}",
}

STALE_CLAIM = {
    "zh": "色标与槽位引用",
    "en": "color and slot references",
    "de": "Farbe und Slot-Referenzen",
    "es": "color y referencias de ranuras",
    "fr": "couleur et les références",
    "ja": "色、スロット参照",
    "ko": "색, 슬롯 참조",
    "pt-BR": "cor e referências de slots",
    "ru": "цвет и ссылки слотов",
}

LAUNCH_KEYS = [
    "queued", "applied", "sceneId", "sceneIndex", "sceneName", "tempoBpm",
    "tempoSource", "quantization", "timeSignature", "host", "note",
]

FAILURES = []


def _line_of(text, needle):
    """返回 needle 首次出现的 1 起行号；未出现返回 None（红对照要点名到行）。"""
    for index, line in enumerate(text.splitlines(), start=1):
        if needle in line:
            return index
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default="docs/manual-latex")
    ap.add_argument("--tools-dir", default="docs/mcp/tools")
    args = ap.parse_args()
    root = Path(args.root) / "user-guide"

    for lang in LANGS:
        path = root / lang / "chapters/ch03-tracks-clips.tex"
        label = f"{path.as_posix()}"
        if not path.is_file():
            FAILURES.append(f"{label}: 文件缺失")
            continue
        text = path.read_text(encoding="utf-8")
        if NO_WRITE_SURFACE[lang] not in text:
            FAILURES.append(f"{label}: 缺「SceneV3.slots 无写入面」登记（{NO_WRITE_SURFACE[lang]}）")
        if NO_QUANTIZATION_PARAM[lang] not in text:
            FAILURES.append(f"{label}: 缺「launch_scene 无 quantization 入参」登记（{NO_QUANTIZATION_PARAM[lang]}）")
        stale_at = _line_of(text, STALE_CLAIM[lang])
        if stale_at is not None:
            FAILURES.append(f"{label}:{stale_at}: 仍留旧无条件句「工程保存…槽位引用」（{STALE_CLAIM[lang]}）")

    page = Path(args.tools_dir) / "yeban_launch_scene.md"
    if not page.is_file():
        FAILURES.append(f"{page.as_posix()}: 工具页缺失（先跑 scripts/docs/mcp_tool_docs.py）")
    else:
        page_text = page.read_text(encoding="utf-8")
        missing = [key for key in LAUNCH_KEYS if f"`{key}`" not in page_text]
        if missing:
            FAILURES.append(f"{page.as_posix()}: 成功响应 data 键表缺 {', '.join(missing)}")
        if "没有" not in page_text or "quantization` 入参" not in page_text:
            FAILURES.append(f"{page.as_posix()}: 未写明本工具没有 `quantization` 入参")

    if FAILURES:
        print("FAIL")
        for item in FAILURES:
            print(" -", item)
        return 1
    print("PASS: 九语 ch03 场景槽位无写入面 + launch_scene 无 quantization 入参；工具页 11 键齐备")
    return 0


if __name__ == "__main__":
    sys.exit(main())
