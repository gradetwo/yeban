//! SFZ `<effect>` 头：效果器总线声明（**定义段**）。

use std::borrow::Cow;

/// `bus` 的选项里 `aux` 总线的最大编号（规范选项表：`aux1` 到 `aux8`）。
pub const MAX_AUX_BUS: u8 = 8;

/// `bus` 的选项里 `fx` 总线的最大编号（规范选项表：`fx1` 到 `fx4`）。
pub const MAX_FX_BUS: u8 = 4;

/// `dsp_order` 的规范上界（规范范围 `0 to 14`）。
pub const MAX_DSP_ORDER: u8 = 14;

/// `<effect>` 段里发送量 opcode 的条数：`effect1` / `effect2` / `effect3` / `effect4`。
pub const SEND_COUNT: usize = 4;
/// `param1`..`param4` 的参数槽数。
const PARAM_COUNT: usize = 4;

/// `<effect>` 的 `bus` opcode：这条 `<effect>` 把信号送往哪条总线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectBus {
    /// `main`（缺省）：主输出。
    Main,
    /// `aux1`..=`aux8`：辅助发送总线。
    Aux(u8),
    /// `fx1`..=`fx4`：SFZ v1 的 `effect1` / `effect2` 总线在 v2 里的编号形式。
    Fx(u8),
    /// `midi`（ARIA 扩展）：MIDI 预处理器，等价于 ARIA 的 `<midi>` 段头
    Midi,
}

impl EffectBus {
    /// 规范选项表里**列名**是否包含该取值（大小写不敏感）。
    #[must_use]
    pub fn is_option(text: &str) -> bool {
        let needle = text.trim();
        needle.eq_ignore_ascii_case("main")
            || needle.eq_ignore_ascii_case("midi")
            || numbered(needle, "aux").is_some_and(|number| (1..=MAX_AUX_BUS).contains(&number))
            || numbered(needle, "fx").is_some_and(|number| (1..=MAX_FX_BUS).contains(&number))
    }

    /// 把 `bus` 的取值解析成总线。大小写不敏感（与 [`crate::OpcodeValue::as_option`] 同口径）。
    #[must_use]
    pub fn from_value(text: &str) -> Self {
        let needle = text.trim();
        if needle.eq_ignore_ascii_case("main") {
            return Self::Main;
        }
        if needle.eq_ignore_ascii_case("midi") {
            return Self::Midi;
        }
        if let Some(number) = numbered(needle, "aux")
            && (1..=MAX_AUX_BUS).contains(&number)
        {
            return Self::Aux(number);
        }
        if let Some(number) = numbered(needle, "fx")
            && (1..=MAX_FX_BUS).contains(&number)
        {
            return Self::Fx(number);
        }
        Self::Main
    }

    /// 总线编号：`Aux(n)` / `Fx(n)` 返回 `Some(n)`；`Main` / `Midi` 没有编号 ⇒ `None`。
    #[must_use]
    pub fn index(self) -> Option<u8> {
        match self {
            Self::Aux(number) | Self::Fx(number) => Some(number),
            Self::Main | Self::Midi => None,
        }
    }
}

/// 把 `auxN` / `fxN` 里的 `N` 解析成数字；前缀大小写不敏感，`N` 只允许 ASCII 十进制数字。
fn numbered(text: &str, prefix: &str) -> Option<u8> {
    let head = text.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let digits = text.get(prefix.len()..)?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u8>().ok()
}

/// 一条 `<effect>` 段头定义的效果器总线声明。
#[derive(Debug, Clone, PartialEq)]
pub struct Effect<'a> {
    bus: EffectBus,
    bus_raw: Option<Cow<'a, str>>,
    type_name: Option<Cow<'a, str>>,
    param_offset: Option<i64>,
    dsp_order: Option<u8>,
    /// `param1`..`param4` 的显式初值（下标 0..3，规范外的弧数值不钳位）。
    params: [Option<f32>; PARAM_COUNT],
    sends: [f32; SEND_COUNT],
}

impl<'a> Effect<'a> {
    /// 转为 `'static` 所有权形式，供引擎层缓存已解析的 `Instrument<'static>` 免重复词法/语法解析。
    #[must_use]
    pub fn into_owned(self) -> Effect<'static> {
        Effect {
            bus: self.bus,
            bus_raw: self.bus_raw.map(|v| Cow::Owned(v.into_owned())),
            type_name: self.type_name.map(|v| Cow::Owned(v.into_owned())),
            param_offset: self.param_offset,
            dsp_order: self.dsp_order,
            params: self.params,
            sends: self.sends,
        }
    }

    /// 这条 `<effect>` 的目标总线（缺省 [`EffectBus::Main`]）。
    #[must_use]
    pub fn bus(&self) -> EffectBus {
        self.bus
    }

    /// `bus=` 的**原始**取值（未认识的写法原样保留，供告警如实点名）。
    #[must_use]
    pub fn bus_raw(&self) -> Option<&str> {
        self.bus_raw.as_deref()
    }

    /// `type` 的原始取值（去引号、去首尾空白、已做宏替换）；未给出为 `None`。
    #[must_use]
    pub fn type_name(&self) -> Option<&str> {
        self.type_name.as_deref()
    }

    /// ARIA 的 `param_offset`：给内置 / 厂商效果器的参数编号加一个偏移量；未给出为 `None`。
    #[must_use]
    pub fn param_offset(&self) -> Option<i64> {
        self.param_offset
    }

    /// 第 `number` 个效果器参数（`param1`..`param4`，`number` 取 1..=4）；
    #[must_use]
    pub fn param(&self, number: u8) -> Option<f32> {
        usize::from(number)
            .checked_sub(1)
            .and_then(|i| self.params.get(i).copied().flatten())
    }

    /// `dsp_order`：Rapture DSP 块的信号流类型（规范范围 `0` 到 `14`）；未给出为 `None`。
    #[must_use]
    pub fn dsp_order(&self) -> Option<u8> {
        self.dsp_order
    }

    /// `effect1`..=`effect4` 的取值（规范缺省 `0`，单位 `%`），按编号顺序。
    #[must_use]
    pub fn sends(&self) -> &[f32; SEND_COUNT] {
        &self.sends
    }

    /// 第 `index` 个发送量（`0` 是 `effect1`，`3` 是 `effect4`）；越界返回 `None`。
    #[must_use]
    pub fn send(&self, index: usize) -> Option<f32> {
        self.sends.get(index).copied()
    }
}

/// `<effect>` 段的构造器（解析器内部使用）：逐 opcode 累积，段结束时归约成 [`Effect`]。
#[derive(Debug, Clone)]
pub(crate) struct EffectBuilder<'a> {
    bus: Option<EffectBus>,
    bus_raw: Option<Cow<'a, str>>,
    type_name: Option<Cow<'a, str>>,
    param_offset: Option<i64>,
    dsp_order: Option<u8>,
    params: [Option<f32>; PARAM_COUNT],
    sends: [Option<f32>; SEND_COUNT],
}

impl<'a> EffectBuilder<'a> {
    /// 空的段构造器（`<effect>` 段头出现时调用）。
    pub(crate) fn new() -> Self {
        Self {
            bus: None,
            bus_raw: None,
            type_name: None,
            param_offset: None,
            dsp_order: None,
            params: [None; PARAM_COUNT],
            sends: [None; SEND_COUNT],
        }
    }

    /// 记录 `bus`（规范缺省 `main`；未知取值归约成 `main`）。
    pub(crate) fn set_bus(&mut self, value: &str) {
        self.bus = Some(EffectBus::from_value(value));
        self.bus_raw = Some(Cow::Owned(value.to_string()));
    }

    /// 记录 `type`（原样，不解释）。
    pub(crate) fn set_type(&mut self, value: Cow<'a, str>) {
        self.type_name = Some(value);
    }

    /// 记录 `param_offset`。
    pub(crate) fn set_param_offset(&mut self, value: i64) {
        self.param_offset = Some(value);
    }

    /// 记录 `dsp_order`（范围检查在解析器里做）。
    pub(crate) fn set_dsp_order(&mut self, value: u8) {
        self.dsp_order = Some(value);
    }

    /// 记录 `paramN`（`number` 取 1..=4，越界忽略：调用方只喂 1..=4）。
    pub(crate) fn set_param(&mut self, number: u8, value: f32) {
        if let Some(slot) = usize::from(number)
            .checked_sub(1)
            .and_then(|index| self.params.get_mut(index))
        {
            *slot = Some(value);
        }
    }

    /// 记录第 `index` 个发送量（`index >= SEND_COUNT` 时忽略：调用方只喂 1..=4）。
    pub(crate) fn set_send(&mut self, index: usize, value: f32) {
        if let Some(slot) = self.sends.get_mut(index) {
            *slot = Some(value);
        }
    }

    /// 这一段是否登记到了任何规范 opcode。
    pub(crate) fn has_data(&self) -> bool {
        self.bus.is_some()
            || self.bus_raw.is_some()
            || self.type_name.is_some()
            || self.param_offset.is_some()
            || self.dsp_order.is_some()
            || self.params.iter().any(Option::is_some)
            || self.sends.iter().any(Option::is_some)
    }

    /// 归约成 [`Effect`]，补上规范缺省（`bus=main`、`effect1..4=0`）。
    pub(crate) fn build(self) -> Effect<'a> {
        Effect {
            bus: self.bus.unwrap_or(EffectBus::Main),
            bus_raw: self.bus_raw,
            type_name: self.type_name,
            param_offset: self.param_offset,
            dsp_order: self.dsp_order,
            params: self.params,
            sends: self.sends.map(|slot| slot.unwrap_or(0.0)),
        }
    }
}
