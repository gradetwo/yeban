//! SFZ v2 的 `<control>set_ccN`：乐器**加载时**的 MIDI CC 初始值。

use crate::error::SfzError;

/// `set_ccN` 的 `N` 上界。
pub const MAX_CC_DEFAULT_INDEX: u16 = crate::label::MAX_CC_LABEL_INDEX;

/// `set_ccN` 取值的上界（规范表格 Range = `0 to 127`）。
pub const MAX_CC_DEFAULT_VALUE: u8 = 127;

/// 识别 `set_ccN`，返回 `N` 的**原始数字串**。
#[must_use]
pub fn parse_set_cc_name(name: &str) -> Option<&str> {
    let digits = name.strip_prefix("set_cc")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(digits)
}

/// 一个 `<control>` opcode 的解析结果（见 [`set_cc_declaration`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetCcOutcome {
    /// 名字不是 `set_ccN` ⇒ 与其它未知 opcode 同口径地忽略。
    NotThisOpcode,
    /// 命中：CC `cc` 的初始值是 `initial`。
    Value {
        /// MIDI CC 编号。
        cc: u16,
        /// 规范表格 Range = `0 to 127` 的初始值。
        initial: u8,
    },
    /// 名字像 `set_ccN`、**下标**也合法，但取值无法按数值解读（字母、未展开的
    UnrepresentableValue,
}

/// 把一个 `<control>` 段里的 opcode 解析成 `set_ccN` 声明。
pub(crate) fn set_cc_declaration(
    name: &str,
    value: &str,
    line: usize,
) -> Result<SetCcOutcome, SfzError> {
    let Some(digits) = parse_set_cc_name(name) else {
        return Ok(SetCcOutcome::NotThisOpcode);
    };
    let cc = match digits.parse::<u16>() {
        Ok(cc) => cc,
        Err(_) => {
            return Err(SfzError::IntegerOutOfRange {
                line,
                opcode: name.to_string(),
                value: digits.parse::<i64>().unwrap_or(i64::MAX),
                min: 0,
                max: i64::from(MAX_CC_DEFAULT_INDEX),
            });
        }
    };
    let Some(parsed) = crate::parser::parse_int(value) else {
        let decimal = value
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && (0.0..=f32::from(MAX_CC_DEFAULT_VALUE)).contains(v));
        let Some(v) = decimal else {
            return Ok(SetCcOutcome::UnrepresentableValue);
        };
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let initial = v.round() as u8;
        return Ok(SetCcOutcome::Value { cc, initial });
    };
    if !(0..=i64::from(MAX_CC_DEFAULT_VALUE)).contains(&parsed) {
        return Err(SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: parsed,
            min: 0,
            max: i64::from(MAX_CC_DEFAULT_VALUE),
        });
    }
    Ok(SetCcOutcome::Value {
        cc,
        initial: parsed as u8,
    })
}

/// `set_hdccN`（ARIA 浮点 CC 初值）的名字解析：`set_hdccN` 本体与已废弃别名
#[must_use]
pub fn parse_set_hdcc_name(name: &str) -> Option<&str> {
    let digits = name
        .strip_prefix("set_hdcc")
        .or_else(|| name.strip_prefix("set_realcc"))?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(digits)
}

/// 一个 `<control>` opcode 解析成 `set_hdccN` 声明的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SetHdccOutcome {
    /// 名字不是 `set_hdccN` / `set_realccN`。
    NotThisOpcode,
    /// 命中：CC `cc` 的初值是 `initial`（已按 `round(v × 127)` 换算到 7 位域）。
    Value { cc: u16, initial: u8 },
    /// 取值不是 `0..=1` 的浮点数（含非有限值）⇒ 丢弃该条声明 + 告警，不中断解析
    UnrepresentableValue,
}

/// 把一个 `<control>` opcode 解析成 `set_hdccN` / `set_realccN` 声明。
pub(crate) fn set_hdcc_declaration(
    name: &str,
    value: &str,
    line: usize,
) -> Result<SetHdccOutcome, SfzError> {
    let Some(digits) = parse_set_hdcc_name(name) else {
        return Ok(SetHdccOutcome::NotThisOpcode);
    };
    let cc = match digits.parse::<u16>() {
        Ok(cc) => cc,
        Err(_) => {
            return Err(SfzError::IntegerOutOfRange {
                line,
                opcode: name.to_string(),
                value: digits.parse::<i64>().unwrap_or(i64::MAX),
                min: 0,
                max: i64::from(MAX_CC_DEFAULT_INDEX),
            });
        }
    };
    let parsed = value.trim().parse::<f32>().ok();
    let Some(v) = parsed.filter(|v| v.is_finite() && (0.0..=1.0).contains(v)) else {
        return Ok(SetHdccOutcome::UnrepresentableValue);
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let initial = (v * f32::from(MAX_CC_DEFAULT_VALUE)).round() as u8;
    Ok(SetHdccOutcome::Value { cc, initial })
}
