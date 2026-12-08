//! 旧版旁挂恢复文件（`.recover`）的**只读器**（T-FIX-739 起；T-FIX-2003155 退役写盘器）。

use std::io::Read;
use std::path::{Path, PathBuf};

/// 旁挂文件的后缀（接在主文件名后，不替换 `.yeban`）。
pub const RECOVERY_SUFFIX: &str = ".recover";

/// 检测结果。`Invalid` 是**响亮**的"存在但不可用"，⛔ 不混成 `None`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryState {
    /// 没有旁挂文件。
    None,
    /// 有可用的恢复副本。
    Available {
        /// 旁挂恢复文件的路径。
        sidecar: PathBuf,
    },
    /// 有旁挂文件，但读不出/不是容器：保留现场并响亮报告。
    Invalid {
        /// 旁挂恢复文件的路径。
        sidecar: PathBuf,
        /// 为什么读不出（给用户看的完整原因）。
        reason: String,
    },
    /// 主文件已更新，旁挂文件已过期；清理失败时保留现场并报告“过期且清理失败”。
    Stale {
        /// 已过期但未删掉的旁挂文件。
        sidecar: PathBuf,
        /// 清理失败的原因。
        reason: String,
    },
}

/// 主文件对应的旁挂文件路径（`foo.yeban` → `foo.yeban.recover`）。
#[must_use]
pub fn sidecar_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_os_string();
    name.push(RECOVERY_SUFFIX);
    PathBuf::from(name)
}

/// 检查主文件旁是否有可用的恢复副本。
#[must_use]
pub fn detect(target: &Path) -> RecoveryState {
    let sidecar = sidecar_path(target);
    let metadata = match std::fs::metadata(&sidecar) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return RecoveryState::None;
        }
        Err(error) => {
            return RecoveryState::Invalid {
                sidecar,
                reason: format!("读不到恢复文件的元信息：{error}"),
            };
        }
    };
    if metadata.len() == 0 {
        return RecoveryState::Invalid {
            sidecar,
            reason: "恢复文件是 0 字节".to_owned(),
        };
    }
    if !has_zip_header(&sidecar) {
        return RecoveryState::Invalid {
            sidecar,
            reason: "恢复文件不是 ZIP 容器（可能写到一半就中断）".to_owned(),
        };
    }
    if let Ok(main) = std::fs::metadata(target)
        && let (Ok(main_time), Ok(sidecar_time)) = (main.modified(), metadata.modified())
        && main_time >= sidecar_time
    {
        return match std::fs::remove_file(&sidecar) {
            Ok(()) => RecoveryState::None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => RecoveryState::None,
            Err(error) => RecoveryState::Stale {
                reason: format!("主文件已更新，恢复副本已过期，但删除失败：{error}"),
                sidecar,
            },
        };
    }
    RecoveryState::Available { sidecar }
}

/// 启动时可读的恢复提示；没有旁挂文件时返回 `None`。
#[must_use]
pub fn startup_notice(target: &Path) -> Option<String> {
    match detect(target) {
        RecoveryState::None => None,
        RecoveryState::Available { sidecar } => Some(format!(
            "检测到未保存的恢复副本：{} · 恢复入口：运行 `yeban-app --open {}` 打开它，再另存为原文件；当前启动加载的仍是原文件，未被覆盖。",
            sidecar.display(),
            sidecar.display()
        )),
        RecoveryState::Invalid { sidecar, reason } => Some(format!(
            "检测到恢复文件但无法读取：{}（{reason}） · 已保留现场，未自动删除；请手工检查或删除它。",
            sidecar.display()
        )),
        RecoveryState::Stale { sidecar, reason } => Some(format!(
            "检测到已过期的恢复副本但清理失败：{}（{reason}） · 主文件更新，不会用它恢复；请手动删除它或检查目录权限。",
            sidecar.display()
        )),
    }
}

/// 删除旧版旁挂文件（正常保存/正常退出；T-FIX-2003155 之后只清旧版残留）。
pub fn discard(target: &Path) -> Result<(), String> {
    let sidecar = sidecar_path(target);
    match std::fs::remove_file(&sidecar) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法删除恢复副本 {}（{error}）", sidecar.display())),
    }
}

fn has_zip_header(path: &Path) -> bool {
    let mut file = ok_or_return!(std::fs::File::open(path), false);
    let mut header = [0u8; 4];
    file.read_exact(&mut header).is_ok() && header == [b'P', b'K', 3, 4]
}
