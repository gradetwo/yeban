//! 通用可选组件依赖管理（T-FIX-2020918）：UI 接线与三态投影。
//!
//! - 下载/校验/续传/镜像回退/许可清单在 `yeban_services::optional_components`；
//!   本模块只做 Slint 属性投影、回调接线、后台快照轮询与本地化文案。
//! - 顶部胶囊只统计必需组件（Small）；可选组件 Large 永不进入缺失计数。
//! - 全部文件 I/O 与网络在后台线程，UI 线程只读内存快照。

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use yeban_services::optional_components::{
    ArtifactFailure, BatchSummary, ComponentManager, ComponentRegistry, ComponentView,
    DownloadPolicy, FailureKind, Phase, Snapshot,
};

use crate::ui::MainWindow;
use crate::ui_scheduler::UiTimer;

struct OptionalRuntime {
    manager: ComponentManager,
    startup_error: RefCell<Option<String>>,
    local_error: RefCell<Option<String>>,
    local_status: RefCell<Option<String>>,
    last_rendered: RefCell<Option<Snapshot>>,
    dirty: Cell<bool>,
}

thread_local! {
    static OPTIONAL_RUNTIME: RefCell<Option<Rc<OptionalRuntime>>> = const { RefCell::new(None) };
    static OPTIONAL_POLL_TIMER: RefCell<Option<UiTimer>> = const { RefCell::new(None) };
}

/// 生产入口：使用 `ComponentRegistry::load_default()`（尊重
/// `YEBAN_OPTIONAL_MANIFEST`）与平台默认数据根目录。
pub fn wire_optional_components(ui: &MainWindow) {
    let root = yeban_services::optional_components::default_data_root();
    wire_optional_components_with_root(ui, root);
}

/// 测试/复现入口：指定落盘根目录（清单仍按 `load_default()` 加载）。
pub fn wire_optional_components_with_root(ui: &MainWindow, root: PathBuf) {
    let (registry, load_error) = match ComponentRegistry::load_default() {
        Ok(registry) => (registry, None),
        Err(error) => (
            ComponentRegistry::builtin(),
            Some(crate::trf!(
                "加载可选组件清单失败：{}（已回退内置清单）",
                error
            )),
        ),
    };
    wire_with_registry_and_error(ui, registry, root, load_error);
}

/// 判据/复现入口：直接注入已解析清单与落盘根目录（不读环境变量/默认目录）。
pub fn wire_optional_components_with_registry(
    ui: &MainWindow,
    registry: ComponentRegistry,
    root: PathBuf,
) {
    wire_with_registry_and_error(ui, registry, root, None);
}

fn wire_with_registry_and_error(
    ui: &MainWindow,
    registry: ComponentRegistry,
    root: PathBuf,
    load_error: Option<String>,
) {
    let manager = ComponentManager::new(registry, root);
    let runtime = Rc::new(OptionalRuntime {
        manager: manager.clone(),
        startup_error: RefCell::new(load_error),
        local_error: RefCell::new(None),
        local_status: RefCell::new(None),
        last_rendered: RefCell::new(None),
        dirty: Cell::new(true),
    });
    OPTIONAL_RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(&runtime));
    });

    wire_callbacks(ui, &runtime);

    let initial = runtime.manager.snapshot();
    render_ui(ui, &runtime, &initial);

    if !runtime.manager.refresh_async() {
        set_local_error(&runtime, Some(crate::tr!("已有下载或校验任务进行中")));
        render_ui(ui, &runtime, &runtime.manager.snapshot());
    }

    let timer = UiTimer::default();
    let weak = ui.as_weak();
    let poll_runtime = Rc::clone(&runtime);
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(60),
        move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            poll_runtime_now(&ui, &poll_runtime);
        },
    );
    OPTIONAL_POLL_TIMER.with(|slot| {
        *slot.borrow_mut() = Some(timer);
    });
}

fn wire_callbacks(ui: &MainWindow, runtime: &Rc<OptionalRuntime>) {
    let rt = Rc::clone(runtime);
    ui.on_optional_open(move || {
        // 打开对话框只展示上次校验快照；显式重扫由「重新校验」按钮或初始 refresh 触发，
        // 避免刚打开就抢占一键下载。
        let _ = &rt;
    });

    let rt = Rc::clone(runtime);
    ui.on_optional_close(move || {
        let _ = &rt;
    });

    let rt = Rc::clone(runtime);
    ui.on_optional_download(move |id| {
        let manager = rt.manager.clone();
        let id = id.to_string();
        if id.is_empty() {
            return;
        }
        *rt.local_error.borrow_mut() = None;
        set_local_status(&rt, None);
        if let Err(error) = manager.download_many_async(&[id], DownloadPolicy::default()) {
            set_local_error(&rt, Some(error));
        }
    });

    let rt = Rc::clone(runtime);
    ui.on_optional_cancel(move |id| {
        let manager = rt.manager.clone();
        manager.cancel(id.as_str());
    });

    let rt = Rc::clone(runtime);
    ui.on_optional_download_all(move || {
        let manager = rt.manager.clone();
        let snapshot = manager.snapshot();
        let ids: Vec<String> = snapshot
            .components
            .iter()
            .filter(|view| !view.optional && view.phase != Phase::Ready)
            .map(|view| view.id.clone())
            .collect();
        if ids.is_empty() {
            *rt.local_error.borrow_mut() = None;
            set_local_status(&rt, Some(crate::tr!("没有需要下载的必需依赖")));
            return;
        }
        *rt.local_error.borrow_mut() = None;
        set_local_status(&rt, None);
        if let Err(error) = manager.download_many_async(&ids, DownloadPolicy::default()) {
            set_local_error(&rt, Some(error));
        }
    });

    let rt = Rc::clone(runtime);
    ui.on_optional_refresh(move || {
        let manager = rt.manager.clone();
        if manager.is_busy() {
            set_local_error(
                &rt,
                Some(crate::tr!("已有下载或校验任务进行中，请稍后再重新校验")),
            );
            return;
        }
        *rt.local_error.borrow_mut() = None;
        set_local_status(&rt, None);
        manager.invalidate_all();
        if !manager.refresh_async() {
            set_local_error(&rt, Some(crate::tr!("已有下载或校验任务进行中")));
        }
    });

    let rt = Rc::clone(runtime);
    let weak = ui.as_weak();
    ui.on_optional_feature_activate(move || {
        let manager = rt.manager.clone();
        let snapshot = manager.snapshot();
        if snapshot.stem_fission_ready {
            if let Some(ui) = weak.upgrade() {
                crate::toast::notify(
                    &ui,
                    crate::tr!("Stem Fission 权重已就绪（已校验）；本任务不含推理接入"),
                    false,
                );
            }
        } else if let Some(ui) = weak.upgrade() {
            ui.invoke_open_optional_components();
        }
    });
}

fn set_local_error(runtime: &Rc<OptionalRuntime>, error: Option<String>) {
    *runtime.local_error.borrow_mut() = error;
    runtime.dirty.set(true);
    if let Some(msg) = runtime.local_error.borrow().as_deref() {
        crate::etr!("[yeban-app] 可选组件：{}", msg);
    }
}

fn set_local_status(runtime: &Rc<OptionalRuntime>, status: Option<String>) {
    *runtime.local_status.borrow_mut() = status;
    runtime.dirty.set(true);
}

fn poll_runtime_now(ui: &MainWindow, runtime: &Rc<OptionalRuntime>) {
    let snapshot = runtime.manager.snapshot();
    let unchanged = runtime
        .last_rendered
        .borrow()
        .as_ref()
        .is_some_and(|last| last == &snapshot);
    if unchanged && !runtime.dirty.get() {
        return;
    }
    render_ui(ui, runtime, &snapshot);
}

/// 语言切换后重新投影宿主侧文案（不读盘、不重测）。
pub fn refresh_optional_components_language(ui: &MainWindow) {
    OPTIONAL_RUNTIME.with(|slot| {
        let Some(runtime) = slot.borrow().as_ref().cloned() else {
            return;
        };
        let snapshot = runtime.manager.snapshot();
        render_ui(ui, &runtime, &snapshot);
    });
}

fn approx_size(bytes: u64, lang: crate::cli::Language) -> String {
    let sep = crate::i18n::decimal_separator(lang);
    let (value, unit) = if bytes >= 1_000_000_000 {
        (bytes as f64 / 1_000_000_000.0, "GB")
    } else if bytes >= 1_000_000 {
        (bytes as f64 / 1_000_000.0, "MB")
    } else if bytes >= 1_000 {
        (bytes as f64 / 1_000.0, "KB")
    } else {
        (bytes as f64, "B")
    };
    if unit == "B" {
        return format!("{bytes} {unit}");
    }
    let text = format!("{value:.1} {unit}");
    if sep == '.' {
        text
    } else {
        text.replace('.', &sep.to_string())
    }
}

fn format_rate(bytes_per_sec: u64, lang: crate::cli::Language) -> String {
    if bytes_per_sec == 0 {
        crate::i18n::trf_in(lang, "速率计算中…", &[])
    } else {
        format!("{}/s", approx_size(bytes_per_sec, lang))
    }
}

fn failure_next_step(kind: FailureKind) -> String {
    match kind {
        FailureKind::DiskFull => crate::tr!("磁盘空间不足：请释放空间后点击「重试」"),
        FailureKind::ChecksumMismatch => {
            crate::tr!("SHA-256 校验不符：已丢弃损坏临时文件，请点击「重试」重新下载")
        }
        FailureKind::SizeMismatch { .. } => {
            crate::tr!("文件大小与清单不符：已丢弃不完整文件，请点击「重试」")
        }
        FailureKind::Cancelled => crate::tr!("已取消：保留 .part，可点击「下载」续传"),
        _ if kind.retryable() => crate::tr!("可点击「重试」继续（支持断点续传）"),
        _ => crate::tr!("请检查下载目录权限与网络后点击「重试」"),
    }
}

fn failure_reason(kind: FailureKind) -> String {
    match kind {
        FailureKind::Io => crate::tr!("本地读写失败"),
        FailureKind::Network => crate::tr!("网络连接失败或超时"),
        FailureKind::HttpStatus(code) => crate::trf!("下载源返回 HTTP {}", code),
        FailureKind::Protocol => crate::tr!("下载响应格式异常（Range/长度不符）"),
        FailureKind::Incomplete => crate::tr!("下载流提前中断（已保留 .part 可续传）"),
        FailureKind::DiskFull => crate::tr!("磁盘可用空间不足"),
        FailureKind::SizeMismatch { expected, actual } => {
            crate::trf!(
                "下载大小不符（期望 {} 字节，实际 {} 字节）",
                expected,
                actual
            )
        }
        FailureKind::ChecksumMismatch => crate::tr!("文件 SHA-256 校验失败"),
        FailureKind::Cancelled => crate::tr!("用户取消"),
    }
}

fn artifact_failure_text(failure: &ArtifactFailure) -> String {
    format!(
        "{}：{}；{}",
        failure.file_name,
        failure_reason(failure.kind),
        failure_next_step(failure.kind)
    )
}

fn batch_status(summary: &BatchSummary) -> Option<(String, bool)> {
    if !summary.failed_artifacts.is_empty() {
        let first = summary
            .failed_artifacts
            .first()
            .map(artifact_failure_text)
            .unwrap_or_default();
        let suffix = if summary.failed_artifacts.len() > 1 {
            crate::trf!("（另 {} 个工件失败）", summary.failed_artifacts.len() - 1)
        } else {
            String::new()
        };
        return Some((
            crate::trf!(
                "本次下载：成功 {} 项，失败 {} 项：{}{}",
                summary.succeeded_components.len(),
                summary.failed_artifacts.len(),
                first,
                suffix
            ),
            true,
        ));
    }
    if summary.cancelled {
        return Some((
            crate::tr!("已取消下载：已保留 .part，可点击「下载」续传"),
            false,
        ));
    }
    if !summary.succeeded_components.is_empty() {
        return Some((
            crate::trf!(
                "下载并校验完成：{} 项已就绪",
                summary.succeeded_components.len()
            ),
            false,
        ));
    }
    None
}

fn component_progress_text(
    view: &ComponentView,
    lang: crate::cli::Language,
) -> (String, String, String) {
    // (state_label, progress_line, error_line)
    match view.phase {
        Phase::Ready => (
            crate::tr!("就绪"),
            crate::trf!("已校验 {} 个文件", view.verified_artifacts.len()),
            String::new(),
        ),
        Phase::Missing => {
            let mut parts: Vec<String> = Vec::new();
            if !view.missing_artifacts.is_empty() {
                parts.push(crate::trf!("缺少：{}", view.missing_artifacts.join("、")));
            }
            if view.cancelled {
                let kept = if view.resumable_bytes > 0 {
                    crate::i18n::trf_in(
                        lang,
                        "已取消（已保留 {}，可续传）",
                        &[approx_size(view.resumable_bytes, lang)],
                    )
                } else {
                    crate::tr!("已取消")
                };
                return (kept, parts.join(" "), String::new());
            }
            let progress = if parts.is_empty() && view.resumable_bytes > 0 {
                crate::i18n::trf_in(
                    lang,
                    "发现未完成下载：已保留 {}，点击「下载」续传",
                    &[approx_size(view.resumable_bytes, lang)],
                )
            } else {
                parts.join(" ")
            };
            (crate::tr!("缺失"), progress, String::new())
        }
        Phase::Downloading => {
            let percent = if view.size_bytes > 0 {
                ((view.received_bytes.min(view.size_bytes) as f64 / view.size_bytes as f64) * 100.0)
                    .round() as i64
            } else {
                0
            };
            let state = crate::trf!("下载中 {}%", percent);
            let progress = crate::trf!(
                "{} / {} · {} · 第 {}/{} 个文件{} · 尝试 {}{}",
                approx_size(view.received_bytes, lang),
                approx_size(view.size_bytes, lang),
                format_rate(view.bytes_per_sec, lang),
                view.artifact_index.max(1),
                view.artifact_count.max(1),
                if view.current_file.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", view.current_file)
                },
                view.attempt.max(1),
                if view.mirror.is_empty() {
                    String::new()
                } else {
                    format!(" · 源 {}", view.mirror)
                }
            );
            (state, progress, String::new())
        }
        Phase::Failed => {
            let first = view
                .failure
                .as_ref()
                .map(artifact_failure_text)
                .or_else(|| view.failed_artifacts.first().map(artifact_failure_text))
                .unwrap_or_else(|| crate::tr!("下载失败"));
            let extra = if view.failed_artifacts.len() > 1 {
                crate::trf!("（另 {} 个工件失败）", view.failed_artifacts.len() - 1)
            } else {
                String::new()
            };
            let progress = if view.resumable_bytes > 0 {
                crate::i18n::trf_in(
                    lang,
                    "已保留 {} 可续传；其余缺失：{}",
                    &[
                        approx_size(view.resumable_bytes, lang),
                        view.missing_artifacts.join("、"),
                    ],
                )
            } else {
                crate::i18n::trf_in(lang, "缺失：{}", &[view.missing_artifacts.join("、")])
            };
            (
                crate::tr!("下载失败，可重试"),
                progress,
                format!("{first}{extra}"),
            )
        }
    }
}

fn render_ui(ui: &MainWindow, runtime: &Rc<OptionalRuntime>, snapshot: &Snapshot) {
    let lang = crate::host::current_language();
    let mut row_ids = Vec::new();
    let mut row_names = Vec::new();
    let mut row_details = Vec::new();
    let mut row_state_labels = Vec::new();
    let mut row_state_kinds = Vec::new();
    let mut row_percents = Vec::new();
    let mut row_progress = Vec::new();
    let mut row_errors = Vec::new();

    for view in &snapshot.components {
        let name = crate::i18n::tr(&view.name_key);
        let kind_label = if view.optional {
            crate::tr!("可选（不计入缺失）")
        } else {
            crate::tr!("必需")
        };
        let size = crate::i18n::trf_in(lang, "约 {}", &[approx_size(view.size_bytes, lang)]);
        let license = crate::i18n::tr(&view.license);
        let detail = format!("{kind_label} · {size} · {license}");
        let (state_label, progress, error_line) = component_progress_text(view, lang);
        let (kind, percent) = match view.phase {
            Phase::Ready => (3, 100),
            Phase::Missing => (0, 0),
            Phase::Downloading => {
                let pct = if view.size_bytes > 0 {
                    ((view.received_bytes.min(view.size_bytes) as f64 / view.size_bytes as f64)
                        * 100.0)
                        .round() as i32
                } else {
                    0
                };
                (1, pct.clamp(0, 100))
            }
            Phase::Failed => (2, 0),
        };
        row_ids.push(view.id.clone());
        row_names.push(name);
        row_details.push(detail);
        row_state_labels.push(state_label);
        row_state_kinds.push(kind);
        row_percents.push(percent);
        row_progress.push(progress);
        row_errors.push(error_line);
    }

    let to_model = |items: Vec<String>| -> ModelRc<SharedString> {
        ModelRc::new(VecModel::from(
            items
                .into_iter()
                .map(SharedString::from)
                .collect::<Vec<_>>(),
        ))
    };
    ui.set_optional_row_ids(to_model(row_ids));
    ui.set_optional_row_names(to_model(row_names));
    ui.set_optional_row_details(to_model(row_details));
    ui.set_optional_row_state_labels(to_model(row_state_labels));
    ui.set_optional_row_state_kinds(ModelRc::new(VecModel::from(row_state_kinds)));
    ui.set_optional_row_percents(ModelRc::new(VecModel::from(row_percents)));
    ui.set_optional_row_progress(to_model(row_progress));
    ui.set_optional_row_errors(to_model(row_errors));

    let missing = snapshot.missing_required_count;
    let missing_size = approx_size(snapshot.missing_required_bytes, lang);
    let busy = runtime.manager.is_busy() || snapshot.downloading_count > 0;
    let banner_visible = missing > 0 || snapshot.downloading_count > 0 || snapshot.failed_count > 0;
    ui.set_optional_banner_visible(banner_visible);
    ui.set_optional_missing_count(missing as i32);
    ui.set_optional_missing_required_count(missing as i32);
    ui.set_optional_busy(busy);
    ui.set_optional_stem_ready(snapshot.stem_fission_ready);
    ui.set_optional_stem_large_ready(snapshot.components.iter().any(|view| {
        view.id == yeban_services::optional_components::STEM_FISSION_LARGE_ID
            && view.phase == Phase::Ready
    }));

    let steps = if snapshot.downloading_count > 0 {
        crate::tr!("正在下载必需依赖：可在 设置 → 可选组件与权重 查看进度或取消")
    } else if snapshot.failed_count > 0 {
        crate::tr!("下载失败可重试：已保留 .part 可续传 → 设置 → 可选组件与权重")
    } else if missing > 0 {
        crate::i18n::trf_in(
            lang,
            "① 打开 设置 → 可选组件与权重　② 点击一键下载（约 {}）　③ 校验就绪后自动启用 Stem Fission",
            std::slice::from_ref(&missing_size),
        )
    } else {
        crate::tr!("必需依赖均已就绪；可选组件（如 Large 权重）可按需下载")
    };
    ui.set_optional_banner_steps(steps.into());

    let summary = if missing > 0 {
        crate::i18n::trf_in(
            lang,
            "缺少 {} 项必需依赖（约 {}）；可选组件（Large）不计入缺失",
            &[missing.to_string(), missing_size.clone()],
        )
    } else if snapshot.failed_count > 0 {
        crate::tr!("必需依赖已就绪；存在下载失败的组件可重试").to_owned()
    } else if snapshot.downloading_count > 0 {
        crate::tr!("正在下载并校验可选组件…").to_owned()
    } else {
        crate::tr!("必需依赖已就绪").to_owned()
    };
    ui.set_optional_dialog_summary(summary.into());

    let download_all_label = if snapshot.downloading_count > 0 {
        crate::tr!("正在下载…")
    } else if missing > 0 {
        crate::i18n::trf_in(
            lang,
            "一键下载缺失依赖（约 {}）",
            std::slice::from_ref(&missing_size),
        )
    } else {
        crate::tr!("必需依赖已就绪")
    };
    ui.set_optional_download_all_label(download_all_label.into());

    let (status, is_error) = if let Some(error) = snapshot.manager_error.clone() {
        (crate::i18n::trf_in(lang, "操作失败：{}", &[error]), true)
    } else if let Some(error) = runtime.local_error.borrow().clone() {
        (error, true)
    } else if snapshot.downloading_count > 0 {
        (
            crate::tr!("正在下载并校验缺失组件…（可取消；已下载部分保留 .part 可续传）").to_owned(),
            false,
        )
    } else if runtime.manager.is_busy() {
        (crate::tr!("正在重新校验本地文件…").to_owned(), false)
    } else if let Some(status) = runtime.local_status.borrow().clone() {
        (status, false)
    } else if let Some(summary) = snapshot.last_batch.as_ref() {
        batch_status(summary).unwrap_or_else(|| (String::new(), false))
    } else if let Some(error) = runtime.startup_error.borrow().clone() {
        (error, true)
    } else {
        (String::new(), false)
    };
    ui.set_optional_dialog_status(status.into());
    ui.set_optional_status_is_error(is_error);

    let license_note = snapshot
        .components
        .first()
        .map(|view| {
            crate::i18n::trf_in(
                lang,
                "来源与许可：{} · {}",
                &[view.attribution.clone(), crate::i18n::tr(&view.license)],
            )
        })
        .unwrap_or_default();
    ui.set_optional_license_note(license_note.into());

    *runtime.last_rendered.borrow_mut() = Some(snapshot.clone());
    runtime.dirty.set(false);
}
