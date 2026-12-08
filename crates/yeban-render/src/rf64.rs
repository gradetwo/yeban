//! 广播级 RF64 / BW64 容器与 BEXT 元数据 [ARCH-FMT-001]。

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::ops::Range;

/// RF64 的"真实长度在 ds64 里"哨兵值。
pub const SENTINEL_U32: u32 = 0xFFFF_FFFF;

/// `bext` v1/v2 的固定前缀长度（字节）。
pub const BEXT_FIXED_LEN: usize = 602;

/// `bext` v2 在固定前缀里额外的响度字段长度（5 × `i16`）。
pub const BEXT_V2_LOUDNESS_LEN: usize = 10;

/// `fact` chunk 的负载长度（字节）: 一个 `u32` 帧数。
pub const FACT_PAYLOAD_LEN: usize = 4;

/// 写进 `fact` chunk 的 `u32` 帧数 [ARCH-FMT-001]。
const fn fact_frame_count(sample_count: u64) -> u32 {
    if sample_count < SENTINEL_U32 as u64 {
        sample_count as u32
    } else {
        SENTINEL_U32
    }
}

/// PDC/音频容器通用的小端读写工具。
mod le {
    /// 小端 `u16` -> 2 字节。
    pub fn u16(value: u16) -> [u8; 2] {
        value.to_le_bytes()
    }

    /// 小端 `u32` -> 4 字节。
    pub fn u32(value: u32) -> [u8; 4] {
        value.to_le_bytes()
    }

    /// 小端 `u64` -> 8 字节。
    pub fn u64(value: u64) -> [u8; 8] {
        value.to_le_bytes()
    }

    /// 从 `bytes` 的 `at..at+2` 读小端 `u16`。
    pub fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
        let slice = bytes.get(at..at + 2)?;
        Some(u16::from_le_bytes([slice[0], slice[1]]))
    }

    /// 从 `bytes` 的 `at..at+4` 读小端 `u32`。
    pub fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
        let slice = bytes.get(at..at + 4)?;
        Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    /// 从 `bytes` 的 `at..at+8` 读小端 `u64`。
    pub fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
        let slice = bytes.get(at..at + 8)?;
        Some(u64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]))
    }
}

/// 容器种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    /// 标准 RIFF/WAVE（上限 4 GiB − 1）。
    Riff,
    /// EBU Tech 3306 的 RF64。
    Rf64,
    /// ITU-R BS.2088 的 BW64（本实现只产出其 `ds64` + `fmt ` + `bext` 子集）。
    Bw64,
}

impl ContainerKind {
    /// 顶层 fourcc。
    #[must_use]
    pub const fn fourcc(self) -> [u8; 4] {
        match self {
            Self::Riff => *b"RIFF",
            Self::Rf64 => *b"RF64",
            Self::Bw64 => *b"BW64",
        }
    }

    /// 由顶层 fourcc 判定容器。
    #[must_use]
    pub const fn from_fourcc(fourcc: [u8; 4]) -> Option<Self> {
        match &fourcc {
            b"RIFF" => Some(Self::Riff),
            b"RF64" => Some(Self::Rf64),
            b"BW64" => Some(Self::Bw64),
            _ => None,
        }
    }

    /// `true` 表示必须写 `ds64` 且把长度哨兵化。
    #[must_use]
    pub const fn uses_ds64(self) -> bool {
        matches!(self, Self::Rf64 | Self::Bw64)
    }
}

/// PCM 格式描述（`fmt ` chunk 的语义）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    /// 声道数。
    pub channels: u16,
    /// 采样率 (Hz)。
    pub sample_rate: u32,
    /// 每样本**有效**位深 (16 / 24 / 32)。
    pub bits_per_sample: u16,
    /// `true` = IEEE 浮点容器 (`WAVE_FORMAT_IEEE_FLOAT`), `false` = 整数 PCM。
    pub is_float: bool,
    /// `WAVE_FORMAT_EXTENSIBLE` 的声道掩码; `None` 表示按声道数取标准掩码。
    pub channel_mask: Option<u32>,
}

impl PcmFormat {
    /// 构造一个整数 PCM 格式。
    #[must_use]
    pub const fn integer(channels: u16, sample_rate: u32, bits_per_sample: u16) -> Self {
        Self {
            channels,
            sample_rate,
            bits_per_sample,
            is_float: false,
            channel_mask: None,
        }
    }

    /// 构造一个 IEEE 浮点格式（本工程内部精度, 对应 32f）。
    #[must_use]
    pub const fn float(channels: u16, sample_rate: u32, bits_per_sample: u16) -> Self {
        Self {
            channels,
            sample_rate,
            bits_per_sample,
            is_float: true,
            channel_mask: None,
        }
    }

    /// 每样本占用字节数（容器字节数, 24-bit 是 3）。
    #[must_use]
    pub const fn bytes_per_sample(&self) -> u16 {
        self.bits_per_sample.div_ceil(8)
    }

    /// 帧对齐字节数（`nBlockAlign`）。
    #[must_use]
    pub const fn block_align(&self) -> u16 {
        self.channels.saturating_mul(self.bytes_per_sample())
    }

    /// 真实的帧对齐（`channels × bytes_per_sample`）能否装进 `fmt ` 的 `u16`
    #[must_use]
    pub const fn block_align_fits_u16(&self) -> bool {
        let exact = (self.channels as u32) * (self.bytes_per_sample() as u32);
        exact <= u16::MAX as u32
    }

    /// 每秒字节数（`nAvgBytesPerSec`）。与 [`Self::block_align`] 同源，同样**饱和**：
    #[must_use]
    pub const fn byte_rate(&self) -> u32 {
        self.sample_rate.saturating_mul(self.block_align() as u32)
    }

    /// 是否必须使用 `WAVE_FORMAT_EXTENSIBLE`。
    #[must_use]
    pub const fn is_extensible(&self) -> bool {
        self.channels > 2 || self.channel_mask.is_some()
    }

    /// 规范格式标签。
    #[must_use]
    pub const fn format_tag(&self) -> u16 {
        if self.is_extensible() {
            0xFFFE
        } else if self.is_float {
            0x0003
        } else {
            0x0001
        }
    }

    /// `fmt ` chunk 的负载（16 或 40 字节）。
    #[must_use]
    pub fn fmt_payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(40);
        out.extend_from_slice(&le::u16(self.format_tag()));
        out.extend_from_slice(&le::u16(self.channels));
        out.extend_from_slice(&le::u32(self.sample_rate));
        out.extend_from_slice(&le::u32(self.byte_rate()));
        out.extend_from_slice(&le::u16(self.block_align()));
        out.extend_from_slice(&le::u16(self.bits_per_sample));
        if self.is_extensible() {
            out.extend_from_slice(&le::u16(22)); // cbSize
            out.extend_from_slice(&le::u16(self.bits_per_sample)); // wValidBitsPerSample
            let mask = self
                .channel_mask
                .unwrap_or_else(|| default_channel_mask(self.channels));
            out.extend_from_slice(&le::u32(mask));
            out.extend_from_slice(&subformat_guid(self.is_float));
        }
        out
    }
}

/// 按声道数给出常用声道掩码（与 libsndfile 的默认分配一致）。
#[must_use]
pub const fn default_channel_mask(channels: u16) -> u32 {
    match channels {
        1 => 0x4,                                               // FC
        2 => 0x1 | 0x2,                                         // FL FR
        4 => 0x1 | 0x2 | 0x10 | 0x20,                           // FL FR BL BR
        6 => 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20,               // 5.1
        8 => 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80, // 7.1
        _ => 0,
    }
}

/// `KSDATAFORMAT_SUBTYPE_PCM` / `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` 的 16 字节形式。
#[must_use]
pub const fn subformat_guid(is_float: bool) -> [u8; 16] {
    let first = if is_float { 0x03 } else { 0x01 };
    [
        first, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b,
        0x71,
    ]
}

/// `bext` 的 EBU R128 响度字段（版本 2）[ARCH-FMT-001]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loudness {
    /// 节目响度 `LoudnessValue`（0.01 LUFS）。
    pub loudness_value: i16,
    /// 响度范围 `LoudnessRange`（0.01 LU）。
    pub loudness_range: i16,
    /// 最大真峰值 `MaxTruePeakLevel`（0.01 dBTP）。
    pub max_true_peak_level: i16,
    /// 最大瞬时响度 `MaxMomentaryLoudness`（0.01 LUFS）。
    pub max_momentary_loudness: i16,
    /// 最大短时响度 `MaxShortTermLoudness`（0.01 LUFS）。
    pub max_short_term_loudness: i16,
}

impl Loudness {
    /// `bext` 里表示"该响度参数未知"的哨兵值。
    pub const UNKNOWN: i16 = i16::MIN;

    /// 由 LUFS 值构造（×100, 四舍五入到 `i16`）。
    #[must_use]
    pub fn from_lufs(lufs: f32) -> i16 {
        scale_hundredths(lufs)
    }

    /// 由 dBTP 值构造（×100）。
    #[must_use]
    pub fn from_dbtp(dbtp: f32) -> i16 {
        scale_hundredths(dbtp)
    }

    /// 编码为 5 × `i16` 小端（10 字节）。
    #[must_use]
    pub fn to_bytes(self) -> [u8; BEXT_V2_LOUDNESS_LEN] {
        let mut out = [0u8; BEXT_V2_LOUDNESS_LEN];
        for (index, value) in [
            self.loudness_value,
            self.loudness_range,
            self.max_true_peak_level,
            self.max_momentary_loudness,
            self.max_short_term_loudness,
        ]
        .into_iter()
        .enumerate()
        {
            out[index * 2..index * 2 + 2].copy_from_slice(&le::u16(value as u16));
        }
        out
    }

    /// 从 10 字节解码。
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < BEXT_V2_LOUDNESS_LEN {
            return None;
        }
        let read = |index: usize| -> i16 { le::read_u16(bytes, index * 2).unwrap_or(0) as i16 };
        Some(Self {
            loudness_value: read(0),
            loudness_range: read(1),
            max_true_peak_level: read(2),
            max_momentary_loudness: read(3),
            max_short_term_loudness: read(4),
        })
    }
}

/// 把浮点值按 0.01 单位缩放到 `i16`, 越界饱和, `NaN` 归到 [`Loudness::UNKNOWN`]。
fn scale_hundredths(value: f32) -> i16 {
    if value.is_nan() {
        return Loudness::UNKNOWN;
    }
    let scaled = (value * 100.0).round();
    if scaled >= f32::from(i16::MAX) {
        i16::MAX
    } else if scaled <= f32::from(i16::MIN + 1) {
        i16::MIN + 1
    } else {
        scaled as i16
    }
}

/// Broadcast Extension (`bext`) 元数据块 [ARCH-FMT-001]。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bext {
    /// `Description`（256 字节）。
    pub description: String,
    /// `Originator`（32 字节）。
    pub originator: String,
    /// `OriginatorReference`（32 字节）。本工程用它承载工程 ULID（26 字符）。
    pub originator_reference: String,
    /// `OriginationDate`, ASCII `YYYY-MM-DD`（10 字节）。
    pub origination_date: String,
    /// `OriginationTime`, ASCII `HH:MM:SS`（8 字节）。
    pub origination_time: String,
    /// `TimeReference`（`Low` + `High` 两个 `u32` 拼成的 `u64`）: 首个采样点的
    pub time_reference: u64,
    /// `Version`。
    pub version: u16,
    /// `UMID`（64 字节原始）。
    pub umid: [u8; 64],
    /// 版本 2 的 EBU R128 响度字段; 版本 1 必须为 `None`。
    pub loudness: Option<Loudness>,
    /// `CodingHistory`（变长, 可以为空）。
    pub coding_history: String,
}

impl Default for Bext {
    fn default() -> Self {
        Self {
            description: String::new(),
            originator: String::new(),
            originator_reference: String::new(),
            origination_date: "1970-01-01".to_owned(),
            origination_time: "00:00:00".to_owned(),
            time_reference: 0,
            version: 1,
            umid: [0u8; 64],
            loudness: None,
            coding_history: String::new(),
        }
    }
}

/// `CodingHistory` 的字面内容。
fn coding_history(sample_rate: Option<u32>, bits_per_sample: Option<u16>) -> String {
    let mut out = String::from("A=PCM");
    if let Some(sample_rate) = sample_rate {
        out.push_str(&format!(",F={sample_rate}"));
    }
    if let Some(bits_per_sample) = bits_per_sample {
        out.push_str(&format!(",W={bits_per_sample}"));
    }
    out.push_str(",M=stereo,T=Yeban");
    out
}

/// 把 `HH:MM:SS` 的起始时间码换成 `bext` 的 `TimeReference`（**采样数**）。
#[must_use]
pub fn time_reference_samples(start_timecode: &str, sample_rate: u32) -> Option<u64> {
    let mut fields = start_timecode.split(':');
    let hours = two_digit_field(fields.next()?)?;
    let minutes = two_digit_field(fields.next()?)?;
    let seconds = two_digit_field(fields.next()?)?;
    if fields.next().is_some() || hours >= 24 || minutes >= 60 || seconds >= 60 {
        return None;
    }
    let rate = u64::from(sample_rate);
    (hours * 3600 + minutes * 60 + seconds).checked_mul(rate)
}

/// 解析 `HH:MM:SS` 的三个字段之一: **恰好两位 ASCII 数字**（`00`..=`99`）。
fn two_digit_field(field: &str) -> Option<u64> {
    let bytes = field.as_bytes();
    if bytes.len() != 2 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let tens = u64::from(bytes[0] - b'0');
    let ones = u64::from(bytes[1] - b'0');
    Some(tens * 10 + ones)
}

impl Bext {
    /// 为一次母带导出构造 `bext` 块: 工程 ULID 写进 `OriginatorReference`。
    #[must_use]
    pub fn for_project(ulid: &str, origination_date: &str, origination_time: &str) -> Self {
        Self {
            originator: "Yeban DAW".to_owned(),
            originator_reference: ulid.to_owned(),
            origination_date: origination_date.to_owned(),
            origination_time: origination_time.to_owned(),
            version: 2,
            loudness: Some(Loudness {
                loudness_value: Loudness::UNKNOWN,
                loudness_range: Loudness::UNKNOWN,
                max_true_peak_level: Loudness::UNKNOWN,
                max_momentary_loudness: Loudness::UNKNOWN,
                max_short_term_loudness: Loudness::UNKNOWN,
            }),
            coding_history: coding_history(None, None),
            ..Self::default()
        }
    }

    /// 与 [`Self::for_project`] 相同, 但 `CodingHistory` 携带**真实的**导出格式参数。
    #[must_use]
    pub fn for_project_with_format(
        ulid: &str,
        origination_date: &str,
        origination_time: &str,
        sample_rate: u32,
        bits_per_sample: u16,
    ) -> Self {
        Self {
            coding_history: coding_history(Some(sample_rate), Some(bits_per_sample)),
            ..Self::for_project(ulid, origination_date, origination_time)
        }
    }

    /// 与 [`Self::for_project_with_format`] 相同, 但把**起始时间码**一并写成
    pub fn for_project_with_timecode(
        ulid: &str,
        origination_date: &str,
        start_timecode: &str,
        sample_rate: u32,
        bits_per_sample: u16,
    ) -> Result<Self, Rf64Error> {
        let time_reference = time_reference_samples(start_timecode, sample_rate)
            .ok_or_else(|| Rf64Error::BadStartTimecode(start_timecode.to_owned()))?;
        Ok(Self {
            time_reference,
            ..Self::for_project_with_format(
                ulid,
                origination_date,
                start_timecode,
                sample_rate,
                bits_per_sample,
            )
        })
    }

    /// 固定前缀长度。
    #[must_use]
    pub const fn fixed_len(&self) -> usize {
        BEXT_FIXED_LEN
    }

    /// [`Self::to_bytes`] 会写出的负载长度（`fixed_len()` + `CodingHistory` 的字节数,
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        let history = self.coding_history.len();
        self.fixed_len() + history + (history % 2)
    }

    /// 编码为 `bext` chunk 的负载（固定前缀 + coding history）。
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        assert!(
            matches!(self.version, 1 | 2),
            "bext 版本 {} 的字段表未核验, 拒绝写入: 读取器只接受 1 与 2, \
             写出去就是一个本 crate 读不回来的容器 (见 render-master-notes needs)",
            self.version
        );
        if self.version >= 2 {
            assert!(
                self.loudness.is_some(),
                "bext 版本 {version} 必须提供 EBU R128 响度字段",
                version = self.version
            );
        } else {
            assert!(
                self.loudness.is_none(),
                "bext 版本 1 没有响度字段, 不应提供"
            );
        }
        if let Some(field) = self.field_that_does_not_round_trip() {
            panic!(
                "bext 的 {field} 取值含 NUL: 字段是 NUL 终止的, 读取器会在第一个 NUL 处截断, \
                 写出去的值与读回来的值不是同一个字符串 (拒绝写入)"
            );
        }

        let mut out = Vec::with_capacity(self.encoded_len());
        push_fixed(&mut out, &self.description, 256);
        push_fixed(&mut out, &self.originator, 32);
        push_fixed(&mut out, &self.originator_reference, 32);
        push_fixed(&mut out, &self.origination_date, 10);
        push_fixed(&mut out, &self.origination_time, 8);
        out.extend_from_slice(&le::u64(self.time_reference));
        out.extend_from_slice(&le::u16(self.version));
        out.extend_from_slice(&self.umid);
        if let Some(loudness) = self.loudness {
            out.extend_from_slice(&loudness.to_bytes());
            out.extend_from_slice(&[0u8; 180]);
        } else {
            out.extend_from_slice(&[0u8; 190]);
        }
        out.extend_from_slice(self.coding_history.as_bytes());
        if self.coding_history.len() % 2 == 1 {
            out.push(0);
        }
        debug_assert_eq!(out.len(), self.encoded_len());
        out
    }

    /// 第一个**读不回同一个值**的文本字段名; 全部字段都能往返 ⇒ `None`。
    #[must_use]
    pub fn field_that_does_not_round_trip(&self) -> Option<&'static str> {
        [
            ("Description", self.description.as_str()),
            ("Originator", self.originator.as_str()),
            ("OriginatorReference", self.originator_reference.as_str()),
            ("OriginationDate", self.origination_date.as_str()),
            ("OriginationTime", self.origination_time.as_str()),
        ]
        .into_iter()
        .find(|(_, value)| value.contains('\0'))
        .map(|(name, _)| name)
        .or_else(|| {
            self.coding_history
                .ends_with('\0')
                .then_some("CodingHistory")
        })
    }

    /// 从 `bext` chunk 负载解码。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Rf64Error> {
        if bytes.len() < BEXT_FIXED_LEN {
            return Err(Rf64Error::Truncated {
                what: "bext 固定前缀 (需要 602 字节)",
                got: bytes.len(),
            });
        }
        let text = |at: usize, len: usize| -> String {
            let slice = &bytes[at..at + len];
            let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            String::from_utf8_lossy(&slice[..end]).into_owned()
        };
        let version = le::read_u16(bytes, 346).unwrap_or(0);
        let mut umid = [0u8; 64];
        umid.copy_from_slice(&bytes[348..412]);
        let (loudness, coding_history_at) = match version {
            1 => (None, BEXT_FIXED_LEN),
            2 => {
                if bytes.len() < BEXT_FIXED_LEN {
                    return Err(Rf64Error::Truncated {
                        what: "bext v2 前缀",
                        got: bytes.len(),
                    });
                }
                let loudness = Loudness::from_bytes(&bytes[412..422]);
                (loudness, BEXT_FIXED_LEN)
            }
            other => return Err(Rf64Error::UnsupportedBextVersion(other)),
        };
        let coding_history =
            String::from_utf8_lossy(bytes.get(coding_history_at..).unwrap_or_default())
                .trim_end_matches('\0')
                .to_owned();

        Ok(Self {
            description: text(0, 256),
            originator: text(256, 32),
            originator_reference: text(288, 32),
            origination_date: text(320, 10),
            origination_time: text(330, 8),
            time_reference: le::read_u64(bytes, 338).unwrap_or(0),
            version,
            umid,
            loudness,
            coding_history,
        })
    }
}

/// 把 `value` 写进 `width` 字节的定长字段, 超长即截断, 其余补 0。
fn push_fixed(out: &mut Vec<u8>, value: &str, width: usize) {
    let raw = value.as_bytes();
    let mut take = raw.len().min(width);
    while take > 0 && !value.is_char_boundary(take) {
        take -= 1;
    }
    out.extend_from_slice(&raw[..take]);
    out.resize(out.len() + (width - take), 0);
}

/// `ds64` chunk 的三个 64 位长度 [ARCH-FMT-001]。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rf64Sizes {
    /// `riffSize`: 整个文件长度减去顶层 8 字节头。
    pub riff_size: u64,
    /// `dataSize`: `data` chunk 的负载长度。
    pub data_size: u64,
    /// `sampleCount`: **帧数**（每声道采样数, 与 `fact` chunk 的口径一致）。
    pub sample_count: u64,
}

/// BW64 的 ADM 元数据块（BS.2088 / EBU Tech 3364）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdmMetadata {
    /// `axml`：ADM XML（EBU Tech 3364 的 `axml` 文档）。
    pub axml: Option<Vec<u8>>,
    /// `bxml`：二进制 XML（MPEG-H）。
    pub bxml: Option<Vec<u8>>,
    /// `sxml`：补充 XML。
    pub sxml: Option<Vec<u8>>,
    /// `chna`：声道分配表（BS.2088 二进制块）。
    pub chna: Option<Vec<u8>>,
}

impl AdmMetadata {
    /// 四个块都缺省。
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// 是否一个块都没有（⇒ 不写任何 ADM chunk）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.axml.is_none() && self.bxml.is_none() && self.sxml.is_none() && self.chna.is_none()
    }

    /// 本次真正会写出的块名，按文件顺序（`axml` / `bxml` / `sxml` / `chna`）。
    #[must_use]
    pub fn chunk_names(&self) -> Vec<&'static str> {
        let mut names = Vec::with_capacity(4);
        if self.axml.is_some() {
            names.push("axml");
        }
        if self.bxml.is_some() {
            names.push("bxml");
        }
        if self.sxml.is_some() {
            names.push("sxml");
        }
        if self.chna.is_some() {
            names.push("chna");
        }
        names
    }

    /// 头部占用的总字节数（含 chunk 头与偶数补位）。
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        [
            self.axml.as_ref(),
            self.bxml.as_ref(),
            self.sxml.as_ref(),
            self.chna.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|payload| chunk_total(payload.len()))
        .sum()
    }

    /// 写入前的校验：每个给出的块必须非空（空 XML/空声道表在读取侧是坏数据）。
    pub fn validate(&self) -> Result<(), Rf64Error> {
        for (name, payload) in [
            ("axml", self.axml.as_ref()),
            ("bxml", self.bxml.as_ref()),
            ("sxml", self.sxml.as_ref()),
            ("chna", self.chna.as_ref()),
        ] {
            if payload.is_some_and(|bytes| bytes.is_empty()) {
                return Err(Rf64Error::EmptyAdmChunk { chunk: name });
            }
        }
        Ok(())
    }
}

impl Rf64Sizes {
    /// `ds64` chunk 的固定负载长度: 8 + 8 + 8 + 4。
    pub const PAYLOAD_LEN: usize = 28;

    /// 编码为 28 字节（`tableLength` 恒为 0）。
    #[must_use]
    pub fn to_bytes(self) -> [u8; Self::PAYLOAD_LEN] {
        let mut out = [0u8; Self::PAYLOAD_LEN];
        out[0..8].copy_from_slice(&le::u64(self.riff_size));
        out[8..16].copy_from_slice(&le::u64(self.data_size));
        out[16..24].copy_from_slice(&le::u64(self.sample_count));
        out[24..28].copy_from_slice(&le::u32(0));
        out
    }

    /// 从 28 字节解码。
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < Self::PAYLOAD_LEN {
            return None;
        }
        Some(Self {
            riff_size: le::read_u64(bytes, 0)?,
            data_size: le::read_u64(bytes, 8)?,
            sample_count: le::read_u64(bytes, 16)?,
        })
    }
}

/// 写出一个容器所需的全部信息（不含音频负载本身）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerPlan {
    /// 容器种类。
    pub kind: ContainerKind,
    /// PCM 格式。
    pub format: PcmFormat,
    /// `ds64` 的长度三元组（RIFF 容器下仍会被计算, 只是不写进文件）。
    pub sizes: Rf64Sizes,
    /// 可选的 `bext` 块。
    pub bext: Option<Bext>,
    /// 可选的 BW64 ADM 元数据块（`axml` / `bxml` / `sxml` / `chna`）。
    pub adm: AdmMetadata,
}

impl ContainerPlan {
    /// 按负载长度与帧数构造计划, 并在超过 4 GiB 时自动切到 RF64。
    #[must_use]
    pub fn for_payload(
        preferred: ContainerKind,
        format: PcmFormat,
        payload_len: u64,
        frame_count: u64,
        bext: Option<Bext>,
    ) -> Self {
        Self::for_payload_with_adm(
            preferred,
            format,
            payload_len,
            frame_count,
            bext,
            AdmMetadata::default(),
        )
    }

    /// 与 [`Self::for_payload`] 相同，但同时带上 BW64 的 ADM 元数据块。
    #[must_use]
    pub fn for_payload_with_adm(
        preferred: ContainerKind,
        format: PcmFormat,
        payload_len: u64,
        frame_count: u64,
        bext: Option<Bext>,
        adm: AdmMetadata,
    ) -> Self {
        let fmt_total = chunk_total(format.fmt_payload().len());
        let fact_total = if format.is_float {
            chunk_total(FACT_PAYLOAD_LEN)
        } else {
            0
        };
        let bext_total = bext
            .as_ref()
            .map_or(0, |block| chunk_total(block.encoded_len()));
        let adm_total = adm.encoded_len();
        let header_no_ds64 = 12 + fmt_total + fact_total + adm_total + bext_total + 8;
        let payload_total = payload_len.saturating_add(payload_len % 2);
        let projected = (header_no_ds64 as u64).saturating_add(payload_total);
        let kind = if projected > u64::from(SENTINEL_U32) && !preferred.uses_ds64() {
            ContainerKind::Rf64
        } else {
            preferred
        };
        let header_len = header_no_ds64 + if kind.uses_ds64() { 36 } else { 0 };
        let riff_size = (header_len as u64)
            .saturating_add(payload_total)
            .saturating_sub(8);
        let plan = Self {
            kind,
            format,
            sizes: Rf64Sizes {
                riff_size,
                data_size: payload_len,
                sample_count: frame_count,
            },
            bext,
            adm,
        };
        debug_assert!(
            plan.validate().is_err() || plan.header_bytes().len() == header_len,
            "头部长度计算必须与实际写出的字节数一致"
        );
        plan
    }

    /// 这份计划写出的容器, 本 crate 的读取器是否读得回来。
    pub fn validate(&self) -> Result<(), Rf64Error> {
        if self.format.channels == 0 {
            return Err(Rf64Error::ZeroChannels);
        }
        if self.format.sample_rate == 0 {
            return Err(Rf64Error::ZeroSampleRate);
        }
        if self.format.bits_per_sample == 0 {
            return Err(Rf64Error::ZeroBitsPerSample);
        }
        if !self.format.block_align_fits_u16() {
            return Err(Rf64Error::UnrepresentableBlockAlign {
                channels: self.format.channels,
                bytes_per_sample: self.format.bytes_per_sample(),
            });
        }
        self.adm.validate()?;
        if !self.adm.is_empty() && self.kind != ContainerKind::Bw64 {
            return Err(Rf64Error::AdmRequiresBw64);
        }
        if let Some(field) = self
            .bext
            .as_ref()
            .and_then(Bext::field_that_does_not_round_trip)
        {
            return Err(Rf64Error::UnrepresentableBextField { field });
        }
        if let Some(block) = self.bext.as_ref() {
            if !matches!(block.version, 1 | 2) {
                return Err(Rf64Error::UnsupportedBextVersion(block.version));
            }
            if block.loudness.is_some() != (block.version >= 2) {
                return Err(Rf64Error::BextLoudnessVersionMismatch {
                    version: block.version,
                    has_loudness: block.loudness.is_some(),
                });
            }
        }
        Ok(())
    }

    /// 构造头部字节（`data` chunk 头之后、音频负载之前的一切）。
    #[must_use]
    pub fn header_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.kind.fourcc());
        if self.kind.uses_ds64() {
            out.extend_from_slice(&le::u32(SENTINEL_U32));
        } else {
            out.extend_from_slice(&le::u32(self.sizes.riff_size as u32));
        }
        out.extend_from_slice(b"WAVE");
        if self.kind.uses_ds64() {
            push_chunk(&mut out, b"ds64", &self.sizes.to_bytes());
        }
        push_chunk(&mut out, b"fmt ", &self.format.fmt_payload());
        if self.format.is_float {
            push_chunk(
                &mut out,
                b"fact",
                &le::u32(fact_frame_count(self.sizes.sample_count)),
            );
        }
        for (fourcc, payload) in [
            (b"axml", self.adm.axml.as_deref()),
            (b"bxml", self.adm.bxml.as_deref()),
            (b"sxml", self.adm.sxml.as_deref()),
            (b"chna", self.adm.chna.as_deref()),
        ] {
            if let Some(payload) = payload {
                push_chunk(&mut out, fourcc, payload);
            }
        }
        if let Some(bext) = &self.bext {
            push_chunk(&mut out, b"bext", &bext.to_bytes());
        }
        out.extend_from_slice(b"data");
        if self.kind.uses_ds64() {
            out.extend_from_slice(&le::u32(SENTINEL_U32));
        } else {
            out.extend_from_slice(&le::u32(self.sizes.data_size as u32));
        }
        out
    }
}

/// 一个 chunk 在文件里占用的总字节数（含 8 字节头与偶数补位）。
#[must_use]
const fn chunk_total(payload_len: usize) -> usize {
    8 + payload_len + (payload_len % 2)
}

/// 写出一个 chunk: fourcc + 小端 32 位长度 + 负载 + 必要的偶数补位。
fn push_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&le::u32(payload.len() as u32));
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

/// `>4 GiB` 判定的独立入口（供调用方在拿到负载前预判）。
#[must_use]
pub const fn requires_rf64(projected_file_size: u64) -> bool {
    projected_file_size > SENTINEL_U32 as u64
}

/// 一次解析出的 chunk 位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkInfo {
    /// fourcc。
    pub fourcc: [u8; 4],
    /// 负载起始偏移。
    pub payload_offset: usize,
    /// 负载长度（不含补位）。
    pub payload_len: usize,
}

/// 解析结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedContainer {
    /// 容器种类。
    pub kind: ContainerKind,
    /// PCM 格式。
    pub format: PcmFormat,
    /// `ds64` 的长度三元组（RIFF 下由实际长度推导）。
    pub sizes: Rf64Sizes,
    /// `bext` 块（若存在）。
    pub bext: Option<Bext>,
    /// BW64 的 ADM 元数据块（原样读回；缺块保持 `None`）。
    pub adm: AdmMetadata,
    /// `data` 负载在文件里的字节范围。
    pub data: Range<usize>,
    /// 按文件顺序出现的全部 chunk（判"chunk 顺序正确"用）。
    pub chunks: Vec<ChunkInfo>,
}

/// RF64/BW64 读写错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rf64Error {
    /// 底层 I/O 失败。
    Io(String),
    /// 顶层 fourcc 不是 `RIFF` / `RF64` / `BW64`, 或 `WAVE` 缺失。
    NotWaveContainer,
    /// 文件比声明的长度短。
    Truncated {
        /// 期望的东西。
        what: &'static str,
        /// 实际可用的字节数。
        got: usize,
    },
    /// `ds64` chunk 的长度字段不是 28。
    BadDs64Len(u32),
    /// `RF64`/`BW64` 文件缺少 `ds64`。
    MissingDs64,
    /// 缺少 `fmt `。
    MissingFmt,
    /// 缺少 `data`。
    MissingData,
    /// `fmt ` chunk 长度不受支持。
    BadFmtLen(u32),
    /// 格式标签不受支持。
    UnsupportedFormatTag(u16),
    /// 声道数为 0。
    ZeroChannels,
    /// 采样率为 0。
    ZeroSampleRate,
    /// 位深为 0。
    ZeroBitsPerSample,
    /// [`write_container`] 拿到的负载长度与计划里声明的 `data` 长度不一致。
    DataSizeMismatch {
        /// 计划声明的 `data` 负载长度（字节）。
        declared: u64,
        /// 实际交进来的负载长度（字节）。
        actual: u64,
    },
    /// `fmt ` 的 `nBlockAlign`（声道数 × 每样本容器字节数）放不进 `u16`。
    UnrepresentableBlockAlign {
        /// 声明的声道数。
        channels: u16,
        /// 每个样本占用的容器字节数。
        bytes_per_sample: u16,
    },
    /// `bext` 版本不受支持（本实现只支持 1 与 2）。
    UnsupportedBextVersion(u16),
    /// `bext` 的 `Version` 字段与它的 EBU R128 响度块**互相矛盾**：
    BextLoudnessVersionMismatch {
        /// 块声明的 `Version` 字段。
        version: u16,
        /// 块是否带 EBU R128 响度块（[`Bext::loudness`]）。
        has_loudness: bool,
    },
    /// `bext` 的某个文本字段取值在字段编码里**无法表示**（含 NUL, 读取器会截断它）。
    UnrepresentableBextField {
        /// 出问题的字段名（BWF 的字段名, 如 `Description`）。
        field: &'static str,
    },
    /// 起始时间码不是 `HH:MM:SS`（或时/分/秒越界）。
    BadStartTimecode(String),
    /// BW64 的 ADM 块给出但负载为 0 字节（空 XML / 空 `chna` 是坏数据）。
    EmptyAdmChunk {
        /// 出问题的块名。
        chunk: &'static str,
    },
    /// ADM 块只属于 BW64；RIFF / RF64 计划带着它会写成一个不合规范的文件。
    AdmRequiresBw64,
    /// 同一个 ADM 块在文件里出现两次（读取器无法决定用哪一份）。
    DuplicateAdmChunk {
        /// 重复的块名。
        chunk: &'static str,
    },
}

impl core::fmt::Display for Rf64Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Io(message) => write!(f, "I/O 失败: {message}"),
            Self::NotWaveContainer => f.write_str("不是 RIFF/RF64/BW64 的 WAVE 容器"),
            Self::Truncated { what, got } => write!(f, "{what} 被截断 (只有 {got} 字节)"),
            Self::BadDs64Len(len) => write!(f, "ds64 chunk 长度应为 28, 实际 {len}"),
            Self::MissingDs64 => f.write_str("RF64/BW64 文件缺少 ds64 chunk"),
            Self::MissingFmt => f.write_str("缺少 fmt chunk"),
            Self::MissingData => f.write_str("缺少 data chunk"),
            Self::BadFmtLen(len) => write!(f, "fmt chunk 长度不受支持: {len}"),
            Self::UnsupportedFormatTag(tag) => write!(f, "不受支持的格式标签: {tag:#06X}"),
            Self::ZeroChannels => f.write_str("声道数为 0"),
            Self::ZeroSampleRate => f.write_str("采样率为 0"),
            Self::ZeroBitsPerSample => f.write_str("位深为 0"),
            Self::DataSizeMismatch { declared, actual } => write!(
                f,
                "声明的 data 负载长度是 {declared} 字节, 实际交进来的是 {actual} 字节"
            ),
            Self::UnrepresentableBlockAlign {
                channels,
                bytes_per_sample,
            } => write!(
                f,
                "声道布局无法表示: {channels} 声道 × {bytes_per_sample} 字节/样本 超过 nBlockAlign 的 u16 上限"
            ),
            Self::UnsupportedBextVersion(version) => {
                write!(f, "不受支持的 bext 版本: {version}")
            }
            Self::BextLoudnessVersionMismatch {
                version,
                has_loudness,
            } => {
                let expected = if *version >= 2 {
                    "必须带"
                } else {
                    "不得带"
                };
                let actual = if *has_loudness {
                    "却带着"
                } else {
                    "却没有"
                };
                write!(
                    f,
                    "bext 版本 {version} {expected} EBU R128 响度字段, 实际{actual}: \
                     读取器对这个版本恒给出同一个取值, 写出去就是一个往返不等的容器"
                )
            }
            Self::UnrepresentableBextField { field } => write!(
                f,
                "bext 的 {field} 字段取值含 NUL: 读取器在 NUL 处停止（或裁掉尾随 NUL）, \
                 写出去的值与读回来的值不是同一个字符串"
            ),
            Self::BadStartTimecode(value) => write!(
                f,
                "起始时间码 {value:?} 不是 HH:MM:SS（时分秒必须各自在合法范围内）"
            ),
            Self::EmptyAdmChunk { chunk } => {
                write!(f, "ADM 块 {chunk} 的负载为 0 字节")
            }
            Self::AdmRequiresBw64 => {
                f.write_str("ADM 元数据块（axml/bxml/sxml/chna）只能写入 BW64 容器")
            }
            Self::DuplicateAdmChunk { chunk } => {
                write!(f, "ADM 块 {chunk} 在文件里重复出现")
            }
        }
    }
}

impl std::error::Error for Rf64Error {}

impl From<io::Error> for Rf64Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// 把计划与负载写进 `out`。
pub fn write_container<W: Write>(
    out: &mut W,
    plan: &ContainerPlan,
    payload: &[u8],
) -> Result<(), Rf64Error> {
    plan.validate()?;
    let actual = payload.len() as u64;
    if actual != plan.sizes.data_size {
        return Err(Rf64Error::DataSizeMismatch {
            declared: plan.sizes.data_size,
            actual,
        });
    }
    out.write_all(&plan.header_bytes())?;
    out.write_all(payload)?;
    if payload.len() % 2 == 1 {
        out.write_all(&[0])?;
    }
    Ok(())
}

/// 解析一个完整容器的字节。
pub fn parse_container(bytes: &[u8]) -> Result<ParsedContainer, Rf64Error> {
    parse_container_header(bytes, bytes.len() as u64)
}

/// 只解析头部与 chunk 元数据，允许 `data` 负载超出 `bytes` 的长度。
pub fn parse_container_header(bytes: &[u8], file_len: u64) -> Result<ParsedContainer, Rf64Error> {
    let file_len = usize::try_from(file_len).map_err(|_| Rf64Error::Truncated {
        what: "文件长度超出本机 usize",
        got: bytes.len(),
    })?;
    if file_len < bytes.len() {
        return Err(Rf64Error::Truncated {
            what: "头缓冲超过真实文件长度",
            got: file_len,
        });
    }
    let fourcc: [u8; 4] = bytes
        .get(0..4)
        .ok_or(Rf64Error::Truncated {
            what: "顶层 fourcc",
            got: bytes.len(),
        })?
        .try_into()
        .expect("4 字节：上方 `.get(0..4).ok_or(Truncated)?` 已保证切片恰好 4 字节");
    let kind = ContainerKind::from_fourcc(fourcc).ok_or(Rf64Error::NotWaveContainer)?;
    if bytes.get(8..12) != Some(&b"WAVE"[..]) {
        return Err(Rf64Error::NotWaveContainer);
    }

    let truncated = |what: &'static str| Rf64Error::Truncated {
        what,
        got: bytes.len(),
    };
    let mut chunks = Vec::new();
    let mut ds64: Option<Rf64Sizes> = None;
    let mut format: Option<PcmFormat> = None;
    let mut bext: Option<Bext> = None;
    let mut adm = AdmMetadata::default();
    let mut data: Option<(usize, usize)> = None;

    let mut cursor = 12usize;
    while cursor
        .checked_add(8)
        .is_some_and(|chunk_header_end| chunk_header_end <= bytes.len())
    {
        let id: [u8; 4] = bytes[cursor..cursor + 4].try_into().expect("4 字节");
        let declared = le::read_u32(bytes, cursor + 4).ok_or(Rf64Error::Truncated {
            what: "chunk 长度字段",
            got: bytes.len(),
        })?;
        let payload_offset = cursor + 8;
        let effective = if declared == SENTINEL_U32 && &id == b"data" {
            ds64.ok_or(Rf64Error::MissingDs64)?
                .data_size
                .try_into()
                .map_err(|_| Rf64Error::Truncated {
                    what: "data 负载长度超出本机 usize",
                    got: bytes.len(),
                })?
        } else {
            declared as usize
        };

        let payload_end = payload_offset
            .checked_add(effective)
            .ok_or(Rf64Error::Truncated {
                what: "chunk 负载长度 (起始偏移 + 声明长度超出 usize)",
                got: bytes.len(),
            })?;

        chunks.push(ChunkInfo {
            fourcc: id,
            payload_offset,
            payload_len: effective,
        });

        match &id {
            b"ds64" => {
                if declared != Rf64Sizes::PAYLOAD_LEN as u32 {
                    return Err(Rf64Error::BadDs64Len(declared));
                }
                let payload = bytes
                    .get(payload_offset..payload_end)
                    .ok_or_else(|| truncated("ds64 负载"))?;
                ds64 = Rf64Sizes::from_bytes(payload);
            }
            b"fmt " => {
                let payload = bytes
                    .get(payload_offset..payload_end)
                    .ok_or_else(|| truncated("fmt 负载"))?;
                format = Some(parse_fmt_payload(payload, declared)?);
            }
            b"bext" => {
                let payload = bytes
                    .get(payload_offset..payload_end)
                    .ok_or_else(|| truncated("bext 负载"))?;
                bext = Some(Bext::from_bytes(payload)?);
            }
            b"axml" | b"bxml" | b"sxml" | b"chna" => {
                let payload = bytes
                    .get(payload_offset..payload_end)
                    .ok_or_else(|| truncated("ADM 块负载"))?;
                if payload.is_empty() {
                    return Err(Rf64Error::EmptyAdmChunk {
                        chunk: adm_chunk_name(&id),
                    });
                }
                let slot = match &id {
                    b"axml" => &mut adm.axml,
                    b"bxml" => &mut adm.bxml,
                    b"sxml" => &mut adm.sxml,
                    _ => &mut adm.chna,
                };
                if slot.is_some() {
                    return Err(Rf64Error::DuplicateAdmChunk {
                        chunk: adm_chunk_name(&id),
                    });
                }
                *slot = Some(payload.to_vec());
            }
            b"data" => {
                if payload_end > file_len {
                    return Err(Rf64Error::Truncated {
                        what: "data 负载",
                        got: file_len,
                    });
                }
                data = Some((payload_offset, payload_end));
            }
            _ => {}
        }

        cursor = payload_end
            .checked_add(effective % 2)
            .ok_or(Rf64Error::Truncated {
                what: "chunk 负载长度 (补位字节超出 usize)",
                got: bytes.len(),
            })?;
    }

    let format = format.ok_or(Rf64Error::MissingFmt)?;
    let (data_start, data_end) = data.ok_or(Rf64Error::MissingData)?;
    let sizes = ds64.unwrap_or(Rf64Sizes {
        riff_size: file_len.saturating_sub(8) as u64,
        data_size: (data_end - data_start) as u64,
        sample_count: ((data_end - data_start) as u64) / u64::from(format.block_align().max(1)),
    });
    if kind.uses_ds64() && ds64.is_none() {
        return Err(Rf64Error::MissingDs64);
    }

    Ok(ParsedContainer {
        kind,
        format,
        sizes,
        bext,
        adm,
        data: data_start..data_end,
        chunks,
    })
}

/// 四个 ADM fourcc 的可读名；只给解析器里的错误消息用。
fn adm_chunk_name(id: &[u8; 4]) -> &'static str {
    match id {
        b"axml" => "axml",
        b"bxml" => "bxml",
        b"sxml" => "sxml",
        b"chna" => "chna",
        _ => "unknown",
    }
}

/// 解析 `fmt ` 负载（16 或 40 字节）。
fn parse_fmt_payload(payload: &[u8], declared_len: u32) -> Result<PcmFormat, Rf64Error> {
    if payload.len() < 16 {
        return Err(Rf64Error::BadFmtLen(declared_len));
    }
    let tag = le::read_u16(payload, 0).ok_or(Rf64Error::BadFmtLen(declared_len))?;
    let channels = le::read_u16(payload, 2).ok_or(Rf64Error::BadFmtLen(declared_len))?;
    let sample_rate = le::read_u32(payload, 4).ok_or(Rf64Error::BadFmtLen(declared_len))?;
    let bits_per_sample = le::read_u16(payload, 14).ok_or(Rf64Error::BadFmtLen(declared_len))?;
    if channels == 0 {
        return Err(Rf64Error::ZeroChannels);
    }
    if bits_per_sample == 0 {
        return Err(Rf64Error::ZeroBitsPerSample);
    }
    let (is_float, channel_mask) = match tag {
        0x0001 => (false, None),
        0x0003 => (true, None),
        0xFFFE => {
            if payload.len() < 40 {
                return Err(Rf64Error::BadFmtLen(declared_len));
            }
            let mask = le::read_u32(payload, 20).ok_or(Rf64Error::BadFmtLen(declared_len))?;
            let guid: [u8; 16] = payload[24..40].try_into().expect(
                "16 字节：上方 `payload.len() < 40` 守卫已保证 `payload[24..40]` 恰好 16 字节",
            );
            let is_float = if guid == subformat_guid(true) {
                true
            } else if guid == subformat_guid(false) {
                false
            } else {
                return Err(Rf64Error::UnsupportedFormatTag(tag));
            };
            (is_float, Some(mask))
        }
        other => return Err(Rf64Error::UnsupportedFormatTag(other)),
    };
    let valid_bits = if tag == 0xFFFE {
        le::read_u16(payload, 18)
            .filter(|&bits| bits > 0)
            .unwrap_or(bits_per_sample)
    } else {
        bits_per_sample
    };
    let format = PcmFormat {
        channels,
        sample_rate,
        bits_per_sample: valid_bits,
        is_float,
        channel_mask,
    };
    if !format.block_align_fits_u16() {
        return Err(Rf64Error::UnrepresentableBlockAlign {
            channels: format.channels,
            bytes_per_sample: format.bytes_per_sample(),
        });
    }
    Ok(format)
}

/// 从容器字节里抽出每个 chunk 的 fourcc（顺序敏感）。
pub fn chunk_order(bytes: &[u8]) -> Result<Vec<[u8; 4]>, Rf64Error> {
    Ok(parse_container(bytes)?
        .chunks
        .into_iter()
        .map(|c| c.fourcc)
        .collect())
}

/// 把 `(fourcc, payload_len)` 汇总成便于断言的映射。
#[must_use]
pub fn chunk_lengths(chunks: &[ChunkInfo]) -> BTreeMap<String, usize> {
    chunks
        .iter()
        .map(|chunk| {
            (
                String::from_utf8_lossy(&chunk.fourcc).into_owned(),
                chunk.payload_len,
            )
        })
        .collect()
}
