//! Tier-1 软件光栅化截图 —— `[ARCH-SLINT-001]` / `[ROAD-M0-008]` / `[ROAD-M3-007]` / `[MUST-GATE-015]`。

use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{
    EventLoopProxy, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, Rgb8Pixel, SharedPixelBuffer};

use crate::image::{Rgb8Image, Size};
use crate::port::{KeyCode, Permission, PointerButton, PortError, UiTestPort};
use crate::tree::{ControlTree, TreeError};
use crate::{inspect, mask, png};

/// Tier-1 渲染 / 端口错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    /// 请求了零尺寸表面。
    EmptySurface {
        /// 出错的尺寸。
        size: Size,
    },
    /// 缩放比不是有限正数（逻辑尺寸 = 物理尺寸 / 缩放比，无从定义）。
    InvalidScaleFactor {
        /// 出错的缩放比（`f32::to_bits`；本枚举派生 `Eq`，不能直接存 `f32`）。
        scale_factor_bits: u32,
    },
    /// `set_platform` 失败（当前线程已经装过后端）。
    PlatformUnavailable {
        /// 上游错误消息。
        message: String,
    },
    /// 组件构造 / 显示失败。
    Component {
        /// 上游错误消息。
        message: String,
    },
    /// `draw_if_needed` 说"不需要重绘"，于是没有像素可断言。
    NotRendered {
        /// 排障提示。
        hint: &'static str,
    },
    /// `[MUST-GATE-015]`：Golden 图**不得全黑**。
    AllBlack {
        /// 出错的尺寸（尺寸合法但内容全黑 ⇒ 渲染管线或平台装配有问题）。
        size: Size,
    },
    /// 像素缓冲与图像模型不兼容。
    Surface {
        /// 底层错误消息。
        message: String,
    },
    /// 控件树构建失败。
    Tree(TreeError),
    /// PNG 编码 / 落盘失败。
    Artifact {
        /// 底层错误消息。
        message: String,
    },
}

impl core::fmt::Display for RenderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::EmptySurface { size } => {
                write!(f, "表面尺寸不得为零: {}x{}", size.width, size.height)
            }
            Self::InvalidScaleFactor { scale_factor_bits } => {
                write!(
                    f,
                    "缩放比必须是有限正数: {}",
                    f32::from_bits(*scale_factor_bits)
                )
            }
            Self::PlatformUnavailable { message } => {
                write!(f, "无法安装 Tier-1 平台 (每个线程只能装一次): {message}")
            }
            Self::Component { message } => write!(f, "Slint 组件构造/显示失败: {message}"),
            Self::NotRendered { hint } => write!(f, "本次没有发生重绘, 无像素可断言; {hint}"),
            Self::AllBlack { size } => write!(
                f,
                "[MUST-GATE-015] 违反: {}x{} 的截图全黑 —— 软件光栅化没有产出有效像素",
                size.width, size.height
            ),
            Self::Surface { message } => write!(f, "像素缓冲不兼容: {message}"),
            Self::Tree(err) => write!(f, "控件树构建失败: {err}"),
            Self::Artifact { message } => write!(f, "PNG 产出失败: {message}"),
        }
    }
}

impl core::error::Error for RenderError {}

impl From<TreeError> for RenderError {
    fn from(value: TreeError) -> Self {
        Self::Tree(value)
    }
}

/// 是否启用无头事件循环代理（缺省关闭）。
///
/// Slint 的 `set_platform` 把 `EventLoopProxy` 存进**进程级** `OnceCell`，
/// 一旦安装代理，第二个测试线程再装 Tier-1 平台就会报 `AlreadySet`。因此
/// 只有需要等待异步 UI 回调的单测试进程显式调用
/// [`enable_event_loop_proxy`]，其余 GUI 测试保持原行为。
static EVENT_LOOP_PROXY_ENABLED: AtomicBool = AtomicBool::new(false);

/// 打开无头事件循环代理；必须在创建 `LivePort` 之前调用（每进程一次）。
pub fn enable_event_loop_proxy() {
    EVENT_LOOP_PROXY_ENABLED.store(true, Ordering::SeqCst);
}

/// 无头事件循环代理：`slint::invoke_from_event_loop` / `upgrade_in_event_loop`
/// 投递的回调先入队，由测试线程调用 [`pump_event_loop`] 显式执行。
///
/// 没有它时，Tier-1 平台拿不到 `EventLoopProxy`，异步 worker 的 UI 收尾回调
/// （`upgrade_in_event_loop`）会被 Slint 直接判为 `NoEventLoopProvider` 丢弃。
#[derive(Default)]
struct Tier1EventLoopProxy;

static PENDING_EVENT_LOOP_CALLBACKS: Mutex<VecDeque<Box<dyn FnOnce() + Send>>> =
    Mutex::new(VecDeque::new());

impl EventLoopProxy for Tier1EventLoopProxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(
        &self,
        event: Box<dyn FnOnce() + Send>,
    ) -> Result<(), slint::EventLoopError> {
        PENDING_EVENT_LOOP_CALLBACKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(event);
        Ok(())
    }
}

/// 在测试线程上按入队顺序执行所有待投递的 Slint 事件循环回调，返回执行条数。
///
/// 对应真实应用中事件循环对 `invoke_from_event_loop` 的投递；测试里须在
/// 等待后台 worker 完成后调用，UI 收尾才会上屏。
pub fn pump_event_loop() -> usize {
    let mut ran = 0;
    loop {
        let next = PENDING_EVENT_LOOP_CALLBACKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front();
        match next {
            Some(callback) => {
                callback();
                ran += 1;
            }
            None => return ran,
        }
    }
}

/// 自研 `Platform`：把唯一的窗口适配器交给 [`MinimalSoftwareWindow`]。
struct Tier1Platform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for Tier1Platform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        if EVENT_LOOP_PROXY_ENABLED.load(Ordering::SeqCst) {
            Some(Box::new(Tier1EventLoopProxy))
        } else {
            None
        }
    }
}

/// 缺省系统缩放比：100%（96 DPI），**显式标注**，不靠上游缺省值猜测。
///
/// 手册断点都是逻辑 px；缺省 1.0 时逻辑尺寸与物理尺寸重合，截图停在
/// 100% 缩放的断点状态。高 DPI 口径须经
/// [`Tier1Window::install_with_scale`] / [`LivePort::new_with_scale`]
/// 显式传入缩放比（T-FIX-2019473）。
pub const DEFAULT_SCALE_FACTOR: f32 = 1.0;

/// 物理尺寸 → 逻辑尺寸的**唯一**换算：逻辑 = 物理 / 缩放比。
///
/// 1920 物理宽在 1.5 缩放下是 1280 逻辑宽，越过 1440 逻辑断点；
/// 旧 1:1 路径（缩放恒按 1.0）永远停在 1920 逻辑宽的断点状态。
#[must_use]
pub fn logical_size_for(physical: Size, scale_factor: f32) -> (f32, f32) {
    (
        physical.width as f32 / scale_factor,
        physical.height as f32 / scale_factor,
    )
}

fn check_scale_factor(scale_factor: f32) -> Result<(), RenderError> {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        Ok(())
    } else {
        Err(RenderError::InvalidScaleFactor {
            scale_factor_bits: scale_factor.to_bits(),
        })
    }
}

/// 已经装好的 Tier-1 软件窗口。
#[derive(Clone)]
pub struct Tier1Window {
    window: Rc<MinimalSoftwareWindow>,
    /// 已经真的光栅化过的帧数（**探针**，不参与任何渲染决策）。
    renders: Rc<Cell<usize>>,
    /// 系统缩放比（逻辑 px × 缩放比 = 物理像素）；缺省
    /// [`DEFAULT_SCALE_FACTOR`]，安装时显式设定并送达 Slint 窗口。
    scale_factor: Rc<Cell<f32>>,
}

impl Tier1Window {
    /// 安装 Tier-1 平台并创建一个 `size` 大小的软件窗口（缩放比缺省
    /// [`DEFAULT_SCALE_FACTOR`]，即 100%）。
    pub fn install(size: Size) -> Result<Self, RenderError> {
        Self::install_with_scale(size, DEFAULT_SCALE_FACTOR)
    }

    /// 同 [`Tier1Window::install`]，但显式给出系统缩放比：`size` 是
    /// **物理像素**帧，逻辑尺寸按 [`logical_size_for`] 换算
    /// （逻辑 = 物理 / 缩放比），断点状态随之与真实高 DPI 屏幕一致。
    pub fn install_with_scale(size: Size, scale_factor: f32) -> Result<Self, RenderError> {
        if size.is_empty() {
            return Err(RenderError::EmptySurface { size });
        }
        check_scale_factor(scale_factor)?;
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        // 先送缩放、再设物理尺寸：适配器的 set_size 用当前缩放比把物理
        // 尺寸换算成逻辑尺寸发 Resized，顺序反了逻辑尺寸会停在 1:1。
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        window.set_size(PhysicalSize::new(size.width, size.height));
        let platform = Tier1Platform {
            window: window.clone(),
        };
        slint::platform::set_platform(Box::new(platform)).map_err(|err| {
            RenderError::PlatformUnavailable {
                message: err.to_string(),
            }
        })?;
        Ok(Self {
            window,
            renders: Rc::new(Cell::new(0)),
            scale_factor: Rc::new(Cell::new(scale_factor)),
        })
    }

    /// 当前窗口尺寸（物理像素）。
    #[must_use]
    pub fn size(&self) -> Size {
        let size = self.window.size();
        Size::new(size.width, size.height)
    }

    /// 当前系统缩放比（安装时设定；缺省 [`DEFAULT_SCALE_FACTOR`]）。
    #[must_use]
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor.get()
    }

    /// 当前窗口逻辑尺寸（逻辑 px，断点判定口径）。
    #[must_use]
    pub fn logical_size(&self) -> (f32, f32) {
        logical_size_for(self.size(), self.scale_factor())
    }

    /// 更改系统缩放比（模拟窗口跨屏 / 系统缩放变化）：物理帧不变，
    /// 逻辑尺寸按新缩放比重算并送达 Slint 窗口。
    pub fn set_scale_factor(&self, scale_factor: f32) -> Result<(), RenderError> {
        check_scale_factor(scale_factor)?;
        let physical = self.size();
        self.window
            .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        self.scale_factor.set(scale_factor);
        // 重发物理尺寸，让适配器按新缩放比换算逻辑尺寸发 Resized。
        self.window
            .set_size(PhysicalSize::new(physical.width, physical.height));
        Ok(())
    }

    /// 调整窗口尺寸。组件创建之后再调一次可以确保根元素的布局拿到最终尺寸。
    pub fn resize(&self, size: Size) -> Result<(), RenderError> {
        if size.is_empty() {
            return Err(RenderError::EmptySurface { size });
        }
        self.window
            .set_size(PhysicalSize::new(size.width, size.height));
        Ok(())
    }

    /// 强制本次 `draw_if_needed` 会重绘（`NewBuffer` 语义下等价于"全量重绘"）。
    pub fn request_redraw(&self) {
        self.window.request_redraw();
    }

    /// 已经真的光栅化过的帧数（**探针**；见 [`Tier1Window::renders`] 字段的文档）。
    #[must_use]
    pub fn rendered_frames(&self) -> usize {
        self.renders.get()
    }

    /// 渲染当前窗口到内存缓冲，返回零 Slint 依赖的图像。
    pub fn capture(&self) -> Result<Rgb8Image, RenderError> {
        let requested = self.size();
        if requested.is_empty() {
            return Err(RenderError::EmptySurface { size: requested });
        }
        let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(requested.width, requested.height);
        let stride = buffer.width() as usize;
        let mut drew = false;
        let renders = Rc::clone(&self.renders);
        self.request_redraw();
        let redrawn = self.window.draw_if_needed(|renderer| {
            renderer.render(buffer.make_mut_slice(), stride);
            renders.set(renders.get() + 1);
            drew = true;
        });
        if !redrawn || !drew {
            return Err(RenderError::NotRendered {
                hint: "先 ui.show() 再 capture(); 并确认窗口尺寸非零",
            });
        }
        let size = Size::new(buffer.width(), buffer.height());
        Rgb8Image::from_raw(size, buffer.as_bytes().to_vec()).map_err(|err| RenderError::Surface {
            message: err.to_string(),
        })
    }

    /// 直接向窗口分发一个 Slint 窗口事件（`[UI-TEST-002]` 的底层动作）。
    pub fn dispatch(&self, event: WindowEvent) {
        self.window.dispatch_event(event);
    }

    /// 指针按下（窗口逻辑坐标）。
    pub fn pointer_down(&self, position: LogicalPosition, button: PointerEventButton) {
        self.dispatch(WindowEvent::PointerPressed { position, button });
    }

    /// 指针移动（窗口逻辑坐标）。
    pub fn pointer_move(&self, position: LogicalPosition) {
        self.dispatch(WindowEvent::PointerMoved { position });
    }

    /// 指针释放（窗口逻辑坐标）。
    pub fn pointer_up(&self, position: LogicalPosition, button: PointerEventButton) {
        self.dispatch(WindowEvent::PointerReleased { position, button });
    }

    /// 指针**取消**（`PointerEventKind.cancel` 的底层事件）。
    pub fn pointer_cancel(&self) {
        self.dispatch(WindowEvent::PointerExited);
    }

    /// 键盘按下。
    pub fn key_press(&self, key: Key) {
        self.dispatch(WindowEvent::KeyPressed { text: key.into() });
    }

    /// 键盘释放。
    pub fn key_release(&self, key: Key) {
        self.dispatch(WindowEvent::KeyReleased { text: key.into() });
    }

    /// 输入一个字符（`KeyCode::Character`）。
    pub fn type_char(&self, ch: char) {
        self.dispatch(WindowEvent::KeyPressed {
            text: ch.to_string().into(),
        });
    }
}

/// `[MUST-GATE-015]` 的证据：由**像素**推出的一组可记录数字。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GoldenEvidence {
    /// 图像尺寸（必须非零）。
    pub size: Size,
    /// 非黑像素数（必须 > 0）。
    pub non_black_pixels: u64,
    /// 不同颜色数（> 1 说明不是一个纯色块）。
    pub distinct_colors: usize,
    /// PNG 编码后的字节数。
    pub png_bytes: usize,
    /// PNG 字节的 FNV-1a 64 指纹（决定性编码 ⇒ 可当稳定标识用；**不是**密码学摘要）。
    pub fingerprint: u64,
}

impl GoldenEvidence {
    /// 一行人类可读摘要（测试里 `eprintln!` 出来就是证据）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "Tier-1 Golden: {}x{} ({} px), 非黑 {} ({}%), 颜色 {} 种, PNG {} 字节, 指纹 {:016x}",
            self.size.width,
            self.size.height,
            self.size.pixel_count(),
            self.non_black_pixels,
            (self.non_black_pixels as f64 * 100.0 / self.size.pixel_count() as f64 * 10.0).round()
                / 10.0,
            self.distinct_colors,
            self.png_bytes,
            self.fingerprint
        )
    }
}

/// 断言 `[MUST-GATE-015]` 的两条门槛并返回证据：**尺寸非零** + **非全黑**。
pub fn golden_evidence(image: &Rgb8Image) -> Result<GoldenEvidence, RenderError> {
    let size = image.size();
    if size.is_empty() {
        return Err(RenderError::EmptySurface { size });
    }
    if image.is_all_black() {
        return Err(RenderError::AllBlack { size });
    }
    let bytes = png::encode_rgb8_limited(image, png::REPO_MAX_FILE_BYTES).map_err(|err| {
        RenderError::Artifact {
            message: err.to_string(),
        }
    })?;
    Ok(GoldenEvidence {
        size,
        non_black_pixels: image.non_black_pixels(),
        distinct_colors: image.distinct_color_count(),
        png_bytes: bytes.len(),
        fingerprint: fnv1a64(&bytes),
    })
}

/// 把一行诊断写进**进程级 stderr**（绕过 `cargo test` 对 `eprintln!` 的捕获）。
pub fn report_line(line: &str) {
    eprintln!("{line}");
    if let Ok(mut fd) = std::fs::File::create("/dev/stderr") {
        use std::io::Write as _;
        let _ = fd.write_all(line.as_bytes());
        let _ = fd.write_all(b"\n");
    }
}

/// 把一行证据写进进程级 stderr（理由见 [`report_line`]）。
pub fn report_evidence(evidence: &GoldenEvidence) {
    report_line(&evidence.summary());
}

/// 把一条"能力不可用"的诊断写进进程级 stderr（同 [`report_evidence`] 的理由）。
pub fn report_capability(detail: &str) {
    report_line(&format!("RUNTIME-TREE-CAPABILITY: {detail}"));
}

/// FNV-1a 64 位指纹（零依赖、逐位确定）。用于给 Golden 一个稳定的短标识，**不是**安全摘要。
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 截图落盘的目录：`<repo>/target/ui-test-port/`。
#[must_use]
pub fn artifact_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-test-port")
}

/// 把截图写成 PNG 落到 [`artifact_dir`]，返回落盘路径。
pub fn write_artifact(name: &str, image: &Rgb8Image) -> Result<PathBuf, RenderError> {
    let bytes = png::encode_rgb8_limited(image, png::REPO_MAX_FILE_BYTES).map_err(|err| {
        RenderError::Artifact {
            message: err.to_string(),
        }
    })?;
    let dir = artifact_dir();
    std::fs::create_dir_all(&dir).map_err(|err| RenderError::Artifact {
        message: format!("{}: {err}", dir.display()),
    })?;
    let path = dir.join(format!("{name}.png"));
    std::fs::write(&path, bytes).map_err(|err| RenderError::Artifact {
        message: format!("{}: {err}", path.display()),
    })?;
    Ok(path)
}

/// 端口 + 活窗口：同一个实例同时给出**控件树**（含真实几何）与**像素**。
pub struct LivePort<T: ComponentHandle> {
    ui: T,
    window: Tier1Window,
    permission: Permission,
    tree: ControlTree,
    /// 最近一次指针位置。`[UI-TEST-002]` 的 `dispatch_pointer_up(button)` **没有**坐标参数，
    pointer: LogicalPosition,
}

impl<T: ComponentHandle> LivePort<T> {
    /// 装平台 → 建组件 → `show()` → 按需注入静态注册表的动态标记 → 抓运行时控件树。
    /// 缩放比缺省 [`DEFAULT_SCALE_FACTOR`]（100%）。
    pub fn new(
        size: Size,
        permission: Permission,
        registry: Option<&ControlTree>,
        build: impl FnOnce() -> Result<T, slint::PlatformError>,
    ) -> Result<Self, RenderError> {
        Self::new_with_scale(size, DEFAULT_SCALE_FACTOR, permission, registry, build)
    }

    /// 同 [`LivePort::new`]，但显式给出系统缩放比：`size` 是物理像素帧，
    /// 逻辑尺寸 = 物理 / 缩放比（见 [`Tier1Window::install_with_scale`]）。
    pub fn new_with_scale(
        size: Size,
        scale_factor: f32,
        permission: Permission,
        registry: Option<&ControlTree>,
        build: impl FnOnce() -> Result<T, slint::PlatformError>,
    ) -> Result<Self, RenderError> {
        let window = Tier1Window::install_with_scale(size, scale_factor)?;
        let ui = build().map_err(|err| RenderError::Component {
            message: err.to_string(),
        })?;
        ui.show().map_err(|err| RenderError::Component {
            message: err.to_string(),
        })?;
        window.resize(size)?;
        let tree = inspect::tree_from_element_root(&ui, registry)?;
        Ok(Self {
            ui,
            window,
            permission,
            tree,
            pointer: LogicalPosition::new(0.0, 0.0),
        })
    }

    /// 窗口（截图 / 直接分发事件用）。
    #[must_use]
    pub fn window(&self) -> &Tier1Window {
        &self.window
    }

    /// 组件实例（断言生成组件上的属性用）。
    #[must_use]
    pub fn ui(&self) -> &T {
        &self.ui
    }

    /// 重新抓一次控件树（UI 状态变了之后调用；几何会更新）。
    pub fn refresh_tree(
        &mut self,
        registry: Option<&ControlTree>,
    ) -> Result<&ControlTree, RenderError> {
        self.tree = inspect::tree_from_element_root(&self.ui, registry)?;
        Ok(&self.tree)
    }
}

/// `KeyCode` → Slint `Key`（字符与 chord 没有单一键码，返回值 `None`）。
fn slint_key(key: KeyCode) -> Option<Key> {
    match key {
        KeyCode::Tab => Some(Key::Tab),
        KeyCode::Escape => Some(Key::Escape),
        KeyCode::Return => Some(Key::Return),
        KeyCode::Space => Some(Key::Space),
        KeyCode::Backspace => Some(Key::Backspace),
        KeyCode::Shift => Some(Key::Shift),
        KeyCode::Control => Some(Key::Control),
        KeyCode::Alt => Some(Key::Alt),
        KeyCode::Meta => Some(Key::Meta),
        KeyCode::F2 => Some(Key::F2),
        KeyCode::F10 => Some(Key::F10),
        KeyCode::Delete => Some(Key::Delete),
        KeyCode::ArrowLeft => Some(Key::LeftArrow),
        KeyCode::ArrowRight => Some(Key::RightArrow),
        KeyCode::ArrowUp => Some(Key::UpArrow),
        KeyCode::ArrowDown => Some(Key::DownArrow),
        KeyCode::Character(_) | KeyCode::ShiftEnter | KeyCode::ShiftF10 => None,
    }
}

impl<T: ComponentHandle> UiTestPort for LivePort<T> {
    fn permission(&self) -> Permission {
        self.permission
    }

    fn tree(&self) -> &ControlTree {
        &self.tree
    }

    fn capture_png(&self) -> Result<Vec<u8>, PortError> {
        let image = self.window.capture().map_err(|err| PortError::Capture {
            message: err.to_string(),
        })?;
        golden_evidence(&image).map_err(|err| PortError::Capture {
            message: err.to_string(),
        })?;
        png::encode_rgb8_limited(&image, png::REPO_MAX_FILE_BYTES).map_err(|err| {
            PortError::Capture {
                message: err.to_string(),
            }
        })
    }

    fn read_property(&self, element_id: &str, name: &str) -> Result<String, PortError> {
        if !self.tree.contains(element_id) {
            return Err(PortError::UnknownElement {
                id: element_id.to_owned(),
            });
        }
        let handle = inspect::find_by_accessible_id(&self.ui, element_id).ok_or_else(|| {
            PortError::UnknownElement {
                id: element_id.to_owned(),
            }
        })?;
        inspect::property_of(&handle, name).ok_or_else(|| {
            let message = if inspect::is_optional_property(name) {
                format!(
                    "元素 `{element_id}` 没有声明 `accessible-{name}`（该属性是可选的: \
                     缺席时 `ui/node` / `ui/tree` 的 `{name}` 字段是 null）"
                )
            } else {
                format!("不支持的属性名 `{name}` (见 inspect::property_of 的清单)")
            };
            PortError::Rejected { message }
        })
    }

    fn dispatch_pointer_down_impl(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
        button: PointerButton,
    ) -> Result<(), PortError> {
        let node = self
            .tree
            .find_by_id(element_id)
            .ok_or_else(|| PortError::UnknownElement {
                id: element_id.to_owned(),
            })?;
        let bounds = node.bounds.ok_or_else(|| PortError::MissingGeometry {
            id: element_id.to_owned(),
        })?;
        let position = LogicalPosition::new(
            bounds.x as f32 + x_offset as f32,
            bounds.y as f32 + y_offset as f32,
        );
        self.pointer = position;
        self.window.pointer_down(position, slint_button(button));
        Ok(())
    }

    fn dispatch_pointer_move_impl(&mut self, x: f64, y: f64) -> Result<(), PortError> {
        let position = LogicalPosition::new(x as f32, y as f32);
        self.pointer = position;
        self.window.pointer_move(position);
        Ok(())
    }

    fn dispatch_pointer_up_impl(&mut self, button: PointerButton) -> Result<(), PortError> {
        let position = self.pointer;
        self.window.pointer_up(position, slint_button(button));
        Ok(())
    }

    fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError> {
        self.window.pointer_cancel();
        Ok(())
    }

    fn dispatch_wheel_impl(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), PortError> {
        let position = LogicalPosition::new(x as f32, y as f32);
        self.window.dispatch(WindowEvent::PointerScrolled {
            position,
            delta_x: delta_x as f32,
            delta_y: delta_y as f32,
        });
        Ok(())
    }

    fn dispatch_key_press_impl(&mut self, key: KeyCode) -> Result<(), PortError> {
        match key {
            KeyCode::Character(ch) => self.window.type_char(ch),
            KeyCode::ShiftEnter => {
                self.window.key_press(Key::Shift);
                self.window.key_press(Key::Return);
                self.window.key_release(Key::Shift);
            }
            KeyCode::ShiftF10 => {
                self.window.key_press(Key::Shift);
                self.window.key_press(Key::F10);
                self.window.key_release(Key::Shift);
            }
            other => {
                let key = slint_key(other).ok_or_else(|| PortError::UnknownKey {
                    key: other.as_str(),
                })?;
                self.window.key_press(key);
            }
        }
        Ok(())
    }

    fn dispatch_key_release_impl(&mut self, key: KeyCode) -> Result<(), PortError> {
        let key = slint_key(key).ok_or_else(|| PortError::Rejected {
            message: format!(
                "这个键没有可释放的键码（`KeyCode::{key:?}` 的按下走字符/组合路径，\
                 或它根本不是可映射的键；见 `UiTestPort::dispatch_key_release_impl`）"
            ),
        })?;
        self.window.key_release(key);
        Ok(())
    }

    /// 文本输入：`text` 里的字符逐个走窗口的 `type_char` —— 上游一次只接受一个
    fn type_char_impl(&mut self, text: &str) -> Result<(), PortError> {
        for ch in text.chars() {
            self.window.type_char(ch);
        }
        Ok(())
    }

    fn switch_main_view_impl(&mut self, _view: &str) -> Result<(), PortError> {
        Err(PortError::Rejected {
            message: "主视图切换需要 yeban-app 的模型绑定 (本线只定义接口与权限判定, \
                      不依赖 yeban-model, 见 docs/ledger/ui-test-port-notes.md 的 needs)"
                .to_owned(),
        })
    }

    fn force_save_impl(&mut self) -> Result<(), PortError> {
        Err(PortError::Rejected {
            message: "强制保存需要工程存储层 (.yeban 容器), 不属于 yeban-ui-test-port 的依赖方向"
                .to_owned(),
        })
    }

    fn reload_engine_impl(&mut self) -> Result<(), PortError> {
        Err(PortError::Rejected {
            message: "引擎重载需要 yeban-engine 句柄; 本线只定义接口与权限判定".to_owned(),
        })
    }
}

fn slint_button(button: PointerButton) -> PointerEventButton {
    match button {
        PointerButton::Left => PointerEventButton::Left,
        PointerButton::Middle => PointerEventButton::Middle,
        PointerButton::Right => PointerEventButton::Right,
        PointerButton::Other => PointerEventButton::Other,
    }
}

/// 遮罩 + SSIM 的便捷入口：把运行时树里的动态区遮掉再比对。
pub fn compare_with_dynamic_masking(
    left: &Rgb8Image,
    right: &Rgb8Image,
    tree: &ControlTree,
) -> Result<crate::ssim::Verdict, RenderError> {
    let rects = mask::mask_rects_from_tree(tree)?;
    let masked_left = mask::masked(left, &rects);
    let masked_right = mask::masked(right, &rects);
    crate::ssim::compare(&masked_left, &masked_right).map_err(|err| RenderError::Surface {
        message: err.to_string(),
    })
}
