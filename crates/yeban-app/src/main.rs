//! `yeban-app` 可执行入口 —— **分发**（命令行面住在 [`yeban_app::cli`]）。

// GUI 子系统：从资源管理器双击时不再分配同 pid 控制台窗口，任务栏只留一个
// 应用预览。命令行子命令由 `win_console::attach_parent_console` 接回父终端。
// 测试二进制仍用 console 子系统，否则 libtest 的输出捕获会失去控制台。
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod win_console;

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use yeban_app::some_or_return;

use yeban_app::bridge::ViewState;
use yeban_app::cli::{self, Options};
use yeban_app::engine_host::EditMark;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};

/// MIDI Clock 主时钟 BPM：按播放头 tick 取速度图当前速度点，曲中变速跟随
/// （复用 `YebanProjectV1::tempo` 投影与 `TempoMap::bpm_at_tick`，同一逻辑只定义一次）。
/// 速度图为空、或当前值非有限 / 低于 20 时回落界面 BPM（下限 20）。
fn clock_bpm(
    project: Option<&yeban_model::YebanProjectV1>,
    playhead_tick: u64,
    ui_bpm: f64,
) -> f64 {
    project
        .filter(|project| !project.tempo_map.is_empty())
        .map(|project| project.tempo().bpm_at_tick(playhead_tick))
        .filter(|bpm| bpm.is_finite() && *bpm >= 20.0)
        .unwrap_or_else(|| ui_bpm.max(20.0))
}

/// 主线程心跳的周期（毫秒）。
const HEARTBEAT_PERIOD_MS: u64 = 16;

#[allow(clippy::result_large_err)]
fn main() -> ExitCode {
    let process_started = std::time::Instant::now();
    // `args_os`：非 Unicode 参数（Windows 未配对代理项、Unix 非法字节）不得 panic；
    // 路径参数按原字节保留，其余非 Unicode 交给解析器响亮报错（T-FIX-2019358 O3）。
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // 短命 MIDI 枚举子进程：必须在 attach console / CLI 解析 / Slint 初始化之前
    // 返回；只由 yeban-midi-io 的隔离枚举器带内部环境变量与隐藏开关启动。
    #[cfg(all(windows, feature = "midi-input"))]
    if raw_args.len() == 1
        && raw_args[0] == std::ffi::OsStr::new(yeban_midi_io::input::ENUM_CHILD_SWITCH)
        && std::env::var_os(yeban_midi_io::input::ENUM_CHILD_ENV).is_some()
    {
        return match yeban_midi_io::input::run_enum_child() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("yeban-app: MIDI input port enumeration child failed: {error}");
                ExitCode::from(1)
            }
        };
    }
    // 有参数才可能是 CLI 子命令；GUI 双击（无参数）不碰控制台。
    #[cfg(windows)]
    {
        if !raw_args.is_empty() {
            win_console::attach_parent_console();
        }
        win_console::enable_utf8_console();
    }
    let (args, raw_paths) = cli::normalize_os_args(&raw_args);

    if let Some(request) = cli::parse_inspect_logic(&args) {
        return match request {
            Ok(dir) => {
                #[cfg(feature = "experimental-logic-import")]
                {
                    cli::finish(cli::run_inspect_logic(&dir))
                }
                #[cfg(not(feature = "experimental-logic-import"))]
                {
                    let _ = dir;
                    yeban_app::etr!(
                        "yeban-app: `{}` 需要本次构建带 `--features {}`",
                        cli::LOGIC_INSPECT_SWITCH,
                        cli::LOGIC_INSPECT_FEATURE
                    );
                    ExitCode::from(cli::EXIT_USAGE)
                }
            }
            Err(error) => {
                eprintln!("yeban-app: {error}\n\n{}", cli::usage_hint(&error));
                ExitCode::from(error.exit_code())
            }
        };
    }

    if let Some(request) = cli::parse_import_logic(&args) {
        return match request {
            Ok((input, output)) => {
                #[cfg(feature = "experimental-logic-import")]
                {
                    match yeban_app::import_logic::run(&input, &output) {
                        Ok(lines) => cli::finish(Ok(lines)),
                        Err(error) => {
                            yeban_app::etr!(
                                "yeban-app: {} · 下一步：{}",
                                error,
                                error.next_action()
                            );
                            ExitCode::from(error.exit_code())
                        }
                    }
                }
                #[cfg(not(feature = "experimental-logic-import"))]
                {
                    let _ = (input, output);
                    yeban_app::etr!(
                        "yeban-app: `{}` 需要本次构建带 `--features {}`",
                        cli::IMPORT_LOGIC_SWITCH,
                        cli::IMPORT_LOGIC_FEATURE
                    );
                    ExitCode::from(cli::EXIT_USAGE)
                }
            }
            Err(error) => {
                eprintln!("yeban-app: {error}\n\n{}", cli::usage_hint(&error));
                ExitCode::from(error.exit_code())
            }
        };
    }

    if let Some(request) = cli::parse_migrate_groove(&args) {
        return match request {
            Ok((input, output)) => match yeban_app::migrate_groove::run(&input, &output) {
                Ok(lines) => cli::finish(Ok(lines)),
                Err(error) => {
                    eprintln!("yeban-app: {error}");
                    ExitCode::from(error.exit_code())
                }
            },
            Err(error) => {
                eprintln!("yeban-app: {error}\n\n{}", cli::usage_hint(&error));
                ExitCode::from(error.exit_code())
            }
        };
    }

    if let Some(request) = cli::parse_probe_instruments(&args) {
        return match request {
            Ok(()) => {
                use std::io::Write as _;
                cli::run_probe_instruments(|line| {
                    println!("{line}");
                    let _ = std::io::stdout().flush();
                });
                ExitCode::from(cli::EXIT_OK)
            }
            Err(error) => {
                eprintln!("yeban-app: {error}\n\n{}", cli::usage_hint(&error));
                ExitCode::from(error.exit_code())
            }
        };
    }

    let mut options = match cli::parse(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("yeban-app: {error}\n\n{}", cli::usage_hint(&error));
            return ExitCode::from(error.exit_code());
        }
    };
    if let Some(open) = options.open.take() {
        // 非 Unicode 路径的占位符换回原始 `OsString`（字节不损失）。
        options.open = Some(cli::restore_raw_path(&open, &raw_paths));
    }

    if matches!(std::env::var("SLINT_BACKEND").as_deref(), Ok("headless")) {
        options.headless = true;
    }

    let stored_settings = yeban_app::settings::load();
    // Kick off library scan on a background thread so cold startup never blocks first paint.
    yeban_app::bridge::prewarm_library_cache_async();
    let debug_enabled = yeban_app::settings::resolve_debug_output(
        options.debug,
        options.log_file.is_some(),
        stored_settings.debug_output,
    );
    if let Err(error) = yeban_app::debug_out::init(debug_enabled, options.log_file.as_deref()) {
        eprintln!("yeban-app: {error}");
        return ExitCode::from(cli::EXIT_USAGE);
    }
    if debug_enabled {
        let mut first = vec![format!(
            "[debug] 调试输出已开启（--debug={} --log-file={} 已存菜单开关={}）",
            options.debug,
            if options.log_file.is_some() {
                "已给"
            } else {
                "未给"
            },
            stored_settings.debug_output,
        )];
        if let Some(path) = &options.log_file {
            first.push(format!("[debug] 调试日志文件: {}", path.display()));
        }
        yeban_app::debug_out::emit(&first);
    }

    #[cfg(target_os = "macos")]
    if let Some(path) = &options.open_plugin_editor {
        return cli::finish(run_plugin_editor(path));
    }
    #[cfg(not(target_os = "macos"))]
    if options.open_plugin_editor.is_some() {
        return cli::finish(Err(cli::CliError::Ui {
            detail: "VST3 插件 GUI 编辑器一期只实现 macOS；本平台未实现（不静默）".to_owned(),
        }));
    }

    #[cfg(feature = "ui-mcp-http")]
    if options.ui_mcp_http {
        return cli::finish(yeban_app::ui_mcp_serve::run(&options));
    }
    if options.headless_idle {
        // Windows 主线程栈默认 1 MiB，构造 Slint 控件树会溢出（Linux 8 MiB 不溢）；
        // 在大栈线程上跑，panic 响亮转成 Ui 错误，不静默。
        let owned = options.clone();
        let spawned = std::thread::Builder::new()
            .name("headless-idle".to_owned())
            .stack_size(64 * 1024 * 1024)
            .spawn(move || yeban_app::headless_idle::run(&owned));
        let result = match spawned {
            Ok(handle) => handle.join().unwrap_or_else(|_| {
                Err(cli::CliError::Ui {
                    detail: "headless-idle 线程 panic".to_owned(),
                })
            }),
            Err(error) => Err(cli::CliError::Ui {
                detail: format!("headless-idle 线程启动失败: {error}"),
            }),
        };
        cli::finish(result)
    } else if options.wants_gui() {
        match yeban_app::single_instance::acquire(options.open.as_deref()) {
            yeban_app::single_instance::Startup::Primary(primary) => {
                cli::finish(run_gui(&options, process_started, Some(primary)))
            }
            yeban_app::single_instance::Startup::Forwarded => ExitCode::SUCCESS,
            yeban_app::single_instance::Startup::Failed(error) => {
                yeban_app::single_instance::report_failure(&error);
                ExitCode::from(1)
            }
        }
    } else {
        let cli_language = if options.lang_given {
            options.lang
        } else {
            yeban_app::settings::detect_system_language()
        };
        host::set_current_language(cli_language);
        cli::finish(cli::run_batch(&options))
    }
}

/// T-FIX-1943：`--open-plugin-editor <path>` 的执行面。
#[cfg(target_os = "macos")]
fn run_plugin_editor(path: &std::path::Path) -> Result<Vec<String>, cli::CliError> {
    use yeban_plugin_host::{Vst3Instance, Vst3Module};

    let detail = |message: String| cli::CliError::Ui { detail: message };
    let binary = if path.is_dir() {
        let stem = path
            .file_stem()
            .ok_or_else(|| detail("插件包路径没有文件名".to_owned()))?
            .to_string_lossy()
            .into_owned();
        path.join("Contents/MacOS").join(stem)
    } else {
        path.to_path_buf()
    };
    let display = binary.display().to_string();
    let module = Vst3Module::load(&binary.to_string_lossy())
        .map_err(|error| detail(format!("插件编辑器：打不开 {display}: {error}")))?;
    let classes = module
        .classes()
        .map_err(|error| detail(format!("插件编辑器：类表读取失败: {error}")))?;
    let class = classes
        .first()
        .ok_or_else(|| detail("插件编辑器：工厂没有类".to_owned()))?;
    let mut instance = Vst3Instance::open(&module, &class.id, &class.name)
        .map_err(|error| detail(format!("插件编辑器：实例打开失败: {error}")))?;
    let editor = instance
        .open_editor()
        .map_err(|error| detail(format!("插件编辑器：视图打开失败: {error}")))?;
    let rect = editor
        .size()
        .map_err(|error| detail(format!("插件编辑器：尺寸读取失败: {error}")))?;
    eprintln!(
        "plugin-editor: class={} size={}x{}",
        class.name,
        rect.right - rect.left,
        rect.bottom - rect.top
    );
    editor.run_modal();
    Ok(vec![format!(
        "plugin-editor closed: path={} class={}",
        path.display(),
        class.name
    )])
}

/// 正常 GUI 路径（`--open` 时用它打开的那个工程驱动界面）。
struct StartupTiming {
    origin: std::time::Instant,
    last: std::time::Instant,
    scenario: String,
    enabled: bool,
    stages: Vec<(&'static str, f64)>,
}

impl StartupTiming {
    fn new(origin: std::time::Instant, scenario: String) -> Self {
        let enabled = std::env::var("YEBAN_STARTUP_TIMING")
            .is_ok_and(|value| !matches!(value.as_str(), "0" | "off" | "false" | "no"));
        Self {
            origin,
            last: origin,
            scenario,
            enabled,
            stages: Vec::new(),
        }
    }

    fn mark(&mut self, stage: &'static str) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        self.stages
            .push((stage, now.duration_since(self.last).as_secs_f64() * 1000.0));
        self.last = now;
    }

    fn emit(&self) {
        if !self.enabled {
            return;
        }
        let total_ms = self.origin.elapsed().as_secs_f64() * 1000.0;
        let fields: Vec<String> = self
            .stages
            .iter()
            .map(|(stage, ms)| format!("{stage}_ms={ms:.3}"))
            .collect();
        eprintln!(
            "[startup-timing] scenario={} {} total_ms={total_ms:.3}",
            self.scenario,
            fields.join(" ")
        );
    }
}

#[allow(clippy::result_large_err)]
fn run_gui(
    options: &Options,
    process_started: std::time::Instant,
    single_instance: Option<yeban_app::single_instance::Primary>,
) -> Result<Vec<String>, cli::CliError> {
    let scenario = options
        .open
        .as_ref()
        .map_or_else(|| "sample".to_owned(), |path| path.display().to_string());
    let timing = Rc::new(RefCell::new(StartupTiming::new(process_started, scenario)));
    timing.borrow_mut().mark("process_start");
    // T-FIX-2016290：`--open` 不再建窗前同步装载大工程——先用内置样本占位建窗
    // （与启动选择器同一占位语义），接线完成后经 `begin_startup_open` 后台异步
    // 装载并显示真实阶段进度；失败/取消响亮回执，占位工程一位不动。
    let mut loaded = if options.open.is_some() {
        let mut placeholder = options.clone();
        placeholder.open = None;
        cli::load_project(&placeholder)?
    } else {
        cli::load_project(options)?
    };
    timing.borrow_mut().mark("project_load");
    let view = cli::project_view(&loaded.archive.project)?;
    let scene = DemoScene::from_view(&view);
    timing.borrow_mut().mark("project_view");

    if options.open.is_none() {
        let mut lines = cli::project_report(&loaded);
        lines.extend(cli::view_report(&view));
        cli::emit(&lines);
        if yeban_app::debug_out::enabled() {
            yeban_app::debug_out::emit(&cli::project_debug_report(&loaded));
        }
    }

    // T-FIX-2016014：先定启动语言并选好词表再建窗，宿主投影串
    // 才能按目标语言生成（此前建窗后才切，勾选 English 界面中文）。
    let stored_settings = yeban_app::settings::load();
    // 上次 GUI WAV 导出若在写盘中被强杀，启动即按记住的目标清理同目录孤儿临时文件；
    // 清理/保留/失败都会写入日志（非静默）。
    let _startup_export_temp_sweep =
        yeban_app::export_temp_cleanup::sweep_last_export_temp_on_startup(
            stored_settings.last_export_wav_path.as_deref(),
        );
    let stored_language = stored_settings.language;
    let detected_language = yeban_app::settings::detect_system_language();
    let startup_lang = yeban_app::settings::resolve_startup_language(
        options.lang_given.then_some(options.lang),
        stored_language,
        detected_language,
    );
    host::prepare_startup_language(startup_lang);

    // T-FIX-2016191：建窗前定渲染后端（软件 GL 上 GL 后端每帧重绘整窗，20 fps）。
    yeban_app::render_backend::apply_at_startup();

    let ui = match host::build_main_window(&view, &scene) {
        Ok(ui) => {
            timing.borrow_mut().mark("window_build");
            ui
        }
        Err(error) => {
            return Err(cli::CliError::Ui {
                detail: format!(
                    "无法创建主窗口 ({error})。无显示器环境请用 `--headless`; \
                     注意 Slint 1.18.1 没有名为 headless 的后端, 详见 src/main.rs 的模块文档。"
                ),
            });
        }
    };

    let _timing_guard = yeban_app::ui_timing::install_global();
    // T-FIX-2019560：降级帧间隔采样器守卫，探针装不上时才启动，
    // 持有到事件循环结束（drop 即停表）。
    let mut _frame_interval_fallback = None;
    let timing_for_frame = Rc::clone(&timing);
    if let Err(error) = yeban_app::ui_timing::install_frame_probe(
        slint::ComponentHandle::window(&ui),
        Box::new(move || {
            let mut timing = timing_for_frame.borrow_mut();
            timing.mark("first_frame");
            timing.emit();
        }),
    ) {
        eprintln!("[ui-timing] frame probe unavailable: {error}");
        eprintln!("[startup-timing] first_frame=unavailable ({error})");
        // T-FIX-2015988：探针装不上也记进 `ui-latency.log`。软件渲染器不支持通知器，
        // 此前失败只往 stderr 打印一行，日志里永远等不到 `frame` 样本却无从查证。
        yeban_app::ui_timing::global().record_frame_probe_unavailable();
        // T-FIX-2019560：marker 之外再启降级 tick 间隔采样，软件渲染/Xvfb
        // 会话从此有帧节奏样本（kind=frame_interval_fallback），掉帧可测。
        _frame_interval_fallback = Some(yeban_app::ui_timing::install_frame_interval_fallback());
        eprintln!("[ui-timing] degraded frame interval fallback sampling started");
    }
    // Paint the initial window shell immediately (<50 ms first feedback) before
    // running synchronous engine/asset/template initialization.
    if let Err(error) = slint::ComponentHandle::show(&ui) {
        eprintln!("[startup-timing] early ui.show() unavailable: {error}");
    }

    let stored_theme = stored_settings.theme;
    let startup_theme = yeban_app::settings::resolve_startup_theme(
        options.theme_given.then_some(options.theme),
        stored_theme,
    );
    host::apply_theme(&ui, startup_theme);
    let startup_texture = if options.texture != yeban_app::cli::Texture::default() {
        options.texture
    } else {
        stored_settings.texture.unwrap_or(options.texture)
    };
    host::apply_texture(&ui, startup_texture);
    host::apply_platform_labels(&ui);

    host::apply_language(&ui, startup_lang);
    yeban_app::i18n::prewarm_catalogs();
    yeban_app::settings::persist_autodetected_language(
        options.lang_given.then_some(options.lang),
        stored_language,
        detected_language,
    );

    match stored_settings.layout {
        Some(layout) => {
            let has_geometry = layout.window.is_some();
            host::apply_window_layout(&ui, &layout);
            if !has_geometry {
                host::fit_window_to_work_area(&ui);
            }
        }
        None => host::fit_window_to_work_area(&ui),
    }

    host::report_pending_settings_warnings(&ui);
    timing.borrow_mut().mark("ui_settings");

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    let undo_source = loaded.undo_source();

    #[cfg(feature = "in-process-mcp")]
    let in_process_mcp = mount_in_process_mcp(options, &loaded)?;

    // T-FIX-2021319 (ISS-MYCBV653-07FD5C): 没有请求 MCP HTTP 监听时，
    // 仍构造**本地权威**（不绑 socket、不发布令牌、不取工程锁）作为 GUI
    // 撤销/保存/提案抽屉的唯一可变权威；否则普通打开含落盘 pending
    // 提案（如 MCP 保存的 freeze/unfreeze）的工程，抽屉恒显示 0/无来源，
    // 提案不可见也不可采纳/放弃。请求了监听但挂载回落（如工程被别的
    // 形态排他持有）时不建本地权威，避免与持有者双写分叉。
    #[cfg(feature = "in-process-mcp")]
    let authority_handle = match in_process_mcp.as_ref() {
        Some(mount) => Some(mount.project_authority()),
        None if !(options.enable_mcp_http || yeban_app::mcp_mount::switch_from_env()) => {
            let source = match &loaded.source {
                cli::ProjectSource::File { path, .. } => {
                    yeban_app::mcp_mount::SessionSource::WritableFile(path.clone())
                }
                cli::ProjectSource::Sample(sample) => {
                    yeban_app::mcp_mount::SessionSource::InMemory(std::path::PathBuf::from(
                        format!("sample:{}", sample.name()),
                    ))
                }
            };
            match yeban_app::mcp_mount::local_project_authority(
                &loaded.archive.project,
                &source,
                loaded.archive.assets.clone(),
                loaded.archive.proposals.as_deref(),
            ) {
                Ok(authority) => Some(authority),
                Err(error) => {
                    eprintln!(
                        "[yeban-app] failed to construct local proposal authority; proposal drawer unavailable: {error}"
                    );
                    None
                }
            }
        }
        None => None,
    };

    #[cfg(feature = "in-process-mcp")]
    let mcp_activity = in_process_mcp.as_ref().map(|mount| mount.activity_handle());
    #[cfg(feature = "in-process-mcp")]
    let mcp_status = match in_process_mcp.as_ref() {
        Some(mount) => host::McpStatusView {
            connected: true,
            writable: mount.project_authority().is_writable(),
            endpoint: mount.endpoint(),
            active_requests: mount.active_requests(),
        },
        None => host::McpStatusView::default(),
    };
    #[cfg(not(feature = "in-process-mcp"))]
    let mcp_status = host::McpStatusView::default();
    host::publish_mcp_status(&ui, &mcp_status);

    #[cfg(feature = "in-process-mcp")]
    let undo_port = match &authority_handle {
        Some(authority) => Rc::new(UndoPort::from_authority(authority.clone())),
        None => Rc::new(UndoPort::new(open_undo_session(
            &undo_source,
            &mut loaded,
            now_ms,
        )?)),
    };
    #[cfg(not(feature = "in-process-mcp"))]
    let undo_port = Rc::new(UndoPort::new(open_undo_session(
        &undo_source,
        &mut loaded,
        now_ms,
    )?));
    let project_rc = match undo_port.project_shared() {
        Some(shared) => shared,
        None => yeban_app::undo::SharedProject::new(loaded.archive.project.clone()),
    };
    undo_port.replace_assets(std::mem::take(&mut loaded.archive.assets));
    undo_port.replace_embedded_presets(std::mem::take(&mut loaded.archive.embedded_presets));
    let embedded_snapshot = yeban_app::sfz_load::EmbeddedSfzSnapshot::from_project_and_assets(
        &project_rc.borrow().embedded_samples,
        |hash| undo_port.asset_bytes_shared(hash),
    );
    // T-FIX-2020564 (ISS-MY9WKISS-CA22C5): 启动打开含 pending 提案的
    // 工程同样可见披露，不只应用内切换路径。
    let pending_notice = yeban_app::open::pending_proposals_notice(
        loaded.archive.proposals.as_deref(),
        startup_lang,
    );
    undo_port.replace_proposals(loaded.archive.proposals.take());
    if let Some(notice) = pending_notice {
        eprintln!("[yeban-app] open-project pending-proposals {notice}");
        yeban_app::toast::notify(&ui, notice, true);
        ui.set_show_floating_toast(true);
    }
    host::apply_undo(&ui, &undo_port);
    let audio_asset_port = Rc::clone(&undo_port);
    let project_dir = match &loaded.source {
        cli::ProjectSource::File { path, .. } => path.parent().map(std::path::Path::to_path_buf),
        cli::ProjectSource::Sample(_) => None,
    };
    let project_path = match &loaded.source {
        cli::ProjectSource::File { path, .. } => Some(path.clone()),
        cli::ProjectSource::Sample(_) => None,
    };
    let rescue_download_env = std::env::var("YEBAN_UI_RESCUE_DOWNLOAD")
        .map(|value| value.trim() == "1")
        .unwrap_or(false);
    let missing_sounds = if rescue_download_env {
        yeban_app::missing_sounds::collect_with_snapshot(
            &project_rc.borrow(),
            project_dir.as_deref(),
            Some(&embedded_snapshot),
        )
    } else {
        Vec::new()
    };
    let module_paths = host::module_paths_for_project(project_dir.as_deref());
    let mut engine = host::ProductionLoop::start_with_audio_source_and_project_dir(
        &project_rc.borrow(),
        0,
        Some(Box::new(move |hash| audio_asset_port.asset_bytes(hash))),
        project_dir.as_deref(),
    )
    .unwrap_or_else(|error| {
        let text = format!("走带未接线 —— 引擎快照投影失败: {error}");
        cli::emit(&[format!("yeban-app: {text}")]);
        host::apply_engine_error(&ui, host::EnginePublishOutcome::Failed(text.as_str()));
        host::ProductionLoop::without_engine()
    });
    timing.borrow_mut().mark("engine_snapshot");
    {
        let reader_port = Rc::clone(&undo_port);
        engine
            .engine_handle()
            .borrow_mut()
            .set_project_reader(Box::new(move || reader_port.try_project()));
    }
    if let Some(path) = project_path.clone() {
        engine
            .engine_handle()
            .borrow_mut()
            .set_project_path(Some(path));
    }
    if engine.has_engine() {
        engine
            .engine_handle()
            .borrow_mut()
            .mark_applied(EditMark::from_display(&undo_port.display()));
        engine.engine_handle().borrow_mut().stop();
        let borrowed_project = project_rc.borrow();
        let audible_end = yeban_app::bridge::project_audible_end_tick(&borrowed_project);
        if let Some(saved) = borrowed_project
            .transport
            .playhead_ticks
            .filter(|tick| *tick > 0)
            .map(|tick| {
                if audible_end > 0 {
                    tick.min(audible_end)
                } else {
                    tick
                }
            })
        {
            let engine_handle = engine.engine_handle();
            host::restore_startup_playhead(&ui, &mut engine_handle.borrow_mut(), Some(saved));
        }
        drop(borrowed_project);
        engine.announce_audio_clip_skips(&ui, &project_rc.borrow());
    }
    type PendingStartupAudio = (
        yeban_engine::device::EngineConfig,
        yeban_app::engine_host::PendingDeviceCommit,
        std::sync::mpsc::Receiver<
            Result<yeban_app::engine_host::OpenedDevice, yeban_app::engine_host::EngineHostError>,
        >,
    );
    let report_startup_device_open_error =
        |ui: &yeban_app::ui::MainWindow,
         config: &yeban_engine::device::EngineConfig,
         error: &yeban_app::engine_host::EngineHostError| {
            cli::emit(&[format!(
                "音频设备: **未接线**（{error}）⇒ 降级为控制面驱动：墙钟泵送按真实时间推量子（无声）；\
             界面、走带与电平照常可用"
            )]);
            ui.set_audio_output_silent(true);
            let mut deferred_named_unavailable: Option<String> = None;
            let text = match error {
                yeban_app::engine_host::EngineHostError::Device(device_error) => {
                    let available = match device_error {
                        yeban_engine::device::DeviceError::NamedOutputDeviceUnavailable {
                            name,
                        } => {
                            deferred_named_unavailable = Some(name.clone());
                            "正在后台枚举可用输出设备…".to_owned()
                        }
                        _ => String::new(),
                    };
                    yeban_app::host::startup_device_open_failure_text(device_error, &available)
                }
                // T-FIX-2019638：兜底与 Missing 分支/徽标共用同一完整文案 msgid（含行动指引）。
                _ => yeban_app::tr!(
                    "没有可用的音频输出设备 · 播放将静音；请插上音频设备或到「设置 → 音频」检查输出设备；编辑、渲染与导出不受影响"
                ),
            };
            yeban_app::toast::notify(ui, text, false);
            if let Some(missing_name) = deferred_named_unavailable {
                let weak_ui = slint::ComponentHandle::as_weak(ui);
                let _ = std::thread::Builder::new()
                    .name("yeban-startup-dev-enum".to_owned())
                    .spawn(move || {
                        // T-FIX-2019498 D-04：`Err` 与「枚举成功但为空」不是一回事。折成
                        // 空串后两者共用一句「枚举失败或当前无输出设备」，用户没法据此判断
                        // 该查驱动还是该插设备，所以这里保留 `Result` 并分别落文案。
                        let available = match yeban_engine::device::enumerate_output_devices() {
                            Ok(devices) if devices.is_empty() => {
                                yeban_app::tr!("（当前没有输出设备）").to_owned()
                            }
                            Ok(devices) => devices
                                .iter()
                                .map(|device| device.name.clone())
                                .collect::<Vec<_>>()
                                .join("、"),
                            Err(_) => yeban_app::tr!("（枚举失败，状态未知）").to_owned(),
                        };
                        let enriched = yeban_app::host::startup_device_open_failure_text(
                            &yeban_engine::device::DeviceError::NamedOutputDeviceUnavailable {
                                name: missing_name,
                            },
                            &available,
                        );
                        let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                            if ui.get_show_floating_toast() {
                                yeban_app::toast::notify(&ui, enriched, false);
                            }
                        });
                    });
            }
            ui.set_show_floating_toast(true);
            if yeban_app::debug_out::enabled() {
                let cfg_copy = *config;
                let _ = std::thread::Builder::new()
                    .name("yeban-debug-neg-trace".to_owned())
                    .spawn(move || {
                        yeban_app::debug_out::emit(
                            &yeban_app::debug_out::output_negotiation_trace_lines(&cfg_copy),
                        );
                    });
            }
        };
    let mut pending_startup_audio: Option<PendingStartupAudio> = None;
    let startup_engine_gen = engine.engine_handle().borrow().generation();
    if engine.has_engine() {
        engine.set_audio_output_device(yeban_app::settings::load().audio_output_device);
        let config =
            yeban_app::host::apply_stored_sample_rate(yeban_app::host::apply_stored_buffer_size(
                yeban_engine::device::EngineConfig::from_project(&project_rc.borrow()),
            ));
        if yeban_app::debug_out::enabled() {
            let _ = std::thread::Builder::new()
                .name("yeban-debug-dev-enum".to_owned())
                .spawn(move || {
                    yeban_app::debug_out::emit(&yeban_app::debug_out::device_enumeration_lines());
                });
        }
        match engine.prepare_device_open(config) {
            Ok((task, pending)) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = std::thread::Builder::new()
                    .name("yeban-startup-audio-open".to_owned())
                    .spawn(move || {
                        let _ = tx.send(task.execute());
                    });
                pending_startup_audio = Some((config, pending, rx));
            }
            Err(error) => {
                report_startup_device_open_error(&ui, &config, &error);
            }
        }
    }
    timing.borrow_mut().mark("device_open");
    #[cfg(feature = "in-process-mcp")]
    let scene_launch_handle = in_process_mcp.as_ref().map(|mount| {
        let handle = mount.scene_launch_handle();
        if engine.has_engine() {
            handle.attach();
        }
        handle
    });
    #[cfg(feature = "in-process-mcp")]
    let engine_readings_handle = in_process_mcp
        .as_ref()
        .map(yeban_app::mcp_mount::InProcessMcp::engine_readings_handle);
    let engine_handle = engine.engine_handle();
    host::apply_transport(&ui, engine_handle.borrow().transport());
    #[cfg(feature = "in-process-mcp")]
    if let Some(handle) = engine_readings_handle.as_ref() {
        yeban_app::mcp_mount::publish_session_transport(handle, engine_handle.borrow().transport());
    }
    let heartbeat = slint::Timer::default();
    let meter_mismatch_warned = Rc::new(std::cell::Cell::new(false));
    let midi_live_state: Rc<RefCell<Option<host::MidiInState>>> = Rc::new(RefCell::new(None));
    let production = Rc::new(RefCell::new(engine));
    #[cfg(feature = "midi-input")]
    let midi_input_settings = yeban_app::midi_settings::wire(&ui);
    #[cfg(not(feature = "midi-input"))]
    yeban_app::midi_settings::wire(&ui);
    let midi_output_settings = yeban_app::midi_output::wire(&ui);
    let asset_hot_reload = Rc::new(RefCell::new(
        yeban_app::import_audio::AssetHotReloadWatcher::new(
            std::env::current_dir().unwrap_or_default(),
        ),
    ));
    let view_cell: Rc<RefCell<ViewState>> = Rc::new(RefCell::new(view.clone()));
    #[cfg(feature = "in-process-mcp")]
    let song_overview_slot: Rc<
        RefCell<Option<Rc<RefCell<yeban_app::song_overview::SongOverviewLive>>>>,
    > = Rc::new(RefCell::new(None));
    {
        let production_tick = Rc::clone(&production);
        let port = Rc::clone(&undo_port);
        let ui_tick = slint::ComponentHandle::clone_strong(&ui);
        let view_tick = Rc::clone(&view_cell);
        let midi_out_tick = Rc::clone(&midi_output_settings);
        let asset_reload_tick = Rc::clone(&asset_hot_reload);
        #[cfg(feature = "in-process-mcp")]
        let song_overview_tick = Rc::clone(&song_overview_slot);
        let warned = Rc::clone(&meter_mismatch_warned);
        let midi_live = Rc::clone(&midi_live_state);
        #[cfg(feature = "midi-input")]
        let settings_midi = Rc::clone(&midi_input_settings);
        #[cfg(feature = "midi-input")]
        let settings_engine = production.borrow().engine_handle();
        let last_heavy_at = Rc::new(std::cell::Cell::new(std::time::Instant::now()));
        let last_view_mark: Rc<std::cell::Cell<Option<EditMark>>> =
            Rc::new(std::cell::Cell::new(None));
        #[cfg(feature = "in-process-mcp")]
        let last_authority_path: Rc<RefCell<Option<std::path::PathBuf>>> =
            Rc::new(RefCell::new(None));
        // ISS-MXG2BLUQ-41D9CB：空闲闸的签名（工程标号、电平代际号、播放头位置）。
        // 三者都不动且没在播 ⇒ 整条重活腿跳过，不写任何 Slint 属性 ⇒ 不触发重绘。
        let last_idle_key: Rc<std::cell::Cell<Option<(EditMark, u64, i32)>>> =
            Rc::new(std::cell::Cell::new(None));
        let mut last_bpm_cache: Option<(EditMark, u64, u64, f64)> = None;
        let mut last_automation_sync_key: Option<(EditMark, i32)> = None;
        #[cfg(feature = "in-process-mcp")]
        let scene_launch_tick = scene_launch_handle.clone();
        #[cfg(feature = "in-process-mcp")]
        let readings_tick = engine_readings_handle.clone();
        #[cfg(feature = "in-process-mcp")]
        let mcp_activity_tick = mcp_activity.clone();
        heartbeat.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(HEARTBEAT_PERIOD_MS),
            move || {
                let _heartbeat_scope = yeban_app::ui_timing::TimingScope::heartbeat();
                // T-FIX-2015992：本跳开始时刻——可选重活的分步预算以它为准。
                let tick_started = std::time::Instant::now();
                if let Some((cfg, pending, rx)) = pending_startup_audio.take() {
                    match rx.try_recv() {
                        Ok(Ok(handle)) => {
                            let current_gen = production_tick
                                .borrow()
                                .engine_handle()
                                .borrow()
                                .generation();
                            if current_gen != startup_engine_gen {
                                // 启动期音频设备尚未打开前用户已切换工程（引擎已换代），
                                // 丢弃过期句柄，防止覆盖新工程的 BPM/播放头/设备状态。
                                let _ = std::thread::Builder::new()
                                    .name("yeban-audio-close".to_owned())
                                    .spawn(move || drop(handle));
                            } else {
                                // T-FIX-2019560：音频设备提交腿命名，启动期
                                // heartbeat 长阻塞能归因到设备协商提交。
                                let _audio_commit_scope = yeban_app::ui_timing::TimingScope::new(
                                    "heartbeat-audio-device-commit",
                                );
                                let opening = production_tick
                                    .borrow_mut()
                                    .commit_opened_device(pending, handle);
                                ui_tick.set_audio_output_silent(false);
                                cli::emit(&[opening.status_line()]);
                                if yeban_app::debug_out::enabled() {
                                    let trace: Vec<String> = opening
                                        .negotiation_trace
                                        .iter()
                                        .map(|line| format!("[debug] {line}"))
                                        .collect();
                                    yeban_app::debug_out::emit(&trace);
                                }
                            }
                        }
                        Ok(Err(open_error)) => {
                            report_startup_device_open_error(&ui_tick, &cfg, &open_error);
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            pending_startup_audio = Some((cfg, pending, rx));
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
                    }
                }
                yeban_app::ui_scheduler::pump();
                #[cfg(feature = "in-process-mcp")]
                if let Some(handle) = mcp_activity_tick.as_ref() {
                    host::publish_mcp_activity(&ui_tick, handle.active_requests());
                }
                #[cfg(feature = "midi-input")]
                {
                    settings_midi
                        .borrow_mut()
                        .tick(&ui_tick, &port, &settings_engine);
                }
                if !ui_tick.get_playing() {
                    let now = std::time::Instant::now();
                    if now.duration_since(last_heavy_at.get())
                        < std::time::Duration::from_millis(40)
                    {
                        return;
                    }
                    last_heavy_at.set(now);
                } else {
                    last_heavy_at.set(std::time::Instant::now());
                }
                host::pump_waveform_analysis_budgeted(&ui_tick, &port, tick_started);
                let display = port.display();
                let mark = EditMark::from_display(&display);
                let playhead_tick =
                    u64::try_from(ui_tick.get_playhead_ticks()).unwrap_or(0);
                let ui_bpm = f64::from(ui_tick.get_bpm_val());
                let ui_bpm_bits = ui_bpm.to_bits();
                let live_bpm = match last_bpm_cache {
                    Some((m, tick, bits, cached))
                        if m == mark && tick == playhead_tick && bits == ui_bpm_bits =>
                    {
                        cached
                    }
                    _ => {
                        let computed = port
                            .with_project(|project| clock_bpm(Some(project), playhead_tick, ui_bpm))
                            .unwrap_or_else(|| clock_bpm(None, playhead_tick, ui_bpm));
                        last_bpm_cache = Some((mark, playhead_tick, ui_bpm_bits, computed));
                        computed
                    }
                };
                midi_out_tick
                    .borrow_mut()
                    .tick_clock(&ui_tick, ui_tick.get_playing(), live_bpm);
                if let Some(prompt) =
                    host::poll_audio_asset_hot_reload(&mut asset_reload_tick.borrow_mut())
                {
                    let msg = format!("外部音频资产已更新（{} 项变更）", prompt.changes.len());
                    ui_tick.set_module_status(msg.into());
                }
                host::apply_branch_name(&ui_tick, &display);
                // T-FIX-2019831：编辑菜单复制/剪切的自动化回落可用态随选中轨
                // 与工程变化同步（值变才写，空闲闸之前跑不被饿死）。
                let auto_sync_key = (mark, ui_tick.get_selected_track_index());
                if last_automation_sync_key != Some(auto_sync_key) {
                    last_automation_sync_key = Some(auto_sync_key);
                    port.with_project(|project| {
                        host::sync_selected_track_has_automation(&ui_tick, project)
                    });
                }
                let mut production = production_tick.borrow_mut();
                production.watch_device(&ui_tick, std::time::Instant::now());
                // 队列排空/发布腿在空闲闸之前跑（裁决 3255 条件）：MCP 场景启动队列、
                // readings 发布、实时音符提交与 publish_live 不得被空闲闸饿死——
                // 请求入队后连接关闭、或 live 批次待发而 note_lane 为空时也照常处理。
                // 这些腿不无条件写 Slint 属性（sync_aether_display 已是值变才写），
                // 不破坏空闲不重绘。
                #[cfg(feature = "in-process-mcp")]
                if let Some(handle) = readings_tick.as_ref() {
                    let engine = production.engine_handle();
                    yeban_app::mcp_mount::publish_session_transport(
                        handle,
                        engine.borrow().transport(),
                    );
                }
                host::sync_aether_display(&ui_tick);
                production.engine_handle().borrow_mut().pump_wall_clock();
                #[cfg(feature = "in-process-mcp")]
                if let Some(handle) = scene_launch_tick.as_ref() {
                    let engine = production.engine_handle();
                    let drain = yeban_app::mcp_mount::apply_scene_launch_requests(
                        handle,
                        &mut engine.borrow_mut(),
                    );
                    if let Some(readings) = readings_tick.as_ref() {
                        yeban_app::mcp_mount::publish_scene_launches_applied(
                            readings,
                            &engine.borrow(),
                        );
                    }
                    if drain.refused > 0 {
                        eprintln!(
                            "[yeban-app] MCP 场景启动：{} 条没有送到引擎（见上面的逐条日志）",
                            drain.refused
                        );
                    }
                }
                #[cfg(feature = "in-process-mcp")]
                if let Some(handle) = readings_tick.as_ref() {
                    let engine = production.engine_handle();
                    yeban_app::mcp_mount::publish_performance_ledger(handle, &engine.borrow());
                }
                if let Some(state) = midi_live.borrow().as_ref() {
                    if state.note_lane_pending() > 0 {
                        // T-FIX-2019395：落点在提交内解析，选中空 MIDI 轨
                        // 首音自动建片段并与音符同一次提交。
                        let target = host::LiveNoteCommit {
                            port: &port,
                            track_hint: host::selected_track_entity(&ui_tick),
                            fallback: state.note_target(),
                            now_ms: host::now_ms,
                        };
                        let report = state.commit_live_notes(&target);
                        if let Some(status) = host::live_note_commit_status(&report) {
                            eprintln!("[yeban-app] {status}");
                            ui_tick.set_module_midi_in_status(status.into());
                            ui_tick.set_module_midi_in_status_succeeded(report.refused == 0);
                        }
                    }
                    let engine = production.engine_handle();
                    state.publish_live(&mut engine.borrow_mut());
                }
                // 空闲闸（ISS-MXG2BLUQ-41D9CB）：不播、工程标号不变、电平没有新帧、
                // 播放头没动 ⇒ 这一跳没有任何可见变化，跳过整条发布/重投影腿。
                // 只要其中任一项变了（或正在播）就照旧跑，不改变任何可见行为。
                let idle_key = (
                    mark,
                    production.meter_ui_generation(),
                    ui_tick.get_playhead_ticks(),
                );
                // 还有活儿没干完就不许跳：在途 MCP 请求、待落库的实时音符都要在这一跳里处理。
                #[cfg(feature = "in-process-mcp")]
                let mcp_busy = mcp_activity_tick
                    .as_ref()
                    .is_some_and(|handle| handle.active_requests() > 0);
                #[cfg(not(feature = "in-process-mcp"))]
                let mcp_busy = false;
                let live_notes_busy = midi_live
                    .borrow()
                    .as_ref()
                    .is_some_and(|state| state.note_lane_pending() > 0);
                let live_zoom = u64::try_from(ui_tick.get_roll_ticks_per_pixel())
                    .unwrap_or(1)
                    .max(1);
                let live_selected = ui_tick.get_selected_track_id();
                let view_zoom_or_track_drifted = {
                    let vt = view_tick.borrow();
                    vt.ticks_per_pixel != live_zoom
                        || (!live_selected.is_empty()
                            && vt.selected_track.as_deref() != Some(live_selected.as_str()))
                };
                let needs_view_refresh =
                    last_view_mark.get() != Some(mark) || view_zoom_or_track_drifted;
                if !ui_tick.get_playing()
                    && !production.engine_is_running()
                    && !mcp_busy
                    && !live_notes_busy
                    && !needs_view_refresh
                    && last_idle_key.get() == Some(idle_key)
                {
                    return;
                }
                last_idle_key.set(Some(idle_key));
                let should_publish = production.should_publish_now(mark);
                let mut tick = {
                    // T-FIX-2015992：给生产 tick 记名——再有 120ms 级长跳，
                    // 日志里能直接看到是哪一步（之前只能看到整跳 120ms）。
                    let _tick_scope =
                        yeban_app::ui_timing::TimingScope::new("heartbeat-production-tick");
                    // #18：曾因本跳超预算推迟 `view_tick` 刷新时，下一跳即使 `should_publish` 已归 false
                    // 也必须补刷 `view_tick`，避免陈旧 `view_tick` 永久滞留并在播放/停止时覆写推子 dB。
                    if should_publish || needs_view_refresh {
                    // P0-2：非阻塞短临界区取工程快照并立即放锁，重活（视图全量重建与引擎快照发布）
                    // 全程在 Dispatcher 锁外执行；MCP 持锁跑长任务时不阻塞 UI 心跳，下一跳重试。
                    // Check if the pending transition is mixer-scalar-only (mute/solo/fader/pan)
                    // so we skip full 118-track ViewState/SVG rebuilds and song_overview invalidation.
                    let scalar_mixer_hint = if needs_view_refresh || should_publish {
                        let graph = port.graph_arc();
                        production.mixer_hint_for_transition(&graph, mark)
                    } else {
                        None
                    };
                    match port.try_project_nonblocking() {
                        Some(Some(project)) => {
                            let project = std::sync::Arc::new(project);
                            let mut view_refreshed = false;
                            if needs_view_refresh
                                && !view_zoom_or_track_drifted
                                && scalar_mixer_hint.is_some()
                                && !yeban_app::ui_timing::heartbeat_heavy_step_over_budget(
                                    tick_started,
                                )
                            {
                                last_view_mark.set(Some(mark));
                            } else if needs_view_refresh
                                // T-FIX-2015992：本跳已超预算时推迟视图重建（不置 last_view_mark，
                                // 下一跳重试）；视图重建是全量重建，单步可达 120ms。
                                && !yeban_app::ui_timing::heartbeat_heavy_step_over_budget(
                                    tick_started,
                                )
                            {
                                last_view_mark.set(Some(mark));
                                view_refreshed = true;
                                // MCP `yeban_open_project` 切换工程：先同步保存状态/标题/落点，
                                // 再刷新视图，避免窗口标题与状态栏滞留在上一工程。
                                #[cfg(feature = "in-process-mcp")]
                                {
                                    let auth_path = port.authority_active_path();
                                    if last_authority_path.borrow().as_deref()
                                        != auth_path.as_deref()
                                    {
                                        host::apply_opened_project_save_status(
                                            &ui_tick,
                                            auth_path.as_deref(),
                                        );
                                        if let Some(path) = auth_path.as_deref() {
                                            host::retarget_autosave_target(&ui_tick, path);
                                        }
                                        *last_authority_path.borrow_mut() = auth_path;
                                    }
                                }
                                let _view_scope = yeban_app::ui_timing::TimingScope::new(
                                    "heartbeat-view-refresh",
                                );
                                let _ = host::refresh_view_after_project_change(
                                    &ui_tick,
                                    &project,
                                    &mut view_tick.borrow_mut(),
                                );
                                #[cfg(feature = "in-process-mcp")]
                                if let Some(overview) = song_overview_tick.borrow().as_ref() {
                                    yeban_app::song_overview::invalidate_song_overview_on_project_change(
                                        &ui_tick, &project, mark, overview,
                                    );
                                }
                            }
                            if !should_publish {
                                production.tick(&ui_tick, &view_tick.borrow(), mark, Some(&project))
                            } else if view_refreshed
                                && ui_tick.get_playing()
                                && yeban_app::ui_timing::heartbeat_heavy_step_over_budget(
                                    tick_started,
                                )
                            {
                                production.tick(&ui_tick, &view_tick.borrow(), mark, None)
                            } else {
                                let mixer_hint = scalar_mixer_hint;
                                production.tick_arc_with_hint(
                                    &ui_tick,
                                    &view_tick.borrow(),
                                    mark,
                                    Some(project),
                                    mixer_hint.as_deref(),
                                )
                            }
                        }
                        Some(None) => {
                            production.tick(&ui_tick, &view_tick.borrow(), mark, None)
                        }
                        None => {
                            // MCP 正在持锁执行，清空空闲键确保下一跳重试发布
                            last_idle_key.set(None);
                            production.tick(&ui_tick, &view_tick.borrow(), mark, None)
                        }
                    }
                } else {
                    production.tick(&ui_tick, &view_tick.borrow(), mark, None)
                }
                };
                if let host::MeterPump::LengthMismatch { .. } = &tick.meters {
                    let zoom = view_tick.borrow().ticks_per_pixel;
                    if let Some(fresh) = port
                        .with_project(|project| {
                            ViewState::from_project_with_zoom(project, zoom).ok()
                        })
                        .flatten()
                    {
                        *view_tick.borrow_mut() = fresh;
                        tick = {
                            let _tick_scope =
                                yeban_app::ui_timing::TimingScope::new("heartbeat-production-tick");
                            production.tick(&ui_tick, &view_tick.borrow(), mark, None)
                        };
                    }
                }
                if let host::MeterPump::LengthMismatch { rows, projected } = tick.meters
                    && !warned.get()
                {
                    eprintln!(
                        "[yeban-app] 电平未注入: 界面有 {rows} 条轨道、手里那份投影有 \
                         {projected} 条 —— 控制面换过工程? 电平表停在静音值"
                    );
                    warned.set(true);
                }
            },
        );
    }
    #[cfg(feature = "in-process-mcp")]
    let proposal_source = match authority_handle.as_ref() {
        Some(authority) => yeban_app::proposals::ProposalSource::from_authority(authority),
        None => yeban_app::proposals::ProposalSource::none(),
    };
    #[cfg(not(feature = "in-process-mcp"))]
    let proposal_source = yeban_app::proposals::ProposalSource::none();
    wire_callbacks(
        &ui,
        &production.borrow().engine_handle(),
        Some(project_rc.clone()),
        Some(Rc::clone(&undo_port)),
        Rc::clone(&view_cell),
        proposal_source.clone(),
        #[cfg(feature = "in-process-mcp")]
        Rc::clone(&song_overview_slot),
    );
    let input = Rc::new(RefCell::new(yeban_app::input::InputContext::new()));
    host::wire_input(&ui, Rc::clone(&input));
    let initial_save_target = loaded
        .source
        .save_target()
        .as_deref()
        .and_then(|path| host::save_target_after_open(false, path));
    if let Some(ref target) = initial_save_target
        && let Err(lock_err) = yeban_app::project_lock::acquire_session_lock(target)
    {
        eprintln!(
            "[yeban-app] session lock warning for {}: {lock_err}",
            target.display()
        );
    }
    host::wire_save_with_engine(
        &ui,
        host::SaveStatus {
            target: initial_save_target,
            project: project_rc.clone(),
        },
        Some(Rc::clone(&undo_port)),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
        #[cfg(feature = "in-process-mcp")]
        authority_handle.clone(),
        #[cfg(not(feature = "in-process-mcp"))]
        None,
        Some(Rc::clone(&engine_handle)),
    );
    host::wire_keys(
        &ui,
        Rc::clone(&input),
        Some(Rc::clone(&undo_port)),
        Some(Rc::clone(&engine_handle)),
        Some(project_rc.clone()),
    );
    let recovery_open_runtime: Rc<RefCell<Option<Rc<dyn host::OpenProjectRuntime>>>> =
        Rc::new(RefCell::new(None));
    {
        let production_after = Rc::clone(&production);
        let make_after = |untitled: bool| -> host::OpenProjectAfter {
            let view_after = Rc::clone(&view_cell);
            let engine_after = Rc::clone(&engine_handle);
            let port_after = Rc::clone(&undo_port);
            let module_paths_after = Rc::clone(&module_paths);
            let input_after = Rc::clone(&input);
            #[cfg(feature = "in-process-mcp")]
            let authority_after = authority_handle.clone();
            let save_picker_after: Rc<dyn yeban_app::file_picker::FilePicker> =
                Rc::new(yeban_app::file_picker::NativeFilePicker);
            let proposal_source_after = proposal_source.clone();
            #[cfg(feature = "in-process-mcp")]
            let song_overview_after = Rc::clone(&song_overview_slot);
            let mcp_status_after = mcp_status.clone();
            Rc::new(
                move |ui: &yeban_app::ui::MainWindow,
                      path: &std::path::Path,
                      view: &yeban_app::bridge::ViewState|
                      -> Result<(), String> {
                    #[cfg(feature = "in-process-mcp")]
                    {
                        let mut updated = mcp_status_after.clone();
                        // 本地权威（未监听）不冒充 MCP 已连接：只有监听
                        // 挂载存活时才刷新 writable 读数。
                        if updated.connected
                            && let Some(authority) = authority_after.as_ref()
                        {
                            updated.writable = authority.is_writable();
                        }
                        host::publish_mcp_status(ui, &updated);
                    }
                    let shared = some_or_return!(
                        port_after.with_project(|project| {
                            host::shared_project_for_session(&port_after, project)
                        }),
                        Err("打开后端口里没有工程（当前工程一位没动）".to_owned())
                    );
                    *view_after.borrow_mut() = view.clone();
                    // 从草稿/残留临时文件恢复出来的会话没有正式磁盘落点：
                    // 不得把草稿路径当保存目标（否则 Ctrl+S 写回草稿，成功后
                    // discard_recovered_draft 又把刚保存的文件删掉，恢复内容
                    // 静默丢失）。与 `apply_opened_project_save_status` /
                    // `retarget_autosave_target` 同口径置空，首次保存走另存为。
                    let target = host::save_target_after_open(untitled, path);
                    host::wire_save_with_engine(
                        ui,
                        host::SaveStatus {
                            target,
                            project: shared.clone(),
                        },
                        Some(Rc::clone(&port_after)),
                        Rc::clone(&save_picker_after),
                        #[cfg(feature = "in-process-mcp")]
                        authority_after.clone(),
                        #[cfg(not(feature = "in-process-mcp"))]
                        None,
                        Some(Rc::clone(&engine_after)),
                    );
                    wire_callbacks(
                        ui,
                        &engine_after,
                        Some(shared.clone()),
                        Some(Rc::clone(&port_after)),
                        Rc::clone(&view_after),
                        proposal_source_after.clone(),
                        #[cfg(feature = "in-process-mcp")]
                        Rc::clone(&song_overview_after),
                    );
                    host::wire_keys(
                        ui,
                        Rc::clone(&input_after),
                        Some(Rc::clone(&port_after)),
                        Some(Rc::clone(&engine_after)),
                        Some(shared.clone()),
                    );
                    host::rewire_aether_actions_after_project_switch(
                        ui,
                        Rc::clone(&port_after),
                        Rc::clone(&engine_after),
                        Rc::clone(&view_after),
                        Rc::new(yeban_app::file_picker::NativeFilePicker),
                    );
                    host::wire_edit_surfaces(ui, &port_after);
                    host::set_module_project_dir(
                        &module_paths_after,
                        if untitled {
                            None
                        } else {
                            std::path::Path::new(path).parent()
                        },
                    );
                    engine_after
                        .borrow_mut()
                        .mark_applied(EditMark::from_display(&port_after.display()));
                    Ok(())
                },
            )
        };
        let after = make_after(false);
        let open_runtime: Rc<dyn host::OpenProjectRuntime> = Rc::new(host::PortOpenProject {
            port: Rc::clone(&undo_port),
            production: Some(Rc::clone(&production_after)),
            quanta: 0,
            after,
        });
        *recovery_open_runtime.borrow_mut() = Some(Rc::clone(&open_runtime));
        let _general_open_state = host::wire_open_project(
            &ui,
            Rc::new(yeban_app::file_picker::NativeFilePicker),
            Rc::clone(&open_runtime),
            true,
            Some(&undo_port),
        );
        // T-FIX-2019100：三平台统一 —— Slint 拖入的 .yeban 走与 macOS 原生拖放相同的打开入口。
        host::install_drop_open_runtime(Rc::clone(&open_runtime));
        host::install_drop_open_state(_general_open_state.clone());
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            if let Err(error) = yeban_app::native_drop::schedule_install(&ui, Rc::clone(&undo_port))
            {
                yeban_app::etr!("[native-drop] 无法在事件循环首帧安装拖放桥接：{}", error);
            }
        }
        host::wire_new_project(
            &ui,
            Rc::new(yeban_app::file_picker::NativeFilePicker),
            Rc::clone(&open_runtime),
            Some(&undo_port),
        );
        let untitled_port: Rc<host::PortOpenProject> = Rc::new(host::PortOpenProject {
            port: Rc::clone(&undo_port),
            production: Some(Rc::clone(&production_after)),
            quanta: 0,
            after: make_after(true),
        });
        let open_runtime_untitled: Rc<dyn host::OpenProjectRuntime> = untitled_port.clone();
        let template_roots =
            yeban_app::templates::TemplateRoots::production().map_err(cli::CliError::Usage)?;
        host::wire_project_templates(
            &ui,
            Some(Rc::clone(&undo_port)),
            open_runtime_untitled,
            template_roots.clone(),
        );
        if options.startup_route() == cli::StartupRoute::Chooser {
            host::wire_startup_chooser_async(
                &ui,
                Rc::new(yeban_app::file_picker::NativeFilePicker),
                Rc::clone(&open_runtime),
                Rc::clone(&untitled_port),
                template_roots,
                yeban_app::startup_chooser::NewProjectDetails::from_project(&project_rc.borrow()),
            );
            host::open_startup_chooser(&ui);
        } else if let Some(path) = &options.open {
            // T-FIX-2016290：窗口已建成、打开运行时已接线——此刻起后台装载，
            // 与剩余接线并行；进度走真实阶段（读盘/解码/核对/建视图）。
            let load = host::wire_startup_open_load(
                &ui,
                Rc::clone(&open_runtime),
                Rc::clone(&untitled_port),
            );
            host::remember_startup_open_state(load.cancel_state());
            load.begin_file(&ui, path.clone());
            // 主遮罩的取消按钮走 `cancel-open-project`：让它同时取消这次
            // startup 装载与运行期打开（谁在飞取消谁，都不在飞则无操作）。
            let startup_cancel = load.cancel_state();
            let weak = slint::ComponentHandle::as_weak(&ui);
            ui.on_cancel_open_project(move || {
                _general_open_state.request_cancel();
                startup_cancel.request_cancel();
                if (_general_open_state.is_in_flight() || startup_cancel.is_in_flight())
                    && let Some(ui) = weak.upgrade()
                {
                    ui.set_open_project_status("正在取消…（当前工程一位没动）".into());
                    ui.set_startup_open_status("正在取消…（当前工程一位没动）".into());
                }
            });
        }
    }

    host::wire_preset_library(&ui, Some(Rc::clone(&undo_port)));
    host::wire_import_audio(
        &ui,
        Rc::clone(&undo_port),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
    );
    host::wire_tool_select(&ui, Some(Rc::clone(&undo_port)));
    host::wire_roll_grid(&ui);
    host::wire_undo(&ui, &undo_port);
    host::wire_edit_surfaces(&ui, &undo_port);
    let midi_state = host::wire_module_actions_for_project_shared(
        &ui,
        Some(Rc::clone(&undo_port)),
        Rc::clone(&module_paths),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
    );
    {
        // ISS-MYACM2TE-CFBB18：启动后台清扫默认导出目录里上次强杀残留的导出临时文件（并披露）。
        let export_dir = {
            let paths = module_paths.borrow();
            paths
                .export_wav
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map_or_else(
                    || std::path::PathBuf::from("."),
                    std::path::Path::to_path_buf,
                )
        };
        host::spawn_startup_stale_export_temp_sweep(&ui, export_dir);
    }
    host::wire_humanize_dialog(&ui, Some(Rc::clone(&undo_port)));
    host::wire_drum_gen_dialog(&ui, Some(Rc::clone(&undo_port)));
    host::wire_sound_library_dialog_with(&ui, Some(Rc::clone(&undo_port)));
    // T-FIX-2020918：通用可选组件依赖管理（顶部缺失胶囊/引导/设置页一键下载）。
    host::wire_optional_components(&ui);
    if std::env::var("YEBAN_UI_OPEN_SOUND_LIBRARY")
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
    {
        ui.invoke_open_sound_library();
    }
    let rescue_first_pack: Option<(String, String)> = missing_sounds.first().and_then(|row| {
        row.pack_id
            .clone()
            .map(|id| (id, row.pack_name.clone().unwrap_or_default()))
    });
    host::wire_missing_sounds_dialog(
        &ui,
        Rc::clone(&undo_port),
        missing_sounds,
        project_path.as_deref(),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
    );
    if rescue_download_env {
        if let Some((pack_id, pack_name)) = rescue_first_pack {
            ui.invoke_missing_open_pack(0, pack_id.into(), pack_name.into());
        }
    } else if options.open.is_none() {
        let specs = yeban_app::missing_sounds::extract_sampler_tracks_with_snapshot(
            &project_rc.borrow(),
            Some(&embedded_snapshot),
        );
        host::spawn_missing_sounds_for_specs(&ui, specs, project_dir.clone(), project_path.clone());
    }
    host::wire_mixer_sampler_browse(&ui, Rc::new(yeban_app::file_picker::NativeFilePicker));
    host::wire_export_wav_browse(&ui, Rc::new(yeban_app::file_picker::NativeFilePicker));
    host::wire_audio_settings(&ui, Rc::clone(&production), Rc::clone(&undo_port));
    {
        let engine = production.borrow().engine_handle();
        host::wire_input_monitor(&ui, &undo_port, Some(engine));
    }
    *midi_live_state.borrow_mut() = Some(midi_state);
    host::apply_undo(&ui, &undo_port);
    host::wire_aether_actions(
        &ui,
        Rc::clone(&undo_port),
        production.borrow().engine_handle(),
        Rc::clone(&view_cell),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
    );
    host::wire_quit_guard(&ui, &undo_port);
    // T-FIX-2019571：单实例接收器在全部接线完成后才装；此前收到的请求先排在
    // mpsc 里，不会丢。guard 必须活到事件循环结束（提前释放会让第二实例误判）。
    let _single_instance_guard = single_instance.map(|primary| {
        let yeban_app::single_instance::Primary { server, guard } = primary;
        yeban_app::single_instance::install_forwarded_open_handler(&ui, server);
        guard
    });
    timing.borrow_mut().mark("wired");

    let opened_explicit_project = project_path.is_some() || options.open.is_some();
    host::wire_autosave_and_recovery_with_runtime(
        &ui,
        &undo_port,
        project_path,
        0,
        recovery_open_runtime.borrow().clone(),
    );

    let _ = yeban_app::help::show_onboarding_for_launch(&ui, opened_explicit_project);
    let undo_display = undo_port.display();
    cli::emit(&[format!(
        "撤销: 可撤销 {} 步 · 已撤销 {} 步 · 分支 {} · 实现 = undo_session (与 MCP 的 yeban_undo 同一份源码)",
        undo_display.undoable, undo_display.undone, undo_display.branch
    )]);

    // 权威 CAS 池 → UndoPort 会话池同步：MCP 侧 `yeban_import_audio` 写入的素材字节必须
    // 在 UI 线程可见（波形/播放/另存），不能等到重开工程才恢复。
    #[cfg(feature = "in-process-mcp")]
    let _authority_asset_sync = in_process_mcp.as_ref().map(|mount| {
        let authority = mount.project_authority();
        let port = Rc::clone(&undo_port);
        let last_asset_generation = std::cell::Cell::new(authority.asset_generation());
        let timer = Rc::new(yeban_app::ui_scheduler::UiTimer::default());
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(150),
            move || {
                let generation = authority.asset_generation();
                if generation != last_asset_generation.get() {
                    port.replace_assets(authority.asset_pool_snapshot());
                    last_asset_generation.set(generation);
                }
            },
        );
        timer
    });

    #[cfg(feature = "in-process-mcp")]
    let _reprojection = match in_process_mcp.as_ref() {
        Some(mount) => {
            let mirror = yeban_app::reproject::AuthorityMirror::install(&ui, mount);
            cli::emit(&[match &mirror {
                Some(mirror) => format!(
                    "重投影: 已装 (会话侧改工程 ⇒ UI 线程重投影; 起点修订号 {})",
                    mirror.projected_revision()
                ),
                None => "重投影: **未装** (控制面已停机) —— 会话侧改动不会自动刷新界面".to_owned(),
            }]);
            mirror
        }
        None => None,
    };

    match slint::ComponentHandle::run(&ui) {
        Ok(()) => {
            let _ = host::finish_recording_before_exit(&ui);
            // T-FIX-2019600：先排空异步设置落盘（最近工程记录等），再同步写布局；
            // 否则进程退出会杀掉落盘线程，排队中的记录静默丢失。
            yeban_app::settings::flush_settings_saves();
            host::save_window_layout(&ui);
            // T-FIX-2017405: 等在途写完成后再清理，失败合并为单条词表消息。
            // ISS-MY5IYHTZ: 恢复草稿尚未保存/显式放弃时，退出绝不删 `.autosave`。
            if yeban_app::autosave::should_cleanup_on_exit(
                ui.get_recovery_prompt_open(),
                yeban_app::autosave::current_recovered_draft().is_some(),
            ) && let Some(path) = yeban_app::autosave::current_target()
            {
                let errors =
                    yeban_app::autosave::cleanup_on_exit(&path, std::time::Duration::from_secs(30));
                if !errors.is_empty() {
                    cli::emit(&[yeban_app::trf!(
                        "退出清理失败：{}。下次启动恢复面板仍可能列出旧草稿；请手动删除它或检查目录权限。",
                        errors.join("；")
                    )]);
                }
            }
            yeban_app::project_lock::release_session_lock();
            Ok(Vec::new())
        }
        Err(error) => Err(cli::CliError::Ui {
            detail: format!("事件循环异常退出: {error}"),
        }),
    }
}

/// 打开 GUI **自己的**撤销会话（`ROAD-M4-008`：只在没有挂载控制面时用它）。
#[allow(clippy::result_large_err)]
fn open_undo_session(
    source: &str,
    loaded: &mut cli::Loaded,
    now_ms: u64,
) -> Result<UndoSession, cli::CliError> {
    yeban_app::undo::open_undo_session(source, loaded, now_ms)
}

/// `[ROAD-M4-001]` 形态 A 的运行态挂载（**只在 `--features in-process-mcp` 下存在**）。
#[cfg(feature = "in-process-mcp")]
#[allow(clippy::result_large_err)]
fn mount_in_process_mcp(
    options: &Options,
    loaded: &cli::Loaded,
) -> Result<Option<yeban_app::mcp_mount::InProcessMcp>, cli::CliError> {
    use yeban_app::mcp_mount;

    let requested = options.enable_mcp_http || mcp_mount::switch_from_env();
    if !requested {
        return Ok(None);
    }
    let source = match &loaded.source {
        cli::ProjectSource::File { path, .. } => {
            mcp_mount::SessionSource::WritableFile(path.clone())
        }
        cli::ProjectSource::Sample(sample) => mcp_mount::SessionSource::InMemory(
            std::path::PathBuf::from(format!("sample:{}", sample.name())),
        ),
    };
    let mounted = match mcp_mount::InProcessMcp::start_for_project_with_proposals(
        requested,
        loaded.archive.project.clone(),
        source,
        loaded.archive.assets.clone(),
        loaded.archive.proposals.as_deref(),
    ) {
        Ok(mounted) => mounted,
        Err(error @ mcp_mount::MountError::Locked { .. }) => {
            cli::emit(&[format!("mcp-http: {error} —— 控制面未挂载, 界面照常运行")]);
            return Ok(None);
        }
        Err(error) => {
            return Err(cli::CliError::Ui {
                detail: format!("[ROAD-M4-001] 进程内 MCP 控制面挂载失败: {error}"),
            });
        }
    };
    let Some(mount) = mounted else {
        return Ok(None);
    };

    cli::emit(&[format!(
        "mcp-http: 进程内环回控制面已监听 {} (只绑环回; 会话按{}注入)",
        mount.endpoint(),
        if mount.project_authority().is_writable() {
            "单一写者 (取排他写锁, GUI 保存经它落盘)"
        } else {
            "只读"
        }
    )]);
    match mcp_mount::publish_token(mount.token()) {
        Ok(path) => {
            cli::emit(&[format!(
                "mcp-http: 会话令牌已写 {} (权限 0600, 内容不打印)",
                path.display()
            )]);
            Ok(Some(mount))
        }
        Err(error) => {
            let endpoint = mount.endpoint();
            mount.stop().map_err(|stop_error| cli::CliError::Ui {
                detail: format!(
                    "[ROAD-M4-001] 令牌落盘失败后停机也失败 ({endpoint}): {stop_error}"
                ),
            })?;
            cli::emit(&[format!(
                "mcp-http: 会话令牌落盘失败 ({error}) ⇒ 控制面已停止并释放 {endpoint}"
            )]);
            Ok(None)
        }
    }
}

/// 把 `MainWindow` 的回调接到动作上。
fn wire_callbacks(
    ui: &yeban_app::ui::MainWindow,
    engine: &Rc<RefCell<yeban_app::engine_host::EngineHost>>,
    project: Option<yeban_app::undo::SharedProject>,
    undo: Option<Rc<yeban_app::undo::UndoPort>>,
    view: Rc<RefCell<yeban_app::bridge::ViewState>>,
    proposal_source: yeban_app::proposals::ProposalSource,
    #[cfg(feature = "in-process-mcp")] song_overview_slot: Rc<
        RefCell<Option<Rc<RefCell<yeban_app::song_overview::SongOverviewLive>>>>,
    >,
) {
    host::wire_transport(ui, Rc::clone(engine), project, undo.clone());
    host::wire_view_callbacks(ui);
    host::wire_sidebar_contents(ui, Rc::clone(&view));
    host::wire_proposal_drawer(ui, proposal_source.clone());
    host::wire_beat_import(
        ui,
        proposal_source.clone(),
        Rc::new(yeban_app::file_picker::NativeFilePicker),
    );
    host::wire_audition_toggle(ui, Rc::clone(engine), proposal_source);
    host::wire_plugin_panel(ui, undo.clone());
    host::wire_plugin_jsfx_browse(ui, Rc::new(yeban_app::file_picker::NativeFilePicker));
    host::wire_clip_scope(ui, Rc::clone(&view), undo.clone());
    if let Some(undo) = undo.as_ref() {
        host::wire_clip_fade(ui, undo);
        host::wire_clip_audio_transform(ui, undo);
        host::wire_clip_loop(ui, undo);
    }
    host::wire_ruler_seek(ui, Rc::clone(engine), Rc::clone(&view));
    #[cfg(feature = "in-process-mcp")]
    {
        let phase_align_project_dir = engine.borrow().project_dir().map(|path| path.to_path_buf());
        yeban_app::otcp_gui::wire_otcp_dialog(ui, undo.clone());
        yeban_app::phase_align_gui::wire_phase_align_dialog(
            ui,
            undo.clone(),
            phase_align_project_dir,
        );
        let overview_live = yeban_app::song_overview::wire_song_overview_async(
            ui,
            Rc::clone(engine),
            Rc::clone(&view),
            undo,
        );
        *song_overview_slot.borrow_mut() = Some(overview_live);
    }
    host::wire_section_seek(ui, Rc::clone(engine), Rc::clone(&view));
    host::wire_scene_launch(ui, Rc::clone(engine), Rc::clone(&view));
    host::wire_clip_launch(ui, Rc::clone(engine), view);
    ui.on_run_acoustic_diagnosis(|| trace("run-acoustic-diagnosis"));
}

/// 回调接线点的统一落点。
fn trace(callback: &'static str) {
    eprintln!("[yeban-app] ui callback `{callback}` (未接线: 等待 yeban-engine / yeban-model)");
}

#[cfg(test)]
mod clock_bpm_tests {
    use super::clock_bpm;

    fn project_with_tempo() -> yeban_model::YebanProjectV1 {
        let mut project = yeban_model::YebanProjectV1 {
            bpm: 100.0,
            ..Default::default()
        };
        project.tempo_map.insert(3_840, 140.0);
        project.tempo_map.insert(7_680, 90.0);
        project
    }

    #[test]
    fn clock_bpm_follows_playhead_tempo_point() {
        let project = project_with_tempo();
        // 首个速度点之前：工程基准速度，不是首个速度点的值。
        assert_eq!(clock_bpm(Some(&project), 0, 124.0), 100.0);
        assert_eq!(clock_bpm(Some(&project), 3_839, 124.0), 100.0);
        // 曲中变速后跟随当前速度点（旧实现恒取首值 140，此处必红）。
        assert_eq!(clock_bpm(Some(&project), 3_840, 124.0), 140.0);
        assert_eq!(clock_bpm(Some(&project), 7_680, 124.0), 90.0);
        assert_eq!(clock_bpm(Some(&project), 99_999, 124.0), 90.0);
    }

    #[test]
    fn clock_bpm_fallbacks() {
        // 速度图为空：回退界面 BPM。
        let empty = yeban_model::YebanProjectV1::default();
        assert_eq!(clock_bpm(Some(&empty), 0, 124.0), 124.0);
        // 无工程：回退界面 BPM，下限 20。
        assert_eq!(clock_bpm(None, 0, 124.0), 124.0);
        assert_eq!(clock_bpm(None, 0, 10.0), 20.0);
        // 当前值非有限或过低：回落界面 BPM。
        let mut bad = project_with_tempo();
        bad.tempo_map.insert(7_680, f64::NAN);
        assert_eq!(clock_bpm(Some(&bad), 7_680, 124.0), 124.0);
        bad.tempo_map.insert(7_680, 10.0);
        assert_eq!(clock_bpm(Some(&bad), 7_680, 124.0), 124.0);
    }
}

/// T-FIX-2019575：GUI 子系统与控制台桥的源码判据。
///
/// 该判据不依赖 Windows 实机也能在 CI 上咬住两件事：
/// 1. crate 级 `windows_subsystem = "windows"` 没被删（否则任务栏会重新出现
///    同 pid 控制台预览）；
/// 2. CLI 参数入口调用了 `attach_parent_console`，且桥实现同时使用
///    `AttachConsole` 与 `SetStdHandle`（只藏窗口、不接回输出会破坏 CLI）。
#[cfg(test)]
mod windows_gui_subsystem_tests {
    #[test]
    fn gui_subsystem_and_cli_console_bridge_are_wired() {
        let main = include_str!("main.rs");
        assert!(
            main.contains("windows_subsystem = \"windows\""),
            "main.rs 缺少 windows_subsystem = \"windows\"，GUI 启动会重新分配控制台窗口"
        );
        assert!(
            main.contains("win_console::attach_parent_console()"),
            "main.rs 未在参数入口调用 attach_parent_console，CLI 输出会丢失"
        );
        let bridge = include_str!("win_console.rs");
        assert!(
            bridge.contains("AttachConsole"),
            "win_console.rs 缺少 AttachConsole，CLI 无法接回父终端"
        );
        assert!(
            bridge.contains("SetStdHandle"),
            "win_console.rs 缺少 SetStdHandle，stdout/stderr 句柄不会重定向"
        );
        let build = include_str!("../build.rs");
        assert!(
            build.contains("/STACK:16777216"),
            "build.rs 未给 Windows GUI 主线程 16 MiB 栈预留，Slint 控件树会启动即溢出"
        );
    }
}
