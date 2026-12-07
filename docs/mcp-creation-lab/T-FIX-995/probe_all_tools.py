#!/usr/bin/env python3
"""翻页拉全 tools/list，统计工具总数与每页大小。

用法：python3 probe_all_tools.py <yeban-mcp 可执行文件> [--out-dir <目录>]
输出 tools_all.json 缺省写到脚本所在目录（仓库内相对路径），不再写仓库外绝对路径。
"""
import argparse
import json
import os
import subprocess

ap = argparse.ArgumentParser(description="翻页拉全 tools/list，统计工具总数与每页大小。")
ap.add_argument("mcp", help="yeban-mcp 可执行文件路径")
ap.add_argument("--out-dir", default=os.path.dirname(os.path.abspath(__file__)),
                help="tools_all.json 输出目录（缺省为脚本所在目录）")
args = ap.parse_args()

MCP = args.mcp
proc = subprocess.Popen([MCP, "--stdio"], stdin=subprocess.PIPE,
                        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                        text=True, bufsize=1)

def call(id, method, params=None):
    req = {"jsonrpc": "2.0", "id": id, "method": method}
    if params is not None:
        req["params"] = params
    proc.stdin.write(json.dumps(req, ensure_ascii=False) + "\n")
    proc.stdin.flush()
    return json.loads(proc.stdout.readline())

call(1, "initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                       "clientInfo": {"name": "probe", "version": "1"}})

all_tools = []
cursor = None
pages = []
i = 1
while True:
    i += 1
    params = {"cursor": cursor} if cursor else {}
    r = call(i, "tools/list", params)
    res = r.get("result", {})
    tools = res.get("tools", [])
    pages.append({"cursor_in": cursor, "count": len(tools),
                  "nextCursor": res.get("nextCursor")})
    all_tools.extend(tools)
    cursor = res.get("nextCursor")
    if not cursor:
        break

print("pages:", pages)
print("total tools:", len(all_tools))
names = [t.get("name") for t in all_tools]
print("unique:", len(set(names)))
print("names:", ", ".join(names))
out_path = os.path.join(args.out_dir, "tools_all.json")
with open(out_path, "w", encoding="utf-8") as f:
    json.dump(all_tools, f, ensure_ascii=False, indent=1)
print("wrote:", out_path)
proc.stdin.close()
proc.wait(timeout=10)
