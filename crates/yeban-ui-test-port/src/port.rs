//! UI 测试端口的**调用面与三级权限** —— `[UI-MCP-001]` / `[UI-TEST-002]`。

use crate::tree::ControlTree;

/// 权限层级。**默认必须是 [`Permission::ReadOnly`]**（§12.3 原文"ReadOnly (默认只读层)"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Permission {
    /// 只读：树检索 / 属性读取 / 截图。
    #[default]
    ReadOnly,
    /// 用例交互：在只读之上增加事件注入。
    Interactive,
    /// 系统管理：在交互之上增加主视图切换、强制保存、引擎重载。
    Administrative,
}

impl Permission {
    /// 层级序（用于"至少需要某一级"的比较）。
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::ReadOnly => 0,
            Self::Interactive => 1,
            Self::Administrative => 2,
        }
    }

    /// 字面名（与 §12.3 的命名一致）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "ReadOnly",
            Self::Interactive => "Interactive",
            Self::Administrative => "Administrative",
        }
    }

    /// 当前层级是否**不低于** `required`。
    #[must_use]
    pub const fn at_least(self, required: Self) -> bool {
        self.rank() >= required.rank()
    }
}

impl core::fmt::Display for Permission {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 端口能执行的操作。新增操作时必须同时给出它要求的最低权限（[`Operation::required_permission`]），
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Operation {
    /// 取控件树（`ReadOnly`）。
    ReadTree,
    /// 读响应式属性（`ReadOnly`）。
    ReadProperty,
    /// 抓 Framebuffer 并编码 PNG（`ReadOnly`）。
    CaptureScreenshot,
    /// 注入指针事件（`Interactive`）。
    DispatchPointer,
    /// 注入键盘事件（`Interactive`）。
    DispatchKey,
    /// 切换工作区主视图（`Administrative`）。
    SwitchMainView,
    /// 强制执行工程保存（`Administrative`）。
    ForceSave,
    /// 重载音频引擎（`Administrative`）。
    ReloadEngine,
    /// 设置一条轨道的行高（`Interactive`）—— `ADR-0004` S1 的纵向入口在控制面上的孪生。
    SetTrackHeight,
    /// 在**正在运行的**执行面上换一份当前工程（`Administrative`）—— CLI `--open` 的
    OpenProject,
    /// 注入一次**带修饰键的组合**（`Interactive`）—— [`Self::DispatchKey`] 的 chord 孪生。
    DispatchKeyChord,
    /// 注入一次**滚轮**（`Interactive`）—— 上游 `WindowEvent::PointerScrolled`。
    DispatchWheel,
}

impl Operation {
    /// 全部操作，供"三级 × 全部操作"的穷举判据使用。
    pub const ALL: [Self; 12] = [
        Self::ReadTree,
        Self::ReadProperty,
        Self::CaptureScreenshot,
        Self::DispatchPointer,
        Self::DispatchWheel,
        Self::DispatchKey,
        Self::SetTrackHeight,
        Self::DispatchKeyChord,
        Self::SwitchMainView,
        Self::ForceSave,
        Self::ReloadEngine,
        Self::OpenProject,
    ];

    /// 该操作要求的最低权限（§12.3 的三级划分，逐条对应）。
    #[must_use]
    pub const fn required_permission(self) -> Permission {
        match self {
            Self::ReadTree | Self::ReadProperty | Self::CaptureScreenshot => Permission::ReadOnly,
            Self::DispatchPointer
            | Self::DispatchWheel
            | Self::DispatchKey
            | Self::SetTrackHeight
            | Self::DispatchKeyChord => Permission::Interactive,
            Self::SwitchMainView | Self::ForceSave | Self::ReloadEngine | Self::OpenProject => {
                Permission::Administrative
            }
        }
    }

    /// 机器可读名（用于错误消息与 JSON）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadTree => "read_tree",
            Self::ReadProperty => "read_property",
            Self::CaptureScreenshot => "capture_screenshot",
            Self::DispatchPointer => "dispatch_pointer",
            Self::DispatchWheel => "dispatch_wheel",
            Self::DispatchKey => "dispatch_key",
            Self::SetTrackHeight => "set_track_height",
            Self::DispatchKeyChord => "dispatch_key_chord",
            Self::SwitchMainView => "switch_main_view",
            Self::ForceSave => "force_save",
            Self::ReloadEngine => "reload_engine",
            Self::OpenProject => "open_project",
        }
    }
}

impl core::fmt::Display for Operation {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// §12.4 的指针按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    /// 左键。
    Left,
    /// 中键。
    Middle,
    /// 右键。
    Right,
    /// 其它（触控笔/额外键）。
    Other,
}

impl PointerButton {
    /// 字面名。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
            Self::Other => "other",
        }
    }
}

/// §12.4 的 `key_code`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    /// Tab：视图/焦点切换。
    Tab,
    /// Esc：放弃草稿。
    Escape,
    /// Enter / Return：提交。
    Return,
    /// 空格：走带播放/停止。
    Space,
    /// Backspace：删除。
    Backspace,
    /// Shift 单键（`ShiftEnter` 之外的裸修饰键）。
    Shift,
    /// Ctrl 单键。
    Control,
    /// Alt 单键（修饰键；按下后保持修饰态，直到显式释放 —— 供 Alt+点这类组合注入）。
    Alt,
    /// Meta / Cmd 单键（修饰键；按下后保持修饰态，直到显式释放 —— 供 Cmd+点这类组合注入）。
    Meta,
    /// Shift+Enter chord：采纳 AI 提案。
    ShiftEnter,
    /// 任意单个字符（字母数字等）。
    Character(char),
    /// F2：轨道头键盘重命名（T-FIX-1481）。
    F2,
    /// F10：上下文菜单键的一半。
    F10,
    /// Shift+F10：轨道右键菜单（T-FIX-1481）。
    ShiftF10,
    /// Delete：删除键（编辑区 / 片段 / 轨道重命名）。
    Delete,
    /// 方向键：左。
    ArrowLeft,
    /// 方向键：右。
    ArrowRight,
    /// 方向键：上。
    ArrowUp,
    /// 方向键：下。
    ArrowDown,
}

impl KeyCode {
    /// 解析规范里的字面写法（大小写不敏感；`Esc`/`Escape`、`Enter`/`Return` 都接受）。
    pub fn parse(raw: &str) -> Result<Self, PortError> {
        let normalized = raw.trim();
        let lower = normalized.to_ascii_lowercase();
        let parsed = match lower.as_str() {
            "tab" => Self::Tab,
            "esc" | "escape" => Self::Escape,
            "enter" | "return" => Self::Return,
            "space" => Self::Space,
            "backspace" => Self::Backspace,
            "shift" => Self::Shift,
            "ctrl" | "control" => Self::Control,
            "alt" => Self::Alt,
            "meta" | "cmd" | "command" => Self::Meta,
            "shift+enter" | "shift+return" => Self::ShiftEnter,
            "f2" => Self::F2,
            "f10" => Self::F10,
            "shift+f10" => Self::ShiftF10,
            "delete" | "del" => Self::Delete,
            "left" | "arrowleft" | "leftarrow" => Self::ArrowLeft,
            "right" | "arrowright" | "rightarrow" => Self::ArrowRight,
            "up" | "arrowup" | "uparrow" => Self::ArrowUp,
            "down" | "arrowdown" | "downarrow" => Self::ArrowDown,
            _ => {
                let mut chars = normalized.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) => Self::Character(ch),
                    _ => {
                        return Err(PortError::UnknownKey {
                            key: raw.to_owned(),
                        });
                    }
                }
            }
        };
        Ok(parsed)
    }

    /// 规范里的字面写法（与 [`KeyCode::parse`] 互为逆）。
    #[must_use]
    pub fn as_str(self) -> String {
        match self {
            Self::Tab => "Tab".to_owned(),
            Self::Escape => "Esc".to_owned(),
            Self::Return => "Enter".to_owned(),
            Self::Space => "Space".to_owned(),
            Self::Backspace => "Backspace".to_owned(),
            Self::Shift => "Shift".to_owned(),
            Self::Control => "Ctrl".to_owned(),
            Self::Alt => "Alt".to_owned(),
            Self::Meta => "Meta".to_owned(),
            Self::ShiftEnter => "Shift+Enter".to_owned(),
            Self::F2 => "F2".to_owned(),
            Self::F10 => "F10".to_owned(),
            Self::ShiftF10 => "Shift+F10".to_owned(),
            Self::Delete => "Delete".to_owned(),
            Self::ArrowLeft => "Left".to_owned(),
            Self::ArrowRight => "Right".to_owned(),
            Self::ArrowUp => "Up".to_owned(),
            Self::ArrowDown => "Down".to_owned(),
            Self::Character(ch) => ch.to_string(),
        }
    }
}

/// `ui/dispatch_key_chord` 的**修饰位**（顺序与 `.slint` 的
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyChordModifiers {
    /// `Shift`。
    pub shift: bool,
    /// `Ctrl`。
    pub ctrl: bool,
    /// `Alt`。
    pub alt: bool,
    /// `Cmd` / `Super`。
    pub meta: bool,
}

impl KeyChordModifiers {
    /// 全裸（无修饰）—— 与 [`Self::is_bare`] 一起用于"这条 chord 其实是单键"的如实回报。
    pub const NONE: Self = Self {
        shift: false,
        ctrl: false,
        alt: false,
        meta: false,
    };

    /// 没有任何修饰位。
    #[must_use]
    pub const fn is_bare(self) -> bool {
        !self.shift && !self.ctrl && !self.alt && !self.meta
    }

    /// 按 §2.2 的展示顺序（`Cmd`/`Ctrl`/`Alt`/`Shift`）拼出 `Cmd+Shift+Z` 这样的名字。
    #[must_use]
    pub fn prefix(self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(4);
        if self.meta {
            parts.push("Cmd");
        }
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if parts.is_empty() {
            return String::new();
        }
        let mut joined = parts.join("+");
        joined.push('+');
        joined
    }
}

/// `ui/dispatch_key_chord` 的**键名**词表（chord 的那一半）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordKey {
    /// 空格（`" "`）。
    Space,
    /// `Tab`（`"\t"`）。
    Tab,
    /// `Esc`（`"\u{1b}"`）。
    Escape,
    /// `Enter` / `Return`（`"\n"`）。
    Enter,
    /// `Backspace`（`"\u{8}"`）。
    Backspace,
    /// `Delete`（`"\u{7f}"`）。
    Delete,
    /// `F5`（`"\u{f708}"`）。
    F5,
    /// `F6`（`"\u{f709}"`）。
    F6,
    /// `F7`（`"\u{f70a}"`）。
    F7,
    /// `F8`（`"\u{f70b}"`）。
    F8,
    /// `F9`（`"\u{f70c}"`）。
    F9,
    /// `↑`（`"\u{f700}"`）。
    UpArrow,
    /// `↓`（`"\u{f701}"`）。
    DownArrow,
    /// `←`（`"\u{f702}"`）。
    LeftArrow,
    /// `→`（`"\u{f703}"`）。
    RightArrow,
    /// 可打印键（原样交给解析点，大小写由 `LogicalKey::from_text` 统一小写化）。
    Character(char),
}

impl ChordKey {
    /// 全部**具名**键（判据用它穷举"每个名字都能解析、也都有 `text`"）。
    pub const NAMED: [Self; 15] = [
        Self::Space,
        Self::Tab,
        Self::Escape,
        Self::Enter,
        Self::Backspace,
        Self::Delete,
        Self::F5,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::UpArrow,
        Self::DownArrow,
        Self::LeftArrow,
        Self::RightArrow,
    ];

    /// 解析键名（大小写不敏感；`Esc`/`Escape`、`Enter`/`Return` 都接受；
    pub fn parse(raw: &str) -> Result<Self, PortError> {
        let normalized = raw.trim();
        let parsed = match normalized.to_ascii_lowercase().as_str() {
            "space" | "spacebar" => Self::Space,
            "tab" => Self::Tab,
            "esc" | "escape" => Self::Escape,
            "enter" | "return" => Self::Enter,
            "backspace" => Self::Backspace,
            "delete" | "del" => Self::Delete,
            "f5" => Self::F5,
            "f6" => Self::F6,
            "f7" => Self::F7,
            "f8" => Self::F8,
            "f9" => Self::F9,
            "up" | "uparrow" | "arrowup" => Self::UpArrow,
            "down" | "downarrow" | "arrowdown" => Self::DownArrow,
            "left" | "leftarrow" | "arrowleft" => Self::LeftArrow,
            "right" | "rightarrow" | "arrowright" => Self::RightArrow,
            _ => {
                let mut chars = normalized.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) if ch.is_ascii_graphic() => Self::Character(ch),
                    _ => {
                        return Err(PortError::UnknownKey {
                            key: raw.to_owned(),
                        });
                    }
                }
            }
        };
        Ok(parsed)
    }

    /// 这个键作为 Slint `KeyEvent.text` 应该携带的那一个字符。
    #[must_use]
    pub const fn char(self) -> char {
        match self {
            Self::Space => ' ',
            Self::Tab => '\u{0009}',
            Self::Enter => '\u{000a}',
            Self::Backspace => '\u{0008}',
            Self::Escape => '\u{001b}',
            Self::Delete => '\u{007f}',
            Self::F5 => '\u{f708}',
            Self::F6 => '\u{f709}',
            Self::F7 => '\u{f70a}',
            Self::F8 => '\u{f70b}',
            Self::F9 => '\u{f70c}',
            Self::UpArrow => '\u{f700}',
            Self::DownArrow => '\u{f701}',
            Self::LeftArrow => '\u{f702}',
            Self::RightArrow => '\u{f703}',
            Self::Character(ch) => ch,
        }
    }

    /// [`Self::char`] 的字符串形态（喂给 `invoke_key_action` 的第一实参）。
    #[must_use]
    pub fn text(self) -> String {
        self.char().to_string()
    }

    /// 机器可读的规范名（与 [`Self::parse`] 互为逆；`RightArrow` → `"Right"`）。
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Space => "Space".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Escape => "Esc".to_owned(),
            Self::Enter => "Enter".to_owned(),
            Self::Backspace => "Backspace".to_owned(),
            Self::Delete => "Delete".to_owned(),
            Self::F5 => "F5".to_owned(),
            Self::F6 => "F6".to_owned(),
            Self::F7 => "F7".to_owned(),
            Self::F8 => "F8".to_owned(),
            Self::F9 => "F9".to_owned(),
            Self::UpArrow => "Up".to_owned(),
            Self::DownArrow => "Down".to_owned(),
            Self::LeftArrow => "Left".to_owned(),
            Self::RightArrow => "Right".to_owned(),
            Self::Character(ch) => ch.to_uppercase().collect(),
        }
    }
}

/// 一次**带修饰键的组合**（`ui/dispatch_key_chord` 的实参形状）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    /// 键名那一半。
    pub key: ChordKey,
    /// 修饰位那一半。
    pub modifiers: KeyChordModifiers,
}

impl KeyChord {
    /// 组装（服务层是**唯一**的构造点：键名解析失败在建不出来之前）。
    #[must_use]
    pub const fn new(key: ChordKey, modifiers: KeyChordModifiers) -> Self {
        Self { key, modifiers }
    }

    /// 喂给界面回调的 `text`。
    #[must_use]
    pub fn text(&self) -> String {
        self.key.text()
    }

    /// 人类可读名（`Cmd+Shift+Z` / `Shift+Up` / `Z`）。
    #[must_use]
    pub fn name(&self) -> String {
        format!("{}{}", self.modifiers.prefix(), self.key.name())
    }
}

/// 端口错误。每次拒绝都必须**说清**要哪一级、当前是哪一级（§12.3 的可审计性）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortError {
    /// 权限不足。
    PermissionDenied {
        /// 被拒绝的操作。
        operation: Operation,
        /// 该操作要求的最低权限。
        required: Permission,
        /// 当前权限。
        actual: Permission,
    },
    /// 语义 ID 不在控件树里（§12.2：只能按语义 ID 寻址，找不到就是找不到）。
    UnknownElement {
        /// 目标 ID。
        id: String,
    },
    /// 元素存在但没有几何包围盒，无法把"元素内偏移"换算成窗口坐标。
    MissingGeometry {
        /// 目标 ID。
        id: String,
    },
    /// 键名无法解析。
    UnknownKey {
        /// 原始输入。
        key: String,
    },
    /// 截图 / 光栅化失败。
    Capture {
        /// 失败原因（来自 Tier-1 渲染层）。
        message: String,
    },
    /// 实现侧拒绝（例如引擎未加载、`.slint` 组件未构造）。
    Rejected {
        /// 原因。
        message: String,
    },
}

impl core::fmt::Display for PortError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::PermissionDenied {
                operation,
                required,
                actual,
            } => write!(
                f,
                "权限不足: 操作 `{operation}` 需要 {required}, 当前 {actual} [UI-MCP-001]"
            ),
            Self::UnknownElement { id } => write!(f, "控件树里没有语义 ID `{id}` [UI-TEST-001]"),
            Self::MissingGeometry { id } => {
                write!(
                    f,
                    "元素 `{id}` 没有几何包围盒, 无法把元素内偏移换算为窗口坐标"
                )
            }
            Self::UnknownKey { key } => write!(f, "无法解析的 key_code: `{key}` [UI-TEST-002]"),
            Self::Capture { message } => write!(f, "截图失败: {message} [MUST-GATE-015]"),
            Self::Rejected { message } => write!(f, "实现侧拒绝: {message}"),
        }
    }
}

impl core::error::Error for PortError {}

/// **权限判定的唯一实现**（纯函数：同输入恒同输出，不读环境、不读时钟、无副作用）。
pub fn authorize(actual: Permission, operation: Operation) -> Result<(), PortError> {
    let required = operation.required_permission();
    if actual.at_least(required) {
        Ok(())
    } else {
        Err(PortError::PermissionDenied {
            operation,
            required,
            actual,
        })
    }
}

/// UI 测试端口的调用面。
pub trait UiTestPort {
    /// 当前权限。
    fn permission(&self) -> Permission;

    /// 控件树（`ReadOnly`）。
    fn tree(&self) -> &ControlTree;

    /// 抓 Framebuffer 并编码为 PNG（`ReadOnly`）。`[MUST-GATE-015]`：尺寸非零且非全黑。
    fn capture_png(&self) -> Result<Vec<u8>, PortError>;

    /// 读一个响应式属性（`ReadOnly`）。值一律以字符串返回，避免把 Slint 类型泄进这一层。
    fn read_property(&self, element_id: &str, name: &str) -> Result<String, PortError>;

    /// 注入指针按下（`Interactive`）。实现侧通常按 §12.4 把 `element_id + 偏移` 换算成窗口坐标。
    fn dispatch_pointer_down_impl(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
        button: PointerButton,
    ) -> Result<(), PortError>;

    /// 注入指针移动（`Interactive`）。
    fn dispatch_pointer_move_impl(&mut self, x: f64, y: f64) -> Result<(), PortError>;

    /// 注入指针释放（`Interactive`）。
    fn dispatch_pointer_up_impl(&mut self, button: PointerButton) -> Result<(), PortError>;

    /// 注入指针**取消**（`Interactive`）。对应上游 `WindowEvent::PointerExited`
    fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError>;

    /// 注入一次滚轮（`Interactive`）。坐标为窗口逻辑坐标（`dispatch_pointer_move` 同口径），
    fn dispatch_wheel_impl(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), PortError> {
        let _ = (x, y, delta_x, delta_y);
        Err(PortError::Rejected {
            message: "这个执行面没有滚轮注入的载体（`UiTestPort::dispatch_wheel_impl` \
                      用的是默认实现）"
                .to_owned(),
        })
    }

    /// 注入键盘按下（`Interactive`）。
    fn dispatch_key_press_impl(&mut self, key: KeyCode) -> Result<(), PortError>;

    /// 注入键盘释放（`Interactive`）。修饰键的按下会保持修饰态，释放必须显式发；
    fn dispatch_key_release_impl(&mut self, key: KeyCode) -> Result<(), PortError> {
        let _ = key;
        Err(PortError::Rejected {
            message: "这个执行面没有按键释放的载体（`UiTestPort::dispatch_key_release_impl` \
                      用的是默认实现）"
                .to_owned(),
        })
    }

    /// 输入一串文本（`Interactive`）：逐字符走窗口的 `type_char`（`render.rs` 的
    fn type_char_impl(&mut self, text: &str) -> Result<(), PortError> {
        let _ = text;
        Err(PortError::Rejected {
            message: "这个执行面没有文本输入的载体（`UiTestPort::type_char_impl` \
                      用的是默认实现）"
                .to_owned(),
        })
    }

    /// 注入一次**带修饰键的组合**（`Interactive`）。返回**界面有没有消费**这一键
    fn dispatch_key_chord_impl(&mut self, chord: &KeyChord) -> Result<bool, PortError> {
        let _ = chord;
        Err(PortError::Rejected {
            message: "这个执行面没有 chord 回调的载体（`UiTestPort::dispatch_key_chord_impl` \
                      用的是默认实现）"
                .to_owned(),
        })
    }

    /// 切换工作区主视图（`Administrative`）。
    fn switch_main_view_impl(&mut self, view: &str) -> Result<(), PortError>;

    /// 强制执行工程保存（`Administrative`）。
    fn force_save_impl(&mut self) -> Result<(), PortError>;

    /// 重载音频引擎（`Administrative`）。
    fn reload_engine_impl(&mut self) -> Result<(), PortError>;

    /// 设置一条轨道的行高（`Interactive`；`element_id` 是 §12.2 的 `track-{i}-header`，
    fn set_track_height_impl(&mut self, element_id: &str, height_px: u32) -> Result<(), PortError> {
        let _ = (element_id, height_px);
        Err(PortError::Rejected {
            message: "这个执行面没有行高档位（`UiTestPort::set_track_height_impl` 用的是默认实现）"
                .to_owned(),
        })
    }

    /// 在**正在运行的**执行面上换一份当前工程（`Administrative`）；`save_first` 为真时
    fn open_project_impl(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        let _ = (path, save_first);
        Err(PortError::Rejected {
            message: "这个执行面没有换工程的载体（`UiTestPort::open_project_impl` 用的是默认实现）"
                .to_owned(),
        })
    }

    /// 就地做一次权限判定（供实现侧在更复杂的动作前复用同一套规则）。
    fn authorize_here(&self, operation: Operation) -> Result<(), PortError> {
        authorize(self.permission(), operation)
    }

    /// 注入指针按下。`[UI-TEST-002]` §12.4 的 `dispatch_pointer_down(element_id, x_offset, y_offset, button)`。
    fn dispatch_pointer_down(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
        button: PointerButton,
    ) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchPointer)?;
        self.dispatch_pointer_down_impl(element_id, x_offset, y_offset, button)
    }

    /// 注入指针移动。`[UI-TEST-002]` §12.4 的 `dispatch_pointer_move(x, y)`。
    fn dispatch_pointer_move(&mut self, x: f64, y: f64) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchPointer)?;
        self.dispatch_pointer_move_impl(x, y)
    }

    /// 注入指针释放。`[UI-TEST-002]` §12.4 的 `dispatch_pointer_up(button)`。
    fn dispatch_pointer_up(&mut self, button: PointerButton) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchPointer)?;
        self.dispatch_pointer_up_impl(button)
    }

    /// 注入指针**取消**（`PointerEventKind.cancel`）。与 [`Self::dispatch_pointer_up`]
    fn dispatch_pointer_cancel(&mut self) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchPointer)?;
        self.dispatch_pointer_cancel_impl()
    }

    /// 注入一次滚轮（`WindowEvent::PointerScrolled`，`Interactive`）。
    fn dispatch_wheel(&self, x: f64, y: f64, delta_x: f64, delta_y: f64) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchWheel)?;
        self.dispatch_wheel_impl(x, y, delta_x, delta_y)
    }

    /// 注入键盘按下。`[UI-TEST-002]` §12.4 的 `dispatch_key_press(key_code)`。
    fn dispatch_key_press(&mut self, key: KeyCode) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchKey)?;
        self.dispatch_key_press_impl(key)
    }

    /// 注入键盘释放。闸门与 [`Self::dispatch_key_press`] **同级**（`Interactive`）⇒
    fn dispatch_key_release(&mut self, key: KeyCode) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchKey)?;
        self.dispatch_key_release_impl(key)
    }

    /// 输入一串文本。闸门与 [`Self::dispatch_key_press`] **同级**（`Operation::DispatchKey` /
    fn type_char(&mut self, text: &str) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchKey)?;
        self.type_char_impl(text)
    }

    /// 注入一次带修饰键的组合。闸门与 [`Self::dispatch_key_press`] **同级**
    fn dispatch_key_chord(&mut self, chord: &KeyChord) -> Result<bool, PortError> {
        self.authorize_here(Operation::DispatchKeyChord)?;
        self.dispatch_key_chord_impl(chord)
    }

    /// 切换工作区主视图（`Administrative`）。
    fn switch_main_view(&mut self, view: &str) -> Result<(), PortError> {
        self.authorize_here(Operation::SwitchMainView)?;
        self.switch_main_view_impl(view)
    }

    /// 强制保存（`Administrative`）。
    fn force_save(&mut self) -> Result<(), PortError> {
        self.authorize_here(Operation::ForceSave)?;
        self.force_save_impl()
    }

    /// 重载引擎（`Administrative`）。
    fn reload_engine(&mut self) -> Result<(), PortError> {
        self.authorize_here(Operation::ReloadEngine)?;
        self.reload_engine_impl()
    }

    /// 设置一条轨道的行高（`Interactive`）。闸门不可绕过：先判权限，再落到实现。
    fn set_track_height(&mut self, element_id: &str, height_px: u32) -> Result<(), PortError> {
        self.authorize_here(Operation::SetTrackHeight)?;
        self.set_track_height_impl(element_id, height_px)
    }

    /// 在**正在运行的**执行面上换一份当前工程（`Administrative`）。闸门不可绕过：
    fn open_project(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        self.authorize_here(Operation::OpenProject)?;
        self.open_project_impl(path, save_first)
    }
}
