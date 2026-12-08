//! `[BASELINE-003]` 的 **GPU 路径**帧时测量 —— 10 万音符滚动，600 帧。

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::ComponentHandle as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;

/// 帧数（规格：账本第 136 轮要求 600 帧，每帧推进 1/120 秒）。
const FRAMES: usize = 600;
/// **正式门限**：绘制回调耗时 ≤ 2 ms —— 规格自己的数
const DRAW_BUDGET_MS: f64 = 2.0;
/// 环境口径的目标节奏：120 Hz 的 1/120 秒（微秒）。⛔ 它**不是**门限 —— 8.3 ms 的帧周期
const FRAME_INTERVAL_US: u64 = 8_333;
/// 看门狗：到这个墙钟还没跑完就判失败退出（不留窗口、不留进程）。
const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(180);
/// 读数行前缀（父进程与 workflow 都按它 grep）。
const LINE_PREFIX: &str = "BASELINE-003(10万音符)";

fn main() {
    let exit_code = run();
    std::process::exit(exit_code);
}

/// 报告一行（**直接写进程 stderr**，不经任何缓冲层）。
fn say(line: &str) {
    eprintln!("{line}");
}

/// 机器状态：load average（macOS: `sysctl -n vm.loadavg`，形如 `{ 2.31 2.10 1.98 }`）。
fn load_average() -> String {
    match std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        Ok(out) => format!("unknown (sysctl 退出码 {:?})", out.status.code()),
        Err(err) => format!("unknown ({err})"),
    }
}

/// 分位数（要求 `values` 已升序；`q ∈ [0,1]`）。取法 = 最近秩 `round((n-1)q)`，
fn percentile(values: &[f64], q: f64) -> f64 {
    values[((values.len() as f64 - 1.0) * q).round() as usize]
}

/// 选择 GPU 路径（闸 ①②③）。
fn select_gpu_path() -> Result<(), String> {
    // 闸 ②：环境变量是全局的，且会影响 `BackendSelector` 的字段默认值 ⇒ 先摘掉。
    // SAFETY: 本函数只在 `main()` 最开始调用（此时还没有别的线程读环境变量）。
    unsafe { std::env::remove_var("SLINT_BACKEND") };

    let requested_backend = "winit";
    let requested_renderer = "femtovg";
    slint::BackendSelector::new()
        .backend_name(requested_backend.to_string())
        .renderer_name(requested_renderer.to_string())
        .require_opengl()
        .select()
        .map_err(|err| {
            format!("必失败语义: {requested_backend}+{requested_renderer}+OpenGL 选不出来 => {err}")
        })?;

    let probe_window: Rc<dyn slint::platform::WindowAdapter> =
        slint::platform::software_renderer::MinimalSoftwareWindow::new(
            slint::platform::software_renderer::RepaintBufferType::NewBuffer,
        );
    let probe = Box::new(ProbePlatform {
        window: probe_window,
    });
    if slint::platform::set_platform(probe).is_ok() {
        return Err(
            "平台槽位探针异常: 选择 GPU 路径之后槽位仍是空的 —— 拒绝在错误的渲染路径上出数字"
                .to_string(),
        );
    }
    Ok(())
}

/// 只用来回答"这个线程的 Slint 平台槽位还空着吗"的探针平台。
struct ProbePlatform {
    window: Rc<dyn slint::platform::WindowAdapter>,
}

impl slint::platform::Platform for ProbePlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

/// `GraphicsAPI` 的可打印名字。
fn api_name(api: &slint::GraphicsAPI<'_>) -> Option<&'static str> {
    match api {
        slint::GraphicsAPI::NativeOpenGL { .. } => Some("NativeOpenGL"),
        slint::GraphicsAPI::WebGL { .. } => Some("WebGL"),
        _ => None,
    }
}

/// **正式口径**的采样器：绘制回调耗时（**不含呈现**）。
#[derive(Default)]
struct DrawProbe {
    /// 本次 `BeforeRendering` 的时刻；`AfterRendering` 时取出。
    started: Option<std::time::Instant>,
    /// 每次绘制回调的耗时（毫秒），按发生顺序。
    samples: Vec<f64>,
    /// 每次绘制回调发生时，滚动计数器已经推进到的帧号（用来证明采样覆盖整段滚动）。
    frame_at_draw: Vec<usize>,
    /// 运行期图元 API 见证。
    graphics_api: Option<&'static str>,
    /// 见过 `RenderingSetup`（图形上下文初始化完成）。
    setup_seen: bool,
    /// 配对失衡次数（`Before` 连发 / `After` 无 `Before` / 借不到）⇒ 采样不可信。
    unbalanced: usize,
}

impl DrawProbe {
    /// 记一次渲染状态通知（在渲染回调线程上调用）。
    fn observe(
        &mut self,
        state: slint::RenderingState,
        api: &slint::GraphicsAPI<'_>,
        frame: usize,
    ) {
        if self.graphics_api.is_none() {
            self.graphics_api = api_name(api);
        }
        match state {
            slint::RenderingState::RenderingSetup => self.setup_seen = true,
            slint::RenderingState::BeforeRendering => {
                if self.started.is_some() {
                    self.unbalanced += 1;
                }
                self.started = Some(std::time::Instant::now());
            }
            slint::RenderingState::AfterRendering => {
                if let Some(started) = self.started.take() {
                    self.samples.push(started.elapsed().as_secs_f64() * 1000.0);
                    self.frame_at_draw.push(frame);
                } else {
                    self.unbalanced += 1;
                }
            }
            _ => {}
        }
    }
}

fn run() -> i32 {
    say(&format!(
        "{LINE_PREFIX} (GPU档) 环境: 目标间隔={FRAME_INTERVAL_US}us 帧数={FRAMES} 正式门限=绘制回调 p99<={DRAW_BUDGET_MS}ms 墙钟帧间隔=仅环境记录 load_average={}",
        load_average()
    ));
    if let Err(reason) = select_gpu_path() {
        say(&format!(
            "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因={reason}"
        ));
        return 1;
    }

    say(&format!(
        "{LINE_PREFIX} (GPU档) 口径: 请求 backend_name=winit renderer_name=femtovg require_opengl=true 已接受=true 说明=选择期证据是\"显式选择成功\"+\"槽位探针\"; 运行期证据由 set_rendering_notifier 的 GraphicsAPI 给出(见读数行的 见证绘制API=), 因此不再需要\"无法回读运行期渲染器\"这句保留"
    ));

    let project = yeban_model::samples::project_with_notes(100_000);
    let project_view = match ViewState::from_project(&project) {
        Ok(view) => view,
        Err(err) => {
            say(&format!(
                "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=10 万音符工程无法投影: {err}"
            ));
            return 2;
        }
    };
    let scene = DemoScene::from_view(&project_view);
    let viewport_width = scene.viewport_width as f32;
    let note_count: usize = project
        .clip_pool
        .values()
        .filter_map(|entry| entry.content.notes())
        .map(std::collections::BTreeMap::len)
        .sum();

    let ui = match host::build_main_window(&project_view, &scene) {
        Ok(ui) => ui,
        Err(err) => {
            say(&format!(
                "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=主窗口构造失败: {err}"
            ));
            return 2;
        }
    };
    slint::ComponentHandle::window(&ui).set_size(slint::PhysicalSize::new(
        scene.viewport_width,
        scene.viewport_height,
    ));
    if let Err(err) = ui.show() {
        say(&format!(
            "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=show() 失败: {err}"
        ));
        return 2;
    }

    say(&format!(
        "{LINE_PREFIX} (GPU档) 场景: 音符={note_count} 尺寸={}x{} 帧数={FRAMES} 每帧滚动={:.3}px (1 屏/秒)",
        scene.viewport_width,
        scene.viewport_height,
        viewport_width / 120.0
    ));

    std::thread::spawn(|| {
        std::thread::sleep(WATCHDOG);
        say(&format!(
            "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=超时 看门狗={}s —— 事件循环没有在预算内跑完, 本档记失败(不出数字)",
            WATCHDOG.as_secs()
        ));
        std::process::exit(3);
    });

    let frame = Rc::new(Cell::new(0usize));
    let last_tick = Rc::new(Cell::new(std::time::Instant::now()));
    let intervals_ms = Rc::new(RefCell::new(Vec::<f64>::with_capacity(FRAMES)));
    let visible_seen = Rc::new(Cell::new(false));
    let warmup_ms = Rc::new(Cell::new(0.0_f64));
    let draw_probe = Rc::new(RefCell::new(DrawProbe::default()));

    let timer = slint::Timer::default();
    {
        let frame = Rc::clone(&frame);
        let last_tick = Rc::clone(&last_tick);
        let intervals_ms = Rc::clone(&intervals_ms);
        let visible_seen = Rc::clone(&visible_seen);
        let warmup_ms = Rc::clone(&warmup_ms);
        let draw_probe = Rc::clone(&draw_probe);
        let ui = ui.clone_strong();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_micros(FRAME_INTERVAL_US),
            move || {
                let Some(mut intervals) = intervals_ms.try_borrow_mut().ok() else {
                    say("BASELINE-003(GPU档) 内部错误: 帧回调重入 —— 本档记失败");
                    std::process::exit(2);
                };
                let index = frame.get();
                let since_last = last_tick.get().elapsed().as_secs_f64() * 1000.0;
                if index == 0 {
                    warmup_ms.set(since_last);
                } else {
                    intervals.push(since_last);
                }
                last_tick.set(std::time::Instant::now());

                if slint::ComponentHandle::window(&ui).is_visible() {
                    visible_seen.set(true);
                }

                let scroll_x = index as f32 * (viewport_width / 120.0);
                host::apply_view(&ui, &project_view, viewport_width, scroll_x);
                slint::ComponentHandle::window(&ui).request_redraw();
                frame.set(index + 1);

                if index + 1 < FRAMES {
                    return;
                }

                let mut samples = std::mem::take(&mut *intervals);
                if samples.len() != FRAMES - 1 {
                    say(&format!(
                        "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=帧区间数={} != {}",
                        samples.len(),
                        FRAMES - 1
                    ));
                    std::process::exit(2);
                }
                samples.sort_by(|a, b| a.partial_cmp(b).expect("无 NaN"));
                let min = samples[0];
                if min <= 0.0 {
                    say(&format!(
                        "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=帧区间最小值={min:.6}ms (回调在空转, 没有真的渲染)"
                    ));
                    std::process::exit(2);
                }

                let probe = draw_probe.borrow();
                let mut draw = probe.samples.clone();
                let draw_api = probe.graphics_api;
                let draw_setup_seen = probe.setup_seen;
                let draw_unbalanced = probe.unbalanced;
                let draw_first_frame = probe.frame_at_draw.first().copied();
                let draw_last_frame = probe.frame_at_draw.last().copied();
                drop(probe);
                let first_frame_text =
                    draw_first_frame.map_or_else(|| "none".to_string(), |value| value.to_string());
                let last_frame_text =
                    draw_last_frame.map_or_else(|| "none".to_string(), |value| value.to_string());
                let draw_warmup_ms = if draw.is_empty() {
                    None
                } else {
                    Some(draw.remove(0))
                };
                if draw_unbalanced > 0 {
                    say(&format!(
                        "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=绘制回调配对失衡={draw_unbalanced} (BeforeRendering/AfterRendering 不配对 ⇒ 采样不可信, 正式口径不出数字)"
                    ));
                    std::process::exit(2);
                }
                if draw.len() * 2 < FRAMES {
                    say(&format!(
                        "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=绘制回调数={} < {} (请求了 {FRAMES} 次重绘却只观测到这么少 ⇒ 采样没有覆盖整段滚动)",
                        draw.len(),
                        FRAMES / 2
                    ));
                    std::process::exit(2);
                }
                let last_frame_seen = draw_last_frame.unwrap_or(0);
                if last_frame_seen * 10 < FRAMES * 9 {
                    say(&format!(
                        "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=最后一次绘制回调落在第 {last_frame_seen} 帧 (< {FRAMES} 的 90%) ⇒ 采样没跟到滚动末尾"
                    ));
                    std::process::exit(2);
                }
                draw.sort_by(|a, b| a.partial_cmp(b).expect("无 NaN"));
                let over_2ms = draw
                    .iter()
                    .filter(|value| **value > DRAW_BUDGET_MS)
                    .count();
                say(&format!(
                    "{LINE_PREFIX} 路径=GPU(winit+FemtoVG/OpenGL) 结果=已测 帧数={FRAMES} 音符={note_count} 绘制回调(正式门限 p99<={DRAW_BUDGET_MS}ms, 不含呈现): n={} p50={:.3}ms p90={:.3}ms p99={:.3}ms max={:.3}ms 超2ms回调数={over_2ms}/{} 见证绘制API={} 见证RenderingSetup={} 见证配对失衡={draw_unbalanced} 见证首末绘制帧={first_frame_text}/{last_frame_text} 见证窗口已映射={} 见证字符数下限={note_count} load_average={}",
                    draw.len(),
                    percentile(&draw, 0.50),
                    percentile(&draw, 0.90),
                    percentile(&draw, 0.99),
                    draw[draw.len() - 1],
                    draw.len(),
                    draw_api.unwrap_or("(未观察到)"),
                    draw_setup_seen,
                    visible_seen.get(),
                    load_average()
                ));

                let mut histogram = [0usize; 5];
                let mut over_8_3 = 0usize;
                for sample in &samples {
                    let bucket = ((sample / (FRAME_INTERVAL_US as f64 / 1000.0)).floor() as usize)
                        .min(histogram.len() - 1);
                    histogram[bucket] += 1;
                    if *sample > 8.3 {
                        over_8_3 += 1;
                    }
                }
                say(&format!(
                    "{LINE_PREFIX} (GPU档) 环境(非门限): 墙钟帧间隔 n={} p50={:.3}ms p90={:.3}ms p99={:.3}ms max={:.3}ms min={:.3}ms 超8.3ms帧数={over_8_3}/{} load_average={}",
                    samples.len(),
                    percentile(&samples, 0.50),
                    percentile(&samples, 0.90),
                    percentile(&samples, 0.99),
                    samples[samples.len() - 1],
                    min,
                    samples.len(),
                    load_average()
                ));
                say(&format!(
                    "{LINE_PREFIX} (GPU档) 分布(桶上界=8.333ms 的整数倍): <=8.3ms={} 8.3-16.7ms={} 16.7-25.0ms={} 25.0-33.3ms={} >33.3ms={}",
                    histogram[0], histogram[1], histogram[2], histogram[3], histogram[4]
                ));
                let mut draw_histogram = [0usize; 5];
                for sample in &draw {
                    let bucket = ((sample / DRAW_BUDGET_MS).floor() as usize)
                        .min(draw_histogram.len() - 1);
                    draw_histogram[bucket] += 1;
                }
                say(&format!(
                    "{LINE_PREFIX} (GPU档) 绘制回调分布(桶上界=2ms 的整数倍): <=2ms={} 2-4ms={} 4-6ms={} 6-8ms={} >8ms={}",
                    draw_histogram[0],
                    draw_histogram[1],
                    draw_histogram[2],
                    draw_histogram[3],
                    draw_histogram[4]
                ));
                say(&format!(
                    "{LINE_PREFIX} (GPU档) 首帧(含 10 万音符投影 + 首次映射, 不属于稳态)={:.3}ms",
                    warmup_ms.get()
                ));
                say(&format!(
                    "{LINE_PREFIX} (GPU档) 首次绘制回调(含首次映射 + 字形/着色器首次上传, 不属于稳态)={}ms",
                    draw_warmup_ms.map_or_else(|| "none".to_string(), |value| format!("{value:.3}"))
                ));
                std::process::exit(0);
            },
        );
    }

    {
        let draw_probe = Rc::clone(&draw_probe);
        let frame_for_probe = Rc::clone(&frame);
        if let Err(err) = slint::ComponentHandle::window(&ui).set_rendering_notifier(
            move |state, graphics_api| {
                if let Ok(mut probe) = draw_probe.try_borrow_mut() {
                    probe.observe(state, graphics_api, frame_for_probe.get());
                }
            },
        ) {
            say(&format!(
                "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=绘制回调探针装不上 (set_rendering_notifier): {err} —— 正式口径不可观测, 本档不出数字"
            ));
            return 1;
        }
    }

    let _keep_timer_alive = &timer;
    match slint::ComponentHandle::run(&ui) {
        Ok(()) => {
            say(
                "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=事件循环在采满帧数前退出",
            );
            2
        }
        Err(err) => {
            say(&format!(
                "BASELINE-003(10万音符) 路径=GPU(winit+FemtoVG/OpenGL) 结果=失败 原因=事件循环异常: {err}"
            ));
            2
        }
    }
}
