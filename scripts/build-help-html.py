#!/usr/bin/env python3
"""
Convert Yeban LaTeX manuals (docs/manual-latex/) into static HTML5 pages
under public/help/<book>/<lang>/ (9 languages x 5 volumes).

Design guarantees (T-FIX-2005021):
  - All LaTeX math ($...$, $$...$$, \\(...\\), \\[...\\], equation) and symbols
    (\\to, \\sharpsym, \\flatsym, \\approx, \\times, \\frac, ^{}, _{}, etc.)
    are converted at build time into semantic HTML / Unicode — zero runtime
    math JS and zero leaked $, $$, or \\to in rendered HTML.
  - All 83 real PNG screenshots in figures/ are wired as <figure class="manual-fig">
    with <img> and <figcaption>.
  - Only the genuinely unavailable screenshots (registered in SCREENSHOT-STATUS.md)
    render as <figure class="fig-placeholder"> with an explicit reason (.fig-reason).
  - TikZ diagrams (tikzpicture, \\yebangenreddraw, \\yebaniconicdraw, \\yebanflowdraw)
    render as <figure class="manual-diagram"> with extracted flow/labels and
    <figcaption>, never as bare "[图见 PDF 版]" placeholders.
  - Cross-references (\\ref) resolve through a per-book table built from the
    zh sources (audit W2): ch:/chap: -> chapter number following
    <book>/zh/main.tex \\input order (\\chapter* unnumbered, verified
    against the PDF TOC), sec: -> chapter.section(.subsection),
    fig:/tab: -> chapter.figure/table index in source order. No raw
    "ch:xxx" label may leak into rendered HTML (check-help H8 enforces it).
  - Help pages are pinned light (audit W5, route A per Wang 2026-12-11:
    no dark/light toggle on the site; the home page keeps its dark
    design, help pages carry data-theme="light" and never load theme.js,
    so the light variable set in site.css always applies).
"""

from __future__ import annotations

import argparse
import glob
import html
import os
import re
import shutil
import sys
from pathlib import Path

LANGS = ["zh", "en", "es", "pt-BR", "ru", "ko", "de", "ja", "fr"]
BOOKS = ["user-guide", "instruments", "music-theory", "arrangement", "mixing"]

# Google Tag Manager (Wang 2026-12-10: restore GTM-5WC4DS5B to the site).
GTM_HEAD = "<!-- Google Tag Manager --><script>(function(w,d,s,l,i){w[l]=w[l]||[];w[l].push({'gtm.start':new Date().getTime(),event:'gtm.js'});var f=d.getElementsByTagName(s)[0],j=d.createElement(s),dl=l!='dataLayer'?'&l='+l:'';j.async=true;j.src='https://www.googletagmanager.com/gtm.js?id='+i+dl;f.parentNode.insertBefore(j,f);})(window,document,'script','dataLayer','GTM-5WC4DS5B');</script><!-- End Google Tag Manager -->\n"
GTM_BODY = '<!-- Google Tag Manager (noscript) --><noscript><iframe src="https://www.googletagmanager.com/ns.html?id=GTM-5WC4DS5B" height="0" width="0" style="display:none;visibility:hidden"></iframe></noscript><!-- End Google Tag Manager (noscript) -->\n'

HTML_LANG = {
    "zh": "zh-Hans",
    "en": "en",
    "es": "es",
    "pt-BR": "pt-BR",
    "ru": "ru",
    "ko": "ko",
    "de": "de",
    "ja": "ja",
    "fr": "fr",
}

LANG_LABELS = [
    ("zh", "中文"),
    ("en", "English"),
    ("es", "Español"),
    ("pt-BR", "Português (Brasil)"),
    ("ru", "Русский"),
    ("ko", "한국어"),
    ("de", "Deutsch"),
    ("ja", "日本語"),
    ("fr", "Français"),
]

NAV_HOME_LABEL = {
    "zh": "文档",
    "en": "Docs",
    "es": "Documentación",
    "pt-BR": "Documentação",
    "ru": "Документация",
    "ko": "문서",
    "de": "Dokumentation",
    "ja": "ドキュメント",
    "fr": "Documentation",
}

FIG_PLACEHOLDER_TITLES = {
    "zh": "[图见 PDF 版]",
    "en": "[Figure in PDF]",
    "es": "[Figura en el PDF]",
    "pt-BR": "[Figura no PDF]",
    "ru": "[Рисунок в PDF]",
    "ko": "[PDF판 그림]",
    "de": "[Abbildung im PDF]",
    "ja": "[PDF版の図]",
    "fr": "[Figure dans le PDF]",
}

CHAPTER_NAV_LABEL = {
    "zh": "章节目录",
    "en": "Chapters",
    "es": "Capítulos",
    "pt-BR": "Capítulos",
    "ru": "Главы",
    "ko": "챕터",
    "de": "Kapitel",
    "ja": "章",
    "fr": "Chapitres",
}

PDF_DOWNLOAD_LABEL = {
    "zh": "下载 PDF 版",
    "en": "Download PDF",
    "es": "Descargar PDF",
    "pt-BR": "Baixar PDF",
    "ru": "Скачать PDF",
    "ko": "PDF 다운로드",
    "de": "PDF herunterladen",
    "ja": "PDF をダウンロード",
    "fr": "Télécharger le PDF",
}

BOOK_TITLES = {
    "user-guide": {
        "zh": "夜半用户手册",
        "en": "Yeban User Guide",
        "es": "Guía del usuario de Yeban",
        "pt-BR": "Guia do Usuário do Yeban",
        "ru": "Руководство пользователя Yeban",
        "ko": "Yeban 사용자 매뉴얼",
        "de": "Yeban Benutzerhandbuch",
        "ja": "Yeban ユーザーガイド",
        "fr": "Guide de l'utilisateur Yeban",
    },
    "instruments": {
        "zh": "夜半音色与乐器手册",
        "en": "Yeban Instruments & Sound Design",
        "es": "Instrumentos y diseño sonoro de Yeban",
        "pt-BR": "Instrumentos e Design Sonoro do Yeban",
        "ru": "Инструменты и саунд-дизайн Yeban",
        "ko": "Yeban 악기 및 사운드 디자인",
        "de": "Yeban Instrumente & Sounddesign",
        "ja": "Yeban インストゥルメント＆サウンドデザイン",
        "fr": "Instruments et synthétiseurs de Yeban",
    },
    "music-theory": {
        "zh": "夜半乐理手册",
        "en": "Yeban Music Theory",
        "es": "Teoría musical de Yeban",
        "pt-BR": "Teoria Musical do Yeban",
        "ru": "Теория музыки Yeban",
        "ko": "Yeban 음악 이론",
        "de": "Yeban Musiktheorie",
        "ja": "Yeban 音楽理論",
        "fr": "Théorie musicale Yeban",
    },
    "arrangement": {
        "zh": "夜半编曲手册",
        "en": "Yeban Arrangement Guide",
        "es": "Guía de arreglos de Yeban",
        "pt-BR": "Guia de Arranjo do Yeban",
        "ru": "Руководство по аранжировке Yeban",
        "ko": "Yeban 편곡 가이드",
        "de": "Yeban Arrangement-Handbuch",
        "ja": "Yeban アレンジメントガイド",
        "fr": "Manuel d'arrangement et d'orchestration Yeban",
    },
    "mixing": {
        "zh": "夜半混音与母带手册",
        "en": "Yeban Mixing & Mastering",
        "es": "Mezcla y masterización en Yeban",
        "pt-BR": "Mixagem e Masterização no Yeban",
        "ru": "Сведение и мастеринг в Yeban",
        "ko": "Yeban 믹싱 및 마스터링",
        "de": "Yeban Mixing & Mastering",
        "ja": "Yeban ミキシング＆マスタリング",
        "fr": "Manuel du mixage Yeban",
    },
}

# Exact reasons for the 9 genuinely unavailable screenshots (from docs/manual-latex/SCREENSHOT-STATUS.md).
MISSING_SCREENSHOT_REASONS = {
    "ch05-asset-pool": (
        "暂无实机截图：资产池面板位于隐藏的旧版 MixerConsole 分支内（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: the asset pool panel currently resides in the hidden legacy MixerConsole branch (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "ch07-sends": (
        "暂无实机截图：SND A/B 发送条当前为硬编码占位，完整发送条尚未接入产品界面（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: SND A/B sends are placeholder controls and full aux-send strips are not yet wired in the live UI (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "ch08-stems-toast": (
        "暂无实机截图：分轨导出当前无独立可见 UI / 完成提示条（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: stems export does not yet expose a dedicated visible UI toast (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "ch10-mcp-modes": (
        "暂无实机截图：产品界面内当前无独立的 MCP 模式切换面板（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: there is no dedicated MCP mode panel in the GUI (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "ch11-silence-checklist": (
        "暂无实机截图：产品内当前无独立的静音排查清单界面（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: there is no dedicated silence-checklist UI view in the app (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "device-rack-plugin-instrument": (
        "暂无实机截图：标准 VST3 扫描路径下无可用真实插件乐器可装载展示设备卡（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: no real VST3 instrument plugin is available in standard scan paths to populate the device card (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "sfz-load-report": (
        "暂无实机截图：当前界面仅在 module-receipt-line 显示单行摘要，无展开式 SFZ 装载详情面板（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: the UI currently shows only a single-line summary in module-receipt-line without an expandable SFZ load report panel (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "bus-aux-send": (
        "暂无实机截图：总线发送条位于未启用的 if false 兼容块，尚未接入活界面（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: bus aux-send strips currently reside in an inactive compatibility block (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
    "send-aux-reverb": (
        "暂无实机截图：辅助混响发送条尚未接入活界面（SCREENSHOT-STATUS.md 登记为 blocked）。",
        "Screenshot unavailable: aux reverb send strips are not yet wired into the live UI (tracked as blocked in SCREENSHOT-STATUS.md).",
    ),
}

# Fallback injection for user-guide ch05-recording-audio in zh/en where
# ch05-record-panel.png exists in figures/ and is referenced in the other 6 languages.
CH05_RECORD_PANEL_CAPTIONS = {
    "zh": "录音面板，显示就绪开关、输入设备选择与电平监测",
    "en": "The recording panel showing the arm toggle, input device selector, and level monitoring",
}

# Fallback injection for instruments 04-sampling-sfz in en where
# sfz-load-report.png exists in figures/ and is referenced in the other
# 8 languages (en chapter has no screenshot reference yet).
SFZ_LOAD_REPORT_CAPTIONS = {
    "en": "The expanded load report showing region count, sample sources, and probe frames/energy; on failure it shows the missing or include list",
}

MATH_SYMBOLS = [
    (r"\\Longleftrightarrow", "⟺"),
    (r"\\longrightarrow", "⟶"),
    (r"\\longleftarrow", "⟵"),
    (r"\\leftrightarrow", "↔"),
    (r"\\Leftrightarrow", "⇔"),
    (r"\\Rightarrow", "⇒"),
    (r"\\Leftarrow", "⇐"),
    (r"\\rightarrow", "→"),
    (r"\\leftarrow", "←"),
    (r"\\uparrow", "↑"),
    (r"\\downarrow", "↓"),
    (r"\\mapsto", "↦"),
    (r"\\to\b", "→"),
    (r"\\gets\b", "←"),
    (r"\\approx\b", "≈"),
    (r"\\simeq\b", "≃"),
    (r"\\equiv\b", "≡"),
    (r"\\sim\b", "∼"),
    (r"\\propto\b", "∝"),
    (r"\\times\b", "×"),
    (r"\\cdot\b", "·"),
    (r"\\cdots\b", "⋯"),
    (r"\\ldots\b", "…"),
    (r"\\dots\b", "…"),
    (r"\\div\b", "÷"),
    (r"\\pm\b", "±"),
    (r"\\mp\b", "∓"),
    (r"\\leq\b", "≤"),
    (r"\\le\b", "≤"),
    (r"\\geq\b", "≥"),
    (r"\\ge\b", "≥"),
    (r"\\neq\b", "≠"),
    (r"\\ne\b", "≠"),
    (r"\\ll\b", "≪"),
    (r"\\gg\b", "≫"),
    (r"\\infty\b", "∞"),
    (r"\\partial\b", "∂"),
    (r"\\nabla\b", "∇"),
    (r"\\sum\b", "∑"),
    (r"\\prod\b", "∏"),
    (r"\\int\b", "∫"),
    (r"\\forall\b", "∀"),
    (r"\\exists\b", "∃"),
    (r"\\in\b", "∈"),
    (r"\\notin\b", "∉"),
    (r"\\subset\b", "⊂"),
    (r"\\subseteq\b", "⊆"),
    (r"\\cup\b", "∪"),
    (r"\\cap\b", "∩"),
    (r"\\emptyset\b", "∅"),
    (r"\\angle\b", "∠"),
    (r"\\degree\b", "°"),
    (r"\\circ\b", "°"),
    (r"\\mid\b", "|"),
    (r"\\vert\b", "|"),
    (r"\\Vert\b", "‖"),
    (r"\\sharpsym\b", "♯"),
    (r"\\flatsym\b", "♭"),
    (r"\\naturalsym\b", "♮"),
    (r"\\sharp\b", "♯"),
    (r"\\flat\b", "♭"),
    (r"\\natural\b", "♮"),
    (r"\\alpha\b", "α"),
    (r"\\beta\b", "β"),
    (r"\\gamma\b", "γ"),
    (r"\\delta\b", "δ"),
    (r"\\epsilon\b", "ε"),
    (r"\\varepsilon\b", "ε"),
    (r"\\zeta\b", "ζ"),
    (r"\\eta\b", "η"),
    (r"\\theta\b", "θ"),
    (r"\\iota\b", "ι"),
    (r"\\kappa\b", "κ"),
    (r"\\lambda\b", "λ"),
    (r"\\mu\b", "μ"),
    (r"\\nu\b", "ν"),
    (r"\\xi\b", "ξ"),
    (r"\\pi\b", "π"),
    (r"\\rho\b", "ρ"),
    (r"\\sigma\b", "σ"),
    (r"\\tau\b", "τ"),
    (r"\\phi\b", "φ"),
    (r"\\varphi\b", "φ"),
    (r"\\chi\b", "χ"),
    (r"\\psi\b", "ψ"),
    (r"\\omega\b", "ω"),
    (r"\\Gamma\b", "Γ"),
    (r"\\Delta\b", "Δ"),
    (r"\\Theta\b", "Θ"),
    (r"\\Lambda\b", "Λ"),
    (r"\\Pi\b", "Π"),
    (r"\\Sigma\b", "Σ"),
    (r"\\Phi\b", "Φ"),
    (r"\\Psi\b", "Ψ"),
    (r"\\Omega\b", "Ω"),
    (r"\\log\b", "log"),
    (r"\\ln\b", "ln"),
    (r"\\exp\b", "exp"),
    (r"\\sin\b", "sin"),
    (r"\\cos\b", "cos"),
    (r"\\tan\b", "tan"),
    (r"\\max\b", "max"),
    (r"\\min\b", "min"),
    (r"\\bmod\b", " mod "),
    (r"\\qquad\b", "\u2003\u2003"),
    (r"\\quad\b", "\u2003"),
    (r"\\,", "\u2009"),
    (r"\\;", "\u2005"),
    (r"\\:", "\u2005"),
    (r"\\!", ""),
    (r"\\ ", " "),
    (r"\\left\b", ""),
    (r"\\right\b", ""),
    (r"\\big[lrm]?\b", ""),
    (r"\\Big[lrm]?\b", ""),
    (r"\\bigg[lrm]?\b", ""),
    (r"\\Bigg[lrm]?\b", ""),
    (r"\\displaystyle\b", ""),
    (r"\\textstyle\b", ""),
]


def read_balanced(s: str, pos: int, open_ch: str = "{", close_ch: str = "}") -> tuple[str, int]:
    """Read balanced {...} starting at pos (where s[pos] == open_ch). Returns (inner, next_pos)."""
    if pos >= len(s) or s[pos] != open_ch:
        return "", pos
    depth = 0
    i = pos
    while i < len(s):
        ch = s[i]
        if ch == "\\" and i + 1 < len(s):
            i += 2
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return s[pos + 1 : i], i + 1
        i += 1
    return s[pos + 1 :], len(s)


def strip_latex_comments(src: str) -> str:
    """Remove % comments outside verbatim / \\verb, preserving \\%."""
    out_lines = []
    in_verbatim = False
    for line in src.splitlines():
        if r"\begin{verbatim}" in line:
            in_verbatim = True
            out_lines.append(line)
            continue
        if r"\end{verbatim}" in line:
            in_verbatim = False
            out_lines.append(line)
            continue
        if in_verbatim:
            out_lines.append(line)
            continue
        # Scan for unescaped % (not inside \verb|...| or \url{...} or \href{...})
        i = 0
        cut = len(line)
        while i < len(line):
            if line[i] == "\\" and i + 1 < len(line):
                if line[i : i + 5] == r"\verb" and i + 5 < len(line):
                    delim = line[i + 5]
                    end = line.find(delim, i + 6)
                    if end != -1:
                        i = end + 1
                        continue
                if line[i : i + 4] == r"\url" and i + 4 < len(line) and line[i + 4] == "{":
                    _, nxt = read_balanced(line, i + 4)
                    i = nxt
                    continue
                if line[i : i + 5] == r"\href" and i + 5 < len(line) and line[i + 5] == "{":
                    _, nxt = read_balanced(line, i + 5)
                    i = nxt
                    continue
                i += 2
                continue
            if line[i] == "%":
                cut = i
                break
            i += 1
        out_lines.append(line[:cut])
    return "\n".join(out_lines)


def render_math_expr(expr: str) -> str:
    """Convert a LaTeX math expression into clean semantic HTML + Unicode (zero $ or \\to)."""
    s = expr.strip()
    # Drop \label{...} inside equations
    s = re.sub(r"\\label\{[^}]*\}", "", s)
    # Handle \frac{a}{b} (iteratively for nested fracs)
    while r"\frac" in s:
        idx = s.find(r"\frac")
        j = idx + 5
        while j < len(s) and s[j].isspace():
            j += 1
        if j < len(s) and s[j] == "{":
            num, j = read_balanced(s, j)
        else:
            num, j = (s[j] if j < len(s) else ""), j + 1
        while j < len(s) and s[j].isspace():
            j += 1
        if j < len(s) and s[j] == "{":
            den, j = read_balanced(s, j)
        else:
            den, j = (s[j] if j < len(s) else ""), j + 1
        num_h = render_math_expr(num)
        den_h = render_math_expr(den)
        rep = f'<span class="frac"><span class="num">{num_h}</span><span class="den">{den_h}</span></span>'
        s = s[:idx] + rep + s[j:]

    # Handle \sqrt{x}
    while r"\sqrt" in s:
        idx = s.find(r"\sqrt")
        j = idx + 5
        while j < len(s) and s[j].isspace():
            j += 1
        if j < len(s) and s[j] == "{":
            inner, j = read_balanced(s, j)
            rep = f"√({render_math_expr(inner)})"
        else:
            rep = "√"
        s = s[:idx] + rep + s[j:]

    # Handle \text{...}, \mathrm{...}, \mathbf{...}, \mathit{...}, \operatorname{...}
    for macro in (r"\text", r"\mathrm", r"\mathbf", r"\mathit", r"\operatorname", r"\mathsf", r"\mathtt"):
        while macro in s:
            idx = s.find(macro)
            j = idx + len(macro)
            if j < len(s) and s[j].isalpha():
                # Avoid prefix collision
                break
            while j < len(s) and s[j].isspace():
                j += 1
            if j < len(s) and s[j] == "{":
                inner, j = read_balanced(s, j)
                inner_h = html.escape(inner.replace(r"\_", "_").replace(r"\%", "%").replace(r"\&", "&"))
                if macro == r"\mathbf":
                    rep = f"<strong>{inner_h}</strong>"
                else:
                    rep = f'<span class="math-text">{inner_h}</span>'
                s = s[:idx] + rep + s[j:]
            else:
                break

    # Protect already-emitted HTML tags before escaping text
    tags: list[str] = []

    def stash_tag(m: re.Match[str]) -> str:
        tags.append(m.group(0))
        return f"\x00TAG{len(tags) - 1}\x00"

    s = re.sub(r"<[^>]+>", stash_tag, s)

    # Replace LaTeX math symbols
    for pat, repl in MATH_SYMBOLS:
        s = re.sub(pat, repl, s)

    # Escaped braces/chars inside math
    s = s.replace(r"\{", "{").replace(r"\}", "}").replace(r"\_", "_").replace(r"\%", "%").replace(r"\&", "&").replace(r"\#", "#")
    s = s.replace("~", " ")

    # Convert ^{...} and _{...} (and single-char ^x / _x)
    out = []
    i = 0
    while i < len(s):
        ch = s[i]
        if ch in ("^", "_"):
            tag = "sup" if ch == "^" else "sub"
            j = i + 1
            while j < len(s) and s[j].isspace():
                j += 1
            if j < len(s) and s[j] == "{":
                inner, j = read_balanced(s, j)
                # Restore stashed tags inside inner before recursive render
                for ti, tv in enumerate(tags):
                    inner = inner.replace(f"\x00TAG{ti}\x00", tv)
                rendered = render_math_expr(inner)
                out.append(f"<{tag}>{rendered}</{tag}>")
                i = j
                continue
            elif j < len(s):
                out.append(f"<{tag}>{html.escape(s[j])}</{tag}>")
                i = j + 1
                continue
        if ch in ("{", "}"):
            i += 1
            continue
        out.append(html.escape(ch))
        i += 1
    res = "".join(out)

    # Strip any remaining unknown \cmd backslashes cleanly
    res = re.sub(r"\\([A-Za-z]+)", r"\1", res)
    res = res.replace("\\", "")
    # Restore tags
    for ti, tv in enumerate(tags):
        res = res.replace(f"\x00TAG{ti}\x00", tv)
    return res.strip()


def extract_tikz_diagram(tikz_src: str, caption_html: str) -> str:
    """Convert a tikzpicture block into a clean semantic <figure class="manual-diagram">."""
    # Extract \node ... {label};
    nodes: list[str] = []
    node_map: dict[str, str] = {}
    for m in re.finditer(r"\\node(?:\[[^\]]*\])?\s*(?:\(([^)]+)\))?(?:\s+at\s*\([^)]*\))?\s*\{", tikz_src):
        nid = m.group(1)
        brace_pos = m.end() - 1
        raw_label, _ = read_balanced(tikz_src, brace_pos)
        clean = clean_inline_tex(raw_label).strip()
        # Strip pure formatting commands/empty labels
        text_only = re.sub(r"<[^>]+>", "", clean).strip()
        if text_only:
            nodes.append(clean)
            if nid:
                node_map[nid.strip()] = clean

    # Detect directed flowchart edges: \draw[->] (a) -- (b)
    edges = re.findall(r"\\draw\[[^\]]*->[^\]]*\]\s*\(([^)]+)\)\s*--\s*\(([^)]+)\)", tikz_src)
    # Also detect \draw[->] (a) -- (b) -- (c)
    if edges and node_map:
        # Build ordered chain from node_map order or edges
        chain_ids: list[str] = []
        for a, b in edges:
            a, b = a.strip(), b.strip()
            if a in node_map and a not in chain_ids:
                chain_ids.append(a)
            if b in node_map and b not in chain_ids:
                chain_ids.append(b)
        if len(chain_ids) >= 2:
            items = [f'<span class="diagram-node">{node_map[nid]}</span>' for nid in chain_ids]
            inner = '<div class="diagram-flow">' + '<span class="diagram-arrow" aria-hidden="true">→</span>'.join(items) + "</div>"
            cap = f"<figcaption>{caption_html}</figcaption>" if caption_html else ""
            return f'<figure class="manual-diagram">{inner}{cap}</figure>'

    # Fallback: render unique meaningful labels as diagram-labels + caption
    seen = set()
    uniq: list[str] = []
    for n in nodes:
        key = re.sub(r"\s+", " ", re.sub(r"<[^>]+>", "", n)).strip()
        if not key or key in seen or len(key) > 120:
            continue
        # Skip loop placeholders like \n, \m, \x
        if re.fullmatch(r"[a-zA-Z]$", key) and len(nodes) > 10:
            continue
        seen.add(key)
        uniq.append(n)
    body_parts = []
    if uniq:
        chips = "".join(f'<span class="diagram-chip">{u}</span>' for u in uniq[:18])
        body_parts.append(f'<div class="diagram-labels">{chips}</div>')
    if caption_html:
        body_parts.append(f"<figcaption>{caption_html}</figcaption>")
    if not body_parts:
        return ""
    return f'<figure class="manual-diagram">{"".join(body_parts)}</figure>'


def clean_inline_tex(text: str, eq_labels: dict[str, int] | None = None) -> str:
    """Convert inline LaTeX (math, formatting, quotes, escapes, refs) into HTML."""
    eq_labels = eq_labels or {}
    stashed: list[str] = []

    def stash(html_frag: str) -> str:
        stashed.append(html_frag)
        return f"\x01STASH{len(stashed) - 1}\x01"

    s = text

    # 1. \verb<delim>...<delim>
    def repl_verb(m: re.Match[str]) -> str:
        delim = m.group(1)
        body = m.group(2)
        return stash(f"<code>{html.escape(body)}</code>")

    s = re.sub(r"\\verb([^a-zA-Z\s])(.*?)\1", repl_verb, s)

    # 2. Display math inside inline context: \[...\] and $$...$$
    s = re.sub(
        r"\\\[(.*?)\\\]",
        lambda m: stash(f'<div class="math-block">{render_math_expr(m.group(1))}</div>'),
        s,
        flags=re.S,
    )
    s = re.sub(
        r"\$\$(.*?)\$\$",
        lambda m: stash(f'<div class="math-block">{render_math_expr(m.group(1))}</div>'),
        s,
        flags=re.S,
    )

    # 3. Inline math: \(...\) and $...$
    s = re.sub(
        r"\\\((.*?)\\\)",
        lambda m: stash(f'<span class="math-inline">{render_math_expr(m.group(1))}</span>'),
        s,
        flags=re.S,
    )
    # Match $...$ where $ is not escaped by a single backslash (allow \\$ where \\ is a LaTeX line break)
    s = re.sub(
        r"(?<!\\)((?:\\\\)*)\$([^$]+?)(?<!\\)\$",
        lambda m: m.group(1) + stash(f'<span class="math-inline">{render_math_expr(m.group(2))}</span>'),
        s,
        flags=re.S,
    )

    # 4. \href{url}{label} and \url{url}
    def replace_two_arg(src: str, macro: str, fn) -> str:
        while macro + "{" in src:
            idx = src.find(macro + "{")
            a1, j = read_balanced(src, idx + len(macro))
            while j < len(src) and src[j].isspace():
                j += 1
            if j < len(src) and src[j] == "{":
                a2, j = read_balanced(src, j)
                src = src[:idx] + fn(a1, a2) + src[j:]
            else:
                break
        return src

    def replace_one_arg(src: str, macro: str, fn) -> str:
        pat = re.compile(re.escape(macro) + r"(?![a-zA-Z])\s*\{")
        while True:
            m = pat.search(src)
            if not m:
                break
            inner, j = read_balanced(src, m.end() - 1)
            src = src[: m.start()] + fn(inner) + src[j:]
        return src

    s = replace_two_arg(
        s,
        r"\href",
        lambda u, lbl: stash(f'<a href="{html.escape(u.strip())}">{clean_inline_tex(lbl, eq_labels)}</a>'),
    )
    s = replace_one_arg(
        s,
        r"\url",
        lambda u: stash(f'<a href="{html.escape(u.strip())}">{html.escape(u.strip())}</a>'),
    )
    def render_texttt(c: str) -> str:
        c = re.sub(r"\\sharpsym(?![A-Za-z])", "♯", c)
        c = re.sub(r"\\flatsym(?![A-Za-z])", "♭", c)
        c = re.sub(r"\\naturalsym(?![A-Za-z])", "♮", c)
        c = re.sub(r"\\sharp(?![A-Za-z])", "♯", c)
        c = re.sub(r"\\flat(?![A-Za-z])", "♭", c)
        c = re.sub(r"\\natural(?![A-Za-z])", "♮", c)
        c = re.sub(r"\\textasciitilde(?![A-Za-z])", "~", c)
        c = re.sub(r"\\allowbreak ?", "", c)
        c = c.replace(r"\_", "_").replace(r"\%", "%").replace(r"\&", "&").replace(r"\#", "#").replace(r"\{", "{").replace(r"\}", "}")
        return stash(f"<code>{html.escape(c)}</code>")
    s = replace_one_arg(s, r"\texttt", render_texttt)
    s = replace_one_arg(
        s,
        r"\textbf",
        lambda c: stash(f"<strong>{clean_inline_tex(c, eq_labels)}</strong>"),
    )
    s = replace_one_arg(
        s,
        r"\emph",
        lambda c: stash(f"<em>{clean_inline_tex(c, eq_labels)}</em>"),
    )
    s = replace_one_arg(
        s,
        r"\textit",
        lambda c: stash(f"<em>{clean_inline_tex(c, eq_labels)}</em>"),
    )
    s = replace_one_arg(
        s,
        r"\textsc",
        lambda c: stash(f'<span class="smallcaps">{clean_inline_tex(c, eq_labels)}</span>'),
    )
    s = replace_one_arg(
        s,
        r"\textsuperscript",
        lambda c: stash(f"<sup>{clean_inline_tex(c, eq_labels)}</sup>"),
    )
    s = replace_one_arg(
        s,
        r"\textsubscript",
        lambda c: stash(f"<sub>{clean_inline_tex(c, eq_labels)}</sub>"),
    )
    s = replace_one_arg(
        s,
        r"\eqref",
        lambda lbl: stash(f"({eq_labels.get(lbl.strip(), lbl.strip())})"),
    )
    s = replace_one_arg(
        s,
        r"\ref",
        lambda lbl: stash(f"{eq_labels.get(lbl.strip(), REF_LABELS.get(lbl.strip(), lbl.strip()))}"),
    )
    s = re.sub(r"\\addcontentsline\{[^{}]*\}\{[^{}]*\}\{[^{}]*\}", "", s)
    s = replace_one_arg(s, r"\label", lambda _: "")
    s = replace_one_arg(s, r"\index", lambda _: "")
    s = replace_one_arg(s, r"\footnote", lambda c: stash(f' <span class="footnote">({clean_inline_tex(c, eq_labels)})</span>'))

    # 5. Musical & typographic symbols outside math (use (?![a-zA-Z]) so \sharpsym4 -> ♯4)
    s = re.sub(r"\\sharpsym(?![a-zA-Z])", "♯", s)
    s = re.sub(r"\\flatsym(?![a-zA-Z])", "♭", s)
    s = re.sub(r"\\naturalsym(?![a-zA-Z])", "♮", s)
    s = re.sub(r"\\approx(?![a-zA-Z])", "≈", s)
    s = re.sub(r"\\times(?![a-zA-Z])", "×", s)
    s = re.sub(r"\\pm(?![a-zA-Z])", "±", s)
    s = re.sub(r"\\leq?(?![a-zA-Z])", "≤", s)
    s = re.sub(r"\\geq?(?![a-zA-Z])", "≥", s)
    s = re.sub(r"\\neq?(?![a-zA-Z])", "≠", s)
    s = re.sub(r"\\textrightarrow(?![a-zA-Z])", "→", s)
    s = re.sub(r"\\textleftarrow(?![a-zA-Z])", "←", s)
    s = re.sub(r"\\rightarrow(?![a-zA-Z])", "→", s)
    s = re.sub(r"\\to(?![a-zA-Z])", "→", s)
    s = re.sub(r"\\ldots(?![a-zA-Z])", "…", s)
    s = re.sub(r"\\dots(?![a-zA-Z])", "…", s)
    s = re.sub(r"\\textemdash(?![a-zA-Z])", "—", s)
    s = re.sub(r"\\textendash(?![a-zA-Z])", "–", s)
    s = re.sub(r"\\textbackslash(?![a-zA-Z])", "\\\\", s)
    s = re.sub(r"\\textasciitilde(?![a-zA-Z])", "~", s)
    s = re.sub(r"\\textgreater(?![a-zA-Z])", ">", s)
    s = re.sub(r"\\textless(?![a-zA-Z])", "<", s)
    s = re.sub(r"\\newline\b", lambda _: stash("<br>"), s)
    s = re.sub(r"\\\\(?:\[[^\]]*\])?", lambda _: stash("<br>"), s)

    # Drop size/font switches
    s = re.sub(
        r"\\(small|footnotesize|scriptsize|tiny|normalsize|large|Large|LARGE|bfseries|itshape|rmfamily|sffamily|ttfamily|centering|noindent|par|smallskip|medskip|bigskip|hfill|vfill|clearpage|newpage|needspace\{[^}]*\}|vspace\*?\{[^}]*\}|hspace\*?\{[^}]*\})\b",
        "",
        s,
    )

    # LaTeX escaped punctuation
    s = (
        s.replace(r"\_", "_")
        .replace(r"\%", "%")
        .replace(r"\&", "&")
        .replace(r"\#", "#")
        .replace(r"\{", "{")
        .replace(r"\}", "}")
        .replace(r"\$", "$")
        .replace(r"\,", "\u2009")
        .replace(r"\ ", " ")
        .replace("~", "\u00a0")
    )

    # Quotes & dashes
    s = s.replace("``", "“").replace("''", "”").replace("---", "—").replace("--", "–")

    # Strip any remaining unknown single-word commands like \foo
    s = re.sub(r"\\[a-zA-Z]+\*?", "", s)
    s = s.replace("{", "").replace("}", "")

    # Escape HTML
    s = html.escape(s)

    # Restore stashed HTML fragments
    for idx, frag in enumerate(stashed):
        s = s.replace(f"\x01STASH{idx}\x01", frag)

    return re.sub(r"[ \t]+", " ", s).strip()


def render_table(table_body: str, caption_html: str, eq_labels: dict[str, int]) -> str:
    """Convert a LaTeX tabular/longtable body to HTML <table>."""
    body = table_body
    # Drop longtable header/footer directives
    body = re.sub(r"\\(endfirsthead|endhead|endfoot|endlastfoot|toprule|midrule|bottomrule|hline)\b", "", body)
    body = re.sub(r"\\cline\{[^}]*\}", "", body)
    body = re.sub(r"\\cmidrule(?:\([^)]*\))?\{[^}]*\}", "", body)
    body = re.sub(r"\\multicolumn\{(\d+)\}\{[^}]*\}\{", lambda m: "{", body)
    body = re.sub(r"\\caption\{[^}]*\}", "", body)
    body = re.sub(r"\\label\{[^}]*\}", "", body)
    # Split rows on \\ (outside braces)
    rows_raw = re.split(r"\\\\(?:\[[^\]]*\])?", body)
    rows: list[list[str]] = []
    for r in rows_raw:
        r = r.strip()
        if not r:
            continue
        # Split columns on unescaped &
        cols = re.split(r"(?<!\\)&", r)
        cleaned = [clean_inline_tex(c, eq_labels) for c in cols]
        if any(cleaned):
            rows.append(cleaned)
    if not rows:
        return ""
    cap = f"<caption>{caption_html}</caption>" if caption_html else ""
    head = "<thead><tr>" + "".join(f"<th>{c}</th>" for c in rows[0]) + "</tr></thead>"
    body_rows = "".join("<tr>" + "".join(f"<td>{c}</td>" for c in row) + "</tr>" for row in rows[1:])
    return f"<table>{cap}{head}<tbody>{body_rows}</tbody></table>"


def split_items(env_body: str) -> list[tuple[str | None, str]]:
    """Split \\item[opt] body inside itemize/enumerate/description (respecting nested lists)."""
    items: list[tuple[str | None, str]] = []
    depth = 0
    i = 0
    cur_opt: str | None = None
    cur_buf: list[str] = []
    started = False
    n = len(env_body)
    while i < n:
        if env_body.startswith(r"\begin{", i):
            name, nxt = read_balanced(env_body, i + 6)
            if name in ("itemize", "enumerate", "description"):
                depth += 1
            if started:
                cur_buf.append(env_body[i:nxt])
            i = nxt
            continue
        if env_body.startswith(r"\end{", i):
            name, nxt = read_balanced(env_body, i + 4)
            if name in ("itemize", "enumerate", "description") and depth > 0:
                depth -= 1
            if started:
                cur_buf.append(env_body[i:nxt])
            i = nxt
            continue
        if depth == 0 and re.match(r"\\item(?![a-zA-Z])", env_body[i:]):
            if started:
                items.append((cur_opt, "".join(cur_buf).strip()))
            started = True
            cur_opt = None
            cur_buf = []
            i += 5
            while i < n and env_body[i].isspace():
                i += 1
            if i < n and env_body[i] == "[":
                cur_opt, i = read_balanced(env_body, i, "[", "]")
            continue
        if started:
            cur_buf.append(env_body[i])
        i += 1
    if started:
        items.append((cur_opt, "".join(cur_buf).strip()))
    return items


def find_env_end(src: str, start_after_begin: int, env_name: str) -> tuple[str, int]:
    """Find matching \\end{env_name} handling nested same-name environments."""
    depth = 1
    i = start_after_begin
    begin_tok = f"\\begin{{{env_name}}}"
    end_tok = f"\\end{{{env_name}}}"
    while i < len(src):
        nb = src.find(begin_tok, i)
        ne = src.find(end_tok, i)
        if ne == -1:
            return src[start_after_begin:], len(src)
        if nb != -1 and nb < ne:
            depth += 1
            i = nb + len(begin_tok)
        else:
            depth -= 1
            if depth == 0:
                return src[start_after_begin:ne], ne + len(end_tok)
            i = ne + len(end_tok)
    return src[start_after_begin:], len(src)


def render_screenshot(name: str, caption_tex: str, available_pngs: set[str], lang: str, eq_labels: dict[str, int]) -> str:
    cap_html = clean_inline_tex(caption_tex, eq_labels)
    cap_alt = html.escape(re.sub(r"<[^>]+>", "", cap_html))
    if name in available_pngs:
        return (
            f'<figure class="manual-fig">'
            f'<img src="figures/{html.escape(name)}.png" alt="{cap_alt}" loading="lazy">'
            f"<figcaption>{cap_html}</figcaption>"
            f"</figure>"
        )
    reason_zh, reason_en = MISSING_SCREENSHOT_REASONS.get(
        name,
        (
            f"暂无实机截图（{name} 未入库）。",
            f"Screenshot unavailable ({name} not present in figures/).",
        ),
    )
    reason = reason_zh if lang == "zh" else reason_en
    title = FIG_PLACEHOLDER_TITLES.get(lang, FIG_PLACEHOLDER_TITLES["en"])
    return (
        f'<figure class="fig-placeholder" data-missing-screenshot="{html.escape(name)}">'
        f'<div class="fig-placeholder-title">{html.escape(title)}</div>'
        f"<figcaption>{cap_html}</figcaption>"
        f'<p class="fig-reason">{html.escape(reason)}</p>'
        f"</figure>"
    )


def convert_body(
    src: str,
    available_pngs: set[str],
    lang: str,
    eq_labels: dict[str, int],
    blocks: list[str] | None = None,
) -> str:
    """Block-level LaTeX to HTML5 converter."""
    if blocks is None:
        blocks = []

    def stash_block(html_frag: str) -> str:
        blocks.append(html_frag)
        return f"\n\n\x02BLK{len(blocks) - 1}\x02\n\n"

    s = re.sub(r"(?<!\\)\\\$", "&#36;", src)

    # 1. Verbatim blocks
    while r"\begin{verbatim}" in s:
        idx = s.find(r"\begin{verbatim}")
        body, end = find_env_end(s, idx + len(r"\begin{verbatim}"), "verbatim")
        s = s[:idx] + stash_block(f"<pre><code>{html.escape(body.strip(chr(10)))}</code></pre>") + s[end:]

    # 2. Equation environments
    for env in ("equation", "equation*", "align", "align*"):
        tok = f"\\begin{{{env}}}"
        while tok in s:
            idx = s.find(tok)
            body, end = find_env_end(s, idx + len(tok), env)
            s = s[:idx] + stash_block(f'<div class="math-block">{render_math_expr(body)}</div>') + s[end:]

    # 3. Display math \[...\] and $$...$$
    s = re.sub(
        r"\\\[(.*?)\\\]",
        lambda m: stash_block(f'<div class="math-block">{render_math_expr(m.group(1))}</div>'),
        s,
        flags=re.S,
    )
    s = re.sub(
        r"\$\$(.*?)\$\$",
        lambda m: stash_block(f'<div class="math-block">{render_math_expr(m.group(1))}</div>'),
        s,
        flags=re.S,
    )

    # 4. \classquote{q}{c}{g}
    while r"\classquote{" in s:
        idx = s.find(r"\classquote{")
        q, j = read_balanced(s, idx + len(r"\classquote"))
        while j < len(s) and s[j].isspace():
            j += 1
        c, j = read_balanced(s, j)
        while j < len(s) and s[j].isspace():
            j += 1
        g, j = read_balanced(s, j)
        frag = (
            f'<blockquote class="classquote">'
            f"<p>{clean_inline_tex(q, eq_labels)}</p>"
            f"<cite>{clean_inline_tex(c, eq_labels)}</cite>"
            f'<p class="gloss">{clean_inline_tex(g, eq_labels)}</p>'
            f"</blockquote>"
        )
        s = s[:idx] + stash_block(frag) + s[j:]

    # 5. \yebangenreddraw{a}{b}{c}{d}, \yebaniconicdraw, \yebanflowdraw
    while r"\yebangenreddraw{" in s:
        idx = s.find(r"\yebangenreddraw{")
        args = []
        j = idx + len(r"\yebangenreddraw")
        for _ in range(4):
            while j < len(s) and s[j].isspace():
                j += 1
            a, j = read_balanced(s, j)
            args.append(clean_inline_tex(a, eq_labels))
        chips = "".join(f'<span class="diagram-chip">{a}</span>' for a in args if a)
        s = s[:idx] + stash_block(f'<figure class="manual-diagram"><div class="diagram-labels">{chips}</div></figure>') + s[j:]

    for macro, label in (
        (r"\yebaniconicdraw", "Classic Instrument Signal & Structure Diagram"),
        (r"\yebanflowdraw", "Signal Flow Diagram"),
    ):
        s = re.sub(
            re.escape(macro) + r"(?![a-zA-Z])",
            lambda _: stash_block(f'<figure class="manual-diagram"><div class="diagram-labels"><span class="diagram-chip">{label}</span></div></figure>'),
            s,
        )

    # 6. \screenshot[opt]{name}{caption} (skip inline \verb|\screenshot{...}|)
    pat_shot = re.compile(r"\\screenshot(?:\[[^\]]*\])?\s*\{")
    pos_s = 0
    while True:
        m = pat_shot.search(s, pos_s)
        if not m:
            break
        # Check if immediately preceded by \verb<delim>
        if m.start() >= 6 and re.search(r"\\verb[^a-zA-Z\s]$", s[max(0, m.start() - 10) : m.start()]):
            pos_s = m.end()
            continue
        name, j = read_balanced(s, m.end() - 1)
        while j < len(s) and s[j].isspace():
            j += 1
        cap, j = read_balanced(s, j)
        s = s[: m.start()] + stash_block(render_screenshot(name.strip(), cap, available_pngs, lang, eq_labels)) + s[j:]
        pos_s = m.start()

    # 7. \begin{figure}...\end{figure}
    while r"\begin{figure}" in s:
        idx = s.find(r"\begin{figure}")
        j = idx + len(r"\begin{figure}")
        if j < len(s) and s[j] == "[":
            _, j = read_balanced(s, j, "[", "]")
        body, end = find_env_end(s, j, "figure")
        # Extract caption
        cap_html = ""
        cm = re.search(r"\\caption\s*\{", body)
        if cm:
            cap_tex, _ = read_balanced(body, cm.end() - 1)
            cap_html = clean_inline_tex(cap_tex, eq_labels)
        if r"\begin{tikzpicture}" in body:
            tidx = body.find(r"\begin{tikzpicture}")
            tj = tidx + len(r"\begin{tikzpicture}")
            if tj < len(body) and body[tj] == "[":
                _, tj = read_balanced(body, tj, "[", "]")
            tikz_body, _ = find_env_end(body, tj, "tikzpicture")
            frag = extract_tikz_diagram(tikz_body, cap_html)
        else:
            frag = convert_body(body, available_pngs, lang, eq_labels, blocks)
        s = s[:idx] + stash_block(frag) + s[end:]

    # 8. \begin{center}...\end{center} containing tikzpicture
    pos = 0
    while True:
        idx = s.find(r"\begin{center}", pos)
        if idx == -1:
            break
        body, end = find_env_end(s, idx + len(r"\begin{center}"), "center")
        if r"\begin{tikzpicture}" in body:
            tidx = body.find(r"\begin{tikzpicture}")
            tj = tidx + len(r"\begin{tikzpicture}")
            if tj < len(body) and body[tj] == "[":
                _, tj = read_balanced(body, tj, "[", "]")
            tikz_body, tend = find_env_end(body, tj, "tikzpicture")
            after_tikz = body[tend:].strip()
            cap_html = clean_inline_tex(after_tikz, eq_labels) if after_tikz else ""
            frag = extract_tikz_diagram(tikz_body, cap_html)
            s = s[:idx] + stash_block(frag) + s[end:]
            pos = idx
        else:
            # Unwrap non-tikz center
            s = s[:idx] + "\n" + body + "\n" + s[end:]
            pos = idx

    # 9. Standalone \begin{tikzpicture}...\end{tikzpicture}
    while r"\begin{tikzpicture}" in s:
        idx = s.find(r"\begin{tikzpicture}")
        j = idx + len(r"\begin{tikzpicture}")
        if j < len(s) and s[j] == "[":
            _, j = read_balanced(s, j, "[", "]")
        tikz_body, end = find_env_end(s, j, "tikzpicture")
        s = s[:idx] + stash_block(extract_tikz_diagram(tikz_body, "")) + s[end:]

    # 10. \begin{table}...\end{table}
    while r"\begin{table}" in s:
        idx = s.find(r"\begin{table}")
        j = idx + len(r"\begin{table}")
        if j < len(s) and s[j] == "[":
            _, j = read_balanced(s, j, "[", "]")
        body, end = find_env_end(s, j, "table")
        cap_html = ""
        cm = re.search(r"\\caption\s*\{", body)
        if cm:
            cap_tex, _ = read_balanced(body, cm.end() - 1)
            cap_html = clean_inline_tex(cap_tex, eq_labels)
        if r"\begin{tabular}" in body:
            tidx = body.find(r"\begin{tabular}")
            tj = tidx + len(r"\begin{tabular}")
            if tj < len(body) and body[tj] == "{":
                _, tj = read_balanced(body, tj)
            tbody, _ = find_env_end(body, tj, "tabular")
            frag = render_table(tbody, cap_html, eq_labels)
        else:
            frag = convert_body(body, available_pngs, lang, eq_labels, blocks)
        s = s[:idx] + stash_block(frag) + s[end:]

    # 11. Standalone tabular / longtable
    for env in ("longtable", "tabular"):
        tok = f"\\begin{{{env}}}"
        while tok in s:
            idx = s.find(tok)
            j = idx + len(tok)
            if j < len(s) and s[j] == "[":
                _, j = read_balanced(s, j, "[", "]")
            if j < len(s) and s[j] == "{":
                _, j = read_balanced(s, j)
            tbody, end = find_env_end(s, j, env)
            cap_html = ""
            cm = re.search(r"\\caption\s*\{", tbody)
            if cm:
                cap_tex, _ = read_balanced(tbody, cm.end() - 1)
                cap_html = clean_inline_tex(cap_tex, eq_labels)
            s = s[:idx] + stash_block(render_table(tbody, cap_html, eq_labels)) + s[end:]

    # 12. Callout environments: tipbox, warnbox, exercise, helpmapping
    for env, css_cls in (
        ("tipbox", "note"),
        ("warnbox", "note"),
        ("exercise", "note"),
        ("helpmapping", "note"),
    ):
        tok = f"\\begin{{{env}}}"
        while tok in s:
            idx = s.find(tok)
            body, end = find_env_end(s, idx + len(tok), env)
            inner = convert_body(body, available_pngs, lang, eq_labels, blocks)
            s = s[:idx] + stash_block(f'<aside class="{css_cls}">{inner}</aside>') + s[end:]

    # 13. Unwrap layout-only environments: sloppypar, minipage
    for env in ("sloppypar", "minipage"):
        tok = f"\\begin{{{env}}}"
        while tok in s:
            idx = s.find(tok)
            j = idx + len(tok)
            while j < len(s) and s[j] in "[{":
                if s[j] == "[":
                    _, j = read_balanced(s, j, "[", "]")
                else:
                    _, j = read_balanced(s, j, "{", "}")
            body, end = find_env_end(s, j, env)
            s = s[:idx] + "\n" + body + "\n" + s[end:]

    # 14. Lists: itemize, enumerate, description
    for env in ("itemize", "enumerate", "description"):
        tok = f"\\begin{{{env}}}"
        while tok in s:
            idx = s.find(tok)
            j = idx + len(tok)
            if j < len(s) and s[j] == "[":
                _, j = read_balanced(s, j, "[", "]")
            body, end = find_env_end(s, j, env)
            items = split_items(body)
            if env == "description":
                parts = []
                for opt, ibody in items:
                    dt = f"<dt>{clean_inline_tex(opt or '', eq_labels)}</dt>" if opt else ""
                    dd_inner = convert_body(ibody, available_pngs, lang, eq_labels, blocks)
                    parts.append(f"{dt}<dd>{dd_inner}</dd>")
                frag = f"<dl>{''.join(parts)}</dl>"
            else:
                tag = "ul" if env == "itemize" else "ol"
                lis = []
                for opt, ibody in items:
                    prefix = f"<strong>{clean_inline_tex(opt, eq_labels)}</strong> " if opt else ""
                    inner = convert_body(ibody, available_pngs, lang, eq_labels, blocks)
                    # Unwrap single <p> inside <li>
                    m_p = re.fullmatch(r"<p>(.*)</p>", inner.strip(), flags=re.S)
                    if m_p:
                        inner = m_p.group(1)
                    lis.append(f"<li>{prefix}{inner}</li>")
                frag = f"<{tag}>{''.join(lis)}</{tag}>"
            s = s[:idx] + stash_block(frag) + s[end:]

    # 15. Headings: \chapter, \section, \subsection, \subsubsection, \paragraph
    heading_map = [
        (r"\chapter", "h1"),
        (r"\section", "h2"),
        (r"\subsection", "h3"),
        (r"\subsubsection", "h4"),
    ]
    for macro, tag in heading_map:
        pat = re.compile(re.escape(macro) + r"\*?\s*(?:\[[^\]]*\])?\s*\{")
        while True:
            m = pat.search(s)
            if not m:
                break
            title, j = read_balanced(s, m.end() - 1)
            s = s[: m.start()] + stash_block(f"<{tag}>{clean_inline_tex(title, eq_labels)}</{tag}>") + s[j:]

    # \paragraph{title} -> inline bold prefix
    pat_para = re.compile(r"\\paragraph\*?\s*\{")
    while True:
        m = pat_para.search(s)
        if not m:
            break
        title, j = read_balanced(s, m.end() - 1)
        s = s[: m.start()] + f"\\textbf{{{title}}} " + s[j:]

    # 16. Split into paragraphs on blank lines
    out_parts: list[str] = []
    for chunk in re.split(r"\n\s*\n+", s):
        chunk = chunk.strip()
        if not chunk:
            continue
        m_blk = re.fullmatch(r"\x02BLK(\d+)\x02", chunk)
        if m_blk:
            out_parts.append(blocks[int(m_blk.group(1))])
            continue
        # Handle chunks that mix inline text and block placeholders
        sub_tokens = re.split(r"(\x02BLK\d+\x02)", chunk)
        for tok_s in sub_tokens:
            tok_s = tok_s.strip()
            if not tok_s:
                continue
            m_b = re.fullmatch(r"\x02BLK(\d+)\x02", tok_s)
            if m_b:
                out_parts.append(blocks[int(m_b.group(1))])
            else:
                rendered = clean_inline_tex(tok_s, eq_labels)
                if rendered:
                    out_parts.append(f"<p>{rendered}</p>")

    return "\n".join(out_parts)


def extract_chapter_title(tex_src: str) -> str:
    m = re.search(r"\\chapter\*?\s*(?:\[[^\]]*\])?\s*\{", tex_src)
    if not m:
        return "Chapter"
    raw, _ = read_balanced(tex_src, m.end() - 1)
    return re.sub(r"<[^>]+>", "", clean_inline_tex(raw)).strip()


def collect_equation_labels(tex_src: str) -> dict[str, int]:
    labels: dict[str, int] = {}
    num = 0
    for m in re.finditer(r"\\begin\{equation\}(.*?)\\end\{equation\}", tex_src, flags=re.S):
        num += 1
        lm = re.search(r"\\label\{([^}]+)\}", m.group(1))
        if lm:
            labels[lm.group(1).strip()] = num
    return labels


# Per-book cross-reference table, set by build_all() before rendering each
# book (labels are identical in all 9 languages; zh is canonical).
REF_LABELS: dict[str, str] = {}


def collect_ref_labels(manual_root: Path, book: str) -> dict[str, str]:
    """Build label -> display-number table for one book (audit W2).

    Chapter numbers follow <book>/zh/main.tex \\input order, counting only
    numbered \\chapter (\\chapter* such as arrangement ch00-plan does not
    increment, matching the PDF TOC). sec: labels resolve to
    chapter.section(.subsection); fig:/tab: labels to chapter.figure/table
    index in source order (counting \\begin{figure}/\\screenshot and
    \\begin{table}/\\begin{longtable}); \\section* is unnumbered and
    does not increment. Labels in an unnumbered chapter map to its title.
    """
    labels: dict[str, str] = {}
    main_tex = manual_root / book / "zh" / "main.tex"
    stems: list[str] = []
    if main_tex.exists():
        stems = re.findall(r"\\input\{chapters/([^}]+)\}", main_tex.read_text(encoding="utf-8"))
    if not stems:
        stems = canonical_chapter_stems(manual_root, book)
    # Labels are near-identical across languages, but not exactly: a few
    # sec:/tab: labels exist only in the non-zh sources (e.g. user-guide
    # sec:ch04-zoom is absent from zh). Walk every language and merge so a
    # label defined in any language resolves (first wins; numbering is
    # language-independent by construction).
    chap_no = 0
    token_re = re.compile(
        r"\\(section|subsection|subsubsection)(?![a-zA-Z*])"
        r"|\\begin\{(figure|table|longtable)\}"
        r"|\\screenshot\{[^}]*\}"
        r"|\\label\{([^}]+)\}"
    )
    for stem in stems:
        for lang in LANGS:
            tex_path = manual_root / book / lang / "chapters" / f"{stem}.tex"
            if not tex_path.exists():
                continue
            raw = strip_latex_comments(tex_path.read_text(encoding="utf-8"))
            cm = re.search(r"\\chapter\*?\s*(?:\[[^\]]*\])?\s*\{", raw)
            numbered = bool(cm) and not cm.group(0).startswith("\\chapter*")
            title = extract_chapter_title(raw)
            sec = sub = subsub = 0
            fig = tab = 0
            # Chapter number comes from the zh walk only (all languages share
            # the main.tex order); count it once per stem.
            if lang == "zh" and numbered:
                chap_no += 1
            for m in token_re.finditer(raw):
                if m.group(1) == "section":
                    sec += 1
                    sub = subsub = 0
                elif m.group(1) == "subsection":
                    sub += 1
                    subsub = 0
                elif m.group(1) == "subsubsection":
                    subsub += 1
                elif m.group(2) == "figure" or m.group(0).startswith("\\screenshot"):
                    fig += 1
                elif m.group(2) in ("table", "longtable"):
                    tab += 1
                elif m.group(3) is not None:
                    lbl = m.group(3).strip()
                    if lbl in labels:
                        continue
                    if lbl.startswith(("ch:", "chap:")):
                        labels[lbl] = str(chap_no) if numbered else title
                    elif lbl.startswith("sec:"):
                        # A label before the first \section resolves to the
                        # chapter number in LaTeX (e.g. sec:sound-and-pitch).
                        if sec == 0:
                            num = str(chap_no)
                        else:
                            num = f"{chap_no}.{sec}"
                            if sub:
                                num += f".{sub}"
                            if subsub:
                                num += f".{subsub}"
                        labels[lbl] = num if numbered else title
                    elif lbl.startswith("fig:"):
                        labels[lbl] = f"{chap_no}.{fig}" if numbered else title
                    elif lbl.startswith("tab:"):
                        labels[lbl] = f"{chap_no}.{tab}" if numbered else title
    return labels


def lang_switcher_script(current_lang: str, filename: str) -> str:
    return (
        "<script>\n"
        f'(function(){{var AVAILABLE=["zh","en","es","pt-BR","ru","ko","de","ja","fr"];var CURRENT="{current_lang}";var FILE="{filename}";function norm(v){{if(!v)return null;v=String(v).toLowerCase();if(v==="pt"||v==="pt-br")return "pt-BR";var b=v.split("-")[0];if(AVAILABLE.indexOf(b)>=0)return b;return null;}}function fromPath(){{try{{var parts=location.pathname.split("/");return norm(parts[parts.length-2]);}}catch(e){{return null;}}}}function pref(){{var w=fromPath();if(w)return w;try{{var u=norm(new URLSearchParams(location.search).get("lang"));if(u)return u;}}catch(e){{}}try{{var s=norm(localStorage.getItem("yeban-lang"));if(s)return s;}}catch(e){{}}var ls=navigator.languages||[navigator.language];for(var i=0;i<ls.length;i++){{var q=norm(ls[i]);if(q)return q;}}return "en";}}var p=pref();if(p!==CURRENT){{location.replace("../"+p+"/"+FILE+location.hash);return;}}var sel=document.getElementById("doc-lang");if(sel){{sel.value=CURRENT;sel.addEventListener("change",function(){{try{{localStorage.setItem("yeban-lang",sel.value==="pt-BR"?"pt":sel.value);}}catch(e){{}}location.href="../"+sel.value+"/"+FILE+location.hash;}});}}}})();\n'
        "</script>"
    )


def lang_select_html() -> str:
    opts = "\n".join(f'<option value="{code}">{label}</option>' for code, label in LANG_LABELS)
    return f'<label class="doc-lang-label">语言 / Language <select id="doc-lang">{opts}</select></label>'


def sidebar_html(book: str, lang: str, chapters: list[tuple[str, str]], current_stem: str | None) -> str:
    items = []
    for stem, title in chapters:
        cls = ' class="is-current"' if stem == current_stem else ""
        aria = ' aria-current="page"' if stem == current_stem else ""
        items.append(f'<li{cls}><a href="{stem}.html"{aria}>{html.escape(title)}</a></li>')
    return (
        '<aside class="manual-sidebar" id="manual-sidebar">'
        f'<div class="manual-sidebar-title">{html.escape(BOOK_TITLES[book][lang])}</div>'
        f'<ol class="manual-sidebar-list">{"".join(items)}</ol>'
        "</aside>"
    )


def sidebar_script() -> str:
    return (
        "<script>\n"
        "(function(){var shell=document.querySelector('.manual-shell');var btn=document.getElementById('manual-sidebar-toggle');if(!shell||!btn)return;"
        "function set(collapsed){shell.classList.toggle('sidebar-collapsed',collapsed);btn.setAttribute('aria-expanded',collapsed?'false':'true');try{localStorage.setItem('yeban-help-sidebar',collapsed?'collapsed':'open');}catch(e){}}"
        "var saved=null;try{saved=localStorage.getItem('yeban-help-sidebar');}catch(e){}"
        "set(saved==='collapsed'||(!saved&&window.matchMedia('(max-width: 900px)').matches));"
        "btn.addEventListener('click',function(){set(!shell.classList.contains('sidebar-collapsed'));});})();\n"
        "</script>"
    )


def build_chapter_page(
    book: str,
    lang: str,
    stem: str,
    title: str,
    body_html: str,
    prev_ch: tuple[str, str] | None,
    next_ch: tuple[str, str] | None,
    chapters: list[tuple[str, str]],
) -> str:
    book_title = BOOK_TITLES[book][lang]
    home_lbl = NAV_HOME_LABEL[lang]
    filename = f"{stem}.html"
    prev_html = f'<a href="{prev_ch[0]}.html">← {html.escape(prev_ch[1])}</a>' if prev_ch else "<span></span>"
    next_html = f'<a href="{next_ch[0]}.html">{html.escape(next_ch[1])} →</a>' if next_ch else "<span></span>"
    return (
        "<!DOCTYPE html>\n"
        f'<html lang="{HTML_LANG[lang]}" data-theme="light">\n'
        '<head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">\n'
        + GTM_HEAD
        + f"<title>{html.escape(title)} — {html.escape(book_title)} — 夜半 Yeban</title>\n"
        + f'<meta name="description" content="{html.escape(title)} — {html.escape(book_title)} — 夜半 Yeban">\n'
        + f'<link rel="canonical" href="https://yeban.wangda.today/help/{book}/{lang}/{stem}.html">\n'
        + "".join(
            f'<link rel="alternate" hreflang="{HTML_LANG[lg]}" href="https://yeban.wangda.today/help/{book}/{lg}/{stem}.html">\n'
            for lg in LANGS
        )
        + f'<link rel="alternate" hreflang="x-default" href="https://yeban.wangda.today/help/{book}/en/{stem}.html">\n'
        '<link rel="stylesheet" href="/assets/css/site.css"><link rel="stylesheet" href="/help/manual.css"></head>\n'
        "<body>"
        + GTM_BODY
        + '<div class="manual-shell">\n'
        f'<button class="manual-sidebar-toggle" id="manual-sidebar-toggle" type="button" aria-controls="manual-sidebar" aria-expanded="true">{html.escape(CHAPTER_NAV_LABEL[lang])}</button>\n'
        f"{sidebar_html(book, lang, chapters, stem)}\n"
        '<main class="manual-page">\n'
        f'<nav class="manual-nav"><a href="/help/">{html.escape(home_lbl)}</a> · <a href="index.html">{html.escape(book_title)}</a> {lang_select_html()}</nav>\n'
        f"{body_html}\n"
        f'<nav class="manual-pager">{prev_html}{next_html}</nav>\n'
        f"</main></div>{sidebar_script()}{lang_switcher_script(lang, filename)}</body></html>\n"
    )


def build_index_page(book: str, lang: str, chapters: list[tuple[str, str]]) -> str:
    book_title = BOOK_TITLES[book][lang]
    home_lbl = NAV_HOME_LABEL[lang]
    pdf_lbl = PDF_DOWNLOAD_LABEL[lang]
    toc_items = "\n".join(f'<li><a href="{stem}.html">{html.escape(title)}</a></li>' for stem, title in chapters)
    return (
        "<!DOCTYPE html>\n"
        f'<html lang="{HTML_LANG[lang]}" data-theme="light">\n'
        '<head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">\n'
        + GTM_HEAD
        + f"<title>{html.escape(book_title)} — 夜半 Yeban</title>\n"
        + f'<meta name="description" content="{html.escape(book_title)} — 夜半 Yeban">\n'
        + f'<link rel="canonical" href="https://yeban.wangda.today/help/{book}/{lang}/">\n'
        + "".join(
            f'<link rel="alternate" hreflang="{HTML_LANG[lg]}" href="https://yeban.wangda.today/help/{book}/{lg}/">\n'
            for lg in LANGS
        )
        + f'<link rel="alternate" hreflang="x-default" href="https://yeban.wangda.today/help/{book}/en/">\n'
        '<link rel="stylesheet" href="/assets/css/site.css"><link rel="stylesheet" href="/help/manual.css"></head>\n'
        "<body>"
        + GTM_BODY
        + '<div class="manual-shell">\n'
        f'<button class="manual-sidebar-toggle" id="manual-sidebar-toggle" type="button" aria-controls="manual-sidebar" aria-expanded="true">{html.escape(CHAPTER_NAV_LABEL[lang])}</button>\n'
        f"{sidebar_html(book, lang, chapters, None)}\n"
        '<main class="manual-page">\n'
        f'<nav class="manual-nav"><a href="/help/">{html.escape(home_lbl)}</a> {lang_select_html()}</nav>\n'
        f"<h1>{html.escape(book_title)}</h1>\n"
        f'<p><a href="/help/pdf/yeban-manual-{book}-{lang}.pdf">{html.escape(pdf_lbl)}</a></p>\n'
        f'<ol class="manual-toc">{toc_items}</ol>\n'
        f"</main></div>{sidebar_script()}{lang_switcher_script(lang, 'index.html')}</body></html>\n"
    )


def canonical_chapter_stems(manual_root: Path, book: str) -> list[str]:
    stems = sorted(p.stem for p in (manual_root / book / "zh" / "chapters").glob("*.tex"))
    if book == "music-theory":
        stems = [s for s in stems if s != "10-supplement"]
    return stems


def build_all(manual_root: Path, help_root: Path) -> None:
    total_pages = 0
    for book in BOOKS:
        REF_LABELS.clear()
        REF_LABELS.update(collect_ref_labels(manual_root, book))
        fig_src = manual_root / book / "figures"
        available_pngs = {p.stem for p in fig_src.glob("*.png")}
        stems = canonical_chapter_stems(manual_root, book)

        for lang in LANGS:
            out_dir = help_root / book / lang
            out_dir.mkdir(parents=True, exist_ok=True)

            # Sync figures/ PNGs from manual_root
            out_fig = out_dir / "figures"
            out_fig.mkdir(parents=True, exist_ok=True)
            for png in fig_src.glob("*.png"):
                dst = out_fig / png.name
                if not dst.exists():
                    shutil.copy2(png, dst)

            # Remove stale non-canonical chapter HTML files (e.g. outline.html / terminology.html)
            valid_htmls = {f"{s}.html" for s in stems} | {"index.html"}
            for existing in out_dir.glob("*.html"):
                if existing.name not in valid_htmls:
                    existing.unlink()

            # Remove stale make4ht artifacts (main.css / main*.png etc.) if any
            for stale_css in out_dir.glob("main.css"):
                stale_css.unlink()

            # First pass: read sources & titles
            chapters_data: list[tuple[str, str, str, dict[str, int]]] = []
            for stem in stems:
                tex_path = manual_root / book / lang / "chapters" / f"{stem}.tex"
                if not tex_path.exists():
                    raise FileNotFoundError(f"Missing chapter source: {tex_path}")
                raw = strip_latex_comments(tex_path.read_text(encoding="utf-8"))
                # Inject ch05-record-panel in user-guide zh/en if missing from .tex
                if (
                    book == "user-guide"
                    and stem == "ch05-recording-audio"
                    and lang in CH05_RECORD_PANEL_CAPTIONS
                    and "ch05-record-panel" not in raw
                ):
                    cap = CH05_RECORD_PANEL_CAPTIONS[lang]
                    raw = re.sub(
                        r"(\\section\{[^}]+\})",
                        rf"\1\n\n\\screenshot{{ch05-record-panel}}{{{cap}}}\n",
                        raw,
                        count=1,
                    )
                # Inject sfz-load-report in instruments en if missing from .tex
                if (
                    book == "instruments"
                    and stem == "04-sampling-sfz"
                    and lang in SFZ_LOAD_REPORT_CAPTIONS
                    and "sfz-load-report" not in raw
                ):
                    cap = SFZ_LOAD_REPORT_CAPTIONS[lang]
                    raw = re.sub(
                        r"(\\section\{[^}]+\})",
                        rf"\1\n\n\\screenshot{{sfz-load-report}}{{{cap}}}\n",
                        raw,
                        count=1,
                    )
                title = extract_chapter_title(raw)
                eq_labels = collect_equation_labels(raw)
                chapters_data.append((stem, title, raw, eq_labels))

            toc_pairs = [(s, t) for s, t, _, _ in chapters_data]
            (out_dir / "index.html").write_text(build_index_page(book, lang, toc_pairs), encoding="utf-8")

            for idx, (stem, title, raw, eq_labels) in enumerate(chapters_data):
                body_html = convert_body(raw, available_pngs, lang, eq_labels)
                prev_ch = toc_pairs[idx - 1] if idx > 0 else None
                next_ch = toc_pairs[idx + 1] if idx + 1 < len(toc_pairs) else None
                page = build_chapter_page(book, lang, stem, title, body_html, prev_ch, next_ch, toc_pairs)
                (out_dir / f"{stem}.html").write_text(page, encoding="utf-8")
                total_pages += 1

    print(f"build-help-html OK: generated {total_pages} chapter pages + {len(BOOKS) * len(LANGS)} index pages")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--manual-root", required=True, type=Path, help="Path to docs/manual-latex on main")
    ap.add_argument("--help-root", type=Path, default=Path(__file__).resolve().parent.parent / "public" / "help")
    args = ap.parse_args()
    build_all(args.manual_root.resolve(), args.help_root.resolve())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
