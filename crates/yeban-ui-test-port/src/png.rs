//! 零依赖 PNG 编码器（只用 **stored deflate**）—— `[UI-MCP-003]` Golden 图的落盘格式。

use crate::image::{ImageError, Rgb8Image};

/// PNG 文件签名（8 字节）。
pub const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// 仓库对单文件的硬上限（`AGENTS.md` §2 红线 9 与守卫 G06 都是 10 MB）。
pub const REPO_MAX_FILE_BYTES: usize = 10 * 1024 * 1024;

/// 编码错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PngError {
    /// 图像构造阶段就失败（例如空缓冲长度不符）。
    Image(ImageError),
    /// 编码结果超过调用方给的上限 —— 拒绝静默产出可能触发 G06 的文件。
    TooLarge {
        /// 编码后字节数。
        encoded: usize,
        /// 调用方允许的上限。
        limit: usize,
    },
}

impl core::fmt::Display for PngError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Image(err) => write!(f, "PNG 编码输入非法: {err}"),
            Self::TooLarge { encoded, limit } => write!(
                f,
                "PNG 编码结果 {encoded} 字节超过上限 {limit} 字节 —— stored deflate 不做压缩, \
                 大尺寸 Golden 请改用有压缩器的产出路径 (AGENTS.md §2 红线 9 / 守卫 G06)"
            ),
        }
    }
}

impl core::error::Error for PngError {}

impl From<ImageError> for PngError {
    fn from(value: ImageError) -> Self {
        Self::Image(value)
    }
}

const CRC32_POLY: u32 = 0xEDB8_8320;

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if (crc & 1) == 1 {
                (crc >> 1) ^ CRC32_POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static CRC32_TABLE: [u32; 256] = build_crc32_table();

#[inline]
fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc = (crc >> 8) ^ CRC32_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize];
    }
    crc
}

/// CRC-32（IEEE 802.3 / CRC-32/ISO-HDLC，反射多项式 `0xEDB88320`，256 项查表）。
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFFu32, bytes)
}

/// Adler-32（RFC 1950，每 5,552 字节批量取模一次）。
#[must_use]
pub fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    const NMAX: usize = 5_552;
    let mut a = 1u32;
    let mut b = 0u32;
    for chunk in bytes.chunks(NMAX) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

/// 把 RGB8 图像编码为 PNG（stored deflate，无压缩）。
#[must_use]
pub fn encode_rgb8(image: &Rgb8Image) -> Vec<u8> {
    let raw = filtered_scanlines(image);
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 65_535 * 5 + 128);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&image.width().to_be_bytes());
    ihdr.extend_from_slice(&image.height().to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(2); // color type: truecolor (RGB)
    ihdr.push(0); // compression method: deflate
    ihdr.push(0); // filter method: adaptive (但我们只用 filter 0)
    ihdr.push(0); // interlace: none
    write_chunk(&mut out, b"IHDR", &ihdr);

    write_chunk(&mut out, b"IDAT", &zlib_stored(&raw));
    write_chunk(&mut out, b"IEND", &[]);
    out
}

/// 编码并施加体积上限。超过 `limit` 时返回 [`PngError::TooLarge`]，不产出文件。
pub fn encode_rgb8_limited(image: &Rgb8Image, limit: usize) -> Result<Vec<u8>, PngError> {
    let encoded = encode_rgb8(image);
    if encoded.len() > limit {
        return Err(PngError::TooLarge {
            encoded: encoded.len(),
            limit,
        });
    }
    Ok(encoded)
}

/// 编码后的**精确**字节数（不真正编码），供调用方在截图前就决定要不要落盘。
#[must_use]
pub fn encoded_len(image: &Rgb8Image) -> usize {
    let raw = filtered_len(image);
    raw + raw.div_ceil(65_535) * 5 + 63
}

/// 加了 filter byte 之后的原始数据长度。
fn filtered_len(image: &Rgb8Image) -> usize {
    (image.stride() + 1) * image.height() as usize
}

/// 逐行加 filter byte 0（None）后的原始数据。
fn filtered_scanlines(image: &Rgb8Image) -> Vec<u8> {
    let stride = image.stride();
    let height = image.height() as usize;
    let mut raw = Vec::with_capacity(stride * height + height);
    for line in image.pixels().chunks_exact(stride) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    raw
}

/// 把原始数据包成 zlib 流（CMF/FLG + stored deflate 块 + Adler-32）。
fn zlib_stored(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 65_535 * 5 + 6);
    out.push(0x78);
    out.push(0x01);

    let mut chunks = raw.chunks(65_535).peekable();
    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    }
    while let Some(chunk) = chunks.next() {
        let final_block = chunks.peek().is_none();
        out.push(if final_block { 0x01 } else { 0x00 });
        let len = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// 写一个 PNG 块：长度(BE) + 类型 + 数据 + CRC32(类型+数据)，零整块拷贝。
fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    crc = crc32_update(crc, kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}
