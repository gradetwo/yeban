//! 键盘快捷键 + 输入法 (IME) 合成态屏蔽的**纯 Rust 状态机**。

/// 键盘焦点当前落在哪一类控件上。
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

    /// 当前平台命令键的规范构造 —— macOS 为 `Cmd`，其余平台为 `Ctrl`
    /// （T-FIX-2019468）。策略表/普查的 `Cmd/Ctrl` 格一律用它表示，
    /// 不得再以 `meta` 位冒充跨平台命令键。
    #[must_use]
    pub const fn command_key() -> Self {
        if cfg!(target_os = "macos") {
            Self::meta()
        } else {
            Self::ctrl()
        }
    }

    /// 当前平台命令键 + `Shift` 的规范构造（同 [`Self::command_key`] 口径）。
    #[must_use]
    pub const fn command_shift() -> Self {
        if cfg!(target_os = "macos") {
            Self::meta_shift()
        } else {
            Self::ctrl_shift()
        }
    }

    /// 当前平台命令键 + `Alt` 的规范构造（同 [`Self::command_key`] 口径）。
    #[must_use]
    pub const fn command_alt() -> Self {
        let mut modifiers = Self::command_key();
        modifiers.alt = true;
        modifiers
    }

    /// 当前平台命令键 + `Shift` + `Alt` 的规范构造（同上口径）。
    #[must_use]
    pub const fn command_shift_alt() -> Self {
        let mut modifiers = Self::command_shift();
        modifiers.alt = true;
        modifiers
    }

    /// 规范表格里的 `Cmd / Ctrl` 的纯判定（T-FIX-2019468）：平台二选一 ——
    /// macOS 只认 `meta`（`Cmd`），其余平台只认 `ctrl`。此前
    /// `ctrl || meta` 双认，Windows 上 `Win+S/Z/V/A/N` 与 macOS 上
    /// `Ctrl+字母` 都误命中命令分支。拆成带平台参数的纯函数，使两侧
    /// 口径在本机都可测；平台选择只在 [`Self::command`] 一处。
    #[must_use]
    pub const fn command_for(self, macos: bool) -> bool {
        if macos { self.meta } else { self.ctrl }
    }

    /// 规范表格里的 `Cmd / Ctrl` —— macOS 用 `Cmd`, 其余平台用 `Ctrl`。
    #[must_use]
    pub const fn command(self) -> bool {
        self.command_for(cfg!(target_os = "macos"))
    }

    /// 一个修饰键都没按。
    #[must_use]
    pub const fn is_bare(self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.meta
    }
}

/// 物理按键 (扫描码语义)。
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
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        let first = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        Some(match first {
            '\u{0008}' => Self::Backspace,
            '\u{0009}' => Self::Tab,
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
    #[must_use]
    pub fn from_ctrl_letter_text(text: &str) -> Option<Self> {
        let mut chars = text.chars();
        let first = chars.next()?;
        if chars.next().is_some() {
            return None;
        }
        let code = u32::from(u8::try_from(u32::from(first)).ok()?);
        const NOT_A_LETTER: [u32; 11] = [
            0x08, 0x09, 0x0a, 0x10, 0x11, 0x12, 0x14, 0x15, 0x16, 0x17, 0x18,
        ];
        if !(0x01..=0x1a).contains(&code) || NOT_A_LETTER.contains(&code) || code == 0x1b {
            return None;
        }
        Some(Self::Character(char::from(b'a' + (code - 1) as u8)))
    }

    /// GUI 事件文本的**唯一**解析点：带修饰键一起判（T-FIX-2019371）。
    ///
    /// `\u{19}` 同时是 Shift+Tab（backtab）与 Ctrl+Y 的控制字符形态：
    /// `Ctrl`/`Cmd` 置位且非 `Alt` 时必须先按字母 `y` 解，否则
    /// [`Self::from_text`] 把它固定解成 `Tab`，重做静默丢失；无
    /// `Ctrl`/`Cmd`（含 Shift+Tab）时保持 `Tab` 既有行为。
    #[must_use]
    pub fn from_event_text(text: &str, modifiers: Modifiers) -> Option<Self> {
        if modifiers.command()
            && let Some(key) = Self::from_ctrl_letter_text(text)
        {
            return Some(key);
        }
        Self::from_text(text)
    }
}

/// `[UI-NOTE-003]` 左键**拖拽**在该工具下的语义（规范矩阵的"左键拖拽"列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDrag {
    /// 移动音符位置与音高（选择工具；Shift 微移 / Alt 复制是**辅助键**列的事）。
    MoveNote,
    /// 保持音高, 横向拖拽改变时值（铅笔）。
    ResizeDuration,
    /// 沿时间轴连续划过（多轨切片，剪刀）。
    SliceAcross,
    /// 纵向拖拽力度线（力度编辑）。
    AdjustVelocity,
    /// 划动连续批量消除（橡皮擦）。
    EraseSweep,
}

/// `[UI-NOTE-003]` 左键**单击**在该工具下的语义（规范矩阵的"左键单击"列）。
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
#[must_use]
pub fn flags_for_ids(selected: &[String], visible: &[String]) -> Vec<bool> {
    if selected.len() > 16 {
        let set: std::collections::HashSet<&str> = selected.iter().map(String::as_str).collect();
        return visible.iter().map(|id| set.contains(id.as_str())).collect();
    }
    visible
        .iter()
        .map(|id| selected.iter().any(|candidate| candidate == id))
        .collect()
}

/// `[UI-NOTE-003]` 卷帘的**选区**（选择工具的左键单击语义）。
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerParam {
    /// `TrackV3::volume_db`（推子）。
    Volume,
    /// `TrackV3::pan`（声相）。
    Pan,
}

/// 一次按键解析出的**领域动作**。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `Space`: 走带切换（**Logic 口径**，任务单 `#227`）。
    PlayPause,
    /// `Shift+Space`: 主路径与 `Space` 同效（开关播放）；TUI 路径自光标处续播。
    ResumeFromCursor,
    /// `Return` / `Enter`（裸键）: **回到起点**（Logic 的 `Go to Beginning`，任务单 `#227`）。
    GoToBeginning,
    /// `Tab` (仅画布): 在两个视图之间切换。
    ToggleView,
    /// `F5`/`F6`/`Alt+1`/`Alt+2`: 直达某个视图。
    ShowView(View),
    /// `F3`/`F7`/`F8`/`F9`: 直达底部控制台的某个标签（**界面决定**，⛔ 规范未点名）。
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
    SaveProject,
    /// `Cmd/Ctrl+Shift+S`: **另存为**（标准 DAW 习惯键，**界面决定**，⛔ 不是规范点名）。
    SaveProjectAs,
    /// `Cmd/Ctrl+O`: 打开工程（标准 DAW 习惯键，**界面决定**，⛔ 不是规范点名）。
    OpenProject,
    /// `R`: 录制开 / 关（走带「录音」按钮的键盘入口，**界面决定**，⛔ 不是规范点名）。
    ToggleRecord,
    /// `Delete`/`Backspace`: 删除选中的音符 / 选区 / 音轨。
    DeleteSelection,
    /// `Cmd/Ctrl+A`: **全选**当前卷帘作用域里的音符（ISS-MWTFLI5C-10E44F）。
    SelectAllNotes,
    /// `[UI-NOTE-005]` §3.5 项 1–2：把**当前选区**的音符按一档步长平移。
    NudgeSelection {
        /// 规范点名的四档步长之一。
        step: NudgeStep,
        /// `-1` = 左 / 下；`+1` = 右 / 上。
        direction: i8,
    },
    /// `[UI-NOTE-005]` §3 项 3：`Shift+←/→` 把**当前选区**的音符时值
    ResizeSelectionDuration {
        /// `-1` = `Shift+←` 缩短；`+1` = `Shift+→` 延长。
        direction: i8,
    },
    /// 手动相位对齐第一层：`Cmd/Ctrl+Shift+←/→` 把**选中的音频片段**按毫秒微移。
    NudgeClipMs {
        /// `-1` = 左（提前）；`+1` = 右（延后）。
        direction: i8,
        /// 一格多少毫秒（[`MsStep`]：`OneMs` = `Cmd/Ctrl+Shift+←/→`，
        step_ms: MsStep,
    },
    /// 把**当前选中音轨**的混音参数按一档步长微调（键盘入口，与鼠标拖动同一提交通道）。
    NudgeMixerChannel {
        /// 动哪一格（见 [`MixerParam`]）。
        param: MixerParam,
        /// `-1` = 左 / 下（减小）；`+1` = 右 / 上（增大）。
        direction: i8,
    },
    /// `M`：把**当前选中音轨**的静音开关**拨到反面**（键盘入口，与鼠标点
    ToggleTrackMute,
    /// `S`：把**当前选中音轨**的独奏开关拨到反面（与鼠标点 `track-{i}-solo-button` 同一条通道）。
    ToggleTrackSolo,
    /// `Cmd/Ctrl+M`: 把**当前选中剪辑摆放**的静音开关拨到反面（键盘入口，界面决定）。
    ToggleClipMute,
    /// `B`: 在箭头与铅笔之间快速切换。
    TogglePencilTool,
    /// `Cmd/Ctrl+F`: 把**键盘焦点**交给左栏资源搜索框（D-UI-18，界面决定）。
    FocusSidebarSearch,
    /// `Z`: 把选区撑满视口。
    ZoomToSelection,
    /// `Shift+Z`: 恢复全曲总览缩放。
    ZoomToFit,
    /// `Cmd/Ctrl+Alt+M`: 最大化 / 还原底部控制台。
    ToggleConsoleMaximize,
    /// `Cmd/Ctrl+Alt+A`: 展开 / 收起 AI 抽屉。
    ToggleAiDrawer,
    /// `Alt+↑` / `Alt+↓`: 把**轨道选中**移到上一条 / 下一条（键盘入口，界面决定）。
    SelectTrackBy(i8),
    /// `Cmd/Ctrl+Shift+↑/↓`：把**选中轨**在显示顺序里上移 / 下移一格
    MoveSelectedTrackBy(i8),
    /// `1`–`5`: 切到某个卷帘工具。
    SelectTool(Tool),
    /// `Shift+Enter`: 采纳**点选了的那一条** AI 提案。
    AcceptAiSuggestion,
    /// `Cmd/Ctrl+Alt+N`：拨**节拍器**开关（`[ARCH-RT-001]` 的宿主侧落点）。
    ToggleMetronome,
    /// `Cmd/Ctrl+Alt+D`：拨**预备拍**（`transport.count_in_bars` **0 → 1 → 2 → 0**）。
    ToggleCountIn,
    /// `Esc`：收尾 —— 关闭面板（时光机 / 导出设置弹窗 / AI 提案抽屉）、取消进行中的拖拽手势。
    Cancel,
    /// `[`: 试听主线版本。⭐ **已接线**（T-FIX-259，2026-11-28）：规范 `[ARCH-RT-005]`
    AuditionMain,
    /// `]`: 试听 AI 提案分支。⭐ **已接线**（T-FIX-2016519：与 [`Self::AuditionMain`] 各定死一侧，
    /// 不再共用同一个翻转开关；重复按同一键幂等）。
    AuditionProposal,
    /// `Cmd/Ctrl+N`: 新建空白工程（T-FIX-1482 / T-FIX-2002043）。
    NewProject,
    /// `Cmd/Ctrl+Shift+N`: 新建 MIDI 合成器轨（**界面决定**）。
    NewTrack,
    /// `F2`: 对**当前焦点轨道头 / 选中轨**进入内联重命名（T-FIX-1481，界面决定）。
    BeginTrackRename,
    /// `Shift+F10`: 打开**当前焦点轨道头 / 选中轨**的右键菜单（T-FIX-1481）。
    OpenTrackContextMenu,
    /// `Cmd/Ctrl+T`: 在播放头位置切分当前选中的剪辑 (Logic Pro `Cmd+T` 对齐)。
    SplitAtPlayhead,
    /// `X`: 展开/收起/切换底部混音台 (Logic Pro `X` 对齐)。
    ToggleMixer,
    /// `E`/`P`: 展开/收起/切换底部编辑器与钢琴卷帘 (Logic Pro `E`/`P` 对齐)。
    ToggleEditor,
    /// `Cmd/Ctrl+Shift+B`: 打开/关闭**统一浏览器**（全部/音色/效果/采样四枚分类 chip 一个入口；没有预设分类，预设走原生预设库）。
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

impl Action {
    /// 计时操作名（`T-FIX-2015988`）：`apply_action` 入口的
    /// [`crate::ui_timing::TimingScope`] 用它作 `main_task` 样本的操作名。
    /// 穷尽匹配：新增变体时编译器会强制先补名字，名字不得在别处再写第二份。
    #[must_use]
    pub const fn timing_name(self) -> &'static str {
        match self {
            Self::PlayPause => "action.play_pause",
            Self::ResumeFromCursor => "action.resume_from_cursor",
            Self::GoToBeginning => "action.go_to_beginning",
            Self::ToggleView => "action.toggle_view",
            Self::ShowView(_) => "action.show_view",
            Self::SelectConsoleTab { .. } => "action.select_console_tab",
            Self::Undo => "action.undo",
            Self::Redo => "action.redo",
            Self::OpenTimeMachine => "action.open_time_machine",
            Self::OpenCommandPalette => "action.open_command_palette",
            Self::Duplicate => "action.duplicate",
            Self::CopyClipboard => "action.copy_clipboard",
            Self::PasteClipboard => "action.paste_clipboard",
            Self::CutClipboard => "action.cut_clipboard",
            Self::SaveProject => "action.save_project",
            Self::SaveProjectAs => "action.save_project_as",
            Self::OpenProject => "action.open_project",
            Self::ToggleRecord => "action.toggle_record",
            Self::DeleteSelection => "action.delete_selection",
            Self::SelectAllNotes => "action.select_all_notes",
            Self::NudgeSelection { .. } => "action.nudge_selection",
            Self::ResizeSelectionDuration { .. } => "action.resize_selection_duration",
            Self::NudgeClipMs { .. } => "action.nudge_clip_ms",
            Self::NudgeMixerChannel { .. } => "action.nudge_mixer_channel",
            Self::ToggleTrackMute => "action.toggle_track_mute",
            Self::ToggleTrackSolo => "action.toggle_track_solo",
            Self::ToggleClipMute => "action.toggle_clip_mute",
            Self::TogglePencilTool => "action.toggle_pencil_tool",
            Self::FocusSidebarSearch => "action.focus_sidebar_search",
            Self::ZoomToSelection => "action.zoom_to_selection",
            Self::ZoomToFit => "action.zoom_to_fit",
            Self::ToggleConsoleMaximize => "action.toggle_console_maximize",
            Self::ToggleAiDrawer => "action.toggle_ai_drawer",
            Self::SelectTrackBy(_) => "action.select_track_by",
            Self::MoveSelectedTrackBy(_) => "action.move_selected_track_by",
            Self::SelectTool(_) => "action.select_tool",
            Self::AcceptAiSuggestion => "action.accept_ai_suggestion",
            Self::ToggleMetronome => "action.toggle_metronome",
            Self::ToggleCountIn => "action.toggle_count_in",
            Self::Cancel => "action.cancel",
            Self::AuditionMain => "action.audition_main",
            Self::AuditionProposal => "action.audition_proposal",
            Self::NewProject => "action.new_project",
            Self::NewTrack => "action.new_track",
            Self::BeginTrackRename => "action.begin_track_rename",
            Self::OpenTrackContextMenu => "action.open_track_context_menu",
            Self::SplitAtPlayhead => "action.split_at_playhead",
            Self::ToggleMixer => "action.toggle_mixer",
            Self::ToggleEditor => "action.toggle_editor",
            Self::ToggleBrowser => "action.toggle_browser",
            Self::ToggleAutomation => "action.toggle_automation",
            Self::ToggleCycle => "action.toggle_cycle",
            Self::ZoomIn => "action.zoom_in",
            Self::ZoomOut => "action.zoom_out",
            Self::VerticalZoomIn => "action.vertical_zoom_in",
            Self::VerticalZoomOut => "action.vertical_zoom_out",
        }
    }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputContext {
    focus: Focus,
    composing: bool,
}

/// 文本焦点下**仍归文本控件或应用收尾**的键（T-FIX-2015964 / T-FIX-2019625 F6）。
///
/// 返回 `true` ⇒ `PassThrough`（文本框自己消费，或应用层的面板/对话框收尾）；
/// 返回 `false` ⇒ 带命令修饰的全局组合，一律 [`Resolution::ConsumedByIme`] 吞掉，
/// 绝不冒泡成 DAW 快捷键 —— 这就是 `cli.rs` 策略表「文本输入 + IME 合成态所有键
/// ConsumedByIme」的实现。此前本函数反过来只放行 c/v/x/a/z/y，其余命令键仍走全局表，
/// 于是搜索框聚焦时 `Ctrl+S` 会保存工程、`Ctrl+N` 会弹新建工程框（2019556 F6 真机实测）。
fn text_input_passes_through(key: LogicalKey, modifiers: Modifiers) -> bool {
    use LogicalKey as Key;
    // `Escape` 由调用方跳过本函数（要落到全局表解析成 `Action::Cancel`）。
    if key == Key::Escape {
        return false;
    }
    if matches!(
        key,
        Key::UpArrow
            | Key::DownArrow
            | Key::LeftArrow
            | Key::RightArrow
            | Key::Backspace
            | Key::Delete
            | Key::Enter
            | Key::Tab
    ) {
        return true;
    }
    // AltGr 在 Windows 与多数欧洲布局上被合成为 `Ctrl+Alt`（T-FIX-2019299 F2）：
    // 文本焦点下整组必须放行给文本输入。此前它先被本门放行、再落进全局键判定 ——
    // `Ctrl+Alt+M/A/N/D` 命中 Ctrl 表里的 Alt 变体（控制台全屏 / AI 抽屉 / 节拍器 /
    // 预备拍），要打的字符根本出不来。画布焦点没有文本输入，仍按全局键处理 ——
    // 宿主侧无法把 AltGr 与本应用显式登记的 `Ctrl+Alt` 组合区分开，收紧只落在确实
    // 会丢掉字符的文本焦点上。
    if modifiers.ctrl && modifiers.alt {
        return true;
    }
    if modifiers.command()
        && !modifiers.alt
        && let Key::Character(ch) = key
        && matches!(ch, 'c' | 'v' | 'x' | 'a' | 'z' | 'y')
    {
        return true;
    }
    // 无命令修饰（含纯 Shift 组合）⇒ 普通打字，归文本框。
    !(modifiers.command() || modifiers.alt)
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
    #[must_use]
    pub fn resolve(&self, key: PhysicalKey, modifiers: Modifiers) -> Resolution {
        self.resolve_logical(key.logical(), modifiers)
    }

    /// 解析一次 GUI 按键事件（**事件文本入口** —— `key-action` 回调走这条）。
    ///
    /// 合成态判断必须站在文本解析**之前**（T-FIX-2019371）：非 ASCII
    /// 合成键（如「你」）[`LogicalKey::from_text`] 解不出逻辑键，若先解析
    /// 再判合成态，这类键永远进不了 `ConsumedByIme`，与手册「IME 组字中
    /// 所有键整体拦截」口径不符。返回 `None` 表示文本解不出逻辑键且不在
    /// 合成态，调用方不消费（`false`），事件继续交给文本控件。
    #[must_use]
    pub fn resolve_event_text(&self, text: &str, modifiers: Modifiers) -> Option<Resolution> {
        if self.focus == Focus::TextInput && self.composing {
            return Some(Resolution::ConsumedByIme);
        }
        let key = LogicalKey::from_event_text(text, modifiers)?;
        Some(self.resolve_logical(key, modifiers))
    }

    /// 解析一次按键（**逻辑键入口** —— GUI 路径走这条，`N2` 裁决 (1)）。
    #[must_use]
    pub fn resolve_logical(&self, key: LogicalKey, modifiers: Modifiers) -> Resolution {
        use LogicalKey as Key;

        if self.focus == Focus::TextInput {
            if self.composing {
                return Resolution::ConsumedByIme;
            }
            // T-FIX-2019625 F6：文本焦点下**全局命令一律吞掉**（策略表口径），
            // 只把打字键、方向键、C/V/X/A/Z/Y、AltGr 与 `Escape` 留给文本框/应用收尾。
            // 否则搜索框聚焦时 `Ctrl+S` 会保存工程、`Ctrl+N` 会弹新建工程框。
            // `Escape` 不拦：它要继续落到全局表解析成 `Action::Cancel`，
            // 把命令面板/对话框收掉（`escape_from_search_reaches_cancel`）。
            if key != Key::Escape {
                if text_input_passes_through(key, modifiers) {
                    return Resolution::PassThrough;
                }
                return Resolution::ConsumedByIme;
            }
        }

        if !modifiers.command() && crate::file_picker::native_dialog_suppresses_shortcuts() {
            return Resolution::PassThrough;
        }

        // T-FIX-2016150：`F5`/`F6` 必须站在 TextInput 焦点门之后。此前它
        // 们在门之前直接返回 `ShowView`，输入框聚焦时也会穿透切换主视图，
        // 打断打字。门后位置与原来完全等价（画布聚焦时任何修饰组合都命中
        // 视图切换），只是文本聚焦时先被门拦下透传给文本控件。
        match key {
            Key::F5 => return Resolution::Action(Action::ShowView(View::Session)),
            Key::F6 => return Resolution::Action(Action::ShowView(View::Arrangement)),
            _ => {}
        }

        if modifiers.command() {
            return match (key, modifiers.shift, modifiers.alt) {
                (Key::Character('z'), false, false) => Resolution::Action(Action::Undo),
                (Key::Character('z'), true, false) => Resolution::Action(Action::Redo),
                (Key::Character('y'), false, false) => Resolution::Action(Action::Redo),
                (Key::Character('h'), true, false) => Resolution::Action(Action::OpenTimeMachine),
                (Key::Character('k'), false, false) => {
                    Resolution::Action(Action::OpenCommandPalette)
                }
                (Key::Character('d'), false, false) => Resolution::Action(Action::Duplicate),
                (Key::Character('c'), false, false) => Resolution::Action(Action::CopyClipboard),
                (Key::Character('v'), false, false) => Resolution::Action(Action::PasteClipboard),
                (Key::Character('x'), false, false) => Resolution::Action(Action::CutClipboard),
                (Key::Character('s'), false, false) => Resolution::Action(Action::SaveProject),
                (Key::Character('s'), true, false) => Resolution::Action(Action::SaveProjectAs),
                (Key::Character('o'), false, false) => Resolution::Action(Action::OpenProject),
                (Key::Character('f'), false, false) => {
                    Resolution::Action(Action::FocusSidebarSearch)
                }
                (Key::Character('b'), true, false) => Resolution::Action(Action::ToggleBrowser),
                (Key::Character('m'), false, false) => Resolution::Action(Action::ToggleClipMute),
                (Key::Character('m'), false, true) => {
                    Resolution::Action(Action::ToggleConsoleMaximize)
                }
                (Key::Character('a'), false, false) => Resolution::Action(Action::SelectAllNotes),
                (Key::Character('a'), false, true) => Resolution::Action(Action::ToggleAiDrawer),
                (Key::Character('a'), true, false) => Resolution::Action(Action::ToggleAutomation),
                (Key::Character('n'), false, true) => Resolution::Action(Action::ToggleMetronome),
                (Key::Character('d'), false, true) => Resolution::Action(Action::ToggleCountIn),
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
                (Key::Character('n'), false, false) => Resolution::Action(Action::NewProject),
                (Key::Character('n'), true, false) => Resolution::Action(Action::NewTrack),
                (Key::Character('t'), false, false) => Resolution::Action(Action::SplitAtPlayhead),
                (Key::Character('='), false, false) | (Key::Character('+'), _, false) => {
                    Resolution::Action(Action::ZoomIn)
                }
                (Key::Character('-'), false, false) => Resolution::Action(Action::ZoomOut),
                (Key::UpArrow, false, false) => Resolution::Action(Action::VerticalZoomOut),
                (Key::DownArrow, false, false) => Resolution::Action(Action::VerticalZoomIn),
                (Key::UpArrow, true, false) => Resolution::Action(Action::MoveSelectedTrackBy(-1)),
                (Key::DownArrow, true, false) => Resolution::Action(Action::MoveSelectedTrackBy(1)),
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

        if modifiers.alt {
            return match key {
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

        if modifiers.shift {
            return match key {
                Key::F10 => Resolution::Action(Action::OpenTrackContextMenu),
                Key::Tab => Resolution::Action(Action::SelectConsoleTab { index: 2 }),
                Key::Space => Resolution::Action(Action::ResumeFromCursor),
                Key::Enter => Resolution::Action(Action::AcceptAiSuggestion),
                Key::Character('z') => Resolution::Action(Action::ZoomToFit),
                Key::Character('+') => Resolution::Action(Action::ZoomIn),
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

        match key {
            Key::F2 => Resolution::Action(Action::BeginTrackRename),
            Key::F3 => Resolution::Action(Action::SelectConsoleTab { index: 3 }),
            Key::F7 => Resolution::Action(Action::SelectConsoleTab { index: 0 }),
            Key::F8 => Resolution::Action(Action::SelectConsoleTab { index: 1 }),
            Key::F9 => Resolution::Action(Action::SelectConsoleTab { index: 2 }),
            Key::Tab => {
                if self.focus == Focus::MainCanvas {
                    Resolution::Action(Action::ToggleView)
                } else {
                    Resolution::PassThrough
                }
            }
            Key::Space => Resolution::Action(Action::PlayPause),
            Key::Enter => Resolution::Action(Action::GoToBeginning),
            Key::Escape => Resolution::Action(Action::Cancel),
            Key::Delete | Key::Backspace => Resolution::Action(Action::DeleteSelection),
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
            Key::Character('m') => Resolution::Action(Action::ToggleTrackMute),
            Key::Character('s') => Resolution::Action(Action::ToggleTrackSolo),
            Key::Character('r') => Resolution::Action(Action::ToggleRecord),
            Key::Character('z') => Resolution::Action(Action::ZoomToSelection),
            Key::Character('[') => Resolution::Action(Action::AuditionMain),
            Key::Character(']') => Resolution::Action(Action::AuditionProposal),
            Key::Character(digit @ '1'..='5') => match Tool::from_digit(digit as u8 - b'0') {
                Some(tool) => Resolution::Action(Action::SelectTool(tool)),
                None => Resolution::PassThrough,
            },
            Key::Character('x') => Resolution::Action(Action::ToggleMixer),
            Key::Character('e') | Key::Character('p') => Resolution::Action(Action::ToggleEditor),
            Key::Character('c') => Resolution::Action(Action::ToggleCycle),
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
mod action_timing_name_tests {
    use super::{Action, Tool};

    #[test]
    fn timing_names_are_stable_and_prefixed() {
        assert_eq!(Action::PlayPause.timing_name(), "action.play_pause");
        assert_eq!(
            Action::PasteClipboard.timing_name(),
            "action.paste_clipboard"
        );
        assert_eq!(Action::Undo.timing_name(), "action.undo");
        assert_eq!(
            Action::SelectTool(Tool::Select).timing_name(),
            "action.select_tool"
        );
        assert_eq!(
            Action::SelectConsoleTab { index: 3 }.timing_name(),
            "action.select_console_tab"
        );
        assert_eq!(
            Action::SelectTrackBy(-1).timing_name(),
            "action.select_track_by"
        );
    }

    #[test]
    fn timing_names_start_with_action_prefix() {
        // 穷尽匹配由编译器保证；这里只抽查前缀约定，防止手写名字漏前缀。
        for action in [
            Action::PlayPause,
            Action::ToggleMetronome,
            Action::ZoomToFit,
            Action::Cancel,
        ] {
            assert!(
                action.timing_name().starts_with("action."),
                "{}",
                action.timing_name()
            );
        }
    }
}

#[cfg(test)]
mod ctrl_s_resolution_tests {
    //! T-FIX-2016081：Ctrl+S 必须解析命中 `SaveProject`。
    //!
    //! 断点定位（活尖端实测）：解析层无辜——`"s"` 与控制字符 `"\u{13}"` 两
    //! 种 `event.text` 形态都命中 `SaveProject`；真正的静默点在保存回调的
    //! picker-`None` 臂（见 `host::wire_save`）。这批判据把解析层钉死，
    //! 防止后人把锅推回修饰键映射。

    use super::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};

    #[test]
    fn ctrl_s_letter_text_resolves_to_save_project() {
        let ctx = InputContext::new();
        let key = LogicalKey::from_text("s").expect("s 必须是可打印字符");
        assert_eq!(
            ctx.resolve_logical(key, Modifiers::command_key()),
            Resolution::Action(Action::SaveProject)
        );
    }

    #[test]
    fn ctrl_s_control_char_text_resolves_to_save_project() {
        // 某些后端给出的 event.text 是控制字符 \u{13} 而不是 "s"。
        assert_eq!(LogicalKey::from_text("\u{13}"), None);
        let key =
            LogicalKey::from_ctrl_letter_text("\u{13}").expect("\\u{13} 必须是 Ctrl+S 的字母形态");
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_logical(key, Modifiers::command_key()),
            Resolution::Action(Action::SaveProject)
        );
    }

    #[test]
    fn cmd_s_meta_resolves_to_save_project() {
        // T-FIX-2019468 平台二选一：规范命令键（macOS Cmd / 其余 Ctrl）
        // 命中保存；非本平台的另一键单独按下不命中（Windows Win+S、
        // macOS Ctrl+S 都不再误触发）。
        let ctx = InputContext::new();
        let key = LogicalKey::from_text("s").expect("s 必须是可打印字符");
        assert_eq!(
            ctx.resolve_logical(key, Modifiers::command_key()),
            Resolution::Action(Action::SaveProject)
        );
        let other = if cfg!(target_os = "macos") {
            Modifiers::ctrl()
        } else {
            Modifiers::meta()
        };
        assert_ne!(
            ctx.resolve_logical(key, other),
            Resolution::Action(Action::SaveProject)
        );
    }

    #[test]
    fn ctrl_shift_s_resolves_to_save_project_as() {
        let ctx = InputContext::new();
        let key = LogicalKey::from_text("s").expect("s 必须是可打印字符");
        let mods = Modifiers::command_shift();
        assert_eq!(
            ctx.resolve_logical(key, mods),
            Resolution::Action(Action::SaveProjectAs)
        );
    }

    #[test]
    fn text_input_focus_ctrl_s_is_consumed_not_saved() {
        // T-FIX-2019625 F6：文本焦点下全局命令一律吞掉（策略表口径）。
        // 旧行为（T-FIX-2015964）把 Ctrl+S / Ctrl+Shift+S 交宿主，导致
        // 搜索框聚焦时按 Ctrl+S 直接保存工程 —— 已按真机实测纠正。
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        let key = LogicalKey::from_text("s").expect("s 必须是可打印字符");
        assert_eq!(
            ctx.resolve_logical(key, Modifiers::command_key()),
            Resolution::ConsumedByIme
        );
        let mods = Modifiers::command_shift();
        assert_eq!(ctx.resolve_logical(key, mods), Resolution::ConsumedByIme);
    }
}

#[cfg(test)]
mod f5_f6_text_input_focus_tests {
    //! T-FIX-2016150：`F5`/`F6` 在文本输入框聚焦时必须透传，不得穿透
    //! 切换主视图；画布聚焦时仍切换视图。
    //!
    //! 断点定位（活尖端实测）：`resolve_logical` 开头的 `F5`/`F6` 直返
    //! `ShowView` 位于 TextInput 焦点门之前，是唯一的门外功能键穿透；
    //! `F2`/`F3`/`F7`/`F8`/`F9`（末尾裸键臂）与 `F10`（Shift 臂）、
    //! `Alt+1`/`Alt+2`（Alt 臂）本就都在门后，无同类问题。

    use super::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution, View};

    #[test]
    fn text_input_focus_f5_passes_through() {
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F5, Modifiers::none()),
            Resolution::PassThrough
        );
    }

    #[test]
    fn text_input_focus_f6_passes_through() {
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F6, Modifiers::none()),
            Resolution::PassThrough
        );
    }

    #[test]
    fn text_input_focus_f5_consumed_by_ime_while_composing() {
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        ctx.begin_composition();
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F5, Modifiers::none()),
            Resolution::ConsumedByIme
        );
    }

    #[test]
    fn canvas_focus_f5_shows_session_view() {
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F5, Modifiers::none()),
            Resolution::Action(Action::ShowView(View::Session))
        );
    }

    #[test]
    fn canvas_focus_f6_shows_arrangement_view() {
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F6, Modifiers::none()),
            Resolution::Action(Action::ShowView(View::Arrangement))
        );
    }

    #[test]
    fn canvas_focus_f5_with_ctrl_still_shows_session_view() {
        // 门后位置与原来完全等价：画布聚焦时带修饰的 `F5`/`F6` 也切视图。
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F5, Modifiers::ctrl()),
            Resolution::Action(Action::ShowView(View::Session))
        );
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F6, Modifiers::ctrl()),
            Resolution::Action(Action::ShowView(View::Arrangement))
        );
    }

    #[test]
    fn text_input_focus_f7_still_passes_through() {
        // 门后同类键回归钉：`F7` 本就在门后，文本聚焦时透传，不切控制台页签。
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        assert_eq!(
            ctx.resolve_logical(LogicalKey::F7, Modifiers::none()),
            Resolution::PassThrough
        );
    }
}

#[cfg(test)]
mod text_focus_shortcut_tests {
    use super::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};

    fn text_focus() -> InputContext {
        let mut context = InputContext::new();
        context.set_focus(Focus::TextInput);
        context
    }

    fn mods(ctrl: bool, shift: bool, alt: bool, meta: bool) -> Modifiers {
        Modifiers {
            ctrl,
            shift,
            alt,
            meta,
        }
    }

    #[test]
    fn global_commands_are_consumed_in_search_focus() {
        // T-FIX-2019625 F6（2019556 真机实测）：搜索框聚焦时 `Ctrl+S` 不许保存、
        // `Ctrl+N` 不许弹新建工程框、`Ctrl+Shift+B` 不许切浏览器栏 —— 与策略表
        // 「文本输入 + IME 合成态所有键 ConsumedByIme」一致。
        for (key, modifiers) in [
            (LogicalKey::Character('s'), Modifiers::command_key()),
            (LogicalKey::Character('n'), Modifiers::command_key()),
            (LogicalKey::Character('b'), Modifiers::command_shift()),
        ] {
            assert_eq!(
                text_focus().resolve_logical(key, modifiers),
                Resolution::ConsumedByIme,
                "key={key:?} {modifiers:?}"
            );
        }
    }

    #[test]
    fn escape_from_search_reaches_cancel() {
        assert_eq!(
            text_focus().resolve_logical(LogicalKey::Escape, mods(false, false, false, false)),
            Resolution::Action(Action::Cancel)
        );
    }

    #[test]
    fn view_function_keys_pass_through_search_focus() {
        assert_eq!(
            text_focus().resolve_logical(LogicalKey::F5, mods(false, false, false, false)),
            Resolution::PassThrough
        );
        assert_eq!(
            text_focus().resolve_logical(LogicalKey::F6, mods(false, false, false, false)),
            Resolution::PassThrough
        );
    }

    #[test]
    fn text_editing_keys_stay_in_the_input() {
        for key in [
            LogicalKey::Character('a'),
            LogicalKey::Character('c'),
            LogicalKey::Character('v'),
            LogicalKey::Character('x'),
            LogicalKey::Character('z'),
            LogicalKey::Character('y'),
            LogicalKey::UpArrow,
            LogicalKey::Backspace,
            LogicalKey::Delete,
            LogicalKey::Enter,
        ] {
            for ctrl in [false, true] {
                assert_eq!(
                    text_focus().resolve_logical(key, mods(ctrl, false, false, false)),
                    Resolution::PassThrough,
                    "key={key:?} ctrl={ctrl}"
                );
            }
        }
    }
}

#[cfg(test)]
mod ctrl_y_control_char_and_ime_tests {
    //! T-FIX-2019371（审计 T-AUDIT-20261213-091 F1/F2）：Ctrl+Y 控制字符
    //! 形态不得解成 Tab 丢重做；IME 合成态非 ASCII 键必须被消费。

    use super::{Action, Focus, InputContext, Modifiers, Resolution};

    fn mods(ctrl: bool, shift: bool, alt: bool, meta: bool) -> Modifiers {
        Modifiers {
            ctrl,
            shift,
            alt,
            meta,
        }
    }

    #[test]
    fn ctrl_y_control_char_text_redoes() {
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_event_text("\u{19}", Modifiers::command_key()),
            Some(Resolution::Action(Action::Redo))
        );
    }

    #[test]
    fn cmd_y_control_char_text_redoes() {
        // T-FIX-2019468：控制字符形态同样走平台命令键（macOS Cmd+Y /
        // 其余 Ctrl+Y）；非本平台的另一键不按字母 y 解、不重做。
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_event_text("\u{19}", Modifiers::command_key()),
            Some(Resolution::Action(Action::Redo))
        );
        let other = if cfg!(target_os = "macos") {
            Modifiers::ctrl()
        } else {
            Modifiers::meta()
        };
        assert_ne!(
            ctx.resolve_event_text("\u{19}", other),
            Some(Resolution::Action(Action::Redo))
        );
    }

    #[test]
    fn ctrl_y_letter_text_still_redoes() {
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_event_text("y", Modifiers::command_key()),
            Some(Resolution::Action(Action::Redo))
        );
        let other = if cfg!(target_os = "macos") {
            Modifiers::ctrl()
        } else {
            Modifiers::meta()
        };
        assert_ne!(
            ctx.resolve_event_text("y", other),
            Some(Resolution::Action(Action::Redo))
        );
    }

    #[test]
    fn shift_tab_control_char_keeps_existing_behavior() {
        // \u{19} 无 Ctrl/Cmd 时是 backtab：Shift+Tab 开设备机架
        // （SelectConsoleTab index 2），裸 \u{19} 按 Tab 三态切视图。
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_event_text("\u{19}", mods(false, true, false, false)),
            Some(Resolution::Action(Action::SelectConsoleTab { index: 2 }))
        );
        assert_eq!(
            ctx.resolve_event_text("\u{19}", Modifiers::none()),
            Some(Resolution::Action(Action::ToggleView))
        );
        assert_eq!(
            ctx.resolve_event_text("\u{9}", mods(false, true, false, false)),
            Some(Resolution::Action(Action::SelectConsoleTab { index: 2 }))
        );
    }

    #[test]
    fn alt_ctrl_y_is_not_redo() {
        // OBS-2：Alt 不属于重做组合，Alt+Ctrl+Y 不重做（手册 ch09 已补
        // Alt 例外一句）；控制字符形态同样不按字母 y 解。
        let ctx = InputContext::new();
        assert_eq!(
            ctx.resolve_event_text("\u{19}", mods(true, false, true, false)),
            Some(Resolution::PassThrough)
        );
        assert_eq!(
            ctx.resolve_event_text("y", mods(true, false, true, false)),
            Some(Resolution::PassThrough)
        );
    }

    #[test]
    fn composing_non_ascii_key_is_consumed_by_ime() {
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        ctx.begin_composition();
        assert_eq!(
            ctx.resolve_event_text("你", Modifiers::none()),
            Some(Resolution::ConsumedByIme)
        );
        // 合成态所有键整体拦截：可解析的键也不例外。
        assert_eq!(
            ctx.resolve_event_text("y", Modifiers::ctrl()),
            Some(Resolution::ConsumedByIme)
        );
    }

    #[test]
    fn non_composing_non_ascii_key_is_not_swallowed() {
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        assert_eq!(ctx.resolve_event_text("你", Modifiers::none()), None);
        let canvas = InputContext::new();
        assert_eq!(canvas.resolve_event_text("你", Modifiers::none()), None);
    }
}

#[cfg(test)]
mod command_platform_exclusive_tests {
    //! T-FIX-2019468（审计 T-AUDIT-20261213-213 F1+F3）：`command()`
    //! 平台二选一 —— macOS 只认 `Cmd`(meta)，其余平台只认 `Ctrl`。
    //! 此前 `ctrl || meta` 双认：Windows `Win+S/Z/V/A/N`、macOS
    //! `Ctrl+字母` 都误命中命令分支。两侧口径经纯函数 `command_for`
    //! 在本机都可测，不只测本机一侧。

    use super::{Action, Focus, InputContext, LogicalKey, Modifiers, Resolution};

    fn mods(ctrl: bool, shift: bool, alt: bool, meta: bool) -> Modifiers {
        Modifiers {
            ctrl,
            shift,
            alt,
            meta,
        }
    }

    #[test]
    fn command_for_is_platform_exclusive_on_both_sides() {
        // 非 macOS：ctrl 命中、meta(Win/Super) 单独不命中。
        assert!(Modifiers::ctrl().command_for(false));
        assert!(!Modifiers::meta().command_for(false));
        assert!(mods(true, true, false, true).command_for(false));
        assert!(!mods(false, true, true, true).command_for(false));
        // macOS：meta(Cmd) 命中、ctrl 单独不命中。
        assert!(Modifiers::meta().command_for(true));
        assert!(!Modifiers::ctrl().command_for(true));
        assert!(mods(true, true, false, true).command_for(true));
        assert!(!mods(true, true, true, false).command_for(true));
        // 两侧共同：无修饰不命中。
        assert!(!Modifiers::none().command_for(false));
        assert!(!Modifiers::none().command_for(true));
        // command() 薄封装与本机平台一致。
        assert_eq!(
            Modifiers::ctrl().command(),
            Modifiers::ctrl().command_for(cfg!(target_os = "macos"))
        );
        assert_eq!(
            Modifiers::meta().command(),
            Modifiers::meta().command_for(cfg!(target_os = "macos"))
        );
        assert!(Modifiers::command_key().command());
        assert!(Modifiers::command_shift().command());
    }

    #[test]
    fn other_platform_key_alone_never_resolves_command_actions() {
        // 解析层：非本平台的另一键 + 命令字母不得命中任何命令动作
        // （Windows Win+S/Z/V/A/N、macOS Ctrl+S/Z/V/A/N）。
        let ctx = InputContext::new();
        let other = if cfg!(target_os = "macos") {
            Modifiers::ctrl()
        } else {
            Modifiers::meta()
        };
        for (ch, action) in [
            ('s', Action::SaveProject),
            ('z', Action::Undo),
            ('v', Action::PasteClipboard),
            ('a', Action::SelectAllNotes),
            ('n', Action::NewProject),
        ] {
            assert_ne!(
                ctx.resolve_logical(LogicalKey::Character(ch), other),
                Resolution::Action(action),
                "other-platform key + {ch} 不得命中 {action:?}"
            );
            assert_eq!(
                ctx.resolve_logical(LogicalKey::Character(ch), Modifiers::command_key()),
                Resolution::Action(action),
                "command key + {ch} 必须命中 {action:?}"
            );
        }
    }

    #[test]
    fn text_focus_other_platform_key_is_not_a_global_shortcut() {
        // OBS-2：文本焦点下非本平台的另一键组合不被当全局命令
        // （Windows 文本框里 Win+C/V/X/A/Z/Y/S 透传给文本控件/系统，
        // 不抢保存/撤销/粘贴）；本平台命令键的编辑类组合仍归文本框，
        // 非编辑类（如保存）仍交宿主。
        let mut ctx = InputContext::new();
        ctx.set_focus(Focus::TextInput);
        let other = if cfg!(target_os = "macos") {
            Modifiers::ctrl()
        } else {
            Modifiers::meta()
        };
        for ch in ['c', 'v', 'x', 'a', 'z', 'y', 's'] {
            assert_eq!(
                ctx.resolve_logical(LogicalKey::Character(ch), other),
                Resolution::PassThrough,
                "text focus other-platform key + {ch} 必须透传"
            );
        }
        // T-FIX-2019625 F6：本平台命令键的**非编辑类**组合（保存）也不再交宿主，
        // 文本焦点下一律 ConsumedByIme。
        assert_eq!(
            ctx.resolve_logical(LogicalKey::Character('s'), Modifiers::command_key()),
            Resolution::ConsumedByIme
        );
        assert_eq!(
            ctx.resolve_logical(LogicalKey::Character('v'), Modifiers::command_key()),
            Resolution::PassThrough
        );
    }

    /// ISS-MXYPOW4Z-024A58: single-key shortcuts like `r` must not fire while a native
    /// OS file dialog is open or inside its post-close cooldown.
    #[test]
    fn native_dialog_guard_suppresses_single_key_record_shortcut() {
        let ctx = InputContext::new();
        {
            let _guard = crate::file_picker::NativeDialogGuard::enter();
            assert_eq!(
                ctx.resolve_logical(LogicalKey::Character('r'), Modifiers::default()),
                Resolution::PassThrough
            );
        }
        assert_eq!(
            ctx.resolve_logical(LogicalKey::Character('r'), Modifiers::default()),
            Resolution::PassThrough
        );
        crate::file_picker::clear_native_dialog_cooldown_for_test();
        assert_eq!(
            ctx.resolve_logical(LogicalKey::Character('r'), Modifiers::default()),
            Resolution::Action(Action::ToggleRecord)
        );
    }
}
