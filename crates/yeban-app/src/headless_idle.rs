//! `--headless-idle` —— **真的**构造 Slint 控件树，然后空闲 N 秒（`BASELINE-002` 的取样形态）。

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::platform::software_renderer::{
    LineBufferProvider, MinimalSoftwareWindow, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};

use crate::cli::{
    self, CliError, HEADLESS_IDLE_BOUNDARY, HEADLESS_IDLE_HANDSHAKE, IdleReport, IdleWitness,
    Options,
};
use crate::elements::ElementRegistry;
use crate::host;
use crate::scene::DemoScene;

/// 空闲循环的一拍（毫秒）。
const IDLE_TICK_MS: u64 = 10;

/// 把窗口适配器交给同一个 [`MinimalSoftwareWindow`] 的平台实现。
struct IdlePlatform {
    /// 唯一那个软件窗口。
    window: Rc<MinimalSoftwareWindow>,
    /// `create_window_adapter` 被调用的次数（见证：应当恰好 1）。
    windows_created: Rc<Cell<usize>>,
}

impl Platform for IdlePlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        self.windows_created.set(self.windows_created.get() + 1);
        Ok(self.window.clone())
    }
}

/// 逐行光栅化的见证收集器：**只**保留一行像素，永不分配整帧缓冲。
struct LineWitness {
    /// 当前行的工作缓冲（长度 = 窗口宽度）。
    line: Vec<Rgb8Pixel>,
    /// 上一条被渲染的行号（用来数**不同的**行，而不是数回调次数）。
    last_line: Option<usize>,
    /// 被渲染过的不同行数。
    lines: u64,
    /// 非黑（RGB 非全零）像素数。
    non_black: u64,
    /// 出现过的不同颜色数。
    colors: BTreeSet<u32>,
}

impl LineWitness {
    /// 造一个宽度为 `width` 的单行见证器。
    fn new(width: usize) -> Self {
        Self {
            line: vec![Rgb8Pixel::new(0, 0, 0); width],
            last_line: None,
            lines: 0,
            non_black: 0,
            colors: BTreeSet::new(),
        }
    }

    /// 记下一行（`range` 之内）已经被渲染的像素。
    fn observe(&mut self, line_index: usize, range: std::ops::Range<usize>) {
        if self.last_line != Some(line_index) {
            self.lines += 1;
            self.last_line = Some(line_index);
        }
        let mut non_black = 0u64;
        for pixel in &self.line[range] {
            let packed =
                (u32::from(pixel.r) << 16) | (u32::from(pixel.g) << 8) | u32::from(pixel.b);
            if packed != 0 {
                non_black += 1;
            }
            self.colors.insert(packed);
        }
        self.non_black += non_black;
    }
}

impl LineBufferProvider for &mut LineWitness {
    type TargetPixel = Rgb8Pixel;

    fn process_line(
        &mut self,
        line: usize,
        range: std::ops::Range<usize>,
        render_fn: impl FnOnce(&mut [Rgb8Pixel]),
    ) {
        if self.line.len() < range.end {
            self.line.resize(range.end, Rgb8Pixel::new(0, 0, 0));
        }
        render_fn(&mut self.line[range.clone()]);
        self.observe(line, range);
    }
}

/// 跑一次 `--headless-idle`：构造真控件树 → 光栅化一帧 → 空闲 N 秒 → 返回该打印的行。
pub fn run(options: &Options) -> Result<Vec<String>, CliError> {
    let seconds = options.idle_seconds.ok_or_else(|| CliError::Ui {
        detail: "内部错误: --headless-idle 缺 --idle-seconds —— parse 已保证成对, \
                 这条只可能来自手工构造的 Options"
            .to_owned(),
    })?;

    let loaded = cli::load_project(options)?;
    let view = cli::project_view(&loaded.archive.project)?;
    let scene = DemoScene::from_view(&view);
    let width = scene.viewport_width.max(1);
    let height = scene.viewport_height.max(1);

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(width, height));
    let windows_created = Rc::new(Cell::new(0usize));
    slint::platform::set_platform(Box::new(IdlePlatform {
        window: window.clone(),
        windows_created: Rc::clone(&windows_created),
    }))
    .map_err(|error| CliError::Ui {
        detail: format!("无法安装无头软件平台 (每个线程只能装一次): {error}"),
    })?;

    // T-FIX-2016014：与 GUI 同口径，建窗前先选词表/定当前语言。
    let startup_lang = crate::settings::resolve_startup_language(
        options.lang_given.then_some(options.lang),
        crate::settings::load().language,
        crate::settings::detect_system_language(),
    );
    host::prepare_startup_language(startup_lang);
    let ui = host::build_main_window(&view, &scene).map_err(|error| CliError::Ui {
        detail: format!("无法创建主窗口 ({error})"),
    })?;
    host::apply_theme(&ui, options.theme);
    host::apply_language(&ui, startup_lang);
    host::apply_texture(&ui, options.texture);
    host::apply_platform_labels(&ui);
    ui.show().map_err(|error| CliError::Ui {
        detail: format!("主窗口 show 失败: {error}"),
    })?;
    window.set_size(PhysicalSize::new(width, height));

    let mut witness_line = LineWitness::new(width as usize);
    window.request_redraw();
    let rendered = window.draw_if_needed(|renderer| {
        renderer.render_by_line(&mut witness_line);
    });

    let witness = IdleWitness {
        windows_created: windows_created.get(),
        width,
        height,
        rendered,
        lines: witness_line.lines,
        non_black_pixels: witness_line.non_black,
        distinct_colors: witness_line.colors.len(),
        elements: ElementRegistry::from_view(&view).len(),
    };

    let started = Instant::now();
    let target = Duration::from_secs(u64::from(seconds));
    let mut ticks = 0u64;
    while started.elapsed() < target {
        std::thread::sleep(Duration::from_millis(IDLE_TICK_MS));
        ticks += 1;
    }
    let report = IdleReport {
        seconds,
        elapsed_ms: started.elapsed().as_millis(),
        ticks,
    };

    let live = ui.window().size();
    if live.width != width || live.height != height {
        return Err(CliError::Ui {
            detail: format!(
                "空闲之后活窗口尺寸变了: 请求 {width}x{height}, 实测 {}x{} —— \
                 控件树已不完整, 这个读数不能用作基线",
                live.width, live.height
            ),
        });
    }

    let mut lines = Vec::new();
    lines.push(HEADLESS_IDLE_HANDSHAKE.to_owned());
    lines.extend(cli::project_report(&loaded));
    lines.extend(cli::view_report(&view));
    lines.push(cli::idle_witness_line(&witness));
    lines.push(cli::idle_report_line(&report));
    lines.push(HEADLESS_IDLE_BOUNDARY.to_owned());
    Ok(lines)
}
