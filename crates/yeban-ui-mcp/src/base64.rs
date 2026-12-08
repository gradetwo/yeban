//! 零依赖 Base64（RFC 4648 §4，标准字母表 + `=` 填充）。

/// 标准字母表（RFC 4648 §4）。
pub const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 填充字符。
pub const PADDING: u8 = b'=';

/// 编码错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Base64Error {
    /// 长度不是 4 的倍数（含填充在内）。
    #[error("base64 长度必须是 4 的倍数, 实际 {actual}")]
    BadLength {
        /// 实际长度。
        actual: usize,
    },
    /// 出现标准字母表以外的字符。
    #[error("base64 第 {index} 个字节 `{byte}` 不在标准字母表里")]
    BadCharacter {
        /// 字节下标。
        index: usize,
        /// 出错的字节（以可打印形式给出）。
        byte: char,
    },
    /// `=` 填充的位置非法（只允许出现在末尾，且最多两个）。
    #[error("base64 填充位置非法 (下标 {index})")]
    BadPadding {
        /// 出错的字节下标。
        index: usize,
    },
}

/// 标准字母表的反查表：`None` 表示非法字节。
const fn reverse_table() -> [Option<u8>; 256] {
    let mut table = [None; 256];
    let mut index = 0_usize;
    while index < 64 {
        table[ALPHABET[index] as usize] = Some(index as u8);
        index += 1;
    }
    table
}

/// 反查表（编译期算好）。
static REVERSE: [Option<u8>; 256] = reverse_table();

/// 编码：标准字母表 + `=` 填充（与 `base64::engine::general_purpose::STANDARD` 同口径）。
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map_or(0, u32::from);
        let b2 = chunk.get(2).copied().map_or(0, u32::from);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        let indices = [
            (triple >> 18) & 0x3f,
            (triple >> 12) & 0x3f,
            (triple >> 6) & 0x3f,
            triple & 0x3f,
        ];
        for (position, index) in indices.iter().enumerate() {
            if position > chunk.len() {
                out.push(char::from(PADDING));
            } else {
                out.push(char::from(ALPHABET[*index as usize]));
            }
        }
    }
    out
}

/// 严格解码。
pub fn decode(text: &str) -> Result<Vec<u8>, Base64Error> {
    let raw = text.as_bytes();
    if !raw.len().is_multiple_of(4) {
        return Err(Base64Error::BadLength { actual: raw.len() });
    }
    let mut out = Vec::with_capacity(raw.len() / 4 * 3);
    let mut padding_seen = false;
    for (chunk_index, chunk) in raw.chunks(4).enumerate() {
        let mut values = [0_u8; 4];
        let mut padding = 0_usize;
        for (offset, byte) in chunk.iter().enumerate() {
            let index = chunk_index * 4 + offset;
            if *byte == PADDING {
                padding += 1;
                padding_seen = true;
                if offset < 2 || chunk_index * 4 + 4 != raw.len() {
                    return Err(Base64Error::BadPadding { index });
                }
                continue;
            }
            if padding_seen {
                return Err(Base64Error::BadPadding { index });
            }
            values[offset] = REVERSE[*byte as usize].ok_or(Base64Error::BadCharacter {
                index,
                byte: char::from(*byte),
            })?;
        }
        if padding > 2 {
            return Err(Base64Error::BadPadding {
                index: chunk_index * 4,
            });
        }
        let triple = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.push((triple >> 16) as u8);
        if padding < 2 {
            out.push((triple >> 8) as u8);
        }
        if padding < 1 {
            out.push(triple as u8);
        }
    }
    Ok(out)
}
