//! **扩展工具的文本级守卫**（`ADR-0001` **D46** 判据 ① ② ③ 的"本机也能真跑"那一半）。
//!
//! ## 为什么要有它（而不是只靠运行期判据）
//!
//! `yeban-mcp` 传递依赖 `yeban-render` / `yeban-decode`（rayon / symphonia / rubato），
//! 因此**本机不能编译它**（`AGENTS.md` §5.2；`scripts/dev/heavy-deps.py` 会判它含重依赖，
//! `run-gates.sh crate yeban-mcp` 在本机直接 SKIP）。运行期判据（`tests/extension_tools.rs`）
//! 只能在 CI 上跑 —— 那么"本机做注入实验看它变红"就**做不到**，而那正是本仓库
//! 最看重的一类证据（`docs/ledger/mcp-core-notes.md` §4.4 的先例）。
//!
//! 处置：把三条**能从源码文本判定**的性质抽成纯函数（**只依赖 `std`**），于是
//!
//! ```text
//! rustc --edition 2024 --test -D warnings crates/yeban-mcp/src/domain/extension_audit.rs -o /tmp/x && /tmp/x
//! ```
//!
//! 在本机就能真跑；而运行期那三条判据仍然在 CI 上把它们再证明一遍（两侧都留下）。
//!
//! ## 三条性质
//!
//! | 守卫 | 性质 | 对应判据 | 注入（本机真做过） |
//! | :--- | :--- | :--- | :--- |
//! | [`scan_write_paths`] | 四个**写类**扩展工具的 `apply` 必须经过**唯一**提交入口 `undo_session::commit`，且不得直接改权威工程 | ① "写要落 `Op`、可逆" | 把 `commit` 换成 `op.apply(&mut active.project)` ⇒ 红 |
//! | [`scan_direct_edit_origins`] | 四个写类扩展工具提交的 `CommitRequest.origin` 必须是 `OpOrigin::McpEdit{agent_name: AGENT_NAME}`，且生产区不得再借 `AutomationRecord` / `Import` | ① "来源标签如实" | 把一处 `origin` 退回 `AutomationRecord` ⇒ 红 |
//! | [`scan_dry_run_entry_points`] | 每个扩展工具的**计划入口只拿共享引用**（`&Domain` / `&YebanProjectV1`） | ② "`dryRun` 结构上改不了状态" | 把 `&Domain` 改成 `&mut Domain` ⇒ 红 |
//! | [`scan_error_code_vocabulary`] | 实现写出的错误码集合 **==** 契约 enum（`ADR-0001` **D25** 的 20 值联集） | ③ "只用既有错误码，不发明新码" | 把一条 `as_str` 换成新码 ⇒ 红 |
//!
//! 四者的口径都**只**来自"源码文本 + 契约文件文本"，不复制任何运行期事实。

use std::collections::BTreeSet;

/// 写类扩展工具的含义：这四个文件里的 `apply` 一定会改权威工程。
pub const WRITE_PATH_FILES: [&str; 4] = [
    "domain/automation.rs",
    "domain/import_audio.rs",
    "domain/import_midi.rs",
    "domain/import_musicxml.rs",
];

/// **唯一**的提交入口（`undo_session::commit` 是"改工程 + 写 Op 日志"的原子动作）。
pub const COMMIT_ENTRY: &str = "undo_session::commit(";

/// 直接改权威工程的形状（绕开提交 ⇒ Op 日志里没有这次变更 ⇒ 不可撤销）。
///
/// 只列**已知的**写法：这些是"看起来能工作、但撤销会坏"的那几种。判据
/// `a_direct_project_mutation_is_flagged` 逐个注入过。
pub const DIRECT_MUTATION_NEEDLES: [&str; 3] = [
    "apply(&mut active.project)",
    "apply(&mut project)",
    ".project =",
];

/// 计划入口的**精确签名**（`domain/mod.rs` 里的三条）。
///
/// 要求"精确签名存在"而不是"没有 `&mut`"：后者会被 `apply_inner(domain: &mut Domain)`
/// 误伤（那是**执行**入口，本来就该可变）。
pub const PLAN_ENTRY_SIGNATURES: [&str; 3] = [
    "fn plan_edit_automation(domain: &Domain, call: &ToolCall)",
    "fn plan_query_engine_state(domain: &Domain, call: &ToolCall)",
    "fn plan_import_audio(domain: &Domain, call: &ToolCall)",
];

/// 计划入口所在的文件（相对 `crates/yeban-mcp/src`）。
pub const PLAN_ENTRY_FILE: &str = "domain/mod.rs";

/// 计划入口的领域函数所处的四个文件（它们的 `plan` 只拿 `&YebanProjectV1`）。
pub const PLAN_LIBRARY_FILES: [&str; 4] = [
    "domain/automation.rs",
    "domain/import_audio.rs",
    "domain/import_midi.rs",
    "domain/import_musicxml.rs",
];

/// 领域计划函数的签名片段（必须出现）。
pub const SHARED_PROJECT_REF: &str = "project: &YebanProjectV1";

/// 可变工程引用（**不得**出现在计划函数里）。
pub const MUTABLE_PROJECT_REF: &str = "&mut YebanProjectV1";

/// 直接编辑的**作者标签**（MCP 代理在活跃工程上直接改一位、**不**创建提案）。
pub const DIRECT_EDIT_ORIGIN: &str = "OpOrigin::McpEdit";

/// 共享的提交 helper 调用形态（`import_midi` / `import_musicxml` 共用）。
///
/// d6e4d0b9d 把两文件的提交核心统一进 `import_midi.rs` 的 `apply_with_payload`；
/// 委派方（`import_musicxml.rs` 的 `apply`）的生产区里只有这一处调用，没有
/// 自己的 `undo_session::commit(` —— 那是**委派**，不是"没提交"。
pub const SHARED_COMMIT_HELPER_CALL: &str = "apply_with_payload(";

/// 共享的提交 helper 定义形态（所在文件即 helper 的"家"，现为 `import_midi.rs`）。
pub const SHARED_COMMIT_HELPER_DEF: &str = "fn apply_with_payload(";

/// 作者名字段的精确形状（与 `UndoState.author` 同源：`AGENT_NAME`）。
pub const DIRECT_EDIT_AGENT: &str = "agent_name: super::AGENT_NAME";

/// 曾经被**误借**的来源变体（写类扩展工具的生产区里不得再出现）。
///
/// `AutomationRecord` = "自动化录制落盘"、`Import` = "外部工程/格式导入" ——
/// 两档都不是"代理直接改活跃工程"这件事。
pub const BORROWED_ORIGIN_NEEDLES: [&str; 2] = ["OpOrigin::AutomationRecord", "OpOrigin::Import"];

/// 取一份源码的**生产区**（`#[cfg(test)]` 属性行之前）。
///
/// ⚠ 与 `crate::undo_session::production_region` / `crate::domain::automation_audit::production_region`
/// 是**同一条口径**（整行开头匹配）。判据
/// `production_region_agrees_across_the_three_copies` 断言三份实现逐字节相同。
#[must_use]
pub fn production_region(text: &str) -> String {
    text.lines()
        .take_while(|line| !line.trim_start().starts_with("#[cfg(test)]"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 路径是否以某个后缀结尾（归一化分隔符；判据传进来的路径可能是绝对路径）。
#[must_use]
pub fn path_ends_with(path: &str, suffix: &str) -> bool {
    path.replace('\\', "/").ends_with(suffix)
}

/// 定义共享提交 helper 的那份源文件的生产区（现为 `import_midi.rs`）；找不到为 `None`。
///
/// ⚠ 不能直接用 [`production_region`]：helper 的家在活尖端有一处游离的
/// `#[cfg(test)]` 测试 helper（`import_midi.rs:137`，T-ISS-MXDNLW0G 正在移走），
/// 它把"首个 `#[cfg(test)]` 之前"的生产区截断在 helper 定义（:667）之前。
/// 因此取**定义行起、到下一个 `#[cfg(test)]` 行止**的那一段 —— helper 本体
/// 与提交调用都在这一段里，而文件末尾的 `mod tests` 不会混进来。
#[must_use]
pub fn shared_commit_helper_home(sources: &[(String, String)]) -> Option<String> {
    sources.iter().find_map(|(_, text)| {
        let lines: Vec<&str> = text.lines().collect();
        // ⭐ R94：先掩码再找定义 —— `SHARED_COMMIT_HELPER_DEF` 自身就是
        // `"fn apply_with_payload("` 这个字符串，定义它的那一行（本文件里的
        // const）按字面也含它；不掩码会把本文件误认成 helper 的家。
        let def_at = lines.iter().position(|line| {
            crate::domain::automation_audit::code_without_literals(line)
                .contains(SHARED_COMMIT_HELPER_DEF)
        })?;
        let end_at = lines[def_at..]
            .iter()
            .position(|line| line.trim_start().starts_with("#[cfg(test)]"))
            .map_or(lines.len(), |offset| def_at + offset);
        Some(lines[def_at..end_at].join("\n"))
    })
}

/// 本文件的生产区是否在**代码行**里调用共享提交 helper。
///
/// 只认代码行：行首注释与字符串字面量里的同名文本不算调用（与 R94 的掩码口径一致）。
#[must_use]
pub fn calls_shared_commit_helper(production: &str) -> bool {
    production.lines().any(|line| {
        !line.trim_start().starts_with("//")
            && !line.contains(SHARED_COMMIT_HELPER_DEF)
            && crate::domain::automation_audit::code_without_literals(line)
                .contains(SHARED_COMMIT_HELPER_CALL)
    })
}

/// 某文件是否把提交**委派**给了共享 helper，且 helper 的家确实含提交入口。
///
/// 委派成立当且仅当两个条件都满足：本文件生产区调用 `apply_with_payload(`，
/// 且定义该 helper 的文件的生产区含 `undo_session::commit(`。helper 的家
/// 没有提交入口时委派不成立 —— 否则"调了个空 helper"也能过关。
#[must_use]
pub fn delegates_commit_to_shared_helper(sources: &[(String, String)], production: &str) -> bool {
    calls_shared_commit_helper(production)
        && shared_commit_helper_home(sources).is_some_and(|home| {
            home.lines().any(|line| {
                !line.trim_start().starts_with("//")
                    && crate::domain::automation_audit::code_without_literals(line)
                        .contains(COMMIT_ENTRY)
            })
        })
}

/// helper 的家是否带有效的 McpEdit 来源标签（与守卫 ④ 对单文件的判定同口径）。
///
/// 至少一行代码行的 `origin:` 右值以 `OpOrigin::McpEdit` 开头，且含
/// `agent_name: super::AGENT_NAME`。
#[must_use]
pub fn helper_home_has_mcp_edit_origin(home: &str) -> bool {
    let has_origin = home.lines().any(|line| {
        if line.trim_start().starts_with("//") {
            return false;
        }
        let masked = crate::domain::automation_audit::code_without_literals(line);
        masked
            .split_once("origin:")
            .is_some_and(|(_, rhs)| rhs.trim().starts_with(DIRECT_EDIT_ORIGIN))
    });
    let has_agent = home.lines().any(|line| {
        !line.trim_start().starts_with("//")
            && crate::domain::automation_audit::code_without_literals(line)
                .contains(DIRECT_EDIT_AGENT)
    });
    has_origin && has_agent
}

/// 某文件是否把来源标签**委派**给了共享 helper，且 helper 的家标签有效。
#[must_use]
pub fn delegates_origin_to_shared_helper(sources: &[(String, String)], production: &str) -> bool {
    calls_shared_commit_helper(production)
        && shared_commit_helper_home(sources)
            .is_some_and(|home| helper_home_has_mcp_edit_origin(&home))
}

/// 守卫 ①：四个写类扩展工具必须**经过唯一提交入口**，且不得直接改权威工程。
///
/// 委派例外（T-FIX-2014455）：某文件把提交交给共享 helper `apply_with_payload(`
/// 且 helper 的家含提交入口时，视为经过唯一入口 —— 守卫要钉的是"写路径
/// 落 Op、可撤销"，而不是"每个文件都手写一遍提交调用"；d6e4d0b9d 的统一
/// 正是把两份提交实现收成一份，守卫跟上这一步才不逼出重复实现。
/// helper 的家没有提交入口时委派不成立，仍记违规。
///
/// 返回违规清单（空 = 干净）；文件缺失也算违规（"找不到那个文件"不能当成"没问题"）。
#[must_use]
pub fn scan_write_paths(sources: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    for suffix in WRITE_PATH_FILES {
        let Some((path, text)) = sources
            .iter()
            .find(|(path, _)| path_ends_with(path, suffix))
        else {
            violations.push(format!(
                "缺少写类扩展工具的源文件 `{suffix}` —— 守卫无法判定, 因此记违规"
            ));
            continue;
        };
        let production = production_region(text);
        if !production.contains(COMMIT_ENTRY)
            && !delegates_commit_to_shared_helper(sources, &production)
        {
            violations.push(format!(
                "{path} 的生产区没有出现 `{COMMIT_ENTRY}` —— 写路径没有经过唯一提交入口 (Op 日志里不会有这次变更)"
            ));
        }
        for (lineno, line) in production.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            for needle in DIRECT_MUTATION_NEEDLES {
                if crate::domain::automation_audit::code_without_literals(line).contains(needle) {
                    violations.push(format!(
                        "{path}:{} 直接改权威工程 (`{needle}`) —— 必须走 `{COMMIT_ENTRY}` \
                         才能同时写进 Op 日志 (否则撤销坏掉): {code}",
                        lineno + 1
                    ));
                }
            }
        }
    }
    violations
}

/// 守卫 ④：四个**写类**扩展工具提交的 `CommitRequest.origin` 必须是 `McpEdit`。
///
/// 委派例外（T-FIX-2014455）：某文件把提交交给共享 helper `apply_with_payload(`
/// 且 helper 的家带有效的 McpEdit 来源标签时，来源标签随 helper 走 ——
/// 委派方的生产区里没有 `origin:` / `agent_name` 并不违规，标签的有效性
/// 由 helper 的家那一份判定兜底；helper 的家标签无效时委派不成立，仍记违规。
///
/// 为什么单列一条：**来源标签不准**是这一族的原始缺陷 —— MCP 的直接编辑一度借用
/// "自动化录制落盘"（`AutomationRecord`）与"外部导入"（`Import`），于是审计看到的
/// 作者不是"代理直接改活跃工程"。这条守卫把两件事钉死：
///
/// - 每个 `origin:` 的右值必须以 [`DIRECT_EDIT_ORIGIN`] 开头（且带上
///   [`DIRECT_EDIT_AGENT`]，与 `UndoState.author` 同源）；
/// - 生产区（注释行除外）里不得再出现 [`BORROWED_ORIGIN_NEEDLES`] 里的变体。
///
/// 返回违规清单（空 = 干净）；文件缺失也算违规（"找不到那个文件"不能当成"没问题"）。
#[must_use]
pub fn scan_direct_edit_origins(sources: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    for suffix in WRITE_PATH_FILES {
        let Some((path, text)) = sources
            .iter()
            .find(|(path, _)| path_ends_with(path, suffix))
        else {
            violations.push(format!(
                "缺少写类扩展工具的源文件 `{suffix}` —— 守卫无法判定, 因此记违规"
            ));
            continue;
        };
        let production = production_region(text);
        let mut seen = 0_usize;
        for (lineno, line) in production.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            // ⭐ R94：**先掩码再判**（行尾注释／字符串里的 `origin:` 不是代码）。
            let masked = crate::domain::automation_audit::code_without_literals(line);
            let Some((_, rhs)) = masked.split_once("origin:") else {
                continue;
            };
            seen += 1;
            let rhs = rhs.trim();
            if !rhs.starts_with(DIRECT_EDIT_ORIGIN) {
                violations.push(format!(
                    "{path}:{} 直接编辑的来源标签必须是 `{DIRECT_EDIT_ORIGIN}`, 实际是 `{rhs}` \
                     —— 借 `AutomationRecord`/`Import` 等于把'代理直接改活跃工程'记成别的动作",
                    lineno + 1
                ));
            }
        }
        if seen == 0 && !delegates_origin_to_shared_helper(sources, &production) {
            violations.push(format!(
                "{path} 的生产区没有 `origin:` —— 写路径的作者标签无处可查"
            ));
        }
        if !production.contains(DIRECT_EDIT_AGENT)
            && !delegates_origin_to_shared_helper(sources, &production)
        {
            violations.push(format!(
                "{path} 的生产区没有 `{DIRECT_EDIT_AGENT}` —— 直接编辑的作者名必须来自 `AGENT_NAME`"
            ));
        }
        for needle in BORROWED_ORIGIN_NEEDLES {
            for (lineno, line) in production.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                if crate::domain::automation_audit::code_without_literals(line).contains(needle) {
                    violations.push(format!(
                        "{path}:{} 仍在借 `{needle}` —— 那不是'代理直接编辑'这一档: {}",
                        lineno + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    violations
}

/// 守卫 ②：扩展工具的**计划入口只拿共享引用**（`dryRun` 的结构性保证）。
#[must_use]
pub fn scan_dry_run_entry_points(sources: &[(String, String)]) -> Vec<String> {
    let mut violations = Vec::new();
    let Some((path, text)) = sources
        .iter()
        .find(|(path, _)| path_ends_with(path, PLAN_ENTRY_FILE))
    else {
        return vec![format!("缺少 `{PLAN_ENTRY_FILE}` —— 守卫无法判定")];
    };
    let production = production_region(text);
    for signature in PLAN_ENTRY_SIGNATURES {
        if !production.contains(signature) {
            violations.push(format!(
                "{path} 里找不到计划入口的共享引用签名 `{signature}` —— \
                 dryRun 的结构性保证 (借用检查器) 被削弱了"
            ));
        }
    }
    // 可变领域引用直接点名（比"签名找不到"更好读：它指到行）。
    for (lineno, line) in production.lines().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        // ⭐ R94：掩码后再判（否则行尾注释里的 `&mut Domain` 会漏成违规）。
        let masked = crate::domain::automation_audit::code_without_literals(line);
        if masked.contains("fn plan_") && masked.contains("&mut Domain") {
            violations.push(format!(
                "{path}:{} 计划入口拿到了**可变**领域引用 —— dryRun 因此能改状态: {code}",
                lineno + 1
            ));
        }
    }
    for suffix in PLAN_LIBRARY_FILES {
        let Some((path, text)) = sources
            .iter()
            .find(|(path, _)| path_ends_with(path, suffix))
        else {
            violations.push(format!("缺少 `{suffix}` —— 守卫无法判定"));
            continue;
        };
        let production = production_region(text);
        if !production.contains(SHARED_PROJECT_REF) {
            violations.push(format!(
                "{path} 的生产区没有 `{SHARED_PROJECT_REF}` —— 计划函数不再只拿共享引用"
            ));
        }
        for (lineno, line) in production.lines().enumerate() {
            if crate::domain::automation_audit::code_without_literals(line)
                .contains(MUTABLE_PROJECT_REF)
            {
                violations.push(format!(
                    "{path}:{} 计划阶段拿到了可变工程 (`{MUTABLE_PROJECT_REF}`): {}",
                    lineno + 1,
                    line.trim_start()
                ));
            }
        }
    }
    violations
}

/// 从契约文件里提取 `ToolResponse.error.code` 的 enum（**唯一权威**）。
///
/// 定位方式：`"code"` → 其后的 `"enum"` → 其后的第一个 `[ … ]`；方括号里的
/// 双引号字符串就是错误码清单。提取不出来时返回 `None`（调用方记违规 —— "读不懂契约"
/// 绝不能当成"契约没问题"）。
#[must_use]
pub fn parse_contract_error_codes(schema_text: &str) -> Option<Vec<String>> {
    let code_at = schema_text.find("\"code\"")?;
    let rest = &schema_text[code_at..];
    let enum_at = rest.find("\"enum\"")?;
    let rest = &rest[enum_at..];
    let open = rest.find('[')?;
    let close = rest[open..].find(']')? + open;
    let codes = quoted_strings(&rest[open + 1..close]);
    (!codes.is_empty()).then_some(codes)
}

/// 一段文本里所有双引号字符串（按出现顺序；不处理转义 —— 错误码是纯 ASCII 大写）。
#[must_use]
pub fn quoted_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut inside = false;
    for character in text.chars() {
        match character {
            '"' if inside => {
                out.push(std::mem::take(&mut current));
                inside = false;
            }
            '"' => inside = true,
            other if inside => current.push(other),
            _ => {}
        }
    }
    out
}

/// `ErrorCode::as_str` 的 `Self::Variant => "CODE"` 映射（从源码文本里读出来）。
#[must_use]
pub fn parse_error_code_strings(tools_source: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let production = production_region(tools_source);
    for line in production.lines() {
        let code = line.trim();
        if !code.starts_with("Self::") || !code.contains("=>") {
            continue;
        }
        let Some(variant) = code
            .strip_prefix("Self::")
            .and_then(|rest| rest.split_whitespace().next())
        else {
            continue;
        };
        let Some(text) = code.split("=>").nth(1) else {
            continue;
        };
        let strings = quoted_strings(text);
        if let Some(first) = strings.first() {
            out.push((variant.to_owned(), first.clone()));
        }
    }
    out
}

/// `pub const <NAME>: [Self; N] = [ Self::A, Self::B, … ];` 里的变体名。
#[must_use]
pub fn parse_self_array(tools_source: &str, constant: &str) -> Vec<String> {
    let production = production_region(tools_source);
    let Some(start) = production.find(constant) else {
        return Vec::new();
    };
    let rest = &production[start..];
    let Some(open) = rest.find('[').and_then(|first| {
        // 第一个 `[` 属于类型注解 `[Self; 20]`，第二个才是数组字面量。
        rest[first + 1..].find('[').map(|second| first + 1 + second)
    }) else {
        return Vec::new();
    };
    // ⚠ `close` 必须换算回 `rest` 的下标（`rest[open..]` 里的下标是相对的）。
    let Some(close) = rest[open..].find(']').map(|close| close + open) else {
        return Vec::new();
    };
    let body = &rest[open + 1..close];
    body.split("Self::")
        .skip(1)
        .filter_map(|chunk| {
            let name: String = chunk
                .chars()
                .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

/// 守卫 ③：实现写出的错误码集合 **==** 契约 enum（`ADR-0001` **D25**）。
///
/// 口径：`ErrorCode::SCHEMA_CONTRACT`（实现侧声明参与契约的集合）经 `as_str` 映射成
/// 字符串之后，必须与契约文件里 `ToolResponse.error.code.enum` **集合相等**：
/// 少一个（契约扩了、实现没跟上）或多一个（**发明了新码**）都违规。
#[must_use]
pub fn scan_error_code_vocabulary(sources: &[(String, String)], schema_text: &str) -> Vec<String> {
    let mut violations = Vec::new();
    let Some(contract) = parse_contract_error_codes(schema_text) else {
        return vec!["无法从契约文件里提取 ToolResponse.error.code.enum".to_owned()];
    };
    let Some((path, tools_source)) = sources
        .iter()
        .find(|(path, _)| path_ends_with(path, "src/tools.rs"))
    else {
        return vec!["缺少 `src/tools.rs` —— 守卫无法判定".to_owned()];
    };
    let mapping = parse_error_code_strings(tools_source);
    if mapping.is_empty() {
        return vec![format!("{path} 里读不出 `ErrorCode::as_str` 的映射")];
    }
    let declared = parse_self_array(tools_source, "pub const SCHEMA_CONTRACT");
    if declared.is_empty() {
        return vec![format!("{path} 里读不出 `SCHEMA_CONTRACT` 的变体清单")];
    }
    let implemented: BTreeSet<String> = declared
        .iter()
        .filter_map(|variant| {
            mapping
                .iter()
                .find(|(name, _)| name == variant)
                .map(|(_, code)| code.clone())
        })
        .collect();
    if implemented.len() != declared.len() {
        violations.push(format!(
            "{path}: `SCHEMA_CONTRACT` 里有变体没有 `as_str` 映射 (实得 {implemented:?})"
        ));
    }
    let contract_set: BTreeSet<String> = contract.iter().cloned().collect();
    for missing in contract_set.difference(&implemented) {
        violations.push(format!(
            "契约 enum 里的 `{missing}` 没有被实现覆盖 (SCHEMA_CONTRACT 缺它)"
        ));
    }
    for invented in implemented.difference(&contract_set) {
        violations.push(format!(
            "实现写出了契约 enum 之外的错误码 `{invented}` —— ADR-0001 D25 不许发明新码"
        ));
    }
    violations
}

/// crate 根文件（不由 `mod` 声明引入）。
pub const CRATE_ROOT_FILES: [&str; 2] = ["lib.rs", "main.rs"];

/// 守卫 ④：**孤儿模块**（一个 `.rs` 文件谁都没声明）。
///
/// ## 为什么需要它（CI 实测抓过一次）
///
/// `crates/yeban-mcp/src/domain/extension_audit.rs` 写完、本机的**裸 `rustc` 脚手架**
/// 用它跑通了 7 条判据，但它**没有被 `domain/mod.rs` 声明** —— 于是：
///
/// - crate 里根本不存在 `yeban_mcp::domain::extension_audit`；
/// - 判据 `tests/extension_tools.rs` 一 import 就 `error[E0432]: unresolved import`；
/// - **只有 CI 能发现**（本机不编译这个含重依赖的 crate），代价是一整轮判决。
///
/// 因此把"每个源文件都被声明"做成文本守卫：它能在**本机**（裸 `rustc`）跑，
/// 把一个"编译期才能发现的错误"提前成"提交前就能发现的错误"。
///
/// ## 规则
///
/// 1. 只看传进来的源码（调用方传 `src/` 下的文件；`bin/` 与 crate 根跳过 ——
///    它们由 cargo 直接编译，不由 `mod` 引入）；
/// 2. 模块名 = 文件名去掉 `.rs`；`mod.rs` 取其**父目录名**（`domain/mod.rs` → `domain`）；
/// 3. 只要**任何**一份源码里有一行（生产区）**恰好**是下列四种之一，就算被声明：
///    `mod <name>;` / `pub mod <name>;` / `pub(crate) mod <name>;` / `pub(super) mod <name>;`
///    —— 用"整行精确匹配"而不是 `contains`，因为注释掉的 `// pub mod x;` 与文档里的
///    同名字符串都**不算**声明（判据 `a_commented_out_declaration_does_not_count` 钉住）。
///
/// 返回违规清单（空 = 干净）。
#[must_use]
pub fn scan_orphan_modules(sources: &[(String, String)]) -> Vec<String> {
    let mut declared: BTreeSet<String> = BTreeSet::new();
    for (_, text) in sources {
        let production = production_region(text);
        for line in production.lines() {
            let code = line.trim();
            for prefix in ["mod ", "pub mod ", "pub(crate) mod ", "pub(super) mod "] {
                if let Some(rest) = code.strip_prefix(prefix)
                    && let Some(name) = rest.strip_suffix(';')
                    && !name.is_empty()
                    && name
                        .chars()
                        .all(|character| character.is_ascii_alphanumeric() || character == '_')
                {
                    declared.insert(name.to_owned());
                }
            }
        }
    }

    let mut violations = Vec::new();
    for (path, _) in sources {
        let normalized = path.replace('\\', "/");
        if normalized.contains("/bin/") {
            continue;
        }
        let Some(file_name) = normalized.rsplit('/').next() else {
            continue;
        };
        if CRATE_ROOT_FILES.contains(&file_name) || !file_name.ends_with(".rs") {
            continue;
        }
        let module = if file_name == "mod.rs" {
            // `…/domain/mod.rs` → `domain`
            let mut parts = normalized.rsplit('/');
            let _ = parts.next();
            match parts.next() {
                Some(parent) if !parent.is_empty() => parent.to_owned(),
                _ => continue,
            }
        } else {
            file_name.trim_end_matches(".rs").to_owned()
        };
        if !declared.contains(&module) {
            violations.push(format!(
                "{path} 是**孤儿模块**：没有任何 `mod {module};` 声明它 —— \
                 crate 里不存在这个模块, 任何 import 都会 E0432（写下来之后必须同步声明）"
            ));
        }
    }
    violations
}
