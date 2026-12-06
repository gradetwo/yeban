//! UI 测试端口的**调用面与三级权限** —— `[UI-MCP-001]` / `[UI-TEST-002]`。
//!
//! 规范来源 (Normative)：
//! - `[UI-MCP-001]` UI/UX §12.3「UI MCP 三级权限分层安全模型」的三级：
//!   `ReadOnly`（默认）仅控件树检索、响应式属性读取、无头 Framebuffer 截图，
//!   **严禁**状态写操作与事件模拟；`Interactive` 再增加模拟指针/键盘分发；
//!   `Administrative` 再增加切换工作区主视图、强制保存、重载音频引擎。
//! - `[UI-TEST-002]` §12.4「交互事件模拟注入」：`dispatch_pointer_down(element_id, x_offset,
//!   y_offset, button)` / `dispatch_pointer_move(x, y)` / `dispatch_pointer_up(button)` /
//!   `dispatch_key_press(key_code)`。
//!
//! ## 本模块**不是** `yeban-ui-mcp`
//!
//! 绑 `127.0.0.1` 的 HTTP / JSON-RPC 服务、会话 Token、`~/.yeban/session.token` 的 `0600`
//! 权限，全部属于 `crates/yeban-ui-mcp`（`[ARCH-UI-004]`）。本模块只定义**进程内的调用面**
//! 与**权限判定**，因此它零网络、零 Slint 依赖，可以在本机把判据全部跑完。
//!
//! ## 权限闸门为什么写成 trait 的默认方法
//!
//! 如果把 `if permission >= Interactive` 留给每个实现者自己写，那么"某个实现忘了检查"
//! 就会变成一条静默的越权路径。这里反过来：**实现者只能实现 `*_impl`**，
//! 带权限的公开方法是 trait 的默认方法，闸门只有一处 —— [`authorize`] 这个纯函数。
//! 于是：
//! - 越权判据可以用一个假的端口（[`tests::FakePort`]）穷举三级 × 8 个操作；
//! - 把 [`authorize`] 改成"永远放行"，判据立刻变红（注入验证 (b)，见 notes）。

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
/// 否则 [`Operation::ALL`] 的穷举判据会失败。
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
    ///
    /// 它落在 `Interactive` 层（与事件注入同层）而不是 `Administrative`：改的是**视图态**
    /// （`track-height-*` 属性，零 schema、重启即失），不动工程、不落盘、不过引擎。
    SetTrackHeight,
    /// 在**正在运行的**执行面上换一份当前工程（`Administrative`）—— CLI `--open` 的
    /// 控制面孪生。
    ///
    /// 它落在 `Administrative` 层而不是 [`Self::SetTrackHeight`] 那一层：换的是**工程整体**
    /// （轨道集合 / 走带 / 路由图），随后要换注册表、作废旧电平、重建引擎。
    /// 权限层级与 `ui/switch_main_view` / `ui/force_save` / `ui/reload_engine` 相同。
    OpenProject,
    /// 注入一次**带修饰键的组合**（`Interactive`）—— [`Self::DispatchKey`] 的 chord 孪生。
    ///
    /// 它与 [`Self::DispatchKey`] **同一层级**（改的是同一件事：往活窗口送一次按键），
    /// 因此生产模式下的硬禁、`ui:inject` 的 scope 都自动跟着走同一套。
    DispatchKeyChord,
    /// 注入一次**滚轮**（`Interactive`）—— 上游 `WindowEvent::PointerScrolled`。
    ///
    /// 与 [`Self::DispatchPointer`] **同一层级**：它同样是往活窗口送一次指针事件，
    /// 只是 payload 换成 (delta_x, delta_y)。存在的原因是判据过去各自直接
    /// `window().dispatch(PointerScrolled)`，绕过端口的 Permission/Operation 闸门，
    /// 且 delta 符号约定每处自写（T-FIX-1512）。公开 API 收口坐标与符号口径。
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
///
/// 规范点名的热键都在这里：`Tab`（视图切换）、`Shift+Enter`（采纳 AI 提案）、`Esc`（放弃草稿）。
/// `ShiftEnter` 是**一个 chord**，实现侧要按顺序分发 Shift 按下 + Return 按下（见 `render.rs`）。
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
    ///
    /// 解析失败返回 [`PortError::UnknownKey`] 而不是静默当成 `Character('?')`：
    /// 一个拼错的键名会让"热键没生效"变成"测试没生效"。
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
/// `key_action(text, shift, ctrl, alt, meta)` 逐位一致）。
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
///
/// ## 为什么不是复用 [`KeyCode`]
///
/// `KeyCode` 是 §12.4 `dispatch_key_press(key_code)` 的形状，它的实现走的是**平台事件**
/// 那一格（`render.rs` 的 `window.key_press` / `type_char`）。而
/// `slint::platform::WindowEvent::KeyPressed` **没有修饰位字段**
/// （`i-slint-core-1.18.1/api.rs`，只有 `text`）⇒ 平台事件这条路**表达不了** `Shift+Z`。
/// chord 唯一的落点是 `.slint` 已经用来派发快捷键的那一个回调
/// （`MainWindow::invoke_key_action(text, shift, ctrl, alt, meta)`，见
/// `crates/yeban-app/src/host.rs` 的 `wire_keys`），它的输入是**一个字符 + 四个修饰位**。
/// 因此这里要的是"`KeyEvent.text` 的取值表"，而不是"平台按键名"：
/// [`ChordKey::text`] 与 `crates/yeban-app/src/input.rs` 的
/// `LogicalKey::from_text`（**唯一**的解析点）同码位、互为正反，
/// 往返由 `yeban-app` 那条判据钉住（词表漂移会立刻红在那条判据上，而不是红在"按了没反应"）。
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
    /// `Right` 与其余三个方向键同形）。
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
///
/// §12.3 的三级模型在代码里就是这一处比较。CI 的越权判据与 `yeban-ui-mcp` 的 HTTP 层
/// 都应当调用它，而不是各写一遍。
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
///
/// 实现者只实现 `*_impl`（真正的动作）+ 三个只读方法；带权限的公开方法是默认方法，
/// 闸门不可绕过。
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
    /// ⇒ `PointerEventKind::Cancel`（`i-slint-core-1.18.1/api.rs:709-714`）：指针离开窗口 /
    /// 控件被禁用时，Slint 用它与 `up` 一样收尾，但**这一拖不算数**。
    ///
    /// ⚠ 它**没有坐标也没有按键**：`PointerExited` 变体本身不带二者
    /// （`i-slint-core-1.18.1/platform.rs:395-399`，`pub enum WindowEvent` 的该分支无字段）。
    /// 因此这里**不**照抄 `dispatch_pointer_up_impl(button)` 的形参 —— 一个被静默忽略的
    /// `button` 会假称"取消与哪个键有关"，而它无关（仓库口径：⛔ 不静默忽略实参）。
    fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError>;

    /// 注入一次滚轮（`Interactive`）。坐标为窗口逻辑坐标（`dispatch_pointer_move` 同口径），
    /// `delta_x` / `delta_y` 直接透传给上游 `WindowEvent::PointerScrolled` —— **不取反**，
    /// 符号约定在公开 API 一处定死（T-FIX-1512）。
    ///
    /// 默认实现如实报"没有载体"（`PortError::Rejected` ⇒ `-32005 NOT_IMPLEMENTED`，
    /// D25：不发明新错误码）—— ⛔ 绝不静默成功。真实载体是 `LivePort`（见 `render.rs`）。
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
    /// 普通键（方向键 / Delete / Tab 等）同样走这里补一条 `KeyReleased`，覆盖
    /// "按住移动 / 按下再松"这类编辑器路径。字符与 chord（`Shift+Enter` / `Shift+F10`）
    /// 没有单一键码，如实拒绝。
    ///
    /// 默认实现如实报"没有载体"（与 [`Self::dispatch_key_chord_impl`] 同一族）：
    /// 泛型执行面不知道哪个键有修饰态可放。真实载体是 `LivePort`（见 `render.rs`）。
    fn dispatch_key_release_impl(&mut self, key: KeyCode) -> Result<(), PortError> {
        let _ = key;
        Err(PortError::Rejected {
            message: "这个执行面没有按键释放的载体（`UiTestPort::dispatch_key_release_impl` \
                      用的是默认实现）"
                .to_owned(),
        })
    }

    /// 输入一串文本（`Interactive`）：逐字符走窗口的 `type_char`（`render.rs` 的
    /// `Window::type_char` —— 上游 `WindowEvent::KeyPressed { text }`，一次一个字符）。
    ///
    /// 它与 [`Self::dispatch_key_press_impl`] **不是**同一条路：`dispatch_key_press` 表达的是
    /// \"按下某一个键\"（键名进 `KeyCode::parse` 的词表），而这里表达的是\"往焦点处打一串字\"
    /// （`text` 不进键名词表、不限长度；空串由调用方在到达这里之前拒绝）。
    /// 字符与 chord 的释放仍走 [`Self::dispatch_key_release_impl`]（字符没有可释放的键码，
    /// 那里如实拒绝）；合成态（IME）下的处置与单键相同，见控制面 `ui/type_char` 的说明。
    ///
    /// 默认实现如实报"没有载体"（与 [`Self::dispatch_wheel_impl`] 同一族）：
    /// 泛型执行面不知道窗口在哪里。真实载体是 `LivePort`（见 `render.rs`）。
    fn type_char_impl(&mut self, text: &str) -> Result<(), PortError> {
        let _ = text;
        Err(PortError::Rejected {
            message: "这个执行面没有文本输入的载体（`UiTestPort::type_char_impl` \
                      用的是默认实现）"
                .to_owned(),
        })
    }

    /// 注入一次**带修饰键的组合**（`Interactive`）。返回**界面有没有消费**这一键
    /// （`invoke_key_action` 的返回值口径，见 `crates/yeban-app/src/host.rs` 的 `wire_keys`）。
    ///
    /// ## 为什么这一条**有**默认实现（与 `dispatch_key_press_impl` 不同）
    ///
    /// 单键走的是**平台事件**那一格（`WindowEvent::KeyPressed`），本 crate 能自己发；
    /// chord 走的是 `.slint` 的 `key_action` 回调那一格 —— 那个回调住在**具体的**
    /// `MainWindow` 上，而本 crate 的执行面是**泛型**的（`LivePort<T: ComponentHandle>`），
    /// 依赖方向不允许它认识 `yeban-app`。因此默认体**如实报"没有载体"**
    /// （`PortError::Rejected` ⇒ 既有的 `-32005 NOT_IMPLEMENTED`，D25：不发明新错误码），
    /// 与 [`Self::set_track_height_impl`] / [`Self::open_project_impl`] 同一族。
    /// 真实载体是 `yeban-app/src/live_surface.rs` 的 `LiveAdminSurface`。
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
    /// `height_px == 0` 表示取消这条覆盖）。
    ///
    /// ## 为什么这一条**有默认实现**（其余 `*_impl` 都没有）
    ///
    /// 行高是 `yeban-app` 的**视图态**（`ADR-0004` S1 的 `track-height-*` 属性）。本 crate 的
    /// `LivePort<T>` 是**泛型**的（`T: ComponentHandle`），既不认识那些属性、也**不该**认识 ——
    /// 依赖方向不允许本 crate 依赖 `yeban-app`（红线 3 的精神：底层不认识上层）。
    ///
    /// 默认体因此**如实报"没有载体"**（`PortError::Rejected`）：服务层把它映射成既有的
    /// `-32005 NOT_IMPLEMENTED`（**不新增 JSON-RPC 错误码**，D25），而不是假装成功。
    /// 真实载体是 `yeban-app/src/live_surface.rs` 的 `LiveAdminSurface`（它覆写的是
    /// [`crate::UiSurface`] 的 `set_track_height`，并在这里先过一遍权限闸门）。
    fn set_track_height_impl(&mut self, element_id: &str, height_px: u32) -> Result<(), PortError> {
        let _ = (element_id, height_px);
        Err(PortError::Rejected {
            message: "这个执行面没有行高档位（`UiTestPort::set_track_height_impl` 用的是默认实现）"
                .to_owned(),
        })
    }

    /// 在**正在运行的**执行面上换一份当前工程（`Administrative`）；`save_first` 为真时
    /// 先把当前工程落盘到它自己的路径（见下面的实现说明），为假时直接丢弃它。
    ///
    /// ## 为什么这一条也有默认实现
    ///
    /// 与 [`Self::set_track_height_impl`] 同因：本 crate 的 `LivePort<T>` 是**泛型**的，
    /// 既不认识"当前工程"这个概念，也不该把 `yeban-app` 的打开路径引进来（依赖方向是
    /// 底层不认识上层）。因此默认体**如实报"没有载体"**（`PortError::Rejected` ⇒
    /// 既有的 `-32005 NOT_IMPLEMENTED`，D25：不新增 JSON-RPC 错误码），而不是假装成功。
    /// 真实载体是 `yeban-app/src/live_surface.rs` 的 `LiveAdminSurface`。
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
    /// **同一道端口侧权限闸门**（[`Operation::DispatchPointer`]，`Interactive`）：
    /// 先判权限，再落到实现 —— ⛔ 取消不是"可以少判一层"的捷径。
    ///
    /// ⚠ 规范 §12.4 点名的四条注入里**没有** cancel；名字与形状是本仓的工程裁决，
    /// 因此控制面上那条方法的 `signature` 如实写明"规范里没有它"。
    fn dispatch_pointer_cancel(&mut self) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchPointer)?;
        self.dispatch_pointer_cancel_impl()
    }

    /// 注入一次滚轮（`WindowEvent::PointerScrolled`，`Interactive`）。
    ///
    /// 闸门与 [`Self::dispatch_pointer_down`] **同级**（`Operation::DispatchWheel` /
    /// `Interactive`）：先判权限，再落到实现 —— ⛔ 不是"滚轮可以少判一层"的旁路。
    /// 坐标是窗口逻辑坐标（与 [`Self::dispatch_pointer_move`] 同口径）；`delta_x` /
    /// `delta_y` 原样透传，**不取反**（上游 Flickable 自己处理符号，判据按其口径写）。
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
    /// 释放不是"可以少判一层"的旁路。
    fn dispatch_key_release(&mut self, key: KeyCode) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchKey)?;
        self.dispatch_key_release_impl(key)
    }

    /// 输入一串文本。闸门与 [`Self::dispatch_key_press`] **同级**（`Operation::DispatchKey` /
    /// `Interactive`）：先判权限，再落到实现 —— ⛔ 文本输入不是"可以少判一层"的旁路。
    ///
    /// ⚠ 规范 §12.4 点名的四条注入里**没有** `type_char`；名字与形状是本仓的工程裁决
    /// （`dispatch_key_press(key_code)` 只能表达\"按下某一个键\"，表达不了\"往焦点处打一串字\"），
    /// 因此控制面上那条方法的 `signature` 如实写明"规范里没有它"。
    /// 空串由控制面在到达这里之前拒绝（`-32602`）；这里不重复判空，免得两处口径漂移。
    fn type_char(&mut self, text: &str) -> Result<(), PortError> {
        self.authorize_here(Operation::DispatchKey)?;
        self.type_char_impl(text)
    }

    /// 注入一次带修饰键的组合。闸门与 [`Self::dispatch_key_press`] **同级**
    /// （`Interactive`）⇒ chord 不是"可以少判一层"的旁路。
    ///
    /// ⚠ 规范 §12.4 点名的四条注入里**没有** chord（`dispatch_key_press(key_code)` 表达不了
    /// 修饰位）；名字与形状是本仓的工程裁决，理由写在控制面那条方法的 `signature` 里。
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
    /// 先判权限，再落到实现。
    fn open_project(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        self.authorize_here(Operation::OpenProject)?;
        self.open_project_impl(path, save_first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{ControlNode, Role};

    /// 假端口：只记录"真实动作被调用了几次"。越权判据的关键在于**计数器必须保持 0**。
    #[derive(Default)]
    struct FakePort {
        permission: Permission,
        tree: ControlTree,
        calls: Vec<&'static str>,
        png: Vec<u8>,
    }

    impl FakePort {
        fn with(permission: Permission) -> Self {
            let mut tree = ControlTree::new();
            tree.insert(ControlNode::new(
                "track-0-fader",
                Role::parse("slider").expect("合法角色"),
                "轨道 0 推子",
            ))
            .expect("插入应当成功");
            Self {
                permission,
                tree,
                calls: Vec::new(),
                png: vec![0x89, b'P', b'N', b'G'],
            }
        }
    }

    impl UiTestPort for FakePort {
        fn permission(&self) -> Permission {
            self.permission
        }
        fn tree(&self) -> &ControlTree {
            &self.tree
        }
        fn capture_png(&self) -> Result<Vec<u8>, PortError> {
            Ok(self.png.clone())
        }
        fn read_property(&self, element_id: &str, name: &str) -> Result<String, PortError> {
            if !self.tree.contains(element_id) {
                return Err(PortError::UnknownElement {
                    id: element_id.to_owned(),
                });
            }
            Ok(format!("{name}=1.0"))
        }
        fn dispatch_pointer_down_impl(
            &mut self,
            _element_id: &str,
            _x_offset: f64,
            _y_offset: f64,
            _button: PointerButton,
        ) -> Result<(), PortError> {
            self.calls.push("pointer_down");
            Ok(())
        }
        fn dispatch_pointer_move_impl(&mut self, _x: f64, _y: f64) -> Result<(), PortError> {
            self.calls.push("pointer_move");
            Ok(())
        }
        fn dispatch_pointer_up_impl(&mut self, _button: PointerButton) -> Result<(), PortError> {
            self.calls.push("pointer_up");
            Ok(())
        }
        fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError> {
            self.calls.push("pointer_cancel");
            Ok(())
        }
        fn dispatch_key_press_impl(&mut self, _key: KeyCode) -> Result<(), PortError> {
            self.calls.push("key_press");
            Ok(())
        }
        fn switch_main_view_impl(&mut self, _view: &str) -> Result<(), PortError> {
            self.calls.push("switch_main_view");
            Ok(())
        }
        fn force_save_impl(&mut self) -> Result<(), PortError> {
            self.calls.push("force_save");
            Ok(())
        }
        fn reload_engine_impl(&mut self) -> Result<(), PortError> {
            self.calls.push("reload_engine");
            Ok(())
        }
        fn set_track_height_impl(
            &mut self,
            _element_id: &str,
            _height_px: u32,
        ) -> Result<(), PortError> {
            self.calls.push("set_track_height");
            Ok(())
        }
        fn open_project_impl(&mut self, _path: &str, _save_first: bool) -> Result<(), PortError> {
            self.calls.push("open_project");
            Ok(())
        }
    }

    /// 判据 1: 默认权限必须是 `ReadOnly`（§12.3 原文"默认只读层"），且操作→权限表逐条正确。
    #[test]
    fn default_permission_is_read_only_and_the_operation_table_is_exact() {
        assert_eq!(Permission::default(), Permission::ReadOnly);
        assert_eq!(Permission::ReadOnly.rank(), 0);
        assert!(Permission::Administrative.at_least(Permission::Interactive));
        assert!(!Permission::Interactive.at_least(Permission::Administrative));

        let expected = [
            (Operation::ReadTree, Permission::ReadOnly),
            (Operation::ReadProperty, Permission::ReadOnly),
            (Operation::CaptureScreenshot, Permission::ReadOnly),
            (Operation::DispatchPointer, Permission::Interactive),
            (Operation::DispatchWheel, Permission::Interactive),
            (Operation::DispatchKey, Permission::Interactive),
            (Operation::SetTrackHeight, Permission::Interactive),
            // `ui/dispatch_key_chord`（`ADR-0064`）与 `dispatch_key` 同一把闸门 ——
            // 判据 `chord_injection_shares_the_key_permission_gate` 逐字钉住这一点。
            (Operation::DispatchKeyChord, Permission::Interactive),
            (Operation::SwitchMainView, Permission::Administrative),
            (Operation::ForceSave, Permission::Administrative),
            (Operation::ReloadEngine, Permission::Administrative),
            (Operation::OpenProject, Permission::Administrative),
        ];
        assert_eq!(
            Operation::ALL.len(),
            expected.len(),
            "ALL 必须覆盖每一个操作"
        );
        for (operation, required) in expected {
            assert_eq!(operation.required_permission(), required, "{operation}");
        }
    }

    /// 判据 2: `ReadOnly` 下**每一个**写操作都必须被拒绝，且拒绝时**实现侧一次都没被调用**。
    ///
    /// 这条是"闸门只有一处"的证明：错误来自 [`authorize`]，而不是某个实现碰巧没做事。
    #[test]
    fn read_only_denies_every_write_and_never_reaches_the_impl() {
        let mut port = FakePort::with(Permission::ReadOnly);

        assert_eq!(
            port.dispatch_pointer_down("track-0-fader", 1.0, 2.0, PointerButton::Left),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchPointer,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        assert_eq!(
            port.dispatch_pointer_move(5.0, 5.0),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchPointer,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        assert_eq!(
            port.dispatch_pointer_up(PointerButton::Left),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchPointer,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        // 取消走的是**同一道** `DispatchPointer` 闸门（⛔ 不是少判一层的旁路）。
        assert_eq!(
            port.dispatch_pointer_cancel(),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchPointer,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        assert_eq!(
            port.dispatch_key_press(KeyCode::Tab),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchKey,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        assert_eq!(
            port.set_track_height("track-0-header", 96),
            Err(PortError::PermissionDenied {
                operation: Operation::SetTrackHeight,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        // 组合键与单键走**同一道** `Interactive` 闸门（⛔ 不是旁路）：
        // "每一个写操作都被拒绝"这句判据里必须含上新增的 `dispatch_key_chord`。
        assert_eq!(
            port.dispatch_key_chord(&KeyChord::new(
                ChordKey::Enter,
                KeyChordModifiers {
                    shift: true,
                    ..KeyChordModifiers::NONE
                },
            )),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchKeyChord,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        assert!(port.switch_main_view("arrangement").is_err());
        assert!(port.force_save().is_err());
        assert!(port.reload_engine().is_err());
        assert!(port.open_project("somewhere.yeban", true).is_err());
        assert!(
            port.calls.is_empty(),
            "越权时实现侧不得被调用: {:?}",
            port.calls
        );

        // 只读三件事仍然可用。
        assert_eq!(port.tree().len(), 1);
        assert_eq!(
            port.read_property("track-0-fader", "value").as_deref(),
            Ok("value=1.0")
        );
        assert!(!port.capture_png().expect("只读允许截图").is_empty());
    }

    /// 判据 3: `Interactive` 放行事件注入，但仍拒绝 `Administrative` 的四个操作。
    #[test]
    fn interactive_allows_injection_but_not_administration() {
        let mut port = FakePort::with(Permission::Interactive);
        port.dispatch_pointer_down("track-0-fader", 1.0, 2.0, PointerButton::Left)
            .expect("Interactive 应当允许指针注入");
        port.dispatch_pointer_move(3.0, 4.0)
            .expect("Interactive 应当允许指针移动");
        port.dispatch_pointer_up(PointerButton::Left)
            .expect("Interactive 应当允许指针释放");
        port.dispatch_pointer_cancel()
            .expect("Interactive 应当允许指针取消（与 up 同一道闸门）");
        port.dispatch_key_press(KeyCode::ShiftEnter)
            .expect("Interactive 应当允许键盘注入");
        port.set_track_height("track-0-header", 96)
            .expect("Interactive 应当允许设置行高（与事件注入同层）");
        assert_eq!(
            port.calls,
            [
                "pointer_down",
                "pointer_move",
                "pointer_up",
                "pointer_cancel",
                "key_press",
                "set_track_height"
            ]
        );

        assert_eq!(
            port.force_save(),
            Err(PortError::PermissionDenied {
                operation: Operation::ForceSave,
                required: Permission::Administrative,
                actual: Permission::Interactive,
            })
        );
        assert!(port.switch_main_view("session").is_err());
        assert!(port.reload_engine().is_err());
        assert!(port.open_project("somewhere.yeban", true).is_err());
    }

    /// 判据 4: `Administrative` 放行全部 11 个操作 —— 穷举，不抽样。
    #[test]
    fn administrative_allows_every_operation() {
        for operation in Operation::ALL {
            assert_eq!(
                authorize(Permission::Administrative, operation),
                Ok(()),
                "{operation} 在 Administrative 下必须放行"
            );
        }
        let mut port = FakePort::with(Permission::Administrative);
        port.switch_main_view("arrangement").expect("应当放行");
        port.force_save().expect("应当放行");
        port.reload_engine().expect("应当放行");
        port.open_project("somewhere.yeban", true)
            .expect("应当放行");
        assert_eq!(
            port.calls,
            [
                "switch_main_view",
                "force_save",
                "reload_engine",
                "open_project"
            ]
        );
    }

    /// 判据 5: `authorize` 是纯函数 —— 三级 × 11 操作共 33 组判定必须与 `rank` 比较完全一致，
    /// 且重复调用结果恒同（无状态、无环境依赖）。
    #[test]
    fn authorize_is_a_pure_total_function() {
        for permission in [
            Permission::ReadOnly,
            Permission::Interactive,
            Permission::Administrative,
        ] {
            for operation in Operation::ALL {
                let first = authorize(permission, operation);
                let second = authorize(permission, operation);
                assert_eq!(first, second, "authorize 必须无状态");
                let expected_ok = permission.at_least(operation.required_permission());
                assert_eq!(first.is_ok(), expected_ok, "{permission} × {operation}");
            }
        }
    }

    /// 判据 6: `[UI-TEST-002]` §12.4 点名的热键字面写法必须能解析，且解析/打印互逆。
    #[test]
    fn spec_named_hotkeys_round_trip() {
        for (raw, expected) in [
            ("Tab", KeyCode::Tab),
            ("Esc", KeyCode::Escape),
            ("Escape", KeyCode::Escape),
            ("Enter", KeyCode::Return),
            ("Shift+Enter", KeyCode::ShiftEnter),
            ("shift+enter", KeyCode::ShiftEnter),
            ("Space", KeyCode::Space),
            ("Backspace", KeyCode::Backspace),
            ("Alt", KeyCode::Alt),
            ("alt", KeyCode::Alt),
            ("Meta", KeyCode::Meta),
            ("Cmd", KeyCode::Meta),
            ("Delete", KeyCode::Delete),
            ("Left", KeyCode::ArrowLeft),
            ("ArrowRight", KeyCode::ArrowRight),
            ("Up", KeyCode::ArrowUp),
            ("Down", KeyCode::ArrowDown),
            ("a", KeyCode::Character('a')),
            ("7", KeyCode::Character('7')),
        ] {
            assert_eq!(KeyCode::parse(raw), Ok(expected), "解析 `{raw}`");
            assert_eq!(
                KeyCode::parse(&expected.as_str()),
                Ok(expected),
                "往返 `{raw}`"
            );
        }
        assert_eq!(
            KeyCode::parse("Tab+"),
            Err(PortError::UnknownKey {
                key: "Tab+".to_owned()
            })
        );
        assert_eq!(
            KeyCode::parse(""),
            Err(PortError::UnknownKey { key: String::new() })
        );
    }

    /// 判据 7: 找不到元素 / 没有几何时给出**具体**错误（而不是静默 return Ok）。
    #[test]
    fn unknown_element_is_reported_not_swallowed() {
        let port = FakePort::with(Permission::Administrative);
        assert_eq!(
            port.read_property("track-9-fader", "value"),
            Err(PortError::UnknownElement {
                id: "track-9-fader".to_owned()
            })
        );
    }

    /// 判据 8（`ui/dispatch_key_chord`）: 每个具名键都解析得回来、都有 `text`，
    /// 且 `text` 恰好是**一个**字符（chord 的落点是 `key_action(text, …)`，
    /// 而那一格的解析点只认单字符 —— 多字符会被当成"已上屏的文本"而整键丢弃）。
    #[test]
    fn every_named_chord_key_round_trips_and_carries_one_char() {
        for key in ChordKey::NAMED {
            let name = key.name();
            assert_eq!(ChordKey::parse(&name), Ok(key), "往返 `{name}`");
            let text = key.text();
            assert_eq!(
                text.chars().count(),
                1,
                "`{name}` 的 text 必须恰好一个字符, 实得 {text:?}"
            );
        }
        // 大小写与别名：`esc`/`Escape`、`Cmd` 风格的名字都能解析。
        assert_eq!(ChordKey::parse("ESCAPE"), Ok(ChordKey::Escape));
        assert_eq!(ChordKey::parse("up"), Ok(ChordKey::UpArrow));
        assert_eq!(ChordKey::parse("Right"), Ok(ChordKey::RightArrow));
        assert_eq!(ChordKey::parse("z"), Ok(ChordKey::Character('z')));
        // 拼错 / 多字符 / 裸修饰键名 ⇒ 如实拒绝，不静默当成某个字符。
        assert_eq!(
            ChordKey::parse("shift+z"),
            Err(PortError::UnknownKey {
                key: "shift+z".to_owned()
            })
        );
        assert_eq!(
            ChordKey::parse("shift"),
            Err(PortError::UnknownKey {
                key: "shift".to_owned()
            })
        );
    }

    /// 判据 9: chord 的**展示名**按 §2.2 的顺序拼（`Cmd` → `Ctrl` → `Alt` → `Shift`），
    /// 无修饰时没有前缀（`Z` 而不是 `+Z`）。
    #[test]
    fn chord_name_lists_modifiers_in_the_documented_order() {
        let all = KeyChordModifiers {
            shift: true,
            ctrl: true,
            alt: true,
            meta: true,
        };
        assert_eq!(
            KeyChord::new(ChordKey::Character('z'), all).name(),
            "Cmd+Ctrl+Alt+Shift+Z"
        );
        assert_eq!(
            KeyChord::new(
                ChordKey::Character('z'),
                KeyChordModifiers {
                    shift: true,
                    ..KeyChordModifiers::NONE
                }
            )
            .name(),
            "Shift+Z"
        );
        assert!(KeyChordModifiers::NONE.is_bare());
        assert!(!all.is_bare());
        assert_eq!(
            KeyChord::new(ChordKey::Enter, KeyChordModifiers::NONE).name(),
            "Enter"
        );
    }

    /// 判据 10: chord 与单键**同一层级**（`Interactive`），因此 `ReadOnly` 一律拒；
    /// 而默认实现（没有载体的执行面）如实报 `Rejected`，⛔ 不假装成功。
    #[test]
    fn chord_injection_shares_the_key_permission_gate() {
        let chord = KeyChord::new(
            ChordKey::Character('z'),
            KeyChordModifiers {
                shift: true,
                ..KeyChordModifiers::NONE
            },
        );
        assert_eq!(
            Operation::DispatchKeyChord.required_permission(),
            Operation::DispatchKey.required_permission(),
            "chord 不能比单键更低一层"
        );

        let mut read_only = FakePort::with(Permission::ReadOnly);
        assert_eq!(
            read_only.dispatch_key_chord(&chord),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchKeyChord,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );

        // `FakePort` 没有覆写 `dispatch_key_chord_impl` ⇒ 走到默认体（如实"没有载体"）。
        let mut interactive = FakePort::with(Permission::Interactive);
        let error = interactive
            .dispatch_key_chord(&chord)
            .expect_err("默认实现不该报告成功");
        assert!(
            matches!(error, PortError::Rejected { .. }),
            "默认实现应如实拒绝, 实得 {error:?}"
        );
    }

    #[test]
    fn type_char_uses_the_dispatch_key_gate_and_reports_no_carrier_by_default() {
        // 闸门与 `dispatch_key_press` 同级（`Operation::DispatchKey` / `Interactive`）。
        assert_eq!(
            Operation::DispatchKey.required_permission(),
            Permission::Interactive
        );
        let mut read_only = FakePort::with(Permission::ReadOnly);
        assert_eq!(
            read_only.type_char("hi"),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchKey,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );

        // `FakePort` 没有覆写 `type_char_impl` ⇒ 走到默认体（如实"没有载体")。
        let mut interactive = FakePort::with(Permission::Interactive);
        let error = interactive
            .type_char("hi")
            .expect_err("默认实现不该报告成功");
        assert!(
            matches!(error, PortError::Rejected { .. }),
            "默认实现应如实拒绝, 实得 {error:?}"
        );
    }

    /// 覆写 `dispatch_wheel_impl` 的执行面：把 (坐标, delta) 如实记进 `calls` 的并行表。
    struct WheelPort {
        permission: Permission,
        wheel: std::cell::RefCell<Vec<(f64, f64, f64, f64)>>,
    }

    impl WheelPort {
        fn with(permission: Permission) -> Self {
            Self {
                permission,
                wheel: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl UiTestPort for WheelPort {
        fn permission(&self) -> Permission {
            self.permission
        }
        fn tree(&self) -> &ControlTree {
            // wheel 判据不读树，给一个空树占位。
            static EMPTY: std::sync::OnceLock<ControlTree> = std::sync::OnceLock::new();
            EMPTY.get_or_init(ControlTree::new)
        }
        fn capture_png(&self) -> Result<Vec<u8>, PortError> {
            Ok(Vec::new())
        }
        fn read_property(&self, _element_id: &str, _name: &str) -> Result<String, PortError> {
            Ok(String::new())
        }
        fn dispatch_pointer_down_impl(
            &mut self,
            _element_id: &str,
            _x_offset: f64,
            _y_offset: f64,
            _button: PointerButton,
        ) -> Result<(), PortError> {
            Ok(())
        }
        fn dispatch_pointer_move_impl(&mut self, _x: f64, _y: f64) -> Result<(), PortError> {
            Ok(())
        }
        fn dispatch_pointer_up_impl(&mut self, _button: PointerButton) -> Result<(), PortError> {
            Ok(())
        }
        fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError> {
            Ok(())
        }
        fn dispatch_wheel_impl(
            &self,
            x: f64,
            y: f64,
            delta_x: f64,
            delta_y: f64,
        ) -> Result<(), PortError> {
            self.wheel.borrow_mut().push((x, y, delta_x, delta_y));
            Ok(())
        }
        fn dispatch_key_press_impl(&mut self, _key: KeyCode) -> Result<(), PortError> {
            Ok(())
        }
        fn switch_main_view_impl(&mut self, _view: &str) -> Result<(), PortError> {
            Ok(())
        }
        fn force_save_impl(&mut self) -> Result<(), PortError> {
            Ok(())
        }
        fn reload_engine_impl(&mut self) -> Result<(), PortError> {
            Ok(())
        }
        fn set_track_height_impl(
            &mut self,
            _element_id: &str,
            _height_px: u32,
        ) -> Result<(), PortError> {
            Ok(())
        }
        fn open_project_impl(&mut self, _path: &str, _save_first: bool) -> Result<(), PortError> {
            Ok(())
        }
    }

    /// T-FIX-1512 判据①：滚轮走自己的 `Interactive` 闸门；非 Interactive 一律拒绝且
    /// 到不了实现。授权后 delta 原样透传（不取反、不改序）。
    #[test]
    fn wheel_injection_uses_its_own_interactive_gate_and_passes_delta_through() {
        // 红对照：ReadOnly 节点调滚轮 ⇒ 与指针同一层拒绝，operation 名如实为 dispatch_wheel。
        let denied = WheelPort::with(Permission::ReadOnly);
        assert_eq!(
            denied.dispatch_wheel(10.0, 20.0, -3.0, 84.0),
            Err(PortError::PermissionDenied {
                operation: Operation::DispatchWheel,
                required: Permission::Interactive,
                actual: Permission::ReadOnly,
            })
        );
        assert!(denied.wheel.borrow().is_empty(), "被拒的滚轮绝不许到达实现");

        // 绿：`Interactive` 送达，坐标与 delta 逐字透传（含符号）。
        let ok = WheelPort::with(Permission::Interactive);
        ok.dispatch_wheel(10.5, 20.5, -84.0, 96.0)
            .expect("Interactive 必须放行");
        assert_eq!(
            *ok.wheel.borrow(),
            vec![(10.5, 20.5, -84.0, 96.0)],
            "滚轮参数必须逐字透传，不取反、不换序"
        );
    }

    /// T-FIX-1512 判据②（红对照）：没有实现载体的执行面如实 `Rejected`，绝不静默成功。
    #[test]
    fn wheel_default_impl_is_rejected_not_silent_success() {
        let no_carrier = FakePort::with(Permission::Interactive);
        let error = no_carrier
            .dispatch_wheel(0.0, 0.0, 0.0, 1.0)
            .expect_err("默认实现必须拒绝");
        assert!(
            matches!(error, PortError::Rejected { .. }),
            "未实现的滚轮入口必须如实拒绝, 实得 {error:?}"
        );
    }
}
