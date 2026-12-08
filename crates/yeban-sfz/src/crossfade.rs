//! SFZ 交叉淡化（`xfin_*` / `xfout_*`）：按键盘位置 / 力度 / MIDI CC 缩放 region 的音量。

/// 交叉淡化曲线（`xf_keycurve` / `xf_velcurve` / `xf_cccurve`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XfCurve {
    /// `gain`：线性增益交叉淡化（规范正文：“Linear gain crossfade”）。
    Gain,
    /// `power`：等功率 RMS 交叉淡化（规范缺省；形状见模块文档）。
    Power,
}

impl XfCurve {
    /// 规范缺省值 `power`。
    pub const DEFAULT: Self = Self::Power;

    /// 白名单（`opcode=value` 的大小写不敏感匹配集合）。
    pub const OPTIONS: &'static [(&'static str, XfCurve)] =
        &[("gain", XfCurve::Gain), ("power", XfCurve::Power)];

    /// 用于错误信息的允许值列表。
    pub const ALLOWED: &'static str = "gain, power";

    /// 淡入方向在归一化位置 `t` 处的增益。
    fn fade_in_at(self, t: f32) -> f32 {
        match self {
            XfCurve::Gain => t,
            XfCurve::Power => t.sqrt(),
        }
    }

    /// 淡出方向在归一化位置 `t` 处的增益（`t` 是**同一**位置，不是它的补）。
    fn fade_out_at(self, t: f32) -> f32 {
        match self {
            XfCurve::Gain => 1.0 - t,
            XfCurve::Power => (1.0 - t).sqrt(),
        }
    }
}

/// 交叉淡化的驱动量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum XfAxis {
    /// 键盘位置（MIDI 音号 0..=127）。
    Key,
    /// 触发力度（0..=127）。
    Velocity,
    /// MIDI CC N（N ≤ 127；越界的 `N` 在解析期按未知 opcode 忽略）。
    Cc(u8),
}

/// 交叉淡化方向（`xfin_` = 淡入，`xfout_` = 淡出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum XfDirection {
    /// `xfin_*`：从下界处的 0 升到上界处的 1。
    In,
    /// `xfout_*`：从下界处的 1 降到上界处的 0。
    Out,
}

impl XfDirection {
    /// 该方向的规范缺省区间（见模块文档“缺省端点”一节）。
    #[must_use]
    pub fn default_range(self) -> XfRange {
        match self {
            XfDirection::In => XfRange::FADE_IN_DEFAULT,
            XfDirection::Out => XfRange::FADE_OUT_DEFAULT,
        }
    }
}

/// 一段交叉淡化区间（闭区间，端点是 7-bit 的 MIDI 值 0..=127）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XfRange {
    /// 下界（含）。淡入在这里增益 0，淡出在这里增益 1。
    pub low: u8,
    /// 上界（含）。淡入在这里增益 1，淡出在这里增益 0。
    pub high: u8,
}

impl XfRange {
    /// `xfin_*` 一族的缺省区间：下界 0、上界 0（两个端点的规范 Default 都是 0）。
    pub const FADE_IN_DEFAULT: Self = Self { low: 0, high: 0 };

    /// `xfout_*` 一族的缺省区间：下界 127、上界 127
    pub const FADE_OUT_DEFAULT: Self = Self {
        low: 127,
        high: 127,
    };

    /// 该区间是否**生效**（长度为正）。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.high > self.low
    }

    /// 归一化位置 `t`：`value <= low` ⇒ 0.0，`value >= high` ⇒ 1.0，其间线性。
    fn position(&self, value: u8) -> f32 {
        if value <= self.low {
            return 0.0;
        }
        if value >= self.high {
            return 1.0;
        }
        f32::from(value - self.low) / f32::from(self.high - self.low)
    }
}

/// 淡入增益（`xfin_*`）：`value <= low` ⇒ 0.0，`value >= high` ⇒ 1.0，其间按 `curve`。
#[must_use]
pub fn fade_in(range: XfRange, value: u8, curve: XfCurve) -> f32 {
    if !range.is_active() {
        return 1.0;
    }
    curve.fade_in_at(range.position(value))
}

/// 淡出增益（`xfout_*`）：`value <= low` ⇒ 1.0，`value >= high` ⇒ 0.0，其间按 `curve`。
#[must_use]
pub fn fade_out(range: XfRange, value: u8, curve: XfCurve) -> f32 {
    if !range.is_active() {
        return 1.0;
    }
    curve.fade_out_at(range.position(value))
}

/// 一段落在某个 region 上的交叉淡化：驱动量 + 方向 + 区间 + 曲线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crossfade {
    /// 驱动量。
    pub axis: XfAxis,
    /// 方向。
    pub direction: XfDirection,
    /// 区间（端点已按方向的规范 Default 补齐）。
    pub range: XfRange,
    /// 曲线（`xf_keycurve` / `xf_velcurve` / `xf_cccurve`，缺省
    pub curve: XfCurve,
}

impl Crossfade {
    /// 构造一段交叉淡化。
    #[must_use]
    pub fn new(axis: XfAxis, direction: XfDirection, range: XfRange, curve: XfCurve) -> Self {
        Self {
            axis,
            direction,
            range,
            curve,
        }
    }

    /// 该段在 `value` 处的增益（0.0 = 静音，1.0 = 满幅）。
    #[must_use]
    pub fn gain_at(&self, value: u8) -> f32 {
        match self.direction {
            XfDirection::In => fade_in(self.range, value, self.curve),
            XfDirection::Out => fade_out(self.range, value, self.curve),
        }
    }
}
