//! 十六进制色标的**唯一**解析口径：MCP 写入侧校验与界面显示侧回退共用。

/// 一个已经解析成功（或已回退）的 RGB 色标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor {
    /// 红通道。
    pub red: u8,
    /// 绿通道。
    pub green: u8,
    /// 蓝通道。
    pub blue: u8,
}

impl RgbColor {
    /// 构造一个不透明色。
    #[must_use]
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    /// 规范化的 `#RRGGBB` 文本（大写十六进制）—— 进判据、进控件树标签、进 `.slint`。
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }
}

/// 解析十六进制色标：可选 `#` + 3/6 位十六进制，其余一律 `None`。
#[must_use]
pub fn parse_hex_color(raw: &str) -> Option<RgbColor> {
    let digits = raw.strip_prefix('#').unwrap_or(raw);
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let nibble = |byte: u8| -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => byte - b'A' + 10,
        }
    };
    let bytes = digits.as_bytes();
    match bytes.len() {
        3 => {
            let value = |index: usize| -> u8 {
                let high = nibble(bytes[index]);
                high * 16 + high
            };
            Some(RgbColor::new(value(0), value(1), value(2)))
        }
        6 => {
            let pair = |index: usize| -> u8 {
                nibble(bytes[index * 2]) * 16 + nibble(bytes[index * 2 + 1])
            };
            Some(RgbColor::new(pair(0), pair(1), pair(2)))
        }
        _ => None,
    }
}
