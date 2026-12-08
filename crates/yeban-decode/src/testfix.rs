//! 测试夹具构造器：**用代码生成最小 WAV / FLAC 字节**，仓库里不放任何真实音频文件。

#![allow(dead_code)]

/// WAV 采样格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavFormat {
    /// 整数 PCM（8-bit 无符号，16/24/32-bit 小端二进制补码）。
    Integer,
    /// IEEE 754 单精度浮点。
    Float,
}

/// WAV 夹具参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavSpec {
    /// 声道数。
    pub channels: u16,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 每个样本的位数 (8/16/24/32)。
    pub bits: u16,
    /// 整数还是浮点。
    pub format: WavFormat,
}

impl WavSpec {
    /// 每帧字节数（`block_align`）。
    #[must_use]
    pub fn block_align(&self) -> u16 {
        self.channels * (self.bits / 8)
    }

    /// 每秒字节数（`byte_rate`）。
    #[must_use]
    pub fn byte_rate(&self) -> u32 {
        self.sample_rate * u32::from(self.block_align())
    }
}

/// 把小端字节序的原始 PCM 数据装进一个标准 44 字节头的 RIFF/WAVE 文件。
#[must_use]
pub fn wav_with_declared_len(spec: &WavSpec, data: &[u8], declared_data_len: u32) -> Vec<u8> {
    let format_tag: u16 = match spec.format {
        WavFormat::Integer => 1, // WAVE_FORMAT_PCM
        WavFormat::Float => 3,   // WAVE_FORMAT_IEEE_FLOAT
    };
    let pad = usize::from((declared_data_len % 2) as u8);
    let mut out = Vec::with_capacity(44 + data.len() + pad);
    out.extend_from_slice(b"RIFF");
    let riff_len = (4u64 + 8 + 16 + 8 + u64::from(declared_data_len) + pad as u64)
        .min(u64::from(u32::MAX)) as u32;
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&format_tag.to_le_bytes());
    out.extend_from_slice(&spec.channels.to_le_bytes());
    out.extend_from_slice(&spec.sample_rate.to_le_bytes());
    out.extend_from_slice(&spec.byte_rate().to_le_bytes());
    out.extend_from_slice(&spec.block_align().to_le_bytes());
    out.extend_from_slice(&spec.bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&declared_data_len.to_le_bytes());
    out.extend_from_slice(data);
    out.resize(out.len() + pad, 0);
    out
}

/// 标准 RIFF/WAVE 文件（声明长度与真实长度一致）。
#[must_use]
pub fn wav(spec: &WavSpec, data: &[u8]) -> Vec<u8> {
    let len = u32::try_from(data.len()).expect("fixture data fits in u32");
    wav_with_declared_len(spec, data, len)
}

/// 在 `fmt ` **之前**插入任意个未知块，再写标准的 `fmt ` + `data`。
#[must_use]
pub fn wav_with_chunks_before_fmt(
    spec: &WavSpec,
    junk: &[([u8; 4], &[u8])],
    data: &[u8],
) -> Vec<u8> {
    let format_tag: u16 = match spec.format {
        WavFormat::Integer => 1, // WAVE_FORMAT_PCM
        WavFormat::Float => 3,   // WAVE_FORMAT_IEEE_FLOAT
    };
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&0u32.to_le_bytes()); // 占位，最后回填真实长度
    out.extend_from_slice(b"WAVE");
    for (tag, body) in junk {
        out.extend_from_slice(tag);
        out.extend_from_slice(
            &u32::try_from(body.len())
                .expect("junk body fits u32")
                .to_le_bytes(),
        );
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
    }
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&format_tag.to_le_bytes());
    out.extend_from_slice(&spec.channels.to_le_bytes());
    out.extend_from_slice(&spec.sample_rate.to_le_bytes());
    out.extend_from_slice(&spec.byte_rate().to_le_bytes());
    out.extend_from_slice(&spec.block_align().to_le_bytes());
    out.extend_from_slice(&spec.bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(
        &u32::try_from(data.len())
            .expect("fixture data fits u32")
            .to_le_bytes(),
    );
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    let riff_len = u32::try_from(out.len() - 8).expect("fixture fits u32");
    out[4..8].copy_from_slice(&riff_len.to_le_bytes());
    out
}

/// `fmt ` 块**块体**在 [`wav_with_chunks_before_fmt`] 产物里的偏移。
#[must_use]
pub fn fmt_body_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let size = usize::try_from(u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]))
        .ok()?;
        if &bytes[offset..offset + 4] == b"fmt " {
            return Some(offset + 8);
        }
        offset = offset
            .checked_add(8)?
            .checked_add(size.checked_add(size & 1)?)?;
    }
    None
}

/// WAV IMA ADPCM（`wFormatTag = 0x0011`）单声道块：最小合法块是 5 字节、3 帧。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavAdpcmImaMonoBlock {
    /// 块首预测值（i16）；解出后第 0 帧就是它（归一化为 `predictor / 32768.0`）。
    pub predictor: i16,
    /// IMA 步进索引（0..=88）；> 88 时上游解码该包失败
    pub step_index: u8,
    /// 2 个 nibble：低 4 位是第 1 帧、高 4 位是第 2 帧（第 0 帧是 `predictor` 本身）。
    pub nibbles: u8,
}

/// 单声道 IMA ADPCM 每块的帧数（`block_align = 5` 时的最小合法值）。
pub const WAV_ADPCM_IMA_MONO_FRAMES_PER_BLOCK: u64 = 3;

/// 单声道 IMA ADPCM 的 `block_align`（字节/块）。
pub const WAV_ADPCM_IMA_MONO_BLOCK_ALIGN: u16 = 5;

/// 生成一个单声道 WAV IMA ADPCM 的 RIFF/WAVE 文件：`fmt `（8 + 20）+ `data`
#[must_use]
pub fn wav_adpcm_ima_mono(sample_rate: u32, blocks: &[WavAdpcmImaMonoBlock]) -> Vec<u8> {
    let mut data = Vec::with_capacity(blocks.len() * usize::from(WAV_ADPCM_IMA_MONO_BLOCK_ALIGN));
    for block in blocks {
        data.extend_from_slice(&block.predictor.to_le_bytes());
        data.push(block.step_index);
        data.push(0); // 保留字节：上游读掉，不参与解码。
        data.push(block.nibbles);
    }
    let byte_rate = sample_rate * u32::from(WAV_ADPCM_IMA_MONO_BLOCK_ALIGN);
    let mut out = Vec::with_capacity(12 + 8 + 20 + 8 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&0u32.to_le_bytes()); // 占位，最后回填真实长度
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&0x0011u16.to_le_bytes()); // WAVE_FORMAT_ADPCM_IMA
    out.extend_from_slice(&1u16.to_le_bytes()); // 单声道
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&WAV_ADPCM_IMA_MONO_BLOCK_ALIGN.to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes()); // bits_per_sample：ADPCM 固定 4
    out.extend_from_slice(&2u16.to_le_bytes()); // cbSize：IMA 必须是 2
    out.extend_from_slice(
        &u16::try_from(WAV_ADPCM_IMA_MONO_FRAMES_PER_BLOCK)
            .expect("frames per block fits u16")
            .to_le_bytes(),
    ); // samples_per_block：上游读掉忽略，照实填
    out.extend_from_slice(b"data");
    out.extend_from_slice(
        &u32::try_from(data.len())
            .expect("fixture data fits u32")
            .to_le_bytes(),
    );
    out.extend_from_slice(&data);
    let riff_len = u32::try_from(out.len() - 8).expect("fixture fits u32");
    out[4..8].copy_from_slice(&riff_len.to_le_bytes());
    out
}

/// `WAVE_FORMAT_EXTENSIBLE`（tag `0xFFFE`）WAV 的参数：40 字节 `fmt ` 块体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavExtensibleSpec {
    /// 声道数（`wFormatTag` 之后的第一个 `u16`）。
    pub channels: u16,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// `wBitsPerSample`。
    pub bits: u16,
    /// `wValidBitsPerSample`。
    pub valid_bits: u16,
    /// `dwChannelMask`。
    pub channel_mask: u32,
    /// `SubFormat` 的 16 字节 GUID（调用方从 `decode` 的常量取，避免两处各写一份）。
    pub sub_format: [u8; 16],
}

/// 生成一个 `WAVE_FORMAT_EXTENSIBLE` 的 RIFF/WAVE 文件：`fmt ` 声明 **40** 字节。
#[must_use]
pub fn wav_extensible(spec: &WavExtensibleSpec, data: &[u8]) -> Vec<u8> {
    wav_extensible_with_junk(spec, &[], data)
}

/// [`wav_extensible`] 的完整版：允许在 `fmt ` **之前**插入任意个未知块。
pub fn wav_extensible_with_junk(
    spec: &WavExtensibleSpec,
    junk: &[([u8; 4], &[u8])],
    data: &[u8],
) -> Vec<u8> {
    let bytes_per_sample = u32::from(spec.bits / 8);
    let block_align =
        u16::try_from(u32::from(spec.channels) * bytes_per_sample).unwrap_or(u16::MAX);
    let byte_rate =
        u32::try_from(u64::from(spec.sample_rate) * u64::from(block_align)).unwrap_or(u32::MAX);
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&0u32.to_le_bytes()); // 占位，最后回填真实长度
    out.extend_from_slice(b"WAVE");
    for (tag, body) in junk {
        out.extend_from_slice(tag);
        out.extend_from_slice(
            &u32::try_from(body.len())
                .expect("junk body fits u32")
                .to_le_bytes(),
        );
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
    }
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&0xFFFEu16.to_le_bytes()); // WAVE_FORMAT_EXTENSIBLE
    out.extend_from_slice(&spec.channels.to_le_bytes());
    out.extend_from_slice(&spec.sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&spec.bits.to_le_bytes());
    out.extend_from_slice(&22u16.to_le_bytes()); // cbSize = sizeof(WAVEFORMATEXTENSIBLE) - 18
    out.extend_from_slice(&spec.valid_bits.to_le_bytes());
    out.extend_from_slice(&spec.channel_mask.to_le_bytes());
    out.extend_from_slice(&spec.sub_format);
    out.extend_from_slice(b"data");
    out.extend_from_slice(
        &u32::try_from(data.len())
            .expect("fixture data fits u32")
            .to_le_bytes(),
    );
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    let riff_len = u32::try_from(out.len() - 8).expect("fixture fits u32");
    out[4..8].copy_from_slice(&riff_len.to_le_bytes());
    out
}

/// 把整数样本编码为 `bits` 位小端字节流（8-bit 为无符号偏移 128 的约定）。
#[must_use]
pub fn encode_int_samples(bits: u16, values: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * usize::from(bits / 8));
    for &v in values {
        match bits {
            8 => out.push(u8::try_from(v + 128).expect("8-bit sample in -128..=127")),
            16 => out.extend_from_slice(&i16::try_from(v).expect("fits i16").to_le_bytes()),
            24 => {
                assert!(
                    (-8_388_608..=8_388_607).contains(&v),
                    "24-bit sample in -8388608..=8388607, got {v}"
                );
                let raw = v.to_le_bytes();
                out.extend_from_slice(&raw[..3]);
            }
            32 => out.extend_from_slice(&v.to_le_bytes()),
            other => panic!("unsupported integer bit depth {other}"),
        }
    }
    out
}

/// 把 `f32` 样本编码为小端 IEEE 754 字节流。
#[must_use]
pub fn encode_f32_samples(values: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// 最小合法 Ogg Vorbis 夹具**解出的帧数**。
pub const OGG_FIXTURE_FRAMES: u64 = 128;

/// Vorbis 的位打包是 **LSB-first**（symphonia 用 `BitReaderRtl`）。
struct LsbBits {
    bytes: Vec<u8>,
    acc: u8,
    filled: u32,
}

impl LsbBits {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            acc: 0,
            filled: 0,
        }
    }

    fn put(&mut self, value: u64, count: u32) {
        for index in 0..count {
            if (value >> index) & 1 == 1 {
                self.acc |= 1 << self.filled;
            }
            self.filled += 1;
            if self.filled == 8 {
                self.bytes.push(self.acc);
                self.acc = 0;
                self.filled = 0;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.filled > 0 {
            self.bytes.push(self.acc);
        }
        self.bytes
    }
}

/// **R177**：数表必须**按变体名定位**（⛔ 不按位置对齐）。
pub(crate) fn assert_rows_are_name_located(pairs: &[(&str, String)]) {
    let mut seen = std::collections::BTreeSet::new();
    for (index, (declared, debug)) in pairs.iter().enumerate() {
        let actual = debug
            .split(['(', '{'])
            .next()
            .unwrap_or(debug.as_str())
            .trim();
        assert_eq!(
            *declared, actual,
            "row {index}: the table's declared name must be the variant's own name"
        );
        assert!(
            seen.insert(*declared),
            "row {index}: duplicate variant name `{declared}`"
        );
    }
    assert_eq!(
        seen.len(),
        pairs.len(),
        "every row must carry a distinct variant name"
    );
}

/// Ogg 页 CRC-32：多项式 `0x04C11DB7`、初值 0、**不反射**、不异或输出；CRC 字段先置零。
#[must_use]
pub fn ogg_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for byte in data {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 一个 Ogg 页：27 字节页头 ＋ 段表 ＋ 体。
#[must_use]
pub fn ogg_page(
    header_type: u8,
    granule: u64,
    serial: u32,
    sequence: u32,
    packets: &[Vec<u8>],
) -> Vec<u8> {
    let mut lacing = Vec::new();
    for packet in packets {
        let mut remaining = packet.len();
        while remaining >= 255 {
            lacing.push(255u8);
            remaining -= 255;
        }
        lacing.push(u8::try_from(remaining).expect("the remainder is below 255"));
    }
    assert!(
        lacing.len() <= 255,
        "a page holds at most 255 segments; split the packet across pages"
    );
    let mut page = Vec::new();
    page.extend_from_slice(b"OggS");
    page.push(0);
    page.push(header_type);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&sequence.to_le_bytes());
    page.extend_from_slice(&[0u8; 4]);
    page.push(u8::try_from(lacing.len()).expect("checked above"));
    page.extend_from_slice(&lacing);
    for packet in packets {
        page.extend_from_slice(packet);
    }
    let crc = ogg_crc32(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

/// Vorbis 识别头（30 字节）：1 声道、44.1 kHz、blocksize 2^8 / 2^11。
#[must_use]
pub fn ogg_vorbis_ident() -> Vec<u8> {
    let mut packet = vec![1];
    packet.extend_from_slice(b"vorbis");
    packet.extend_from_slice(&0u32.to_le_bytes()); // version
    packet.push(1); // channels
    packet.extend_from_slice(&44_100u32.to_le_bytes());
    packet.extend_from_slice(&0i32.to_le_bytes()); // bitrate max
    packet.extend_from_slice(&0i32.to_le_bytes()); // bitrate nominal
    packet.extend_from_slice(&0i32.to_le_bytes()); // bitrate min
    packet.push(0xB8); // blocksize_0 = 2^8, blocksize_1 = 2^11
    packet.push(1); // framing
    packet
}

/// Vorbis 注释头（带一个 vendor 串、零条注释）。
#[must_use]
pub fn ogg_vorbis_comment() -> Vec<u8> {
    ogg_vorbis_comment_with_tags(&[])
}

/// Vorbis 注释头，带任意 `KEY=value` 注释（供标签透传判据使用）。
#[must_use]
pub fn ogg_vorbis_comment_with_tags(tags: &[(&str, &str)]) -> Vec<u8> {
    let mut packet = vec![3];
    packet.extend_from_slice(b"vorbis");
    packet.extend_from_slice(&5u32.to_le_bytes());
    packet.extend_from_slice(b"yeban");
    packet.extend_from_slice(
        &u32::try_from(tags.len())
            .expect("fixture tag count fits u32")
            .to_le_bytes(),
    );
    for (key, value) in tags {
        let entry = format!("{key}={value}");
        packet.extend_from_slice(
            &u32::try_from(entry.len())
                .expect("fixture tag value fits u32")
                .to_le_bytes(),
        );
        packet.extend_from_slice(entry.as_bytes());
    }
    packet.push(1); // framing
    packet
}

/// 最小 Vorbis setup 头。逐字段取值与理由：
#[must_use]
pub fn ogg_vorbis_setup() -> Vec<u8> {
    let mut bits = LsbBits::new();
    bits.put(5, 8);
    for byte in b"vorbis" {
        bits.put(u64::from(*byte), 8);
    }
    bits.put(0, 8); // codebook_count - 1
    bits.put(0x56_43_42, 24); // codebook sync
    bits.put(1, 16); // dimensions
    bits.put(1, 24); // entries
    bits.put(0, 1); // ordered = 0
    bits.put(0, 1); // is_sparse = 0（稠密）
    bits.put(0, 5); // code_len - 1
    bits.put(0, 4); // lookup_type = 0
    bits.put(0, 6); // time count - 1
    bits.put(0, 16); // time type
    bits.put(0, 6); // floor count - 1
    bits.put(0, 16); // floor_type = 0
    bits.put(0, 8); // floor0_order = 0
    bits.put(44_100, 16); // floor0_rate
    bits.put(16, 16); // floor0_bark_map_size
    bits.put(0, 6); // floor0_amplitude_bits = 0
    bits.put(0, 8); // floor0_amplitude_offset
    bits.put(0, 4); // number_of_books - 1
    bits.put(0, 8); // book_list[0]
    bits.put(0, 6); // residue count - 1
    bits.put(0, 16); // residue_type = 0
    bits.put(0, 24); // begin
    bits.put(0, 24); // end
    bits.put(0, 24); // partition_size - 1
    bits.put(0, 6); // classifications - 1
    bits.put(0, 8); // classbook
    bits.put(0, 3); // low_bits
    bits.put(0, 1); // high_bits 标志 ⇒ is_used = 0
    bits.put(0, 6); // mapping count - 1
    bits.put(0, 16); // mapping_type = 0
    bits.put(0, 1); // num_submaps 标志 = 0 ⇒ 1 个子映射
    bits.put(0, 1); // coupling 标志 = 0
    bits.put(0, 2); // reserved
    bits.put(0, 8); // submap unused
    bits.put(0, 8); // submap floor = 0
    bits.put(0, 8); // submap residue = 0
    bits.put(0, 6); // mode count - 1
    bits.put(0, 1); // block_flag = 0（短块）
    bits.put(0, 16); // window_type
    bits.put(0, 16); // transform_type
    bits.put(0, 8); // mapping = 0
    bits.put(1, 1); // framing
    bits.finish()
}

/// 一个**可解码**的最小 Ogg Vorbis 流（1 声道、44.1 kHz、静音）。
#[must_use]
pub fn ogg_vorbis_silence(packets: u32) -> Vec<u8> {
    assert!(
        packets >= 2,
        "gapless trimming silences the first data page"
    );
    let mut out = ogg_page(0x02, 0, 7, 0, &[ogg_vorbis_ident()]);
    out.extend_from_slice(&ogg_page(0, 0, 7, 1, &[ogg_vorbis_comment()]));
    out.extend_from_slice(&ogg_page(0, 0, 7, 2, &[ogg_vorbis_setup()]));
    for index in 0..packets {
        let last = index + 1 == packets;
        out.extend_from_slice(&ogg_page(
            if last { 0x04 } else { 0x00 },
            if last { OGG_FIXTURE_FRAMES } else { 0 },
            7,
            3 + index,
            &[vec![0x12]],
        ));
    }
    out
}

/// 与 [`ogg_vorbis_silence`] 同一个最小流，但注释头带指定标签。
#[must_use]
pub fn ogg_vorbis_silence_with_tags(tags: &[(&str, &str)], packets: u32) -> Vec<u8> {
    assert!(
        packets >= 2,
        "gapless trimming silences the first data page"
    );
    let mut out = ogg_page(0x02, 0, 7, 0, &[ogg_vorbis_ident()]);
    out.extend_from_slice(&ogg_page(0, 0, 7, 1, &[ogg_vorbis_comment_with_tags(tags)]));
    out.extend_from_slice(&ogg_page(0, 0, 7, 2, &[ogg_vorbis_setup()]));
    for index in 0..packets {
        let last = index + 1 == packets;
        out.extend_from_slice(&ogg_page(
            if last { 0x04 } else { 0x00 },
            if last { OGG_FIXTURE_FRAMES } else { 0 },
            7,
            3 + index,
            &[vec![0x12]],
        ));
    }
    out
}

/// `lookup_type = 1` 的 VQ 码本 ＋ **被使用**的 floor0（`order = 1`）。
#[must_use]
pub fn ogg_vorbis_vq_setup(amplitude_bits: u64, zero_coefficients: bool) -> Vec<u8> {
    let mut bits = LsbBits::new();
    bits.put(5, 8);
    for byte in b"vorbis" {
        bits.put(u64::from(*byte), 8);
    }
    bits.put(0, 8); // codebook_count - 1
    bits.put(0x56_43_42, 24);
    bits.put(1, 16); // dimensions
    bits.put(1, 24); // entries
    bits.put(0, 1); // ordered
    bits.put(0, 1); // is_sparse
    bits.put(0, 5); // code_len - 1
    bits.put(1, 4); // lookup_type = 1
    bits.put(0, 32); // minimum_value = 0.0
    bits.put(if zero_coefficients { 0 } else { 0x62A0_0000 }, 32); // delta_value
    bits.put(0, 4); // value_bits - 1
    bits.put(0, 1); // sequence_p
    bits.put(1, 1); // multiplicand[0]
    bits.put(0, 6);
    bits.put(0, 16);
    bits.put(0, 6); // floor count - 1
    bits.put(0, 16); // floor_type = 0
    bits.put(1, 8); // floor0_order = 1
    bits.put(44_100, 16);
    bits.put(16, 16); // bark_map_size
    bits.put(amplitude_bits, 6);
    bits.put(0, 8);
    bits.put(0, 4); // number_of_books - 1
    bits.put(0, 8); // book_list[0]
    bits.put(0, 6);
    bits.put(0, 16);
    bits.put(0, 24);
    bits.put(0, 24);
    bits.put(0, 24);
    bits.put(0, 6);
    bits.put(0, 8);
    bits.put(0, 3);
    bits.put(0, 1);
    bits.put(0, 6);
    bits.put(0, 16);
    bits.put(0, 1);
    bits.put(0, 1);
    bits.put(0, 2);
    bits.put(0, 8);
    bits.put(0, 8);
    bits.put(0, 8);
    bits.put(0, 6);
    bits.put(0, 1);
    bits.put(0, 16);
    bits.put(0, 16);
    bits.put(0, 8);
    bits.put(1, 1);
    bits.finish()
}

/// 用 [`ogg_vorbis_vq_setup`] 组装的流（`serial` 可指定，便于串联）。
#[must_use]
pub fn ogg_vorbis_vq_stream(
    serial: u32,
    channels: u8,
    amplitude_bits: u64,
    zero_coefficients: bool,
    packets: u32,
) -> Vec<u8> {
    assert!(
        packets >= 2,
        "gapless trimming silences the first data page"
    );
    let mut ident = ogg_vorbis_ident();
    ident[11] = channels;
    let mut out = ogg_page(0x02, 0, serial, 0, &[ident]);
    out.extend_from_slice(&ogg_page(0, 0, serial, 1, &[ogg_vorbis_comment()]));
    out.extend_from_slice(&ogg_page(
        0,
        0,
        serial,
        2,
        &[ogg_vorbis_vq_setup(amplitude_bits, zero_coefficients)],
    ));
    for index in 0..packets {
        let last = index + 1 == packets;
        out.extend_from_slice(&ogg_page(
            if last { 0x04 } else { 0x00 },
            if last { OGG_FIXTURE_FRAMES } else { 0 },
            serial,
            3 + index,
            &[vec![0x12]],
        ));
    }
    out
}

/// **两条物理流串联**的 Ogg：第二条用不同的 `serial`（并可选不同声道数）。
#[must_use]
pub fn ogg_vorbis_chained(packets_each: u32, second_channels: u8) -> Vec<u8> {
    let mut out = ogg_vorbis_vq_stream(7, 1, 8, false, packets_each);
    out.extend_from_slice(&ogg_vorbis_vq_stream(
        8,
        second_channels,
        8,
        false,
        packets_each,
    ));
    out
}

/// Vorbis 的 `float32` 位型里 `delta_value = 1.0` 的正确编码。
pub const OGG_VORBIS_DELTA_ONE: u64 = 0x6280_0001;

/// 逐字段构造 setup 的位写入器（`amplitude_bits` 与 `delta` 可配）。
fn nonzero_setup_bits(amplitude_bits: u64, delta: u64) -> LsbBits {
    let mut bits = LsbBits::new();
    bits.put(5, 8);
    for byte in b"vorbis" {
        bits.put(u64::from(*byte), 8);
    }
    bits.put(2, 8); // codebook_count - 1 = 2 ⇒ 3 本码本
    bits.put(0x56_43_42, 24);
    bits.put(1, 16);
    bits.put(1, 24);
    bits.put(0, 1);
    bits.put(0, 1);
    bits.put(0, 5);
    bits.put(1, 4);
    bits.put(0, 32); // minimum_value = 0.0
    bits.put(delta, 32);
    bits.put(0, 4); // value_bits - 1
    bits.put(0, 1); // sequence_p
    bits.put(1, 1); // multiplicand[0]（lookup_values = lookup1_values(1, 1) = 1）
    bits.put(0x56_43_42, 24);
    bits.put(1, 16);
    bits.put(1, 24);
    bits.put(0, 1);
    bits.put(0, 1);
    bits.put(0, 5);
    bits.put(0, 4);
    bits.put(0x56_43_42, 24);
    bits.put(1, 16);
    bits.put(2, 24);
    bits.put(0, 1);
    bits.put(0, 1);
    bits.put(0, 5);
    bits.put(0, 5);
    bits.put(1, 4);
    bits.put(0, 32);
    bits.put(delta, 32);
    bits.put(0, 4);
    bits.put(0, 1);
    bits.put(1, 1);
    bits.put(1, 1);
    bits.put(0, 6); // time count - 1
    bits.put(0, 16);
    bits.put(0, 6);
    bits.put(0, 16);
    bits.put(1, 8); // floor0_order
    bits.put(44_100, 16);
    bits.put(16, 16); // bark_map_size
    bits.put(amplitude_bits, 6);
    bits.put(0, 8);
    bits.put(0, 4); // number_of_books - 1
    bits.put(0, 8); // book_list[0] = 0（用码本 0）
    bits.put(0, 6);
    bits.put(0, 16);
    bits.put(0, 24); // begin
    bits.put(128, 24); // end
    bits.put(127, 24); // partition_size - 1
    bits.put(0, 6); // classifications - 1 = 0 ⇒ 1 个分类
    bits.put(1, 8); // classbook = 1
    bits.put(1, 3); // low_bits = 1 ⇒ is_used = 1（只用到 j = 0）
    bits.put(0, 1); // high_bits 标志 = 0
    bits.put(2, 8); // j = 0 的 VQ 书 = 2
    bits.put(0, 6);
    bits.put(0, 16);
    bits.put(0, 1);
    bits.put(0, 1);
    bits.put(0, 2);
    bits.put(0, 8);
    bits.put(0, 8);
    bits.put(0, 8);
    bits.put(0, 6);
    bits.put(0, 1);
    bits.put(0, 16);
    bits.put(0, 16);
    bits.put(0, 8);
    bits.put(1, 1); // framing
    bits
}

/// **非零谱**的 setup：3 本码本 ＋ 一个可用的 residue partition。
#[must_use]
pub fn ogg_vorbis_nonzero_setup(amplitude_bits: u64, zero_coefficients: bool) -> Vec<u8> {
    let delta = if zero_coefficients {
        0
    } else {
        OGG_VORBIS_DELTA_ONE
    };
    nonzero_setup_bits(amplitude_bits, delta).finish()
}

/// **非零谱**的音频包（字段顺序见 [`ogg_vorbis_nonzero_setup`] 的第 5 条）。
#[must_use]
pub fn ogg_vorbis_nonzero_packet(amplitude_bits: u64) -> Vec<u8> {
    let mut bits = LsbBits::new();
    bits.put(0, 1); // 音频包（第 1 位必须是 0）
    bits.put(
        1,
        u32::try_from(amplitude_bits).expect("amplitude_bits fits u32"),
    );
    bits.put(0, 1); // floor_book_idx
    bits.put(0, 1); // floor 的 VQ 码字 ⇒ 系数 = delta
    bits.put(0, 1); // classbook 码字 ⇒ 分类 0
    for _ in 0..128 {
        bits.put(0, 1); // 码本 2 的码字 ⇒ VQ 向量 = delta
    }
    bits.put(1, 1); // framing
    bits.finish()
}

/// **非零谱**的完整流（1 声道、44.1 kHz、`OGG_FIXTURE_FRAMES` 帧、样本非零）。
#[must_use]
pub fn ogg_vorbis_nonzero_stream(packets: u32, zero_coefficients: bool) -> Vec<u8> {
    assert!(
        packets >= 2,
        "gapless trimming silences the first data page"
    );
    let packet = ogg_vorbis_nonzero_packet(8);
    let mut out = ogg_page(0x02, 0, 7, 0, &[ogg_vorbis_ident()]);
    out.extend_from_slice(&ogg_page(0, 0, 7, 1, &[ogg_vorbis_comment()]));
    out.extend_from_slice(&ogg_page(
        0,
        0,
        7,
        2,
        &[ogg_vorbis_nonzero_setup(8, zero_coefficients)],
    ));
    for index in 0..packets {
        let last = index + 1 == packets;
        out.extend_from_slice(&ogg_page(
            if last { 0x04 } else { 0x00 },
            if last { OGG_FIXTURE_FRAMES } else { 0 },
            7,
            3 + index,
            std::slice::from_ref(&packet),
        ));
    }
    out
}

/// FLAC 夹具参数（只覆盖 CONSTANT 子帧的最小合法子集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlacSpec {
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 声道数（只支持 1 或 2 —— 独立声道编码）。
    pub channels: u16,
    /// 每样本位数（只支持 16）。
    pub bits: u16,
    /// 每帧的采样数（固定块大小流；只支持 256）。
    pub block_frames: u16,
    /// 故意把 `STREAMINFO.total_samples` 写成别的值（构造"声明时长不一致"的输入）。
    pub total_samples_override: Option<u64>,
}

impl Default for FlacSpec {
    fn default() -> Self {
        Self {
            sample_rate: 8_000,
            channels: 1,
            bits: 16,
            block_frames: 256,
            total_samples_override: None,
        }
    }
}

/// 生成一个只含 CONSTANT 子帧的合法 FLAC 流。
#[must_use]
pub fn flac_constant(spec: &FlacSpec, frames: u16, constant: i32) -> Vec<u8> {
    flac_constant_with_frame_spans(spec, frames, constant).0
}

/// [`flac_constant`] 的完整版：同时返回每个帧在字节串里的 `(起点, 长度)`。
#[must_use]
pub fn flac_constant_with_frame_spans(
    spec: &FlacSpec,
    frames: u16,
    constant: i32,
) -> (Vec<u8>, Vec<(usize, usize)>) {
    assert!(
        (1..=8).contains(&spec.channels),
        "FLAC's channel domain is 1..=8 (3-bit STREAMINFO field / 4-bit frame field)"
    );
    assert_eq!(spec.bits, 16, "fixture only packs 16-bit samples");
    assert_eq!(
        spec.block_frames, 256,
        "fixture pins the 256-sample block code"
    );
    assert!(frames > 0, "the fixture needs at least one frame");
    assert!(
        u64::from(frames) * u64::from(spec.block_frames) < (1u64 << 36),
        "total_samples is a 36-bit STREAMINFO field"
    );
    assert!(
        spec.sample_rate > 0 && spec.sample_rate < (1 << 20),
        "sample rate must fit the 20-bit STREAMINFO field"
    );

    let total_samples = spec
        .total_samples_override
        .unwrap_or(u64::from(frames) * u64::from(spec.block_frames));

    let mut encoded_frames: Vec<Vec<u8>> = Vec::new();
    for index in 0..frames {
        encoded_frames.push(flac_frame(spec, index, constant));
    }
    let min_frame = encoded_frames.iter().map(Vec::len).min().unwrap_or(0);
    let max_frame = encoded_frames.iter().map(Vec::len).max().unwrap_or(0);

    let mut out = Vec::new();
    out.extend_from_slice(b"fLaC");
    out.push(0x80);
    out.extend_from_slice(&[0x00, 0x00, 34]);
    out.extend_from_slice(&stream_info(spec, total_samples, min_frame, max_frame));
    let mut spans = Vec::with_capacity(encoded_frames.len());
    for frame in &encoded_frames {
        spans.push((out.len(), frame.len()));
        out.extend_from_slice(frame);
    }
    (out, spans)
}

/// 与 [`flac_constant`] 相同，但把**每一个**帧的 CRC-16 都写成不可能匹配的值。
#[must_use]
pub fn flac_constant_with_broken_frame_crc(spec: &FlacSpec, frames: u16, constant: i32) -> Vec<u8> {
    let (mut bytes, spans) = flac_constant_with_frame_spans(spec, frames, constant);
    for (start, len) in spans {
        let crc_at = start + len - 2;
        let original = u16::from_be_bytes([bytes[crc_at], bytes[crc_at + 1]]);
        bytes[crc_at..crc_at + 2].copy_from_slice(&(!original).to_be_bytes());
    }
    bytes
}

/// 与 [`flac_constant`] 相同，但把**每一个**帧的子帧类型都改成 FLAC 规范里的**保留**值，
#[must_use]
pub fn flac_constant_with_reserved_subframes(
    spec: &FlacSpec,
    frames: u16,
    constant: i32,
) -> Vec<u8> {
    let (mut bytes, spans) = flac_constant_with_frame_spans(spec, frames, constant);
    for (start, len) in spans {
        let subframe_at = start + len - 5;
        let crc_at = start + len - 2;
        bytes[subframe_at] = 0b0001_1010;
        let crc = crc16(&bytes[start..crc_at]);
        bytes[crc_at..crc_at + 2].copy_from_slice(&crc.to_be_bytes());
    }
    bytes
}

/// 把 FLAC 的 **UTF-8 编码数**推进位写入器。
fn push_utf8_number(w: &mut BitWriter, value: u64) {
    let bits = 64 - value.leading_zeros();
    let (len, prefix, first_bits) = match bits {
        0..=7 => (1u32, 0x00u8, 7u32),
        8..=11 => (2, 0xC0, 5),
        12..=16 => (3, 0xE0, 4),
        17..=21 => (4, 0xF0, 3),
        22..=26 => (5, 0xF8, 2),
        27..=31 => (6, 0xFC, 1),
        other => panic!("a FLAC UTF-8 number carries at most 31 bits, got {other}"),
    };
    let first = prefix
        | u8::try_from((value >> (6 * (len - 1))) & ((1u64 << first_bits) - 1))
            .expect("the first byte payload fits u8");
    w.push_bits(u64::from(first), 8);
    for index in (0..len - 1).rev() {
        let continuation = 0x80
            | u8::try_from((value >> (6 * index)) & 0x3F).expect("a continuation payload fits u8");
        w.push_bits(u64::from(continuation), 8);
    }
}

/// 单个固定块大小帧：4 字节帧头 + UTF-8 帧号 + 8 位块大小 + CRC-8 + 子帧 + CRC-16。
fn flac_frame(spec: &FlacSpec, index: u16, constant: i32) -> Vec<u8> {
    let mut header = BitWriter::new();
    header.push_bits(0b11_1111_1111_1110, 14); // sync
    header.push_bits(0, 1); // reserved
    header.push_bits(0, 1); // blocking strategy = fixed
    header.push_bits(0b0110, 4); // block size = 8-bit value - 1 at end of header
    header.push_bits(0b0000, 4); // sample rate = from STREAMINFO
    header.push_bits(u64::from(spec.channels - 1), 4); // independent channels
    header.push_bits(0b000, 3); // sample size = from STREAMINFO
    header.push_bits(0, 1); // reserved
    push_utf8_number(&mut header, u64::from(index)); // FLAC 的 UTF-8 编码帧号
    header.push_bits(u64::from(spec.block_frames - 1), 8);
    header.align();
    let mut frame = header.into_bytes();
    frame.push(crc8(&frame));

    let mut subframes = BitWriter::new();
    for _ in 0..spec.channels {
        subframes.push_bits(0b0000_0000, 8); // zero pad + CONSTANT + no wasted bits
        subframes.push_bits(
            u64::from(constant as u32) & ((1u64 << spec.bits) - 1),
            u32::from(spec.bits),
        );
    }
    subframes.align();
    frame.extend_from_slice(&subframes.into_bytes());

    let crc = crc16(&frame);
    frame.extend_from_slice(&crc.to_be_bytes());
    frame
}

/// 34 字节 `STREAMINFO`。
fn stream_info(spec: &FlacSpec, total_samples: u64, min_frame: usize, max_frame: usize) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.push_bits(u64::from(spec.block_frames), 16); // min blocksize
    w.push_bits(u64::from(spec.block_frames), 16); // max blocksize
    w.push_bits(min_frame as u64, 24); // min framesize
    w.push_bits(max_frame as u64, 24); // max framesize
    w.push_bits(u64::from(spec.sample_rate), 20);
    w.push_bits(u64::from(spec.channels - 1), 3);
    w.push_bits(u64::from(spec.bits - 1), 5);
    w.push_bits(total_samples, 36);
    w.align();
    for _ in 0..16 {
        w.push_bits(0, 8);
    }
    let bytes = w.into_bytes();
    assert_eq!(bytes.len(), 34, "STREAMINFO must be exactly 34 bytes");
    bytes
}

/// FLAC 头 CRC-8：多项式 `x^8 + x^2 + x + 1`，初值 0，不反射，不异或输出。
#[must_use]
pub fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// FLAC 帧 CRC-16：多项式 `x^16 + x^15 + x^2 + 1`，初值 0，不反射，不异或输出。
#[must_use]
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 大端/MSB-first 的位写入器（FLAC 的字段是位打包的）。
struct BitWriter {
    bytes: Vec<u8>,
    acc: u8,
    filled: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            acc: 0,
            filled: 0,
        }
    }

    fn push_bit(&mut self, bit: bool) {
        self.acc = (self.acc << 1) | u8::from(bit);
        self.filled += 1;
        if self.filled == 8 {
            self.bytes.push(self.acc);
            self.acc = 0;
            self.filled = 0;
        }
    }

    fn push_bits(&mut self, value: u64, count: u32) {
        for shift in (0..count).rev() {
            self.push_bit((value >> shift) & 1 == 1);
        }
    }

    fn align(&mut self) {
        while self.filled != 0 {
            self.push_bit(false);
        }
    }

    fn into_bytes(self) -> Vec<u8> {
        assert_eq!(self.filled, 0, "BitWriter used before align()");
        self.bytes
    }
}
