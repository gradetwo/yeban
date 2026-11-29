//! `[D56]` **按需诊断包**：把调试信息与相关文件采集进一个 `.zip`，供人工取回复现与排查。
//!
//! 负责人指令：「UI和MCP都要有采集调试信息及相关文件然后压缩包导出的功能，在遇到特殊问题时候，手工调用后采集信息回来复现和排查」。
//!
//! **为什么住在 `yeban-engine`**：UI（`yeban-app`）与 MCP（`yeban-mcp`）**都已**依赖引擎，而 D56 的判据要求两条入口
//! 调**同一个**函数。引擎也是唯一能满足红线 3（引擎层无 GUI 依赖）的共享位置 —— 本模块只用 `std` / `zip` / `sha2`。
//!
//! **依赖是预留的**：`zip 8.6.0`、`flate2 1.1.10`、`sha2 0.11.0` 在根清单里**早已声明**（本模块零新增依赖）。
//!
//! **隐私默认**：工程文件默认**不含**（`BundleInputs::project` 为空即不含）。写入前对所有条目做一次**脱敏**：
//! 把 `$HOME` 的绝对路径替换为字面量 `$HOME`。
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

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
}

impl std::fmt::Display for DiagError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(m) => write!(f, "诊断包 I/O 失败: {m}"),
            Self::Zip(m) => write!(f, "诊断包打包失败: {m}"),
            Self::MissingOutDir(p) => write!(f, "输出目录不存在: {}", p.display()),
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
///
/// `HOME` 为空或是根目录（`/`、`\`、`C:\`）时不拿它当针：否则包内所有路径
/// 分隔符都会被改写，诊断包不可读；根目录本身也不含用户身份。
///
/// 判据要求它**机械可验证**（对包内每个文件扫描，断言不出现真实 `$HOME` 字符串）。
#[must_use]
pub fn redact(bytes: &[u8]) -> Vec<u8> {
    redact_with(
        bytes,
        &std::env::var("HOME").unwrap_or_default(),
        &std::env::var("USERPROFILE").unwrap_or_default(),
    )
}

/// `home` 是否是**可用的脱敏针**。
///
/// 根目录（`/`、`\`、`C:\`）不能当针：`replace("/", "$HOME")` 会把包内所有
/// 路径分隔符都改写，JSON 与日志因此不可读。根目录本身也不携带用户身份信息，
/// 跳过它不损失隐私，反而保住诊断包的可复现价值。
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
    out.into_bytes()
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
    // **故意不写** features: 运行时无法内省启用的 cargo features,
    // 而 `cfg!(feature = "default")` 会触发 `unexpected_cfgs`（-D warnings 下即失败）。
    s.push_str("features=<not introspectable at runtime>\n");
    s.into_bytes()
}

fn git_txt() -> Vec<u8> {
    // 优先运行期 `git`；分发二进制不在仓库目录或无 `git` 时回退到编译期 `YEBAN_GIT_HEAD`。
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
/// 所以 sha256 判据比对的是真实产物，而不是第二份单独拼的清单。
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
/// # Errors
/// 输出目录不存在、条目名非法、写盘失败或打包失败时返回 [`DiagError`]。
pub fn export_diagnostics(
    out_dir: &Path,
    inputs: BundleInputs<'_>,
) -> Result<BundleReport, DiagError> {
    if !out_dir.is_dir() {
        return Err(DiagError::MissingOutDir(out_dir.to_path_buf()));
    }

    // 1) 收集内容条目（先脱敏，再哈希 —— 哈希必须对应"实际写出的字节"）。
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
    let items: Vec<(String, Vec<u8>)> = items.into_iter().map(|(n, b)| (n, redact(&b))).collect();

    // 2) 逐条哈希。
    let mut entries: Vec<BundleEntry> = items
        .iter()
        .map(|(name, bytes)| BundleEntry {
            name: name.clone(),
            bytes: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        })
        .collect();

    // 3) MANIFEST 由上面那份列表生成，然后它自己也成为一个条目。
    let manifest = manifest_txt(&entries);
    entries.push(BundleEntry {
        name: "MANIFEST.txt".into(),
        bytes: manifest.len() as u64,
        sha256: sha256_hex(&manifest),
    });

    // 4) 写 zip（依赖是根清单预留的 `zip 8.6`）。
    // 压缩法必须显式钉死 `Stored`：容器读取器（`yeban_model::container`）按设计只
    // 接受 stored（不引入 flate2）；而 `SimpleFileOptions::default()` 的压缩法是
    // feature 门控的 —— 工作区内任一成员启用 `zip/deflate`（`yeban-app` 为解音源
    // 包而开）就会经 feature unification 把全工作区的默认翻成 `Deflated`，包写出
    // 后读不回（CI run 44218024936：`UnsupportedCompression { index: 0, method: 8 }`）。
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

    // 5) 原子落盘：同目录临时文件写入 + fsync + rename，防半截诊断包。
    let digest = sha256_hex(&zip_bytes);
    let short = &digest[..7];
    let file_name = format!("yeban-diagnostics-{}-{short}.zip", now_stamp());
    let path = out_dir.join(&file_name);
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
    })
}

/// 本版本**没有**把配置层暴露给采集器时使用的诚实标记。
///
/// D56 判据要求 `config.json` **在场**；写"不可用"是在场且诚实，省略或留空都不是。
/// 两个入口（UI 动作与 MCP 工具）都调用本函数 —— 这就是"同一实现"的一部分，而不是各写一遍字符串。
#[must_use]
pub fn unavailable_config_json() -> String {
    r#"{"note":"config layer is not exposed to this surface in this build","source":"unavailable"}"#
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：诊断包的每个条目必须以 `stored`（method 0）写出。
    ///
    /// 读者 `yeban_model::container::read_container` 按设计只接受 stored（不引入
    /// flate2）；而 `zip::write::SimpleFileOptions::default()` 的压缩法是 feature
    /// 门控的 —— 工作区内任一成员启用 `zip/deflate`（`yeban-app` 为解音源包而开）
    /// 就会经 feature unification 把全工作区的默认翻成 `Deflated`（method 8），
    /// 于是包写出后读不回（CI run 44218024936：`UnsupportedCompression { index: 0,
    /// method: 8 }`，判据 `diagnostics_bundle_content_matches_the_project_included_flag`
    /// 在 `extension_tools.rs` 红）。方法必须显式钉死，绝不能留给默认值 —— 本测试
    /// 钉的就是写出侧的每个条目，不是读回侧的偶然通过。
    #[test]
    fn bundle_entries_are_stored_not_deflated() {
        let dir = std::env::temp_dir().join(format!(
            "yeban-diagnostics-stored-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("wall clock before epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let inputs = BundleInputs {
            state_json: Some(r#"{"transport":"stopped"}"#),
            config_json: Some(r#"{"note":"test"}"#),
            logs: &[("test.log".to_string(), b"log line\n".to_vec())],
            ..Default::default()
        };
        let report = export_diagnostics(&dir, inputs).expect("导出诊断包");
        let bytes = std::fs::read(&report.path).expect("读回诊断包");
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("打开诊断包");
        assert!(!archive.is_empty(), "诊断包不应为空");
        for i in 0..archive.len() {
            let file = archive.by_index(i).expect("读条目");
            let name = file.name().expect("条目名").into_owned();
            assert_eq!(
                file.compression(),
                zip::CompressionMethod::Stored,
                "条目 {name} 必须以 stored 写出（容器读取器拒 deflate），实为 {:?}",
                file.compression()
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unsafe_bundle_entry_names_are_rejected_and_redact_hides_home() {
        assert!(sanitize_bundle_entry_name("engine.log").is_ok());
        for bad in ["", ".", "..", "../secret", "a/b.log", "a\\b.log", "x\0y"] {
            assert!(
                sanitize_bundle_entry_name(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            let sample = format!("path={home}/project.yeban");
            let cleaned = String::from_utf8(redact(sample.as_bytes())).expect("utf8");
            assert!(!cleaned.contains(&home));
            assert!(cleaned.contains("$HOME/project.yeban"));
        }
    }
}
