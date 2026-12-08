//! T-FIX-2012350：音频导入的后台执行腿。
//!
//! UI 线程只做三件事：立即写「导入中」回执（含文件名）、把工程**克隆**交给工作线程、
//! 起一个 50 ms 轮询的 Slint `Timer` 读进度。文件读取、WAV 解码、哈希与 `Op` 规划都在
//! [`spawn_audio_import`] 的工作线程里跑；成功结果才回到 UI 线程提交。
//!
//! ⛔ 不建第二套解码器：工作线程仍调用 [`crate::import_audio::plan_audio_import_controlled`]，
//! 后者与同步入口 [`crate::import_audio::plan_audio_import`] 共用同一段组合。
//! ⛔ 工作线程拿不到 `UndoPort`（`Rc`/`RefCell` 不是 `Send`）；提交仍由 UI 线程做。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yeban_model::YebanProjectV1;

use crate::import_audio::{
    AudioImportError, AudioImportOptions, AudioImportPlan, AudioImportProgress, AudioImportStage,
    plan_audio_import_controlled,
};

/// 工作线程交给 UI 线程的**唯一**结果。
pub enum AudioImportOutcome {
    /// 规划完成（提交还没发生）。
    Planned(AudioImportPlan),
    /// 用户取消：⛔ 不提交、⛔ 不改工程。
    Cancelled,
    /// 读盘／解码／规划失败。
    Failed(AudioImportError),
}

impl std::fmt::Debug for AudioImportOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Planned(plan) => f
                .debug_struct("Planned")
                .field("name", &plan.name)
                .field("bytes", &plan.bytes.len())
                .finish(),
            Self::Cancelled => f.write_str("Cancelled"),
            Self::Failed(error) => f.debug_tuple("Failed").field(error).finish(),
        }
    }
}

/// 一次后台导入的跨线程把手（进度 + 取消）。
pub struct AudioImportDispatch {
    /// 无锁进度槽（UI 50 ms 轮询）。
    pub progress: Arc<AudioImportProgress>,
    /// 取消标志；置位后工作线程在下一个检查点返回 `Cancelled`。
    pub cancel: Arc<AtomicBool>,
}

impl AudioImportDispatch {
    /// 请求取消（UI 线程 / 任意线程都可调）。
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// 是否已请求取消。
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// 工作线程启动失败：⛔ 不回退到 UI 线程同步解码，调用方必须把原文显示给用户。
#[derive(Debug)]
pub struct AudioImportSpawnError {
    /// 底层线程创建错误。
    pub source: std::io::Error,
}

impl std::fmt::Display for AudioImportSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "无法创建音频导入工作线程（{}）；导入未开始，工程未改。请重试或重启应用。",
            self.source
        )
    }
}

impl std::error::Error for AudioImportSpawnError {}

/// **立即返回**的后台导入入口。
///
/// 返回时工作线程已经创建，但读盘／解码尚未开始；`on_done` 在工作线程结束时调用一次。
/// 线程创建失败同步返回 `Err`，⛔ 不静默改走 UI 线程同步解码。
///
/// # Errors
///
/// 仅工作线程创建失败；文件本身的错误走 [`AudioImportOutcome::Failed`]。
pub fn spawn_audio_import(
    path: PathBuf,
    project: YebanProjectV1,
    options: AudioImportOptions,
    on_done: Box<dyn FnOnce(AudioImportOutcome) + Send + 'static>,
) -> Result<Arc<AudioImportDispatch>, AudioImportSpawnError> {
    let dispatch = Arc::new(AudioImportDispatch {
        progress: Arc::new(AudioImportProgress::default()),
        cancel: Arc::new(AtomicBool::new(false)),
    });
    let worker_dispatch = Arc::clone(&dispatch);
    std::thread::Builder::new()
        .name("yeban-audio-import".to_owned())
        .spawn(move || {
            let outcome = match plan_audio_import_controlled(
                &path,
                &project,
                &options,
                &worker_dispatch.progress,
                &worker_dispatch.cancel,
            ) {
                Ok(Some(plan)) => AudioImportOutcome::Planned(plan),
                Ok(None) => AudioImportOutcome::Cancelled,
                Err(error) => AudioImportOutcome::Failed(error),
            };
            on_done(outcome);
        })
        .map_err(|source| AudioImportSpawnError { source })?;
    Ok(dispatch)
}

/// 进度的一条人话短句（纯函数；判据也读它）。
///
/// 只保留文件名、阶段和百分比；⛔ 不在这里拼路径（回执已有完整路径）。
#[must_use]
pub fn progress_label(name: &str, progress: &AudioImportProgress) -> String {
    match progress.stage() {
        AudioImportStage::Reading => {
            let total = progress.bytes_total();
            let read = progress.bytes_read();
            if total == 0 {
                format!("正在导入 {name} · 准备读取…")
            } else {
                #[allow(clippy::cast_precision_loss)]
                let percent = (read as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
                format!(
                    "正在导入 {name} · 读取 {} / {} MiB（{percent:.0}%）",
                    read / (1024 * 1024),
                    total / (1024 * 1024)
                )
            }
        }
        AudioImportStage::Decoding => format!("正在导入 {name} · 解码 WAV…"),
        AudioImportStage::Planning => format!("正在导入 {name} · 登记素材…"),
        AudioImportStage::Done => format!("导入完成 {name} · 正在提交…"),
    }
}
