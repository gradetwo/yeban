#!/usr/bin/env python3
"""夜半 MCP stdio 驱动：单进程会话内逐条 JSON-RPC 调用，全部回执落盘 calls.jsonl。

用法:
  python3 mcp_run.py <binary> probe <outdir>
  python3 mcp_run.py <binary> run   <outdir> <seq.json>

seq.json 是 JSON 数组，每项形如 {"label": "...", "method": "tools/call",
"params": {"name": "yeban_xxx", "arguments": {...}}}。id 由本脚本按序分配。
"""
import json, sys, subprocess, os

MCP = sys.argv[1]
MODE = sys.argv[2]
OUTDIR = sys.argv[3] if len(sys.argv) > 3 else "."
os.makedirs(OUTDIR, exist_ok=True)

proc = subprocess.Popen(
    [MCP, "--stdio"],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    text=True, bufsize=1,
)
calls_path = os.path.join(OUTDIR, "calls.jsonl")
log = open(calls_path, "a", encoding="utf-8")

seq_id = 0

def call(method, params, label=""):
    global seq_id
    seq_id += 1
    req = {"jsonrpc": "2.0", "id": seq_id, "method": method}
    if params is not None:
        req["params"] = params
    proc.stdin.write(json.dumps(req, ensure_ascii=False) + "\n")
    proc.stdin.flush()
    raw = proc.stdout.readline()
    rec = {"step": seq_id, "label": label, "req": req, "resp_raw": raw.strip()}
    try:
        rec["resp"] = json.loads(raw)
    except Exception:
        rec["resp"] = None
    log.write(json.dumps(rec, ensure_ascii=False) + "\n")
    log.flush()
    return rec

def brief(rec):
    r = rec.get("resp") or {}
    if "error" in r:
        return "ERR " + json.dumps(r["error"], ensure_ascii=False)[:220]
    res = r.get("result", {})
    if isinstance(res, dict) and "content" in res:
        txt = " | ".join(c.get("text", "") for c in res["content"] if c.get("type") == "text")
        return "OK " + txt[:260].replace("\n", " ")
    return "OK " + json.dumps(res, ensure_ascii=False)[:260]

# 握手（stdio 通道 LocalProcess，不需要 Authorization）
call("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                    "clientInfo": {"name": "yeban-mcp-probe", "version": "1.0"}}, "initialize")

if MODE == "probe":
    rec = call("tools/list", {}, "tools/list")
    with open(os.path.join(OUTDIR, "tools_list.json"), "w", encoding="utf-8") as f:
        json.dump(rec.get("resp"), f, ensure_ascii=False, indent=1)
    print("tools/list ->", brief(rec)[:400])
else:
    seq = json.load(open(sys.argv[4], encoding="utf-8"))
    for item in seq:
        rec = call(item.get("method", "tools/call"), item.get("params"), item.get("label", ""))
        print("[%02d] %-28s %s" % (rec["step"], item.get("label", ""), brief(rec)))

try:
    proc.stdin.close()
except Exception:
    pass
try:
    proc.wait(timeout=15)
except Exception:
    proc.kill()
log.close()
err = proc.stderr.read()
if err.strip():
    with open(os.path.join(OUTDIR, "mcp_stderr.log"), "a", encoding="utf-8") as f:
        f.write(err)
print("DONE calls=%d -> %s" % (seq_id, calls_path))
