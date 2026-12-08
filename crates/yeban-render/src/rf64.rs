//! 广播级 RF64 / BW64 容器与 BEXT 元数据 [ARCH-FMT-001]。
//!
//! ## 核验过的上游事实（字段表与出处见 `docs/ledger/render-master-notes.md` §1）
//!
//! | 事实 | 核验来源（已实际抓取） |
//! | :--- | :--- |
//! | RF64 顶层 `RF64` 取代 `RIFF`, 大小字段写 `0xFFFF_FFFF` | FFmpeg `libavformat/wavenc.c` `wav_write_header` / `wav_write_trailer` |
//! | `ds64` 紧随 `WAVE` 之后、**在 `fmt ` 之前** | 同上；libsndfile `src/rf64.c` `rf64_write_header` |
//! | `ds64` chunk 大小 = **28**: `u64 riffSize` + `u64 dataSize` + `u64 sampleCount` + `u32 tableLength` | 同两个实现的写入语句逐字对照 |
//! | `ds64` 的 `sampleCount` 是**帧数**（每声道采样数）, 不是"总采样数" | libsndfile 写 `psf->sf.frames`; FFmpeg 由 `maxpts-minpts+last_duration` 换算成帧 |
//! | `data` chunk 的 32 位大小字段写 `0xFFFF_FFFF`, 真实长度在 `ds64` | FFmpeg `avio_wl32(pb, -1)`；libsndfile `BHW4 (0xffffffff)` |
//! | `bext` 固定前缀 **602 字节**: 256+32+32+10+8+8+2+64+190 | ExifTool RIFF 标签表给出的偏移 `0/256/288/320/338/346/348/602` |
//! | `bext` v2 在 UMID 之后插入 5 个 `i16`（响度/真峰/短时/瞬时）, 保留区由 190 缩为 **180**, 总固定长度仍 602 | EBU Tech 3285 的公开检索片段 "180 bytes reserved for extension" |
//! | `WAVE_FORMAT_EXTENSIBLE` 的 `fmt ` 负载 = 40 字节（`cbSize`=22 + validBits + channelMask + 16 字节 GUID） | hound `read_wave_format_extensible`（要求 >=40 且 `cbSize == 22`）; libsndfile `rf64_write_fmt_chunk` |
//! | `KSDATAFORMAT_SUBTYPE_PCM` / `..._IEEE_FLOAT` 的 16 字节 GUID | hound `src/lib.rs` 常量逐字节读取 |
//! | RIFF chunk 长度不含偶数对齐补位字节 | libsndfile `rf64_write_tailer`: `if (psf->dataend & 1) write 1 pad` |
//! | **非 PCM（IEEE 浮点）容器必须带 `fact` chunk**: `u32` 帧数, 位置在 `fmt ` 之后、`bext` 之前 | FFmpeg `libavformat/wavenc.c`: `codecpar->codec_tag != 0x01`（即"非 PCM"）时写 `fact`, `wav->fact_pos` 紧跟 `fmt ` 且在 `bext` 之前, 结尾回填帧数; hound `src/read.rs` 的 `ChunkKind::Fact` 分支引 Rev.3 原文 "All (compressed) non-PCM formats must have a fact chunk. The chunk contains at least one value, the number of samples in the file." |
//!
//! 上面最后一行是**本模块此前的缺口**: [`write_container`] 对浮点负载不写 `fact`。
//! 仓库内还有第二条**独立**证据说明这条 chunk 该写: `examples/support/l1_digest_record.rs`
//! 的 f32 WAV 编码器（本 crate 的 L1 摘要落点, 与 `rf64` 是两份独立实现）写出的头恒定
//! **56 字节** = `RIFF(12) + fmt (8+16) + fact(8+4) + data(8)`, 其中 `fact` 的负载就是帧数。
//! 计数依据: 那条判据的 `wav_bytes = 65592`、`frames = 8192`、`channels = 2`、32f
//! ⇒ 负载 `8192 × 2 × 4 = 65536` 字节, 头部 `65592 − 65536 = 56` 字节。
//!
//! **写 `fact` 不会让它变陈旧**: hound `src/write.rs` 警告"追加写时不会更新 `fact`"。
//! 本模块的写入器是**一次性**的（`for_payload` 在写之前就拿到总帧数, 头部只写一遍,
//! 之后不再 seek 回去改长度）, 因此那条警告在这里不适用。
//!
//! ## 本模块零第三方依赖
//!
//! 只用 `std::io`。因此:
//!
//! - 本机可用 `rustc --edition 2024 --test` 单独验证（含 chunk 顺序、字段值、
//!   `>4GB` 分支、BEXT 往返、读取器回读）;
//! - 普通 RIFF WAV 的**独立第三方读取器验证**放在 `wav.rs`（用 `hound` 读回本模块
//!   写出的文件）, 那是 CI 判据。
//!
//! ## 已知边界（如实登记）
//!
//! - **读取器对任意字节输入都是全函数**（上一轮加固）：chunk 循环的"起点 + 声明长度"
//!   一律 `checked_add`，`PcmFormat::block_align` / `byte_rate` 一律饱和，
//!   `parse_fmt_payload` 另外把放不进 `nBlockAlign` 的声道布局判为
//!   [`Rf64Error::UnrepresentableBlockAlign`]。判据是破坏扫描（三种容器各一遍）与
//!   三条超大声明长度。
//! - **写入器只写自己读得回的容器**（本轮加固）：[`ContainerPlan::validate`] 把两类
//!   "读取器必然拒绝"的计划挡在**任何字节落盘之前** —— `fmt ` 的声道数为 0、帧对齐放不
//!   进 `u16`（判定与读取器**共用** [`PcmFormat::block_align_fits_u16`]），以及 `bext`
//!   文本字段含 NUL（读取器在第一个 NUL 处截断）。修复前 `write_container` 对这两类计划
//!   返回 `Ok(())` 并写出完整字节, 调用方拿到的是一个本 crate 自己读不回来的交付物;
//!   判据是 `a_format_the_writer_accepts_the_reader_reads_back_identically` 与
//!   `a_bext_text_field_that_cannot_round_trip_is_refused_before_any_byte`。
//!   [`ContainerPlan::header_bytes`] 仍然信任计划（它没有 `Result` 出口）, 因此直接用它
//!   拼文件的调用方要先过 `validate()`。
//! - **写入点还要把负载长度与声明的 `data` 长度对齐**（本轮新增）：这两条长度有两个
//!   独立来源（计划里的 [`Rf64Sizes::data_size`] 与 `payload.len()`），不一致时
//!   修复前的 `write_container` 照样返回 `Ok(())` —— 声明偏长则本 crate 的读取器
//!   报 `Truncated`，声明偏短则读取器**静默丢掉尾巴**。判据是
//!   `the_payload_length_must_match_the_declared_data_length`。
//! - **`sample_rate == 0` 也被拒绝**（本轮新增，来源是 crate 内与 [`crate::wav`] 的
//!   分歧）：本模块的读取器**读得回**零采样率 —— 它产出的是外部解码器打不开的
//!   `nAvgBytesPerSec = 0` 容器，而同一个 crate 走 `hound` 的写入器
//!   （[`crate::wav::check_container_fields`]）早已拒绝它。判据是
//!   `a_zero_sample_rate_is_refused_before_any_byte`。
//! - **`bits_per_sample == 0` 也被拒绝**（本轮新增，与上一行同族的第三个"零分母字段"）：
//!   `PcmFormat::bytes_per_sample` 对 0 位给 0，于是 `fmt ` 会同时声明
//!   `nBlockAlign = 0` 与 `nAvgBytesPerSec = 0` —— 合规解码器按 `nBlockAlign` 求帧数
//!   就是除零。同一个 crate 走 `hound` 的写入器（[`crate::wav::check_container_fields`]）
//!   早已把它判为 `UnsupportedDepth(0)`。本模块的**读取器**此前也接受它，并把 `data` 的
//!   **字节数**当成帧数（`data_size` 除以被 `max(1)` 兜住的 `nBlockAlign`）；两侧现在
//!   共用同一个拒绝 [`Rf64Error::ZeroBitsPerSample`]。判据是
//!   `a_zero_bit_depth_is_refused_before_any_byte`（容器侧）与
//!   `the_two_writers_in_this_crate_agree_on_a_zero_bit_depth`（两条写入器之间）。
//! - 只实现 `bext` 版本 1 与 2 的读写; 1997 年的 v0 布局未核验, 读到即返回
//!   [`Rf64Error::UnsupportedBextVersion`], 登记为 `pending`。**写入器与读取器的
//!   接受集现在是同一个** `{1, 2}`: [`Bext::to_bytes`] 对 v0 **与 v≥3** 都拒绝
//!   （修复前只有下界, 于是 `version = 3` 会被照写进文件, 而本 crate 自己读不回来;
//!   判据是 `every_version_the_writer_accepts_round_trips` 与
//!   `the_writer_refuses_a_version_the_reader_cannot_read`）。**并且这个接受集要在
//!   [`ContainerPlan::validate`] 这一层也成立**（本轮补上）: 一个带着 v≥3、或版本与
//!   响度块矛盾（v2 缺响度 / v1 带响度）的 `bext` 的计划, 此前 `validate` 返回 `Ok(())`
//!   而 [`write_container`] 在 `Bext::to_bytes` 的 `assert!` 上 **panic**
//!   （release 与本机实测的字面读数: `validate() = Ok(()) -> write_container = PANIC`,
//!   写出 0 字节; debug 构建下连 [`ContainerPlan::for_payload`] 末尾的自洽检查都会
//!   panic）。判据是 `every_bext_shape_the_writer_accepts_the_reader_reads_back`。
//!   **文本字段的取值也是同一个
//!   接受集**: 含 NUL 的 `Description` / `Originator` / `OriginatorReference` /
//!   `OriginationDate` / `OriginationTime` 与以 NUL 结尾的 `CodingHistory` 都被拒绝
//!   （读取器读回的不是同一个字符串, 见 [`Bext::field_that_does_not_round_trip`]）。
//! - BW64 的 `axml`/`bxml`/`sxml`/`chna` 四个 ADM 块由 [`AdmMetadata`] 承载：
//!   给出负载就按 BS.2088 顺序（`axml` → `bxml` → `sxml` → `chna`）写在 `bext`/`data`
//!   之前，读取器逐字节读回；没有负载就不写这些块（不是完整 BS.2088 文件，但
//!   没有伪造空块）。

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
///
/// FFmpeg 与 hound 的实现里这个字段都是一个 `u32`（`avio_wl32` / `read_le_u32`）。
pub const FACT_PAYLOAD_LEN: usize = 4;

/// 写进 `fact` chunk 的 `u32` 帧数 [ARCH-FMT-001]。
///
/// `sample_count` 是**帧数**（每声道采样数）, 与 [`Rf64Sizes::sample_count`] 同口径。
/// 严格小于 [`SENTINEL_U32`] 时直接写原值。
///
/// 取到 [`SENTINEL_U32`] 或更大时改写哨兵: 那个值在 `fact` 里已经是"未知/看 `ds64`"的
/// 记号, 把它**同时**当成一个精确计数会让两种含义无法区分。代价是"帧数恰好等于
/// `0xFFFF_FFFF`"这一格与哨兵重合 —— 这是 `u32` 字段借满值当哨兵的固有代价,
/// 不是本函数的取舍（FFmpeg 的判据是 `number_of_samples > UINT32_MAX`, 在那一格
/// 同样写出 `0xFFFF_FFFF`）。
///
/// 能取到哨兵分支只可能是 `RF64`/`BW64` —— `sample_count ≥ 0xFFFF_FFFF` 且浮点每样本
/// 至少 1 字节 ⇒ 负载**至少** 4 294 967 295 字节, 加上任何头部都超过 `data` 的 32 位
/// 上限, `for_payload` 必然升级到带 `ds64` 的容器, 而真值就写在 `ds64.sampleCount` 里。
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
    ///
    /// **饱和**而不是回绕：`nBlockAlign` 在 `fmt ` 里是 `u16` 字段，而 `channels`
    /// 与 `bits_per_sample` 都来自文件或调用方，未受约束。本机实测：不饱和时
    /// `channels = 0xFFFF` 与 32-bit 的乘积在 debug 下 panic（`attempt to multiply
    /// with overflow`）。解析器另外会把"放不下"的布局判为
    /// [`Rf64Error::UnrepresentableBlockAlign`]，因此饱和值只会出现在**构造期**
    /// 由调用方给出的畸形格式上。
    #[must_use]
    pub const fn block_align(&self) -> u16 {
        self.channels.saturating_mul(self.bytes_per_sample())
    }

    /// 真实的帧对齐（`channels × bytes_per_sample`）能否装进 `fmt ` 的 `u16`
    /// `nBlockAlign` 字段。
    ///
    /// 这是**读取器与写入器共用的唯一谓词**：读取器
    /// （`parse_fmt_payload`）对"装不下"的布局返回
    /// [`Rf64Error::UnrepresentableBlockAlign`]，写入器
    /// （[`ContainerPlan::validate`]）对同一个谓词为假的计划在写任何字节之前拒绝。
    /// 两处各写一遍乘法就会漂移 —— 而漂移的后果正是"写入器写出一个读取器读不回的
    /// 容器"（见 [`ContainerPlan::validate`] 的文档）。
    ///
    /// 与 [`Self::block_align`] 的分工：那个是**写入用的饱和值**（永远不会回绕），
    /// 这个是**可表示性判定**（饱和恰恰说明不可表示）。
    #[must_use]
    pub const fn block_align_fits_u16(&self) -> bool {
        let exact = (self.channels as u32) * (self.bytes_per_sample() as u32);
        exact <= u16::MAX as u32
    }

    /// 每秒字节数（`nAvgBytesPerSec`）。与 [`Self::block_align`] 同源，同样**饱和**：
    /// `nAvgBytesPerSec` 是 `u32` 字段，而采样率与帧对齐都未受约束。
    #[must_use]
    pub const fn byte_rate(&self) -> u32 {
        self.sample_rate.saturating_mul(self.block_align() as u32)
    }

    /// 是否必须使用 `WAVE_FORMAT_EXTENSIBLE`。
    ///
    /// 单/双声道且未指定掩码时用普通的 `WAVE_FORMAT_PCM` /
    /// `WAVE_FORMAT_IEEE_FLOAT`（16 字节 `fmt `）; 其余情况用 EXTENSIBLE
    /// （40 字节 `fmt `）, 与 libsndfile/hound 的选择一致。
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
            // WAVEFORMATEXTENSIBLE 的其余部分。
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
///
/// 未列出的声道数返回 0, 即"无映射"（direct out）—— 这是**回退**, 不是猜测:
/// libsndfile 对未列出的声道数同样写 0。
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
///
/// 字节序列取自 hound `src/lib.rs` 的同名常量（已逐字节核对）。
#[must_use]
pub const fn subformat_guid(is_float: bool) -> [u8; 16] {
    let first = if is_float { 0x03 } else { 0x01 };
    [
        first, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b,
        0x71,
    ]
}

/// `bext` 的 EBU R128 响度字段（版本 2）[ARCH-FMT-001]。
///
/// 单位: 除 `max_true_peak_level` 是 0.01 dBTP 外, 其余均为 **0.01 LUFS**。
/// 缩放由 [`Self::from_lufs`] / [`Self::from_dbtp`] 固定, 不由调用方手算。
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
    ///
    /// # 规范缺口（已在 notes 登记为 needs）
    ///
    /// EBU Tech 3285 的 PDF 在本机不可机读（`web_fetch` 拒绝 `application/pdf`）,
    /// 因此 v2 响度字段的"未知"哨兵没有从权威原文核验到。这里取 `i16::MIN`
    /// （`0x8000`）—— 它在 0.01 LUFS 刻度上远离任何真实测量值, 且不会被误读成
    /// 一个合法读数。**需要人类按 EBU Tech 3285 s5 附录裁决**后再定稿。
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
///
/// 文字字段是定长 NUL 填充的字节串（规范未规定字符集; 这里按 ASCII/UTF-8 写入）。
/// 超长时**丢弃**多余部分, 不 panic; 但截断点落在**字符边界**上, 以免把一个多字节
/// 字符切成两半 —— 见 `push_fixed`。代价是最多少写一个字符, 字段的其余字节仍补 0。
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
    /// 当日采样计数。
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
///
/// BWF 的编码历史是一串逗号分隔的 `键=值`（`A=` 算法、`F=` 采样率 Hz、
/// `W=` 字长 bit、`M=` 声道、`T=` 自由文本）。**每一项都是可选的** —— 因此
/// "构造时还不知道的项"的正确写法是**省略**, 绝不是写一个 `<sample_rate>`
/// 这样的**占位符字面量**: 那会让文件声称它的采样率是一个尖括号标记。
///
/// 本 crate 里 `A=PCM` 与 `M=stereo` 是工程级选择（母带导出恒为立体声, 见
/// [`crate::mastering::MasterExportError::NotStereo`]）, `T=Yeban` 是发起者标记;
/// 只有 `F=` 与 `W=` 依赖导出格式, 因此在拿到格式前省略。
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
///
/// # 口径（核验过的上游事实）
///
/// ExifTool 的 RIFF 标签表把 `TimeReference`（`bext` 偏移 338）标为
/// "(first sample count since midnight)" —— 即"从当日零点到**首个采样点**之间的
/// **采样数**"。因此换算只有一次乘法:
///
/// ```text
/// TimeReference = (时·3600 + 分·60 + 秒) · 采样率
/// ```
///
/// 这里的"秒"是**整秒**。`bext` 没有小数秒字段, 而它的兄弟字段
/// `OriginationTime` 也是 8 字符的 `HH:MM:SS`, 所以本函数接受什么粒度就写什么粒度,
/// **不**把毫秒偷偷乘进去。
///
/// # 为什么返回 `Option` 而不是回落到 0
///
/// `TimeReference = 0` 是一个**合法值**, 它的含义是"首个采样点在当日零点"。
/// 因此"时间码写错了"绝不能回落成 0 —— 那正是本模块已在 `CodingHistory` 上禁止过的
/// 占位符做法（见私有函数 `coding_history` 的注释）: 文件会声称一件没发生的事。
/// 时间码不合语法时本函数返回 `None`, 由调用方决定拒绝还是显式用 0。
///
/// 小时 / 分钟必须 `< 60`, 秒必须 `< 60`, **小时还必须 `< 24`** —— 参照点是"当日
/// 零点", 而一天只有 24 小时, 因此 `25:00:00` 不是时刻（它是 1 天又 1 小时, 写进
/// `TimeReference` 就与"当日零点"这个定义自相矛盾）。
///
/// # 整串必须恰好是 `HH:MM:SS`: 每个字段**恰好两位 ASCII 数字**
///
/// 这条比"能算出一个数"严, 而它的来源是**返回值的去处**: 同一个字符串还会被
/// [`Bext::for_project_with_timecode`] 原样写进 `OriginationTime`（偏移 330 的
/// **8 字节** `HH:MM:SS` 字段）。`"1:2:3"` 能算出一个数（`1·3600 + 2·60 + 3` = 3723 秒）,
/// 但它写进那个字段后留下的字节是 `31 3A 32 3A 33 00 00 00` —— 一个 NUL 补位的
/// 5 字符串, 不是 ASCII `HH:MM:SS`。本机实测（修复前）:
///
/// ```text
/// time_reference_samples("1:2:3",      48_000) -> Some(178704000)
/// time_reference_samples("1:02:03",    48_000) -> Some(178704000)
/// time_reference_samples("+1:02:03",   48_000) -> Some(178704000)
/// time_reference_samples("001:02:03",  48_000) -> Some(178704000)
/// ```
///
/// 四者都被接受。因此本函数按 ASCII 的十进制数字**逐字节**解析（私有函数
/// `two_digit_field`）, 而不是交给 `str::parse`：后者接受 `1`、`+1`、`001`
/// 这些写法, 它们都算得出一个秒数, 却都不是一个合法的 `HH:MM:SS` 字段。判据是
/// `a_timecode_field_must_be_exactly_two_ascii_digits`（它同时钉住"写进
/// `OriginationTime` 的串恒为 8 字节 `HH:MM:SS`"这条后果）。
///
/// 本函数是纯整数运算（IEEE 精确类, 见 `docs/adr/ADR-0001` 的裁决口径）, 不碰浮点,
/// 因此跨架构逐位相同。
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
///
/// 为什么不是 `field.parse::<u64>()`: 它接受 `"1"` / `"+1"` / `"001"` 这些
/// **不是** `OriginationTime` 那种 8 字节 ASCII `HH:MM:SS` 的写法。本函数的返回值会
/// 被 [`Bext::for_project_with_timecode`] 写进定长字段, 因此"能算出一个数"不等于
/// "写出来是一个合法字段"（见 [`time_reference_samples`] 的实测表）。
///
/// 位宽检查先于数值检查: 返回的值因此恒在 `0..=99`, 调用方不需要再防溢出。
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
    ///
    /// # 映射裁决（不是发明的字段）
    ///
    /// [ARCH-FMT-001] 要求 `bext` 内嵌"工程 ULID 全局唯一标识", 但 EBU Tech 3285
    /// 的 `bext` **没有** ULID 字段。可用的 32 字节 `OriginatorReference` 是唯一
    /// 长度放得下 26 字符 ULID 的自由文本字段, 因此选它承载, 并登记在 notes 的
    /// `needs`: 若后续引入 `axml`（BS.2088 的 `<ULID>` 元素是更规范的落点），
    /// 应改为写 `axml` 同时保留 `OriginatorReference` 以向后兼容。
    ///
    /// # `CodingHistory`
    ///
    /// 本函数在构造时**不知道**采样率与字长, 因此它的编码历史是
    /// `A=PCM,M=stereo,T=Yeban` —— 只写已知项, **不写占位符**。
    /// 需要把 `F=`/`W=` 一并写进交付文件的调用方用
    /// [`Self::for_project_with_format`]。
    ///
    /// # `TimeReference`（本函数的默认值是 0, 且这是一个**声明**）
    ///
    /// 本函数把 `TimeReference`（首个采样点距当日零点的**采样数**）留在
    /// [`Self::default`] 的 `0`。0 在 BWF 里是一个合法读数, 它的含义是
    /// "首个采样点在当日零点" —— 对一个从工程起点（tick 0）导出的母带而言,
    /// 这正是本 crate 现有调用方的情形（数据模型里没有会话起始时间码字段,
    /// 见 `docs/ledger/render-master-notes.md` 的 `needs`）。
    ///
    /// **调用方若知道起始时间码, 不要用本函数再手改字段** —— 用
    /// [`Self::for_project_with_timecode`], 它把时间码、`OriginationTime` 与
    /// `TimeReference` 一起写, 三者不会互相矛盾。
    #[must_use]
    pub fn for_project(ulid: &str, origination_date: &str, origination_time: &str) -> Self {
        Self {
            originator: "Yeban DAW".to_owned(),
            originator_reference: ulid.to_owned(),
            origination_date: origination_date.to_owned(),
            origination_time: origination_time.to_owned(),
            version: 2,
            // 导出时尚未测量响度: 按哨兵 `UNKNOWN` 写入, 而不是写一个 0.0 LUFS 的假读数。
            // 母带链测出真值后应改写这些字段 (见 `Loudness::from_lufs` / `from_dbtp`)。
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
    ///
    /// # 与 `for_project` 的唯一差别
    ///
    /// `A=PCM,F=<sampling frequency>,W=<word length>,M=stereo,T=Yeban`。
    /// `F=` 与 `W=` 取自**调用方实际会写出的**格式（`sample_rate` 是 Hz,
    /// `bits_per_sample` 是位）。模板函数 `for_project` 在构造时并不知道这两项,
    /// 因此它只能给出不带 `F=`/`W=` 的诚实子集; 想要完整编码历史的调用方用本函数。
    ///
    /// # 为什么要单独一个入口（实测的缺口）
    ///
    /// 导出路径上唯一知道格式的地方就是导出调用本身。本 crate 的两条下游都因此
    /// 被迫在**别处**手工拼这条字符串, 例如
    /// `crates/yeban-mcp/src/domain/render.rs:1279` 自己 `format!` 了一份
    /// （并在注释里点名 `for_project` 的编码历史"是模板字符串(带 `<sample_rate>`
    /// 字面量)"）。把"真实参数"这一档做成 crate 自己的构造器, 下游就不必各自复刻。
    ///
    /// 参数**不做校验**: 本函数无法知道 `bits_per_sample` 是否是一个本 crate 能写出的
    /// 位深, 它只如实转录调用方声称的格式（与 [`PcmFormat`] 一样不设白名单）。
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
    /// `TimeReference`。
    ///
    /// `start_timecode` 是 `HH:MM:SS`。它同时被写进两个字段, 因此不可能互相矛盾:
    ///
    /// - `OriginationTime`（偏移 330, 8 字符 ASCII）—— `bext` 的**定长**字段;
    /// - `TimeReference`（偏移 338, `u64`）—— 换算见 [`time_reference_samples`]。
    ///
    /// # 这是 [ARCH-FMT-001] 三项里唯一没有**构造器落点**的那一项
    ///
    /// > 完整内嵌广播级 `bext` (Broadcast Extension) 元数据块（**录制起始时间码**、
    /// > 响度元数据 EBU R128、工程 ULID 全局唯一标识）
    /// > —— `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §5.2（现位于第 461 行）
    ///
    /// 三项里"响度"由 [`Self::for_project`] 的响度哨兵 + 母带链的实测改写承载,
    /// "ULID"由 `OriginatorReference` 承载（映射裁决见 [`Self::for_project`]）,
    /// 而"录制起始时间码"此前**没有构造器写过**: [`Self::for_project`] 与
    /// [`Self::for_project_with_format`] 都把 [`Self::time_reference`] 留在
    /// [`Self::default`] 的 `0`, 于是文件一边声称发起时间是 `13:37:00`、一边声称
    /// 首个采样点在当日零点。本函数补上这个落点。
    ///
    /// **本函数不改写既有构造器**（那会改变下游交付文件的字节, 而"起始时间码"至今没有
    /// 数据模型字段, 见 `docs/ledger/render-master-notes.md` 的 `needs`）。想知道起始
    /// 时间码的调用方换用本函数; 仍用 `for_project` 的调用方继续得到 `0`（它也是
    /// [`Self::for_project`] 文档里那条**声明**）。
    ///
    /// # Errors
    ///
    /// `start_timecode` 不合 `HH:MM:SS` 语法（或时/分/秒越界）⇒
    /// [`Rf64Error::BadStartTimecode`]。**不**回落成 0: 见
    /// [`time_reference_samples`] 的"为什么返回 `Option` 而不是回落到 0"。
    /// `sample_rate == 0` 是合法的（换算结果 0）, 由调用方按格式约束负责。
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
    ///
    /// **版本 1 与版本 2 都是 602 字节**: 版本 2 把 190 字节保留区缩为 180 字节,
    /// 腾出的 10 字节正好放 5 个 `i16` 响度字段, 总长不变。这一点由两条独立事实
    /// 互证 —— ExifTool 的 RIFF 表把 `CodingHistory` 恒定标在偏移 602,
    /// 而 EBU Tech 3285 的补充说明写的是 "180 bytes reserved for extension"。
    #[must_use]
    pub const fn fixed_len(&self) -> usize {
        BEXT_FIXED_LEN
    }

    /// [`Self::to_bytes`] 会写出的负载长度（`fixed_len()` + `CodingHistory` 的字节数,
    /// 长度为奇数时再加 1 字节 NUL 终止符）。
    ///
    /// **负载长度恒为偶数**: 固定前缀 602 是偶数, 而奇数长度的 `CodingHistory`
    /// 会在末尾补一个 NUL 并**计入 chunk 长度**（见 [`Self::to_bytes`]）。这样 `bext`
    /// 永远不需要 chunk **外**的 RIFF 补位字节 —— hound 3.5.1 跳过未知 chunk 时
    /// 不跳补位字节, 会把那个 0 当成下一个 chunk 头的第一个字节, 实测报
    /// `Failed to read enough bytes.`。判据是
    /// `an_odd_coding_history_stays_readable_by_a_third_party_reader`。
    ///
    /// 这是**纯算术**的读数, 与 `to_bytes` 末尾的 `debug_assert_eq!` 同一口径。
    /// [`ContainerPlan::for_payload`] 用它算头部长度, 因此**不需要**在那里调用
    /// `to_bytes` —— 后者对畸形的块会 panic, 而"头部有多长"这个问题不该顺带回答
    /// "这个块能不能写"（那由 [`ContainerPlan::validate`] 回答, 出口是 `Result`）。
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        // 602 是偶数 ⇒ 总长的奇偶就是 CodingHistory 的奇偶。
        let history = self.coding_history.len();
        self.fixed_len() + history + (history % 2)
    }

    /// 编码为 `bext` chunk 的负载（固定前缀 + coding history）。
    ///
    /// # Panics
    ///
    /// `version` 不在 `{1, 2}` 里、`version == 2 && loudness.is_none()`, 以及
    /// `version == 1 && loudness.is_some()` 时 panic —— 这些是**调用方的构造错误**,
    /// 静默写一个自相矛盾的 chunk 会让下游解析器读到垃圾。
    ///
    /// # 写入器只写 [`Self::from_bytes`] 读得回的版本
    ///
    /// 上界与下界都是必需的, 而且必须是**同一个**集合 `{1, 2}`。修复前只有下界
    /// （`version >= 1`）, 于是 `version = 3` / `4` 会被照原样写进文件 —— 本机实测:
    /// `to_bytes` 写出的 `version` 字段就是 3, 而同一份字节交给 [`Self::from_bytes`]
    /// 得到 [`Rf64Error::UnsupportedBextVersion`]。导出器因此能产出一个**本 crate
    /// 自己读不回来**的容器, 而调用方拿到的是成功。判据是
    /// `the_writer_refuses_a_version_the_reader_cannot_read`; 导出路径上的对应落点是
    /// [`crate::mastering::MasterExportError::UnsupportedBextVersion`]。
    ///
    /// # 文本字段里含 NUL 也 panic（写入器只写读取器读得回同一个值的块）
    ///
    /// 五个定长文本字段是 **NUL 补位**的定长字段, `CodingHistory` 是变长字段而读取器
    /// 会裁掉它的尾随 NUL（长度为奇数时写入器自己补的那个终止符也是 `0`,
    /// 两者在字节层无法区分）。
    /// 因此一个**含 NUL** 的取值在这个编码里**无法表示**: [`Self::from_bytes`] 的读取在
    /// 第一个 NUL 处停止, 于是"写出去的值"与"读回来的值"不是同一个字符串。
    /// 本机实测（修复前, 六种形态各自都是这一结果）:
    ///
    /// ```text
    /// Description      "a\0b"        -> 读回 "a"      (往返不等)
    /// Originator       "Yeban\0DAW"  -> 读回 "Yeban"  (往返不等)
    /// OriginationTime  "13\0:37:00"  -> 读回 "13"     (往返不等)
    /// CodingHistory    "A=PCM\0"     -> 读回 "A=PCM"  (往返不等, 尾随 NUL 被裁掉)
    /// ```
    ///
    /// 判定落在纯函数 [`Self::field_that_does_not_round_trip`]（判据可以直接读它）;
    /// 导出路径上的落点是
    /// [`crate::mastering::MasterExportError::UnrepresentableBextField`]。
    /// 这是私有函数 `push_fixed` 那条"截断点必须落在字符边界上"的同一条纪律的另一半:
    /// **写入器不静默改写调用方给的字段值**。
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
            // NUL 终止符计入负载, 使 chunk 长度恒偶: 见 `encoded_len` 的注释
            // （第三方读取器的奇数补位缺陷）。读取器会把尾随 NUL 裁掉, 往返不变。
            out.push(0);
        }
        debug_assert_eq!(out.len(), self.encoded_len());
        out
    }

    /// 第一个**读不回同一个值**的文本字段名; 全部字段都能往返 ⇒ `None`。
    ///
    /// # 判定规则（与 [`Self::from_bytes`] 的读取规则一一对应）
    ///
    /// | 字段 | 不能往返的取值 |
    /// | :--- | :--- |
    /// | `Description` / `Originator` / `OriginatorReference` / `OriginationDate` / `OriginationTime` | 含 NUL（读取器在第一个 NUL 处停止, 其余字节读不回来） |
    /// | `CodingHistory` | **以 NUL 结尾**（读取器的 `trim_end_matches('\0')` 会裁掉它; 中间的 NUL 不受影响） |
    ///
    /// 除这些文本字段之外的字节（`TimeReference` / `Version` / `UMID` / 响度块）都是
    /// 二进制字段, 不存在这条问题。
    ///
    /// # 为什么只查"读取器真的会读丢"的形态
    ///
    /// 定长字段的**超长截断**是**有意的**（见私有函数 `push_fixed`: 字段宽 256/32/32/10/8 字节,
    /// 写不下的部分按字符边界丢掉）, 因此它不在这里; 而 `CodingHistory` 的**尾随** NUL
    /// 是另一个来源: 读取器必须裁掉它, 因为长度为奇数时写入器会在负载末尾补一个 `0`
    /// （NUL 终止符, 让 chunk 长度恒偶）。于是"调用方给的尾随 NUL"与"写入器的终止符"
    /// 在字节层无法区分, 只能拒绝前者。
    ///
    /// 返回**字段名**而不是 `bool`: 调用方（导出错误、判据）要能点名是哪个字段。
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
    ///
    /// 只接受版本 1 与 2; 其他版本返回 [`Rf64Error::UnsupportedBextVersion`]。
    ///
    /// # Errors
    ///
    /// 负载过短或版本不受支持。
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
///
/// 截断点必须落在**字符边界**上, 不能落在任意字节位置上。字段宽的单位是字节, 而按
/// 字节硬截会把一个多字节 UTF-8 序列从中间切断 —— 实测: `"→"`（`E2 86 92`, 3 字节）
/// 重复 200 次写进 256 字节的 `Description` 时, 第 256 字节是**孤立的前导字节**
/// `E2`, 那一段字节不是合法文本; 读回来时 [`Bext::from_bytes`] 的 `from_utf8_lossy`
/// 只能把它换成 U+FFFD, 于是"写出去的名字"与"读回来的名字"不是同一个字符串。
///
/// 因此这里取**不超过 `width` 的最大字符边界**: 代价是最多少写一个字符（剩下的字节
/// 补 0）, 换来字段的有效区始终是合法 UTF-8。纯 ASCII 输入不受影响 —— 每个字节都是
/// 字符边界 —— 因此既有的 ASCII 产物**逐字节不变**, 仍恰好占满 `width`。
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
///
/// 四个块各自是**可选**的：调用方手里有什么就写什么，缺的块不写。全部为 `None`
/// 时 [`ContainerPlan`] 的输出与引入本结构之前**逐字节相同**（`adm` 空 ⇒ 0 个 chunk）。
///
/// 负载按**原始字节**保存：`axml` / `bxml` / `sxml` 是 XML（其中 `bxml` 可以是
/// MPEG-H 的二进制 XML），`chna` 是 BS.2088 定义的二进制声道分配表。本层不解析、
/// 不改写它们，只负责原样写入、原样读回。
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
    ///
    /// # Errors
    ///
    /// 某个给出的块负载为 0 字节 ⇒ [`Rf64Error::EmptyAdmChunk`]。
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
    ///
    /// 空 ⇒ 不写任何 ADM chunk，产出的字节与引入本字段之前**逐字节相同**。
    pub adm: AdmMetadata,
}

impl ContainerPlan {
    /// 按负载长度与帧数构造计划, 并在超过 4 GiB 时自动切到 RF64。
    ///
    /// `preferred` 是"如果放得下就用它"; 放不下时升到 [`ContainerKind::Rf64`]
    /// （RF64 比 RIFF 多 36 字节头, 因此升级不会让长度回落到 4 GiB 以内）。
    ///
    /// 这就是 [ROAD-M4-006] "超过 4GB 时走 RF64 分支"的可测形式: 传入一个
    /// **假想**的大 `payload_len` 即可, 不需要真的写 4 GiB。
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
    ///
    /// `adm` 为空 ⇒ 与 [`Self::for_payload`] 逐字节相同。非空而 `preferred` 不是
    /// [`ContainerKind::Bw64`] ⇒ 计划不可写（[`Self::validate`] 返回
    /// [`Rf64Error::AdmRequiresBw64`]），⛔ 不会写进 RIFF/RF64。
    #[must_use]
    pub fn for_payload_with_adm(
        preferred: ContainerKind,
        format: PcmFormat,
        payload_len: u64,
        frame_count: u64,
        bext: Option<Bext>,
        adm: AdmMetadata,
    ) -> Self {
        // chunk 的总占用 = 8 (头) + 负载 + 必要的偶数补位字节。
        let fmt_total = chunk_total(format.fmt_payload().len());
        // 非 PCM（浮点）必须带 `fact` —— 见模块头的核验表。整数 PCM 不写它:
        // FFmpeg 的条件就是 `codec_tag != 0x01`, 而 PCM 的 `fact` 是冗余的
        // （hound `src/write.rs` 的原话: "For all the formats that Hound can write,
        // the fact chunk is redundant"）。
        let fact_total = if format.is_float {
            chunk_total(FACT_PAYLOAD_LEN)
        } else {
            0
        };
        // 头部长度用**算术**算, 不调 `Bext::to_bytes` —— 后者对畸形的 `bext` 块会
        // panic（见它的 `# Panics`）。头部长度算术不该把"这个块能不能写"提前引爆:
        // 一个不可写的块现在能构造出计划, 再由 [`Self::validate`] 在**写任何字节之前**
        // 明确拒绝。`Bext::encoded_len` 与 `to_bytes` 的 `debug_assert_eq!` 同一口径。
        let bext_total = bext
            .as_ref()
            .map_or(0, |block| chunk_total(block.encoded_len()));
        let adm_total = adm.encoded_len();
        let header_no_ds64 = 12 + fmt_total + fact_total + adm_total + bext_total + 8;
        // RIFF 的长度字段包含 chunk 之间的偶数补位字节, 因此 data 负载的补位也要算进去。
        //
        // 与读取器同一族的纪律: 这一段全部用**饱和**加法。`payload_len` 是调用方给的
        // `u64`, `u64::MAX` 附近的输入会让 `payload_len + (payload_len % 2)` 在 debug 下
        // panic、在 release 下回绕。饱和之后 `for_payload` 对**任意** `u64` 都是全函数
        // （判据 `an_impossible_payload_length_saturates_instead_of_panicking`）;
        // 真实调用只传得出实际负载长度, 因此这条只影响畸形输入。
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
        // 头部长度自洽性只在**可写**的计划上要求: 一个 [`Self::validate`] 拒绝的计划
        // 会被 `write_container` 在写任何字节之前拒绝, 它的头部长度算得对不对无关紧要
        // —— 而 `header_bytes` 对畸形 `bext` 字段会 panic（`to_bytes` 的既有纪律）,
        // 那条 panic 不该在这里被当成"长度算错了"。
        debug_assert!(
            plan.validate().is_err() || plan.header_bytes().len() == header_len,
            "头部长度计算必须与实际写出的字节数一致"
        );
        plan
    }

    /// 这份计划写出的容器, 本 crate 的读取器是否读得回来。
    ///
    /// # 为什么写入器需要这一条（实测的缺口）
    ///
    /// [`Self::for_payload`] 对格式**不做校验**（它的返回值不是 `Result`）, 于是
    /// 修复前 [`write_container`] 会为一个读取器**必然拒绝**的 `fmt ` 写出完整的容器
    /// 并返回 `Ok(())` —— 调用方拿到成功, 交付物却是一个本 crate 自己读不回来的文件。
    /// 本机实测（判据
    /// `a_format_the_writer_accepts_the_reader_reads_back_identically` 的输入网格,
    /// 每种格式都真的调 `write_container` 再调 `parse_container`）:
    ///
    /// ```text
    /// channels = 0    bits = 16 -> write_container Ok(写出 52 字节), parse_container Err(ZeroChannels)
    /// channels = 0xFFFF bits = 32 -> write_container Ok(写出 76 字节), parse_container Err(UnrepresentableBlockAlign { .. })
    /// bext Description = "a\0b" -> write_container Ok(写出 662 字节), 读回的 Description 是 "a"
    /// ```
    ///
    /// 两类拒绝**就是**读取器的两个既有变体（当初为读取器写的）:
    ///
    /// 1. `channels == 0` ⇒ [`Rf64Error::ZeroChannels`];
    /// 2. 帧对齐放不进 `u16` ⇒ [`Rf64Error::UnrepresentableBlockAlign`], 判定走
    ///    [`PcmFormat::block_align_fits_u16`] —— 与读取器**共用同一个谓词**;
    /// 3. `bext` 文本字段含 NUL ⇒ [`Rf64Error::UnrepresentableBextField`]
    ///    （读取器读回的不是同一个字符串, 见
    ///    [`Bext::field_that_does_not_round_trip`]）。
    ///
    /// # 第四类: `sample_rate == 0`（本轮补上, 来源是 crate 内两条写入器的分歧）
    ///
    /// 前三类都是"本 crate 的读取器会拒绝"。第四类不同, 它的来源是 [`crate::wav`]:
    /// 同一个 crate 的**另一条**写入器 `write_plain_wav` 走 `hound`, 而
    /// [`crate::wav::check_container_fields`] 明确拒绝 `sample_rate == 0`, 文档里写明
    /// 理由是 "hound 写 `nBlockAlign` 时 **现位于第 332 行**做
    /// `bytes_per_sec / spec.sample_rate`, 除数为 0 ⇒ panic"。本模块的
    /// [`Self::byte_rate`] 是**饱和**乘法而不是除法, 因此不会 panic —— 它写出
    /// `nAvgBytesPerSec = 0` 的 `fmt `, 一个任何符合规范的解码器都打不开的容器。
    /// 本机实测（修复前, 判据
    /// `a_zero_sample_rate_is_refused_before_any_byte`）:
    ///
    /// ```text
    /// RIFF ch=2 bits=16 rate=0 -> validate Ok(()), write_container Ok(写出 60 字节), parse_container Ok(sample_rate = 0)
    /// ```
    ///
    /// 即本 crate 的读取器**读得回来**, 所以这一条不是对称性判据, 而是"同一 crate 的
    /// 两条写入器不得对同一个显然不可用的格式给出两个判决"。
    ///
    /// # 第五类: `bits_per_sample == 0`（本轮补上, 与上一类同一个来源）
    ///
    /// [`PcmFormat::bytes_per_sample`] 对 0 位给 0, 于是 `nBlockAlign` 与
    /// `nAvgBytesPerSec` 都被写成 0 —— 又是一个"合规解码器按 `nBlockAlign` 求帧数就是
    /// 除零"的容器。同一个 crate 走 `hound` 的写入器
    /// （[`crate::wav::check_container_fields`]）早已把它判为 `UnsupportedDepth(0)`。
    /// 与上一类不同的是: 本模块的**读取器也在本轮同步拒绝**它
    /// （[`Rf64Error::ZeroBitsPerSample`]）, 因为它此前会把 `data` 的**字节数**当成帧数
    /// —— `data_size` 除以被 `max(1)` 兜住的 `nBlockAlign`, 于是 8 字节负载被报告成
    /// **8 帧**。本机实测（修复前, 判据
    /// `a_zero_bit_depth_is_refused_before_any_byte`）:
    ///
    /// ```text
    /// RIFF ch=2 bits=0 rate=48000 -> validate Ok(()), write_container Ok(写出 52 字节), nBlockAlign = 0, nAvgBytesPerSec = 0, parse_container Ok(bits_per_sample = 0, sample_count = 8) —— 负载只有 8 字节
    /// ```
    ///
    /// 这与 [`Bext::to_bytes`] 那条"写入器只写 [`Bext::from_bytes`] 读得回的版本"
    /// 是同一条纪律: **写入器与读取器的接受集必须是同一个**。
    ///
    /// # 第六类: `bext` 的版本与响度块矛盾, 或版本根本不受支持（本轮补上）
    ///
    /// 前五类都是"本 crate 的读取器会**返回 `Err`**"或"外部解码器打不开"。第六类不同:
    /// 读取器对这两种形态根本读不出一个值, 而 [`Bext::to_bytes`] 对它们**直接 panic**
    /// （那是该函数文档写明的 `# Panics`）。因此修复前 [`write_container`] 不是"写出坏
    /// 字节", 而是**在写出任何字节之前 panic** —— 一个返回 `Result` 的写入器不该 panic。
    ///
    /// 判定与 [`Bext::to_bytes`] 的三条 `assert!` 一一对应, 因此
    /// `validate() == Ok(())` **蕴含** [`Self::header_bytes`] 不会 panic
    /// （`header_bytes` 的文档正是这句"它信任计划合法"）:
    ///
    /// 1. `version ∉ {1, 2}` ⇒ [`Rf64Error::UnsupportedBextVersion`] —— 与
    ///    [`Bext::from_bytes`] 用的是**同一个**变体, 因此"写入器与读取器的接受集是同一个
    ///    `{1, 2}`"在**计划**这一层也成立（此前只在 [`Bext`] 这一层成立）;
    /// 2. `version >= 2` 却 `loudness.is_none()`, 或 `version == 1` 却
    ///    `loudness.is_some()` ⇒ [`Rf64Error::BextLoudnessVersionMismatch`] ——
    ///    读取器对版本恒给出固定的响度取值, 这两种形态读不回同一个值。
    ///
    /// 顺序放在前五条**之后**: 一个同时含 NUL 字段与坏版本的块仍然先报字段那条（既有的
    /// 判据因此逐条不变）。
    ///
    /// # Errors
    ///
    /// 上面六类。`Ok(())` ⇒ [`write_container`] 写出的字节能被 [`parse_container`]
    /// 读回, 且 `fmt ` 的四个字段逐字段相同。
    pub fn validate(&self) -> Result<(), Rf64Error> {
        if self.format.channels == 0 {
            return Err(Rf64Error::ZeroChannels);
        }
        if self.format.sample_rate == 0 {
            return Err(Rf64Error::ZeroSampleRate);
        }
        // 与上面两条同一个位置（写任何字节之前）。判定与读取器侧的
        // `parse_fmt_payload` 用的是**同一个字段**, 因此两条路的接受集不会漂移。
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
    ///
    /// chunk 顺序: 可选 `ds64` → `fmt ` → 可选 `fact`（**仅非 PCM**）→ 可选 `bext`
    /// → `data` 头。`fact` 的位置与"仅非 PCM"这两个约束都来自模块头核验表里的
    /// FFmpeg 语句。
    ///
    /// 这是个**纯函数** —— 大尺寸场景的全部判据都打在它身上, 因此不需要真的写
    /// 4 GiB。
    ///
    /// **它信任计划合法**: 返回值不是 `Result`, 因此调用方在直接用它拼文件之前要先过
    /// [`ContainerPlan::validate`]。走 [`write_container`] 的调用方已经过了。
    ///
    /// # "信任计划合法"是一句**可执行**的话（本轮补上）
    ///
    /// 上面那句话此前有一个反例: 一个 `bext` 版本不受支持（或版本与响度块矛盾）的计划
    /// 会让 [`ContainerPlan::validate`] 返回 `Ok(())`, 于是本函数在这里 `panic` ——
    /// 调用方**过了** `validate` 却仍然被 panic 打中。现在 `validate` 查了那三条,
    /// 因此 `validate() == Ok(())` 蕴含本函数不会 panic。
    /// 判据 `every_bext_shape_the_writer_accepts_the_reader_reads_back` 对
    /// `version × loudness × 容器` 的 18 格逐格断言这一点（而不是只断言"不 panic"：
    /// 它同时对被接受的格断言往返、对被拒的格断言错误值与 0 字节）。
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
        // `fact` 紧跟 `fmt `、在 `bext` 之前（FFmpeg 的 `wav->fact_pos` 就是写在这里）。
        // 只有非 PCM 写它; 载荷是帧数, 不是"总采样数"。
        if self.format.is_float {
            push_chunk(
                &mut out,
                b"fact",
                &le::u32(fact_frame_count(self.sizes.sample_count)),
            );
        }
        // ADM 块按 BS.2088 的顺序排在 `bext` 之前、`data` 之前：
        // `axml` → `bxml` → `sxml` → `chna`，每个都是独立 chunk。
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
        // data chunk: RF64 下长度字段哨兵化, 真实长度在 ds64 里。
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
    ///
    /// 与 [`Self::ZeroChannels`] 是同一条纪律, 只是这次**本 crate 的读取器读得回来**:
    /// 产出的文件声称"每秒 0 个采样"、`nAvgBytesPerSec` 也是 0, 是**外部**解码器打不开
    /// 的容器。同一份字节交给 `hound`（本 crate 在 [`crate::wav`] 里当裁判的第三方实现）
    /// 时, `hound` 写 `nBlockAlign` 的那一处 **现位于第 332 行**对 `spec.sample_rate`
    /// 做除法 ⇒ 除数为 0 的 panic。[`crate::wav::check_container_fields`] 因此早已把
    /// `sample_rate == 0` 列进"必须在创建文件之前说'不'"。
    ZeroSampleRate,
    /// 位深为 0。
    ///
    /// 与 [`Self::ZeroChannels`] / [`Self::ZeroSampleRate`] 是同一条纪律的第三个成员:
    /// `fmt ` 的这三个字段里任何一个取 0, 容器就**声明了一个零分母**。
    /// [`PcmFormat::bytes_per_sample`] 对 0 位给 0, 于是 `nBlockAlign` 与
    /// `nAvgBytesPerSec` 都是 0 —— 合规解码器按 `nBlockAlign` 求帧数就是除零。
    /// 本 crate 的**另一条**写入器（[`crate::wav::check_container_fields`]）早已把
    /// 0 位深判为 `UnsupportedDepth(0)`（那里连 `hound` 都进不去）; 而本模块的旧读取器
    /// 读得回它, 并把 `data` 的**字节数**当成帧数（`data_size` 除以被 `max(1)` 兜住的
    /// `nBlockAlign`）—— 数目是编出来的, 不是文件里写的。
    /// 判定在写入器侧（[`ContainerPlan::validate`]）与读取器侧
    /// （`parse_fmt_payload`）**各一处**, 两边共用本变体。
    ZeroBitsPerSample,
    /// [`write_container`] 拿到的负载长度与计划里声明的 `data` 长度不一致。
    ///
    /// 声明值落在 `data` chunk 的 32 位长度字段（`RIFF`）或 `ds64.dataSize`
    /// （`RF64`/`BW64`）里, 而真实字节数是 `payload.len()`。两者不一致时写入器的既有
    /// 保证不成立: 声明得比实际长 ⇒ 本 crate 的读取器返回
    /// [`Self::Truncated`]; 声明得比实际短 ⇒ 读取器只交出前 `declared` 字节,
    /// **其余字节被静默丢掉**。判定见 [`write_container`]。
    DataSizeMismatch {
        /// 计划声明的 `data` 负载长度（字节）。
        declared: u64,
        /// 实际交进来的负载长度（字节）。
        actual: u64,
    },
    /// `fmt ` 的 `nBlockAlign`（声道数 × 每样本容器字节数）放不进 `u16`。
    ///
    /// 这是一个**无法在 WAV 里表示**的声道布局（两个因子都直接来自文件字节）,
    /// 因此拒绝, 而不是让 [`PcmFormat::block_align`] 的乘法溢出。
    UnrepresentableBlockAlign {
        /// 声明的声道数。
        channels: u16,
        /// 每个样本占用的容器字节数。
        bytes_per_sample: u16,
    },
    /// `bext` 版本不受支持（本实现只支持 1 与 2）。
    UnsupportedBextVersion(u16),
    /// `bext` 的 `Version` 字段与它的 EBU R128 响度块**互相矛盾**：
    /// 版本 2 少了响度块, 或版本 1 却带着响度块。
    ///
    /// # 为什么这是一个必须由**计划**挡住的形态（实测）
    ///
    /// 读取器对版本**恒**给出一个确定的响度取值: [`Bext::from_bytes`] 对版本 1 给
    /// `None`、对版本 2 给 `Some(..)`（现位于第 912 行起的那个 `match`）。因此上面两种
    /// 形态**读不回同一个值**, 而 [`Bext::to_bytes`] 对它们直接 `panic`
    /// （"bext 版本 2 必须提供 EBU R128 响度字段" / "bext 版本 1 没有响度字段"）。
    ///
    /// 修复前 [`ContainerPlan::validate`] **不查**这两条, 于是同一份探针的字面读数
    /// 分成两半（本机实测; 判据
    /// `every_bext_shape_the_writer_accepts_the_reader_reads_back` 现在把两半都钉住）:
    ///
    /// ```text
    /// release 构建: validate() = Ok(()) -> write_container = PANIC（写出 0 字节）
    /// debug   构建: ContainerPlan::for_payload 自己 PANIC（它末尾的 debug_assert 会调 header_bytes）
    /// ```
    ///
    /// 也就是说一个返回 `Result` 的写入器在**两种构建下都 panic**, 而
    /// [`ContainerPlan::header_bytes`] 的文档写的是"走 [`write_container`] 的调用方
    /// 已经过了 `validate`"。这个变体就是那条文档的落地。
    BextLoudnessVersionMismatch {
        /// 块声明的 `Version` 字段。
        version: u16,
        /// 块是否带 EBU R128 响度块（[`Bext::loudness`]）。
        has_loudness: bool,
    },
    /// `bext` 的某个文本字段取值在字段编码里**无法表示**（含 NUL, 读取器会截断它）。
    ///
    /// 与 [`Self::UnrepresentableBlockAlign`] 同一条纪律的另一半: 写入器只写
    /// 读取器读得回**同一个值**的块。判定见 [`Bext::field_that_does_not_round_trip`]。
    UnrepresentableBextField {
        /// 出问题的字段名（BWF 的字段名, 如 `Description`）。
        field: &'static str,
    },
    /// 起始时间码不是 `HH:MM:SS`（或时/分/秒越界）。
    ///
    /// 这是**构造期的拒绝**, 不是"解析时宽容一下": `TimeReference` 写错会产出一个
    /// 声称首个采样点在某个不存在时刻的文件（见 [`time_reference_samples`]）。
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
///
/// 头部完全由 [`ContainerPlan::header_bytes`] 决定, 因此"假想大尺寸"的头部判据
/// 与真实写入走的是同一条代码路径 —— 不存在"测试测的是另一段代码"。
///
/// # 校验先于任何字节
///
/// 本函数先调 [`ContainerPlan::validate`], 因此一个"读取器必然拒绝 / 必然读回不同值"
/// 的计划会**在写出第一个字节之前**返回 `Err` —— `out` 里不会留下半个容器。
/// 这条顺序是有意的: `out` 可以是真实文件, 先写头再报错会留下一个残缺的交付物
/// （与 [`crate::wav::write_plain_wav`] 的"拒绝时不留字节"同一条纪律）。
///
/// # 负载长度必须等于计划声明的 `data` 长度（本轮补上）
///
/// `data` 的长度**有两条独立的来源**, 而它们只在调用方守规矩时才一致:
///
/// - **声明值** —— 计划里 [`Rf64Sizes::data_size`]。它由
///   [`ContainerPlan::for_payload`] 的 `payload_len` 参数算出, 落在 `RIFF` 的
///   `data` 32 位长度字段或 `RF64`/`BW64` 的 `ds64.dataSize` 里;
/// - **真实值** —— `payload.len()`, 即本函数真的写出去的字节数。
///
/// 下面这些类型都是 `pub` 字段: [`ContainerPlan`]、[`Rf64Sizes`], 而
/// [`ContainerPlan::for_payload`] 也不校验这两个参数彼此是否一致。于是一个把
/// `payload_len` 与真正交进来的切片写岔的调用方（或直接拼 `ContainerPlan` 字面量的
/// 调用方）能让本函数在**修复前**返回 `Ok(())`, 而交付物是:
///
/// ```text
/// 声明 34 字节, 实际交 32 字节 -> write_container Ok(写出 76 字节), parse_container Err(Truncated { what: "data 负载" })
/// 声明 30 字节, 实际交 32 字节 -> write_container Ok(写出 76 字节), parse_container Ok 但只交出 30 字节, 尾巴 2 字节被静默丢掉
/// 声明  0 字节, 实际交 32 字节 -> 同上, 读取器报告 0 帧
/// ```
///
/// （本机实测, 三种容器 `RIFF`/`RF64`/`BW64` 逐格同形; 判据
/// `the_payload_length_must_match_the_declared_data_length`。）
///
/// 两种形态都让本函数的既有保证 "`Ok(())` ⇒ 写出的字节能被 [`parse_container`]
/// 读回" 不成立, 因此它们在写任何字节之前都返回
/// [`Rf64Error::DataSizeMismatch`]。这与 [`ContainerPlan::validate`] 是同一个位置、
/// 同一条纪律: **写入器只写自己的读取器读得回全部字节的容器**。
///
/// [`ContainerPlan::header_bytes`] 自己**做不了**这项检查 —— 它的签名里没有负载,
/// 这正是这条校验落在**写入点**而不是头部构造点的原因。
///
/// # Errors
///
/// 计划不可写（见 [`ContainerPlan::validate`]）、负载长度与声明的 `data` 长度不符
/// （[`Rf64Error::DataSizeMismatch`]）, 或底层写入失败。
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
///
/// 这是 [`parse_container_header`] 在 `file_len == bytes.len()` 时的便捷入口。
///
/// # Errors
///
/// 与 [`parse_container_header`] 相同。
pub fn parse_container(bytes: &[u8]) -> Result<ParsedContainer, Rf64Error> {
    parse_container_header(bytes, bytes.len() as u64)
}

/// 只解析头部与 chunk 元数据，允许 `data` 负载超出 `bytes` 的长度。
///
/// `bytes` 通常只包含文件的前 1 MiB 头；`file_len` 是文件的真实总长度。
/// `data` chunk 的 `payload_end` 按 `file_len` 校验（不是按头缓冲校验），
/// 因此大 data 块不会在这里被误判为截断；`fmt `/`ds64`/`bext` 的负载仍必须
/// 落在 `bytes` 内。若文件真的比声明的 `data` 短，返回 [`Rf64Error::Truncated`]。
///
/// 判据要点: `RF64`/`BW64` 下 `data` 的真实长度**只能**来自 `ds64`, 因为 32 位
/// 长度字段是哨兵; 若 `ds64` 声明的长度超出实际文件, 返回 [`Rf64Error::Truncated`]
/// 而不是"假装读到了"。
///
/// **本函数对任意字节输入都是全函数**: chunk 循环里所有"起点 + 声明长度"的算术
/// 都是 `checked_add`（声明长度既可能来自 chunk 头的 32 位字段, 也可能来自 `ds64`
/// 的 64 位字段），因此畸形长度只会得到一个 `Err`，不会在 debug 下 panic、也不会在
/// release 下回绕。判据是 `every_single_byte_mutation_returns_a_result_instead_of_panicking`
/// 与 `an_oversized_declared_length_is_rejected_instead_of_overflowing`。
///
/// # Errors
///
/// 容器结构非法、缺 chunk、或声明的长度与真实文件长度不符。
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

    // 统一的"声明长度超出文件"出口: 只差一个说明字段, 实际字节数恒为文件长度。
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
    // 循环条件本身也要 checked: `cursor` 由下面的声明长度算出, 在对齐前不得回绕。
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
        // 哨兵只允许出现在 data chunk 上 (RF64/BW64); 其余 chunk 用它就是损坏。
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

        // `payload_end = 起始偏移 + 声明长度`。这一步**必须**是 checked 加法:
        // `data` 的长度来自文件里的 64 位 `ds64.data_size` 字段, 一个损坏或恶意的值
        // 可以让这个和溢出 `usize`。溢出意味着"声明的长度比任何可能的文件都长",
        // 与"文件比声明的短"是同一件事, 因此走同一个 `Truncated` 出口 ——
        // 既不是 debug 下的 `attempt to add with overflow` panic, 也不是 release 下
        // 的回绕 (回绕会让 `cursor` 倒退, 同一个 chunk 被反复解析)。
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

        // 前进: chunk 头 8 字节 + 负载 + 偶数补位。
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
    // 0 位深与 0 声道同族: `bytes_per_sample()` 会是 0, 于是 `nBlockAlign` 也是 0,
    // 而下面算 `sample_count` 的那次除法只能靠 `max(1)` 兜住 —— 结果是**把负载的字节数
    // 当成帧数**。这是编出来的读数, 不是文件里写的, 因此整条拒绝。
    // 写入器侧 [`ContainerPlan::validate`] 用同一个字段做同一个判决。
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
            // 依据在上方 :1765 的 `payload.len() < 40` 守卫 ⇒ `payload[24..40]` 恰好 16 字节。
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
    // `nBlockAlign` 是 `fmt ` 里的 `u16` 字段, 而它必须容纳"声道数 × 每样本字节数"。
    // 两个因子都直接来自文件字节, 因此这一步必须显式检查: 放不下的布局在 WAV 里
    // **无法表示**。本机实测（判据 `unrepresentable_block_align_is_rejected`）:
    // 不查这一条时, `channels = 0xFFFF` + 32-bit 会让 `PcmFormat::block_align`
    // 的乘法在 debug 下 panic。
    //
    // 判定走 `PcmFormat::block_align_fits_u16` —— 写入器（`ContainerPlan::validate`）
    // 用的是**同一个**谓词, 因此"读取器拒绝的布局"与"写入器拒绝的计划"不会漂移。
    if !format.block_align_fits_u16() {
        return Err(Rf64Error::UnrepresentableBlockAlign {
            channels: format.channels,
            bytes_per_sample: format.bytes_per_sample(),
        });
    }
    Ok(format)
}

/// 从容器字节里抽出每个 chunk 的 fourcc（顺序敏感）。
///
/// 这是"chunk 顺序正确"判据的读侧入口: 调用方可以直接断言
/// `["ds64", "fmt ", "bext", "data"]`。
///
/// # Errors
///
/// 与 [`parse_container`] 相同。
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
