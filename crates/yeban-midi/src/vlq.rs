//! MIDI 可变长度量 (VLQ) 的**零依赖参考编解码器** [ARCH-FMT-001 §5.5]。

/// VLQ 能表示的最大值 (28 位, 4 字节)。
pub const VLQ_MAX: u32 = 0x0FFF_FFFF;

/// VLQ 编码的最大字节数。
pub const VLQ_MAX_BYTES: usize = 4;

/// 编码失败的**错误码**：调用方给了一个 VLQ 无法表示的 28 位以上数值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VlqOverflow {
    /// 调用方试图编码的越界值。
    pub value: u32,
}

impl core::fmt::Display for VlqOverflow {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "VLQ 只能表示 28 位 (<= 0x0FFF_FFFF), 收到 {:#010X}",
            self.value
        )
    }
}

impl std::error::Error for VlqOverflow {}

/// 把 `value` 以 VLQ 追加到 `out`。
pub fn write_into(value: u32, out: &mut Vec<u8>) -> Result<(), VlqOverflow> {
    if value > VLQ_MAX {
        return Err(VlqOverflow { value });
    }
    let mut groups = 1;
    while (value >> (7 * groups)) != 0 {
        groups += 1;
    }
    for index in (0..groups).rev() {
        let mut byte = ((value >> (7 * index)) & 0x7F) as u8;
        if index != 0 {
            byte |= 0x80;
        }
        out.push(byte);
    }
    Ok(())
}

/// 把 `value` 编码为 VLQ 并返回新分配的最短字节序列。
pub fn encode(value: u32) -> Result<Vec<u8>, VlqOverflow> {
    let mut out = Vec::with_capacity(VLQ_MAX_BYTES);
    write_into(value, &mut out)?;
    Ok(out)
}

/// 从 `bytes[*pos..]` 解码一个 VLQ, 并把 `*pos` 推进到下一个字节。
#[must_use]
pub fn decode(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let mut value: u32 = 0;
    for _ in 0..VLQ_MAX_BYTES {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        value = (value << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}
