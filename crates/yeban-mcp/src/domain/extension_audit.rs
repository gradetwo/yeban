//! **扩展工具的文本级守卫**（`ADR-0001` **D46** 判据 ① ② ③ 的"本机也能真跑"那一半）。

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
pub const DIRECT_MUTATION_NEEDLES: [&str; 3] = [
    "apply(&mut active.project)",
    "apply(&mut project)",
    ".project =",
];

/// 计划入口的**精确签名**（`domain/mod.rs` 里的三条）。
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
pub const SHARED_COMMIT_HELPER_CALL: &str = "apply_with_payload(";

/// 共享的提交 helper 定义形态（所在文件即 helper 的"家"，现为 `import_midi.rs`）。
pub const SHARED_COMMIT_HELPER_DEF: &str = "fn apply_with_payload(";

/// 作者名字段的精确形状（与 `UndoState.author` 同源：`AGENT_NAME`）。
pub const DIRECT_EDIT_AGENT: &str = "agent_name: super::AGENT_NAME";

/// 曾经被**误借**的来源变体（写类扩展工具的生产区里不得再出现）。
pub const BORROWED_ORIGIN_NEEDLES: [&str; 2] = ["OpOrigin::AutomationRecord", "OpOrigin::Import"];

/// 取一份源码的**生产区**（`#[cfg(test)]` 属性行之前）。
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
#[must_use]
pub fn shared_commit_helper_home(sources: &[(String, String)]) -> Option<String> {
    sources.iter().find_map(|(_, text)| {
        let lines: Vec<&str> = text.lines().collect();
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
    for (lineno, line) in production.lines().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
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
    let Some(open) = rest
        .find('[')
        .and_then(|first| rest[first + 1..].find('[').map(|second| first + 1 + second))
    else {
        return Vec::new();
    };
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
