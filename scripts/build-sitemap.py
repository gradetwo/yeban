#!/usr/bin/env python3
"""Regenerate public/sitemap.xml from the deployed tree (audit W6).

Covers / , /help/ , every per-book per-language index and every chapter
page under public/help/. The stale /?lang=en entry (a dead link: no such
file is served) is deliberately absent; every listed URL must exist as a
file under public/ (check-site C6 enforces this).
"""

from __future__ import annotations

import sys
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parent.parent
PUBLIC = ROOT / "public"
BASE = "https://yeban.wangda.today"


def main() -> int:
    urls: list[tuple[str, str]] = [("/", "1.0"), ("/help/", "0.9")]
    pdf_index = PUBLIC / "help" / "pdf" / "index.html"
    if pdf_index.exists():
        urls.append(("/help/pdf/", "0.8"))
    if (PUBLIC / "download" / "index.html").exists():
        urls.append(("/download/", "0.8"))
    for index in sorted((PUBLIC / "help").glob("*/*/index.html")):
        rel = index.relative_to(PUBLIC).as_posix()
        urls.append((f"/{rel[:-len('index.html')]}", "0.8"))
    for page in sorted((PUBLIC / "help").glob("*/*/*.html")):
        if page.name == "index.html":
            continue
        rel = page.relative_to(PUBLIC).as_posix()
        urls.append((f"/{rel}", "0.7"))
    lines = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">',
    ]
    for loc, priority in urls:
        lines.append("  <url>")
        lines.append(f"    <loc>{escape(BASE + loc)}</loc>")
        lines.append("    <changefreq>weekly</changefreq>")
        lines.append(f"    <priority>{priority}</priority>")
        lines.append("  </url>")
    lines.append("</urlset>")
    (PUBLIC / "sitemap.xml").write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"sitemap OK: {len(urls)} urls")
    return 0


if __name__ == "__main__":
    sys.exit(main())
