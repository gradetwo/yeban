//! 键位层：**数据表与状态机分离**。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use yeban_app::input::{LogicalKey, Modifiers};

/// TUI 的模态（Vi 式三态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 普通模式：GUI 共享键 + Vi 导航。
    Normal,
    /// 插入模式：轨道改名文本编辑。
    Insert,
    /// 命令模式：`:` 命令行输入。
    Command,
}

/// 平铺窗格焦点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// 左栏轨道列表。
    Tracks,
    /// 中栏片段网格。
    Grid,
    /// 右栏检查器。
    Inspector,
}

impl Pane {
    /// `Tab` 焦点循环的下一格。
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Tracks => Self::Grid,
            Self::Grid => Self::Inspector,
            Self::Inspector => Self::Tracks,
        }
    }

    /// 窗格的中文名（状态行显示）。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tracks => "轨道",
            Self::Grid => "片段",
            Self::Inspector => "检查器",
        }
    }
}

/// Vi 导航动作（状态机吃掉一个键后吐出的导航意图；计数已折算进 `count`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViMotion {
    /// `h`：小节光标左移。
    BarLeft,
    /// `l`：小节光标右移。
    BarRight,
    /// `j`：选下一轨。
    TrackDown,
    /// `k`：选上一轨。
    TrackUp,
    /// `gg`：跳到首（轨或小节，随焦点）。
    First,
    /// `G`：跳到尾（轨或小节，随焦点）。
    Last,
}

/// Vi 状态机吃键的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViOutcome {
    /// 键被状态机消费，但还没凑成动作（数字累积、`g` 等待第二下）。
    Pending,
    /// 凑成一个导航动作（附计数，缺省 1）。
    Motion(ViMotion, usize),
    /// `:` —— 进命令模式。
    EnterCommand,
    /// `i` —— 进 Insert（改名）。
    EnterInsert,
    /// `u` —— 撤销（附计数，缺省 1；二期 K3 改判，见模块文档）。
    Undo(usize),
    /// 不是 Vi 键，交还给上层（上层也不认就忽略）。
    NotVi,
}

/// Vi 导航状态机：只管计数前缀与 `gg` 这类两键序列，与键位数据（GUI 表）分离。
#[derive(Debug, Default)]
pub struct ViMachine {
    count: Option<usize>,
    pending_g: bool,
}

impl ViMachine {
    /// 新建空状态机（无计数、无半成品序列）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前累积的计数（状态行显示用）。
    #[must_use]
    pub const fn count(&self) -> Option<usize> {
        self.count
    }

    /// 清空计数与半成品序列（动作执行后 / Esc）。
    pub fn reset(&mut self) {
        self.count = None;
        self.pending_g = false;
    }

    /// 取走计数（缺省 1）。
    fn take_count(&mut self) -> usize {
        let count = self.count.unwrap_or(1);
        self.count = None;
        count
    }

    /// 喂一个**已小写化**的字符键（无 Ctrl/Alt 修饰的普通模式按键）。
    pub fn feed_char(&mut self, ch: char) -> ViOutcome {
        if self.pending_g {
            self.pending_g = false;
            if ch == 'g' {
                let count = self.take_count();
                let _ = count; // gg 的计数在 v1 不改变语义（恒跳首），保留读数防误吞。
                return ViOutcome::Motion(ViMotion::First, 1);
            }
        }
        match ch {
            '0'..='9' => {
                let digit = usize::from(ch as u8 - b'0');
                if digit == 0 && self.count.is_none() {
                    return ViOutcome::NotVi;
                }
                let next = self
                    .count
                    .unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(digit);
                self.count = Some(next.min(999));
                ViOutcome::Pending
            }
            'h' => ViOutcome::Motion(ViMotion::BarLeft, self.take_count()),
            'l' => ViOutcome::Motion(ViMotion::BarRight, self.take_count()),
            'j' => ViOutcome::Motion(ViMotion::TrackDown, self.take_count()),
            'k' => ViOutcome::Motion(ViMotion::TrackUp, self.take_count()),
            'g' => {
                self.pending_g = true;
                ViOutcome::Pending
            }
            'G' => {
                self.count = None;
                ViOutcome::Motion(ViMotion::Last, 1)
            }
            ':' => {
                self.reset();
                ViOutcome::EnterCommand
            }
            'u' => ViOutcome::Undo(self.take_count()),
            'i' => {
                self.reset();
                ViOutcome::EnterInsert
            }
            _ => ViOutcome::NotVi,
        }
    }
}

/// crossterm 按键 → GUI 解析器的逻辑键 + 修饰位。
#[must_use]
pub fn to_logical(event: KeyEvent) -> Option<(LogicalKey, Modifiers)> {
    let mods = event.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    // 终端把大写字母送成 Char('M')+SHIFT；提示键 M/S 是裸键动作，
    // 不能因为大写被当成 Shift 组合而落到 PassThrough。
    let shift = mods.contains(KeyModifiers::SHIFT)
        && !matches!(event.code, KeyCode::Char(ch) if ch.is_ascii_uppercase());
    let modifiers = match (ctrl, alt, shift) {
        (false, false, false) => Modifiers::none(),
        (false, false, true) => Modifiers::shift(),
        (false, true, false) => Modifiers::alt(),
        (true, false, false) => Modifiers::ctrl(),
        (true, false, true) => Modifiers::ctrl_shift(),
        (true, true, false) => Modifiers::ctrl_alt(),
        (true, true, true) => Modifiers::ctrl_shift_alt(),
        (false, true, true) => return None, // Alt+Shift 无对应构造子, GUI 表里也没有这一格。
    };
    let key = match event.code {
        KeyCode::Char(' ') => LogicalKey::Space,
        KeyCode::Char(ch) => LogicalKey::Character(ch.to_ascii_lowercase()),
        KeyCode::Enter => LogicalKey::Enter,
        KeyCode::Esc => LogicalKey::Escape,
        KeyCode::Tab | KeyCode::BackTab => LogicalKey::Tab,
        KeyCode::Backspace => LogicalKey::Backspace,
        KeyCode::Delete => LogicalKey::Delete,
        KeyCode::Up => LogicalKey::UpArrow,
        KeyCode::Down => LogicalKey::DownArrow,
        KeyCode::Left => LogicalKey::LeftArrow,
        KeyCode::Right => LogicalKey::RightArrow,
        KeyCode::F(2) => LogicalKey::F2,
        KeyCode::F(3) => LogicalKey::F3,
        KeyCode::F(5) => LogicalKey::F5,
        KeyCode::F(6) => LogicalKey::F6,
        KeyCode::F(7) => LogicalKey::F7,
        KeyCode::F(8) => LogicalKey::F8,
        KeyCode::F(9) => LogicalKey::F9,
        KeyCode::F(10) => LogicalKey::F10,
        _ => return None,
    };
    Some((key, modifiers))
}
