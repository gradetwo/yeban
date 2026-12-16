//! ⭐ T-FIX-339（插件崩溃隔离）：子进程探测器。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::AraFactoryInfo;
use crate::error::HostError;
use crate::types::{PluginClass, PluginKind};

/// 探针环境变量名（指向探针可执行文件）。
pub const PROBE_BIN_ENV: &str = "YEBAN_PLUGIN_PROBE_BIN";
/// 默认探针可执行文件名（与 `Cargo.toml` 的 `[[bin]]` 同名）。
pub const PROBE_BIN_NAME: &str = "yeban-plugin-probe";
/// 默认探测超时。
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// 超时覆盖环境变量名（毫秒；判据/部署按需压短）。
pub const PROBE_TIMEOUT_ENV: &str = "YEBAN_PLUGIN_PROBE_TIMEOUT_MS";

/// 当前探测超时：优先读 [`PROBE_TIMEOUT_ENV`]（毫秒），否则 [`DEFAULT_PROBE_TIMEOUT`]。
#[must_use]
pub fn probe_timeout() -> Duration {
    std::env::var(PROBE_TIMEOUT_ENV)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_PROBE_TIMEOUT)
}

fn esc(s: &str) -> String {
    s.replace('%', "%25")
        .replace('\t', "%09")
        .replace('\n', "%0A")
        .replace('\r', "%0D")
}

fn unesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let hi = chars.next();
            let lo = chars.next();
            if let (Some(hi), Some(lo)) = (hi, lo) {
                let hex: String = [hi, lo].iter().collect();
                if let Ok(b) = u8::from_str_radix(&hex, 16) {
                    out.push(b as char);
                    continue;
                }
            }
            out.push('%');
            if let Some(hi) = hi {
                out.push(hi);
            }
            if let Some(lo) = lo {
                out.push(lo);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// 在子进程内执行扫描探测，把结果写到 stdout（供父进程按协议解析）。
///
/// 返回 `false` 表示写了 `E` 行（模块加载或类表解析失败）。调用方据此给出非零退出码，
/// 否则脚本只能靠解析 stdout 才知道失败（T-FIX-2019554 F-05）。
#[must_use]
pub fn run_probe_scan(path: &str) -> bool {
    let mut stdout = std::io::stdout().lock();
    let mut ok = true;
    match crate::vst3::Vst3Module::load(path) {
        Err(error) => {
            ok = false;
            let _ = writeln!(stdout, "E\t{}", esc(&error.to_string()));
        }
        Ok(module) => {
            match crate::vst3::inspect_loaded_module(&module) {
                Err(error) => {
                    ok = false;
                    let _ = writeln!(stdout, "E\t{}", esc(&error.to_string()));
                }
                Ok((vendor, classes)) => {
                    let _ = writeln!(stdout, "V\t{}", esc(&vendor));
                    for class in &classes {
                        let kind = match class.kind {
                            PluginKind::Instrument => "i",
                            PluginKind::Effect => "e",
                            PluginKind::Unknown => "u",
                        };
                        let err = class.error.as_deref().map_or("-".to_owned(), esc);
                        let _ = writeln!(
                            stdout,
                            "C\t{}\t{}\t{}\t{}\t{}",
                            crate::types::tuid_hex(&class.id),
                            esc(&class.name),
                            esc(&class.category),
                            kind,
                            err
                        );
                    }
                }
            }
            if let Some(ara) = crate::ara::inspect_ara_factory(&module) {
                let types: Vec<String> = ara
                    .analyzeable_content_types
                    .iter()
                    .map(|v| v.to_string())
                    .collect();
                let _ = writeln!(
                    stdout,
                    "A\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    esc(&ara.plug_in_name),
                    esc(&ara.manufacturer),
                    esc(&ara.version),
                    esc(&ara.factory_id),
                    esc(&ara.document_archive_id),
                    types.join(","),
                    ara.supported_playback_transformation_flags,
                    ara.lowest_api_generation,
                    ara.highest_api_generation,
                );
            }
            let _ = writeln!(stdout, "OK");
        }
    }
    let _ = stdout.flush();
    ok
}

/// 子进程扫描结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeScanResult {
    /// 厂商名（子进程读到的 `PFactoryInfo.vendor`）。
    pub vendor: String,
    /// 工厂类表（含每个类的实例化探针结论）。
    pub classes: Vec<PluginClass>,
    /// 模块级失败原因（崩溃 / 超时 / 加载失败；此时 `classes` 为空）。
    pub error: Option<String>,
    /// ARA 能力（子进程探针读到的全字段；无 ARA 时为 `None`）。
    pub ara: Option<AraFactoryInfo>,
}

/// 探针不可用的原因（区分「没配置」与「配置了但文件没了」）。
///
/// `probe_binary_path` 以前把这两种情况都折成 `None`，调用方只能静默退回进程内；
/// 现在逐项区分，供 stderr 与面板状态行响亮说明（T-FIX-2019356 / 审计 098 F2）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeGap {
    /// `YEBAN_PLUGIN_PROBE_BIN` 已设置，但指向的路径不是文件（被隔离、删除或写错）。
    EnvNotFile(PathBuf),
    /// 环境变量未设置，且当前可执行文件的同目录与上级目录下都没有探针。
    SiblingMissing(PathBuf),
    /// 取当前可执行文件路径失败，无法判断同目录探针。
    CurrentExeUnknown,
}

impl ProbeGap {
    /// 语言中立的原因详情（本地化文案在调用方按 [`ProbeGap`] 分支拼）。
    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::EnvNotFile(path) => format!("{PROBE_BIN_ENV}={}", path.display()),
            Self::SiblingMissing(path) => format!("sibling={}", path.display()),
            Self::CurrentExeUnknown => "current_exe=unknown".to_owned(),
        }
    }

    /// 探针不可用时给隔离宿主的响亮错误（与扫描侧共用同一份定位结论）。
    fn isolation_message(&self) -> String {
        match self {
            Self::EnvNotFile(path) => {
                format!("{PROBE_BIN_ENV} 指向的探针不存在: {}", path.display())
            }
            Self::SiblingMissing(path) => format!(
                "找不到进程外隔离探针 {}（请部署该二进制或设置 {PROBE_BIN_ENV}）",
                path.display()
            ),
            Self::CurrentExeUnknown => "取当前 exe 路径失败".to_owned(),
        }
    }

    /// stderr 响亮行（`PLUGIN-PROBE state=unavailable`）。
    #[must_use]
    pub fn log_line(&self) -> String {
        format!(
            "PLUGIN-PROBE state=unavailable reason={} detail={}",
            match self {
                Self::EnvNotFile(_) => "configured-missing",
                Self::SiblingMissing(_) => "sibling-missing",
                Self::CurrentExeUnknown => "current-exe-unknown",
            },
            self.detail()
        )
    }
}

fn probe_file_name(exe_suffix: &str) -> String {
    format!("{PROBE_BIN_NAME}{exe_suffix}")
}

fn sibling_probe_path(exe: &Path, exe_suffix: &str) -> PathBuf {
    exe.with_file_name(probe_file_name(exe_suffix))
}

/// 探针候选路径（顺序：当前 exe 同目录 → 上级目录；文件名一律带平台后缀）。
fn probe_candidate_paths(exe: &Path, exe_suffix: &str) -> Vec<PathBuf> {
    let Some(parent) = exe.parent() else {
        return Vec::new();
    };
    let mut candidates = vec![parent.join(probe_file_name(exe_suffix))];
    if let Some(grand) = parent.parent() {
        candidates.push(grand.join(probe_file_name(exe_suffix)));
    }
    candidates
}

/// 定位逻辑的可注入版本（判据不碰全局环境变量）。
fn resolve_probe(env: Option<&str>, exe: Option<&Path>) -> Result<PathBuf, ProbeGap> {
    resolve_probe_with_suffix(env, exe, std::env::consts::EXE_SUFFIX)
}

fn resolve_probe_with_suffix(
    env: Option<&str>,
    exe: Option<&Path>,
    exe_suffix: &str,
) -> Result<PathBuf, ProbeGap> {
    if let Some(raw) = env {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Ok(path);
        }
        return Err(ProbeGap::EnvNotFile(path));
    }
    let exe = exe.ok_or(ProbeGap::CurrentExeUnknown)?;
    let candidates = probe_candidate_paths(exe, exe_suffix);
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }
    let expected = candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| sibling_probe_path(exe, exe_suffix));
    Err(ProbeGap::SiblingMissing(expected))
}

/// 定位探针可执行文件：区分「配置了但文件不可用」与「同目录未部署」。
pub fn probe_binary_lookup() -> Result<PathBuf, ProbeGap> {
    let env = std::env::var(PROBE_BIN_ENV).ok();
    let exe = std::env::current_exe().ok();
    resolve_probe(env.as_deref(), exe.as_deref())
}

/// 定位探针可执行文件（兼容旧调用点；新调用点请用 [`probe_binary_lookup`] 以拿到原因）。
#[must_use]
pub fn probe_binary_path() -> Option<PathBuf> {
    probe_binary_lookup().ok()
}

/// 隔离宿主（离线隔离／实时隔离）共用的探针定位入口：只转发到同一份解析逻辑。
pub(crate) fn isolation_probe_path() -> Result<PathBuf, HostError> {
    probe_binary_lookup().map_err(|gap| HostError::IsolationUnavailable(gap.isolation_message()))
}

fn decode(output: &str) -> ProbeScanResult {
    let mut vendor = String::new();
    let mut classes = Vec::new();
    let mut error = None;
    let mut ara = None;
    for line in output.lines() {
        let mut parts = line.split('\t');
        match parts.next() {
            Some("V") => vendor = parts.next().map(unesc).unwrap_or_default(),
            Some("C") => {
                let id_hex = parts.next().unwrap_or("");
                let name = parts.next().map(unesc).unwrap_or_default();
                let category = parts.next().map(unesc).unwrap_or_default();
                let kind = match parts.next() {
                    Some("i") => PluginKind::Instrument,
                    Some("e") => PluginKind::Effect,
                    _ => PluginKind::Unknown,
                };
                let err = parts.next().map(unesc).filter(|s| s != "-");
                let id = crate::types::tuid_from_hex(id_hex);
                let non_component = crate::vst3::is_non_component_class(&category);
                classes.push(PluginClass {
                    id,
                    name,
                    category,
                    non_component,
                    kind,
                    error: err,
                });
            }
            Some("E") => error = Some(parts.next().map(unesc).unwrap_or_default()),
            Some("A") => {
                let next = |parts: &mut std::str::Split<'_, char>| -> String {
                    parts.next().map(unesc).unwrap_or_default()
                };
                let types: Vec<i32> = next(&mut parts)
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse().ok())
                    .collect();
                ara = Some(AraFactoryInfo {
                    plug_in_name: next(&mut parts),
                    manufacturer: next(&mut parts),
                    version: next(&mut parts),
                    factory_id: next(&mut parts),
                    document_archive_id: next(&mut parts),
                    analyzeable_content_types: types,
                    supported_playback_transformation_flags: parts
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                    lowest_api_generation: parts.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                    highest_api_generation: parts.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                });
            }
            _ => {}
        }
    }
    ProbeScanResult {
        vendor,
        classes,
        error,
        ara,
    }
}

/// 在子进程里探测一个模块；返回 `None` 表示探针不可用（未部署 / 无法启动），
#[must_use]
pub fn spawn_scan(path: &Path, timeout: Duration) -> Option<ProbeScanResult> {
    let bin = match probe_binary_lookup() {
        Ok(bin) => bin,
        Err(gap) => {
            eprintln!("{}", gap.log_line());
            return None;
        }
    };
    let mut child = match std::process::Command::new(&bin)
        .arg("scan")
        .arg(path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            // lookup 成功后仍可能 spawn 失败（文件被删 / 权限 / 资源耗尽）：
            // 响亮告警并回 None，调用方降级为带 error 的描述符（T-FIX-2019682 F1）。
            eprintln!(
                "PLUGIN-PROBE state=spawn-failed bin={} error={error}",
                bin.display()
            );
            return None;
        }
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut output = String::new();
                use std::io::Read as _;
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_string(&mut output);
                }
                if status.success() {
                    return Some(decode(&output));
                }
                return Some(ProbeScanResult {
                    vendor: String::new(),
                    classes: Vec::new(),
                    error: Some(format!(
                        "插件探测子进程异常退出（status={status}）—— 插件可能已崩溃"
                    )),
                    ara: None,
                });
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Some(ProbeScanResult {
                        vendor: String::new(),
                        classes: Vec::new(),
                        error: Some(format!(
                            "插件探测超时（{} ms）—— 插件可能已挂起",
                            timeout.as_millis()
                        )),
                        ara: None,
                    });
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                return Some(ProbeScanResult {
                    vendor: String::new(),
                    classes: Vec::new(),
                    error: Some("插件探测子进程状态查询失败".to_owned()),
                    ara: None,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_probe_that_disappeared_is_not_silent() {
        let gap = resolve_probe(Some("/nonexistent/dir/yeban-plugin-probe"), None).unwrap_err();
        assert_eq!(
            gap,
            ProbeGap::EnvNotFile(PathBuf::from("/nonexistent/dir/yeban-plugin-probe"))
        );
        assert!(gap.log_line().contains("reason=configured-missing"));
        assert!(gap.detail().starts_with("YEBAN_PLUGIN_PROBE_BIN="));
    }

    #[test]
    fn sibling_probe_path_appends_exe_suffix() {
        let exe = Path::new("/opt/yeban/bin/yeban");
        assert_eq!(
            sibling_probe_path(exe, ".exe"),
            PathBuf::from("/opt/yeban/bin/yeban-plugin-probe.exe")
        );
        assert_eq!(
            sibling_probe_path(exe, ""),
            PathBuf::from("/opt/yeban/bin/yeban-plugin-probe")
        );
    }

    #[test]
    fn missing_sibling_probe_names_the_expected_path() {
        let gap = resolve_probe(None, Some(Path::new("/opt/yeban/bin/yeban")))
            .expect_err("no probe beside the exe");
        let expected = PathBuf::from(format!(
            "/opt/yeban/bin/{PROBE_BIN_NAME}{}",
            std::env::consts::EXE_SUFFIX
        ));
        assert_eq!(gap, ProbeGap::SiblingMissing(expected));
        assert!(gap.log_line().contains("reason=sibling-missing"));
        assert!(
            gap.log_line()
                .contains(&format!("{PROBE_BIN_NAME}{}", std::env::consts::EXE_SUFFIX))
        );
    }

    #[test]
    fn sibling_probe_with_platform_suffix_is_found() {
        let dir = std::env::temp_dir().join(format!("yeban-probe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp probe dir");
        let exe = dir.join(format!("yeban{}", std::env::consts::EXE_SUFFIX));
        let probe = dir.join(format!("{PROBE_BIN_NAME}{}", std::env::consts::EXE_SUFFIX));
        let gap = resolve_probe(None, Some(&exe)).expect_err("probe not written yet");
        assert_eq!(gap, ProbeGap::SiblingMissing(probe.clone()));
        assert!(gap.log_line().contains(&probe.display().to_string()));
        std::fs::write(&probe, b"probe").expect("write sibling probe");
        let found = resolve_probe(None, Some(&exe)).expect("sibling probe should be found");
        assert_eq!(found, probe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_candidates_include_parent_with_exe_suffix() {
        let root = std::env::temp_dir().join(format!(
            "yeban-probe-candidates-test-{}",
            std::process::id()
        ));
        let bin = root.join("bin");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&bin).expect("create temp bin dir");
        let exe = bin.join("yeban.exe");
        let sibling = bin.join(format!("{PROBE_BIN_NAME}.exe"));
        let parent = root.join(format!("{PROBE_BIN_NAME}.exe"));
        assert_eq!(
            probe_candidate_paths(&exe, ".exe"),
            vec![sibling.clone(), parent.clone()]
        );
        let gap =
            resolve_probe_with_suffix(None, Some(&exe), ".exe").expect_err("probe not written yet");
        assert_eq!(gap, ProbeGap::SiblingMissing(sibling.clone()));
        std::fs::write(&parent, b"probe").expect("write parent probe");
        let found = resolve_probe_with_suffix(None, Some(&exe), ".exe")
            .expect("parent probe with .exe suffix should be found");
        assert_eq!(found, parent);
        std::fs::write(&sibling, b"probe").expect("write sibling probe");
        let found = resolve_probe_with_suffix(None, Some(&exe), ".exe")
            .expect("sibling probe should take priority over parent");
        assert_eq!(found, sibling);
        let override_path = root.join("custom-probe.exe");
        std::fs::write(&override_path, b"probe").expect("write override probe");
        let raw_override = override_path.to_str().expect("temp path is UTF-8");
        let found = resolve_probe_with_suffix(Some(raw_override), Some(&exe), ".exe")
            .expect("env override should win");
        assert_eq!(found, override_path);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unlocatable_exe_is_reported_separately() {
        let gap = resolve_probe(None, None).unwrap_err();
        assert_eq!(gap, ProbeGap::CurrentExeUnknown);
        assert!(gap.log_line().contains("reason=current-exe-unknown"));
    }

    #[test]
    fn esc_unesc_round_trip() {
        let raw = "a\tb\nc%d\re";
        assert_eq!(unesc(&esc(raw)), raw);
    }
}
