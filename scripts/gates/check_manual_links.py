#!/usr/bin/env python3
# 入口（T-FIX-2019670 登记）：入口：python3 scripts/gates/check_manual_quality.py --check-links 调起（脚本内 :1140 按路径调用）。CI：经手册质量门，可选开关。
"""Check external URLs in docs/manual-latex/ for reachability.

Usage:
    python3 scripts/gates/check_manual_links.py [--volume arrangement] [--timeout 10] [--workers 16] [--use-env-proxy] [--self-test]

Exit policy: an HTTP status >= 400 is a *content* defect and fails the gate. A
transport-level failure (DNS, ``Network is unreachable``, TLS handshake timeout,
``SSL: WRONG_VERSION_NUMBER`` from a TLS-intercepting egress proxy,
``Connection reset``, ``Remote end closed connection without response``) only
means *this box* has no egress to that host, so it is reported as
``unknown (no egress)`` and does not fail the gate unless ``--strict-network``
is passed. Issue 96840: an offline/proxied box previously reported 80/80
unknown as red.

Loopback URLs (``localhost``, ``127.0.0.0/8``, ``::1``) are local service
addresses rather than external documentation links; they are skipped with an
explicit notice and never counted as ``unknown`` or ``--strict-network``
failures.

Proxy policy: the check ignores ``http_proxy`` / ``https_proxy`` / ``all_proxy``
from the environment by default, because a machine-local egress proxy turns every
blocked host into a false "unreachable" (issue 96840: 80/80 false reds on a box
whose proxy refuses CONNECT). Pass ``--use-env-proxy`` to opt back in.
"""

from __future__ import annotations

import argparse
import ipaddress
import re
import ssl
import sys
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from urllib.parse import urlsplit

URL_RE = re.compile(r"\\(?:url|href)\{([^}]+)\}")
UA = "Mozilla/5.0 (compatible; Google-Agent; +https://developers.google.com/crawling/docs/crawlers-fetchers/google-agent)"


def collect_urls(root: Path, volume: str | None) -> dict[str, list[str]]:
    url_map: dict[str, list[str]] = {}
    search_root = root / volume if volume else root
    for tex in sorted(search_root.rglob("*.tex")):
        if tex.name == "ch01-sample.tex":
            continue
        text = tex.read_text(encoding="utf-8")
        for url in URL_RE.findall(text):
            if url.startswith(("http://", "https://")):
                rel = tex.relative_to(root).as_posix()
                url_map.setdefault(url, []).append(rel)
    return url_map


def _make_opener(ctx: ssl.SSLContext, use_env_proxy: bool) -> urllib.request.OpenerDirector:
    """Build an opener; proxy env vars are ignored unless explicitly requested."""
    handlers: list[urllib.request.BaseHandler] = []
    if not use_env_proxy:
        handlers.append(urllib.request.ProxyHandler({}))
    handlers.append(urllib.request.HTTPSHandler(context=ctx))
    return urllib.request.build_opener(*handlers)


NETWORK_MARKERS = (
    "Network is unreachable",
    "handshake operation timed out",
    "timed out",
    "Name or service not known",
    "Temporary failure in name resolution",
    "Connection reset",
    "Connection refused",
    "UNEXPECTED_EOF_WHILE_READING",
    # TLS-intercepting egress proxy answering plain HTTP to a TLS ClientHello
    # (ISS-MY97S6GA-6027E5): unverifiable from this box, not a dead link.
    "WRONG_VERSION_NUMBER",
    "EOF occurred in violation of protocol",
    "Remote end closed connection without response",
)


def is_transport_error(err: str) -> bool:
    """True when the failure is this box having no egress, not a dead link."""
    return any(marker in err for marker in NETWORK_MARKERS)


def is_loopback_url(url: str) -> bool:
    """True for local service addresses that are not external manual links."""
    host = urlsplit(url).hostname
    if not host:
        return False
    if host.lower() == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def classify_result(code: int, err: str) -> str:
    """Classify a check_url() result as ok, bot_blocked, no_egress or hard_bad."""
    if 200 <= code < 400:
        return "ok"
    if code in (403, 429):
        return "bot_blocked"
    if code == 0 and is_transport_error(err):
        return "no_egress"
    return "hard_bad"


def check_url(url: str, timeout: float, use_env_proxy: bool = False) -> tuple[str, int, str]:
    ctx = ssl.create_default_context()
    opener = _make_opener(ctx, use_env_proxy)
    last_err = ""
    for method in ("HEAD", "GET"):
        req = urllib.request.Request(url, headers={"User-Agent": UA}, method=method)
        try:
            with opener.open(req, timeout=timeout) as resp:
                return url, int(resp.status), ""
        except urllib.error.HTTPError as exc:
            if method == "HEAD" and exc.code in (400, 403, 405, 501):
                last_err = str(exc)
                continue
            return url, int(exc.code), str(exc)
        except Exception as exc:  # noqa: BLE001
            last_err = str(exc)
            if method == "HEAD":
                continue
            return url, 0, last_err
    return url, 0, last_err or "request_failed"


def self_test() -> int:
    """Offline red/green checks for transport, HTTP and loopback classification."""
    remote_closed = "Remote end closed connection without response"
    cases = [
        ("RemoteDisconnected text is transport-level", is_transport_error(remote_closed), True),
        ("existing transport marker is transport-level", is_transport_error("Connection reset by peer"), True),
        ("HTTP 404 is not transport-level", is_transport_error("HTTP Error 404: Not Found"), False),
        ("HTTP 503 is not transport-level", is_transport_error("HTTP Error 503: Service Unavailable"), False),
        ("RemoteDisconnected code 0 classifies no_egress", classify_result(0, remote_closed), "no_egress"),
        (
            "SSL WRONG_VERSION_NUMBER is transport-level",
            is_transport_error(
                "<urlopen error [SSL: WRONG_VERSION_NUMBER] wrong version number (_ssl.c:1000)>"
            ),
            True,
        ),
        (
            "SSL WRONG_VERSION_NUMBER code 0 classifies no_egress",
            classify_result(
                0,
                "<urlopen error [SSL: WRONG_VERSION_NUMBER] wrong version number (_ssl.c:1000)>",
            ),
            "no_egress",
        ),
        ("HTTP 404 classifies hard_bad", classify_result(404, "HTTP Error 404: Not Found"), "hard_bad"),
        ("HTTP 503 classifies hard_bad", classify_result(503, "HTTP Error 503: Service Unavailable"), "hard_bad"),
        ("HTTP 429 classifies bot_blocked", classify_result(429, "HTTP Error 429: Too Many Requests"), "bot_blocked"),
        ("HTTP 200 classifies ok", classify_result(200, ""), "ok"),
        ("loopback 127.0.0.1 is skipped", is_loopback_url("http://127.0.0.1:8000"), True),
        ("loopback ::1 is skipped", is_loopback_url("http://[::1]:8000"), True),
        ("localhost is skipped", is_loopback_url("http://localhost:8000"), True),
        ("external host is checked", is_loopback_url("https://example.com/docs"), False),
    ]
    failures = [name for name, got, want in cases if got != want]
    if failures:
        for name in failures:
            print(f"[FAIL] {name}", file=sys.stderr)
        return 1
    print(f"[ok] check_manual_links --self-test: {len(cases)} classification case(s) passed")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify external URLs in docs/manual-latex.")
    parser.add_argument("--root", default="docs/manual-latex", help="Manual LaTeX root directory")
    parser.add_argument("--volume", default=None, help="Optional volume slug (e.g. arrangement)")
    parser.add_argument("--timeout", type=float, default=10.0, help="Per-request timeout seconds")
    parser.add_argument("--workers", type=int, default=16, help="Concurrent worker count")
    parser.add_argument(
        "--use-env-proxy",
        action="store_true",
        help="Honour http_proxy/https_proxy from the environment (default: ignore them)",
    )
    parser.add_argument(
        "--strict-network",
        action="store_true",
        help="Also fail on transport-level failures (for CI boxes that must have egress)",
    )
    parser.add_argument("--self-test", action="store_true", help="Run offline classification self-tests and exit")
    args = parser.parse_args()

    if args.self_test:
        return self_test()

    root = Path(args.root)
    if not root.is_dir():
        print(f"ERROR: manual root not found: {root}", file=sys.stderr)
        return 2

    url_map = collect_urls(root, args.volume)
    loopback_urls: list[str] = []
    check_urls: list[str] = []
    for url in sorted(url_map):
        (loopback_urls if is_loopback_url(url) else check_urls).append(url)

    results: list[tuple[str, int, str]] = []
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        futs = [
            pool.submit(check_url, u, args.timeout, args.use_env_proxy) for u in check_urls
        ]
        for fut in as_completed(futs):
            results.append(fut.result())

    results.sort(key=lambda item: (0 if 200 <= item[1] < 400 else 1, item[1], item[0]))
    ok_count = 0
    bot_blocked: list[tuple[str, int, str]] = []
    no_egress: list[tuple[str, int, str]] = []
    hard_bad: list[tuple[str, int, str]] = []
    for item in results:
        kind = classify_result(item[1], item[2])
        if kind == "ok":
            ok_count += 1
        elif kind == "bot_blocked":
            bot_blocked.append(item)
        elif kind == "no_egress":
            no_egress.append(item)
        else:
            hard_bad.append(item)

    print(
        f"Checked {len(results)} unique URL(s): {ok_count} OK, {len(hard_bad)} HTTP-failed, "
        f"{len(bot_blocked)} bot-blocked (403/429), "
        f"{len(no_egress)} unknown (no egress from this box)."
    )
    if loopback_urls:
        print(
            f"Skipped {len(loopback_urls)} loopback URL(s) (local service address, not an external link): "
            f"{', '.join(loopback_urls)}"
        )
    for url, code, err in results:
        status = f"HTTP {code}" if code else f"ERR ({err})"
        refs = ", ".join(url_map[url][:2])
        print(f"  [{status}] {url}  ({refs})")

    if bot_blocked:
        hosts = sorted({u.split("//", 1)[-1].split("/", 1)[0] for u, _, _ in bot_blocked})
        print(
            f"NOTE: {len(bot_blocked)} URL(s) returned HTTP 403/429 (WAF/rate-limit, not 404/410): "
            f"{', '.join(hosts)}. Pass --strict-network to fail on bot-blocked responses.",
            file=sys.stderr,
        )
    if no_egress:
        hosts = sorted({u.split("//", 1)[-1].split("/", 1)[0] for u, _, _ in no_egress})
        print(
            f"NOTE: {len(no_egress)} URL(s) could not be reached from this machine "
            f"(transport error, not HTTP status): {', '.join(hosts)}. "
            "Run with --use-env-proxy or from a networked box before blaming the docs.",
            file=sys.stderr,
        )
    if hard_bad or ((no_egress or bot_blocked) and args.strict_network):
        extra = ""
        if args.strict_network:
            extra = f" (+{len(no_egress)} no-egress, +{len(bot_blocked)} bot-blocked, --strict-network)"
        print(
            f"FAILED: {len(hard_bad)} unreachable URL(s) found{extra}.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
