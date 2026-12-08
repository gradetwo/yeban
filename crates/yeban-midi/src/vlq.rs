//! MIDI 可变长度量 (VLQ) 的**零依赖参考编解码器** [ARCH-FMT-001 §5.5]。
//!
//! 为什么单独一个模块: SMF 的 `MTrk` 事件都用 VLQ 编码 delta-time 与 meta 长度
//! (Standard MIDI File 1.0, "Variable-Length Quantity")。夜半的导出走 `midly`,
//! 但**本模块是独立实现**——它存在的唯一理由是充当"独立解码器"去逐字节核验
//! `midly` 写出来的字节, 而不是复述 `midly` 自己的逻辑。两个独立实现互相钉住,
//! 这是唯一能发现"库的编码与规范不符"的办法。
//!
//! 本模块**不依赖任何第三方 crate**, 因此可以用
//! `rustc --edition 2024 --test src/vlq.rs` 单独编译执行 (见
//! `docs/ledger/render-master-notes.md` §5 的本机验证记录)。
//!
//! ## VLQ 规则 (Standard MIDI File 1.0 §"Variable-Length Quantity")
//!
//! - 大端序、7 位一组, 最高位 (bit 7) 是"后面还有字节"标志;
//! - 最后一个字节 bit 7 = 0;
//! - 因此 4 字节 VLQ 的最大值是 `0x0FFF_FFFF` (28 位)。
//!   `0x0FFF_FFFF` 的编码恰好是 `FF FF FF 7F` —— 这是本模块与 `midi.rs` 的边界判据。

/// VLQ 能表示的最大值 (28 位, 4 字节)。
///
/// 规范把 delta-time 与 meta 长度都限制在这个上界; `midly` 用 `u28` 表达同一约束。
pub const VLQ_MAX: u32 = 0x0FFF_FFFF;

/// VLQ 编码的最大字节数。
pub const VLQ_MAX_BYTES: usize = 4;

/// 编码失败的**错误码**：调用方给了一个 VLQ 无法表示的 28 位以上数值。
///
/// 这个错误类型留在本模块里（而不是 `midi::MidiError`），因为 `vlq.rs` 是
/// **零依赖**模块，必须能被 `rustc --test` 单独编译；`midi.rs` 可以在需要时
/// 把它翻译成自己的错误枚举。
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
///
/// # Errors
///
/// `value > VLQ_MAX` 时返回 [`VlqOverflow`]，并且**不向 `out` 追加任何字节**：
/// 上界是规范硬约束，不是可恢复错误；半截写入会让导出文件与源工程不一致。
pub fn write_into(value: u32, out: &mut Vec<u8>) -> Result<(), VlqOverflow> {
    if value > VLQ_MAX {
        return Err(VlqOverflow { value });
    }
    // 从最高有效 7 位组开始输出。先算出组数, 再逐组写, 避免分配临时数组。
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
///
/// # Errors
///
/// `value > VLQ_MAX` 时返回 [`VlqOverflow`]（委托给 [`write_into`]），不 panic。
pub fn encode(value: u32) -> Result<Vec<u8>, VlqOverflow> {
    let mut out = Vec::with_capacity(VLQ_MAX_BYTES);
    write_into(value, &mut out)?;
    Ok(out)
}

/// 从 `bytes[*pos..]` 解码一个 VLQ, 并把 `*pos` 推进到下一个字节。
///
/// 返回 `None` 表示: 字节耗尽、或 4 字节之内仍未见结束标志 (即数值超出 28 位)。
/// 后者是**拒绝**, 不是回绕 —— 恶意/损坏的文件不得被解析成一个"看起来合法"的大数。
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
