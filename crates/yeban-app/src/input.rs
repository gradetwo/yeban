//! 键盘快捷键 + 输入法 (IME) 合成态屏蔽的**纯 Rust 状态机**。
//!
//! 规范来源 (Normative):
//! - `[UI-A11Y-001]` UI/UX 规范 §7.1「全键盘热键映射规范 (Physical Scancode Binding)」:
//!   绑定基于**物理扫描码**, 避免输入法与键盘布局切换产生键位漂移。
//!   ⚠ **GUI 路径做不到这一条**（Slint 的 `KeyEvent` 没有物理码）⇒ 按 `N2` 裁决 **(1)**
//!   （`docs/ledger/open-questions.md` 问题 1）：**GUI 绑逻辑键**
//!   ([`LogicalKey`] / [`InputContext::resolve_logical`])，**无头端口保留物理码判据**
//!   ([`PhysicalKey`] / [`InputContext::resolve`])。两条入口共用**同一张**策略表。
//! - `[UI-A11Y-002]` §7.2「输入法 IME 候选词保护规范」: 合成态 (`is_composing == true`) 下
//!   **必须彻底拦截 `Space`/`B`/`Z` 等全部单键快捷键的冒泡分发**。
//! - 规范 §2.2「`Tab` 键焦点隔离 (MUST)」: 焦点在主工作区画布时 `Tab` 切视图;
//!   焦点在文本输入框内时 `Tab` **严格保留**标准文本表单焦点轮转语义。
//! - `[UI-A11Y-003]` §7.3: 焦点流转遵循严密 Tab 序列 —— 所以非画布焦点下
//!   `Tab` 一律 `PassThrough`, 由焦点系统决定去哪。
//!
//! ## 为什么是纯 Rust, 不依赖 Slint
//!
//! 1. 本机纪律禁止编译 Slint, 而这条规范是最容易写错、最值得有测试的一条;
//!    把它做成零依赖状态机, 测试就能在任何机器上跑 (CI 的 `-p yeban-app` 腿)。
//! 2. Slint 侧的 `FocusScope` / `TextInput` 绑定只是**事件来源**。真正的"哪个键在当前
//!    IME 状态下应该做什么"是一个策略表, 策略表属于业务逻辑, 不属于表现层。
//!    宿主把 Slint 的按键事件解析成 [`LogicalKey`] + [`Modifiers`], 再问
//!    [`InputContext::resolve_logical`]；能拿到物理键身份的那条路（无头端口）走
//!    [`InputContext::resolve`], 两者跑的是同一张表。
//!
//! ## 三条被显式编码进来的策略决定 (规范没写的部分)
//!
//! | 情形 | 决定 | 理由 |
//! | :-- | :--- | :--- |
//! | 文本输入框聚焦 + **非**合成态, 按 `Cmd/Ctrl+Z` | `PassThrough` (给文本框做文本撤销) | 文本框里的撤销语义应当是"撤销这次输入"。规范只说了 `Tab` 与单键, 没规定组合键; 取"不劫持文本编辑"的方向。 |
//! | 文本输入框聚焦, 按 `F5`/`F6` | 仍然切视图 | 规范称 `F5`/`F6` 为"全局无冲突备选快捷键", 且输入法不消费功能键。 |
//! | 合成态, 按任何非 `F5`/`F6` 的键 | `ConsumedByIme` | 规范要求"彻底拦截"; 与其逐个键列白名单, 不如整体拦截 —— 漏掉一个键的代价是误播走带。 |
//!
//! 第二条与第三条属于对规范的解释, 已登记在 `docs/ledger/ui-shell-notes.md` 的 needs 里。

/// 键盘焦点当前落在哪一类控件上。
///
/// 只需要三类: 键盘策略只关心"是不是文本域"与"是不是主工作区画布"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// 主工作区画布 (Session 矩阵 / Arrangement 时间轴)。规范 §2.2 里 `Tab` 唯一生效的地方。
    MainCanvas,
    /// 文本输入框 (音轨重命名 / 搜索框 / 时间码数值敲入 / 歌词)。`[UI-A11Y-002]` 的防护对象。
    TextInput,
    /// 其余控件 (推子、旋钮、标签)。单键热键仍生效, 但 `Tab` 交给焦点系统。
    Other,
}

/// 修饰键状态。两条入口共用它：物理码入口跟着扫描码绑定，GUI 路径跟着 Slint 的
/// `KeyboardModifiers`（macOS 上 Slint 把 `Cmd` 映射到 `control`、`Ctrl` 映射到 `meta`，
/// 因此"命令键"一律问 [`Modifiers::command`] 而不是只看一个字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// 左/右 `Ctrl`。
    pub ctrl: bool,
    /// 左/右 `Shift`。
    pub shift: bool,
    /// 左/右 `Alt` (macOS 上为 `Option`)。
    pub alt: bool,
    /// `Cmd` (macOS) / `Super` / `Win`。
    pub meta: bool,
}

impl Modifiers {
    /// 无任何修饰键 —— 即规范里说的"单键快捷键"。
    #[must_use]
    pub const fn none() -> Self {
        Self {
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
        }
    }

    /// 仅 `Ctrl`。
    #[must_use]
    pub const fn ctrl() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: false,
            meta: false,
        }
    }

    /// 仅 `Cmd`/`Super`。
    #[must_use]
    pub const fn meta() -> Self {
        Self {
            ctrl: false,
            shift: false,
            alt: false,
            meta: true,
        }
    }

    /// `Ctrl` + `Shift`。
    #[must_use]
    pub const fn ctrl_shift() -> Self {
        Self {
            ctrl: true,
            shift: true,
            alt: false,
            meta: false,
        }
    }

    /// `Ctrl` + `Shift` + `Alt`（片段毫秒微移的 0.1 ms 那一格）。
    #[must_use]
    pub const fn ctrl_shift_alt() -> Self {
        Self {
            ctrl: true,
            shift: true,
            alt: true,
            meta: false,
        }
    }

    /// `Cmd`/`Super` + `Shift`。
    #[must_use]
    pub const fn meta_shift() -> Self {
        Self {
            ctrl: false,
            shift: true,
            alt: false,
            meta: true,
        }
    }

    /// `Cmd`/`Super` + `Shift` + `Alt`（片段毫秒微移的 0.1 ms 那一格，逻辑键入口）。
    #[must_use]
    pub const fn meta_shift_alt() -> Self {
        Self {
            ctrl: false,
            shift: true,
            alt: true,
            meta: true,
        }
    }

    /// `Ctrl` + `Alt`。
    #[must_use]
    pub const fn ctrl_alt() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: true,
            meta: false,
        }
    }

    /// 仅 `Shift`。
    #[must_use]
    pub const fn shift() -> Self {
        Self {
            ctrl: false,
            shift: true,
            alt: false,
            meta: false,
        }
    }

    /// 仅 `Alt`。
    #[must_use]
    pub const fn alt() -> Self {
        Self {
            ctrl: false,
            shift: false,
            alt: true,
            meta: false,
        }
    }

    /// 规范表格里的 `Cmd / Ctrl` —— macOS 用 `Cmd`, 其余平台用 `Ctrl`。
    #[must_use]
    pub const fn command(self) -> bool {
        self.ctrl || self.meta
    }

    /// 一个修饰键都没按。
    #[must_use]
    pub const fn is_bare(self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.meta
    }
}

/// 物理按键 (扫描码语义)。
///
/// 只列 `[UI-A11Y-001]` 表格里真实出现过的键, 加上 `Delete`/`Backspace`
/// (规范写在同一格里)。没有映射的键由宿主直接丢弃, 不进本状态机。
///
/// **谁用它**：无头测试端口 (`live_surface.rs` 的 `physical_key_of`)、`undo.rs` 的
/// `perform_key`、以及本模块的判据 —— 也就是"能拿到物理键身份"的那条路。
/// GUI 路径拿不到 (Slint 的 `KeyEvent` 只有 `text`)，见 [`LogicalKey`] 与 `N2` 裁决。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicalKey {
    /// `Space` —— 播放 / 暂停。
    Space,
    /// `Tab` —— 视图切换 (仅画布聚焦)。
    Tab,
    /// `Esc` —— 放弃 AI 建议 / 取消拖拽。
    Escape,
    /// `Enter` —— 与 `Shift` 组合才是 AI 采纳。
    Enter,
    /// `Backspace` —— 删除选区。
    Backspace,
    /// `Delete` —— 删除选区。
    Delete,
    /// `F2` —— 对选中轨道进入内联重命名（T-FIX-1481）。
    F2,
    /// `F3` —— 直达控制台「设备堆叠」标签（**界面决定**，⛔ 规范未点名）。
    F3,
    /// `F5` —— 直达 Session 视图。
    F5,
    /// `F6` —— 直达 Arrangement 视图。
    F6,
    /// `F7` —— 直达控制台「钢琴卷帘」标签（**界面决定**，⛔ 规范未点名）。
    F7,
    /// `F8` —— 直达控制台「调音台」标签（同上）。
    F8,
    /// `F9` —— 直达控制台「设备效果链」标签（同上）。
    F9,
    /// `F10` —— 与 `Shift` 组合打开轨道右键菜单（T-FIX-1481，Shift+F10 标准上下文菜单键）。
    F10,
    /// `B` —— 选择/铅笔工具快速切换。
    KeyB,
    /// `Z` —— 缩放聚焦 / `Shift+Z` 恢复全曲总览。
    KeyZ,
    /// `H` —— 与 `Cmd/Ctrl+Shift` 组合呼出时光机。
    KeyH,
    /// `D` —— 与 `Cmd/Ctrl` 组合把选中的音符复制到下一格（右移一个吸附网格）。
    KeyD,
    /// `M` —— 与 `Cmd/Ctrl+Alt` 组合最大化/还原底部控制台；裸键拨选中轨静音。
    KeyM,
    /// `S` —— 裸键拨选中轨独奏；与 `Cmd/Ctrl` 组合保存当前工程。
    KeyS,
    /// `N` —— 与 `Cmd/Ctrl+Alt` 组合拨**节拍器**开关（`[ARCH-RT-001]`）。
    KeyN,
    /// `O` —— 与 `Cmd/Ctrl` 组合打开工程。
    KeyO,
    /// `R` —— 裸键拨**录制**开 / 关（走带「录音」按钮的键盘入口，界面决定）。
    KeyR,
    /// `A` —— 与 `Cmd/Ctrl+Alt` 组合展开 / 收起 AI 抽屉（走带 `transport-ai-drawer-button`
    /// 的键盘入口，界面决定）。
    KeyA,
    /// `F` —— 与 `Cmd/Ctrl` 组合把**键盘焦点交给左栏搜索框**（D-UI-18，界面决定）。
    KeyF,
    /// `K` —— 与 `Cmd/Ctrl` 组合打开命令面板（T-FIX-1164 / T-FIX-2002032，界面决定）。
    KeyK,
    /// `X` —— 混音台视图切换（Logic Pro 对齐）。
    KeyX,
    /// `V` —— 与 `Cmd/Ctrl` 组合粘贴剪贴板（`Shift+V` 之外的裸 V 不占键）。
    KeyV,
    /// `Y` —— 与 `Cmd/Ctrl` 组合重做（Windows / Linux 惯例；macOS 仍用 `Cmd+Shift+Z`）。
    KeyY,
    /// `E` —— 编辑器视图切换（Logic Pro 对齐）。
    KeyE,
    /// `P` —— 钢琴卷帘视图切换（Logic Pro 对齐）。
    KeyP,
    /// `T` —— 与 `Cmd/Ctrl` 组合在光标处切分选中的剪辑 (Logic Pro 对齐)。
    KeyT,
    /// `C` —— 走带循环开/关 (Logic Pro 对齐)。
    KeyC,
    /// `=` —— 时间轴横向放大 (Zoom In)。
    Equal,
    /// `-` —— 时间轴横向缩小 (Zoom Out)。
    Minus,
    /// `1`–`5` —— 卷帘工具矩阵。
    Digit(u8),
    /// `[` —— 切到主线版本试听。
    BracketLeft,
    /// `]` —— 切到 AI 提案分支试听。
    BracketRight,
    /// `↑` —— `[UI-NOTE-005]` §3.5 项 2（半音 / `Shift` 八度移调）。
    UpArrow,
    /// `↓` —— 同上。
    DownArrow,
    /// `←` —— `[UI-NOTE-005]` §3.5 项 1（网格平移 / `Alt` 1 tick）。
    LeftArrow,
    /// `→` —— 同上。
    RightArrow,
}

impl PhysicalKey {
    /// 全部变体，**声明顺序**（`Digit` 用 `Digit(0)` 代表，判据按 `0..=9` 展开
    /// 覆盖 10 个数字键；`Digit(0)` 本身解析成 `PassThrough`，不进判据）。
    ///
    /// ⭐ T-FIX-2003219：`parser_census()` 与判据（`tests/shortcut_coverage.rs`）
    /// 要"穷举每一个物理键" —— 以前没有这份清单，覆盖面只能靠数 `impl` 里
    /// 的 `match` 臂。新增变体（例如 `KeyK`）时：这里不加，判据
    /// `census_list_covers_every_physical_key_variant` **在编译期就红**
    /// （穷尽 `match` 缺臂），不靠人记得同步。
    pub const ALL: &[Self] = &[
        Self::Space,
        Self::Tab,
        Self::Escape,
        Self::Enter,
        Self::Backspace,
        Self::Delete,
        Self::F2,
        Self::F3,
        Self::F5,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::F10,
        Self::KeyB,
        Self::KeyZ,
        Self::KeyH,
        Self::KeyD,
        Self::KeyM,
        Self::KeyS,
        Self::KeyN,
        Self::KeyO,
        Self::KeyR,
        Self::KeyA,
        Self::KeyF,
        Self::KeyK,
        Self::KeyX,
        Self::KeyE,
        Self::KeyP,
        Self::KeyT,
        Self::KeyC,
        Self::KeyV,
        Self::KeyY,
        Self::Equal,
        Self::Minus,
        Self::Digit(0),
        Self::BracketLeft,
        Self::BracketRight,
        Self::UpArrow,
        Self::DownArrow,
        Self::LeftArrow,
        Self::RightArrow,
    ];

    /// 物理键 → 它"打出来"的那个逻辑键（**唯一的**桥）。
    ///
    /// 存在的理由只有一个：[`InputContext::resolve`]（物理码入口）与
    /// [`InputContext::resolve_logical`]（GUI 的逻辑键入口）必须跑**同一张**快捷键策略表，
    /// 否则两个入口迟早分叉。它不是"布局换算"：`KeyZ` 在任何布局下都映射到逻辑 `z`，
    /// 因此物理码入口的语义（"这个键位"）一位没变 —— 变的是策略表用哪套词表写下来。
    ///
    /// `Digit(d)` 只对 `0..=9` 有意义（本模块的判据与端口都只用这个范围）；
    /// 超出的值映射到一个**不可能是快捷键**的字符，于是如实落到 `PassThrough`，不回绕、不 panic。
    #[must_use]
    pub fn logical(self) -> LogicalKey {
        match self {
            Self::Space => LogicalKey::Space,
            Self::Tab => LogicalKey::Tab,
            Self::Escape => LogicalKey::Escape,
            Self::Enter => LogicalKey::Enter,
            Self::Backspace => LogicalKey::Backspace,
            Self::Delete => LogicalKey::Delete,
            Self::F2 => LogicalKey::F2,
            Self::F3 => LogicalKey::F3,
            Self::F5 => LogicalKey::F5,
            Self::F6 => LogicalKey::F6,
            Self::F7 => LogicalKey::F7,
            Self::F8 => LogicalKey::F8,
            Self::F9 => LogicalKey::F9,
            Self::F10 => LogicalKey::F10,
            Self::KeyB => LogicalKey::Character('b'),
            Self::KeyZ => LogicalKey::Character('z'),
            Self::KeyH => LogicalKey::Character('h'),
            Self::KeyD => LogicalKey::Character('d'),
            Self::KeyM => LogicalKey::Character('m'),
            Self::KeyS => LogicalKey::Character('s'),
            Self::KeyN => LogicalKey::Character('n'),
            Self::KeyO => LogicalKey::Character('o'),
            Self::KeyR => LogicalKey::Character('r'),
            Self::KeyA => LogicalKey::Character('a'),
            Self::KeyF => LogicalKey::Character('f'),
            Self::KeyK => LogicalKey::Character('k'),
            Self::KeyX => LogicalKey::Character('x'),
            Self::KeyE => LogicalKey::Character('e'),
            Self::KeyP => LogicalKey::Character('p'),
            Self::KeyT => LogicalKey::Character('t'),
            Self::KeyC => LogicalKey::Character('c'),
            Self::KeyV => LogicalKey::Character('v'),
            Self::KeyY => LogicalKey::Character('y'),
            Self::Equal => LogicalKey::Character('='),
            Self::Minus => LogicalKey::Character('-'),
            Self::Digit(digit) => {
                LogicalKey::Character(char::from_digit(u32::from(digit), 10).unwrap_or('\u{0}'))
            }
            Self::BracketLeft => LogicalKey::Character('['),
            Self::BracketRight => LogicalKey::Character(']'),
            Self::UpArrow => LogicalKey::UpArrow,
            Self::DownArrow => LogicalKey::DownArrow,
            Self::LeftArrow => LogicalKey::LeftArrow,
            Self::RightArrow => LogicalKey::RightArrow,
        }
    }
}

/// **逻辑键** —— GUI 路径的键表示（`N2` 裁决 **(1)**）。
///
/// ## 为什么需要第二个键类型
///
/// `[UI-A11Y-001]` 的绑定基于**物理扫描码**，而 Slint 的公开按键事件里**没有物理码**：
/// `KeyEvent { text, modifiers, repeat }`（`i-slint-common-1.18.1/builtin_structs.rs:104-108`）
/// 只有 `text`。GUI 因此**只能**绑逻辑键 —— 这正是 `docs/ledger/open-questions.md` 问题 1
/// 的 `N2` 裁决：**GUI 绑逻辑键，无头端口保留物理码判据**，残余（逻辑绑定表达不了的
/// 与布局无关的意图）写在 `docs/ledger/app-projection-notes.md` 的 `N2` 行里。
///
/// ## 它是什么、不是什么
///
/// - 它是 [`InputContext::resolve_logical`] 的输入，也是**唯一**从 Slint 的
///   `event.text` 解析出来的词表（[`Self::from_text`]）。
/// - 它**不是**"把物理键翻译掉"：物理码入口原样保留（[`PhysicalKey::logical`] 只是让两条
///   入口共用一张策略表）。
/// - 可打印键统一**小写化**，组合由**修饰位**表达（`Cmd+Shift+Z` 的 `text` 是 `"Z"`，
///   修饰位带 `shift`）。Shift 之后**变了字符**的键（美式布局的 `Shift+1` = `"!"`）不会被
///   折回未 Shift 的键位 —— 那是"逻辑绑定表达不了与布局无关的意图"的真实残余，写在
///   `docs/ledger/app-projection-notes.md` 的 `N2` 行，不在这里假装它不存在。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalKey {
    /// `Space`（Slint 的 `event.text == " "`）。
    Space,
    /// `Tab`（`"\t"`）。
    Tab,
    /// `Esc`（`"\u{1b}"`）。
    Escape,
    /// `Enter`/`Return`（`"\n"`）。
    Enter,
    /// `Backspace`（`"\u{8}"`）。
    Backspace,
    /// `Delete`（`"\u{7f}"`）。
    Delete,
    /// `F2`（`"\u{f705}"`）—— 进入轨道内联重命名。
    F2,
    /// `F3`（`"\u{f706}"`）—— 直达控制台「设备堆叠」标签。
    F3,
    /// `F5`（`"\u{f708}"`）—— 直达 Session 视图。
    F5,
    /// `F6`（`"\u{f709}"`）—— 直达 Arrangement 视图。
    F6,
    /// `F7`（`"\u{f70a}"`）—— 直达控制台「钢琴卷帘」标签。
    F7,
    /// `F8`（`"\u{f70b}"`）—— 直达控制台「调音台」标签。
    F8,
    /// `F9`（`"\u{f70c}"`）—— 直达控制台「设备效果链」标签。
    F9,
    /// `F10`（`"\u{f70d}"`）—— `Shift+F10` 打开轨道右键菜单。
    F10,
    /// `↑`（`"\u{f700}"`）—— `[UI-NOTE-005]` §3.5 项 2：半音移调 / `Shift` 八度。
    UpArrow,
    /// `↓`（`"\u{f701}"`）—— 同上，向下。
    DownArrow,
    /// `←`（`"\u{f702}"`）—— `[UI-NOTE-005]` §3.5 项 1：沿网格平移 / `Alt` 1 tick。
    LeftArrow,
    /// `→`（`"\u{f703}"`）—— 同上，向右。
    RightArrow,
    /// 可打印键（**已小写化**；`[`/`]`/数字/字母都在这里）。
    Character(char),
}

impl LogicalKey {
    /// Slint 的 `KeyEvent.text` → 逻辑键（**唯一**的解析点）。
    ///
    /// 非打印键用 Slint 的私有区 / 控制字符表示，取值表在
    /// `i-slint-common-1.18.1/key_codes.rs` 的 `for_each_keys!`（`Space` 就是普通空格）。
    /// 返回 `None` = 这一串 `text` 不代表一次可绑定的按键（多字符文本、裸修饰键、
    /// 尚未接线的键）⇒ 宿主**不消费**它，交给焦点系统。
    ///
    /// `[UI-NOTE-005]` 的四条方向键**已接线**（2026-10-13）：Slint 用私有区
    /// `\u{f700}`–`\u{f703}` 表示 `↑`/`↓`/`←`/`→`（`i-slint-common-1.18.1/key_codes.rs:56-59`），
    /// 它们与可打印键一样只是 `event.text` 的一个取值，因此解析点仍然只有这里一处。
    ///
    /// 刻意**不**把 Shift 后的符号折回未 Shift 的键位：`"!"` 只可能是 `Character('!')`
    /// （策略表里没有它 ⇒ `PassThrough`），不会变成 `"1"`。理由见类型文档的残余说明。
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        let first = chars.next()?;
        if chars.next().is_some() {
            // 一次按键只携带一个字符；多字符不是按键（例如已经上屏的文本）。
            return None;
        }
        Some(match first {
            '\u{0008}' => Self::Backspace,
            '\u{0009}' => Self::Tab,
            // ⭐ T-FIX-2003220：`'\u{0019}'` = **Backtab**（Shift+Tab）。
            // 它和 `'\u{0009}'` 是**两个不同的字符**，却是**同一个物理键**：
            // `i-slint-common-1.18.1/key_codes.rs:33/36` 的 `for_each_keys!` 表里
            // 两者并排给出（`'\u{0009}' # Tab`、`'\u{0019}' # Backtab`），
            // `ui/app.slint` 的 `tab-back` 也正是靠 `event.text == "\u{0019}"` 认它。
            //
            // 修前这里**没有这一格** ⇒ 回退到下面的 `_ => return None` ⇒ 宿主把它
            // 判成"不是可绑定按键"、不消费。后果是 `resolve_logical` 第 5 步那条
            // `Key::Tab if modifiers.shift => SelectConsoleTab { index: 2 }`
            // **永远不可达** —— 命令面板的 `tab-devices` 与菜单都在承诺一个按不出来的键
            // （T-FIX-356 债，本单清偿）。
            //
            // 折回 `Tab` 是有意的：Shift 位由 `event.modifiers` 独立携带（Backtab 只可能
            // 由 Shift+Tab 产生，那时 `modifiers.shift` 必为真），所以第 5 步照常分派；
            // 不带 Shift 的 `'\u{0009}'` 仍走第 6 步的 `ToggleView`，两条语义互不影响。
            '\u{0019}' => Self::Tab,
            '\u{000a}' => Self::Enter,
            '\u{001b}' => Self::Escape,
            '\u{007f}' => Self::Delete,
            '\u{f700}' => Self::UpArrow,
            '\u{f701}' => Self::DownArrow,
            '\u{f702}' => Self::LeftArrow,
            '\u{f703}' => Self::RightArrow,
            '\u{f705}' => Self::F2,
            '\u{f706}' => Self::F3,
            '\u{f708}' => Self::F5,
            '\u{f709}' => Self::F6,
            '\u{f70a}' => Self::F7,
            '\u{f70b}' => Self::F8,
            '\u{f70c}' => Self::F9,
            '\u{f70d}' => Self::F10,
            ' ' => Self::Space,
            printable if printable.is_ascii_graphic() => {
                Self::Character(printable.to_ascii_lowercase())
            }
            _ => return None,
        })
    }

    /// `Ctrl`/`Cmd` + 字母在**某些后端**给出的 `event.text` 是控制字符而不是字母本身。
    ///
    /// `Ctrl+S` 在 Windows（`WM_CHAR`）与 winit/GTK 的若干路径上落到 `\u{0013}`；
    /// 另一些后端（Slint 的 `s` 字面形态）直接给 `"s"`。基线只走 [`Self::from_text`]
    /// ⇒ 前一种形态返回 `None`、宿主不消费，于是 `Ctrl+S` **静默失效**：
    /// 文件不写、状态栏也不报（ISS-MX4RG0V5-DC99AB 的读数）。
    ///
    /// ## 只折回"字母控制码"，且排除 Slint 自己的码位
    ///
    /// 折回规则是 ASCII 惯例 `U+0001..=U+001A ⇒ 'a'..='z'`；但 Slint 的
    /// `i-slint-common-1.18.1/key_codes.rs` **把同一段码位**留给了裸修饰键
    /// （`\u{10}` Shift / `\u{11}` Control / `\u{12}` Alt / `\u{13}` AltGr /
    /// `\u{14}` CapsLock / `\u{15}` ShiftR / `\u{16}` ControlR / `\u{17}` Meta /
    /// `\u{18}` MetaR）⇒ 这九个码位**一律不折回**，`\b`/`\t`/`\n`/`\x1b` 也不折回
    /// （它们已由 `from_text` 单独接线）。
    ///
    /// ⚠ 本函数**不猜修饰位**：调用方（`host::wire_keys` 的 `key-action`）只在
    /// `ctrl || meta` 且**没有** `alt` 时才用它 —— `AltGr` 正是 `\u{0013}` 的另一个
    /// 身份，带 `alt` 的按键不许被折成字母去触发快捷键。
    ///
    /// ⚠ 文本域聚焦时仍由 `resolve_logical` 先返回 `PassThrough`（原生 `Ctrl+A` 全选
    /// 照旧）：折回只发生在**字符**这一层，不改变策略表的优先级。
    #[must_use]
    pub fn from_ctrl_letter_text(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        let first = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        let code = u32::from(u8::try_from(u32::from(first)).ok()?);
        // Slint 的修饰键 / 已接线控制键码位（见 `i-slint-common-1.18.1/key_codes.rs:40-53`）。
        // `0x13` 是这里**唯一**允许折回的例外：它既是 Slint 表里的 `AltGr`（文本裸按，
        // 带 `alt` ⇒ 调用方会拒它），也是 Windows / winit 给 `Ctrl+S` 的控制码 `DC3`
        // （带 `ctrl`、无 `alt`）。两者靠修饰位分开，靠的是调用方那道门（见上）。
        const NOT_A_LETTER: [u32; 11] = [
            0x08, 0x09, 0x0a, 0x10, 0x11, 0x12, 0x14, 0x15, 0x16, 0x17, 0x18,
        ];
        if !(0x01..=0x1a).contains(&code) || NOT_A_LETTER.contains(&code) || code == 0x1b {
            return None;
        }
        Some(Self::Character(char::from(b'a' + (code - 1) as u8)))
    }
}

/// `[UI-NOTE-003]` 左键**拖拽**在该工具下的语义（规范矩阵的"左键拖拽"列）。
///
/// 与 [`ToolClick`] 一样只做**分类**（分类本身不是实现）。
///
/// ## 消费现状（**逐变体**，因为"整列都未接线"曾经是**不成立**的说法）
///
/// | 变体 | 生产消费者 |
/// | :--- | :--- |
/// | [`ToolDrag::MoveNote`] | **已接线**：`host::begin_note_drag` 的工具门（`crates/yeban-app/src/host.rs`）—— `Tool::drag()` 的第一个生产调用点 |
/// | [`ToolDrag::AdjustVelocity`] | **已接线**：`host::begin_velocity_drag` 的工具门 + `host::commit_velocity_drag`（松手**一个** `Op::ModifyNoteVelocity`） |
/// | [`ToolDrag::SliceAcross`] | **已接线**：`host::begin_sweep_drag` / `host::commit_sweep_drag`（拖过位置切分，整次手势**一个**批提交） |
/// | [`ToolDrag::EraseSweep`] | **已接线**：`host::begin_sweep_drag` / `host::commit_sweep_drag`（扫过的音符一次批删） |
/// | [`ToolDrag::ResizeDuration`] | **已接线**：`host::begin_note_drag` 的工具门 + `host::commit_note_drag` 的 `is_resize` 分支（经 `note_drag_resize_ops_for` 提交**一个** `Op::SetNoteTiming`；拉长越界同批扩展）；活窗口判据 `tests/aether_real_project_live.rs` [N9]（`real_project_import_edit_and_mix_in_a_live_window`） |
///
/// ⇒ 左键拖拽列**五格均有生产消费者**；判据 `move_arm_e_...`（在
/// `tests/roll_edit_tools.rs`）钉住前两格在 `src/input.rs` **之外**各有生产消费者，
/// 其余三格的落点由本表与活窗口 [N9] 判据看守（⛔ 不再有“整列死代码”的口径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDrag {
    /// 移动音符位置与音高（选择工具；Shift 微移 / Alt 复制是**辅助键**列的事）。
    ///
    /// **已接线**：`host::begin_note_drag`（工具门）+ `host::commit_note_drag`
    /// （松手恰好一个原子 `Op::MoveNote`）。辅助键**故意不读** —— `Shift` / `Alt` 的语义
    /// 与 `[UI-NOTE-005]` 冲突未裁决（`Alt` = 1 tick vs `Alt` = 复制）。
    MoveNote,
    /// 保持音高, 横向拖拽改变时值（铅笔）。
    ///
    /// **已接线**：`host::begin_note_drag` 的工具门 + `host::commit_note_drag` 的
    /// `is_resize` 分支（经 `note_drag_resize_ops_for` 提交**一个**
    /// `Op::SetNoteTiming`；拉长越界同批扩展）。活窗口判据
    /// `tests/aether_real_project_live.rs` [N9]
    /// （`real_project_import_edit_and_mix_in_a_live_window`）实测时值增加。
    ResizeDuration,
    /// 沿时间轴连续划过（多轨切片，剪刀）。
    ///
    /// **已接线**：`host::begin_sweep_drag`（工具门 + 扫动占位）+ `host::commit_sweep_drag`
    /// （松手把所有命中音符的切分 op 合成**一个** `commit_ops` 批 ⇒ 一次手势一步撤销）。
    /// 空白处也接管（⛔ 不静默变成滚动）；单击仍走 [`ToolClick::Knife`]。
    SliceAcross,
    /// 纵向拖拽力度线（力度编辑）。
    ///
    /// **已接线**：`host::begin_velocity_drag`（工具门 + 力度柱命中）+ `host::commit_velocity_drag`
    /// （松手**恰好一个**原子 `Op::ModifyNoteVelocity`；拖动期只写 Slint 草稿）。
    /// 四条子裁决在本切片的落点（逐条）：
    /// ① **作用域 = 指针下那**一个**音符**（⛔ 不带动多选选区；多选力度编辑登记为 pending）；
    /// ② **零力度音符**（柱高为 0 ⇒ 不可命中）：本臂只处理可达情形（`velocity > 0`），
    ///    ⛔ 不给柱体加最小高度、⛔ 不发明新 affordance；恢复 0 的规范路径是下方 ④，登记为 pending；
    /// ③ **绝对赋值**：指针的 y 决定力度本身（[`crate::bridge::VelocityLaneGeometry::velocity_at_lane_y`]），
    ///    ⛔ 不是增量；夹紧到 `0..=127`；
    /// ④ **双击到 100**（`[UI-NOTE-003]` aux 列）：⛔ **本切片不实现**，登记为 pending。
    AdjustVelocity,
    /// 划动连续批量消除（橡皮擦）。
    ///
    /// **已接线**：`host::begin_sweep_drag` / `host::commit_sweep_drag`；只删**路径真正扫到**
    /// 的可见音符（线段-矩形相交），整次手势**一个** `delete_ops_for` 批。
    EraseSweep,
}

/// `[UI-NOTE-003]` 左键**单击**在该工具下的语义（规范矩阵的"左键单击"列）。
///
/// 只做**分类**：真正作用到模型的编辑要经过撤销与 MCP, 属于后续切片。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolClick {
    /// 选中音符 / 点空白清除选区。
    SelectOrClear,
    /// 在吸附网格处画出音符（配合 [`crate::bridge::snap_tick`]）。
    DrawNote,
    /// 沿网格竖线切分。
    SplitNote,
    /// 选中该音符的力度柱。
    SelectVelocity,
    /// 删除光标下的音符。
    DeleteNote,
}

impl Tool {
    /// 光标样式 —— **逐字**取自规范矩阵的"光标样式"列。
    #[must_use]
    pub fn cursor(self) -> &'static str {
        match self {
            Self::Select => "default",
            Self::Pencil => "crosshair",
            Self::Knife => "col-resize",
            Self::Velocity => "ns-resize",
            Self::Eraser => "cell",
        }
    }

    /// 左键拖拽的语义（矩阵的"左键拖拽"列）。
    #[must_use]
    pub fn drag(self) -> ToolDrag {
        match self {
            Self::Select => ToolDrag::MoveNote,
            Self::Pencil => ToolDrag::ResizeDuration,
            Self::Knife => ToolDrag::SliceAcross,
            Self::Velocity => ToolDrag::AdjustVelocity,
            Self::Eraser => ToolDrag::EraseSweep,
        }
    }

    /// 左键单击的语义（矩阵的"左键单击"列）。
    #[must_use]
    pub fn click(self) -> ToolClick {
        match self {
            Self::Select => ToolClick::SelectOrClear,
            Self::Pencil => ToolClick::DrawNote,
            Self::Knife => ToolClick::SplitNote,
            Self::Velocity => ToolClick::SelectVelocity,
            Self::Eraser => ToolClick::DeleteNote,
        }
    }

    /// 五个工具的**全部**取值, 顺序与规范矩阵的行顺序一致（快捷键 `1`..`5`）。
    #[must_use]
    pub fn all_in_matrix_order() -> [Self; 5] {
        [
            Self::Select,
            Self::Pencil,
            Self::Knife,
            Self::Velocity,
            Self::Eraser,
        ]
    }
}

/// `[UI-NOTE-003]` 由**选中的 id 列表**与**可见 id 列表**算出逐项对齐的标志（**单一实现**）。
///
/// 宿主把选中的 id 存在界面属性上, 于是**每次注入**都能重算标志 —— 若只在点击时设置,
/// 滚动/撤销重注入后标志就会与新的可见集**错位**（那是本会话反复记录的错位类错误）。
#[must_use]
pub fn flags_for_ids(selected: &[String], visible: &[String]) -> Vec<bool> {
    // 刻意写得**直白**: 我第一版用了 `then/map_or_else`, 编译器只能报"需要类型标注" —— 简单写法没有这个问题。
    visible
        .iter()
        .map(|id| selected.iter().any(|candidate| candidate == id))
        .collect()
}

/// `[UI-NOTE-003]` 卷帘的**选区**（选择工具的左键单击语义）。
///
/// 用 `BTreeSet` 而不是 `HashSet`：迭代顺序**确定**，判据与界面都不依赖哈希随机性（与红线 4 的取向一致）。
/// 选区是**视图状态**，不是模型改动 ⇒ 不需要撤销记录；但选中态最终要能被 MCP 读到, 那是后续切片。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Selection {
    ids: std::collections::BTreeSet<String>,
}

impl Selection {
    /// 空选区。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否为空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// 选中数量。
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// 某个音符是否被选中。
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    /// 迭代（**升序**，因此确定）。
    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.ids.iter()
    }

    /// 选择工具**单击一个音符**：替换选区（单击不是累加 —— 累加需要 Shift, 那是矩阵里的"辅助键"列）。
    pub fn select_only(&mut self, id: &str) {
        self.ids.clear();
        self.ids.insert(id.to_string());
    }

    /// 选择工具**单击空白**：清除选区。
    pub fn clear(&mut self) {
        self.ids.clear();
    }

    /// 追加选中且**不重复**（框选 / Shift 累加会用；本身幂等）。
    pub fn insert(&mut self, id: &str) {
        self.ids.insert(id.to_string());
    }

    /// 从选区移除（若不在其中则无变化）。
    pub fn remove(&mut self, id: &str) {
        self.ids.remove(id);
    }

    /// 由**可见 ULID 列表**算出与之**逐项对齐**的选中标志。
    ///
    /// 为什么放在这里: 注入给界面的六个平行数组必须**同一个索引集**（账本第 181 轮），
    /// 选中标志是第七个; 让它在**同一口径**下生成, 界面就只做"取下标", 不做任何匹配。
    #[must_use]
    pub fn flags_for(&self, visible_ulids: &[String]) -> Vec<bool> {
        let selected: Vec<String> = self.iter().cloned().collect();
        flags_for_ids(&selected, visible_ulids)
    }
}

/// 卷帘工具矩阵 (规范 §3.3 / `[UI-NOTE-003]`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// `1` 选择箭头。
    Select,
    /// `2` 铅笔。
    Pencil,
    /// `3` 剪刀。
    Knife,
    /// `4` 力度。
    Velocity,
    /// `5` 橡皮擦。
    Eraser,
}

impl Tool {
    /// 由数字键得到工具; `1`–`5` 之外返回 `None`。
    #[must_use]
    pub const fn from_digit(digit: u8) -> Option<Self> {
        match digit {
            1 => Some(Self::Select),
            2 => Some(Self::Pencil),
            3 => Some(Self::Knife),
            4 => Some(Self::Velocity),
            5 => Some(Self::Eraser),
            _ => None,
        }
    }

    /// 工具 → 它的数字键（`[UI-NOTE-003]` 矩阵的行号，与 [`Self::from_digit`] 互逆）。
    ///
    /// GUI 路径需要正向映射：逻辑键 `"3"` 解析出的 [`Action::SelectTool`] 最终要写成界面上的
    /// `active-tool`，而这个属性与 `from_digit` 用的是同一套数字口径 —— 写两处 `match`
    /// 迟早会让"按 3 得到剪刀"和"界面显示 3"分叉。
    #[must_use]
    pub const fn digit(self) -> u8 {
        match self {
            Self::Select => 1,
            Self::Pencil => 2,
            Self::Knife => 3,
            Self::Velocity => 4,
            Self::Eraser => 5,
        }
    }
}

/// 双视图 (`Session` 触发矩阵 / `Arrangement` 线性编曲)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// Session 触发矩阵。
    Session,
    /// Arrangement 线性编曲时间轴。
    Arrangement,
}

/// `[UI-NOTE-005]` §3.5 项 1–2 的**四档微调步长**（规范点名的四个修饰组合，逐条对应）。
///
/// 它是一个**枚举**而不是两个数字（tick / pitch 增量），理由是"哪四个组合是规范的、
/// 哪些不是"这件事必须能被机械读出来：每个变体就是规范里的一格。
///
/// ⚠ 规范项 3 的 `Shift+←/→`（步进改**时值**）**不在**这里 —— 它动的是一个轴之外的
/// 第三个量（`duration_ticks`），因此是另一个动作
/// [`Action::ResizeSelectionDuration`]，⛔ 不被悄悄当成"整块平移"。
///
/// 轴与幅度由步长**唯一决定**（`Grid`/`Tick` 动 tick，`Semitone`/`Octave` 动音高）：
/// 宿主侧因此不存在"tick 轴配八度步长"这种表达不出来的组合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NudgeStep {
    /// `←` / `→`：沿时间轴平移**一个吸附网格**（`host::ROLL_SNAP_GRID_TICKS`）。
    Grid,
    /// `Alt+←` / `Alt+→`：**1 tick** 超精细微调。
    Tick,
    /// `↑` / `↓`：**一个半音**移调。
    Semitone,
    /// `Shift+↑` / `Shift+↓`：**整个八度**（±12 半音）瞬时移调。
    Octave,
}

/// `Cmd/Ctrl+Shift+←/→` 微移选中音频片段时**一格多少毫秒**。
///
/// 枚举而不是 `f32`：[`Action`] 派生 `Eq`，而 `f32` 没有 `Eq`（实测：`step_ms: f32`
/// 让 `#[derive(Eq)]` 在 `input.rs` 直接红）。毫秒值只住在 [`Self::as_f32`] 这一处。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsStep {
    /// `Cmd/Ctrl+Shift+←/→`：±1 ms。
    OneMs,
    /// `Cmd/Ctrl+Shift+Alt+←/→`：±0.1 ms。
    TenthMs,
}

impl MsStep {
    /// 一格多少毫秒（唯一换算；宿主臂与纯函数都读它，⛔ 不在别处再写第二份）。
    #[must_use]
    pub const fn as_f32(self) -> f32 {
        match self {
            Self::OneMs => 1.0,
            Self::TenthMs => 0.1,
        }
    }
}

/// 键盘微调混音台时**动哪一格**。
///
/// 刻意只有两格，判据是**量的类型**而不是规范条文：音量 / 声相是**连续量** ⇒ 有"一格
/// 步长"可言；静音 / 独奏是**布尔开关** ⇒ 键盘入口应当是"拨动"（`Toggle`）而不是微调，
/// 与本动作族不同型（它们的屏读器落点已在控件树里：编曲 `track-{i}-mute-button` /
/// `track-{i}-solo-button`，调音台 `track-{i}-mixer-mute-button` /
/// `track-{i}-mixer-solo-button` / `track-{i}-mixer-arm-button`（T-FIX-2006050 补录音准备键），见 `crate::elements`；键盘拨动是**另一族**动作
/// [`Action::ToggleTrackMute`] / [`Action::ToggleTrackSolo`]，2026-10-31 落地）。
///
/// ⚠ `[UI-NOTE-005]` §3.5 的四条项**只点名音符**（平移 / 1 tick / 半音 / 八度 / 时值 /
/// 试听），**没有**混音这一格 ⇒ 本类型承载的是**界面决定**，不是规范条文的落地。
/// 留痕与边界见 `docs/ledger/app-mixer-notes.md` §7 的第 10 行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerParam {
    /// `TrackV3::volume_db`（推子）。
    Volume,
    /// `TrackV3::pan`（声相）。
    Pan,
}

/// 一次按键解析出的**领域动作**。
///
/// 刻意不是"直接改 UI 状态": 同一个动作在不同上下文 (例如正在播放 vs 暂停) 的结果不同,
/// 那属于宿主/引擎的职责。本状态机只回答"这个键在当前焦点与 IME 状态下代表哪个动作"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `Space`: 走带切换（**Logic 口径**，任务单 `#227`）。
    ///
    /// 落点是 `wire_transport` 的 `on_toggle_play`，语义由那一个回调**唯一**决定：
    /// 播放中 ⇒ 停住（**位置保留**）；停住且上一次停住是 `Space`（1.5 s 内连按）⇒
    /// 回到起点；其余停住 ⇒ 从当前位置起播。⛔ 本状态机不判断走带状态。
    PlayPause,
    /// `Shift+Space`: 从当前光标停留处继续播放。
    ///
    /// ⚠ 今天与 [`Self::PlayPause`] 落到**同一个**宿主臂、同一个界面回调（`Space` 与
    /// `Shift+Space` 仍不可区分；见 `elements.rs` 的
    /// `space_and_shift_space_share_one_host_arm_today`），因此上面的 Logic 连按语义
    /// 对两者**同样**生效。
    ResumeFromCursor,
    /// `Return` / `Enter`（裸键）: **回到起点**（Logic 的 `Go to Beginning`，任务单 `#227`）。
    ///
    /// 落点是 [`crate::host`] 的 `apply_action`：停住时 = 停止 ＋ 回起点；播放中 =
    /// 回起点 ＋ **继续播放**（Logic 行为；引擎侧就是 `Stop` + `SeekTicks(0)` + `Play`）。
    /// ⚠ `Shift+Enter` 仍是 [`Self::AcceptAiSuggestion`]，两者不冲突（`Return`/`Enter`
    /// 走裸键这一臂，`Shift` 把它分到另一臂）。
    GoToBeginning,
    /// `Tab` (仅画布): 在两个视图之间切换。
    ToggleView,
    /// `F5`/`F6`/`Alt+1`/`Alt+2`: 直达某个视图。
    ShowView(View),
    /// `F3`/`F7`/`F8`/`F9`: 直达底部控制台的某个标签（**界面决定**，⛔ 规范未点名）。
    ///
    /// `index` 是 [`crate::scene::CONSOLE_TABS`] 的**下标**（0 卷帘 / 1 调音台 /
    /// 2 设备效果链 / 3 设备堆叠）—— 标签顺序的唯一事实源是那张表，⛔ 这里不另造一份词表。
    ///
    /// 落点是 `ui.set_console_tab(index)`：鼠标点标签导轨与屏读器
    /// `accessible-action-default` 改的是同一个 `active-tab` 绑定（`console_tabs.slint`
    /// 的文件头数据流说明：本组件只上抛 `select-*`，由 MainWindow 决定新值）。
    ///
    /// ⚠ 这四个键**不在**「全局无冲突备选快捷键」那一档：它们走第 6 步（无修饰单键），
    /// 照常受文本域 / IME 策略约束 —— 规范 §2.2 点名的全局备选只有 `F5`/`F6` 两个视图键。
    /// 键位理由：`F` 键在任何键盘布局下都产出同一个私有区文本（`\u{f706}`、`\u{f70a}`–`\u{f70c}`，
    /// 见 Slint `i-slint-common-1.18.1/key_codes.rs`），因此 GUI 路径不依赖布局，
    /// 也不像 `Alt+数字` 那样会被 Option/AltGr 改写成符号。
    SelectConsoleTab {
        /// [`crate::scene::CONSOLE_TABS`] 的下标。
        index: u8,
    },
    /// `Cmd/Ctrl+Z`: 基于领域操作日志逆向回滚。
    Undo,
    /// `Cmd/Ctrl+Shift+Z`: 重做。
    Redo,
    /// `Cmd/Ctrl+Shift+H`: 呼出全屏 DAG 时光机。
    OpenTimeMachine,
    /// `Cmd/Ctrl+K`: 打开命令面板（T-FIX-1164 / T-FIX-2002032）。
    ///
    /// 落点是 [`crate::host`] 的 `apply_action` ⇒ `ui.invoke_open_cmd_palette()` ⇒
    /// `host` 里 `on_open_cmd_palette` 的唯一实现（写 `show-cmd-palette`，由
    /// `CommandPaletteModal` 消费）。⛔ 本状态机不碰面板状态。
    ///
    /// 界面此前在 `transport_bar.slint` 印了 `Ctrl+K`，但键位一直没接：
    /// T-FIX-373 只把文案向键表对齐，键本身仍缺（ISS-MWUYCB68-2CA3E1 第 1 项）。
    /// `Shift` / `Alt` 变体未被点名 ⇒ 如实放行，不发明邻近语义。
    OpenCommandPalette,
    /// `Cmd/Ctrl+D`: 原位智能复制。
    Duplicate,
    /// `Cmd/Ctrl+C`: 复制选中片段到进程内剪贴板（ADR-0076 B3）。
    CopyClipboard,
    /// `Cmd/Ctrl+V`: 把剪贴板片段粘贴到当前选中轨的播放头位置（一步撤销）。
    PasteClipboard,
    /// `Cmd/Ctrl+X`: 复制 + 删除选中片段（一步撤销同时回滚两者）。
    CutClipboard,
    /// `Cmd/Ctrl+S`: 保存当前工程（标准 DAW 习惯键，**界面决定**，⛔ 不是规范点名）。
    ///
    /// 落点是 `host::apply_action` 的同一个臂 ⇒ `ui.invoke_save_project()` ⇒
    /// `host::wire_save` 注册的**唯一**保存实现（`save_action::dispatch_save`：
    /// 有权威走权威、没有权威走本地原子写，目标路径缺省时问一次原生对话框）。
    /// ⛔ 本动作**不**另写一条保存路径 —— 与「打开前先保存」
    /// （`host::save_first_through_the_existing_entry`）**同一个**界面入口。
    ///
    /// ## 为什么是 `Ctrl+S` 而不是别的（键位选择的三条事实）
    ///
    /// 1. 裸 `S` 已是 [`Self::ToggleTrackSolo`]（2026-10-31），故本键**必须带修饰**；
    /// 2. `Cmd/Ctrl+S` 此前落到 `_ => PassThrough`（`input.rs` 的策略表里 `s` 只有裸键一格），
    ///    加它**不覆盖**任何既有绑定；`Cmd/Ctrl+Alt+S` 仍放行。`Cmd/Ctrl+Shift+S`
    ///    2026-10-31 起是 [`Self::SaveProjectAs`]（同一条命令的"另存为"形态），两格互不相干；
    /// 3. 文本框聚焦时整体放行（策略表第 2 步）—— 与 `Cmd/Ctrl+Z` 同一口径：
    ///    输入框里的 `Cmd/Ctrl+S` 属于文本控件，不属于 DAW。
    ///
    /// ⚠ 保存的**结果**（成功 / 被锁拒绝 / 取消）由 `save-status` 如实回报（屏读器可达），
    /// 本动作只负责"按到那**一个**保存入口"。
    SaveProject,
    /// `Cmd/Ctrl+Shift+S`: **另存为**（标准 DAW 习惯键，**界面决定**，⛔ 不是规范点名）。
    ///
    /// 落点是 `host::apply_action` 的同一个臂 ⇒ `ui.invoke_save_project_as()` ⇒
    /// `host::wire_save` 注册的**同一条**保存链：先问一次可注入的
    /// `FilePicker::choose_save`（标题"另存为"），选中后把这个路径记成**本会话的当前
    /// 目标**，再走**同一个** `dispatch_save`（⛔ 不另写一条保存 / 序列化路径）。
    /// 于是"另存为之后按 `Cmd/Ctrl+S` 写的是**新**文件"—— 与用户对标准 DAW 的预期一致；
    /// 装配期目标（`SaveStatus::target`）因此在本动作之后不再是"当前目标"。
    ///
    /// ## 键位（三条事实，⛔ 不猜）
    ///
    /// 1. 裸 `S` 是 [`Self::ToggleTrackSolo`]、`Cmd/Ctrl+S` 是 [`Self::SaveProject`]
    ///    （都于 2026-10-31 落地）⇒ `Shift` 变体**必须**作为第三种形态出现，否则
    ///    "另存为"没有可用键；
    /// 2. `Cmd/Ctrl+Shift+S` 此前落到 `_ => PassThrough`（判据
    ///    `ctrl_s_is_the_save_entry_and_does_not_disturb_its_neighbours` 如实钉着），
    ///    加它**不覆盖**任何既有绑定；`Cmd/Ctrl+Alt+S` 仍放行；
    /// 3. 文本框聚焦时（策略表第 2 步）：T-FIX-1505 起 `Cmd/Ctrl+Shift+S` 单独放行到本动作，
    ///    ⛔ 不再与 [`Self::SaveProject`] 那样整体 `PassThrough` —— 否则搜索框聚焦时这一键
    ///    被静默吞掉、另存为永远打不开（ISS-MX13VY4P-1A6A6B）。组字中仍归输入法；
    ///    `Cmd/Ctrl+S` / `Cmd/Ctrl+O` 在文本焦点下仍放行（本单不扩大改动面）。
    ///
    /// ⚠ **取消不是失败**（`wire_save` 的口径）：对话框回取消 ⇒ 一位不动、不写回执；
    /// 本臂因此恒消费这一键（与 [`Self::SaveProject`] / [`Self::OpenProject`] 同一约定）。
    SaveProjectAs,
    /// `Cmd/Ctrl+O`: 打开工程（标准 DAW 习惯键，**界面决定**，⛔ 不是规范点名）。
    ///
    /// 落点是 `host::apply_action` 的同一个臂 ⇒ `ui.invoke_open_project()` ⇒
    /// `host::wire_open_project` 的**唯一**实现（问一次可注入的 `FilePicker` →
    /// `open::open_project_file` 读盘 → `UndoPort::open_project_session` 换新会话 → 重投影）。
    /// ⛔ 本动作**不**另写一条打开路径 —— 与控制台「打开工程」按钮是**同一个**回调。
    ///
    /// ## 键位选择（三条事实，⛔ 不猜）
    ///
    /// 1. 策略表的 `command()` 分支里 `o` 此前**一格都没有**（实测）⇒ 加它**不覆盖**
    ///    任何既有绑定；`Cmd/Ctrl+Shift+O` / `Cmd/Ctrl+Alt+O` 仍放行（「打开最近」之类的
    ///    是另一套界面决定，⛔ 不顺手发明）；
    /// 2. 裸 `O` 从未绑定（与裸 `S` 已是独奏的情形不同）⇒ 不需要额外修饰约束；
    /// 3. 文本框聚焦时整体放行（策略表第 2 步）—— 与 `Cmd/Ctrl+S` / `Cmd/Ctrl+Z` 同一口径。
    ///
    /// ⚠ **取消不是失败**（`wire_open_project` 的口径）：对话框回 `None` ⇒ 一位不动、
    /// 不写回执。成功 / 失败由既有的 `module-status` 回执如实回报（屏读器可达）。
    OpenProject,
    /// `R`: 录制开 / 关（走带「录音」按钮的键盘入口，**界面决定**，⛔ 不是规范点名）。
    ///
    /// 落点是 `host::apply_action` 的同一个臂 ⇒ `ui.invoke_toggle_record()` ⇒
    /// `host::wire_record_at` 装的**唯一**回调（与「录音」按钮是**同一个**入口；
    /// 起录 / 停录、设备源、预录静音、落盘与回执全在那一个实现里）。
    /// ⛔ 本动作**不**另写录音路径。
    ///
    /// ## 键位选择（三条事实，⛔ 不猜）
    ///
    /// 1. 裸 `r` 此前落在 `resolve_logical` 第 6 步的 `_ => PassThrough`（实测：`input.rs`
    ///    的任何一步都没有 `r`）⇒ 加它**不覆盖**任何既有绑定 —— 与裸 `m` / `s` 同一种选法；
    /// 2. `command()` 分支里也没有 `r` ⇒ `Cmd/Ctrl+R` 仍**放行**（"重载 / 刷新"之类的
    ///    是另一套界面决定，⛔ 不顺手发明）；
    /// 3. 文本框聚焦时整体放行（策略表第 2 步）—— 与裸 `M` / `S` 同一口径。
    ///
    /// ⚠ 录音**失败 / 设备打不开**由既有回执通道如实回报（`RecordOutcomePort`）；
    /// 录音器正被同一线程借用（重入）时 `wire_record_at` 打一行 stderr 并令本次无效
    /// （⛔ 不 panic）。两种结果都发生在**回调里**，本动作不二次解释 ⇒ 恒消费这一键。
    ToggleRecord,
    /// `Delete`/`Backspace`: 删除选中的音符 / 选区 / 音轨。
    DeleteSelection,
    /// `Cmd/Ctrl+A`: **全选**当前卷帘作用域里的音符（ISS-MWTFLI5C-10E44F）。
    ///
    /// 落点是 `host::apply_action` 的 `SelectAllNotes` 臂：按 `roll_scope`（选中片段
    /// → 选中轨 → 全部）取**当前可见**的 `visible_notes_scoped`，把身份写进
    /// `selected-ulids`（视图态，⛔ 不进工程 / 撤销栈），与单击 / 框选共用同一份
    /// 选区属性与同一条状态栏刷新。
    ///
    /// ## 键位选择（三条事实）
    ///
    /// 1. `command()` 分支里裸 `a`（`shift=false, alt=false`）此前**一格都没有** ——
    ///    既有两格是 `Cmd/Ctrl+Shift+A`（切自动化）与 `Cmd/Ctrl+Alt+A`（AI 抽屉），
    ///    加裸 `a` 不覆盖任何既有绑定；
    /// 2. 裸 `a` 从未绑定（第 6 步没有 `a`）⇒ 不动工具 / 走带；
    /// 3. 文本框聚焦时整体放行（策略表第 2 步）—— 与 `Cmd/Ctrl+S` / `Cmd/Ctrl+Z` 同口径。
    SelectAllNotes,
    /// `[UI-NOTE-005]` §3.5 项 1–2：把**当前选区**的音符按一档步长平移。
    ///
    /// `step` 决定轴与幅度（见 [`NudgeStep`]），`direction` 是 `-1` / `+1`。
    /// **不**在这里决定"选区为空怎么办"、"夹到哪里"与"要不要提交"：那些是宿主
    /// （`host::apply_action` 的同一个臂）的事 —— 本状态机只回答"这一键代表哪个动作"。
    ///
    /// 与拖拽的 [`crate::input::ToolDrag::MoveNote`] 的区别是**作用域**：拖拽臂只动
    /// 指针下的**一个**音符（`host::begin_note_drag` 只存一个 `note-drag-ulid`），
    /// 本动作动**选区里的每一个**音符（规范 §3.5 逐字："平移**选区**音符"）。
    NudgeSelection {
        /// 规范点名的四档步长之一。
        step: NudgeStep,
        /// `-1` = 左 / 下；`+1` = 右 / 上。
        direction: i8,
    },
    /// `[UI-NOTE-005]` §3 项 3：`Shift+←/→` 把**当前选区**的音符时值
    /// （`duration_ticks`）缩短 / 延长**一个吸附网格**。
    ///
    /// ⚠ 它是**另一个动作**而不是 [`NudgeStep`] 的一档：平移改的是
    /// `(start_tick, pitch)` 两个坐标，本动作改的是 `duration_ticks` 这一个量，
    /// 宿主侧的 `Op` 也不同（`Op::MoveNote` vs `Op::SetNoteTiming`）。
    /// 与 [`Self::NudgeSelection`] 同一条分工：本状态机只回答"这一键代表哪个动作"，
    /// "选区为空 / 已经缩到 1 tick 怎么办"由 `host::apply_action` 的臂决定。
    ///
    /// ⚠ **作用域有两格**（`D-UI-17`）：音符选区**为空**时同一动作落到编曲视图里选中的
    /// **剪辑摆放**（`Op::SetClipPlacementDuration`）。变体名里的 "Selection" 因此指的是
    /// "此刻被指着的东西"，⛔ 不是"只作用于卷帘选区"。
    ResizeSelectionDuration {
        /// `-1` = `Shift+←` 缩短；`+1` = `Shift+→` 延长。
        direction: i8,
    },
    /// 手动相位对齐第一层：`Cmd/Ctrl+Shift+←/→` 把**选中的音频片段**按毫秒微移。
    ///
    /// 键位（**界面决定**，⛔ 不是规范点名）：Logic Pro 里区域可按 tick/ms/采样微移；
    /// 本仓的 `Cmd/Ctrl+←/→` 已被规范判据钉成放行（文本 / 系统 caret 语义，见
    /// `arrow_keys_resolve_to_the_four_spec_nudge_steps` 末尾那段），`Shift+←/→` 已是
    /// 时值裁剪、`Alt+Shift+←/→` 已是 Tick 微移 ⇒ 毫秒微移占 `Cmd/Ctrl+Shift+←/→`
    /// 这一格（±1 ms）与 `Cmd/Ctrl+Shift+Alt+←/→` 这一格（±0.1 ms），两格此前都落到
    /// 第 3 步的 `_ => PassThrough`。`Cmd/Ctrl+Shift+↑/↓` 仍是移轨
    /// （[`Self::MoveSelectedTrackBy`]），互不冲突。
    ///
    /// 作用域 = 编曲视图选中的**音频**片段（`selected-clip-ulid`，与
    /// [`Self::ResizeSelectionDuration`] 的 `D-UI-17` 同一个读点；MIDI 片段不消费，
    /// 因为它的音符已有 `Alt+←/→` 1 tick 微移，⛔ 不让同一把键在两种语义间摇摆）。
    /// 毫秒→采样在宿主臂里按工程采样率换算并四舍五入（`Op::SetClipPlacementOffset`
    /// 只存采样；换算口径与 MCP `SetTrackDelay` 的 `delayMs` 同一条：半值远离零）。
    /// 新偏移夹到 ±[`yeban_model::music::PHASE_ALIGN_MAX_ABS_SAMPLES`]（48 kHz 下 ±100 ms），
    /// 夹后与现值相同 ⇒ 不提交（与 [`Self::NudgeMixerChannel`] 的端点口径同一取向）。
    /// 落点是 `host::apply_action` 的同名臂（纯函数 [`crate::host::clip_ms_nudge_ops_for`]）。
    NudgeClipMs {
        /// `-1` = 左（提前）；`+1` = 右（延后）。
        direction: i8,
        /// 一格多少毫秒（[`MsStep`]：`OneMs` = `Cmd/Ctrl+Shift+←/→`，
        /// `TenthMs` = `Cmd/Ctrl+Shift+Alt+←/→`）。
        step_ms: MsStep,
    },
    /// 把**当前选中音轨**的混音参数按一档步长微调（键盘入口，与鼠标拖动同一提交通道）。
    ///
    /// 键位：`Cmd/Ctrl+Alt+↑/↓` = 音量 ±1.0 dB，`Cmd/Ctrl+Alt+←/→` = 声相 ±0.1。
    /// ⚠ **规范没有点名这一动作**：`[UI-NOTE-005]` §3.5 的四条项只讲音符 ⇒ 本变体是
    /// **界面决定**（补"调音台只能靠鼠标拖"的缺口），登记在
    /// `docs/ledger/app-mixer-notes.md` §7 的第 10 行。键位因此受三条**实测**约束，
    /// 它们把它挤到 `Cmd/Ctrl+Alt+方向` 这一格：
    /// 1. **六个方向键组合已被 §3.5 点名**（裸 `←/→` 网格、`Alt+←/→` 1 tick、裸 `↑/↓`
    ///    半音、`Shift+↑/↓` 八度、`Shift+←/→` 时值），本动作⛔ 不得覆盖既有键语义；
    /// 2. 规范**没**点名但已被如实钉成 `PassThrough` 的组合也不能占：`Cmd/Ctrl+←/→`
    ///    （归系统的 caret 语义），见判据
    ///    `arrow_keys_resolve_to_the_four_spec_nudge_steps` 末尾那段。
    ///    ⚠ `Alt+↑/↓` **不再**属于这一类：2026-10-31 的选轨切片把它们显式绑成了
    ///    [`Self::SelectTrackBy`]（键盘选轨，界面决定）—— 本动作族仍不碰它们（音量走
    ///    `Cmd/Ctrl+Alt+方向`）；
    /// 3. `Cmd/Ctrl+Alt` 组合此前只有 `b` / `m` / `n` / `d` 四条（与
    ///    [`Self::ToggleMetronome`] 同族），方向键在 `resolve_logical` 的第 3 步落到
    ///    `_ => PassThrough` ⇒ 这一格是**空的**，加进去不动任何既有绑定。
    ///
    /// 与 [`Self::NudgeSelection`] 同一条分工：本状态机只回答"这一键代表哪个动作 +
    /// 动哪一格 + 往哪个方向"。**不**决定"没有选中轨怎么办""夹到量程哪一端""要不要提交" ——
    /// 那些全在 `host::apply_action` 的同一个臂里（事实源：量程常量只住在
    /// `crate::bridge`，一步的幅度只住在 `host::mixer_nudge_delta_for`）。
    ///
    /// ⚠ **作用域与音符微调不同**：`NudgeSelection` 动的是 `selected-ulids`（音符身份集合），
    /// 本动作动的是 `selected-track-id`（**一个**轨道身份，视图态、不进工程 / 不进撤销栈）。
    NudgeMixerChannel {
        /// 动哪一格（见 [`MixerParam`]）。
        param: MixerParam,
        /// `-1` = 左 / 下（减小）；`+1` = 右 / 上（增大）。
        direction: i8,
    },
    /// `M`：把**当前选中音轨**的静音开关**拨到反面**（键盘入口，与鼠标点
    /// `track-{i}-mute-button` 同一条提交通道）。
    ///
    /// ⚠ **规范没有点名这一动作**：`[UI-NOTE-005]` §3.5 只讲音符 ⇒ 本变体是
    /// **界面决定**（补"静音 / 独奏只能靠鼠标点"的缺口），登记在
    /// `docs/ledger/app-mixer-notes.md` §7 第 10 行的 ② 那半句。键位因此只受一条约束：
    /// ⛔ 不覆盖任何已被规范点名、或已被既有判据如实钉成放行的组合 —— 裸 `m` 此前落到
    /// 第 6 步的 `_ => PassThrough`（`Cmd/Ctrl+Alt+M` 是另一格，见
    /// [`Self::ToggleConsoleMaximize`]，两格互不相干）。
    ///
    /// 与 [`Self::NudgeMixerChannel`] 的分工：那是"**微调**改一个连续量"，本动作是
    /// "**拨动**改一个布尔量"，因此没有"一格"可言（见 `MixerParam` 的文档）。
    /// 本状态机只回答"这一键代表哪个动作"；"没有选中轨 / 身份不在工程里怎么办""要不要提交"
    /// 全在 `host::apply_action` 的同一个臂里。
    ToggleTrackMute,
    /// `S`：把**当前选中音轨**的独奏开关拨到反面（与鼠标点 `track-{i}-solo-button` 同一条通道）。
    ///
    /// 同 [`Self::ToggleTrackMute`]：界面决定、裸 `s` 此前未被占用、作用域是
    /// `selected-track-id`（视图态，唯一写者是 `host::wire_track_select`）。
    ToggleTrackSolo,
    /// `Cmd/Ctrl+M`: 把**当前选中剪辑摆放**的静音开关拨到反面（键盘入口，界面决定）。
    ///
    /// ⚠ **规范没有点名这一动作**（`[UI-NOTE-005]` 只讲音符）⇒ 与 [`Action::ToggleTrackMute`]
    /// 同一取向：**界面决定**。它补的是"剪辑能选、能拖、能删，就是不能单独静音"这一格：
    /// `yeban_model::ClipPlacement::muted` 在模型里早已存在，`yeban-engine::snapshot` 与
    /// `yeban-render::{als, logic}` 都**真的**按它不发声 / 不导出，MCP 侧
    /// `yeban_mcp::domain::notes` 的 `NoteOp::SetClipPlacementMuted` 也早已能提交 ——
    /// ⛔ 只有界面一处都没有（本切片之前 `grep -rn SetClipPlacementMuted crates/yeban-app/src` 为空）。
    ///
    /// 键位只受一条约束：⛔ 不覆盖任何已被规范点名、或已被既有判据如实钉成放行的组合。
    /// 实测：`Cmd/Ctrl+M`（第 3 步里 `shift == false && alt == false` 那一格）此前落到该分支的
    /// `_ => PassThrough`（`m` 在该分支只有 `+Alt` 一条 = 控制台最大化，见
    /// [`Action::ToggleConsoleMaximize`]），而裸 `m` 是**轨**静音（第 6 步）⇒ 三格互不相干。
    /// `Cmd/Ctrl+Shift+M` 与 `Cmd/Ctrl+Alt+M` 仍如实放行。
    ///
    /// ⚠ **与轨静音的分工是作用域**：[`Action::ToggleTrackMute`] 动 `selected-track-id`，
    /// 本动作动 `selected-clip-ulid`（唯一写者 [`crate::host::wire_clip_scope`]；视图态，
    /// 不进工程、不进撤销栈）。"没有撤销端口 / 不在编曲视图 / 没有选中剪辑 / 身份解析不到
    /// 怎么办、要不要提交"全在 `host::apply_action` 的同一个臂里（与 `DeleteSelection`
    /// 的剪辑臂同一套口径，⛔ 不在状态机里猜对象）。
    ToggleClipMute,
    /// `B`: 在箭头与铅笔之间快速切换。
    TogglePencilTool,
    /// `Cmd/Ctrl+F`: 把**键盘焦点**交给左栏资源搜索框（D-UI-18，界面决定）。
    ///
    /// ⚠ **补的是"摸不到键盘"这一格，不是"没有输入框"**：搜索框自 D-UI-14 起是
    /// 真 `TextInput`（`ui/left_panel.slint` 的 `browser_search_input`；旧
    /// `ui/sidebar.slint` 的 `sidebar-search-input` 已删，见 T-FIX-218），鼠标点进去能敲；
    /// 但 `Tab` 在画布上被解析成 [`Self::ToggleView`]（`[UI-A11Y-003]` §7.3 第 1 条
    /// 要求的"严密的 Tab 序列"在仓库里是**另一票**，⛔ 不在本动作里改它），而画布
    /// 键处理器 `accept` 之后 Slint 不再做焦点轮转 ⇒ 纯键盘用户**永远进不到任何文本框**
    /// （实测登记见 `docs/ledger/app-zimmer-ui-notes.md` §31）。
    ///
    /// ⚠ **规范没有点名这一动作**（`[UI-A11Y-003]` 那一条讲焦点序列，没点名某个键去聚焦
    /// 某个控件）⇒ **界面决定**，取的是全行业一致的"查找"键位。键位只受一条约束：
    /// ⛔ 不覆盖任何已被规范点名或已被既有判据钉成放行的组合 —— `f` 在 `Cmd/Ctrl` 分支
    /// 里此前**一格都没有**（该分支当时只有 `z`/`h`/`d`/`s`/`o`/`b`/`m`/`a`/`n` + 方向键），
    /// 裸 `f` 与 `Alt+F` / `Shift+F` 也从未绑定（实测 `f` 不出现在本文件任何一条既有绑定里）。
    ///
    /// 落点**唯一**：`host::apply_action` 的 `FocusSidebarSearch` 臂 ⇒
    /// `ui.invoke_focus_sidebar_search()` ⇒ `Sidebar` 暴露的那一个 `public function`
    /// 里的 `sidebar-search-input.focus()`。⛔ 不写工程、⛔ 不进撤销栈、⛔ 不改视图态
    /// 属性 —— 焦点是 **Slint 自己的状态**，本动作只是一次命令。
    FocusSidebarSearch,
    /// `Z`: 把选区撑满视口。
    ZoomToSelection,
    /// `Shift+Z`: 恢复全曲总览缩放。
    ZoomToFit,
    /// `Cmd/Ctrl+Alt+M`: 最大化 / 还原底部控制台。
    ToggleConsoleMaximize,
    /// `Cmd/Ctrl+Alt+A`: 展开 / 收起 AI 抽屉。
    ///
    /// ⚠ **规范没有点名这一动作**（`[UI-NOTE-005]` 只讲音符）⇒ 与
    /// [`Self::ToggleTrackMute`] 同一取向：**界面决定**，补"AI 抽屉只能点走带
    /// `transport-ai-drawer-button`"的缺口。键位只受一条约束：⛔ 不覆盖任何已被
    /// 规范点名、或已被既有判据如实钉成放行的组合 —— `Cmd/Ctrl+Alt+A` 此前落到
    /// 第 3 步的 `_ => PassThrough`（该分支当时只有 `b` / `m` / `n` / `d` / 方向键），
    /// 裸 `a` 与 `Alt+A` 也从未绑定（第 6 步、第 4 步都不含 `a`）。
    ///
    /// 落点**唯一**：`host::apply_action` 的 `ToggleAiDrawer` 臂 ⇒
    /// `ui.invoke_toggle_ai_drawer()` ⇒ `host::wire_view_callbacks` 注册的**同一条**
    /// `on_toggle_ai_drawer`（写 `ai-drawer-open`）。与鼠标点按钮共用这一个回调，
    /// ⛔ 不是第二份实现。纯视图态（`MODEL-ISO-001` 的挥发性层）⇒ 不改工程、
    /// 不需要 `UndoPort`、不进撤销栈。
    ToggleAiDrawer,
    /// `Alt+↑` / `Alt+↓`: 把**轨道选中**移到上一条 / 下一条（键盘入口，界面决定）。
    ///
    /// ⚠ **规范没有点名这一动作**（`[UI-NOTE-005]` 只讲音符）⇒ **界面决定**，补的是
    /// 键盘-only 用户**根本无法选轨**这一缺口（选中态此前只能靠鼠标点轨道行）。
    /// 键位只受一条约束：⛔ 不覆盖任何已被规范点名、或已被既有判据如实钉成放行的组合 ——
    /// `Alt+↑/↓` 此前落在第 4 步的 `_ => PassThrough`（该分支当时只有 `1` / `2` / `←` / `→`），
    /// 而 `↑/↓` 的裸键（网格微调 / `Shift` 八度）与 `Cmd/Ctrl+Alt+↑/↓`（音量微调）一格不动。
    ///
    /// 落点**唯一**：`host::apply_action` 的 `SelectTrackBy` 臂 ⇒ `ui.invoke_track_select(index)`
    /// ⇒ `host::wire_track_select` 注册的**同一条** `on_track_select`（写 `selected-track-id`
    /// 并按**当前横向偏移**重投影），与鼠标点轨道行共用它 ⇒ 不可能分叉。
    ///
    /// 方向 `-1` = 上一条，`+1` = 下一条。边界（顶到两端）仍**消费**（重复选中同一条是
    /// `wire_track_select` 里的早退）；工程里一条轨都没有时**不消费**（见 `apply_action`）。
    SelectTrackBy(i8),
    /// `Cmd/Ctrl+Shift+↑/↓`：把**选中轨**在显示顺序里上移 / 下移一格
    /// （2026-11-07 夜半 UI 轨道交互修复线）。
    ///
    /// 方向 `-1` = 上移一格，`+1` = 下移一格。落点**唯一**：`host::apply_action` 的
    /// `MoveSelectedTrackBy` 臂 ⇒ 读 `selected-track-id` 与 `track-ids` 的当前顺序 ⇒
    /// 提交一条 `Op::MoveTrack`（绝对值下标，可撤销）。边界（首轨上移 / 末轨下移）与
    /// 无选中轨时**不消费**（返回 `false`，键照旧冒泡）—— 与 `SelectTrackBy` 的"边界
    /// 仍消费"相反：移轨是写操作，空操作⛔ 不进撤销栈。
    ///
    /// 键位口径（⚠ **未经 Logic Pro 官方证实**）：Logic Pro 官方快捷键表（Tracks 一节）
    /// 里**没有** Move Track 条目；`Cmd+Shift+↑/↓ = Move Track Up/Down` 只见于第三方
    /// 教程，本实现**不**把它写成"Logic 官方键位"。键位本身是本仓的界面决定：该格在 `Cmd`
    /// 分支里此前是空的（`(UpArrow, shift=true, alt=false)` 落到 `PassThrough`），
    /// 与 `Cmd+↑/↓`（垂直缩放）只差一个 `Shift`，与 `Alt+↑/↓`（选轨）只差一个 `Cmd`。
    MoveSelectedTrackBy(i8),
    /// `1`–`5`: 切到某个卷帘工具。
    SelectTool(Tool),
    /// `Shift+Enter`: 采纳**点选了的那一条** AI 提案。
    ///
    /// ⭐ **2026-10-31 起这个动作真的接上了**（此前两轮登记为缺口：①界面上没有提案的表示,
    /// ②"看得见"之后仍然没有携带 `proposalId` 的写入口）。落点是
    /// `host::apply_action` 的 `AcceptAiSuggestion` 臂 ⇒ `ui.invoke_accept_ai_proposal()`
    /// ⇒ `host::wire_proposal_drawer` 里注册的**同一条** `on_accept_ai_proposal` ⇒
    /// `host::resolve_proposal` ⇒ `proposals::ProposalSource::resolve` ⇒
    /// 权威的 `HostAction::MergeProposal`。**键与按钮共用同一个落点**（⛔ 两份实现），
    /// 与「放弃」只有可点等价物形成对照（`Esc` 归 [`Self::Cancel`]：取消在手的拖拽）。
    ///
    /// ⚠ **前置条件不满足时不消费**（返回 `false`, 键照旧冒泡）：抽屉**开着** ∧
    /// `musical-pr-resolve-available`（＝装配有写来源 ∧ **点选了当前清单里的一行** ∧
    /// 上一次没被权威拒绝）。口径只在 `proposals::drawer_values` 定义一次。
    /// 这与 `DeleteSelection` / `ZoomToSelection` 空选区时同一取向 —— ⛔ 不是"吞掉一次
    /// 按键却什么都不做"，⛔ 也不是假装可用：`cli.rs` 的表里它现在是 `implemented: true`
    /// （`host::action_has_implementation` 同一份陈述, 三面一致由判据 B11b 钉,
    /// "它确实可用/确实不可用"由 B11f 钉）。
    AcceptAiSuggestion,
    /// `Cmd/Ctrl+Alt+N`：拨**节拍器**开关（`[ARCH-RT-001]` 的宿主侧落点）。
    ///
    /// ⭐ **它改的是文档**（`D-UI-29`）：`host::apply_action` 的那条臂提交一条
    /// `Op::SetTransportConfig`，发声交给**既有的** 60 Hz 发布腿（`EditMark` 一变 ⇒
    /// `EngineHost::publish_project` ⇒ 快照按新文档投影）。⇒ ⭐ 可撤销、⭐ 会持久化、
    /// ⭐ 不动走带（连几个 tick 的漂移都没有）。
    ///
    /// ⚠ **前提 = 撤销端口**（与 `Cmd/Ctrl+Alt+D` 同一档，`D-UI-23` 那条分工因此合流）。
    /// 没有端口（判据 / 无头装配）⇒ 落回 `crate::metronome::set_enabled` 那条**换代**腿：
    /// 必须先停、再恢复位置与状态（负责人裁决 A 的 1–3 条），控制驱动形态下漂几个 tick。
    ///
    /// ⚠ **键与按钮共用同一个落点**（`ui/transport.slint` 那颗键的回调也调 `apply_action`），
    /// ⛔ 两份"下一个值"的算法；界面上的点亮态 `metronome-on` 由
    /// `host::apply_metronome_mirror` 在每次发布成功的那一跳按快照校正。
    ToggleMetronome,
    /// `Cmd/Ctrl+Alt+D`：拨**预备拍**（`transport.count_in_bars` **0 → 1 → 2 → 0**）。
    ///
    /// ⭐ T-FIX-754：模型支持 2 小节，旧实现只 0⇄1，2 小节工程按一下反而回 0；
    /// 现在第三下 2 → 0，菜单回显当前档位（0 / 1 / 2）。
    ///
    /// ⚠ 它与 `metronome_enabled` 同在 `TransportConfig` 里，但落点**不同**（`D-UI-23`）：
    /// 它走**文档级提交** `Op::SetTransportConfig`（⛔ 不换引擎 —— 实时引擎不实现预备拍，
    /// 把它列在"仍未实现"那一栏 ⇒ 换代是纯代价），读者是录音那条腿
    /// （`crate::record_wav::count_in_frames`，读的是**活文档**）。
    ToggleCountIn,
    /// `Esc`：收尾 —— 关闭面板（时光机 / 导出设置弹窗 / AI 提案抽屉）、取消进行中的拖拽手势。
    ///
    /// 每个落点各自独立（面板 / 纵向拖拽 / 混音手势 / 卷帘两条手势 / 剪辑平移），任一
    /// 命中即消费；都不在手时**放行**（交给焦点系统）。⚠ 关掉 AI 抽屉**不是**"放弃 AI
    /// 提案"：提案仍留在队列里，拒绝只有可点等价物（抽屉的 `musical-pr-reject-button`）。
    /// 这条裁决来自 2026-10-31 —— `Escape` 已经承担收尾, 再把它算给"放弃"就是同一个键
    /// 在两个上下文里各做一件事, 而规范里没有这条裁决。`.slint` 里那句 "(Esc)" 因此删掉了
    /// —— 它此前是一句**假声明**（判据 `musical_pr_drawer_declares_no_demo_proposals`
    /// 现在机械地钉住"按钮文案里的键位必须是真的"）。
    Cancel,
    /// `[`: 试听主线版本。⭐ **已接线**（T-FIX-259，2026-11-28）：规范 `[ARCH-RT-005]`
    /// 的"主线与提案分支并发渲染 + 30ms 等功率瞬切 + 2048 采样预滚"由引擎侧原语
    /// （`683c72d7` / `4efc2bbf`）＋宿主接线（`invoke_audition_toggle()` →
    /// [`crate::host::wire_audition_toggle`] → `EngineHost::toggle_audition`）共同落地。
    /// 两键（与 [`Self::AuditionProposal`]）共用同一个开关：不在盲听中 ⇒ 以活跃工程当
    /// 主线、抽屉选中的提案（干跑合并形态）当分支开始；在盲听中 ⇒ 结束回主线。
    /// 空态（没有提案来源 / 没点选）与引擎拒绝都弹逐字原因并如实返回 `false`。
    AuditionMain,
    /// `]`: 试听 AI 提案分支。⭐ **已接线**（同 [`Self::AuditionMain`]，两者是同一个
    /// A/B 对的两半、同一个回调）。它**现在在** `cli.rs` 的 `SHORTCUTS` 表里（T-FIX-259
    /// 补齐了这一行；⛔ 表的条数仍然只看 `cli.rs` 里 `SHORTCUTS` 的类型标注与判据 B11b
    /// 的 `rows.len()`，这里不复述数字）。
    AuditionProposal,
    /// `Cmd/Ctrl+N`: 新建空白工程（T-FIX-1482 / T-FIX-2002043）。
    ///
    /// 落点是 [`crate::host`] 的 `apply_action` ⇒ `ui.invoke_new_project()` ⇒
    /// `wire_new_project` 的同一条实现（含未保存改动的三选保护）。⛔ 本状态机
    /// 不碰工程内容/保存状态。
    ///
    /// 此前这一格被 [`Self::NewTrack`] 占用，而「新建空白工程」没有快捷键：
    /// 用户按通用"新建"直觉键却误加了一条 MIDI 轨（ISS-MX0NEM6Z-AEEC4A）。
    /// 现在 `Cmd/Ctrl+N` 归新建工程；新建 MIDI 轨移到 `Cmd/Ctrl+Shift+N`。
    NewProject,
    /// `Cmd/Ctrl+Shift+N`: 新建 MIDI 合成器轨（**界面决定**）。
    ///
    /// ⚠ Logic Pro 的 New Track 是 `Option+Cmd+N`，但本仓该格已是
    /// [`Self::ToggleMetronome`]（节拍器，10+ 文件/2 个专测依赖）⇒ 用
    /// `Cmd/Ctrl+Shift+N` 与 `Cmd/Ctrl+N`（新建工程）同族、不冲突。
    NewTrack,
    /// `F2`: 对**当前焦点轨道头 / 选中轨**进入内联重命名（T-FIX-1481，界面决定）。
    ///
    /// 纯键盘路径与鼠标右键菜单共用同一个 `track-rename-index` 编辑态；无轨道或不在
    /// 编曲视图时**不消费**并给出提示，⛔ 不静默吞掉。
    BeginTrackRename,
    /// `Shift+F10`: 打开**当前焦点轨道头 / 选中轨**的右键菜单（T-FIX-1481）。
    ///
    /// 标准 Windows 上下文菜单键；菜单条目复用既有 `arrangement-track-context-*` 表。
    OpenTrackContextMenu,
    /// `Cmd/Ctrl+T`: 在播放头位置切分当前选中的剪辑 (Logic Pro `Cmd+T` 对齐)。
    SplitAtPlayhead,
    /// `X`: 展开/收起/切换底部混音台 (Logic Pro `X` 对齐)。
    ToggleMixer,
    /// `E`/`P`: 展开/收起/切换底部编辑器与钢琴卷帘 (Logic Pro `E`/`P` 对齐)。
    ToggleEditor,
    /// `Cmd/Ctrl+Shift+B`: 打开**统一浏览器**（音色/采样/预设/效果链/位置一个入口，
    /// Logic Pro 13 的 `B` 对齐）。裸 `b` 已被铅笔工具占用，故走带修饰的组合键。
    ToggleBrowser,
    /// `Cmd/Ctrl+Shift+A`: 展开/收起自动化泳道显示。裸 `A` 未绑定，保持放行。
    ToggleAutomation,
    /// `C`: 走带循环区 (Cycle/Loop) 开关 (Logic Pro `C` 对齐)。
    ToggleCycle,
    /// `+` / `=` / `Cmd/Ctrl+=`: 时间轴水平放大 (Zoom In)。
    ZoomIn,
    /// `-` / `Cmd/Ctrl+-`: 时间轴水平缩小 (Zoom Out)。
    ZoomOut,
    /// `Cmd/Ctrl+Up`: 音轨垂直高度放大 (Vertical Zoom In)。
    VerticalZoomIn,
    /// `Cmd/Ctrl+Down`: 音轨垂直高度缩小 (Vertical Zoom Out)。
    VerticalZoomOut,
}

/// 一次按键的处置结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// 命中一条规范快捷键。
    Action(Action),
    /// 不归 DAW 管: 交给焦点系统 / 文本控件 (例如文本框里的 `Tab` 焦点轮转)。
    PassThrough,
    /// `[UI-A11Y-002]`: 被输入法合成态吞掉, **绝不允许**冒泡成 DAW 快捷键。
    ConsumedByIme,
}

/// 键盘焦点 + 输入法状态的组合。
///
/// 宿主在每个事件到来前更新它 (焦点变化、`is_composing` 变化), 然后调用
/// [`InputContext::resolve`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputContext {
    focus: Focus,
    composing: bool,
}

impl InputContext {
    /// 创建一个"画布聚焦、非合成态"的上下文 —— 启动时的状态。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            focus: Focus::MainCanvas,
            composing: false,
        }
    }

    /// 当前焦点分类。
    #[must_use]
    pub const fn focus(&self) -> Focus {
        self.focus
    }

    /// 当前是否处于输入法合成态。
    #[must_use]
    pub const fn is_composing(&self) -> bool {
        self.composing
    }

    /// 切换焦点。焦点离开文本域时**自动结束合成态** —— 焦点都不在文本框上了,
    /// 还留着 `composing = true` 只会把后续所有单键热键永久吞掉。
    pub fn set_focus(&mut self, focus: Focus) {
        self.focus = focus;
        if focus != Focus::TextInput {
            self.composing = false;
        }
    }

    /// `is_composing` 置位 (输入法开始合成)。
    pub fn begin_composition(&mut self) {
        self.composing = true;
    }

    /// `is_composing` 清零 (候选词上屏或取消)。
    pub fn end_composition(&mut self) {
        self.composing = false;
    }

    /// 解析一次按键（**物理码入口** —— 无头端口与既有判据走这条）。
    ///
    /// 实现**只有一份**：它把物理键映射成它打出来的逻辑键（[`PhysicalKey::logical`]），
    /// 再交给 [`Self::resolve_logical`]。因此 `N2` 裁决引入的逻辑键词表**不会**造出第二张
    /// 快捷键表 —— 物理码的语义（"这个键位"）一位没变，判据原样通过。
    #[must_use]
    pub fn resolve(&self, key: PhysicalKey, modifiers: Modifiers) -> Resolution {
        self.resolve_logical(key.logical(), modifiers)
    }

    /// 解析一次按键（**逻辑键入口** —— GUI 路径走这条，`N2` 裁决 (1)）。
    ///
    /// 判定顺序 (顺序本身就是规范优先级):
    /// 1. `F5`/`F6` —— 全局直达, 连合成态都放行;
    /// 2. 文本域策略 —— 合成态整体拦截, 非合成态整体放行;
    /// 3. `Cmd`/`Ctrl` 组合;
    /// 4. `Alt` 组合 (备选视图切换);
    /// 5. `Shift` 组合;
    /// 6. 无修饰单键。
    #[must_use]
    pub fn resolve_logical(&self, key: LogicalKey, modifiers: Modifiers) -> Resolution {
        use LogicalKey as Key;

        // 1. F5 / F6: 「全局无冲突备选快捷键」。
        match key {
            Key::F5 => return Resolution::Action(Action::ShowView(View::Session)),
            Key::F6 => return Resolution::Action(Action::ShowView(View::Arrangement)),
            _ => {}
        }

        // 2. 文本输入框: 规范 §7.2 与 §2.2 的硬约束。
        if self.focus == Focus::TextInput {
            return if self.composing {
                // IME 组字中：整体拦截，连另存为也不放行（组字提交后再按即可）。
                Resolution::ConsumedByIme
            } else if key == Key::Character('s')
                && modifiers.command()
                && modifiers.shift
                && !modifiers.alt
            {
                // T-FIX-1505（ISS-MX13VY4P-1A6A6B）：搜索框等非画布文本域聚焦时，
                // `Ctrl/Cmd+Shift+S` 必须仍能打开「另存为」，⛔ 不能被第 2 步整体
                // `PassThrough` 静默吞掉。这一格与第 3 步的 `SaveProjectAs` 同解 ——
                // 只放行这一条命令，其余组合键 / 普通字符仍归文本框（见下方判据）。
                Resolution::Action(Action::SaveProjectAs)
            } else {
                // `Tab` 在这里同样是 PassThrough —— 标准文本表单焦点轮转。
                Resolution::PassThrough
            };
        }

        // 3. Cmd / Ctrl 组合。
        if modifiers.command() {
            return match (key, modifiers.shift, modifiers.alt) {
                (Key::Character('z'), false, false) => Resolution::Action(Action::Undo),
                (Key::Character('z'), true, false) => Resolution::Action(Action::Redo),
                // T-FIX-2005384：Ctrl/Cmd+Y = 重做（Windows / Linux 惯例），
                // 与 Cmd/Ctrl+Shift+Z 落到同一个 Action::Redo，⛔ 不另造重做实现。
                (Key::Character('y'), false, false) => Resolution::Action(Action::Redo),
                (Key::Character('h'), true, false) => Resolution::Action(Action::OpenTimeMachine),
                // T-FIX-1164 / T-FIX-2002032：命令面板的键盘入口。
                // `k` 在 `command()` 分支里此前一格都没有（Shift/Alt 变体也未点名）
                // ⇒ 只占 `Cmd/Ctrl+K` 这一格，邻居一位不动。
                (Key::Character('k'), false, false) => {
                    Resolution::Action(Action::OpenCommandPalette)
                }
                (Key::Character('d'), false, false) => Resolution::Action(Action::Duplicate),
                // 标准剪贴板三键（ADR-0076 B3）：文本焦点下由第 2 步整体放行 ⇒
                // 文本框里的 Cmd/Ctrl+C/V/X 仍是系统文本剪贴板，不劫持。
                (Key::Character('c'), false, false) => Resolution::Action(Action::CopyClipboard),
                (Key::Character('v'), false, false) => Resolution::Action(Action::PasteClipboard),
                (Key::Character('x'), false, false) => Resolution::Action(Action::CutClipboard),
                // **界面决定**（⛔ 不是规范点名）：标准 DAW 的保存键与另存为键。
                // 这两条格此前是空的（`s` 在 `command()` 分支里一条都没有），
                // 而裸 `s` 已于 2026-10-31 归 [`Action::ToggleTrackSolo`] ⇒ 互不冲突；
                // `Alt` 变体仍放行（"另存为副本"之类是另一套界面决定，⛔ 不顺手发明）。
                (Key::Character('s'), false, false) => Resolution::Action(Action::SaveProject),
                (Key::Character('s'), true, false) => Resolution::Action(Action::SaveProjectAs),
                // **界面决定**（⛔ 不是规范点名）：标准 DAW 的打开键。
                // `o` 在 `command()` 分支里此前一格都没有；裸 `o` 也从未绑定
                //（`o` 至今不在本表任何一步里）⇒ 两者都不覆盖既有语义。
                // `Shift` / `Alt` 变体仍放行（"打开最近"是另一票界面决定）。
                (Key::Character('o'), false, false) => Resolution::Action(Action::OpenProject),
                // **界面决定**（⛔ 不是规范点名）：D-UI-18 的"查找"键位。`f` 在本分支里
                // 此前**一格都没有**（该分支当时只有 `z`/`h`/`d`/`s`/`o`/`b`/`m`/`a`/`n` +
                // 方向键），裸 `f` 也从未出现在任何一步 ⇒ 加它不动任何既有绑定。
                // `Shift` / `Alt` 变体仍放行（⛔ 不顺手发明"聚焦后一个控件"这类邻近语义）。
                (Key::Character('f'), false, false) => {
                    Resolution::Action(Action::FocusSidebarSearch)
                }
                (Key::Character('b'), true, false) => Resolution::Action(Action::ToggleBrowser),
                // **界面决定**（⛔ 不是规范点名）：标准 DAW 的**剪辑**静音键（轨静音是裸 `m`，
                // 见第 6 步；两者靠作用域分开：`selected-track-id` vs `selected-clip-ulid`）。
                // `m` 在本分支里此前只有 `+Alt` 一条（控制台最大化）⇒ `shift/alt` 都为
                // `false` 的这一格此前落到 `_ => PassThrough`，加它不动任何既有绑定。
                (Key::Character('m'), false, false) => Resolution::Action(Action::ToggleClipMute),
                (Key::Character('m'), false, true) => {
                    Resolution::Action(Action::ToggleConsoleMaximize)
                }
                // **界面决定**（⛔ 不是规范点名）：AI 抽屉的键盘入口。
                // `a` 在 `Cmd/Ctrl+Alt` 组合里此前一格都没有；`Shift` 变体仍放行。
                // ⭐ 裸 `Cmd/Ctrl+A` = 卷帘全选（此前这一格是空的；Shift/Alt 两格
                //    分别属于自动化与 AI 抽屉，本格不覆盖它们）。
                (Key::Character('a'), false, false) => Resolution::Action(Action::SelectAllNotes),
                (Key::Character('a'), false, true) => Resolution::Action(Action::ToggleAiDrawer),
                (Key::Character('a'), true, false) => Resolution::Action(Action::ToggleAutomation),
                // 加性新增（⛔ 不动既有键语义）：`Cmd/Ctrl+Alt+N` / `+D` 此前**未被占**
                //（实测：本 `Cmd/Ctrl+Alt` 组合当时只有 `b` / `m` 两条）。
                (Key::Character('n'), false, true) => Resolution::Action(Action::ToggleMetronome),
                (Key::Character('d'), false, true) => Resolution::Action(Action::ToggleCountIn),
                // 键盘微调选中轨的混音参数（`Cmd/Ctrl+Alt+方向`，见
                // [`Action::NudgeMixerChannel`] 文档的第 3 条：这一格此前是空的）。
                //
                // `shift` 必须为 `false`：`Cmd/Ctrl+Alt+Shift+方向` **未被点名** ⇒ 放行，
                // 与"规范没写的不猜一个相近语义"这条既有纪律一致。
                (Key::UpArrow, false, true) => Resolution::Action(Action::NudgeMixerChannel {
                    param: MixerParam::Volume,
                    direction: 1,
                }),
                (Key::DownArrow, false, true) => Resolution::Action(Action::NudgeMixerChannel {
                    param: MixerParam::Volume,
                    direction: -1,
                }),
                (Key::RightArrow, false, true) => Resolution::Action(Action::NudgeMixerChannel {
                    param: MixerParam::Pan,
                    direction: 1,
                }),
                (Key::LeftArrow, false, true) => Resolution::Action(Action::NudgeMixerChannel {
                    param: MixerParam::Pan,
                    direction: -1,
                }),
                // T-FIX-1482 / T-FIX-2002043：`Cmd/Ctrl+N` = 新建空白工程（通用"新建"
                // 直觉，与文件菜单标签一致）；新建 MIDI 轨同族移到 `Cmd/Ctrl+Shift+N`。
                // 节拍器仍在 `Cmd/Ctrl+Alt+N`，Logic 的 Option+Cmd+N 不变。
                (Key::Character('n'), false, false) => Resolution::Action(Action::NewProject),
                (Key::Character('n'), true, false) => Resolution::Action(Action::NewTrack),
                // ADR-0074 D2（Wang 2026-11-16 确认，Logic Pro R1）：解析表为唯一事实源，
                // Ctrl+T = 在播放头处切分选中的剪辑（Logic Cmd+T）；新建轨道使用 Cmd/Ctrl+Shift+N。
                (Key::Character('t'), false, false) => Resolution::Action(Action::SplitAtPlayhead),
                // 横向缩放：Cmd+= / Cmd++ / Cmd+-（`=`/`-` 备用，见第 6 步）
                (Key::Character('='), false, false) | (Key::Character('+'), _, false) => {
                    Resolution::Action(Action::ZoomIn)
                }
                (Key::Character('-'), false, false) => Resolution::Action(Action::ZoomOut),
                // ⚠ `Cmd/Ctrl+←/→` **不绑缩放**（2026-11-07 UI 支跟进）：
                // Logic Pro 里 Cmd+→/← 是横向缩放，但本仓规范判据
                // `arrow_keys_resolve_to_the_four_spec_nudge_steps` 明确要求
                // `Cmd/Ctrl+←/→` 归文本 / 系统的 caret 语义、必须放行
                //（`Ctrl+←` 与 `Meta+→` 两格被逐条钉死）。键盘横向缩放只走
                // `Cmd/Ctrl+=` / `Cmd/Ctrl+-`（上两臂）+ 工具栏滑块/按钮
                // + `Option+滚轮`。
                // 垂直缩放：Cmd+↓ = 放大、Cmd+↑ = 缩小（⚠ **行为变更**，2026-11-07
                // 按 Logic Pro 对调：此前 Cmd+↑ = 放大、Cmd+↓ = 缩小，与 Logic 相反。
                // Logic：Cmd+↓ = Zoom Vertical In、Cmd+↑ = Zoom Vertical Out。）
                (Key::UpArrow, false, false) => Resolution::Action(Action::VerticalZoomOut),
                (Key::DownArrow, false, false) => Resolution::Action(Action::VerticalZoomIn),
                // 移轨：Cmd+Shift+↑/↓ = 选中轨上移 / 下移一格（该两格此前是空的，
                // 落到 `_ => PassThrough`；见 [`Action::MoveSelectedTrackBy`] 的 caveat）。
                (Key::UpArrow, true, false) => Resolution::Action(Action::MoveSelectedTrackBy(-1)),
                (Key::DownArrow, true, false) => Resolution::Action(Action::MoveSelectedTrackBy(1)),
                // 手动相位对齐第一层：`Cmd/Ctrl+Shift+←/→` = 选中音频片段 ±1 ms，
                // `Cmd/Ctrl+Shift+Alt+←/→` = ±0.1 ms（见 [`Action::NudgeClipMs`]）。
                // 两格此前都是空的（落到 `_ => PassThrough`）；`Cmd/Ctrl+←/→`（无 Shift）
                // 仍放行（规范判据钉死的 caret 语义，⛔ 不动）。
                (Key::LeftArrow, true, false) => Resolution::Action(Action::NudgeClipMs {
                    direction: -1,
                    step_ms: MsStep::OneMs,
                }),
                (Key::RightArrow, true, false) => Resolution::Action(Action::NudgeClipMs {
                    direction: 1,
                    step_ms: MsStep::OneMs,
                }),
                (Key::LeftArrow, true, true) => Resolution::Action(Action::NudgeClipMs {
                    direction: -1,
                    step_ms: MsStep::TenthMs,
                }),
                (Key::RightArrow, true, true) => Resolution::Action(Action::NudgeClipMs {
                    direction: 1,
                    step_ms: MsStep::TenthMs,
                }),
                _ => Resolution::PassThrough,
            };
        }

        // 4. Alt 组合: 规范 §2.2 的 `Alt + 1` / `Alt + 2` 备选视图切换;
        //    `[UI-NOTE-005]` §3.5 项 1 的 `Alt+←/→` —— **1 tick** 超精细微调。
        //    另加**界面决定**的 `Alt+↑/↓` = 选上一条 / 下一条轨（键盘-only 用户的选轨入口）。
        //    `Shift` 变体（`Alt+Shift+↑/↓`）**未被点名** ⇒ 如实放行，与第 3 步
        //    `Cmd/Ctrl+Alt+Shift+方向` 的既有口径一致：新绑的键只占**它点名的那一格**。
        if modifiers.alt {
            return match key {
                // T-FIX-356 债：下层叠放标签提示"设备堆叠 [Alt+S]"。
                Key::Character('s') => Resolution::Action(Action::SelectConsoleTab { index: 3 }),
                Key::Character('1') => Resolution::Action(Action::ShowView(View::Session)),
                Key::Character('2') => Resolution::Action(Action::ShowView(View::Arrangement)),
                Key::UpArrow if !modifiers.shift => Resolution::Action(Action::SelectTrackBy(-1)),
                Key::DownArrow if !modifiers.shift => Resolution::Action(Action::SelectTrackBy(1)),
                Key::LeftArrow => Resolution::Action(Action::NudgeSelection {
                    step: NudgeStep::Tick,
                    direction: -1,
                }),
                Key::RightArrow => Resolution::Action(Action::NudgeSelection {
                    step: NudgeStep::Tick,
                    direction: 1,
                }),
                _ => Resolution::PassThrough,
            };
        }

        // 5. Shift 组合。
        if modifiers.shift {
            return match key {
                // T-FIX-1481：Windows 标准的上下文菜单键。Shift+F10 在文本域里仍由
                // 第 2 步整体放行（系统输入法 / 编辑控件自己的菜单优先）。
                Key::F10 => Resolution::Action(Action::OpenTrackContextMenu),
                // T-FIX-356 债：面板文案"切换底栏：设备机架"承诺 Shift+Tab。
                Key::Tab => Resolution::Action(Action::SelectConsoleTab { index: 2 }),
                Key::Space => Resolution::Action(Action::ResumeFromCursor),
                Key::Enter => Resolution::Action(Action::AcceptAiSuggestion),
                Key::Character('z') => Resolution::Action(Action::ZoomToFit),
                // `[UI-NOTE-005]` §3.5 项 2：`Shift+↑/↓` = **整八度**（±12 半音）。
                // `[UI-NOTE-005]` §3 项 3：`Shift+←/→` = 时值缩短 / 延长**一个吸附网格**
                //（`Op::SetNoteTiming`；⛔ 不是整块平移，那是无修饰的 `←/→`）。
                Key::LeftArrow => {
                    Resolution::Action(Action::ResizeSelectionDuration { direction: -1 })
                }
                Key::RightArrow => {
                    Resolution::Action(Action::ResizeSelectionDuration { direction: 1 })
                }
                Key::UpArrow => Resolution::Action(Action::NudgeSelection {
                    step: NudgeStep::Octave,
                    direction: 1,
                }),
                Key::DownArrow => Resolution::Action(Action::NudgeSelection {
                    step: NudgeStep::Octave,
                    direction: -1,
                }),
                _ => Resolution::PassThrough,
            };
        }

        // 6. 无修饰单键。
        match key {
            // T-FIX-1481：F2 = 轨道内联重命名（Windows / Logic 通用习惯）。
            // 文本域第 2 步已放行；无修饰才触发，Shift+F2 / Ctrl+F2 仍落 PassThrough。
            Key::F2 => Resolution::Action(Action::BeginTrackRename),
            // **界面决定**（⛔ 规范未点名）：`F3`/`F7`/`F8`/`F9` 直达底部控制台的四个标签。
            // 刻意住在第 6 步而**不是**第 1 步：规范 §2.2 的「全局无冲突备选」只点名
            // `F5`/`F6` 两个视图键 ⇒ 控制台标签照常受文本域 / IME 策略约束（第 2 步先行）。
            // 带修饰的变体（`Cmd/Ctrl+F7` 等）落到上面各步的 `PassThrough`。
            // `F3` 补的是第四格「设备堆叠」（`CONSOLE_TABS[3]`；命令面板 `tab-stacked`
            // 的 shortcut 文案就是 `F3`，T-FIX-377）—— 此前它在解析表里没有臂，
            // 界面层却有一条 `F3 → 混音控制台最大化` 的旧臂（app.slint），两者说的不是
            // 同一个动作；本单把界面层那条也改成「设备堆叠」，两层同解。
            Key::F3 => Resolution::Action(Action::SelectConsoleTab { index: 3 }),
            Key::F7 => Resolution::Action(Action::SelectConsoleTab { index: 0 }),
            Key::F8 => Resolution::Action(Action::SelectConsoleTab { index: 1 }),
            Key::F9 => Resolution::Action(Action::SelectConsoleTab { index: 2 }),
            // `Tab` 只在主工作区画布聚焦时切视图 [规范 §2.2 MUST]。
            // 其余焦点 (推子 / 旋钮 / 标签) 一律放行, 交给焦点系统。
            Key::Tab => {
                if self.focus == Focus::MainCanvas {
                    Resolution::Action(Action::ToggleView)
                } else {
                    Resolution::PassThrough
                }
            }
            Key::Space => Resolution::Action(Action::PlayPause),
            // ⭐ 任务单 `#227`（Logic 口径）：裸 `Return` / `Enter` = **回到起点**。
            // ⚠ 此前它在第 6 步落到 `PassThrough`（"裸 Enter 不采纳 AI 建议"，那条理由
            // 仍然成立 —— `Shift+Enter` 才是采纳，见上面第 5 步）。这一格**没有**被任何
            // 既有键占用：`input.rs` 的 `Enter` 此前只出现在 `Shift` 组合里。
            Key::Enter => Resolution::Action(Action::GoToBeginning),
            Key::Escape => Resolution::Action(Action::Cancel),
            Key::Delete | Key::Backspace => Resolution::Action(Action::DeleteSelection),
            // `[UI-NOTE-005]` §3.5 项 1：`←` / `→` = 一个吸附网格；项 2：`↑` / `↓` = 一个半音。
            Key::LeftArrow => Resolution::Action(Action::NudgeSelection {
                step: NudgeStep::Grid,
                direction: -1,
            }),
            Key::RightArrow => Resolution::Action(Action::NudgeSelection {
                step: NudgeStep::Grid,
                direction: 1,
            }),
            Key::UpArrow => Resolution::Action(Action::NudgeSelection {
                step: NudgeStep::Semitone,
                direction: 1,
            }),
            Key::DownArrow => Resolution::Action(Action::NudgeSelection {
                step: NudgeStep::Semitone,
                direction: -1,
            }),
            Key::Character('b') => Resolution::Action(Action::TogglePencilTool),
            // 键盘**拨动**选中轨的静音 / 独奏（界面决定，见 [`Action::ToggleTrackMute`]）。
            // 裸 `m` / `s` 此前都落到本步的 `_ => PassThrough`：`m` 只被 `Cmd/Ctrl+Alt+M`
            // 占用（上面第 3 步），`s` 一处未占 ⇒ 加进来不动任何既有绑定。
            Key::Character('m') => Resolution::Action(Action::ToggleTrackMute),
            Key::Character('s') => Resolution::Action(Action::ToggleTrackSolo),
            // 走带「录音」按钮的键盘入口（界面决定，见 [`Action::ToggleRecord`]）。
            // 裸 `r` 此前落到本步的 `_ => PassThrough`（任何一步都没有 `r`）⇒ 不加修饰也不冲突。
            Key::Character('r') => Resolution::Action(Action::ToggleRecord),
            Key::Character('z') => Resolution::Action(Action::ZoomToSelection),
            Key::Character('[') => Resolution::Action(Action::AuditionMain),
            Key::Character(']') => Resolution::Action(Action::AuditionProposal),
            Key::Character(digit @ '1'..='5') => match Tool::from_digit(digit as u8 - b'0') {
                Some(tool) => Resolution::Action(Action::SelectTool(tool)),
                None => Resolution::PassThrough,
            },
            // Logic Pro 工作流：X 混音台、E/P 编辑器/卷帘、C 循环区
            Key::Character('x') => Resolution::Action(Action::ToggleMixer),
            Key::Character('e') | Key::Character('p') => Resolution::Action(Action::ToggleEditor),
            Key::Character('c') => Resolution::Action(Action::ToggleCycle),
            // 单键横向缩放：= / + / -
            Key::Character('=') | Key::Character('+') => Resolution::Action(Action::ZoomIn),
            Key::Character('-') => Resolution::Action(Action::ZoomOut),
            _ => Resolution::PassThrough,
        }
    }
}

impl Default for InputContext {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use Action::{
        AcceptAiSuggestion, AuditionMain, AuditionProposal, Cancel, DeleteSelection, Duplicate,
        FocusSidebarSearch, GoToBeginning, MoveSelectedTrackBy, NewProject, NewTrack, NudgeClipMs,
        NudgeMixerChannel, NudgeSelection, OpenCommandPalette, OpenProject, OpenTimeMachine,
        PlayPause, Redo, ResizeSelectionDuration, ResumeFromCursor, SaveProject, SaveProjectAs,
        SelectConsoleTab, SelectTool, SelectTrackBy, ShowView, SplitAtPlayhead, ToggleAiDrawer,
        ToggleAutomation, ToggleClipMute, ToggleConsoleMaximize, ToggleCycle, ToggleEditor,
        ToggleMetronome, ToggleMixer, TogglePencilTool, ToggleRecord, ToggleTrackMute,
        ToggleTrackSolo, ToggleView, Undo, VerticalZoomIn, VerticalZoomOut, ZoomIn, ZoomOut,
        ZoomToFit, ZoomToSelection,
    };
    use Focus::{MainCanvas, Other, TextInput};
    use MixerParam::{Pan, Volume};
    use PhysicalKey::{
        Backspace, BracketLeft, BracketRight, Delete, Digit, DownArrow, Enter, Equal, Escape, F3,
        F5, F6, F7, F8, F9, KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyH, KeyK, KeyM, KeyN, KeyO, KeyP,
        KeyR, KeyS, KeyT, KeyX, KeyY, KeyZ, LeftArrow, Minus, RightArrow, Space, Tab, UpArrow,
    };
    use Resolution::{Action as Act, ConsumedByIme, PassThrough};

    /// 逻辑键的短别名。不能直接 `use LogicalKey::{...}`：`PhysicalKey` 有同名变体
    /// （`Space`/`Tab`/…）已在作用域里，两个 `use` 会撞名。类型别名上的变体路径
    /// （`LKey::Space`）让两条入口在判据里一眼可辨。
    type LKey = LogicalKey;

    fn canvas() -> InputContext {
        let mut ctx = InputContext::new();
        ctx.set_focus(MainCanvas);
        ctx
    }

    fn text_field() -> InputContext {
        let mut ctx = InputContext::new();
        ctx.set_focus(TextInput);
        ctx
    }

    // ---------------------------------------------------------------- 判据 1
    /// 判据 1 (SKILL 规则 2): **IME 合成态下 `Space` 不得触发播放**。
    ///
    /// 曾经在把 `if self.composing` 分支删掉之后变红 (得到 `Action(PlayPause)`) ——
    /// 那正是中文输入法选词按空格会误播走带的真实事故。
    #[test]
    fn space_while_composing_never_plays() {
        let mut ctx = text_field();
        ctx.begin_composition();
        assert!(ctx.is_composing());
        assert_eq!(ctx.resolve(Space, Modifiers::none()), ConsumedByIme);
        assert_ne!(ctx.resolve(Space, Modifiers::none()), Act(PlayPause));
    }

    #[test]
    fn logic_pro_workflow_shortcuts_resolve_correctly() {
        let ctx = canvas();
        // 1. Logic view shortcuts
        assert_eq!(ctx.resolve(KeyX, Modifiers::none()), Act(ToggleMixer));
        assert_eq!(ctx.resolve(KeyE, Modifiers::none()), Act(ToggleEditor));
        assert_eq!(ctx.resolve(KeyP, Modifiers::none()), Act(ToggleEditor));
        assert_eq!(
            ctx.resolve(KeyA, Modifiers::meta_shift()),
            Act(ToggleAutomation)
        );
        assert_eq!(
            ctx.resolve(KeyA, Modifiers::ctrl_shift()),
            Act(ToggleAutomation)
        );
        assert_eq!(ctx.resolve(KeyC, Modifiers::none()), Act(ToggleCycle));

        // 2. ADR-0074 D2：Ctrl/Cmd+T = 在播放头处切分（Logic Cmd+T）；新建轨道是 Cmd/Ctrl+N。
        assert_eq!(ctx.resolve(KeyT, Modifiers::meta()), Act(SplitAtPlayhead));
        assert_eq!(ctx.resolve(KeyT, Modifiers::ctrl()), Act(SplitAtPlayhead));

        // 3. Horizontal zoom
        assert_eq!(ctx.resolve(Equal, Modifiers::none()), Act(ZoomIn));
        assert_eq!(ctx.resolve(Equal, Modifiers::meta()), Act(ZoomIn));
        assert_eq!(ctx.resolve(Minus, Modifiers::none()), Act(ZoomOut));
        assert_eq!(ctx.resolve(Minus, Modifiers::meta()), Act(ZoomOut));
        // ⚠ `Cmd/Ctrl+→/←` **不**是横向缩放（2026-11-07 UI 支跟进）：
        // 本支初版曾把它们绑成缩放并在此加了两条断言，但既有判据
        // `arrow_keys_resolve_to_the_four_spec_nudge_steps` 要求
        // `Cmd/Ctrl+←/→` 归文本 / 系统 caret 语义、必须放行 —— 两条判据
        // 互相矛盾，不可能同时绿。权威是既有判据（基底已有、带维护史），
        // 故删掉本支加的两条断言；键盘横向缩放只走 `=`/`-`（上四条）。
        assert_eq!(ctx.resolve(RightArrow, Modifiers::meta()), PassThrough);
        assert_eq!(ctx.resolve(LeftArrow, Modifiers::meta()), PassThrough);

        // 4. Vertical zoom（⚠ 2026-11-07 按 Logic Pro 对调：Cmd+↓ = 放大、Cmd+↑ = 缩小。
        // 此前是 Cmd+↑ = 放大、Cmd+↓ = 缩小，与 Logic 相反。）
        assert_eq!(
            ctx.resolve(UpArrow, Modifiers::meta()),
            Act(VerticalZoomOut)
        );
        assert_eq!(
            ctx.resolve(DownArrow, Modifiers::meta()),
            Act(VerticalZoomIn)
        );

        // 4b. Move track（Cmd+Shift+↑/↓ = 选中轨上移 / 下移一格；该格此前是空的）。
        assert_eq!(
            ctx.resolve(UpArrow, Modifiers::meta_shift()),
            Act(MoveSelectedTrackBy(-1))
        );
        assert_eq!(
            ctx.resolve(DownArrow, Modifiers::meta_shift()),
            Act(MoveSelectedTrackBy(1))
        );

        // 5. In TextInput: bare keys must pass through
        let tf = text_field();
        assert_eq!(tf.resolve(KeyX, Modifiers::none()), PassThrough);
        assert_eq!(tf.resolve(KeyE, Modifiers::none()), PassThrough);
        assert_eq!(tf.resolve(KeyA, Modifiers::none()), PassThrough);

        // 6. Composing IME: must be consumed in text field
        let mut comp = text_field();
        comp.begin_composition();
        assert_eq!(comp.resolve(KeyX, Modifiers::none()), ConsumedByIme);
        assert_eq!(comp.resolve(KeyA, Modifiers::none()), ConsumedByIme);
    }

    /// 合成态下**所有**单键热键都被吞掉, 不只是 `Space`。
    ///
    /// 曾经在把 `ConsumedByIme` 改成只对 `Space` 生效后变红 (`KeyB` 漏成了动作)。
    #[test]
    fn composing_swallows_every_bare_shortcut() {
        let mut ctx = text_field();
        ctx.begin_composition();
        for key in [
            Space,
            KeyB,
            KeyZ,
            Digit(2),
            BracketLeft,
            BracketRight,
            Escape,
            Enter,
            Tab,
        ] {
            assert_eq!(
                ctx.resolve(key, Modifiers::none()),
                ConsumedByIme,
                "合成态下 {key:?} 必须被输入法吞掉 [UI-A11Y-002]"
            );
        }
        // `Shift+Space` 也不行 —— 它同样是单键 + 修饰键的走带动作。
        assert_eq!(ctx.resolve(Space, Modifiers::shift()), ConsumedByIme);
    }

    // ---------------------------------------------------------------- 判据 2
    /// 判据 2 (SKILL 规则 2): **`Tab` 在文本输入框内不切视图**。
    ///
    /// 曾经在把 `Focus::TextInput` 分支删掉后变红 (得到 `Action(ToggleView)`)。
    #[test]
    fn tab_in_text_input_does_not_switch_view() {
        let ctx = text_field();
        assert_eq!(ctx.resolve(Tab, Modifiers::none()), PassThrough);
        assert_ne!(ctx.resolve(Tab, Modifiers::none()), Act(ToggleView));
    }

    /// 非合成态的文本域里, 单键热键同样被屏蔽 (规范 §7.1 的"文本输入时屏蔽单键热键")。
    #[test]
    fn bare_shortcuts_are_blocked_in_text_input_even_without_composition() {
        let ctx = text_field();
        assert!(!ctx.is_composing());
        assert_eq!(ctx.resolve(Space, Modifiers::none()), PassThrough);
        assert_eq!(ctx.resolve(KeyB, Modifiers::none()), PassThrough);
        assert_eq!(ctx.resolve(Digit(2), Modifiers::none()), PassThrough);
    }

    /// 文本域里的 `Cmd/Ctrl+Z` 归文本框 (文本撤销), 不劫持成 DAW 的历史回滚。
    /// 这是规范没写、由本实现显式决定的策略, 见模块文档与 notes 的 needs。
    #[test]
    fn command_z_in_text_input_belongs_to_the_text_field() {
        let ctx = text_field();
        assert_eq!(ctx.resolve(KeyZ, Modifiers::meta()), PassThrough);
        assert_eq!(ctx.resolve(KeyZ, Modifiers::ctrl_shift()), PassThrough);
    }

    /// `F5`/`F6` 即便在合成态也直达视图 —— 输入法不消费功能键。
    #[test]
    fn f5_f6_stay_global_even_while_composing() {
        let mut ctx = text_field();
        ctx.begin_composition();
        assert_eq!(
            ctx.resolve(F5, Modifiers::none()),
            Act(ShowView(View::Session))
        );
        assert_eq!(
            ctx.resolve(F6, Modifiers::none()),
            Act(ShowView(View::Arrangement))
        );
    }

    // ---------------------------------------------------------------- 画布焦点
    /// `Tab` 在画布聚焦时切视图, 在其它控件上放行 (规范 §2.2 的 MUST)。
    #[test]
    fn tab_switches_view_only_on_the_main_canvas() {
        assert_eq!(canvas().resolve(Tab, Modifiers::none()), Act(ToggleView));

        let mut other = InputContext::new();
        other.set_focus(Other);
        assert_eq!(other.resolve(Tab, Modifiers::none()), PassThrough);
    }

    #[test]
    fn space_plays_on_canvas_and_on_other_widgets() {
        assert_eq!(canvas().resolve(Space, Modifiers::none()), Act(PlayPause));

        let mut other = InputContext::new();
        other.set_focus(Other);
        assert_eq!(other.resolve(Space, Modifiers::none()), Act(PlayPause));
        assert_eq!(
            other.resolve(Space, Modifiers::shift()),
            Act(ResumeFromCursor)
        );
    }

    // ---------------------------------------------------------------- 历史
    #[test]
    fn undo_requires_a_command_modifier() {
        assert_eq!(canvas().resolve(KeyZ, Modifiers::meta()), Act(Undo));
        assert_eq!(canvas().resolve(KeyZ, Modifiers::ctrl()), Act(Undo));
        // 裸 `Z` 是缩放聚焦, 不是撤销 —— 两条动作不能混。
        assert_eq!(
            canvas().resolve(KeyZ, Modifiers::none()),
            Act(ZoomToSelection)
        );
        // 裸 `Shift+Z` 是全曲总览
        assert_eq!(canvas().resolve(KeyZ, Modifiers::shift()), Act(ZoomToFit));
    }

    #[test]
    fn command_shift_z_is_redo() {
        assert_eq!(canvas().resolve(KeyZ, Modifiers::ctrl_shift()), Act(Redo));
    }

    /// T-FIX-2005384：`Ctrl/Cmd+Y` 是第二条重做入口，与 `Cmd/Ctrl+Shift+Z` 同解；
    /// 邻居格一位不动（裸 Y 无绑定、`Ctrl+Shift+Y` / `Ctrl+Alt+Y` 仍放行）。
    #[test]
    fn command_y_is_redo_and_does_not_disturb_its_neighbours() {
        assert_eq!(canvas().resolve(KeyY, Modifiers::ctrl()), Act(Redo));
        assert_eq!(canvas().resolve(KeyY, Modifiers::meta()), Act(Redo));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('y'), Modifiers::ctrl()),
            Act(Redo)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('y'), Modifiers::meta()),
            Act(Redo)
        );
        // 原入口不受影响。
        assert_eq!(canvas().resolve(KeyZ, Modifiers::ctrl_shift()), Act(Redo));
        // 邻居格：裸 Y 没有占用；Shift / Alt 变体仍归文本 / 放行。
        assert_ne!(canvas().resolve(KeyY, Modifiers::none()), Act(Redo));
        assert_ne!(canvas().resolve(KeyY, Modifiers::ctrl_shift()), Act(Redo));
        assert_ne!(canvas().resolve(KeyY, Modifiers::ctrl_alt()), Act(Redo));
    }

    #[test]
    fn time_machine_and_duplicate_need_their_exact_combo() {
        let mut mods = Modifiers::meta();
        mods.shift = true;
        assert_eq!(canvas().resolve(KeyH, mods), Act(OpenTimeMachine));
        // 少了 Shift 就不是时光机
        assert_eq!(canvas().resolve(KeyH, Modifiers::meta()), PassThrough);
        assert_eq!(canvas().resolve(KeyD, Modifiers::meta()), Act(Duplicate));
        // 裸 `D` 不是复制 (规范没有裸 D)
        assert_eq!(canvas().resolve(KeyD, Modifiers::none()), PassThrough);
    }

    #[test]
    fn sidebar_and_console_toggles_are_decoupled_from_bare_letters() {
        // T-FIX-401：`Action::ToggleSidebar` 与 `Cmd/Ctrl+Alt+B` 已随废弃的折叠功能删除；
        // 该组合键现在不绑定任何动作（放行），裸 `B` 仍是笔刷切换。
        assert_eq!(canvas().resolve(KeyB, Modifiers::ctrl_alt()), PassThrough);
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::ctrl_alt()),
            Act(ToggleConsoleMaximize)
        );
        // 与单键解耦的关键: 裸 `B` 仍然是笔刷切换
        assert_eq!(
            canvas().resolve(KeyB, Modifiers::none()),
            Act(TogglePencilTool)
        );
    }

    /// 判据：`Cmd/Ctrl+K` = 打开命令面板（T-FIX-1164 / T-FIX-2002032）。
    ///
    /// 钉四件事：① 物理码与逻辑键两条入口同解；② `Cmd`（meta）侧同解；
    /// ③ 邻居键一位不动 —— 裸 `K` / `Shift+K` / `Alt+K` / `Cmd+Shift+K` 仍放行；
    /// ④ 文本域焦点整体放行（命令面板入口不劫持正在输入的文本）。
    #[test]
    fn ctrl_k_opens_the_command_palette_and_does_not_disturb_its_neighbours() {
        assert_eq!(
            canvas().resolve(KeyK, Modifiers::ctrl()),
            Act(OpenCommandPalette)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('k'), Modifiers::ctrl()),
            Act(OpenCommandPalette)
        );
        let meta = Modifiers::meta();
        assert_eq!(canvas().resolve(KeyK, meta), Act(OpenCommandPalette));

        // 规范没点名的修饰组合一律放行。
        assert_eq!(canvas().resolve(KeyK, Modifiers::none()), PassThrough);
        assert_eq!(canvas().resolve(KeyK, Modifiers::alt()), PassThrough);
        assert_eq!(canvas().resolve(KeyK, Modifiers::shift()), PassThrough);
    }

    /// 判据（T-FIX-1482 / T-FIX-2002043）：`Cmd/Ctrl+N` = 新建空白工程，
    /// `Cmd/Ctrl+Shift+N` = 新建 MIDI 轨；两条入口物理码/逻辑键同解、
    /// `Cmd`（meta）侧同解，未点名的 `Alt`/`Cmd+Alt` 变体仍放行。
    #[test]
    fn ctrl_n_opens_a_new_project_and_shift_n_adds_a_track() {
        assert_eq!(canvas().resolve(KeyN, Modifiers::ctrl()), Act(NewProject));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('n'), Modifiers::ctrl()),
            Act(NewProject)
        );
        assert_eq!(canvas().resolve(KeyN, Modifiers::meta()), Act(NewProject));

        let ctrl_shift = Modifiers {
            shift: true,
            ..Modifiers::ctrl()
        };
        assert_eq!(canvas().resolve(KeyK, ctrl_shift), PassThrough);
        assert_eq!(canvas().resolve(KeyN, ctrl_shift), Act(NewTrack));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('n'), ctrl_shift),
            Act(NewTrack)
        );

        // 邻居一位不动：裸 N / Alt+N 放行；Cmd/Ctrl+Alt+N 仍是节拍器（既有binding）。
        assert_eq!(canvas().resolve(KeyN, Modifiers::none()), PassThrough);
        assert_eq!(canvas().resolve(KeyN, Modifiers::alt()), PassThrough);
        let ctrl_alt = Modifiers {
            alt: true,
            ..Modifiers::ctrl()
        };
        assert_eq!(canvas().resolve(KeyK, ctrl_alt), PassThrough);
        assert_eq!(canvas().resolve(KeyN, ctrl_alt), Act(ToggleMetronome));
    }

    /// 判据：`Cmd/Ctrl+Alt+A` = 展开 / 收起 AI 抽屉（键盘入口，界面决定）。
    ///
    /// 钉四件事：① 物理码与逻辑键两条入口同解；② `Cmd`（meta）侧同解；
    /// ③ 邻居键一位不动 —— 裸 `A` / `Alt+A` / `Shift+A` / `Cmd/Ctrl+Alt+Shift+A` 仍放行；
    /// ④ 文本域焦点整体放行（与其余组合键同一口径）。
    #[test]
    fn ctrl_alt_a_is_the_ai_drawer_entry_and_does_not_disturb_its_neighbours() {
        assert_eq!(
            canvas().resolve(KeyA, Modifiers::ctrl_alt()),
            Act(ToggleAiDrawer)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('a'), Modifiers::ctrl_alt()),
            Act(ToggleAiDrawer)
        );
        let meta_alt = Modifiers {
            meta: true,
            alt: true,
            ..Modifiers::none()
        };
        assert_eq!(canvas().resolve(KeyA, meta_alt), Act(ToggleAiDrawer));

        // 规范没点名的修饰组合一律放行。
        assert_eq!(canvas().resolve(KeyA, Modifiers::none()), PassThrough);
        assert_eq!(canvas().resolve(KeyA, Modifiers::alt()), PassThrough);
        assert_eq!(canvas().resolve(KeyA, Modifiers::shift()), PassThrough);
        let ctrl_alt_shift = Modifiers {
            shift: true,
            ..Modifiers::ctrl_alt()
        };
        assert_eq!(canvas().resolve(KeyA, ctrl_alt_shift), PassThrough);

        // 文本域：整体放行。
        assert_eq!(
            text_field().resolve(KeyA, Modifiers::ctrl_alt()),
            PassThrough
        );
    }

    /// 判据：`Alt+↑` / `Alt+↓` = 选上一条 / 下一条轨（键盘入口，界面决定）。
    ///
    /// 钉三件事：① 物理码与逻辑键两条入口同解（含方向）；② 邻居**一位不动** ——
    /// 裸 `↑/↓`（半音微调）、`Shift+↑/↓`（八度）、`Cmd/Ctrl+Alt+↑/↓`（音量微调）、
    /// `Alt+←/→`（1 tick）都保持原义；③ 文本域焦点整体放行。
    #[test]
    fn alt_up_and_down_move_the_track_selection_and_do_not_disturb_their_neighbours() {
        assert_eq!(
            canvas().resolve(UpArrow, Modifiers::alt()),
            Act(SelectTrackBy(-1))
        );
        assert_eq!(
            canvas().resolve(DownArrow, Modifiers::alt()),
            Act(SelectTrackBy(1))
        );
        assert_eq!(
            canvas().resolve_logical(LKey::UpArrow, Modifiers::alt()),
            Act(SelectTrackBy(-1))
        );
        assert_eq!(
            canvas().resolve_logical(LKey::DownArrow, Modifiers::alt()),
            Act(SelectTrackBy(1))
        );

        // 邻居：裸键 / Shift / Cmd+Alt 的既有语义一位不动。
        // `[UI-NOTE-005]` §3.5 项 2：裸 `↑` = **一个半音**（项 1 的网格步长只属于 `←/→`）。
        assert_eq!(
            canvas().resolve(UpArrow, Modifiers::none()),
            Act(NudgeSelection {
                step: NudgeStep::Semitone,
                direction: 1,
            })
        );
        assert_eq!(
            canvas().resolve(DownArrow, Modifiers::shift()),
            Act(NudgeSelection {
                step: NudgeStep::Octave,
                direction: -1,
            })
        );
        assert_eq!(
            canvas().resolve(UpArrow, Modifiers::ctrl_alt()),
            Act(NudgeMixerChannel {
                param: Volume,
                direction: 1,
            })
        );
        assert_eq!(
            canvas().resolve(LeftArrow, Modifiers::alt()),
            Act(NudgeSelection {
                step: NudgeStep::Tick,
                direction: -1,
            })
        );

        // `Shift` 变体是**未点名**的组合 ⇒ 如实放行（新键只占它点名的那一格；与
        // 第 3 步 `Cmd/Ctrl+Alt+Shift+方向` 的既有口径一致）。
        let alt_shift = Modifiers {
            shift: true,
            ..Modifiers::alt()
        };
        assert_eq!(canvas().resolve(UpArrow, alt_shift), PassThrough);
        assert_eq!(canvas().resolve(DownArrow, alt_shift), PassThrough);

        // 文本域：整体放行。
        assert_eq!(text_field().resolve(UpArrow, Modifiers::alt()), PassThrough);
    }

    /// 判据：裸 `M` / `S` = 拨**选中轨**的静音 / 独奏（键盘入口，界面决定）。
    ///
    /// 这一条同时钉三件事：① 新键真的解析出那两条动作（物理码与逻辑键两条入口同解）；
    /// ② `Cmd/Ctrl+Alt+M` 的既有语义一位没变；③ 规范没点名的组合（`Shift+M` / `Shift+S`）
    /// 如实放行，文本域焦点下一律不消费。
    #[test]
    fn bare_m_and_s_toggle_the_selected_tracks_mute_and_solo() {
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::none()),
            Act(ToggleTrackMute)
        );
        assert_eq!(
            canvas().resolve(KeyS, Modifiers::none()),
            Act(ToggleTrackSolo)
        );
        // GUI 路径（逻辑键）与物理码路径**同解**。
        assert_eq!(
            canvas().resolve_logical(LKey::Character('m'), Modifiers::none()),
            Act(ToggleTrackMute)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('s'), Modifiers::none()),
            Act(ToggleTrackSolo)
        );
        // 既有组合不被覆盖：`Cmd/Ctrl+Alt+M` 仍是控制台最大化。
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::ctrl_alt()),
            Act(ToggleConsoleMaximize)
        );
        // 未被点名的组合一律放行（⛔ 不猜一个相近语义）。
        assert_eq!(canvas().resolve(KeyM, Modifiers::shift()), PassThrough);
        assert_eq!(canvas().resolve(KeyS, Modifiers::shift()), PassThrough);
        // 文本域焦点：整体放行给表单（IME / 输入法策略在解析最前面）。
        assert_eq!(text_field().resolve(KeyM, Modifiers::none()), PassThrough);
        assert_eq!(text_field().resolve(KeyS, Modifiers::none()), PassThrough);
        // ⚠ `Cmd/Ctrl+S` 与 `Cmd/Ctrl+Shift+S` **不再是放行**：它们是保存 / 另存为
        // （见 `ctrl_s_is_the_save_entry_and_does_not_disturb_its_neighbours`
        // 与 `ctrl_shift_s_is_the_save_as_entry`）。
    }

    /// 判据：`Cmd/Ctrl+M` = 拨**选中剪辑**的静音（**界面决定**，⛔ 不是规范点名），且不扰动邻居。
    ///
    /// 这一条钉三件事（缺任一就不是"每一键只做一件事"）：
    /// 1. **两条入口同解**为 [`Action::ToggleClipMute`]（物理码 / 逻辑键 —— `N2` 裁决 (1)）；
    /// 2. 邻居语义一位不动：裸 `m` 仍是**轨**静音（作用域是 `selected-track-id`），
    ///    `Cmd/Ctrl+Alt+M` 仍是控制台最大化 —— 三格**互不相干**；
    /// 3. 规范没点名的组合（`Cmd/Ctrl+Shift+M`）如实放行，文本域焦点下一律不消费。
    #[test]
    fn ctrl_m_mutes_the_selected_clip_without_disturbing_its_neighbours() {
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::ctrl()),
            Act(ToggleClipMute)
        );
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::meta()),
            Act(ToggleClipMute)
        );
        // GUI 路径（逻辑键）与物理码路径**同解**。
        assert_eq!(
            canvas().resolve_logical(LKey::Character('m'), Modifiers::ctrl()),
            Act(ToggleClipMute)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('m'), Modifiers::meta()),
            Act(ToggleClipMute)
        );

        // ---- ② 邻居键一位不动 ----
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::none()),
            Act(ToggleTrackMute),
            "裸 `m` 必须是**轨**静音（剪辑静音必须带修饰）"
        );
        assert_eq!(
            canvas().resolve(KeyM, Modifiers::ctrl_alt()),
            Act(ToggleConsoleMaximize),
            "`Cmd/Ctrl+Alt+M` 仍是控制台最大化（新键只占它点名的那一格）"
        );
        // ---- ③ 未被点名的组合一律放行（⛔ 不猜一个相近语义）----
        assert_eq!(
            canvas().resolve(
                KeyM,
                Modifiers {
                    shift: true,
                    ..Modifiers::ctrl()
                }
            ),
            PassThrough
        );
        // 文本域焦点：整体放行给表单（与保存 / 打开键同一口径）。
        assert_eq!(text_field().resolve(KeyM, Modifiers::ctrl()), PassThrough);
    }

    /// 判据：`Cmd/Ctrl+S` = 保存工程（**界面决定**，⛔ 不是规范点名），且不扰动邻居。
    ///
    /// 三条子句（缺一条就不是"这一键只做一件事"）：
    /// 1. **两条入口同解**为 [`Action::SaveProject`]（GUI 绑逻辑键、无头绑物理码 ——
    ///    `N2` 裁决 (1)）；
    /// 2. 邻居键语义一位不动：裸 `S` 仍是独奏；`Cmd/Ctrl+Alt+S` 仍**放行**。
    ///    `Cmd/Ctrl+Shift+S` 自 2026-10-31 起是 [`Action::SaveProjectAs`]
    ///    （见 `ctrl_shift_s_is_the_save_as_entry`），两格互不相干；
    /// 3. 文本框聚焦时整体放行 —— 与 `Cmd/Ctrl+Z` 同一口径（输入框里归文本控件）。
    #[test]
    fn ctrl_s_is_the_save_entry_and_does_not_disturb_its_neighbours() {
        // ① 物理码入口与逻辑键入口同解。
        assert_eq!(canvas().resolve(KeyS, Modifiers::ctrl()), Act(SaveProject));
        assert_eq!(canvas().resolve(KeyS, Modifiers::meta()), Act(SaveProject));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('s'), Modifiers::ctrl()),
            Act(SaveProject)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('s'), Modifiers::meta()),
            Act(SaveProject)
        );

        // ② 邻居键不动。
        assert_eq!(
            canvas().resolve(KeyS, Modifiers::none()),
            Act(ToggleTrackSolo),
            "裸 `S` 仍是独奏（保存必须带修饰）"
        );
        assert_eq!(canvas().resolve(KeyS, Modifiers::ctrl_alt()), PassThrough);
        // ⚠ `Cmd/Ctrl+Shift+S` 不再在这里：它是另存为键（下一条判据）。

        // ③ 文本框聚焦：整体放行。
        assert_eq!(text_field().resolve(KeyS, Modifiers::ctrl()), PassThrough);
    }

    /// 判据：`Cmd/Ctrl+Shift+S` = **另存为**（**界面决定**，⛔ 不是规范点名）。
    ///
    /// 三条子句：
    /// 1. **两条入口同解**为 [`Action::SaveProjectAs`]（物理码 / 逻辑键 —— `N2` 裁决 (1)）；
    /// 2. 邻居键语义一位不动：裸 `S` 仍是独奏、`Cmd/Ctrl+S` 仍是保存、
    ///    `Cmd/Ctrl+Alt+S` 仍**放行**（"另存为副本"之类是另一套界面决定）；
    /// 3. 文本框聚焦时**单独放行到另存为**（T-FIX-1505）—— ⛔ 不再与
    ///    [`Action::SaveProject`] 那样整体放行；组字中仍归输入法。
    #[test]
    fn ctrl_shift_s_is_the_save_as_entry() {
        // ① 物理码入口与逻辑键入口同解。
        assert_eq!(
            canvas().resolve(KeyS, Modifiers::ctrl_shift()),
            Act(SaveProjectAs)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('s'), Modifiers::ctrl_shift()),
            Act(SaveProjectAs)
        );
        assert_eq!(
            canvas().resolve_logical(
                LKey::Character('s'),
                Modifiers {
                    shift: true,
                    ..Modifiers::meta()
                }
            ),
            Act(SaveProjectAs)
        );

        // ② 邻居键不动。
        assert_eq!(
            canvas().resolve(KeyS, Modifiers::none()),
            Act(ToggleTrackSolo)
        );
        assert_eq!(canvas().resolve(KeyS, Modifiers::ctrl()), Act(SaveProject));
        assert_eq!(canvas().resolve(KeyS, Modifiers::ctrl_alt()), PassThrough);
        assert_eq!(canvas().resolve(KeyS, Modifiers::shift()), PassThrough);

        // ③ 文本框聚焦：T-FIX-1505 起 `Ctrl+Shift+S` 单独放行到另存为（⛔ 不再整体放行）。
        //    完整文本焦点判据见 ctrl_shift_s_in_text_field_opens_save_as_without_leaving_the_text_field。
        assert_eq!(
            text_field().resolve(KeyS, Modifiers::ctrl_shift()),
            Act(SaveProjectAs)
        );
    }

    /// 判据：`Cmd/Ctrl+O` = 打开工程（**界面决定**，⛔ 不是规范点名），且不扰动邻居。
    ///
    /// 三条子句：
    /// 1. **两条入口同解**为 [`Action::OpenProject`]（物理码 / 逻辑键 —— `N2` 裁决 (1)）；
    /// 2. 邻居键语义一位不动：`Cmd/Ctrl+Shift+O` 与 `Cmd/Ctrl+Alt+O` 仍**放行**
    ///    （"打开最近"需要一套新的界面决定，⛔ 不顺手发明）；
    /// 3. 文本框聚焦时整体放行 —— 与 `Cmd/Ctrl+S` / `Cmd/Ctrl+Z` 同一口径。
    #[test]
    fn ctrl_o_is_the_open_entry_and_does_not_disturb_its_neighbours() {
        // ① 物理码入口与逻辑键入口同解。
        assert_eq!(canvas().resolve(KeyO, Modifiers::ctrl()), Act(OpenProject));
        assert_eq!(canvas().resolve(KeyO, Modifiers::meta()), Act(OpenProject));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('o'), Modifiers::ctrl()),
            Act(OpenProject)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('o'), Modifiers::meta()),
            Act(OpenProject)
        );

        // ② 邻居键不动：`Shift` / `Alt` 变体仍放行；裸 `O` 不在任何一步里 ⇒ 也放行。
        assert_eq!(canvas().resolve(KeyO, Modifiers::ctrl_shift()), PassThrough);
        assert_eq!(canvas().resolve(KeyO, Modifiers::ctrl_alt()), PassThrough);
        assert_eq!(canvas().resolve(KeyO, Modifiers::none()), PassThrough);

        // ③ 文本框聚焦：整体放行。
        assert_eq!(text_field().resolve(KeyO, Modifiers::ctrl()), PassThrough);
    }

    /// 判据：裸 `R` = 录制开 / 关（**界面决定**，⛔ 不是规范点名），且不扰动邻居。
    ///
    /// 三条子句：
    /// 1. **两条入口同解**为 [`Action::ToggleRecord`]（物理码 / 逻辑键 —— `N2` 裁决 (1)）；
    /// 2. 带修饰的 `R` 一位不动：`Cmd/Ctrl+R` / `Shift+R` / `Alt+R` 仍**放行**
    ///    （"重载 / 刷新"之类是另一套界面决定，⛔ 不顺手发明）；
    /// 3. 文本框聚焦时整体放行 —— 与裸 `M` / `S` 同一口径。
    #[test]
    fn bare_r_toggles_record_and_does_not_disturb_its_neighbours() {
        // ① 物理码入口与逻辑键入口同解。
        assert_eq!(canvas().resolve(KeyR, Modifiers::none()), Act(ToggleRecord));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('r'), Modifiers::none()),
            Act(ToggleRecord)
        );

        // ② 带修饰的变体不动。
        assert_eq!(canvas().resolve(KeyR, Modifiers::ctrl()), PassThrough);
        assert_eq!(canvas().resolve(KeyR, Modifiers::meta()), PassThrough);
        assert_eq!(canvas().resolve(KeyR, Modifiers::shift()), PassThrough);
        assert_eq!(canvas().resolve(KeyR, Modifiers::alt()), PassThrough);

        // ③ 文本框聚焦：整体放行（在输入框里按 `r` 是打字母）。
        assert_eq!(text_field().resolve(KeyR, Modifiers::none()), PassThrough);
    }

    /// 判据：`F3`/`F7`/`F8`/`F9` = 直达控制台四个标签（**界面决定**，⛔ 不是规范点名）。
    ///
    /// 四条子句：
    /// 1. **两条入口同解**为 [`Action::SelectConsoleTab`]（物理码 / 逻辑键 —— `N2` 裁决 (1)）；
    /// 2. 下标与 [`crate::scene::CONSOLE_TABS`] 的**一一对应**（下表是唯一事实源，
    ///    ⛔ 不在这里手抄标签名）；
    /// 3. 带修饰的变体仍放行（`Cmd/Ctrl+F7` / `Shift+F7` / `Alt+F7` 都没有被点名）；
    /// 4. **文本域 / IME 策略优先于它们** —— 与 `F5`/`F6` 的全局档**不同**：
    ///    输入框里是 `PassThrough`、合成态是 `ConsumedByIme`。
    ///
    /// `F3` 是第四格「设备堆叠」（T-FIX-377：命令面板 `tab-stacked` 的 shortcut
    /// 文案就是 `F3`，此前解析表里没有臂，界面层却有一条 `F3 → 混音控制台最大化`
    /// 的旧臂，两层说的不是同一个动作 —— 本单把两层都改成「设备堆叠」）。
    #[test]
    fn f3_f7_f8_f9_pick_console_tabs_and_stay_behind_the_text_policy() {
        // ① + ② 两条入口同解，且下标覆盖 `scene::CONSOLE_TABS` 的全部五格
        // （路由图是第 5 格，下标 4，没有对应 F 键 —— F3/F7/F8/F9 只覆盖前四格）。
        assert_eq!(crate::scene::CONSOLE_TABS.len(), 5);
        for (name, index, key) in [
            ("F3", 3u8, F3),
            ("F7", 0u8, F7),
            ("F8", 1u8, F8),
            ("F9", 2u8, F9),
        ] {
            assert_eq!(
                canvas().resolve(key, Modifiers::none()),
                Act(SelectConsoleTab { index }),
                "物理码入口：{name} 必须解出下标 {index}"
            );
        }
        for (index, text) in [
            (3u8, "\u{f706}"),
            (0u8, "\u{f70a}"),
            (1u8, "\u{f70b}"),
            (2u8, "\u{f70c}"),
        ] {
            assert_eq!(
                canvas().resolve_logical(
                    LogicalKey::from_text(text).expect("F 键文本"),
                    Modifiers::none()
                ),
                Act(SelectConsoleTab { index })
            );
        }

        // ③ 带修饰的变体放行。
        for modifiers in [
            Modifiers::ctrl(),
            Modifiers::meta(),
            Modifiers::shift(),
            Modifiers::alt(),
        ] {
            assert_eq!(canvas().resolve(F7, modifiers), PassThrough);
            assert_eq!(canvas().resolve(F3, modifiers), PassThrough);
        }

        // ④ 文本域策略**先行**：输入框里放行，合成态被吞。
        assert_eq!(text_field().resolve(F7, Modifiers::none()), PassThrough);
        assert_eq!(text_field().resolve(F3, Modifiers::none()), PassThrough);
        let mut composing = InputContext::new();
        composing.set_focus(TextInput);
        composing.begin_composition();
        assert_eq!(composing.resolve(F8, Modifiers::none()), ConsumedByIme);
        assert_eq!(composing.resolve(F3, Modifiers::none()), ConsumedByIme);
    }

    /// D-UI-18 的 **A 层**（纯解析）：`Cmd/Ctrl+F` 解出"把键盘焦点交给左栏搜索框"。
    /// 活窗口那一层在 `tests/search_focus_key.rs`（两层不可互相代替：这一层证明
    /// 状态机把这一个键位**认成**这一个动作，那一层证明认出来之后**真有人接**）。
    #[test]
    fn cmd_ctrl_f_focuses_the_sidebar_search_and_stays_behind_the_text_policy() {
        // ① 两条入口同解（物理码 / 逻辑键 —— `N2` 裁决 (1) 的同一纪律）。
        // `command()` 同时认 `ctrl` 与 `meta`（macOS 上 Slint 把 `Cmd` 送进 `control`，
        // 见本文件 [`Modifiers`] 的文档），因此两个都得解出同一个动作。
        assert_eq!(
            canvas().resolve(KeyF, Modifiers::ctrl()),
            Act(FocusSidebarSearch),
            "物理码入口：`Ctrl+F`"
        );
        assert_eq!(
            canvas().resolve(KeyF, Modifiers::meta()),
            Act(FocusSidebarSearch),
            "物理码入口：`Cmd+F`（macOS 那一侧的字段）"
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('f'), Modifiers::ctrl()),
            Act(FocusSidebarSearch),
            "逻辑键入口（GUI 路径实际走的一条）"
        );

        // ② 未点名的变体**如实放行**（⛔ 不顺手发明"聚焦下一个控件"这类邻近语义）。
        for modifiers in [
            Modifiers::none(),
            Modifiers::shift(),
            Modifiers::alt(),
            Modifiers::ctrl_shift(),
            Modifiers::ctrl_alt(),
        ] {
            assert_eq!(
                canvas().resolve(KeyF, modifiers),
                PassThrough,
                "`f` 的修饰组合 {modifiers:?} 未被点名 ⇒ 放行"
            );
        }

        // ③ 文本域策略**先行**：焦点已经在某个输入框时，连 `Cmd/Ctrl+F` 都不归 DAW 管
        //（否则在框里敲 `Cmd+F` 会把焦点抢走 —— 与 `F7`/`F8` 那一条同一口径）。
        assert_eq!(
            text_field().resolve(KeyF, Modifiers::ctrl()),
            PassThrough,
            "文本域 ⇒ 第 2 步先返回，永远到不了 `Cmd/Ctrl` 分支"
        );
        let mut composing = InputContext::new();
        composing.set_focus(TextInput);
        composing.begin_composition();
        assert_eq!(
            composing.resolve(KeyF, Modifiers::ctrl()),
            ConsumedByIme,
            "合成态 ⇒ 一切按键归输入法（`[UI-A11Y-002]` 第 2 条）"
        );
    }

    // ---------------------------------------------------------------- 工具矩阵
    #[test]
    fn selection_flags_align_with_the_visible_slice_and_not_with_the_selection() {
        // 判据: 标志与**可见切片**逐项对齐（同长 + 逐项相等）; 选区里**不可见**的 id 不得凭空出现;
        // 空切片 ⇒ 空标志（否则界面会读到错位的下标）。
        let visible = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let mut sel = Selection::new();
        assert_eq!(
            sel.flags_for(&visible),
            vec![false, false, false],
            "空选区全为 false"
        );
        sel.select_only("b");
        assert_eq!(sel.flags_for(&visible), vec![false, true, false]);
        sel.insert("c");
        assert_eq!(sel.flags_for(&visible), vec![false, true, true]);
        // 选中一个**不在可见切片里**的 id ⇒ 对标志毫无影响（它只是看不见而已）。
        sel.insert("zzz");
        assert_eq!(sel.flags_for(&visible), vec![false, true, true]);
        // 顺序必须**按切片**而不是按选区（BTreeSet 的顺序不能泄漏到标志里）。
        let reordered = vec!["c".to_string(), "a".to_string(), "b".to_string()];
        assert_eq!(sel.flags_for(&reordered), vec![true, false, true]);
        // 空切片 ⇒ 空标志。
        assert!(sel.flags_for(&[]).is_empty());
    }

    #[test]
    fn selection_replaces_on_click_and_clears_on_empty() {
        // 判据（规范"选择工具 · 左键单击"列）: 单击音符 ⇒ 选区**只有**它（替换, 不是累加）;
        // 单击空白 ⇒ **清空**; 重复选中不出重复项; 顺序**确定**（BTreeSet ⇒ 升序）。
        let mut sel = Selection::new();
        assert!(sel.is_empty());
        sel.select_only("b");
        assert_eq!(sel.len(), 1);
        assert!(sel.contains("b"));
        sel.select_only("a");
        assert_eq!(sel.len(), 1, "单击是**替换**, 不是累加");
        assert!(
            sel.contains("a") && !sel.contains("b"),
            "旧选中必须被替换掉"
        );
        sel.insert("c");
        sel.insert("a");
        assert_eq!(sel.len(), 2, "重复插入不得产生重复项");
        let ids: Vec<&String> = sel.iter().collect();
        assert_eq!(ids, vec!["a", "c"], "迭代顺序必须确定（升序）");
        sel.remove("a");
        assert_eq!(sel.len(), 1);
        sel.remove("zzz");
        assert_eq!(sel.len(), 1, "移除不存在的 id 不得改变选区");
        sel.clear();
        assert!(sel.is_empty(), "单击空白必须清空选区");
    }

    #[test]
    fn tool_cursor_and_click_match_the_spec_matrix_row_for_row() {
        // 判据: 光标字符串与"左键单击"语义**逐行**对齐规范 `[UI-NOTE-003]` 的矩阵,
        // 且与**既有**快捷键映射（`from_digit`）指向同一行 —— 两处若分叉, 用户按键得到的工具
        // 会与光标/点击语义不符, 而那种错看起来只是"工具怪怪的"。
        let expected = [
            (Tool::Select, "default", ToolClick::SelectOrClear),
            (Tool::Pencil, "crosshair", ToolClick::DrawNote),
            (Tool::Knife, "col-resize", ToolClick::SplitNote),
            (Tool::Velocity, "ns-resize", ToolClick::SelectVelocity),
            (Tool::Eraser, "cell", ToolClick::DeleteNote),
        ];
        let matrix = Tool::all_in_matrix_order();
        assert_eq!(matrix.len(), expected.len(), "工具数必须与矩阵行数一致");
        for (index, (tool, cursor, click)) in expected.iter().enumerate() {
            assert_eq!(matrix[index], *tool, "矩阵第 {} 行的工具不对", index + 1);
            assert_eq!(tool.cursor(), *cursor, "{tool:?} 的光标与规范不一致");
            assert_eq!(tool.click(), *click, "{tool:?} 的单击语义与规范不一致");
            // `from_digit` 收的是**数字值**（1..=5），不是 ASCII 字节 —— 我第一次传 `b'1'`（49）得到 None，判据抓到了。
            let digit = u8::try_from(index).expect("五个工具") + 1;
            assert_eq!(
                Tool::from_digit(digit),
                Some(*tool),
                "快捷键 {} 与矩阵第 {} 行不是同一个工具",
                digit,
                index + 1
            );
        }
        // 拖拽列：矩阵第 4 列, 与单击列**同样**逐行断言 —— 两列分属不同行为, 抄错一行同样不会被发现。
        let drags = [
            ToolDrag::MoveNote,
            ToolDrag::ResizeDuration,
            ToolDrag::SliceAcross,
            ToolDrag::AdjustVelocity,
            ToolDrag::EraseSweep,
        ];
        for (index, tool) in matrix.iter().enumerate() {
            assert_eq!(
                tool.drag(),
                drags[index],
                "矩阵第 {} 行的拖拽语义不对",
                index + 1
            );
        }
        // 光标互不相同 —— 否则用户无法从光标分辨模式。
        let mut cursors: Vec<&str> = matrix.iter().map(|tool| tool.cursor()).collect();
        cursors.sort_unstable();
        cursors.dedup();
        assert_eq!(cursors.len(), 5, "五种工具的光标必须互不相同");
    }

    #[test]
    fn digits_one_to_five_select_the_five_tools() {
        let expected = [
            Tool::Select,
            Tool::Pencil,
            Tool::Knife,
            Tool::Velocity,
            Tool::Eraser,
        ];
        for (offset, tool) in expected.into_iter().enumerate() {
            let digit = u8::try_from(offset).expect("索引 0..5 一定放得进 u8") + 1;
            assert_eq!(
                canvas().resolve(Digit(digit), Modifiers::none()),
                Act(SelectTool(tool))
            );
        }
        // 0 与 6..9 没有绑定
        for digit in [0_u8, 6, 7, 8, 9] {
            assert_eq!(
                canvas().resolve(Digit(digit), Modifiers::none()),
                PassThrough
            );
        }
    }

    #[test]
    fn digits_are_swallowed_in_a_text_field() {
        let ctx = text_field();
        assert_eq!(ctx.resolve(Digit(1), Modifiers::none()), PassThrough);
        let mut composing = text_field();
        composing.begin_composition();
        assert_eq!(
            composing.resolve(Digit(1), Modifiers::none()),
            ConsumedByIme
        );
    }

    // ---------------------------------------------------------------- A/B 盲听
    #[test]
    fn brackets_drive_a_b_audition() {
        assert_eq!(
            canvas().resolve(BracketLeft, Modifiers::none()),
            Act(AuditionMain)
        );
        assert_eq!(
            canvas().resolve(BracketRight, Modifiers::none()),
            Act(AuditionProposal)
        );
    }

    // ---------------------------------------------------------------- AI / 取消 / 回起点
    #[test]
    fn shift_enter_accepts_bare_enter_rewinds_and_escape_cancels() {
        assert_eq!(
            canvas().resolve(Enter, Modifiers::shift()),
            Act(AcceptAiSuggestion)
        );
        assert_eq!(canvas().resolve(Escape, Modifiers::none()), Act(Cancel));
        // ⭐ 任务单 `#227`：裸 `Enter` / `Return` = **回到起点**（Logic 的 `Go to Beginning`）。
        // ⚠ 它**不是** `AcceptAiSuggestion` —— 采纳 AI 建议仍然只由 `Shift+Enter` 承担
        //（避免误固化，这条理由一位没变）。
        assert_eq!(
            canvas().resolve(Enter, Modifiers::none()),
            Act(GoToBeginning)
        );
        assert_ne!(
            canvas().resolve(Enter, Modifiers::none()),
            Act(AcceptAiSuggestion)
        );
    }

    #[test]
    fn delete_and_backspace_are_equivalent() {
        assert_eq!(
            canvas().resolve(Delete, Modifiers::none()),
            Act(DeleteSelection)
        );
        assert_eq!(
            canvas().resolve(Backspace, Modifiers::none()),
            Act(DeleteSelection)
        );
    }

    // ---------------------------------------------------------------- 备选视图
    #[test]
    fn alt_digits_are_the_conflict_free_view_switch() {
        assert_eq!(
            canvas().resolve(Digit(1), Modifiers::alt()),
            Act(ShowView(View::Session))
        );
        assert_eq!(
            canvas().resolve(Digit(2), Modifiers::alt()),
            Act(ShowView(View::Arrangement))
        );
        assert_eq!(canvas().resolve(Digit(3), Modifiers::alt()), PassThrough);
    }

    // ---------------------------------------------------------------- 焦点转移
    #[test]
    fn leaving_the_text_field_ends_composition() {
        let mut ctx = text_field();
        ctx.begin_composition();
        assert!(ctx.is_composing());
        ctx.set_focus(MainCanvas);
        assert!(
            !ctx.is_composing(),
            "焦点离开文本域后合成态必须结束, 否则热键会被永久吞掉"
        );
        assert_eq!(ctx.resolve(Space, Modifiers::none()), Act(PlayPause));
    }

    #[test]
    fn composition_can_be_ended_explicitly() {
        let mut ctx = text_field();
        ctx.begin_composition();
        ctx.end_composition();
        assert!(!ctx.is_composing());
        // 合成结束后, 文本域仍然是文本域: 单键依旧屏蔽。
        assert_eq!(ctx.resolve(Space, Modifiers::none()), PassThrough);
    }

    #[test]
    fn default_context_is_canvas_and_not_composing() {
        let ctx = InputContext::default();
        assert_eq!(ctx.focus(), MainCanvas);
        assert!(!ctx.is_composing());
        assert_eq!(ctx.resolve(Space, Modifiers::none()), Act(PlayPause));
    }

    /// 修饰键判定本身也要有判据: `command()` 必须覆盖 `Ctrl` 与 `Cmd` 两者,
    /// `is_bare()` 必须对任何修饰键返回 false。
    #[test]
    fn modifier_helpers_are_consistent() {
        assert!(Modifiers::ctrl().command());
        assert!(Modifiers::meta().command());
        assert!(!Modifiers::shift().command());
        assert!(Modifiers::none().is_bare());
        for mods in [
            Modifiers::ctrl(),
            Modifiers::meta(),
            Modifiers::shift(),
            Modifiers::alt(),
            Modifiers::ctrl_shift(),
            Modifiers::ctrl_alt(),
        ] {
            assert!(!mods.is_bare());
        }
    }

    // ------------------------------------------------------- N2 逻辑键（GUI 路径）
    /// 判据（`N2` 裁决 (1) 的**反漂移**判据）：物理码入口与逻辑键入口**逐项同解**。
    ///
    /// 两条入口共用一张策略表是本裁决成立的前提；一旦有人在 `resolve_logical` 里改了一条
    /// 绑定而忘了物理侧（或反过来），这条判据立刻变红。覆盖三类上下文（画布 / 文本域 /
    /// 合成中的文本域）× 七种修饰位组合 × 物理键全表。
    #[test]
    fn physical_and_logical_entries_resolve_identically() {
        let mut composing = text_field();
        composing.begin_composition();
        let contexts = [canvas(), text_field(), composing];
        let modifier_sets = [
            Modifiers::none(),
            Modifiers::shift(),
            Modifiers::ctrl(),
            Modifiers::meta(),
            Modifiers::alt(),
            Modifiers::ctrl_shift(),
            Modifiers::ctrl_alt(),
        ];
        let keys = [
            Space,
            Tab,
            Escape,
            Enter,
            Backspace,
            Delete,
            F5,
            F6,
            KeyB,
            KeyZ,
            KeyH,
            KeyD,
            KeyM,
            KeyN,
            KeyS,
            Digit(0),
            Digit(1),
            Digit(5),
            Digit(9),
            BracketLeft,
            BracketRight,
            UpArrow,
            DownArrow,
            LeftArrow,
            RightArrow,
        ];
        for ctx in contexts {
            for key in keys {
                for mods in modifier_sets {
                    assert_eq!(
                        ctx.resolve(key, mods),
                        ctx.resolve_logical(key.logical(), mods),
                        "物理 `{key:?}` 与它的逻辑键在 {mods:?} 下必须同解（焦点 {:?}）",
                        ctx.focus()
                    );
                }
            }
        }
    }

    /// 判据：`Tool::digit` 是 `Tool::from_digit` 的**逆**（GUI 路径要把动作写回 `active-tool`）。
    #[test]
    fn tool_digit_is_the_inverse_of_from_digit() {
        for tool in Tool::all_in_matrix_order() {
            assert_eq!(
                Tool::from_digit(tool.digit()),
                Some(tool),
                "{tool:?} 的数字键必须是它自己在矩阵里的行号"
            );
        }
        // 矩阵行号必须是 1..=5（与 `.slint` 的 `for tool_index in 5` 同一口径）。
        assert_eq!(
            Tool::all_in_matrix_order().map(Tool::digit),
            [1, 2, 3, 4, 5]
        );
    }

    /// 判据：Slint 的 `KeyEvent.text` 词表 → 逻辑键（`N2` 的解析点）。
    ///
    /// 取值来自 `i-slint-common-1.18.1/key_codes.rs` 的 `for_each_keys!`（非打印键是
    /// 控制字符 / 私有区字符）。**多字符、裸修饰键、尚未接线的键一律 `None`** ——
    /// 宿主据此**不消费**它们，而不是把它们猜成某个快捷键。
    #[test]
    fn logical_keys_are_parsed_from_the_slint_text_vocabulary() {
        assert_eq!(LogicalKey::from_text(" "), Some(LKey::Space));
        assert_eq!(LogicalKey::from_text("\t"), Some(LKey::Tab));
        assert_eq!(LogicalKey::from_text("\n"), Some(LKey::Enter));
        assert_eq!(LogicalKey::from_text("\u{1b}"), Some(LKey::Escape));
        assert_eq!(LogicalKey::from_text("\u{8}"), Some(LKey::Backspace));
        assert_eq!(LogicalKey::from_text("\u{7f}"), Some(LKey::Delete));
        assert_eq!(LogicalKey::from_text("\u{f708}"), Some(LKey::F5));
        assert_eq!(LogicalKey::from_text("\u{f709}"), Some(LKey::F6));
        // 控制台标签四键 —— 取值来自 Slint `key_codes.rs` 的私有区序列
        // （`F3` = `\u{f706}`、`F7` = `\u{f70a}`、`F8` = `\u{f70b}`、`F9` = `\u{f70c}`）。
        assert_eq!(LogicalKey::from_text("\u{f706}"), Some(LKey::F3));
        assert_eq!(LogicalKey::from_text("\u{f70a}"), Some(LKey::F7));
        assert_eq!(LogicalKey::from_text("\u{f70b}"), Some(LKey::F8));
        assert_eq!(LogicalKey::from_text("\u{f70c}"), Some(LKey::F9));
        // 可打印键：小写化后进策略表（`Cmd+Shift+Z` 的 text 是 "Z"，组合由修饰位表达）。
        assert_eq!(LogicalKey::from_text("z"), Some(LKey::Character('z')));
        assert_eq!(LogicalKey::from_text("Z"), Some(LKey::Character('z')));
        assert_eq!(LogicalKey::from_text("3"), Some(LKey::Character('3')));
        assert_eq!(LogicalKey::from_text("["), Some(LKey::Character('[')));
        // 残余（写在 N2 行里，不在这里假装不存在）：Shift 之后变了字符的键**不折回**未 Shift
        // 的键位 —— `"!"` 不是 `"1"`，因此美式布局下 `Alt+1` 这类组合在逻辑路径上可能解析不出来。
        assert_eq!(LogicalKey::from_text("!"), Some(LKey::Character('!')));
        assert_ne!(LogicalKey::from_text("!"), Some(LKey::Character('1')));
        assert_eq!(
            canvas().resolve_logical(LKey::Character('!'), Modifiers::none()),
            PassThrough
        );
        // `[UI-NOTE-005]` 的四条方向键：Slint 的私有区码位 → 四个逻辑键（2026-10-13 接线）。
        // 逐条（`i-slint-common-1.18.1/key_codes.rs:56-59`）：`f700` Up / `f701` Down /
        // `f702` Left / `f703` Right —— 顺序**不是** `Up,Left,Down,Right`，写错会静默错位。
        assert_eq!(LogicalKey::from_text("\u{f700}"), Some(LKey::UpArrow));
        assert_eq!(LogicalKey::from_text("\u{f701}"), Some(LKey::DownArrow));
        assert_eq!(LogicalKey::from_text("\u{f702}"), Some(LKey::LeftArrow));
        assert_eq!(LogicalKey::from_text("\u{f703}"), Some(LKey::RightArrow));
        // 非按键文本：多字符 / 空 / 裸修饰键。
        assert_eq!(LogicalKey::from_text(""), None);
        assert_eq!(LogicalKey::from_text("ab"), None);
        assert_eq!(LogicalKey::from_text("\u{10}"), None); // Shift 单键
        assert_eq!(LogicalKey::from_text("\u{11}"), None); // Ctrl 单键
        assert_eq!(LogicalKey::from_text("\u{17}"), None); // Meta 单键
        // 相邻码位**不被**猜成方向键：`f704` 是 `F1`（不是一条微调键）。
        assert_eq!(LogicalKey::from_text("\u{f704}"), None);
    }

    /// **T-FIX-2003220 的判据**：`Shift+Tab` 必须能从 `event.text` 一路解析到「设备机架」。
    ///
    /// 断的是**整条链**（`text → from_text → resolve_logical`），不是其中一段。
    /// 修前 `from_text("\u{19}")` 落到 `_ => None`，宿主判成"不是可绑定按键"、不消费
    /// ⇒ `resolve_logical` 第 5 步那条 `Key::Tab if shift` 臂成了**不可达代码**，
    /// 而命令面板的 `tab-devices` 与菜单都在向用户承诺这个键。
    #[test]
    fn shift_tab_reaches_the_devices_console_tab() {
        let ctx = canvas();
        // ① Slint 对 Shift+Tab 送的是 Backtab（`ui/app.slint` 的 `tab-back` 判的就是它）。
        assert_eq!(
            LogicalKey::from_text("\u{19}"),
            Some(LKey::Tab),
            "Backtab 必须被认成 Tab，否则 Shift+Tab 整条链断在入口"
        );
        // ② 走完整链：Backtab 文本 + Shift 位 ⇒ 设备机架（`SelectConsoleTab{2}`）。
        let backtab = LogicalKey::from_text("\u{19}").expect("Backtab 必须是可绑定按键");
        assert_eq!(
            ctx.resolve_logical(backtab, Modifiers::shift()),
            Act(SelectConsoleTab { index: 2 }),
            "Shift+Tab 必须落到「设备机架」页签"
        );
        // ③ 反向腿：不带 Shift 的 Tab 仍是画面切换，不被本映射带偏。
        let tab = LogicalKey::from_text("\t").expect("Tab 必须是可绑定按键");
        assert_eq!(
            ctx.resolve_logical(tab, Modifiers::none()),
            Act(ToggleView),
            "裸 Tab 的语义不许被 Backtab 的映射改掉"
        );
    }

    /// 判据（**本裁决要交付的那一条**）：一个逻辑键快捷键**真的**解析出动作。
    ///
    /// `1`–`5` 与 `B`/`Tab`/`F5`/`F6` 是 GUI 路径上第一批真的可用的快捷键
    /// （`active-tool` / `arrangement-view` 由 `host::wire_keys` 落到界面上；
    /// 落到界面之后的那一半由 `tests/live_ui_mcp.rs` 经无头端口判）。
    #[test]
    fn logical_shortcuts_resolve_to_their_actions() {
        for digit in 1_u8..=5 {
            let ch = char::from_digit(u32::from(digit), 10).expect("1..=5 一定是数字");
            assert_eq!(
                canvas().resolve_logical(LKey::Character(ch), Modifiers::none()),
                Act(SelectTool(Tool::from_digit(digit).expect("1..=5 都是工具"))),
                "逻辑键 `{ch}` 必须选中矩阵第 {digit} 行的工具"
            );
        }
        assert_eq!(
            canvas().resolve_logical(LKey::Character('b'), Modifiers::none()),
            Act(TogglePencilTool)
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Tab, Modifiers::none()),
            Act(ToggleView)
        );
        // T-FIX-356 债：文案承诺的底栏切换键必须真的解出对应标签。
        assert_eq!(
            canvas().resolve_logical(LKey::Tab, Modifiers::shift()),
            Act(SelectConsoleTab { index: 2 })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('s'), Modifiers::alt()),
            Act(SelectConsoleTab { index: 3 })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::F5, Modifiers::none()),
            Act(ShowView(View::Session))
        );
        assert_eq!(
            canvas().resolve_logical(LKey::F6, Modifiers::none()),
            Act(ShowView(View::Arrangement))
        );
        assert_eq!(
            canvas().resolve_logical(LKey::Character('z'), Modifiers::ctrl()),
            Act(Undo),
            "`Ctrl+Z` 的逻辑路径必须与物理路径同解（D45 的快捷键那一半）"
        );
        // 未绑定的逻辑键**不得**被消费。
        assert_eq!(
            canvas().resolve_logical(LKey::Character('q'), Modifiers::none()),
            PassThrough
        );
    }

    /// 判据（`[UI-NOTE-005]` §3.5 项 1–2 ＋ §3 项 3，**策略表那一半**）：四条方向键在规范
    /// 点名的**五**个修饰组合下各自解析出规范点名的那一档（平移的四档步长 / 时值伸缩），
    /// 且方向位正确；规范**没**点名的组合如实放行。
    ///
    /// ## 量什么 / 怎么量 / 单位
    ///
    /// | 量 | 怎么量 | 单位 |
    /// | :--- | :--- | :--- |
    /// | 解析结果 | `InputContext::resolve_logical(LogicalKey, Modifiers)` | `Resolution` 枚举 |
    /// | 步长 | `Action::NudgeSelection { step, .. }` 的 `step` | `NudgeStep` 四档之一 |
    /// | 方向 | 同一个动作的 `direction` | `i8`，取值 `-1` / `+1` |
    ///
    /// ## ⛔ 它不证明什么
    ///
    /// - 它**不**证明任何一个音符真的动了（那是 `tests/roll_edit_tools.rs` 的 (a) 与
    ///   `host::nudge_ops_for` 的判据的事）；
    /// - 它**不**证明 Slint 焦点把方向键文本交到了 `key-handler`（那是
    ///   `tests/roll_edit_tools.rs` 的真 `WindowEvent` 注入的事）；
    /// - 幅度（网格 = 240 tick、八度 = 12 半音）**不在**这里断言 —— 宿主才是幅度的事实源，
    ///   本状态机只搬"哪一档"。
    #[test]
    fn arrow_keys_resolve_to_the_four_spec_nudge_steps() {
        // `[UI-NOTE-005]` §3.5 项 1：`←`/`→` 沿时间轴以**网格**步长平移。
        assert_eq!(
            canvas().resolve_logical(LKey::LeftArrow, Modifiers::none()),
            Act(NudgeSelection {
                step: NudgeStep::Grid,
                direction: -1
            })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::RightArrow, Modifiers::none()),
            Act(NudgeSelection {
                step: NudgeStep::Grid,
                direction: 1
            })
        );
        // 项 1 后半：`Alt+←/→` = **1 tick** 超精细微调。
        assert_eq!(
            canvas().resolve_logical(LKey::LeftArrow, Modifiers::alt()),
            Act(NudgeSelection {
                step: NudgeStep::Tick,
                direction: -1
            })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::RightArrow, Modifiers::alt()),
            Act(NudgeSelection {
                step: NudgeStep::Tick,
                direction: 1
            })
        );
        // 项 2：`↑`/`↓` = 半音；`Shift+↑/↓` = 整八度。
        assert_eq!(
            canvas().resolve_logical(LKey::UpArrow, Modifiers::none()),
            Act(NudgeSelection {
                step: NudgeStep::Semitone,
                direction: 1
            })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::DownArrow, Modifiers::none()),
            Act(NudgeSelection {
                step: NudgeStep::Semitone,
                direction: -1
            })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::UpArrow, Modifiers::shift()),
            Act(NudgeSelection {
                step: NudgeStep::Octave,
                direction: 1
            })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::DownArrow, Modifiers::shift()),
            Act(NudgeSelection {
                step: NudgeStep::Octave,
                direction: -1
            })
        );
        // `[UI-NOTE-005]` §3 项 3：`Shift+←/→` = 时值缩短 / 延长（⛔ 不是平移）。
        assert_eq!(
            canvas().resolve_logical(LKey::LeftArrow, Modifiers::shift()),
            Act(ResizeSelectionDuration { direction: -1 })
        );
        assert_eq!(
            canvas().resolve_logical(LKey::RightArrow, Modifiers::shift()),
            Act(ResizeSelectionDuration { direction: 1 })
        );
        // 物理码入口与逻辑入口在六个组合上**同解**（`physical_and_logical_entries_resolve_identically`
        // 只遍历到无修饰 / 单一修饰的七个集合，这里把四个规范组合逐条钉死）。
        for (key, mods) in [
            (UpArrow, Modifiers::none()),
            (DownArrow, Modifiers::none()),
            (LeftArrow, Modifiers::none()),
            (RightArrow, Modifiers::none()),
            (LeftArrow, Modifiers::alt()),
            (RightArrow, Modifiers::alt()),
            (UpArrow, Modifiers::shift()),
            (DownArrow, Modifiers::shift()),
            (LeftArrow, Modifiers::shift()),
            (RightArrow, Modifiers::shift()),
        ] {
            assert_eq!(
                canvas().resolve(key, mods),
                canvas().resolve_logical(key.logical(), mods),
                "物理 `{key:?}` 与逻辑键在 {mods:?} 下必须同解"
            );
        }
        // 规范**没**点名、且今天仍然没有落点的组合必须如实放行（⛔ 不猜一个相近语义）：
        // `Cmd/Ctrl+←/→` 归文本 / 系统的 caret 语义。
        //
        // ⚠ 本清单 2026-10-31 **移出了 `Alt+↑/↓`**：当初它们在这里是因为"规范没点名"，
        // 而本切片**显式**把它们绑成了 [`SelectTrackBy`]（键盘选轨，界面决定）⇒ 判据的
        // 期望必须跟着事实走；否则"没点名 ⇒ 放行"会被误读成"永远放行"。键位与落点
        // 逐条见 `alt_up_and_down_move_the_track_selection_and_do_not_disturb_its_neighbours`。
        for (key, mods) in [
            (LKey::LeftArrow, Modifiers::ctrl()),
            (LKey::RightArrow, Modifiers::meta()),
        ] {
            assert_eq!(
                canvas().resolve_logical(key, mods),
                PassThrough,
                "规范未点名且没有落点的组合 `{key:?}` + {mods:?} 必须放行"
            );
        }
        // 文本域聚焦时方向键归文本控件（§7.1/§7.2 的既有焦点语义，⛔ 不是缺口）。
        assert_eq!(
            text_field().resolve_logical(LKey::LeftArrow, Modifiers::none()),
            PassThrough,
            "文本框里的 `←` 是 caret 移动，不是微调音符"
        );
    }

    /// 手动相位对齐第一层：`Cmd/Ctrl+Shift+←/→` ⇒ 选中音频片段 ±1 ms；
    /// `Cmd/Ctrl+Shift+Alt+←/→` ⇒ ±0.1 ms（见 [`Action::NudgeClipMs`]）。
    ///
    /// 物理码与逻辑键两入口同解（与 `arrow_keys_resolve_to_the_four_spec_nudge_steps`
    /// 同一条钉法）；`Cmd/Ctrl+←/→`（无 Shift）**仍放行**（caret 语义，上面那条判据钉死），
    /// `Cmd/Ctrl+Shift+↑/↓` 仍是移轨（[`Action::MoveSelectedTrackBy`]），两格都不被本票碰。
    #[test]
    fn cmd_ctrl_shift_arrows_nudge_the_selected_audio_clip_by_milliseconds() {
        for (key, logical, mods, direction, step_ms) in [
            (
                LeftArrow,
                LKey::LeftArrow,
                Modifiers::ctrl_shift(),
                -1,
                MsStep::OneMs,
            ),
            (
                RightArrow,
                LKey::RightArrow,
                Modifiers::ctrl_shift(),
                1,
                MsStep::OneMs,
            ),
            (
                LeftArrow,
                LKey::LeftArrow,
                Modifiers::ctrl_shift_alt(),
                -1,
                MsStep::TenthMs,
            ),
            (
                RightArrow,
                LKey::RightArrow,
                Modifiers::ctrl_shift_alt(),
                1,
                MsStep::TenthMs,
            ),
        ] {
            let expected = Act(NudgeClipMs { direction, step_ms });
            assert_eq!(
                canvas().resolve(key, mods),
                expected,
                "物理 `{key:?}` + {mods:?} 必须解成毫秒微移"
            );
            assert_eq!(
                canvas().resolve_logical(logical, mods),
                expected,
                "逻辑 `{logical:?}` + {mods:?} 必须与物理入口同解"
            );
            // macOS 的 `Cmd` 入口：逻辑键 + `meta` 变体同解（物理码入口的 `Cmd` 由
            // `physical_and_logical_entries_resolve_identically` 那条的同解机制覆盖）。
            let meta_mods = if mods.alt {
                Modifiers::meta_shift_alt()
            } else {
                Modifiers::meta_shift()
            };
            assert_eq!(
                canvas().resolve_logical(logical, meta_mods),
                expected,
                "逻辑 `{logical:?}` + {meta_mods:?}（Cmd）必须同解"
            );
        }
    }

    /// `Cmd/Ctrl+Alt+方向` ⇒ **微调选中轨的混音参数**（音量 ↑/↓、声相 ←/→）。
    ///
    /// 这条判据钉三件事，缺一件都会让"键位声明"与"解析出来的动作"分叉：
    /// 1. 四个组合各自的 `param` 与 `direction`（`↑`/`→` 是 `+1`，`↓`/`←` 是 `-1` ——
    ///    方向**符号**与"数值增大"的对应关系在这里唯一决定）；
    /// 2. `Cmd`（macOS）与 `Ctrl`（其余平台）在 `command()` 口径下**同解**
    ///    （规范表格写的是 `Cmd / Ctrl`，两条都必须能用）；
    /// 3. 物理码入口与逻辑键入口**同解**（与 `arrow_keys_resolve_to_the_four_spec_nudge_steps`
    ///    同一条纪律，⛔ 不能只在一条入口生效）。
    ///
    /// 变异：把 `UpArrow` 臂的 `direction` 改成 `-1` ⇒ 本判据第 1 项红；把 `key` 从
    /// `PhysicalKey::UpArrow` 改成 `DownArrow`（`cli.rs` 的表行）⇒
    /// `shortcut_table_status_matches_the_resolution_and_host_pipeline` 的 ② 红。
    #[test]
    fn cmd_ctrl_alt_arrows_nudge_the_selected_tracks_mixer_channel() {
        for (key, param, direction) in [
            (LKey::UpArrow, Volume, 1),
            (LKey::DownArrow, Volume, -1),
            (LKey::RightArrow, Pan, 1),
            (LKey::LeftArrow, Pan, -1),
        ] {
            let want = Act(NudgeMixerChannel { param, direction });
            assert_eq!(
                canvas().resolve_logical(key, Modifiers::ctrl_alt()),
                want,
                "`Cmd/Ctrl+Alt+{key:?}` 必须解析成音量 / 声相的那一档"
            );
            // macOS 的 `Cmd` 与其余平台的 `Ctrl` 同解（`command()` 就是这条口径）。
            // 这里手写字面量而不是加一个 `meta_alt()` 构造器：仓内既有构造器族
            // （`none`/`ctrl`/`meta`/`shift`/`alt`/`ctrl_shift`/`ctrl_alt`）到 `Ctrl+Alt`
            // 为止，为一条判据新增 API 会让"键位声明"多一个只有测试在用的入口。
            assert_eq!(
                canvas().resolve_logical(
                    key,
                    Modifiers {
                        ctrl: false,
                        shift: false,
                        alt: true,
                        meta: true,
                    },
                ),
                want,
                "`Cmd+Alt+{key:?}` 与 `Ctrl+Alt+{key:?}` 必须同解"
            );
        }
        // 物理码入口逐条同解。
        for (key, mods) in [
            (UpArrow, Modifiers::ctrl_alt()),
            (DownArrow, Modifiers::ctrl_alt()),
            (LeftArrow, Modifiers::ctrl_alt()),
            (RightArrow, Modifiers::ctrl_alt()),
        ] {
            assert_eq!(
                canvas().resolve(key, mods),
                canvas().resolve_logical(key.logical(), mods),
                "物理 `{key:?}` 与逻辑键在 {mods:?} 下必须同解"
            );
        }
        // 规范**没**点名的组合仍然放行（⛔ 不猜相近语义）：多按一个 `Shift`、
        // 以及文本域里的同一组合（§7.2 的焦点门控对新组合同样生效）。
        assert_eq!(
            canvas().resolve_logical(
                LKey::UpArrow,
                Modifiers {
                    ctrl: true,
                    shift: true,
                    alt: true,
                    meta: false,
                },
            ),
            PassThrough,
            "`Cmd/Ctrl+Alt+Shift+↑` 未被点名 ⇒ 放行"
        );
        assert_eq!(
            text_field().resolve_logical(LKey::UpArrow, Modifiers::ctrl_alt()),
            PassThrough,
            "文本框里的 `Ctrl+Alt+↑` 归文本控件，不是微调推子"
        );
    }

    /// 逻辑键入口同样受 §7.2 的 IME 门控（合成态吞掉、文本域放行）—— 守卫不能只在物理入口生效。
    #[test]
    fn logical_entries_are_gated_by_ime_and_focus() {
        let mut composing = text_field();
        composing.begin_composition();
        assert_eq!(
            composing.resolve_logical(LKey::Character('3'), Modifiers::none()),
            ConsumedByIme
        );
        assert_eq!(
            composing.resolve_logical(LKey::Space, Modifiers::none()),
            ConsumedByIme
        );
        // `F5`/`F6` 连合成态都放行（既有语义，两条入口一致）。
        assert_eq!(
            composing.resolve_logical(LKey::F5, Modifiers::none()),
            Act(ShowView(View::Session))
        );
        // 非合成态的文本域：单键交给文本控件（"打字"而不是 DAW 动作）。
        assert_eq!(
            text_field().resolve_logical(LKey::Character('3'), Modifiers::none()),
            PassThrough
        );
        assert_eq!(
            text_field().resolve_logical(LKey::Tab, Modifiers::none()),
            PassThrough
        );
    }

    // ---------------------------------------------------------------- 判据 T-FIX-1505
    /// 文本焦点、非组字时 `Ctrl/Cmd+Shift+S` 必须触发另存为（ISS-MX13VY4P-1A6A6B）。
    /// 旧行为在第 2 步整体 `PassThrough`，把这一键静默吞掉 ⇒ 本判据为红。
    #[test]
    fn ctrl_shift_s_in_text_field_opens_save_as_without_leaving_the_text_field() {
        assert_eq!(
            text_field().resolve_logical(LKey::Character('s'), Modifiers::ctrl_shift()),
            Act(SaveProjectAs)
        );
        assert_eq!(
            text_field().resolve_logical(LKey::Character('s'), Modifiers::meta_shift()),
            Act(SaveProjectAs)
        );
    }

    /// 组字中的 `Ctrl/Cmd+Shift+S` 仍归输入法，绝不触发另存为。
    #[test]
    fn ctrl_shift_s_while_composing_stays_with_the_ime() {
        let mut composing = text_field();
        composing.begin_composition();
        assert_eq!(
            composing.resolve_logical(LKey::Character('s'), Modifiers::ctrl_shift()),
            ConsumedByIme
        );
    }

    /// 修复不得扩大面：普通字符、退格、方向键、文本剪贴板组合、`Ctrl+S`、`Ctrl+O`
    /// 在文本焦点下仍全部归文本框（本单只放行 `Ctrl/Cmd+Shift+S`）。
    #[test]
    fn other_text_field_keys_remain_untouched_by_the_save_as_fix() {
        let ctx = text_field();
        assert_eq!(
            ctx.resolve_logical(LKey::Character('b'), Modifiers::none()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::Backspace, Modifiers::none()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::LeftArrow, Modifiers::none()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::Character('c'), Modifiers::ctrl()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::Character('v'), Modifiers::ctrl()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::Character('x'), Modifiers::ctrl()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::Character('s'), Modifiers::ctrl()),
            PassThrough
        );
        assert_eq!(
            ctx.resolve_logical(LKey::Character('o'), Modifiers::ctrl()),
            PassThrough
        );
        // 未点名的修饰变体仍归文本框。
        assert_eq!(
            ctx.resolve_logical(LKey::Character('s'), Modifiers::ctrl_shift_alt()),
            PassThrough
        );
    }
}
