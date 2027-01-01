//! `[D56]` **按需诊断包**：把调试信息与相关文件采集进一个 `.zip`，供人工取回复现与排查。
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// 诊断包落盘策略：是否允许覆盖已存在的同名包。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportPolicy {
    /// `true` = 已存在同名包时覆盖，并在回执 `overwritten` 披露；
    /// `false` = 响亮拒绝（`DiagError::TargetExists`），不静默覆盖。
    pub overwrite: bool,
}

/// 采集内容由**调用方**提供 —— 采集器不猜业务状态。
#[derive(Default)]
pub struct BundleInputs<'a> {
    /// `engine-state.json`：足以复现"当时处于什么状态"的引擎/会话快照。
    pub state_json: Option<&'a str>,
    /// `config.json`：本机配置层（调用方应已初筛；本模块仍会做一次路径脱敏）。
    pub config_json: Option<&'a str>,
    /// `logs/`：日志环形缓冲的副本。
    pub logs: &'a [(String, Vec<u8>)],
    /// `crashes/`：崩溃报告或上次异常退出的标记。
    pub crashes: &'a [(String, Vec<u8>)],
    /// `project/`：**仅在用户显式勾选时**才非空（默认空 ⇒ 不含工程，这是隐私决定）。
    pub project: &'a [(String, Vec<u8>)],
    /// 顶层披露条目（如 `missing-audio-assets.json`）：调用方已知的工程健康
    /// 事实，恒随包披露，不受 `project/` 隐私开关影响（不含工程文档本身）。
    pub disclosures: &'a [(String, Vec<u8>)],
}

/// 包内一个条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleEntry {
    /// zip 内的相对路径。
    pub name: String,
    /// 字节数。
    pub bytes: u64,
    /// `sha256` 十六进制小写。
    pub sha256: String,
}

/// 导出结果。
#[derive(Debug, Clone)]
pub struct BundleReport {
    /// 落盘的 `.zip` 路径。
    pub path: PathBuf,
    /// 压缩包字节数。
    pub bytes: u64,
    /// 压缩包自身的 `sha256`。
    pub sha256: String,
    /// 包内条目（含 `MANIFEST.txt` 自身）。
    pub entries: Vec<BundleEntry>,
    /// 本次是否覆盖了一个已存在的同名包（`overwrite=true` 时才可能为真）。
    pub overwritten: bool,
}

/// 失败原因。**不**吞异常：调用方（UI 对话框 / MCP 错误码）需要区分。
#[derive(Debug)]
pub enum DiagError {
    /// 文件系统失败。
    Io(String),
    /// 打包失败。
    Zip(String),
    /// 输出目录不存在。
    MissingOutDir(PathBuf),
    /// 同名诊断包已存在且未授权覆盖（与导出 midi/musicxml 的 `exportTargetExists` 同口径）。
    TargetExists(PathBuf),
}

impl std::fmt::Display for DiagError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(m) => write!(f, "诊断包 I/O 失败: {m}"),
            Self::Zip(m) => write!(f, "诊断包打包失败: {m}"),
            Self::MissingOutDir(p) => write!(f, "输出目录不存在: {}", p.display()),
            Self::TargetExists(p) => write!(f, "同名诊断包已存在，拒绝覆盖: {}", p.display()),
        }
    }
}

impl std::error::Error for DiagError {}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// 脱敏：把 `$HOME` 的绝对路径替换为字面量 `$HOME`。
#[must_use]
pub fn redact(bytes: &[u8]) -> Vec<u8> {
    redact_with(
        bytes,
        &std::env::var("HOME").unwrap_or_default(),
        &std::env::var("USERPROFILE").unwrap_or_default(),
    )
}

/// `home` 是否是**可用的脱敏针**。
fn is_redactable_home(home: &str) -> bool {
    if home.is_empty() || home == "/" || home == "\\" {
        return false;
    }
    let bytes = home.as_bytes();
    !(bytes.len() == 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\'))
}

/// 纯函数版本，便于在**不改进程环境**的前提下钉住红/绿对照。
fn redact_with(bytes: &[u8], home: &str, userprofile: &str) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return bytes.to_vec(); // 二进制条目原样保留
    };
    let mut out = text.to_string();
    if is_redactable_home(home) {
        out = out.replace(home, "$HOME");
    }
    if !userprofile.is_empty() {
        out = out.replace(userprofile, "$USERPROFILE");
    }
    out = redact_secret_values(&out);
    out.into_bytes()
}

/// 凭据字段名判定：大小写不敏感、忽略 `_`/`-`/`.` 分隔，支持嵌套与数组里的同名键。
fn is_sensitive_key(raw: &str) -> bool {
    let normalized: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    const EXACT: &[&str] = &[
        "apikey",
        "apikeys",
        "password",
        "passwd",
        "passphrase",
        "token",
        "accesstoken",
        "refreshtoken",
        "authtoken",
        "bearertoken",
        "sessiontoken",
        "secret",
        "clientsecret",
        "credential",
        "credentials",
        "authorization",
        "proxyauthorization",
        "cookie",
        "setcookie",
        "privatekey",
    ];
    EXACT.contains(&normalized.as_str())
        || normalized.ends_with("password")
        || normalized.ends_with("secret")
        || normalized.ends_with("apikey")
        || normalized.ends_with("token")
        || normalized.ends_with("credential")
        || normalized.ends_with("credentials")
}

const REDACTED: &str = "<redacted>";

/// 找 JSON 字符串的闭合引号位置（处理反斜杠转义）；`start` 必须指向开引号。
fn quoted_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start.saturating_add(1);
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = index.saturating_add(2),
            b'"' => return Some(index),
            _ => index += 1,
        }
    }
    None
}

fn array_is_string_list(bytes: &[u8]) -> bool {
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\"' => {
                let Some(end) = quoted_end(bytes, index) else {
                    return false;
                };
                index = end + 1;
            }
            b'[' | b']' | b',' | b' ' | b'\t' | b'\r' | b'\n' => index += 1,
            _ => return false,
        }
    }
    true
}

fn redact_quoted_strings_in_array(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            out.push('"');
            out.push_str(REDACTED);
            out.push('"');
            index = quoted_end(bytes, index).map_or(bytes.len(), |end| end + 1);
        } else {
            let ch = raw[index..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            index += ch.len_utf8();
        }
    }
    out
}

/// JSON 形态扫描：`"api_key":"secret"` → `"api_key":"<redacted>"`，嵌套对象递归扫描，
/// 敏感键下的纯字符串数组逐元素遮蔽；保留合法 JSON 与其它字段。返回 (结果, 是否遮蔽)。
fn redact_json_secrets(text: &str) -> (String, bool) {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut changed = false;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'"' {
            let ch = text[index..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        let Some(key_end) = quoted_end(bytes, index) else {
            out.push_str(&text[index..]);
            break;
        };
        let key = &text[index + 1..key_end];
        // Find the following colon (allow whitespace).
        let mut cursor = key_end + 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | b'\r' | b'\n') {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b':' {
            out.push_str(&text[index..=key_end]);
            index = key_end + 1;
            continue;
        }
        let colon = cursor;
        cursor += 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t' | b'\r' | b'\n') {
            cursor += 1;
        }
        if is_sensitive_key(key) && cursor < bytes.len() {
            if bytes[cursor] == b'"' {
                if let Some(value_end) = quoted_end(bytes, cursor) {
                    out.push_str(&text[index..=colon]);
                    out.push_str(&text[colon + 1..cursor]);
                    out.push('"');
                    out.push_str(REDACTED);
                    out.push('"');
                    index = value_end + 1;
                    changed = true;
                    continue;
                }
            }
            if bytes[cursor] == b'[' {
                // Match array brackets respecting quoted strings.
                let mut depth = 0usize;
                let mut scan = cursor;
                while scan < bytes.len() {
                    match bytes[scan] {
                        b'"' => {
                            scan = quoted_end(bytes, scan).map_or(bytes.len(), |end| end);
                        }
                        b'[' => depth += 1,
                        b']' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                let slice = &text[cursor..=scan];
                                if array_is_string_list(slice.as_bytes()) {
                                    out.push_str(&text[index..=colon]);
                                    out.push_str(&text[colon + 1..cursor]);
                                    out.push_str(&redact_quoted_strings_in_array(slice));
                                    index = scan + 1;
                                    changed = true;
                                } else {
                                    // Nested objects: keep scanning their keys normally.
                                    out.push_str(&text[index..=cursor]);
                                    index = cursor + 1;
                                }
                                break;
                            }
                        }
                        _ => {}
                    }
                    scan += 1;
                }
                if scan >= bytes.len() {
                    out.push_str(&text[index..=cursor]);
                    index = cursor + 1;
                }
                continue;
            }
        }
        out.push_str(&text[index..=key_end]);
        index = key_end + 1;
    }
    (out, changed)
}

/// 非 JSON 的 `key=value` / `key: value` 形态（日志、崩溃条目、环境变量）：
/// 仅遮蔽敏感键的值；不触碰正常日志字段。
fn redact_key_value_secrets(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let is_ident = byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.');
        if !is_ident || (index > 0 && bytes[index - 1].is_ascii_alphanumeric()) {
            let ch = text[index..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        let token_start = index;
        let mut token_end = index;
        while token_end < bytes.len()
            && (bytes[token_end].is_ascii_alphanumeric()
                || matches!(bytes[token_end], b'_' | b'-' | b'.'))
        {
            token_end += 1;
        }
        let quoted_context = token_start > 0 && bytes[token_start - 1] == b'"';
        let mut cursor = token_end;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        let has_separator = cursor < bytes.len() && matches!(bytes[cursor], b'=' | b':');
        if !has_separator || quoted_context || !is_sensitive_key(&text[token_start..token_end]) {
            out.push_str(&text[token_start..token_end]);
            index = token_end;
            continue;
        }
        // Copy key + spaces + separator + spaces.
        cursor += 1;
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        out.push_str(&text[token_start..cursor]);
        if cursor >= bytes.len() {
            index = cursor;
            continue;
        }
        if bytes[cursor] == b'"' {
            if let Some(end) = quoted_end(bytes, cursor) {
                out.push('"');
                out.push_str(REDACTED);
                out.push('"');
                index = end + 1;
                continue;
            }
        }
        // Bare token, or `Authorization: Bearer <token>`: mask the credential value.
        let value_start = cursor;
        let mut value_end = cursor;
        while value_end < bytes.len()
            && !matches!(
                bytes[value_end],
                b' ' | b'\t' | b'\r' | b'\n' | b',' | b';' | b'}' | b']'
            )
        {
            value_end += 1;
        }
        let value = &text[value_start..value_end];
        if matches!(
            value.to_ascii_lowercase().as_str(),
            "bearer" | "basic" | "token"
        ) {
            let mut next = value_end;
            while next < bytes.len() && matches!(bytes[next], b' ' | b'\t') {
                next += 1;
            }
            let secret_end = text[next..]
                .bytes()
                .position(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b';'))
                .map_or(bytes.len(), |offset| next + offset);
            out.push_str(value);
            out.push_str(&text[value_end..next]);
            if secret_end > next {
                out.push_str(REDACTED);
            }
            index = secret_end;
        } else if value.is_empty() {
            index = value_end;
        } else {
            out.push_str(REDACTED);
            index = value_end;
        }
    }
    out
}

/// 对任意文本条目做凭据脱敏（JSON 嵌套/数组 + key=value 日志形态）。
#[must_use]
pub fn redact_secret_values(text: &str) -> String {
    let (json_redacted, changed) = redact_json_secrets(text);
    if changed {
        // JSON pass already masked credential values; still run the key=value
        // pass only for non-JSON segments? Running it over JSON is harmless:
        // quoted keys are skipped by `quoted_context`.
        return redact_key_value_secrets(&json_redacted);
    }
    redact_key_value_secrets(text)
}

fn env_txt() -> Vec<u8> {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let mut s = String::new();
    s.push_str(&format!("os={}\n", std::env::consts::OS));
    s.push_str(&format!("arch={}\n", std::env::consts::ARCH));
    s.push_str(&format!("family={}\n", std::env::consts::FAMILY));
    s.push_str(&format!(
        "pkg=yeban-diagnostics {}\n",
        env!("CARGO_PKG_VERSION")
    ));
    s.push_str(&format!("profile={profile}\n"));
    s.push_str("features=<not introspectable at runtime>\n");
    s.into_bytes()
}

fn git_txt() -> Vec<u8> {
    fn run(args: &[&str]) -> Option<String> {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        if !out.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
    let head = run(&["rev-parse", "HEAD"])
        .or_else(|| {
            option_env!("YEBAN_GIT_HEAD")
                .filter(|v| !v.is_empty() && *v != "unknown")
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unavailable".into());
    let branch =
        run(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_else(|| "unavailable".into());
    let dirty = run(&["status", "--porcelain"]).unwrap_or_else(|| "unavailable".into());
    let dirty_flag = if dirty == "unavailable" {
        "unavailable".to_string()
    } else if dirty.is_empty() {
        "clean".to_string()
    } else {
        format!("dirty ({} entries)", dirty.lines().count())
    };
    format!("head={head}\nbranch={branch}\nworktree={dirty_flag}\n").into_bytes()
}

fn now_stamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `MANIFEST.txt` 由**同一份条目列表**生成 —— 即"实际写进 zip 的那份"，
fn manifest_txt(entries: &[BundleEntry]) -> Vec<u8> {
    let mut s = format!(
        "# yeban diagnostic bundle\nschema=1\ngenerated_unix={}\nentries={}\n",
        now_stamp(),
        entries.len()
    );
    for e in entries {
        s.push_str(&format!("{}\t{}\t{}\n", e.sha256, e.bytes, e.name));
    }
    s.into_bytes()
}

fn sanitize_bundle_entry_name(name: &str) -> Result<&str, DiagError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(DiagError::Io(format!("非法诊断包条目名: {name:?}")));
    }
    Ok(name)
}

/// 采集并打包。返回落盘路径、字节数与包内清单。
///
/// 同名包已存在时：`policy.overwrite=false` 响亮拒绝（[`DiagError::TargetExists`]），
/// 不静默覆盖；`policy.overwrite=true` 才覆盖，并在回执 `overwritten` 披露。
pub fn export_diagnostics(
    out_dir: &Path,
    inputs: BundleInputs<'_>,
    policy: ExportPolicy,
) -> Result<BundleReport, DiagError> {
    if !out_dir.is_dir() {
        return Err(DiagError::MissingOutDir(out_dir.to_path_buf()));
    }

    let mut items: Vec<(String, Vec<u8>)> =
        vec![("env.txt".into(), env_txt()), ("git.txt".into(), git_txt())];
    if let Some(s) = inputs.state_json {
        items.push(("engine-state.json".into(), s.as_bytes().to_vec()));
    }
    if let Some(c) = inputs.config_json {
        items.push(("config.json".into(), c.as_bytes().to_vec()));
    }
    for (name, bytes) in inputs.logs {
        let safe = sanitize_bundle_entry_name(name)?;
        items.push((format!("logs/{safe}"), bytes.clone()));
    }
    for (name, bytes) in inputs.crashes {
        let safe = sanitize_bundle_entry_name(name)?;
        items.push((format!("crashes/{safe}"), bytes.clone()));
    }
    for (name, bytes) in inputs.project {
        let safe = sanitize_bundle_entry_name(name)?;
        items.push((format!("project/{safe}"), bytes.clone()));
    }
    for (name, bytes) in inputs.disclosures {
        let safe = sanitize_bundle_entry_name(name)?;
        items.push((safe.to_owned(), bytes.clone()));
    }
    let items: Vec<(String, Vec<u8>)> = items.into_iter().map(|(n, b)| (n, redact(&b))).collect();

    let mut entries: Vec<BundleEntry> = items
        .iter()
        .map(|(name, bytes)| BundleEntry {
            name: name.clone(),
            bytes: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        })
        .collect();

    let manifest = manifest_txt(&entries);
    entries.push(BundleEntry {
        name: "MANIFEST.txt".into(),
        bytes: manifest.len() as u64,
        sha256: sha256_hex(&manifest),
    });

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zw = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in &items {
            zw.start_file(name.as_str(), opts)
                .map_err(|e| DiagError::Zip(e.to_string()))?;
            zw.write_all(bytes)
                .map_err(|e| DiagError::Io(e.to_string()))?;
        }
        zw.start_file("MANIFEST.txt", opts)
            .map_err(|e| DiagError::Zip(e.to_string()))?;
        zw.write_all(&manifest)
            .map_err(|e| DiagError::Io(e.to_string()))?;
        zw.finish().map_err(|e| DiagError::Zip(e.to_string()))?;
    }
    let zip_bytes = buf.into_inner();

    let digest = sha256_hex(&zip_bytes);
    let short = &digest[..7];
    let file_name = format!("yeban-diagnostics-{}-{short}.zip", now_stamp());
    let path = out_dir.join(&file_name);
    // 同名包是否已存在（含悬空符号链接，与导出 midi/musicxml 的存在性口径一致）。
    // 未授权覆盖时响亮拒绝，不静默顶掉预置/用户文件。
    let target_existed = match std::fs::symlink_metadata(&path) {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(DiagError::Io(error.to_string())),
    };
    if target_existed && !policy.overwrite {
        return Err(DiagError::TargetExists(path));
    }
    static DIAG_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = DIAG_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = out_dir.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(&zip_bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, &path)?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(DiagError::Io(e.to_string()));
    }

    Ok(BundleReport {
        path,
        bytes: zip_bytes.len() as u64,
        sha256: digest,
        entries,
        overwritten: target_existed,
    })
}

/// 本版本**没有**把配置层暴露给采集器时使用的诚实标记。
#[must_use]
pub fn unavailable_config_json() -> String {
    unavailable_config_json_with_reason("config file not found or not readable on this host")
}

/// 带具体原因的配置不可用 JSON 标记（路径已脱敏）。
#[must_use]
pub fn unavailable_config_json_with_reason(reason: &str) -> String {
    let safe_reason = String::from_utf8_lossy(&redact(reason.as_bytes())).into_owned();
    let escaped = safe_reason.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"note":"{escaped}","source":"unavailable"}}"#)
}

/// 日志不可用时的显式占位条目（`logs/unavailable.txt`）。
#[must_use]
pub fn unavailable_logs_entry(reason: &str) -> (String, Vec<u8>) {
    let body = format!("status=unavailable\nreason={reason}\n");
    ("unavailable.txt".to_owned(), redact(body.as_bytes()))
}

/// 崩溃 / 异常退出标记不可用时的显式占位条目（`crashes/unavailable.txt`）。
#[must_use]
pub fn unavailable_crashes_entry(reason: &str) -> (String, Vec<u8>) {
    let body = format!("status=unavailable\nreason={reason}\n");
    ("unavailable.txt".to_owned(), redact(body.as_bytes()))
}

/// 单文件最大采集字节数（256 KiB；超大文件截尾取最近内容，避免诊断包失控）。
const MAX_COLLECTED_FILE_BYTES: usize = 256 * 1024;
/// 每个目录最多采集的近期文件数。
const MAX_COLLECTED_FILES: usize = 5;

/// 真实本地采集到的三类诊断输入（配置、日志、崩溃/异常退出标记）。
#[derive(Debug, Clone)]
pub struct CollectedDiagnostics {
    /// 脱敏后的本机 `settings.json` 内容；缺失或不可读时为 `source=unavailable` JSON。
    pub config_json: String,
    /// `logs/` 下的条目；无真实日志时必含一条 `unavailable.txt`，绝不静默留空。
    pub logs: Vec<(String, Vec<u8>)>,
    /// `crashes/` 下的条目；无真实崩溃/异常退出标记时必含一条 `unavailable.txt`，绝不静默留空。
    pub crashes: Vec<(String, Vec<u8>)>,
}

/// 解析平台配置根目录下的 `yeban` 目录（与 `yeban-app/src/settings.rs` 同口径）。
fn default_yeban_config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("yeban")
            })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|appdata| PathBuf::from(appdata).join("yeban"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("yeban"));
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config").join("yeban"))
    }
}

fn default_settings_path() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("YEBAN_SETTINGS_PATH").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    default_yeban_config_dir().map(|dir| dir.join("settings.json"))
}

fn default_log_dir() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("YEBAN_LOG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    default_yeban_config_dir().map(|dir| dir.join("logs"))
}

fn default_crash_dir() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("YEBAN_CRASH_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(explicit));
    }
    default_yeban_config_dir().map(|dir| dir.join("crashes"))
}

fn read_tail_capped(path: &Path, cap: usize) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len <= cap as u64 {
        let mut bytes = Vec::with_capacity(file_len as usize);
        file.read_to_end(&mut bytes)?;
        return Ok(bytes);
    }
    let header = b"[truncated: showing last bytes]\n";
    let mut out = Vec::with_capacity(header.len() + cap);
    out.extend_from_slice(header);
    file.seek(SeekFrom::End(-(cap as i64)))?;
    file.read_to_end(&mut out)?;
    Ok(out)
}

fn collect_recent_files_from_dir(
    dir: &Path,
    allowed_exts: &[&str],
    name_prefix_filter: Option<&str>,
) -> Vec<(String, Vec<u8>)> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut candidates: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if sanitize_bundle_entry_name(file_name).is_err() {
            continue;
        }
        if let Some(prefix) = name_prefix_filter
            && !file_name.starts_with(prefix)
        {
            continue;
        }
        if !allowed_exts.is_empty() {
            let ext_ok = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    allowed_exts
                        .iter()
                        .any(|want| ext.eq_ignore_ascii_case(want))
                });
            if !ext_ok {
                continue;
            }
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        candidates.push((mtime, file_name.to_owned(), path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut out = Vec::new();
    for (_, name, path) in candidates.into_iter().take(MAX_COLLECTED_FILES) {
        if let Ok(bytes) = read_tail_capped(&path, MAX_COLLECTED_FILE_BYTES) {
            out.push((name, redact(&bytes)));
        }
    }
    out
}

/// 无日志可采集时的**如实**原因：区分未配置日志目录、目录不存在、目录里
/// 没有日志文件、文件存在却读不到，不用一句笼统的「没找到」冒充全部情形。
fn logs_unavailable_reason(log_dir: Option<&Path>) -> String {
    let Some(dir) = log_dir else {
        return "no session log buffer was provided and no log directory is configured on this host"
            .to_owned();
    };
    if !dir.exists() {
        return format!(
            "no session log buffer was provided and the log directory does not exist: {}",
            dir.display()
        );
    }
    if !dir.is_dir() {
        return format!(
            "no session log buffer was provided and the log path is not a directory: {}",
            dir.display()
        );
    }
    let has_log_file = std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.path().is_file()
                && entry.path().extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("log") || ext.eq_ignore_ascii_case("txt")
                })
        })
    });
    if has_log_file {
        format!(
            "log files exist but none could be read from: {}",
            dir.display()
        )
    } else {
        format!(
            "no session log buffer was provided and the log directory contains no .log or .txt files: {}",
            dir.display()
        )
    }
}

/// 从指定路径采集配置、近期日志与崩溃/异常退出标记（纯路径版，供单测/集成测试隔离调用）。
#[must_use]
pub fn collect_bundle_from(
    settings_path: Option<&Path>,
    log_dir: Option<&Path>,
    crash_dir: Option<&Path>,
    extra_logs: Vec<(String, Vec<u8>)>,
    extra_crashes: Vec<(String, Vec<u8>)>,
) -> CollectedDiagnostics {
    let config_json = match settings_path {
        Some(path) if path.is_file() => match read_tail_capped(path, MAX_COLLECTED_FILE_BYTES) {
            Ok(bytes) => match String::from_utf8(redact(&bytes)) {
                Ok(text) if !text.trim().is_empty() => text,
                Ok(_) => unavailable_config_json_with_reason("settings file is empty"),
                Err(_) => unavailable_config_json_with_reason("settings file is not valid UTF-8"),
            },
            Err(error) => unavailable_config_json_with_reason(&format!(
                "failed to read settings file: {error}"
            )),
        },
        Some(_) => unavailable_config_json_with_reason("settings file does not exist"),
        None => unavailable_config_json_with_reason("platform config directory is unavailable"),
    };

    let mut logs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen_log_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (name, bytes) in extra_logs {
        if !bytes.is_empty()
            && sanitize_bundle_entry_name(&name).is_ok()
            && seen_log_names.insert(name.clone())
        {
            logs.push((name, redact(&bytes)));
        }
    }
    if let Some(dir) = log_dir
        && dir.is_dir()
    {
        for (name, bytes) in collect_recent_files_from_dir(dir, &["log", "txt"], None) {
            if seen_log_names.insert(name.clone()) {
                logs.push((name, bytes));
            }
        }
    }
    if logs.is_empty() {
        logs.push(unavailable_logs_entry(&logs_unavailable_reason(log_dir)));
    }

    let mut crashes: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen_crash_names: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for (name, bytes) in extra_crashes {
        if !bytes.is_empty()
            && sanitize_bundle_entry_name(&name).is_ok()
            && seen_crash_names.insert(name.clone())
        {
            crashes.push((name, redact(&bytes)));
        }
    }
    if let Some(dir) = crash_dir
        && dir.is_dir()
    {
        for (name, bytes) in
            collect_recent_files_from_dir(dir, &["log", "txt", "crash", "json"], None)
        {
            if seen_crash_names.insert(name.clone()) {
                crashes.push((name, bytes));
            }
        }
    }
    if let Some(parent) = settings_path.and_then(Path::parent)
        && parent.is_dir()
    {
        for (name, bytes) in
            collect_recent_files_from_dir(parent, &[], Some("settings.json.corrupt-"))
        {
            if seen_crash_names.insert(name.clone()) {
                crashes.push((name, bytes));
            }
        }
    }
    if crashes.is_empty() {
        crashes.push(unavailable_crashes_entry(
            "no crash reports or abnormal-exit markers found",
        ));
    }

    CollectedDiagnostics {
        config_json,
        logs,
        crashes,
    }
}

/// 使用本机默认/环境变量路径采集真实配置、近期日志与崩溃标记（GUI 与 MCP 共用同一入口）。
#[must_use]
pub fn collect_local_bundle(
    extra_logs: Vec<(String, Vec<u8>)>,
    extra_crashes: Vec<(String, Vec<u8>)>,
) -> CollectedDiagnostics {
    let settings = default_settings_path();
    let log_dir = default_log_dir();
    let crash_dir = default_crash_dir();
    collect_bundle_from(
        settings.as_deref(),
        log_dir.as_deref(),
        crash_dir.as_deref(),
        extra_logs,
        extra_crashes,
    )
}
