//! 导出临时文件（`.yeban.tmp-*` / 有损编码与 BW64 的 `.yeban-*-tmp-*`）的
//! 孤儿清理与响亮披露。
//!
//! 导出写盘采用"同目录临时文件 → `sync_all` → 原子发布"；进程在写盘途中被
//! 强杀/崩溃时来不及执行 `remove_file`，会在目标目录留下大体积临时文件。
//! 下一次导出同一目标时，先按**目标文件名 + 严格数字后缀 + 所有者 pid 已退出**
//! 三重条件识别孤儿并删除；仍被其他活动进程持有的临时文件不动、但逐条披露；
//! 删除失败同样逐条披露，绝不静默。

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// 有损编码（MP3 / OGG / FLAC）临时文件的中缀。
const LOSSY_TEMP_INFIX: &str = ".yeban-lossy-tmp-";
/// BW64 临时文件的中缀。
const BW64_TEMP_INFIX: &str = ".yeban-bw64-tmp-";

/// 一个被识别为目标导出临时文件的条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanExportTemp {
    /// 临时文件完整路径。
    pub path: PathBuf,
    /// 文件字节数（用于披露释放/滞留空间）。
    pub bytes: u64,
    /// 从文件名解析出的所有者进程号。
    pub owner_pid: u32,
}

/// 一个识别为导出临时文件、但删除失败的条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanTempFailure {
    /// 出问题的临时文件路径（扫描目录失败时为目录路径）。
    pub path: PathBuf,
    /// 从文件名解析出的所有者进程号；扫描目录失败时为 `0`。
    pub owner_pid: u32,
    /// 底层错误文本。
    pub error: String,
}

/// 一次孤儿导出临时文件清理的结果（成功删除、活动进程保留、失败三类都保留）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportTempSweep {
    /// 已确认所有者进程退出并成功删除的临时文件。
    pub removed: Vec<OrphanExportTemp>,
    /// 仍被其他活动进程持有的临时文件（保留不动，但必须披露）。
    pub kept_live: Vec<OrphanExportTemp>,
    /// 识别为导出临时文件但删除失败的条目。
    pub failed: Vec<OrphanTempFailure>,
}

impl ExportTempSweep {
    /// 三类条目都为空 ⇒ 没有发现/改动任何临时文件。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.removed.is_empty() && self.kept_live.is_empty() && self.failed.is_empty()
    }

    /// 已删除的临时文件总字节数。
    #[must_use]
    pub fn removed_bytes(&self) -> u64 {
        self.removed.iter().map(|item| item.bytes).sum()
    }

    /// 给人看的披露行；没有任何条目时为 `None`。删除、保留、失败都写明数量与路径。
    #[must_use]
    pub fn warning_line(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if !self.removed.is_empty() {
            let files = self
                .removed
                .iter()
                .map(|item| item.path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!(
                "已清理 {} 个异常中断遗留的导出临时文件（{} 字节，orphan export temp removed）：{files}",
                self.removed.len(),
                self.removed_bytes()
            ));
        }
        if !self.kept_live.is_empty() {
            let files = self
                .kept_live
                .iter()
                .map(|item| format!("{} (pid {})", item.path.display(), item.owner_pid))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!(
                "发现 {} 个仍由活动进程持有的导出临时文件，已保留并披露（orphan export temp kept live，请等待该进程结束或关闭后重试）：{files}",
                self.kept_live.len()
            ));
        }
        if !self.failed.is_empty() {
            let files = self
                .failed
                .iter()
                .map(|item| format!("{}（{}）", item.path.display(), item.error))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!(
                "清理 {} 个导出临时文件失败（orphan export temp cleanup failed，请检查文件占用/权限后重试）：{files}",
                self.failed.len()
            ));
        }
        Some(format!("⚠ {}", parts.join("；")))
    }
}

/// 构造有损编码的同目录临时路径：`.<目标文件名>.yeban-lossy-tmp-<pid>-<nanos>`。
pub(crate) fn lossy_temp_sibling(path: &Path, pid: u32, nanos: u128) -> PathBuf {
    app_temp_sibling(path, LOSSY_TEMP_INFIX, pid, nanos)
}

/// 构造 BW64 的同目录临时路径：`.<目标文件名>.yeban-bw64-tmp-<pid>-<nanos>`。
pub(crate) fn bw64_temp_sibling(path: &Path, pid: u32, nanos: u128) -> PathBuf {
    app_temp_sibling(path, BW64_TEMP_INFIX, pid, nanos)
}

fn app_temp_sibling(path: &Path, infix: &str, pid: u32, nanos: u128) -> PathBuf {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or("export");
    path.with_file_name(format!(".{name}{infix}{pid}-{nanos}"))
}

/// 解析候选临时文件名的所有者 pid；不是严格匹配目标导出临时名时返回 `None`。
fn temp_owner_pid(target_file_name: &OsStr, candidate_file_name: &OsStr) -> Option<u32> {
    if let Some(pid) = yeban_render::wav::wav_temp_owner_pid(target_file_name, candidate_file_name)
    {
        return Some(pid);
    }
    let target = target_file_name.to_str()?;
    let candidate = candidate_file_name.to_str()?;
    let rest = candidate.strip_prefix('.')?.strip_prefix(target)?;
    for infix in [LOSSY_TEMP_INFIX, BW64_TEMP_INFIX] {
        if let Some(rest) = rest.strip_prefix(infix) {
            let mut parts = rest.split('-');
            let pid = parts.next()?;
            let nanos = parts.next()?;
            if parts.next().is_some()
                || pid.is_empty()
                || nanos.is_empty()
                || !pid.bytes().all(|byte| byte.is_ascii_digit())
                || !nanos.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            let pid = pid.parse::<u32>().ok()?;
            return (pid != 0).then_some(pid);
        }
    }
    None
}

/// 扫描目标同目录，删除所有者进程已退出的导出临时文件并披露全部结果。
#[must_use]
pub fn sweep_orphan_export_temps(target: &Path) -> ExportTempSweep {
    sweep_orphan_export_temps_with(target, std::process::id(), pid_alive)
}

/// 应用启动时按设置里记住的最近一次 WAV 导出目标清理孤儿临时文件并写日志。
/// 返回 `Some((目标路径, 清理结果))` 仅当确有发现/改动（含保留或失败），便于调用方续报。
pub fn sweep_last_export_temp_on_startup(
    last_export_wav_path: Option<&str>,
) -> Option<(PathBuf, ExportTempSweep)> {
    let raw = last_export_wav_path?.trim();
    if raw.is_empty() {
        return None;
    }
    let target = Path::new(raw);
    let sweep = sweep_orphan_export_temps(target);
    if sweep.is_empty() {
        return None;
    }
    log_sweep(target, &sweep);
    Some((target.to_path_buf(), sweep))
}

/// 可注入存活判定的清理实现（测试用；生产路径走 [`sweep_orphan_export_temps`]）。
fn sweep_orphan_export_temps_with(
    target: &Path,
    current_pid: u32,
    mut is_alive: impl FnMut(u32) -> bool,
) -> ExportTempSweep {
    let mut sweep = ExportTempSweep::default();
    let Some(file_name) = target.file_name() else {
        return sweep;
    };
    let dir = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return sweep,
        Err(error) => {
            sweep.failed.push(OrphanTempFailure {
                path: dir.to_path_buf(),
                owner_pid: 0,
                error: format!("无法扫描导出目录: {error}"),
            });
            return sweep;
        }
    };
    for entry in entries.flatten() {
        let candidate_name = entry.file_name();
        let Some(owner_pid) = temp_owner_pid(file_name, &candidate_name) else {
            continue;
        };
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        // 只处理普通文件：符号链接/目录即使撞名也不得跟随或删除。
        if !metadata.file_type().is_file() {
            continue;
        }
        let info = OrphanExportTemp {
            path: path.clone(),
            bytes: metadata.len(),
            owner_pid,
        };
        if owner_pid != current_pid && is_alive(owner_pid) {
            sweep.kept_live.push(info);
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => sweep.removed.push(info),
            Err(error) => sweep.failed.push(OrphanTempFailure {
                path,
                owner_pid,
                error: error.to_string(),
            }),
        }
    }
    sweep.removed.sort_by(|a, b| a.path.cmp(&b.path));
    sweep.kept_live.sort_by(|a, b| a.path.cmp(&b.path));
    sweep.failed.sort_by(|a, b| a.path.cmp(&b.path));
    sweep
}

/// 把清理结果写到日志（stderr），保证无 GUI 回执的 CLI 路径也留下响亮记录。
pub fn log_sweep(target: &Path, sweep: &ExportTempSweep) {
    if sweep.is_empty() {
        return;
    }
    if !sweep.removed.is_empty() {
        let files = sweep
            .removed
            .iter()
            .map(|item| {
                format!(
                    "{} ({}B, pid {})",
                    item.path.display(),
                    item.bytes,
                    item.owner_pid
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "[yeban-app] [orphan-export-temp] target={} removed={} bytes={} files=[{files}]",
            target.display(),
            sweep.removed.len(),
            sweep.removed_bytes()
        );
    }
    if !sweep.kept_live.is_empty() {
        let files = sweep
            .kept_live
            .iter()
            .map(|item| {
                format!(
                    "{} ({}B, pid {})",
                    item.path.display(),
                    item.bytes,
                    item.owner_pid
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "[yeban-app] [orphan-export-temp] target={} kept_live={} files=[{files}]",
            target.display(),
            sweep.kept_live.len()
        );
    }
    if !sweep.failed.is_empty() {
        let files = sweep
            .failed
            .iter()
            .map(|item| {
                format!(
                    "{} (pid {}, {})",
                    item.path.display(),
                    item.owner_pid,
                    item.error
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "[yeban-app] [orphan-export-temp] target={} failed={} files=[{files}]",
            target.display(),
            sweep.failed.len()
        );
    }
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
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

#[cfg(target_os = "macos")]
fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: OpenProcess 返回的句柄只在本函数内使用且配对 CloseHandle；
    // pid 由临时文件名解析，只请求查询权限，不写目标进程。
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

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEAD_PID: u32 = u32::MAX;

    fn temp_target(dir: &Path) -> PathBuf {
        dir.join("export.wav")
    }

    #[test]
    fn sweeps_all_known_export_temp_shapes_and_preserves_controls() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = temp_target(dir.path());
        let wav_old = dir.path().join("export.wav.yeban.tmp-4294967295-100-1");
        let lossy_old = dir
            .path()
            .join(".export.wav.yeban-lossy-tmp-4294967295-200");
        let bw64_old = dir.path().join(".export.wav.yeban-bw64-tmp-4294967295-300");
        let controls = [
            dir.path().join("export.wav.yeban.tmp-not-digits"),
            dir.path().join("export.wav.yeban.tmp-4294967295-400"),
            dir.path()
                .join("export.wav.yeban.tmp-4294967295-500-1-extra"),
            dir.path().join("other.wav.yeban.tmp-4294967295-600-1"),
        ];
        for path in [&wav_old, &lossy_old, &bw64_old] {
            fs::write(path, vec![7u8; 1024]).expect("write stale temp");
        }
        for path in &controls {
            fs::write(path, b"keep").expect("write control");
        }
        fs::write(&target, b"old").expect("write target");

        let sweep = sweep_orphan_export_temps_with(&target, 1234, |_| false);
        assert_eq!(sweep.removed.len(), 3, "{sweep:?}");
        assert!(sweep.kept_live.is_empty());
        assert!(sweep.failed.is_empty(), "{sweep:?}");
        assert_eq!(sweep.removed_bytes(), 3 * 1024);
        for path in [&wav_old, &lossy_old, &bw64_old] {
            assert!(!path.exists(), "孤儿临时文件应已删除: {}", path.display());
        }
        for path in &controls {
            assert!(path.exists(), "对照文件不得被误删: {}", path.display());
        }
        assert!(target.exists(), "导出目标本身不得被动");
        let warning = sweep.warning_line().expect("必须披露清理结果");
        assert!(warning.contains("removed"), "{warning}");
    }

    #[test]
    fn live_owner_temp_is_kept_and_disclosed_without_silent_drop() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = temp_target(dir.path());
        let live_pid = 4242;
        let live = dir
            .path()
            .join(format!("export.wav.yeban.tmp-{live_pid}-111-0"));
        let dead = dir
            .path()
            .join(format!("export.wav.yeban.tmp-{DEAD_PID}-222-0"));
        fs::write(&live, vec![1u8; 64]).expect("write live temp");
        fs::write(&dead, vec![2u8; 128]).expect("write dead temp");

        let sweep = sweep_orphan_export_temps_with(&target, 1234, |pid| pid == live_pid);
        assert!(live.exists(), "活动进程的临时文件必须保留");
        assert!(!dead.exists(), "已退出进程的临时文件应删除");
        assert_eq!(sweep.removed.len(), 1);
        assert_eq!(sweep.kept_live.len(), 1);
        assert_eq!(sweep.kept_live[0].path, live);
        assert_eq!(sweep.kept_live[0].owner_pid, live_pid);
        let warning = sweep.warning_line().expect("保留也必须披露");
        assert!(warning.contains("kept live"), "{warning}");
        assert!(warning.contains(&live.file_name().unwrap().to_string_lossy().to_string()));
    }

    #[test]
    fn temp_name_builders_match_writer_shapes_and_parse_back() {
        let target = Path::new("/tmp/out/export.wav");
        let lossy = lossy_temp_sibling(target, 777, 12_345);
        let bw64 = bw64_temp_sibling(target, 777, 67_890);
        assert_eq!(
            lossy.file_name().unwrap(),
            OsStr::new(".export.wav.yeban-lossy-tmp-777-12345")
        );
        assert_eq!(
            bw64.file_name().unwrap(),
            OsStr::new(".export.wav.yeban-bw64-tmp-777-67890")
        );
        assert_eq!(
            temp_owner_pid(OsStr::new("export.wav"), lossy.file_name().unwrap()),
            Some(777)
        );
        assert_eq!(
            temp_owner_pid(OsStr::new("export.wav"), bw64.file_name().unwrap()),
            Some(777)
        );
        let wav_name = yeban_render::wav::wav_temp_file_name(OsStr::new("export.wav"), 888, 99, 2);
        assert_eq!(wav_name, OsStr::new("export.wav.yeban.tmp-888-99-2"));
        assert_eq!(
            temp_owner_pid(OsStr::new("export.wav"), &wav_name),
            Some(888)
        );
        assert_eq!(
            temp_owner_pid(OsStr::new("export.wav"), OsStr::new("export.wav")),
            None
        );
        assert_eq!(
            temp_owner_pid(
                OsStr::new("export.wav"),
                OsStr::new("export.wav.yeban.tmp-0-1-2")
            ),
            None
        );
    }

    #[test]
    fn current_pid_temp_is_treated_as_orphan_on_next_export_start() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = temp_target(dir.path());
        let own = dir.path().join("export.wav.yeban.tmp-999-1-0");
        fs::write(&own, b"stale").expect("write");
        let sweep = sweep_orphan_export_temps_with(&target, 999, |_| true);
        assert_eq!(
            sweep.removed.len(),
            1,
            "当前 pid 的旧临时（本轮导出尚未写入）应清理"
        );
        assert!(!own.exists());
    }

    #[test]
    fn startup_sweep_uses_remembered_path_and_discloses_removed_orphan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("out").join("export.wav");
        fs::create_dir_all(target.parent().expect("parent")).expect("mkdir out");
        let stale = target.with_file_name("export.wav.yeban.tmp-4294967295-999-3");
        fs::write(&stale, vec![3u8; 2048]).expect("write stale");
        let raw = target.to_string_lossy().into_owned();
        let (reported_target, sweep) =
            sweep_last_export_temp_on_startup(Some(&raw)).expect("启动应发现并清理孤儿");
        assert_eq!(reported_target, target);
        assert_eq!(sweep.removed.len(), 1);
        assert_eq!(sweep.removed_bytes(), 2048);
        assert!(!stale.exists());
        assert!(sweep_last_export_temp_on_startup(None).is_none());
        assert!(sweep_last_export_temp_on_startup(Some("  ")).is_none());
    }

    #[test]
    fn real_liveness_probe_recognizes_current_process_and_dead_pid() {
        assert!(pid_alive(std::process::id()), "当前进程必须判活");
        assert!(!pid_alive(DEAD_PID), "u32::MAX 必为无效 pid");
    }

    #[test]
    fn missing_parent_returns_empty_and_directory_entry_is_not_deleted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = temp_target(dir.path());
        let dir_like = dir.path().join("export.wav.yeban.tmp-4294967295-1-0");
        fs::create_dir(&dir_like).expect("mkdir temp-like dir");
        let sweep = sweep_orphan_export_temps_with(&target, 1, |_| false);
        assert!(sweep.is_empty(), "{sweep:?}");
        assert!(dir_like.is_dir(), "撞名目录不得被删除");
        let missing = dir.path().join("missing").join("export.wav");
        assert!(sweep_orphan_export_temps_with(&missing, 1, |_| false).is_empty());
    }
}
