//! 执行面：JSON-RPC 方法**真正落到哪里**。

use serde_json::{Map, Value};
use yeban_ui_test_port::image::Rgb8Image;
use yeban_ui_test_port::png::{self, REPO_MAX_FILE_BYTES};
use yeban_ui_test_port::port::{PortError, UiTestPort};

use crate::ime::ImeState;

/// 单帧截图的像素证据（`[MUST-GATE-015]`：尺寸非零且非全黑）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShotEvidence {
    /// 宽（像素）。
    pub width: u32,
    /// 高（像素）。
    pub height: u32,
    /// 非黑像素数。
    pub non_black_pixels: u64,
    /// 不同颜色数。
    pub distinct_colors: usize,
    /// 编码后的 PNG 字节数。
    pub png_bytes: usize,
    /// PNG 字节的 FNV-1a 64 指纹（与 `yeban_ui_test_port::render::fnv1a64` **同算法**）：
    pub fingerprint: u64,
}

impl ShotEvidence {
    /// 由图像 + 已编码的 PNG 字节构造，并执行 `[MUST-GATE-015]` 的两条门槛。
    pub fn new(image: &Rgb8Image, png_bytes: &[u8]) -> Result<Self, PortError> {
        let size = image.size();
        if size.is_empty() {
            return Err(PortError::Capture {
                message: "Tier-1 帧缓冲尺寸为零: [MUST-GATE-015] 要求尺寸非零".to_owned(),
            });
        }
        if image.is_all_black() {
            return Err(PortError::Capture {
                message: "整帧全黑: [MUST-GATE-015] 要求非全黑 (渲染了但一个像素都没画)".to_owned(),
            });
        }
        Ok(Self {
            width: size.width,
            height: size.height,
            non_black_pixels: image.non_black_pixels(),
            distinct_colors: image.distinct_color_count(),
            png_bytes: png_bytes.len(),
            fingerprint: fnv1a64(png_bytes),
        })
    }
}

/// FNV-1a 64 位指纹（零依赖、逐位确定），与 `yeban_ui_test_port::render::fnv1a64` 同算法。
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 执行面：`yeban-ui-test-port` 的进程内调用面 + Tier-1 像素访问。
pub trait UiSurface: UiTestPort {
    /// 执行面的稳定标识（进响应与日志，**不要**放令牌或路径）。
    fn surface_name(&self) -> &'static str;

    /// 抓 Tier-1 帧缓冲的 RGB8 像素。
    fn capture_image(&self) -> Result<Rgb8Image, PortError>;

    /// 把执行面持有的**运行时树缓存**刷到"当下"。读运行时树的 `ui/*` 方法在返回前都调它。
    fn refresh_runtime_tree(&mut self) -> Result<(), PortError> {
        Ok(())
    }

    /// 取走**上一个管理动作**的结构化回执（`ui/switch_main_view` / `ui/force_save` /
    fn take_admin_report(&mut self) -> Option<AdminReport> {
        None
    }

    /// `[UI-A11Y-002]` 的 **IME 合成态读数**（`is_composing`）。默认 `None` = 这个执行面
    fn ime_state(&self) -> Option<ImeState> {
        None
    }

    /// `dryRun=true` 时"**将要发生什么**"的只读影响预览（ADR-0001 **D48**）。
    fn preview_effect(
        &self,
        method: &str,
        arguments: &PreviewArguments,
    ) -> Result<Option<PreviewEffect>, PortError> {
        let _ = (method, arguments);
        Ok(None)
    }
}

/// `dryRun` 预览的**只读实参视图**（`name` → 归一化后的值）。
#[derive(Debug, Clone, Default)]
pub struct PreviewArguments {
    entries: Vec<(String, Value)>,
}

impl PreviewArguments {
    /// 由归一化后的实参构造（**唯一**的构造点，在服务层）。
    #[must_use]
    pub fn from_arguments(arguments: &Map<String, Value>) -> Self {
        Self {
            entries: arguments
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        }
    }

    /// 取一个字符串实参。
    #[must_use]
    pub fn text(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.as_str())
    }

    /// 取一个数值实参。
    #[must_use]
    pub fn number(&self, name: &str) -> Option<f64> {
        self.entries
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.as_f64())
    }

    /// 取一个布尔实参。
    #[must_use]
    pub fn is_true(&self, name: &str) -> Option<bool> {
        self.entries
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, value)| value.as_bool())
    }

    /// 实参个数（判据用）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有实参。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// `dryRun` 的**只读影响预览**：有序字段表。
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewEffect {
    /// 有序字段。
    pub fields: Vec<(&'static str, ReportValue)>,
}

impl PreviewEffect {
    /// 组装。
    #[must_use]
    pub fn new(fields: Vec<(&'static str, ReportValue)>) -> Self {
        Self { fields }
    }

    /// 线格式（唯一转换点）：`{"<field>": …}`。
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut root = Map::new();
        for (name, value) in &self.fields {
            root.insert((*name).to_owned(), value.to_json());
        }
        Value::Object(root)
    }
}

/// 管理动作回执里的一个值。
#[derive(Debug, Clone, PartialEq)]
pub enum ReportValue {
    /// 布尔。
    Bool(bool),
    /// 有符号整数。
    Int(i64),
    /// 非负计数（`u64`）。
    Uint(u64),
    /// 浮点（例如 dBFS / 版本）。
    Float(f64),
    /// 文本（路径之外的一切短标识：视图名 / 容器布局名）。
    Text(String),
}

impl ReportValue {
    /// 线格式（唯一转换点）。
    #[must_use]
    pub fn to_json(&self) -> Value {
        match self {
            Self::Bool(value) => Value::from(*value),
            Self::Int(value) => Value::from(*value),
            Self::Uint(value) => Value::from(*value),
            Self::Float(value) => Value::from(*value),
            Self::Text(value) => Value::from(value.as_str()),
        }
    }
}

impl From<bool> for ReportValue {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for ReportValue {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<u64> for ReportValue {
    fn from(value: u64) -> Self {
        Self::Uint(value)
    }
}

impl From<usize> for ReportValue {
    fn from(value: usize) -> Self {
        Self::Uint(value as u64)
    }
}

impl From<f64> for ReportValue {
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<&str> for ReportValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for ReportValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// 一个管理动作的**结构化回执**（谁做的、报的是什么）。
#[derive(Debug, Clone, PartialEq)]
pub struct AdminReport {
    /// 真的跑过的那个动作（`"switch_main_view"` / `"force_save"` / `"reload_engine"`）。
    pub operation: &'static str,
    /// 有序字段。
    pub fields: Vec<(&'static str, ReportValue)>,
}

impl AdminReport {
    /// 组装。
    #[must_use]
    pub fn new(operation: &'static str, fields: Vec<(&'static str, ReportValue)>) -> Self {
        Self { operation, fields }
    }

    /// 线格式：`{"operation": …, <field>: …}`。
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut root = Map::new();
        root.insert("operation".to_owned(), Value::from(self.operation));
        for (name, value) in &self.fields {
            root.insert((*name).to_owned(), value.to_json());
        }
        Value::Object(root)
    }
}

/// 把一张（可能已遮罩的）图编码成 PNG 并算出证据。
pub fn encode_with_evidence(
    image: &Rgb8Image,
    limit: usize,
) -> Result<(Vec<u8>, ShotEvidence), PortError> {
    if image.size().is_empty() {
        return Err(PortError::Capture {
            message: "Tier-1 帧缓冲尺寸为零: [MUST-GATE-015] 要求尺寸非零".to_owned(),
        });
    }
    if image.is_all_black() {
        return Err(PortError::Capture {
            message: "整帧全黑: [MUST-GATE-015] 要求非全黑 (渲染了但一个像素都没画)".to_owned(),
        });
    }
    let bytes = png::encode_rgb8_limited(image, limit).map_err(|error| PortError::Capture {
        message: error.to_string(),
    })?;
    let evidence = ShotEvidence::new(image, &bytes)?;
    Ok((bytes, evidence))
}

/// 默认的 PNG 体积上限（仓库单文件上限，`AGENTS.md` §2 红线 9）。
pub const DEFAULT_MAX_PNG_BYTES: usize = REPO_MAX_FILE_BYTES;

/// 把任意 `UiTestPort` + 一个"怎么拿像素"的闭包升格成 [`UiSurface`]。
pub struct PortAdapter<P, F> {
    port: P,
    name: &'static str,
    capture: F,
}

impl<P, F> PortAdapter<P, F>
where
    P: UiTestPort,
    F: Fn(&P) -> Result<Rgb8Image, PortError>,
{
    /// 组装。
    #[must_use]
    pub fn new(port: P, name: &'static str, capture: F) -> Self {
        Self {
            port,
            name,
            capture,
        }
    }

    /// 内层端口（只读）。
    #[must_use]
    pub fn port(&self) -> &P {
        &self.port
    }

    /// 内层端口（可变）。
    pub fn port_mut(&mut self) -> &mut P {
        &mut self.port
    }
}

impl<P, F> UiSurface for PortAdapter<P, F>
where
    P: UiTestPort,
    F: Fn(&P) -> Result<Rgb8Image, PortError>,
{
    fn surface_name(&self) -> &'static str {
        self.name
    }

    fn capture_image(&self) -> Result<Rgb8Image, PortError> {
        (self.capture)(&self.port)
    }
}

impl<P, F> UiTestPort for PortAdapter<P, F>
where
    P: UiTestPort,
    F: Fn(&P) -> Result<Rgb8Image, PortError>,
{
    fn permission(&self) -> yeban_ui_test_port::port::Permission {
        self.port.permission()
    }
    fn tree(&self) -> &yeban_ui_test_port::tree::ControlTree {
        self.port.tree()
    }
    fn capture_png(&self) -> Result<Vec<u8>, PortError> {
        self.port.capture_png()
    }
    fn read_property(&self, element_id: &str, name: &str) -> Result<String, PortError> {
        self.port.read_property(element_id, name)
    }
    fn dispatch_pointer_down_impl(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
        button: yeban_ui_test_port::port::PointerButton,
    ) -> Result<(), PortError> {
        self.port
            .dispatch_pointer_down_impl(element_id, x_offset, y_offset, button)
    }
    fn dispatch_pointer_move_impl(&mut self, x: f64, y: f64) -> Result<(), PortError> {
        self.port.dispatch_pointer_move_impl(x, y)
    }
    fn dispatch_pointer_up_impl(
        &mut self,
        button: yeban_ui_test_port::port::PointerButton,
    ) -> Result<(), PortError> {
        self.port.dispatch_pointer_up_impl(button)
    }
    fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError> {
        self.port.dispatch_pointer_cancel_impl()
    }
    fn dispatch_wheel_impl(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), PortError> {
        self.port.dispatch_wheel_impl(x, y, delta_x, delta_y)
    }
    fn dispatch_key_press_impl(
        &mut self,
        key: yeban_ui_test_port::port::KeyCode,
    ) -> Result<(), PortError> {
        self.port.dispatch_key_press_impl(key)
    }
    fn dispatch_key_release_impl(
        &mut self,
        key: yeban_ui_test_port::port::KeyCode,
    ) -> Result<(), PortError> {
        self.port.dispatch_key_release_impl(key)
    }
    fn type_char_impl(&mut self, text: &str) -> Result<(), PortError> {
        self.port.type_char_impl(text)
    }
    fn switch_main_view_impl(&mut self, view: &str) -> Result<(), PortError> {
        self.port.switch_main_view_impl(view)
    }
    fn force_save_impl(&mut self) -> Result<(), PortError> {
        self.port.force_save_impl()
    }
    fn reload_engine_impl(&mut self) -> Result<(), PortError> {
        self.port.reload_engine_impl()
    }
}
