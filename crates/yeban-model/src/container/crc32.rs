//! CRC-32 (IEEE 802.3 / PKZIP) 的手写实现 —— 零第三方依赖、无 `unsafe`。

/// 反射多项式：`0x04C11DB7` 的位反转形式。
const POLY: u32 = 0xEDB8_8320;

/// 编译期生成 256 项查表。
const fn build_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ POLY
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

/// CRC-32 查表（编译期常量）。
static TABLE: [u32; 256] = build_table();

/// 生成 slice-by-8 的第 `n` 张辅助表：`TABLEn[i]` 是把字节 `i`
const fn build_table_n(n: usize) -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = TABLE[i];
        let mut step = 0;
        while step < n {
            crc = (crc >> 8) ^ TABLE[(crc & 0xFF) as usize];
            step += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

static TABLE1: [u32; 256] = build_table_n(1);
static TABLE2: [u32; 256] = build_table_n(2);
static TABLE3: [u32; 256] = build_table_n(3);
static TABLE4: [u32; 256] = build_table_n(4);
static TABLE5: [u32; 256] = build_table_n(5);
static TABLE6: [u32; 256] = build_table_n(6);
static TABLE7: [u32; 256] = build_table_n(7);

/// 增量更新 CRC-32 内部状态（`crc` 初始值须为 `0xFFFF_FFFF`，结束时与 `0xFFFF_FFFF` 异或）。
pub(crate) fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    #[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let lo = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let hi = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        crc ^= lo;
        crc = TABLE7[(crc & 0xFF) as usize]
            ^ TABLE6[((crc >> 8) & 0xFF) as usize]
            ^ TABLE5[((crc >> 16) & 0xFF) as usize]
            ^ TABLE4[((crc >> 24) & 0xFF) as usize]
            ^ TABLE3[(hi & 0xFF) as usize]
            ^ TABLE2[((hi >> 8) & 0xFF) as usize]
            ^ TABLE1[((hi >> 16) & 0xFF) as usize]
            ^ TABLE[((hi >> 24) & 0xFF) as usize];
    }
    for &byte in chunks.remainder() {
        let index = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ TABLE[index];
    }
    crc
}

/// 计算 `bytes` 的 CRC-32/ISO-HDLC 摘要。
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    crc32_update(0xFFFF_FFFFu32, bytes) ^ 0xFFFF_FFFFu32
}
