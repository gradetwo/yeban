//! 旧版旁挂恢复文件（`.recover`）的**只读器**（T-FIX-739 起；T-FIX-2003155 退役写盘器）。
//!
//! ## 现状（T-FIX-2003155：统一自动保存）
//!
//! 20 s `.recover` 写盘器已退役：唯一的自动保存是 60 s `.yeban.autosave` 草稿
//! （`crate::autosave` 纯逻辑层 + `host::wire_autosave_and_recovery` 的定时器，
//! ARCH-SYS-001 的「每 60 秒」）。本模块只剩**读**旧版旁挂文件的函数，供启动
//! 扫描迁移用：[`detect`]（四态检测）、[`startup_notice`]（可读提示）、
//! [`discard`]（清理）。旧版留下的 `.recover` 文件仍是合法容器，启动扫描把它
//! 列进同一恢复面板（`host::publish_recovery_scan`），不再另立写盘器与入口。
//!
//! ## 三条硬约束（读侧仍有效）
//!
//! 1. **不新造第二套工程序列化**：旁挂内容与用户按「保存」走的是同一条
//!    `write_project_container_*` / 原子写实现。
//! 2. **默认不误报**：只在旁挂文件确实存在时才提示；正常保存会 [`discard`]。
//! 3. **失效不冒充可用**：主文件比旁挂文件新，或旁挂文件不是 ZIP 头，都返回
//!    `None` / `Invalid`，绝不把坏文件当成"可恢复"。
//!
//! ## 边界（如实）
//!
//! * 旁挂文件与主文件同目录，名字是 `<主文件>.recover`；主文件不存在（未命名工程）
//!   时没有旁挂位置。
//! * 恢复入口是 GUI 恢复面板（启动扫描列出的旧版旁挂项）；`yeban-app --open <recover>`
//!   也仍可用 —— 它就是一个合法的 `.yeban` 容器，打开后另存为原文件即可。
//! * 自动保存间隔内（默认 60 s）的编辑仍可能丢；本单不承诺零丢失。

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
    ///
    /// 这一档**绝不**给 `--open` 恢复入口：它不是可恢复副本，只是没删掉的旧快照。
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
///
/// 规则：
/// * 旁挂文件不存在 ⇒ [`RecoveryState::None`]；
/// * 旁挂文件为空 / 不是 ZIP 头 ⇒ [`RecoveryState::Invalid`]（保留现场）；
/// * 主文件存在且不旧于旁挂文件 ⇒ 旁挂文件已失效，删除并返回 `None`；
/// * 其余 ⇒ [`RecoveryState::Available`]。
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
        // 主文件不比旁挂旧 ⇒ 正常保存/外部替换已经发生，旁挂失效。
        // 删除失败不能吞成 None：那会留下一个下次启动还要处理的旧快照，
        // 而且用户完全不知道它为什么还在。这里显式返回 Stale，提示里不给恢复入口。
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
///
/// `Available` 给**恢复入口**（`--open <recover>`）与"原文件未被改写"这一事实；
/// `Invalid` / `Stale` 只报告现场与原因，⛔ 不给恢复入口，避免把坏文件或过期快照
/// 说成可恢复。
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
///
/// 不存在不算错。
///
/// # Errors
///
/// 删除失败返回给用户看的原因；调用方必须把它写进可见区（保存后的提示条）或在
/// 下次启动由 [`detect`] 的 [`RecoveryState::Stale`] 继续报告。⛔ 不能吞成 stderr。
pub fn discard(target: &Path) -> Result<(), String> {
    let sidecar = sidecar_path(target);
    match std::fs::remove_file(&sidecar) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法删除恢复副本 {}（{error}）", sidecar.display())),
    }
}

fn has_zip_header(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 4];
    file.read_exact(&mut header).is_ok() && header == [b'P', b'K', 3, 4]
}
