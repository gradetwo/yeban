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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use yeban_render::dither::PcmBuffer;
    use yeban_render::rf64::PcmFormat;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-audio-import-async-{tag}-{}-{}",
            std::process::id(),
            yeban_model::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    /// 5 分钟、立体声、48 kHz、16-bit 的**真 WAV**（57.6 MB）。
    fn write_five_minute_stereo_wav(dir: &Path) -> PathBuf {
        let path = dir.join("five-minutes.wav");
        let frames = 300 * 48_000;
        let samples: Vec<i16> = (0..frames * 2)
            .map(|index| i16::try_from(index % 97).expect("夹具样本") * 80 - 4_000)
            .collect();
        yeban_render::wav::write_plain_wav(
            &path,
            &PcmFormat::integer(2, 48_000, 16),
            &PcmBuffer::Int16(samples),
        )
        .expect("写 5 分钟立体声夹具");
        path
    }

    /// 判据（**首次反馈**）：起工作线程的调用本身 < 50 ms；5 分钟立体声 WAV 的
    /// 读取/解码/规划在后台完成，结果经通道回来。
    #[test]
    fn five_minute_stereo_dispatch_returns_under_50ms_and_plans_in_background() {
        let dir = scratch_dir("five-minutes");
        let wav = write_five_minute_stereo_wav(&dir);
        let project = crate::bridge::demo_project();
        let (tx, rx) = mpsc::channel();
        let started = Instant::now();
        let dispatch = spawn_audio_import(
            wav,
            project,
            AudioImportOptions::default(),
            Box::new(move |outcome| {
                let _ = tx.send(outcome);
            }),
        )
        .expect("工作线程必须能创建");
        let dispatch_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(
            dispatch_ms < 50.0,
            "首次反馈（起线程）必须 < 50 ms，实测 {dispatch_ms:.2} ms"
        );
        // 首次反馈的第二段：UI 立刻要写的进度短句也必须 < 50 ms。
        let first = Instant::now();
        let first_label = progress_label("five-minutes", &dispatch.progress);
        let first_label_ms = first.elapsed().as_secs_f64() * 1000.0;
        assert!(
            first_label_ms < 50.0 && first_label.contains("five-minutes"),
            "首次反馈进度短句必须 < 50 ms 且带文件名，实测 {first_label_ms:.3} ms：{first_label}"
        );

        // 主线程只做 UI 该做的事：读原子并拼一句进度；单次必须远小于 50 ms。
        let mut max_tick_ms = 0.0_f64;
        for _ in 0..200 {
            let tick = Instant::now();
            let label = progress_label("five-minutes", &dispatch.progress);
            assert!(!label.is_empty());
            max_tick_ms = max_tick_ms.max(tick.elapsed().as_secs_f64() * 1000.0);
        }
        assert!(
            max_tick_ms < 50.0,
            "导入期间主线程单次进度任务必须 < 50 ms，实测 {max_tick_ms:.3} ms"
        );
        eprintln!(
            "MEASURE first_dispatch_ms={dispatch_ms:.2} first_label_ms={first_label_ms:.3} max_progress_tick_ms={max_tick_ms:.3}"
        );

        let outcome = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("后台规划必须在 60 s 内回来");
        match outcome {
            AudioImportOutcome::Planned(plan) => {
                assert_eq!(plan.facts.frames, 300 * 48_000);
                assert_eq!(plan.facts.channels, 2);
                assert_eq!(plan.facts.sample_rate, 48_000);
                assert!(plan.bytes.len() > 50 * 1024 * 1024);
                eprintln!(
                    "MEASURE frames={} channels={} rate={} bytes={}",
                    plan.facts.frames,
                    plan.facts.channels,
                    plan.facts.sample_rate,
                    plan.bytes.len()
                );
            }
            other => panic!("必须成功规划 5 分钟 WAV，实得 {other:?}"),
        }
        assert_eq!(dispatch.progress.stage(), AudioImportStage::Done);
        assert_eq!(
            dispatch.progress.bytes_read(),
            dispatch.progress.bytes_total()
        );
    }

    /// 判据（**取消不是失败**）：取消标志在开工前已置位 ⇒ 工作线程不读盘、不产出计划。
    #[test]
    fn pre_cancelled_import_returns_cancelled_and_no_plan() {
        let dir = scratch_dir("cancel");
        let wav = write_five_minute_stereo_wav(&dir);
        let project = crate::bridge::demo_project();
        let session = crate::undo::UndoSession::open(
            "<test:audio-import-cancel>",
            "yeban-app",
            project,
            1_760_000_000_000,
        )
        .expect("开会话");
        let port = crate::undo::UndoPort::new(session);
        let before = port.fingerprint().expect("有活跃工程");
        let (tx, rx) = mpsc::channel();
        let dispatch = spawn_audio_import(
            wav,
            port.project(),
            AudioImportOptions::default(),
            Box::new(move |outcome| {
                let _ = tx.send(outcome);
            }),
        )
        .expect("工作线程必须能创建");
        dispatch.request_cancel();
        let outcome = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("取消必须回来");
        assert!(
            matches!(outcome, AudioImportOutcome::Cancelled),
            "{outcome:?}"
        );
        assert_eq!(
            port.fingerprint().as_deref(),
            Some(before.as_str()),
            "取消后工程指纹必须一位不变"
        );
    }

    /// 判据（**坏文件失败可见，原工程不变**）：junk.wav 走 `Failed`；端口指纹一位不变。
    #[test]
    fn bad_file_fails_without_touching_the_project_fingerprint() {
        let dir = scratch_dir("bad");
        let junk = dir.join("junk.wav");
        std::fs::write(&junk, b"not a RIFF container").expect("写垃圾");
        let project = crate::bridge::demo_project();
        let session = crate::undo::UndoSession::open(
            "<test:audio-import-async>",
            "yeban-app",
            project,
            1_760_000_000_000,
        )
        .expect("开会话");
        let port = crate::undo::UndoPort::new(session);
        let before = port.fingerprint().expect("有活跃工程");
        let (tx, rx) = mpsc::channel();
        let _dispatch = spawn_audio_import(
            junk,
            port.project(),
            AudioImportOptions::default(),
            Box::new(move |outcome| {
                let _ = tx.send(outcome);
            }),
        )
        .expect("工作线程必须能创建");
        let outcome = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("失败必须回来");
        assert!(
            matches!(outcome, AudioImportOutcome::Failed(_)),
            "{outcome:?}"
        );
        assert_eq!(
            port.fingerprint().as_deref(),
            Some(before.as_str()),
            "坏文件失败后工程指纹必须一位不变"
        );
    }
}
