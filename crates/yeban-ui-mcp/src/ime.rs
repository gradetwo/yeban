//! **IME 合成态（`is_composing`）** 在 UI 控制面上的可观测位 —— `[UI-A11Y-002]`。

/// `[UI-A11Y-002]` 规范里点名的字段名（**逐字**：`is_composing`）。
pub const IME_SPEC_FIELD: &str = "is_composing";

/// 线格式字段名（camelCase）：`ui/property` 的 `name` 取值。
pub const IME_FIELD: &str = "isComposing";

/// `ui/property` 的 `name` 描述里要列出的虚拟属性（能力发现用）。
pub const VIRTUAL_PROPERTIES: [&str; 1] = [IME_FIELD];

/// 本模块挂的规范 ID（判据与文档引用）。
pub const SPEC_ID: &str = "UI-A11Y-002";

/// 一次注入按键的处置：**被输入法吞掉**（`Resolution::ConsumedByIme`，§7.2 的 MUST）。
pub const RESOLUTION_CONSUMED_BY_IME: &str = "consumed-by-ime";
/// 一次注入按键的处置：命中一条规范快捷键（`Resolution::Action`）⇒ 会触发 DAW 动作。
pub const RESOLUTION_ACTION: &str = "action";
/// 一次注入按键的处置：不归 DAW 管（`Resolution::PassThrough`，或根本不在
pub const RESOLUTION_PASS_THROUGH: &str = "pass-through";

/// 全部处置取值（判据用它做"词表闭合"）。
pub const RESOLUTIONS: [&str; 3] = [
    RESOLUTION_CONSUMED_BY_IME,
    RESOLUTION_ACTION,
    RESOLUTION_PASS_THROUGH,
];

/// `is_composing` 是不是这个属性名。
#[must_use]
pub fn is_ime_property(name: &str) -> bool {
    name == IME_FIELD
}

/// IME 合成态的**只读读数**（执行面交给控制面的事实）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImeState {
    /// `is_composing`：输入法是否正在合成候选词。
    pub composing: bool,
    /// 当前键盘焦点落在哪一类控件上（`main-canvas` / `text-input` / `other`）。
    pub focus: ImeFocus,
}

impl ImeState {
    /// 焦点字面名（进 JSON）。
    #[must_use]
    pub const fn focus_name(&self) -> &'static str {
        self.focus.as_str()
    }
}

/// 焦点分类（与 `yeban_app::input::Focus` 一一对应；本模块不依赖那个 crate，见文件头）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImeFocus {
    /// 主工作区画布（`Tab` 唯一生效的地方）。
    #[default]
    MainCanvas,
    /// 文本输入框（`[UI-A11Y-002]` 的防护对象）。
    TextInput,
    /// 其余控件（推子 / 旋钮 / 标签）。
    Other,
}

impl ImeFocus {
    /// 线格式字面名（kebab-case，与 `ui/tree` 的角色名同风格）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MainCanvas => "main-canvas",
            Self::TextInput => "text-input",
            Self::Other => "other",
        }
    }
}

/// `snake_case` → `camelCase`（只处理本项目用得上的形状：单下划线、无数字边界）。
#[must_use]
pub fn camel_case(snake: &str) -> String {
    let mut out = String::with_capacity(snake.len());
    let mut upper_next = false;
    for ch in snake.chars() {
        if ch == '_' {
            upper_next = true;
            continue;
        }
        if upper_next {
            out.extend(ch.to_uppercase());
            upper_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}
