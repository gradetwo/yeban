#!/usr/bin/env python3
"""翻页拉全 tools/list，统计工具总数与每页大小。"""
import json, sys, subprocess

MCP = sys.argv[1]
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
with open("/workspace/t-fix-995/05_日志/tools_all.json", "w", encoding="utf-8") as f:
    json.dump(all_tools, f, ensure_ascii=False, indent=1)
proc.stdin.close()
proc.wait(timeout=10)
