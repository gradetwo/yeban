#!/usr/bin/env python3
"""从 `crates/yeban-mcp/src/tools.rs` 注册表生成 `docs/mcp/` 逐工具说明（T-FIX-2007618）。

为什么不直接吃 `tools/list`：`tools/list` 响应会按上下文预算把每条说明压到
≤125 字符（`tools.rs` 的 `compact_tool_description`，带尾部 `…`）。文档要的是
**完整**说明文案，所以本脚本直接读注册表源码：`TOOLS` 数组里的 `ToolSpec` 字面量、
参数构造器（`param` / `bounded_param` / `array_param` / `enum_param` /
`schema_param` / `aliased_param` / `enum_bounded_param`）的实参。

生成物**只由此脚本产出**，⛔ 不要手改 `docs/mcp/**`：

    python3 scripts/docs/mcp_tool_docs.py            # 生成
    python3 scripts/docs/mcp_tool_docs.py --check    # 漂移守卫（T-FIX-2019710，接 light + CI）
    python3 scripts/docs/mcp_tool_docs.py --self-test

默认列优先读注册表的结构化缺省（`ParamSpec.default` / `.with_default(ParamDefault::…)`,
与 `tools/list` 广播的 JSON Schema `default` 同源），按 JSON 值渲染；无常数缺省时
才从说明散文里摘「缺省/默认 …」片段并标『摘自说明』，摘不到写 `—（说明未给）`，
说明明说无固定缺省的写 `—（无固定缺省）`。散文摘取必须跳过连接词与标点碎片
（`缺省 = X` 取 X，⛔ 把 `=`/`为`/`⇒` 本身标成默认值，T-FIX-2020544）。
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TOOLS_RS = REPO / "crates" / "yeban-mcp" / "src" / "tools.rs"
SCHEMA = REPO / "schemas" / "mcp-tools.schema.json"
OUT = REPO / "docs" / "mcp"
TOOLS_DIR = OUT / "tools"

KIND_BRANCHES: dict[str, dict[str, dict]] = {}

#: 散文缺省摘取：连接词（= / 为 / 是 / :）不进捕获组；反引号值整段取，
#: 其余取到空白或句读为止。捕获后还要过碎片校验（见 `default_of`）。
DEFAULT_RE = re.compile(
    r"(?:缺省|默认)(?:值)?\s*(?:时)?\s*(?:=|为|是|:|：)?\s*"
    r"(`[^`]+`|<[^>]*>(?:\.[^\s，。；;)）]*)?|[^\s，。；;)）,、：:]{1,24})"
)

#: 摘到这些说明捕获的是连接词/标点碎片或动词短语，不是默认值
#: （如「缺省由 … 派生」「缺省不给 = …」「缺省读 `ENV`」）。
DEFAULT_FRAGMENTS = {
    "为", "是", "=", "⇒", "值", "值:", "值：", ",", "，", "。", "；", ":", "：",
    "(", "（", "由", "不给", "读", "时为", "不绑", "创建",
}

#: 构造器实参位置（名称 → 各参数的角色）
HELPERS = {
    "param": ["name", "type", "required", "doc"],
    "bounded_param": ["name", "type", "required", "doc", "min", "max"],
    "array_param": ["name", "required", "doc"],
    "array_param_extra": ["name", "required", "doc"],
    "enum_param": ["name", "required", "doc"],
    "enum_bounded_param": ["name", "required", "doc", "enum", "min", "max"],
    "schema_param": ["name", "type", "required", "doc"],
    "aliased_typed_param": ["name", "type", "required", "doc", "aliases"],
    "aliased_param": ["name", "required", "doc", "aliases"],
    "aliased_integer_param": ["name", "required", "doc", "aliases"],
}

SCOPE = {
    "UiRead": "ui:read",
    "UiScreenshot": "ui:screenshot",
    "UiInject": "ui:inject",
    "AppSave": "app:save",
    "AppReloadEngine": "app:reload-engine",
    "AppAdmin": "app:admin",
}
SIDE_EFFECT = {
    "ReadOnly": "read-only",
    "ProjectState": "project-state",
    "SessionState": "session-state",
    "Disk": "disk",
    "External": "external",
}


def decode_rust_string(raw: str) -> str:
    out = []
    i = 0
    while i < len(raw):
        ch = raw[i]
        if ch != "\\":
            out.append(ch)
            i += 1
            continue
        nxt = raw[i + 1] if i + 1 < len(raw) else ""
        if nxt == "\n":  # Rust 反斜杠续行：吞掉换行与前导空白
            i += 2
            while i < len(raw) and raw[i] in " \t\n\r":
                i += 1
            continue
        out.append({"n": "\n", "t": "\t", '"': '"', "\\": "\\", "'": "'"}.get(nxt, nxt))
        i += 2
    return "".join(out)


def string_at(text: str, i: int) -> tuple[str, int]:
    """从 `text[i]`（必须是引号或 r"）读一个 Rust 字符串字面量，返回 (解码值, 结束位置)。"""
    while text[i] in " \t\r\n":
        i += 1
    if text[i] == "r":
        j = i + 1
        hashes = 0
        while text[j] == "#":
            hashes += 1
            j += 1
        assert text[j] == '"'
        end = text.index('"' + "#" * hashes, j + 1)
        return text[j + 1 : end], end + 1 + hashes
    assert text[i] == '"'
    j = i + 1
    while text[j] != '"':
        j += 2 if text[j] == "\\" else 1
    return decode_rust_string(text[i + 1 : j]), j + 1


def balanced(text: str, i: int, open_ch: str, close_ch: str) -> int:
    """`text[i]` 是 open_ch，返回匹配的 close_ch 之后的位置（跳过字符串）。"""
    depth = 0
    while i < len(text):
        ch = text[i]
        if ch == '"':
            _, i = string_at(text, i)
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    raise ValueError("括号不平衡")


def split_args(body: str) -> list[str]:
    args, depth, start, i = [], 0, 0, 0
    while i < len(body):
        ch = body[i]
        if ch == '"' or (ch == "r" and body[i + 1 : i + 2] in ('"', "#")):
            _, i = string_at(body, i)
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif ch == "," and depth == 0:
            args.append(body[start:i].strip())
            start = i + 1
        i += 1
    tail = body[start:].strip()
    if tail:
        args.append(tail)
    return args


def parse_value(expr: str):
    """把实参表达式压成 Python 值：字符串 / concat!(...) / bool / None / Some(n) / 枚举 / 列表。"""
    expr = expr.strip()
    if expr.startswith("concat!"):
        inner = balanced(expr, expr.index("("), "(", ")")
        parts = []
        i = expr.index("(") + 1
        while i < inner - 1:
            while i < inner - 1 and expr[i] in " \t\r\n,":
                i += 1
            if i >= inner - 1:
                break
            value, i = string_at(expr, i)
            parts.append(value)
        return "".join(parts)
    if expr.startswith('"') or expr.startswith('r"'):
        return string_at(expr, 0)[0]
    if expr == "true":
        return True
    if expr == "false":
        return False
    if expr.startswith("None"):
        return None
    m = re.fullmatch(r"Some\((\d+)\)", expr)
    if m:
        return int(m.group(1))
    m = re.fullmatch(r"Some\\((\d+)\\)", expr)
    if m:
        return int(m.group(1))
    m = re.fullmatch(r"Self::(\w+)", expr)
    if m:
        return m.group(1)
    if expr.startswith("&["):
        inner = expr[2:expr.rindex("]")]
        return [parse_value(a) for a in split_args(inner)] if inner.strip() else []
    return expr


STR_CONST: dict[str, str] = {}


def resolve_str(expr) -> object:
    if isinstance(expr, str) and expr in STR_CONST:
        return STR_CONST[expr]
    return expr


def parse_param_default(expr: str):
    """解析 `ParamDefault::…`（可带 `Some(…)` 外壳）为 JSON 值；`None` 返回哨兵。

    返回 `(found, value)`：`found=False` 表示无常数缺省（`None` 或无法识别，
    后者响亮失败，⛔ 静默把结构化缺省丢成『说明未给』）。
    """
    expr = expr.strip().rstrip(",").strip()
    if expr == "None":
        return False, None
    if expr.startswith("Some(") and expr.endswith(")"):
        expr = expr[len("Some(") : -1].strip()
    m = re.fullmatch(r"ParamDefault::(\w+)(?:\((.*)\))?", expr, re.DOTALL)
    if not m:
        raise SystemExit(f"无法解析 ParamDefault 表达式：{expr[:80]!r}")
    variant, inner = m.group(1), (m.group(2) or "").strip()
    if variant == "Bool":
        return True, inner == "true"
    if variant == "Int":
        return True, int(inner)
    if variant == "Float":
        return True, float(inner)
    if variant == "Str":
        return True, string_at(inner, 0)[0]
    if variant == "StrList":
        body = inner[2:-1] if inner.startswith("&[") else inner
        return True, [string_at(a.strip(), 0)[0] for a in split_args(body)] if body.strip() else []
    if variant == "EmptyList":
        return True, []
    if variant == "EmptyObject":
        return True, {}
    raise SystemExit(f"未知 ParamDefault 变体 {variant}：请登记 scripts/docs/mcp_tool_docs.py")


def parse_param_literal(block: str) -> dict:
    spec = {
        "name": None,
        "type": None,
        "required": False,
        "minLength": None,
        "maxLength": None,
        "aliases": [],
    }
    for key, target in (
        ("name", "name"),
        ("json_type", "type"),
        ("required", "required"),
        ("min_len", "minLength"),
        ("max_len", "maxLength"),
        ("aliases", "aliases"),
    ):
        m = re.search(rf"\b{key}:\s*", block)
        if not m:
            continue
        value = parse_value(block[m.end():].split(",\n")[0].rstrip(" ,"))
        spec[target] = resolve_str(value)
    m = re.search(r"\bdefault:\s*", block)
    if m:
        rest = block[m.end():]
        if rest.startswith("Some("):
            expr = rest[: balanced(rest, 4, "(", ")")]
        else:
            expr = rest.split(",")[0]
        found, value = parse_param_default(expr)
        if found:
            spec["default"] = value
    m = re.search(r"\bdoc:\s*", block)
    if m:
        spec["doc"] = string_at(block, m.end())[0]
    return spec


def parse_params(body: str) -> list[dict]:
    params = []
    i = 0
    while i < len(body):
        ch = body[i]
        if ch == "/" and body[i + 1 : i + 2] == "/":
            i = body.find("\n", i)
            if i < -1:
                break
            continue
        if ch == '"':
            _, i = string_at(body, i)
            continue
        if body.startswith("ParamSpec {", i):
            end = balanced(body, body.index("{", i), "{", "}")
            params.append(parse_param_literal(body[i:end]))
            i = end
            continue
        m = re.compile(r"\b(\w+)\s*\(").match(body, i)
        if not m:
            i += 1
            continue
        name = m.group(1)
        if name.endswith("_param") and name not in HELPERS:
            raise SystemExit(
                f"未知参数构造器 {name}：请登记 scripts/docs/mcp_tool_docs.py HELPERS "
                "（禁止 *_param 后缀错位解析）"
            )
        if name not in HELPERS:
            i += 1
            continue
        end = balanced(body, m.end() - 1, "(", ")")
        args = split_args(body[m.end() : end - 1])
        roles = HELPERS[name]
        spec: dict = {
            "name": None,
            "type": None,
            "required": False,
            "minLength": None,
            "maxLength": None,
            "aliases": [],
        }
        for role, raw in zip(roles, args, strict=False):
            value = resolve_str(parse_value(raw))
            if role == "enum":
                continue
            if role == "name":
                spec["name"] = value
            elif role == "type":
                spec["type"] = value
            elif role == "required":
                spec["required"] = value
            elif role == "doc":
                spec["doc"] = value
            elif role == "min":
                spec["minLength"] = value
            elif role == "max":
                spec["maxLength"] = value
            elif role == "aliases":
                spec["aliases"] = value
        if name in ("array_param", "array_param_extra"):
            spec["type"] = "array"
        if name in ("enum_param", "enum_bounded_param", "aliased_param"):
            spec["type"] = "string"
        if name == "aliased_integer_param":
            spec["type"] = "integer"
        # 链式 `.with_default(ParamDefault::…)`：结构化缺省，与 schema `default` 同源。
        tail = body[end:]
        stripped = tail.lstrip()
        if stripped.startswith(".with_default("):
            open_at = end + (len(tail) - len(stripped)) + len(".with_default")
            close = balanced(body, open_at, "(", ")")
            found, value = parse_param_default(body[open_at + 1 : close - 1])
            if found:
                spec["default"] = value
            end = close
        params.append(spec)
        i = end
    return params


def param_arrays(source: str) -> dict[str, list[dict]]:
    """解析 `const NAME: ... = &[ ... ];` / `pub const NAME: [ParamSpec; N] = [ ... ];` 形态的常量参数数组。"""
    arrays = {}
    for m in re.finditer(r"(?:pub )?const (\w+): [^=]*= (&\[|\[)", source):
        start = m.end() - 1
        if source[start] == "&":
            start += 1
        end = balanced(source, start, "[", "]")
        body = source[start + 1 : end - 1]
        if "ParamSpec" in m.group(0) or "param(" in body or "bounded_param(" in body:
            arrays[m.group(1)] = parse_params(body)
    return arrays


def parse_tools(source: str, common: list[dict] | None = None, arrays: dict | None = None) -> list[dict]:
    start = source.index("pub const TOOLS")
    array_open = source.index("= [", start) + 2
    end = balanced(source, array_open, "[", "]")
    body = source[array_open + 1 : end - 1]
    tools, i = [], 0
    while True:
        idx = body.find("ToolSpec {", i)
        if idx < -1 or idx == -1:
            break
        brace = body.index("{", idx)
        block_end = balanced(body, brace, "{", "}")
        block = body[brace + 1 : block_end - 1]
        tools.append(parse_tool(block, common or [], arrays or {}))
        i = block_end
    return tools


def field(block: str, key: str):
    m = re.search(rf"\b{key}:\s*", block)
    assert m, key
    i = m.end()
    if block[i] == '"':
        return string_at(block, i)[0]
    if block[i : i + 6] == "concat":
        return parse_value(block[i:])
    end = i
    depth = 0
    while end < len(block):
        ch = block[end]
        if ch == '"':
            _, end = string_at(block, end)
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
            if depth < 0:
                break
        elif ch == "," and depth == 0:
            break
        end += 1
    return block[i:end].strip()


def parse_tool(block: str, common: list[dict], arrays: dict[str, list[dict]]) -> dict:
    spec_id = field(block, "spec_id")
    name = field(block, "name")
    summary = field(block, "summary")
    scope = parse_value(field(block, "scope").replace("Scope::", ""))
    side_effect = parse_value(field(block, "side_effect").replace("SideEffect::", ""))
    category = field(block, "category").replace("ToolCategory::", "")
    category = {"Query": "查询类", "Edit": "编辑类", "LongTask": "长任务类"}.get(category, category)
    params_raw = field(block, "params")
    if params_raw.startswith("&["):
        own = parse_params(params_raw[2:-1])
    elif params_raw in arrays:
        own = arrays[params_raw]
    else:
        raise SystemExit(f"{name}: 无法解析 params 字段 {params_raw[:40]!r}")
    errors_raw = field(block, "errors")
    errors = [ERROR_CODES.get(x, x) for x in re.findall(r"ErrorCode::(\w+)", errors_raw)]
    return {
        "specId": spec_id,
        "name": name,
        "category": category,
        "summary": summary,
        "scope": SCOPE.get(scope, scope),
        "sideEffect": SIDE_EFFECT.get(side_effect, side_effect),
        "errors": errors,
        "params": common + own,
    }


def default_of(desc: str) -> str:
    """无结构化缺省时从说明散文摘默认值；碎片/占位句不标成默认值。"""
    if "没有固定缺省" in desc or "无固定缺省" in desc:
        return "—（无固定缺省）"
    for m in DEFAULT_RE.finditer(desc):
        token = m.group(1).strip().rstrip(",，、")
        if token.startswith("`") and token.endswith("`") and len(token) > 2:
            token = token[1:-1]
        if "（" in token and "）" not in token:
            token = token.split("（")[0]  # 截断的括号说明不是默认值的一部分
        if not token or token in DEFAULT_FRAGMENTS:
            continue
        if all(not ch.isalnum() and ord(ch) < 128 for ch in token):
            continue  # 纯 ASCII 标点（= / ⇒ / , 等）不是默认值
        return f"`{token}`（摘自说明）"
    return "—（说明未给）"


def table_cell(text: str) -> str:
    return text.replace("|", "\\|").replace("\n", " ")


def kind_branches() -> dict[str, dict[str, list[dict]]]:
    """逐 `kind` 的 `oneOf` 分支（工具名 → 参数名 → 分支列表）。

    注册表源码（`tools.rs`）只描述顶层参数，`ops[]` / `placement` 的**逐 kind 形状**
    只存在于 JSON Schema。文档正文原话「见本参数 `items` 的 `oneOf` 分支」过去是悬空
    引用（页面里没有那一节），所以这里直接把 Schema 的分支读出来渲染成表 —— 单一事实
    来源仍是 `schemas/mcp-tools.schema.json`，页面不手抄。
    """
    if not SCHEMA.exists():
        return {}
    data = json.loads(SCHEMA.read_text(encoding="utf-8"))
    defs = data.get("definitions", {}).get("RegisteredToolArguments", {}).get("$defs", {})
    out: dict[str, dict[str, list[dict]]] = {}
    for tool, spec in defs.items():
        for pname, pspec in (spec.get("properties") or {}).items():
            if pspec.get("items", {}).get("oneOf"):
                path, branches = f"{pname}.items.oneOf", pspec["items"]["oneOf"]
            elif pspec.get("oneOf"):
                path, branches = f"{pname}.oneOf", pspec["oneOf"]
            else:
                continue
            kinds = [b.get("properties", {}).get("kind", {}).get("const") for b in branches]
            if all(isinstance(k, str) and k for k in kinds):
                out.setdefault(tool, {})[pname] = {"path": path, "branches": branches}
    return out


def type_of(prop: dict) -> str:
    t = prop.get("type")
    if isinstance(t, list):
        return "|".join(t)
    if t:
        return t
    if "$ref" in prop:
        return "object"
    return "—"


def field_brief(name: str, prop: dict) -> str:
    """`bpm`（number，20–999）式的一格：键名 + 类型/值域，供分支表用。"""
    bits = [type_of(prop)]
    lo, hi = prop.get("minimum"), prop.get("maximum")
    if lo is not None and hi is not None:
        bits.append(f"{lo:g}–{hi:g}")
    elif lo is not None:
        bits.append(f"≥{lo:g}")
    elif hi is not None:
        bits.append(f"≤{hi:g}")
    if prop.get("enum"):
        vals = " / ".join(f"`{v}`" for v in prop["enum"][:8])
        bits.append("枚举 " + vals)
    if prop.get("minLength") or prop.get("maxLength"):
        bits.append(f"长度 {prop.get('minLength', 0)}–{prop.get('maxLength', '∞')}")
    cell = f"`{name}`（{'，'.join(bits)}）"
    return cell.replace("|", "\\|")


def render_kind_sections(tool_name: str, branches_by_param: dict[str, dict]) -> list[str]:
    lines: list[str] = []
    for pname, spec in branches_by_param.items():
        branches, path = spec["branches"], spec["path"]
        label = f"{pname}[].kind" if pname == "ops" else f"{pname}.kind"
        lines += [
            "",
            f"## `{label}` 分支（`{path}`，{len(branches)} 个）",
            "",
            f"> 源自 `schemas/mcp-tools.schema.json`（注册表源码只有顶层参数，逐 kind 形状在"
            f" Schema 里）。`kind` 取下列常量之一；未列出 ⇒ `INVALID_PARAMETER_RANGE`。"
            f"「必填键」省略即缺字段 ⇒ `INVALID_PARAMETER_RANGE`；括号内为类型/值域。",
            "",
            "| `kind` | 必填键（除 `kind`） | 可选键 | 多余键 |",
            "| :--- | :--- | :--- | :--- |",
        ]
        for b in branches:
            props = b.get("properties") or {}
            kind = props["kind"]["const"]
            req = [k for k in b.get("required", []) if k != "kind"]
            opt = [k for k in props if k != "kind" and k not in req]
            req_cell = "、".join(field_brief(k, props[k]) for k in req) or "—（无）"
            opt_cell = "、".join(field_brief(k, props[k]) for k in opt) or "—（无）"
            extra = "拒绝" if b.get("additionalProperties") is False else "接受"
            lines.append(f"| `{kind}` | {req_cell} | {opt_cell} | {extra} |")
    return lines


def render_page(tool: dict) -> str:
    name = tool["name"]
    side_effecting = str(tool["sideEffect"] != "none").lower()
    specs = [
        f"规范 ID：`{tool['specId']}`",
        f"作用域：`{tool['scope']}`",
        f"副作用：`{tool['sideEffect']}` · 分发类别：{tool['category']}",
        "幂等：是",
        "dryRun：支持",
    ]
    lines = [
        "<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->",
        f"# `{name}`",
        "",
        "> " + " · ".join(specs),
        "",
        tool["summary"].strip(),
        "",
        "## 参数",
        "",
        "| 参数 | 类型 | 必填 | 默认 | 说明 |",
        "| :--- | :--- | ---: | :--- | :--- |",
    ]
    if not tool["params"]:
        lines.append("| —（无参数） | — | — | — | — |")
    for pspec in tool["params"]:
        pname = pspec["name"]
        if "default" in pspec:
            # 结构化缺省：与 tools/list 广播的 JSON Schema `default` 同源同值。
            default = f"`{json.dumps(pspec['default'], ensure_ascii=False)}`"
        elif pname == "idempotencyKey":
            default = "空串=未提供"
        else:
            default = default_of(pspec.get("doc", ""))
        extra = []
        if pspec.get("maxLength"):
            extra.append(f"≤{pspec['maxLength']}")
        if pspec.get("minLength"):
            extra.append(f"≥{pspec['minLength']}")
        if pspec.get("aliases"):
            extra.append("别名 `" + "` / `".join(pspec["aliases"]) + "`")
        desc = table_cell(pspec.get("doc", ""))
        desc = desc.rstrip("。")
        if extra:
            desc += "；约束：" + "；".join(extra)
        lines.append(
            f"| `{pname}` | `{pspec.get('type') or '—'}` "
            f"| {'是' if pspec.get('required') else '否'} | {table_cell(default)} | {desc} |"
        )
    lines += render_kind_sections(name, KIND_BRANCHES.get(name) or {})
    lines += ["", "## 错误码", "", "调用失败时 `result.error.code` 取下列之一：", ""]
    lines += [f"- `{code}`" for code in tool["errors"]] or ["- —（注册表未列错误码）"]
    lines += [
        "",
        "## 许可清单",
        "",
        f"- 调用作用域（许可）：`{tool['scope']}`；超出授权的调用在 `ARCH-SEC-002` 的门上被拒。",
        f"- 副作用等级：`{tool['sideEffect']}`（`sideEffecting: {side_effecting}`）；"
        "`dryRun: true` 时只校验、不改状态。",
        "- 参数契约：`schemas/mcp-tools.schema.json`；注册表：`crates/yeban-mcp/src/tools.rs`。",
        "",
    ]
    return "\n".join(lines)


def render_index(tools: list[dict]) -> str:
    lines = [
        "<!-- 生成物：由 scripts/docs/mcp_tool_docs.py 从 tools.rs 注册表生成，不要手改 -->",
        "# MCP 逐工具说明（docs/mcp/）",
        "",
        "本目录把 `crates/yeban-mcp/src/tools.rs` 注册表里的每个工具拆成一页：参数名 /",
        "类型 / 是否必填 / 默认值 / 说明文案、错误码与许可（作用域 + 副作用）。",
        "页面由 `scripts/docs/mcp_tool_docs.py` **直接从注册表源码生成**（不是手抄，也不是",
        "`tools/list` 的压缩说明）—— `tools/list` 会按上下文预算把说明压到 ≤125 字符",
        "（`compact_tool_description`），文档要的是完整文案。契约的权威定义仍是",
        "[`schemas/mcp-tools.schema.json`](../../schemas/mcp-tools.schema.json)，",
        "注册表仍是 [`crates/yeban-mcp/src/tools.rs`](../../crates/yeban-mcp/src/tools.rs)。",
        "",
        "工具在哪种形态可用、被哪个 feature 门控，见",
        "[`docs/tool-availability.md`](../tool-availability.md)。",
        "",
        f"## 注册表里的 {len(tools)} 个名字 = "
        f"{sum(t['name'].startswith('yeban_') for t in tools)} 个 `yeban_*` + 其余非前缀名",
        "",
        "`TOOL_COUNT` 以 `tools.rs` 的三个 `*_TOOL_COUNT` 常量现读为准（⛔ 别信手抄数字）。",
        "伶人 SVS 与整曲总览 / 快照对比用规格名（`synthesize_singing`、`svs_job`、",
        "`get_song_overview`、`compare_song_snapshots`），单列在第二张表。",
        "",
        "## `yeban_*` 工具",
        "",
        "| # | 工具 | 规范 ID | 作用域 | 副作用 | 一句话 |",
        "| ---: | :--- | :--- | :--- | :--- | :--- |",
    ]
    yeban = [t for t in tools if t["name"].startswith("yeban_")]
    for i, tool in enumerate(yeban, 1):
        summary = table_cell(tool["summary"].split("\n")[0].split(";")[0])
        lines.append(
            f"| {i} | [`{tool['name']}`](tools/{tool['name']}.md) | `{tool['specId']}` "
            f"| `{tool['scope']}` | `{tool['sideEffect']}` | {summary} |"
        )
    lines += [
        "",
        "## 非 `yeban_` 前缀的注册名",
        "",
        "| 工具 | 规范 ID | 作用域 | 副作用 | 一句话 |",
        "| :--- | :--- | :--- | :--- | :--- |",
    ]
    for tool in tools:
        if tool["name"].startswith("yeban_"):
            continue
        summary = table_cell(tool["summary"].split("\n")[0].split(";")[0])
        lines.append(
            f"| [`{tool['name']}`](tools/{tool['name']}.md) | `{tool['specId']}` "
            f"| `{tool['scope']}` | `{tool['sideEffect']}` | {summary} |"
        )
    lines += [
        "",
        "## 公共参数（逐工具都广播）",
        "",
        "| 参数 | 类型 | 必填 | 说明 |",
        "| :--- | :--- | ---: | :--- |",
        "| `dryRun` | `boolean` | 否 | 只读模拟：只校验参数/领域合法性，不改状态 |",
        "| `idempotencyKey` | `string`（≤256） | 否 | 同键重放回首次缓存（`replayed:true`）；空串=未提供 |",
        "",
    ]
    return "\n".join(lines)


ERROR_CODES: dict[str, str] = {}
COMMON: list[dict] = []
ARRAYS: dict[str, list[dict]] = {}


def load_str_consts(source: str) -> dict[str, str]:
    consts = {}
    for m in re.finditer(r"pub const (\w+): &str = ", source):
        consts[m.group(1)] = string_at(source, m.end())[0]
    for path in sorted((REPO / "crates" / "yeban-mcp" / "src").rglob("*.rs")):
        rel = path.relative_to(REPO / "crates" / "yeban-mcp" / "src").with_suffix("")
        parts = list(rel.parts)
        if parts and parts[-1] == "mod":
            parts.pop()
        prefix = "crate::" + "::".join(parts) + "::" if parts else "crate::"
        text = path.read_text(encoding="utf-8")
        for m in re.finditer(r"pub const (\w+): &str = ", text):
            i = m.end()
            while i < len(text) and text[i] in " \t\r\n":
                i += 1
            if i < len(text) and (
                text[i] == '"' or (text[i] == "r" and text[i + 1 : i + 2] in ('"', "#"))
            ):
                consts[prefix + m.group(1)] = string_at(text, i)[0]
    return consts


def load(source: str) -> None:
    global ERROR_CODES, COMMON, ARRAYS, STR_CONST
    STR_CONST = load_str_consts(source)
    ERROR_CODES = {
        m.group(1): m.group(2)
        for m in re.finditer(r"Self::(\w+) => \"([A-Z_]+)\"", source)
    }
    ARRAYS = param_arrays(source)
    COMMON = ARRAYS.get("COMMON_PARAMS", [])


def render_all() -> dict[str, str]:
    """渲染全部生成物：相对 `docs/mcp/` 的路径 → 内容（写盘与 --check 共用同一渲染）。"""
    source = TOOLS_RS.read_text(encoding="utf-8")
    load(source)
    global KIND_BRANCHES
    KIND_BRANCHES = kind_branches()
    tools = parse_tools(source, COMMON, ARRAYS)
    assert tools, "注册表解析出 0 个工具"
    names = [t["name"] for t in tools]
    assert len(names) == len(set(names)), "注册名重复"
    rendered = {f"tools/{tool['name']}.md": render_page(tool) for tool in tools}
    rendered["README.md"] = render_index(tools)
    print(f"kind 分支表：{sum(len(v) for v in KIND_BRANCHES.values())} 个参数、"
          f"{sum(len(b['branches']) for v in KIND_BRANCHES.values() for b in v.values())} 个分支")
    print(f"生成 {len(names)} 页 + README.md（{sum(n.startswith('yeban_') for n in names)} 个 yeban_*）")
    return rendered


def drift(rendered: dict[str, str], on_disk: dict[str, str]) -> list[str]:
    """生成物与磁盘逐文件对账：缺失 / 内容不同 / 磁盘多出未登记文件都算漂移。"""
    problems = []
    for rel in sorted(set(rendered) | set(on_disk)):
        if rel not in on_disk:
            problems.append(f"docs/mcp/{rel}（缺失）")
        elif rel not in rendered:
            problems.append(f"docs/mcp/{rel}（未登记的额外文件）")
        elif rendered[rel] != on_disk[rel]:
            problems.append(f"docs/mcp/{rel}（内容漂移）")
    return problems


def disk_files() -> dict[str, str]:
    if not OUT.is_dir():
        return {}
    return {
        str(path.relative_to(OUT)): path.read_text(encoding="utf-8")
        for path in sorted(OUT.rglob("*"))
        if path.is_file()
    }


def check() -> int:
    rendered = render_all()
    problems = drift(rendered, disk_files())
    if problems:
        print(f"[red] docs/mcp 生成漂移 {len(problems)} 个文件（重跑 "
              "python3 scripts/docs/mcp_tool_docs.py 同步）：")
        for problem in problems:
            print(f"  {problem}")
        return 1
    print(f"[ok] docs/mcp 与生成器输出逐字节一致（{len(rendered)} 个文件）")
    return 0


def self_test() -> int:
    rendered = render_all()
    assert drift(rendered, dict(rendered)) == [], "自检绿：同步状态不应报漂移"
    mutated = dict(rendered)
    victim = sorted(mutated)[0]
    mutated[victim] += "\n构造漂移\n"
    problems = drift(rendered, mutated)
    assert problems == [f"docs/mcp/{victim}（内容漂移）"], f"自检红未点名：{problems}"
    missing = dict(rendered)
    del missing[victim]
    assert drift(rendered, missing) == [f"docs/mcp/{victim}（缺失）"]
    extra = dict(rendered, **{"tools/yeban_no_such_tool.md": "x"})
    assert drift(rendered, extra) == [
        "docs/mcp/tools/yeban_no_such_tool.md（未登记的额外文件）"
    ]
    # T-FIX-2020544：散文摘取不得把连接词/标点碎片标成默认值。
    assert default_of("是否拆分，缺省为 true") == "`true`（摘自说明）"
    assert default_of("输出采样率; 缺省 = 工程采样率") == "`工程采样率`（摘自说明）"
    assert default_of("四个块都缺省 ⇒ 不写任何 ADM chunk") == "—（说明未给）"
    assert default_of("⛔ 没有固定缺省值: 不给 = 不覆盖") == "—（无固定缺省）"
    assert default_of("标题 (缺省 `Untitled`)") == "`Untitled`（摘自说明）"
    assert default_of("摆放编辑，`kind` 缺省 `add`：`add` 把片段摆上") == "`add`（摘自说明）"
    assert default_of("关闭前先保存") == "—（说明未给）"
    assert default_of("片段名 (缺省时为 `Clip`)") == "`Clip`（摘自说明）"
    assert default_of("显式 EntityId; 缺省由 (来源, 名字) 确定性派生") == "—（说明未给）"
    assert default_of("种子; 缺省不给 = 取流派首选") == "—（说明未给）"
    assert default_of("输出路径; 缺省为 <工程文件 stem>.master.<format>") == (
        "`<工程文件 stem>.master.<format>`（摘自说明）"
    )
    # 结构化缺省：链式 with_default 与 ParamSpec 字面量 default 都要读到。
    chained = parse_params(
        'param("saveFirst", "boolean", false, "关闭前先保存")'
        ".with_default(ParamDefault::Bool(true)),"
        'bounded_param("n", "integer", false, "个数", None, Some(9))'
        ".with_default(ParamDefault::Int(1024)),"
        'param("tags", "array", false, "标签").with_default(ParamDefault::EmptyList),'
    )
    assert [p.get("default") for p in chained] == [True, 1024, []], chained
    literal = parse_params(
        "ParamSpec { name: \"dryRun\", json_type: \"boolean\", required: false,"
        " default: Some(ParamDefault::Bool(false)), doc: \"只读模拟\" }"
    )
    assert literal[0].get("default") is False, literal
    try:
        parse_params('unknown_widget_param("x", true, "doc", &["alias"]);')
    except SystemExit as exc:
        assert "unknown_widget_param" in str(exc), exc
    else:
        raise AssertionError("未知 *_param 构造器必须响亮失败，不得后缀错位解析")
    print("[ok] --self-test 红绿对照通过（内容漂移/缺失/额外文件均点名，同步状态绿）")
    return 0


def main(argv: list[str]) -> int:
    if argv == ["--check"]:
        return check()
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print(f"未知参数 {argv}（可用：无参=生成，--check=漂移守卫，--self-test=红绿自检）",
              file=sys.stderr)
        return 2
    rendered = render_all()
    TOOLS_DIR.mkdir(parents=True, exist_ok=True)
    for rel, content in rendered.items():
        (OUT / rel).write_text(content, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
