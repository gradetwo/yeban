//! 发现文件：`ready.json` 与 `<pid>.json` 的读取与校验。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::OtcpError;

/// `ready.json` 的内容。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyFile {
    /// 进程 pid；发现文件即 `<control_dir>/<pid>.json`。
    pub pid: u32,
    /// 实例 id（⛔ 不是秘密）；须与发现文件的 `instanceId` 一致。
    #[serde(rename = "instanceId")]
    pub instance_id: String,
}

/// `<pid>.json` 发现文件的内容。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryFile {
    /// 控制 API 监听端口。
    pub port: u16,
    /// 进程 pid。
    pub pid: u32,
    /// 服务端启动时验证用的 nonce（⛔ 不记日志）。
    #[serde(rename = "launchNonce")]
    pub launch_nonce: Option<String>,
    /// 进程启动时间（Unix 毫秒）。
    #[serde(rename = "processStartTimeMs")]
    pub process_start_time_ms: u64,
    /// 控制 API token（⛔ 秘密，不记日志）。
    #[serde(default)]
    pub token: String,
    /// 服务端证明（⛔ 秘密，不记日志）。
    #[serde(default, rename = "serverProof")]
    pub server_proof: String,
    /// 实例 id（⛔ 不是秘密）。
    #[serde(default, rename = "instanceId")]
    pub instance_id: String,
}

impl DiscoveryFile {
    /// 去除秘密字段后的调试视图（日志只准打这个）。
    #[must_use]
    pub fn redacted_debug(&self) -> String {
        format!(
            "DiscoveryFile {{ port: {}, pid: {}, processStartTimeMs: {}, instanceId: {} }}",
            self.port, self.pid, self.process_start_time_ms, self.instance_id
        )
    }
}

/// 检查控制目录模式：须为 0700（组／其他不可写）。
pub fn check_control_dir_mode(dir: &Path) -> Result<(), OtcpError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir)
            .map_err(|error| OtcpError::io(format!("读控制目录 {} 失败: {error}", dir.display())))?
            .permissions()
            .mode()
            & 0o777;
        if mode & 0o077 != 0 {
            return Err(OtcpError::with_data(
                "otcpNotConfigured",
                format!(
                    "控制目录 {} 模式为 {mode:03o}（组／其他可写），服务端会静默拒绝 control API；须为 0700",
                    dir.display()
                ),
                serde_json::json!({"control_dir": dir.display().to_string(), "mode": format!("{mode:03o}")}),
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

/// 等待 `ready.json` 出现并解析（上限 `timeout`）。
pub fn wait_ready_file(dir: &Path, timeout: Duration) -> Result<ReadyFile, OtcpError> {
    let path = dir.join("ready.json");
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match fs::read_to_string(&path) {
            Ok(text) => {
                return serde_json::from_str::<ReadyFile>(&text).map_err(|error| {
                    OtcpError::protocol(format!("解析 {} 失败: {error}", path.display()))
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if std::time::Instant::now() >= deadline {
                    return Err(OtcpError::transport(format!(
                        "等 ready.json 超时（{} 秒）：{}",
                        timeout.as_secs(),
                        path.display()
                    )));
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(error) => {
                return Err(OtcpError::io(format!(
                    "读 {} 失败: {error}",
                    path.display()
                )));
            }
        }
    }
}

/// 读并校验发现文件。
pub fn read_discovery_file(path: &Path, expected_nonce: &str) -> Result<DiscoveryFile, OtcpError> {
    let text = fs::read_to_string(path)
        .map_err(|error| OtcpError::io(format!("读发现文件 {} 失败: {error}", path.display())))?;
    let file: DiscoveryFile = serde_json::from_str(&text).map_err(|error| {
        OtcpError::protocol(format!("解析发现文件 {} 失败: {error}", path.display()))
    })?;
    if file.launch_nonce.as_deref() != Some(expected_nonce) {
        return Err(OtcpError::protocol(format!(
            "发现文件 {} 的 launchNonce 与本次启动不符（陈旧文件）",
            path.display()
        )));
    }
    if !pid_alive(file.pid) {
        return Err(OtcpError::protocol(format!(
            "发现文件 {} 的 pid {} 已死（陈旧文件）",
            path.display(),
            file.pid
        )));
    }
    let start_ms = process_start_time_ms(file.pid).ok_or_else(|| {
        OtcpError::protocol(format!("读 pid {} 的启动时间失败（陈旧文件）", file.pid))
    })?;
    let delta = start_ms.abs_diff(file.process_start_time_ms);
    if delta > 2000 {
        return Err(OtcpError::protocol(format!(
            "发现文件 {} 的 processStartTimeMs 与实测相差 {delta} ms（陈旧文件）",
            path.display()
        )));
    }
    Ok(file)
}

/// pid 是否存活。
#[must_use]
#[cfg(target_os = "linux")]
pub fn pid_alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(after_comm) = stat.rsplit(')').next() else {
        return false;
    };
    !matches!(
        after_comm.trim_start().chars().next(),
        Some('Z' | 'X' | 'x')
    )
}

#[must_use]
#[cfg(target_os = "macos")]
pub fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[must_use]
#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: OpenProcess 返回的句柄在本函数内配对 CloseHandle；pid 来自发现文件，
    // 只请求查询权限，不写目标进程。
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        let _ = CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

/// 解析 `ps -o etime=` 输出：`[[dd-]hh:]mm:ss` → 秒。
#[cfg(target_os = "macos")]
fn parse_etime_secs(text: &str) -> Option<u64> {
    let text = text.trim();
    let (days, rest) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<u64>().ok()?, rest),
        None => (0, text),
    };
    let fields: Vec<&str> = rest.split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [minutes, seconds] => (
            0,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        _ => return None,
    };
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    Some(days * 86_400 + hours * 3_600 + minutes * 60 + seconds)
}

/// Linux 读 `/proc/<pid>/stat` 第 22 字段（starttime，时钟节拍数），
#[must_use]
#[cfg(target_os = "linux")]
pub fn process_start_time_ms(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit(')').next()?;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let starttime_ticks: u64 = fields.get(19)?.parse().ok()?;
    let ticks_per_sec = ticks_per_second();
    let boot_ms = boot_time_ms()?;
    let start_ms = boot_ms + starttime_ticks * 1000 / ticks_per_sec;
    Some(start_ms)
}

/// macOS 没有 /proc：用 `ps -o etime=` 取进程已运行秒数，
#[must_use]
#[cfg(target_os = "macos")]
pub fn process_start_time_ms(pid: u32) -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "etime="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let elapsed_secs = parse_etime_secs(&String::from_utf8_lossy(&output.stdout))?;
    Some(now_ms().saturating_sub(elapsed_secs * 1000))
}

/// 解析 BSD `ps -o etime=` 的输出：`[[dd-]hh:]mm:ss`（右对齐，含空白）。
#[cfg(target_os = "macos")]
fn parse_etime_secs(text: &str) -> Option<u64> {
    let text = text.trim();
    let (days, rest) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<u64>().ok()?, rest),
        None => (0, text),
    };
    let fields: Vec<&str> = rest.split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [minutes, seconds] => (
            0,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            seconds.parse::<u64>().ok()?,
        ),
        _ => return None,
    };
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    Some(days * 86_400 + hours * 3_600 + minutes * 60 + seconds)
}

#[must_use]
#[cfg(windows)]
pub fn process_start_time_ms(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const UNIX_EPOCH_FILETIME_MS: u64 = 11_644_473_600_000;
    // SAFETY: 句柄在本函数内关闭；只查询创建时间。
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut creation = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exit = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut kernel = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut user = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        let _ = CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        Some(ticks / 10_000 - UNIX_EPOCH_FILETIME_MS)
    }
}

#[must_use]
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn pid_alive(_pid: u32) -> bool {
    false
}

#[must_use]
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn process_start_time_ms(_pid: u32) -> Option<u64> {
    None
}

/// 时钟节拍数／秒（Linux 缺省 100；读不到时用 100）。
#[cfg(target_os = "linux")]
fn ticks_per_second() -> u64 {
    100
}

/// 系统启动时间（Unix 毫秒），取自 `/proc/stat` 的 `btime` 行。
#[cfg(target_os = "linux")]
fn boot_time_ms() -> Option<u64> {
    let stat = fs::read_to_string("/proc/stat").ok()?;
    for line in stat.lines() {
        if let Some(rest) = line.strip_prefix("btime ") {
            let secs: u64 = rest.trim().parse().ok()?;
            return Some(secs * 1000);
        }
    }
    None
}

/// 当前 Unix 毫秒。
#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 生成启动 nonce：16–128 字符，`[A-Za-z0-9_-]`，每任务新鲜。
#[must_use]
pub fn generate_nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let seq = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut seed = now_ms()
        ^ (std::process::id() as u64).wrapping_mul(0x9E3779B97F4A7C15)
        ^ seq.wrapping_mul(0xBF58476D1CE4E5B9);
    let mut nonce = String::with_capacity(32);
    for _ in 0..32 {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        let index = (seed.wrapping_mul(0x2545F4914F6CDD1D) >> 58) as usize % ALPHABET.len();
        nonce.push(ALPHABET[index] as char);
    }
    nonce
}

/// 校验 nonce 形状：长度 16–128，字符集 `[A-Za-z0-9_-]`。
#[must_use]
pub fn valid_nonce(nonce: &str) -> bool {
    (16..=128).contains(&nonce.len())
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 校验 `job_id` 为安全单段文件名（防路径穿越：`..`、`/`、`\`、`\0` 与控制字符）。
pub fn validate_job_id(job_id: &str) -> Result<(), OtcpError> {
    if job_id.is_empty()
        || job_id == "."
        || job_id == ".."
        || job_id.contains("..")
        || job_id.contains('/')
        || job_id.contains('\\')
        || job_id.bytes().any(|b| b == 0 || b < 0x20)
    {
        return Err(OtcpError::protocol(format!(
            "非法 OTCP job_id（禁止空串、路径分隔符、.. 与控制字符）: {job_id:?}"
        )));
    }
    Ok(())
}

/// 控制目录路径（任务根下的 `control/<job_id>`）。
#[must_use]
pub fn control_dir_for(control_root: &Path, job_id: &str) -> PathBuf {
    if validate_job_id(job_id).is_err() {
        return control_root.join("control").join("_invalid_job_id");
    }
    control_root.join("control").join(job_id)
}
