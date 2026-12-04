//! 普通 RIFF WAV 的读写, 走 `hound` 作为**独立第三方实现**。
//!
//! ## 为什么还要一个用 `hound` 的模块
//!
//! 自研的 RF64/BW64 写入器在 [`crate::rf64`]（零第三方依赖）。如果只用自己的
//! 写入器 + 自己的读取器做往返测试, 那只证明"我的两个实现互相同意"——对"两个都
//! 不符合规范"完全无感。
//!
//! `hound` 在这里的价值正是**当裁判**:
//!
//! - [`read_plain_wav`]: 用 `hound` 读回 [`crate::rf64`] 写出的普通 RIFF WAV,
//!   逐样本对账;
//! - [`write_plain_wav`]: 用 `hound` 写一份普通 WAV, 再用
//!   [`crate::rf64::parse_container`] 解析它, 核对 `fmt `/`data` 的字节与格式;
//! - [`ChunkLayout`]: 直接断言 WAV 的 `fmt ` 与 `data` chunk 长度。
//!
//! ## 边界
//!
//! - 只做**普通 RIFF WAV**; RF64/BW64 的 4 GiB 突破由 [`crate::rf64`] 负责
//!   （`hound` 自己不支持 >4 GiB, 也不支持 `ds64`）。
//! - `hound` 不读 `bext` 的语义内容（它跳过未知 chunk）, 因此 `bext` 的正确性由
//!   [`crate::rf64`] 自己的读取器核验。

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};

use crate::dither::{BitDepth, PcmBuffer};
use crate::rf64::PcmFormat;

/// `hound` 桥接错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WavError {
    /// `hound` 报的错。
    Hound(String),
    /// WAV 原子落盘的 I/O 失败（临时文件、刷盘或改名）。
    Io {
        /// 出问题的路径（写样本时是**调用方给的目标路径**，其余是临时路径/目标路径）。
        path: PathBuf,
        /// 正在做什么。
        action: &'static str,
        /// 底层错误的文本（`std::io::Error` 不实现 `Eq`，这里保留它的 `Display`）。
        detail: String,
    },
    /// 位深/样本格式与缓冲不匹配。
    FormatMismatch {
        /// 期望的格式。
        expected: String,
        /// 实际拿到的。
        got: String,
    },
    /// 读取预算被超（声道数／采样率／时长／PCM 字节任一闸门）：在**分配之前**
    /// 拒绝，⛔ 不截断、不静默降级。
    BudgetExceeded {
        /// 哪道闸门（`channels` / `sample_rate` / `duration` / `pcm_bytes` /
        /// `samples`）。
        gate: &'static str,
        /// 实际值（声道数／采样率 Hz／帧数／交错样本数）。
        actual: u64,
        /// 生效的上限（与 `actual` 同单位）。
        limit: u64,
    },
    /// 分配器拒绝了缓冲申请（`Vec::try_reserve` 失败）：宁可报错也不 abort。
    AllocationRefused {
        /// 本次想要追加的样本数。
        samples: u64,
    },
    /// `hound` 不支持的位深。
    UnsupportedDepth(u16),
    /// 格式整体不可用：声道数为 0、采样率为 0，或缓冲里有越界样本。
    RejectedFormat {
        /// 被拒绝的字段或量（人读）。
        field: &'static str,
        /// 被拒绝的值或原因（人读）。
        detail: String,
    },
}

impl core::fmt::Display for WavError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Hound(message) => write!(f, "hound 失败: {message}"),
            Self::Io {
                path,
                action,
                detail,
            } => {
                write!(f, "WAV 落盘失败（{action} `{}`）: {detail}", path.display())
            }
            Self::FormatMismatch { expected, got } => {
                write!(f, "格式不匹配: 期望 {expected}, 实际 {got}")
            }
            Self::UnsupportedDepth(bits) => write!(f, "不支持的位深: {bits}"),
            Self::BudgetExceeded {
                gate,
                actual,
                limit,
            } => write!(
                f,
                "WAV 读取预算超限: {gate} = {actual}, 上限 {limit}（分配前拒绝，不截断）"
            ),
            Self::AllocationRefused { samples } => write!(
                f,
                "WAV 读取分配被拒: 分配器拒绝了 {samples} 个样本的缓冲申请（内存不足，拒绝读取，不截断）"
            ),
            Self::RejectedFormat { field, detail } => write!(f, "格式不可用: {field} = {detail}"),
        }
    }
}

impl std::error::Error for WavError {}

impl From<hound::Error> for WavError {
    fn from(error: hound::Error) -> Self {
        Self::Hound(error.to_string())
    }
}

/// 校验格式的**容器级**约束：`hound` 只接受非零声道数与非零采样率。
///
/// # 为什么必须由这里挡（实测，两处都是 `hound` 的 panic，不是 `Result`）
///
/// - `channels == 0` ⇒ hound 的 `WavWriter::update_header` **现位于第 502 行**做
///   `data_bytes_written % spec.channels`，除数为 0 ⇒ **panic**。本机实测：
///   `check_match` 与 `hound_spec` 都返回 `Ok`，`write_plain_wav` 在被拒之前已经
///   建好文件（实测留下 68 字节的残缺头）。
/// - `sample_rate == 0` ⇒ hound 写 `nBlockAlign` 时 **现位于第 332 行**做
///   `bytes_per_sec / spec.sample_rate`，除数为 0 ⇒ **panic**（空缓冲也一样）。
///
/// 因此这一层必须在**创建文件之前**说"不"：`write_plain_wav` 拒绝时**不得**留下
/// 任何字节，这与 [`crate::rf64`] 那条"绝不产出声明了不存在音频的容器"同一条纪律。
///
/// # Errors
///
/// 声道数为 0、采样率为 0，或位深不在 16 / 24 / 32。
fn check_container_fields(format: &PcmFormat) -> Result<(), WavError> {
    if format.channels == 0 {
        return Err(WavError::RejectedFormat {
            field: "channels",
            detail: "0".into(),
        });
    }
    if format.sample_rate == 0 {
        return Err(WavError::RejectedFormat {
            field: "sample_rate",
            detail: "0".into(),
        });
    }
    if !matches!(format.bits_per_sample, 16 | 24 | 32) {
        return Err(WavError::UnsupportedDepth(format.bits_per_sample));
    }
    Ok(())
}

/// 把本 crate 的 [`PcmFormat`] 转成 `hound::WavSpec`。
///
/// # Errors
///
/// `bits_per_sample` 不是 16 / 24 / 32 时返回 [`WavError::UnsupportedDepth`];
/// 声道数或采样率为 0 时返回 [`WavError::RejectedFormat`] —— 这两个值会让 `hound`
/// 的写入器**panic**（见 [`check_container_fields`]），不是 `Result`。
pub fn hound_spec(format: &PcmFormat) -> Result<WavSpec, WavError> {
    check_container_fields(format)?;
    Ok(WavSpec {
        channels: format.channels,
        sample_rate: format.sample_rate,
        bits_per_sample: format.bits_per_sample,
        sample_format: if format.is_float {
            SampleFormat::Float
        } else {
            SampleFormat::Int
        },
    })
}

/// 由缓冲反推它**必须**配套的格式。
#[must_use]
pub fn format_of(buffer: &PcmBuffer, channels: u16, sample_rate: u32) -> PcmFormat {
    match buffer.depth() {
        BitDepth::Int16 => PcmFormat::integer(channels, sample_rate, 16),
        BitDepth::Int24 => PcmFormat::integer(channels, sample_rate, 24),
        BitDepth::Float32 => PcmFormat::float(channels, sample_rate, 32),
    }
}

/// 校验格式与缓冲互相匹配。
///
/// 三项一起查，因此**任一**不匹配时返回的都是一个明确的错误，不会走到 `hound`：
///
/// 1. 容器字段可用（声道数 ≠ 0、采样率 ≠ 0、位深 ∈ {16, 24, 32}，
///    [`WavError::RejectedFormat`] / [`WavError::UnsupportedDepth`]）；
/// 2. 位深与整数/浮点类别一致（[`WavError::FormatMismatch`]）；
/// 3. 缓冲里的每个样本都在自己位深的合法区间里（[`WavError::RejectedFormat`]）。
///
/// 注意顺序：容器字段在**位深匹配之前**查。理由是位深先查会让
/// `channels == 0` + 位深不匹配的组合报出"位深"这个**次要**原因，而真正会让
/// `hound` panic 的是声道数。判据 `a_zero_channel_count_is_refused_before_any_file_exists`
/// 直读这一点。
///
/// 第 3 项的来源是 [`PcmBuffer::is_in_range`]：整数变体是公开的，`Int24` 里可以装
/// 装不下 24 位的值，而越界样本会被[`PcmBuffer::to_le_bytes`]静默丢高位。
///
/// # Errors
///
/// 见上面三条。
pub fn check_match(format: &PcmFormat, buffer: &PcmBuffer) -> Result<(), WavError> {
    check_container_fields(format)?;
    let expected_depth = buffer.depth();
    if format.bits_per_sample != expected_depth.bits()
        || format.is_float != matches!(expected_depth, BitDepth::Float32)
    {
        let expected_bits = expected_depth.bits();
        let actual_bits = format.bits_per_sample;
        let actual_kind = if format.is_float { "浮点" } else { "整数" };
        return Err(WavError::FormatMismatch {
            expected: format!("{expected_depth:?} ({expected_bits} 位)"),
            got: format!("{actual_bits} 位, {actual_kind}"),
        });
    }
    if !buffer.is_in_range() {
        return Err(WavError::RejectedFormat {
            field: "samples",
            detail: format!(
                "越界样本: {:?} 的合法区间是 [{}, {}]",
                expected_depth,
                expected_depth.full_scale_min(),
                expected_depth.full_scale_max()
            ),
        });
    }
    Ok(())
}

/// 一次成功 WAV 写入的持久化读数（T-FIX-690，与 app 侧 `save.rs` 的
/// `SaveReport.durability`、控制面 `store.rs` 的 `Durability` 同口径 ——
/// 本 crate 自己的类型，不跨 crate 共用）。
///
/// `rename` 成功 ⇒ 目标文件**已经**换成了新字节 —— 这件事不会因为随后的目录刷盘
/// 失败而回退（磁盘上旧内容已经不存在）。因此"rename 成功、刷目录失败"**不是**
/// 写入失败（那意味着"什么都没写"），而是"已提交、持久化未确认"：调用方应当
/// 把它当成一次成功的写入，同时把警告如实转给用户。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WavDurability {
    /// 文件内容与目录项都已落盘（rename 后的刷目录成功；`Windows` 分支不刷目录，
    /// 也归这里 —— 与 app 侧"目录刷盘只在 Unix 执行"一致）。
    Durable,
    /// 文件内容已提交，但目录项持久化或临时文件清理未能确认。
    ///
    /// 断电后文件可能回退到旧内容 —— 这是"持久化警告"，不是写入失败；调用方
    /// （导出回执 / 界面）必须把它与真正的"什么都没写"分开显示。
    Warning {
        /// 给用户看的一句话（带目录路径与底层错误，说清"文件已替换"这个事实）。
        message: String,
    },
}

impl WavDurability {
    /// 警告文案（[`WavDurability::Durable`] 恒为 [`Option::None`]）。
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        match self {
            Self::Durable => None,
            Self::Warning { message } => Some(message),
        }
    }
}

/// 用 `hound` 写一份普通 RIFF WAV（**原子落盘**）。
///
/// **拒绝时不留字节，写中失败也不留半成品**：全部校验（格式、容器字段、
/// 样本范围）都在建文件之前完成；写盘走同目录临时文件，`finalize` ＋ 刷盘
/// 成功后才 `rename` 到目标。临时文件名带进程 id、纳秒时间与自增序号，
/// `create_new` 建文件 ⇒ 撞名时报错，绝不覆盖别人的临时文件。
///
/// 这条纪律的来源是实测：越界样本会在 `hound` 的第 3 个样本处报错，而文件
/// 已经存在（本机实测 68 字节的 `RIFF`/`fmt `/`data` 头）。原子落盘同时覆盖
/// 另一条更难复现的路径：磁盘满 / 配额 / 设备断开发生在 `write_sample` 循环
/// 中途时，**目标路径既不会被截断，也不会丢掉原来的好文件**。
///
/// # Errors
///
/// 格式与缓冲不匹配、容器字段不可用、有越界样本、位深不受支持，或
/// 临时文件 / 写样本 / 刷盘 / 改名任一步 I/O 失败。
///
/// 注意：目录刷盘失败**不**走这条 —— `rename` 已成功时它只是
/// [`WavDurability::Warning`]，本函数（`()` 返回）把它吞掉；要读数请用
/// [`write_plain_wav_with_durability`]。
pub fn write_plain_wav(
    path: impl AsRef<Path>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
) -> Result<(), WavError> {
    write_plain_wav_with_durability(path, format, buffer).map(|_| ())
}

/// 用 `hound` 写一份普通 RIFF WAV（**原子落盘**），并返回持久化读数
/// （[`WavDurability`]）。
///
/// 与 [`write_plain_wav`] 同一个协议，唯一区别是返回值把"第 3.5 步"
/// （Unix `rename` 后刷父目录）的结果也带出来 —— app 侧 `save.rs` 的
/// `SaveReport.durability`（T-FIX-324）与控制面 `store.rs` 的 `Durability`
/// （T-FIX-498）在 render 的对等物；导出回执接线由 T-FIX-691 承接。
///
/// # Errors
///
/// 与 [`write_plain_wav`] 相同（格式、容器字段、越界样本、临时文件 / 写样本 /
/// 刷盘 / 改名任一步 I/O 失败）。目录刷盘失败**不是**错误：返回
/// `Ok(`[`WavDurability::Warning`]`)`，调用方必须把它当成一次成功的写入，
/// 同时把警告如实转给用户 —— ⛔ 不回滚、⛔ 不说"写入失败"。
pub fn write_plain_wav_with_durability(
    path: impl AsRef<Path>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
) -> Result<WavDurability, WavError> {
    write_plain_wav_to_target(WavWriteTarget::Replace(path.as_ref()), format, buffer).map_err(
        |failure| match failure {
            WavPublishError::Write(error) => error,
            WavPublishError::TargetExists { path } => WavError::Io {
                path,
                action: "原子重命名 WAV",
                detail: "目标已存在".to_owned(),
            },
        },
    )
}

/// The requested publication behavior for a complete WAV file.
#[derive(Clone, Copy)]
pub enum WavWriteTarget<'a> {
    /// Atomically replace any existing output.
    Replace(&'a Path),
    /// Atomically publish only if the output name is still unused.
    CreateNew(&'a Path),
}

impl<'a> WavWriteTarget<'a> {
    /// The requested output path.
    #[must_use]
    pub const fn path(self) -> &'a Path {
        match self {
            Self::Replace(path) | Self::CreateNew(path) => path,
        }
    }
}

/// An error while staging or publishing a completed WAV.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WavPublishError {
    /// Staging or publishing the file failed.
    Write(WavError),
    /// The create-only target is already occupied.
    TargetExists {
        /// The existing output path.
        path: PathBuf,
    },
}

impl From<WavError> for WavPublishError {
    fn from(error: WavError) -> Self {
        Self::Write(error)
    }
}

impl core::fmt::Display for WavPublishError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Write(error) => write!(formatter, "{error}"),
            Self::TargetExists { path } => {
                write!(formatter, "WAV 导出目标已存在：{}", path.display())
            }
        }
    }
}

impl core::error::Error for WavPublishError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Write(error) => Some(error),
            Self::TargetExists { .. } => None,
        }
    }
}

/// Stage and sync a WAV before publishing it with the requested target policy.
///
/// # Errors
///
/// Returns an error if the WAV or an I/O operation is rejected. Create-only
/// publication returns [`WavPublishError::TargetExists`] if another file occupies the
/// target at commit time.
pub fn write_plain_wav_to_target(
    target: WavWriteTarget<'_>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
) -> Result<WavDurability, WavPublishError> {
    check_match(format, buffer)?;
    let spec = hound_spec(format)?;
    let temp_path = temporary_sibling(target.path())?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|source| WavError::Io {
            path: temp_path.clone(),
            action: "创建临时 WAV",
            detail: source.to_string(),
        })?;
    let outcome = write_temporary_then_commit(&temp_path, target, spec, buffer, file);
    if outcome.is_err() {
        // 临时文件可能还没建出来，也可能已经写完；两种情况都清一次。
        let _ = fs::remove_file(&temp_path);
    }
    outcome
}

/// 临时文件名里的固定中缀（与 app 的 `save::TEMP_INFIX` 同形）。
const WAV_TEMP_INFIX: &str = ".yeban.tmp-";

/// 临时名序号；同进程同纳秒内也不撞名。
static NEXT_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 与目标同目录的临时路径。`create_new` 的排他建文件是最后一道撞名校验。
fn temporary_sibling(path: &Path) -> Result<PathBuf, WavError> {
    let Some(file_name) = path.file_name() else {
        return Err(WavError::Io {
            path: path.to_path_buf(),
            action: "创建临时 WAV",
            detail: "目标路径没有文件名，无法构造同目录临时文件".to_owned(),
        });
    };
    let mut temp_name = OsString::from(file_name);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    temp_name.push(format!(
        "{WAV_TEMP_INFIX}{}-{nanos}-{}",
        std::process::id(),
        NEXT_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    Ok(path.with_file_name(temp_name))
}

/// Finalize and sync the temporary WAV, publish it, then sync the directory.
fn write_temporary_then_commit(
    temp_path: &Path,
    destination: WavWriteTarget<'_>,
    spec: hound::WavSpec,
    buffer: &PcmBuffer,
    file: File,
) -> Result<WavDurability, WavPublishError> {
    let target = destination.path();
    let mut writer = WavWriter::new(BufWriter::new(file), spec).map_err(|source| WavError::Io {
        path: target.to_path_buf(),
        action: "写 WAV 头",
        detail: source.to_string(),
    })?;
    write_samples(&mut writer, target, buffer)?;
    writer.finalize().map_err(|source| WavError::Io {
        path: target.to_path_buf(),
        action: "写完 WAV 头",
        detail: source.to_string(),
    })?;
    OpenOptions::new()
        .write(true)
        .open(temp_path)
        .and_then(|handle| handle.sync_all())
        .map_err(|source| WavError::Io {
            path: temp_path.to_path_buf(),
            action: "刷盘临时 WAV",
            detail: source.to_string(),
        })?;
    let mut warnings = Vec::new();
    match destination {
        WavWriteTarget::Replace(_) => {
            fs::rename(temp_path, target).map_err(|source| WavError::Io {
                path: target.to_path_buf(),
                action: "原子重命名 WAV",
                detail: source.to_string(),
            })?;
        }
        WavWriteTarget::CreateNew(_) => {
            let staged =
                tempfile::TempPath::try_from_path(temp_path).map_err(|source| WavError::Io {
                    path: temp_path.to_path_buf(),
                    action: "准备发布临时 WAV",
                    detail: source.to_string(),
                })?;
            staged.persist_noclobber(target).map_err(|error| {
                let source = error.error;
                if source.kind() == std::io::ErrorKind::AlreadyExists {
                    WavPublishError::TargetExists {
                        path: target.to_path_buf(),
                    }
                } else {
                    WavError::Io {
                        path: target.to_path_buf(),
                        action: "原子发布新 WAV",
                        detail: source.to_string(),
                    }
                    .into()
                }
            })?;
            // Some filesystems publish via a hard link and may leave the
            // old name behind. Retry its removal before syncing the directory.
            if let Err(source) = fs::remove_file(temp_path)
                && source.kind() != std::io::ErrorKind::NotFound
            {
                warnings.push(format!(
                    "文件已写出，但无法清理临时 WAV `{}`：{source}",
                    temp_path.display()
                ));
            }
        }
    }

    // 第 3.5 步（Unix 追加）：把**目录项**也刷下去，否则"文件在了"这件事本身可能还在
    // 页缓存里。Windows 分支不猜（见 app `save.rs` 的同款注释）。
    //
    // ⭐ T-FIX-690：这一步失败**不再**报 `WavError::Io { action: "刷盘目录" }`。
    // `rename` 已经成功 ⇒ 目标文件已经是新字节，旧文件已经不存在 —— 这不是
    // "写入失败"（那意味着"什么都没写"，调用方会回滚 / 保留旧落点，与磁盘分叉），
    // 而是"已提交但目录项未确认持久化"：照常返回 [`Ok`]，把警告装进
    // [`WavDurability::Warning`]，由调用方（导出回执，T-FIX-691）如实显示。
    #[cfg(unix)]
    {
        let parent = target.parent().filter(|dir| !dir.as_os_str().is_empty());
        let dir = parent.unwrap_or_else(|| Path::new("."));
        if let Err(source) = sync_directory(dir) {
            let committed = match destination {
                WavWriteTarget::Replace(_) => "文件已替换",
                WavWriteTarget::CreateNew(_) => "文件已写出",
            };
            warnings.push(format!(
                "{committed}，但目录项未确认持久化（刷目录 `{}` 失败: {source}）",
                dir.display()
            ));
        }
    }

    if warnings.is_empty() {
        Ok(WavDurability::Durable)
    } else {
        Ok(WavDurability::Warning {
            message: warnings.join("；"),
        })
    }
}

/// 第 3.5 步的本体（Unix）：打开目录并 `sync_all`。
///
/// 抽成函数只为判据可注入（T-FIX-690：rename 成功 + 刷目录失败的用例）；
/// 生产路径行为不变。
#[cfg(unix)]
fn sync_directory(dir: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    {
        if WAV_DIR_SYNC_INJECTION.with(std::cell::Cell::get) {
            return Err(std::io::Error::other("注入的目录刷盘失败（判据）"));
        }
    }
    File::open(dir).and_then(|handle| handle.sync_all())
}

// 判据注入缝（仅测试构建）：置 `true` 后 [`sync_directory`] 直接返回错误。
// 线程局部 ⇒ 并行测试互不干扰。
#[cfg(all(test, unix))]
thread_local! {
    static WAV_DIR_SYNC_INJECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// 逐样本写入；任一样本失败都由外层删除临时文件，目标仍是旧内容。
fn write_samples(
    writer: &mut WavWriter<BufWriter<File>>,
    target: &Path,
    buffer: &PcmBuffer,
) -> Result<(), WavError> {
    #[cfg(test)]
    let fail_after = WAV_FAIL_AFTER_SAMPLE.with(std::cell::Cell::get);
    #[cfg(test)]
    let mut index = 0usize;
    macro_rules! write_all {
        ($samples:expr) => {
            for &sample in $samples {
                #[cfg(test)]
                if fail_after == Some(index) {
                    return Err(WavError::Io {
                        path: target.to_path_buf(),
                        action: "写 WAV 样本",
                        detail: "注入的写盘失败（判据）".to_owned(),
                    });
                }
                writer.write_sample(sample).map_err(|source| WavError::Io {
                    path: target.to_path_buf(),
                    action: "写 WAV 样本",
                    detail: source.to_string(),
                })?;
                #[cfg(test)]
                {
                    index += 1;
                }
            }
        };
    }
    match buffer {
        PcmBuffer::Int16(samples) => write_all!(samples),
        PcmBuffer::Int24(samples) => write_all!(samples),
        PcmBuffer::Float32(samples) => write_all!(samples),
    }
    Ok(())
}

// 判据注入缝（仅测试构建）：在第 N 个样本之前返回 I/O 错误。
#[cfg(test)]
thread_local! {
    static WAV_FAIL_AFTER_SAMPLE: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

/// 用 `hound` 读回一份 WAV, 返回 `(格式, 缓冲)`。
///
/// 整数样本会被规范成 16-bit 或 24-bit 的 `PcmBuffer` 变体（`hound` 读 24-bit
/// 整数时给出符号扩展后的 `i32`, 与 [`crate::dither::PcmBuffer::Int24`] 的口径一致）。
///
/// # Errors
///
/// 位深不受支持、**读到的格式整体不可用（声道数为 0 / 采样率为 0 / 有越界样本）**、
/// **读取预算超限（声道数／采样率／时长／PCM 字节任一闸门，分配前拒绝）**，
/// 或 `hound` I/O 失败。第三类不是多余的：读回的值来自**外部文件的内容**，
/// 不校验就等于把"文件说了什么"当成自己的数据。这条与 [`check_match`] 同源。
pub fn read_plain_wav(path: impl AsRef<Path>) -> Result<(PcmFormat, PcmBuffer), WavError> {
    read_plain_wav_with_budget(path, &WavReadBudget::default())
}

/// 与 [`read_plain_wav`] 同，但调用方显式给读取预算（见 [`WavReadBudget`]）。
///
/// 默认预算放不下超长／多声道合法素材的调用方，用它收紧或放宽；⛔ 不许传一个
/// "几乎无限"的预算绕过防护 —— 需要更大预算的调用方应在回执里写明理由。
///
/// # Errors
///
/// 与 [`read_plain_wav`] 同。
pub fn read_plain_wav_with_budget(
    path: impl AsRef<Path>,
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    let path = path.as_ref();
    match WavReader::open(path) {
        Ok(mut reader) => read_plain_wav_from_reader(&mut reader, budget),
        // `hound` 对格式合法但布局非标准的 RIFF 很严格（奇数 `data` 带填充字节、
        // 非 16/18/40 的 `fmt `）。这类文件在实机素材里确实存在；只在这条
        // “hound 拒绝”分支上换本模块的严格 RIFF 兼容解析器，标准文件仍走 hound，
        // 逐位口径不变。兼容解析器自身仍拒绝截断/坏魔数/不支持位深。
        Err(hound_error) => read_lenient_wav_path(path, budget).map_err(|fallback_error| {
            WavError::Hound(format!(
                "hound: {hound_error}; lenient RIFF: {fallback_error}"
            ))
        }),
    }
}

/// WAV **文件头**探针：只解析 `fmt ` 与容器字段，不读取任何样本帧。
///
/// 与 [`read_plain_wav`] 复用同一套 `hound::WavReader` 打开路径与
/// [`check_container_fields`] / 位深白名单判定；差别只在返回前**不**调用
/// `samples::<T>()`。绑定预检用它判断"这个文件是不是本仓能读的 WAV"，
/// 不占用帧预算、不把 PCM 装进内存。
///
/// # Errors
///
/// 与 [`read_plain_wav`] 的**文件头**部分同：`hound` 打不开、声道/采样率为 0、
/// 位深不是 16 / 24 / 32（Float32），或**读取预算超限**（声道数／采样率／时长／
/// PCM 字节任一闸门 —— 探针与读取用同一份 [`check_read_budget`]，因此探针说"可读"
/// 的文件，读取一定不会在预算上拒绝；反之亦然）。
pub fn probe_plain_wav(path: impl AsRef<Path>) -> Result<WavHeaderProbe, WavError> {
    probe_plain_wav_with_budget(path, &WavReadBudget::default())
}

/// 与 [`probe_plain_wav`] 同，但调用方显式给读取预算（见 [`WavReadBudget`]）。
///
/// # Errors
///
/// 与 [`probe_plain_wav`] 同。
pub fn probe_plain_wav_with_budget(
    path: impl AsRef<Path>,
    budget: &WavReadBudget,
) -> Result<WavHeaderProbe, WavError> {
    let path = path.as_ref();
    match WavReader::open(path) {
        Ok(reader) => {
            let spec = reader.spec();
            let format = PcmFormat {
                channels: spec.channels,
                sample_rate: spec.sample_rate,
                bits_per_sample: spec.bits_per_sample,
                is_float: spec.sample_format == SampleFormat::Float,
                channel_mask: None,
            };
            check_container_fields(&format)?;
            check_read_budget(&format, u64::from(reader.duration()), budget)?;
            match (spec.sample_format, spec.bits_per_sample) {
                (SampleFormat::Int, 16 | 24) | (SampleFormat::Float, 32) => Ok(WavHeaderProbe {
                    channels: spec.channels,
                    sample_rate: spec.sample_rate,
                }),
                (_, bits) => Err(WavError::UnsupportedDepth(bits)),
            }
        }
        Err(hound_error) => probe_lenient_wav_path(path, budget).map_err(|fallback_error| {
            WavError::Hound(format!(
                "hound: {hound_error}; lenient RIFF: {fallback_error}"
            ))
        }),
    }
}

/// [`probe_plain_wav`] 的文件头读数。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavHeaderProbe {
    /// 容器声明的声道数。
    pub channels: u16,
    /// 容器声明的采样率（Hz）。
    pub sample_rate: u32,
}

/// [`read_plain_wav`] 整文件读取的资源预算 ——
/// `yeban-decode::limits::PcmBudget` 在渲染侧的**镜像**。
///
/// ## 为什么是镜像而不是直接依赖
///
/// `yeban-render` ⛔ 不得依赖 `yeban-decode`（见本 crate `Cargo.toml` 的 `#270`
/// 注记：`symphonia`／`rubato` 不得进渲染栈）。数值与
/// `PcmBudget::default()` **同源**（产品要求：96 kHz 立体声 3 小时 ∪ 96 kHz
/// 8 声道 30 分钟，取字节数较大者），`yeban-mcp` 的跨 crate 判据
/// （`sfz::tests::wav_read_budget_mirrors_the_decode_pcm_budget`）把两者逐字段钉住
/// —— 改一边不改另一边会在那里红。
///
/// ## 语义约定（与 `PcmBudget` 同）
///
/// - 四道上限（声道数／采样率／时长／PCM 字节）**各自独立**生效，判定全部发生在
///   **分配之前**；
/// - 判定是闭区间：恰好等于上限**通过**，超出一个单位即 [`WavError::BudgetExceeded`]；
/// - `max_pcm_bytes` 是**交织 `f32` PCM** 的字节数（与位深无关：16 位缓冲占 2 字节／
///   样本、24 位占 4 字节／样本，预算看的都是换算后的 `f32` 字节数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavReadBudget {
    /// 声道数上限。
    pub max_channels: u16,
    /// 采样率上限 (Hz)。
    pub max_sample_rate: u32,
    /// 单次读取允许的音频时长上限（秒）。与声道数无关，因此能独立约束"低采样率 ×
    /// 少声道但极长"的素材。
    pub max_duration_secs: u64,
    /// 解码后**交织 `f32` PCM** 的字节上限。
    pub max_pcm_bytes: u64,
}

/// 默认预算的第一档参考采样率：96 kHz（与 `PcmBudget` 同源）。
const WAV_BUDGET_REFERENCE_RATE: u32 = 96_000;

/// 默认预算的第一档参考声道数：2（立体声整场工程）。
const WAV_BUDGET_REFERENCE_CHANNELS: u16 = 2;

/// 默认预算的第一档时长要求：3 小时。
const WAV_BUDGET_REFERENCE_SECONDS: u64 = 3 * 60 * 60;

/// 默认预算的第二档参考声道数：8（多声道母带/现场分轨）。
const WAV_BUDGET_MULTITRACK_CHANNELS: u16 = 8;

/// 默认预算的第二档时长要求：30 分钟。
const WAV_BUDGET_MULTITRACK_SECONDS: u64 = 30 * 60;

/// 时长闸门的默认值：6 小时（与 `PcmBudget` 同源）。
const WAV_BUDGET_MAX_DURATION_SECS: u64 = 6 * 60 * 60;

/// 默认声道数闸门：64（与 `PcmBudget` 同源）。
const WAV_BUDGET_MAX_CHANNELS: u16 = 64;

/// 默认采样率闸门：768 kHz（与 `PcmBudget` 同源）。
const WAV_BUDGET_MAX_SAMPLE_RATE: u32 = 768_000;

/// `seconds` 秒 × `channels` 声道交织 `f32` PCM 的精确字节数（与
/// `yeban-decode::limits::pcm_bytes_for` 同一条换算：全程 `u128` 中间量，
/// 不会回绕；超出 `u64` 或任一参数为 0 时返回 `None`）。
#[must_use]
const fn wav_pcm_bytes_for(seconds: u64, sample_rate: u32, channels: u16) -> Option<u64> {
    if seconds == 0 || sample_rate == 0 || channels == 0 {
        return None;
    }
    let frames = seconds as u128 * sample_rate as u128;
    let samples = frames * channels as u128;
    let bytes = samples * 4; // 交织 f32，每个样本 4 字节
    if bytes > u64::MAX as u128 {
        return None;
    }
    Some(bytes as u64)
}

impl WavReadBudget {
    /// 交织 `f32` 样本总数上限（由 [`WavReadBudget::max_pcm_bytes`] 换算）。
    #[must_use]
    pub const fn interleaved_samples_limit(&self) -> u64 {
        self.max_pcm_bytes / 4
    }

    /// 时长闸门在 `sample_rate` Hz 下的**帧数上界**：`max_duration_secs × sample_rate`。
    ///
    /// 乘法在 `u128` 里做，因此**不会回绕**；乘积超出 `u64` 表示范围时返回 `u64::MAX`
    /// （等价于"这道闸门在此采样率下不构成约束"，与 [`check_read_budget`] 在 `u128`
    /// 里比较的结论一致）。
    #[must_use]
    pub const fn max_duration_frames(&self, sample_rate: u32) -> u64 {
        let max_frames = self.max_duration_secs as u128 * sample_rate as u128;
        if max_frames > u64::MAX as u128 {
            u64::MAX
        } else {
            max_frames as u64
        }
    }
}

impl Default for WavReadBudget {
    /// 由两条产品要求推导的默认预算（与 `PcmBudget::default()` 同源）：
    /// 96 kHz 立体声 **3 小时** ∪ 96 kHz 8 声道 **30 分钟**，取字节数较大者。
    ///
    /// 声道数/采样率/时长三个闸门取 [`WAV_BUDGET_MAX_CHANNELS`] /
    /// [`WAV_BUDGET_MAX_SAMPLE_RATE`] / [`WAV_BUDGET_MAX_DURATION_SECS`]（对上述两条
    /// 要求都是宽松的，因此不会误伤要求内的素材）。
    fn default() -> Self {
        let reference = wav_pcm_bytes_for(
            WAV_BUDGET_REFERENCE_SECONDS,
            WAV_BUDGET_REFERENCE_RATE,
            WAV_BUDGET_REFERENCE_CHANNELS,
        )
        .expect("3 h @ 96 kHz stereo must fit in u64 bytes");
        let multitrack = wav_pcm_bytes_for(
            WAV_BUDGET_MULTITRACK_SECONDS,
            WAV_BUDGET_REFERENCE_RATE,
            WAV_BUDGET_MULTITRACK_CHANNELS,
        )
        .expect("30 min @ 96 kHz 8 ch must fit in u64 bytes");
        let pcm_bytes = if reference > multitrack {
            reference
        } else {
            multitrack
        };
        Self {
            max_channels: WAV_BUDGET_MAX_CHANNELS,
            max_sample_rate: WAV_BUDGET_MAX_SAMPLE_RATE,
            max_duration_secs: WAV_BUDGET_MAX_DURATION_SECS,
            max_pcm_bytes: pcm_bytes,
        }
    }
}

/// 校验一次整文件读取的布局是否在预算内。
///
/// 判定顺序（**每一道闸门各自独立**，任何一道都能单独把输入挡下）：
/// 声道数超限 → 采样率超限 → 时长超限 → PCM 字节超预算。全部用 `u64`/`u128`
/// 精确整数比较，因此不会先溢出再判定。声道数为 0 / 采样率为 0 不在这里判 ——
/// 它们由 [`check_container_fields`] 先挡（`duration()` 会除以声道数，
/// 本函数**必须**在它之后调用）。
///
/// # Errors
///
/// 超限时返回 [`WavError::BudgetExceeded`]（说明哪道闸门、实际值与上限值）。
fn check_read_budget(
    format: &PcmFormat,
    frames: u64,
    budget: &WavReadBudget,
) -> Result<(), WavError> {
    if format.channels > budget.max_channels {
        return Err(WavError::BudgetExceeded {
            gate: "channels",
            actual: u64::from(format.channels),
            limit: u64::from(budget.max_channels),
        });
    }
    if format.sample_rate > budget.max_sample_rate {
        return Err(WavError::BudgetExceeded {
            gate: "sample_rate",
            actual: u64::from(format.sample_rate),
            limit: u64::from(budget.max_sample_rate),
        });
    }
    // 时长闸门：`frames > max_duration_secs × sample_rate` 即超过上限秒数
    // （整数精确，闭区间：恰好等于上限通过）。
    let max_frames = budget.max_duration_frames(format.sample_rate);
    if frames > max_frames {
        return Err(WavError::BudgetExceeded {
            gate: "duration",
            actual: frames,
            limit: max_frames,
        });
    }
    // PCM 字节闸门：`frames × channels` 个交错样本 × 4 字节。乘法在 `u128` 里做，
    // 因此 `frames` 与 `channels` 各自合法、乘积溢出 `u64` 时也不会回绕成"通过"。
    let samples = frames as u128 * u128::from(format.channels);
    let limit_samples = u128::from(budget.interleaved_samples_limit());
    if samples > limit_samples {
        return Err(WavError::BudgetExceeded {
            gate: "pcm_bytes",
            actual: u64::try_from(samples).unwrap_or(u64::MAX),
            limit: budget.interleaved_samples_limit(),
        });
    }
    Ok(())
}

/// 分块收集样本：先按声明数一次性 `try_reserve`，再逐样本流式读入。
///
/// `declared_samples` 是头字段声明的交错样本数（调用方已用 [`check_read_budget`]
/// 预检过它在预算内）；`limit_samples` 是交错样本数的硬上限。
///
/// 两层防护缺一不可：
/// - `try_reserve_exact`：声明值在预算内、但本机内存装不下时，分配器拒绝 ⇒
///   [`WavError::AllocationRefused`]（干净的错误），而不是 `Vec` 扩容失败的 abort；
/// - 逐样本累计计数：头字段说谎、实际产出多于声明时，在超过上限的第一个样本处
///   停下（[`WavError::BudgetExceeded`]），而不是等 `collect` 把堆吃光。
///
/// # Errors
///
/// `hound` 读样本失败、分配器拒绝，或实际样本数超过上限。
fn collect_samples_capped<T, I>(
    samples: I,
    declared_samples: u64,
    limit_samples: u64,
) -> Result<Vec<T>, WavError>
where
    I: Iterator<Item = Result<T, hound::Error>>,
{
    let mut out: Vec<T> = Vec::new();
    if declared_samples > 0 {
        let capacity = usize::try_from(declared_samples).unwrap_or(usize::MAX);
        out.try_reserve_exact(capacity)
            .map_err(|_| WavError::AllocationRefused {
                samples: declared_samples,
            })?;
    }
    for (count, sample) in (0_u64..).zip(samples) {
        let sample = sample?;
        if count >= limit_samples {
            return Err(WavError::BudgetExceeded {
                gate: "samples",
                actual: count + 1,
                limit: limit_samples,
            });
        }
        out.push(sample);
    }
    Ok(out)
}

/// [`read_plain_wav`] 的 `hound::WavReader` 腿：路径腿与字节腿共用同一份
/// 格式校验与样本读取（⛔ 不许各写一份：位深/越界口径漂移会直接改渲染字节）。
fn read_plain_wav_from_reader(
    reader: &mut WavReader<impl std::io::Read + std::io::Seek>,
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    let spec = reader.spec();
    let format = PcmFormat {
        channels: spec.channels,
        sample_rate: spec.sample_rate,
        bits_per_sample: spec.bits_per_sample,
        is_float: spec.sample_format == SampleFormat::Float,
        channel_mask: None,
    };
    check_container_fields(&format)?;
    // 预算预检在**任何样本分配之前**：`duration()` 是头字段声明的帧数
    // （`hound` 在 `open` 时由 `data` 长度算出），超限即拒，不读一字节样本。
    // 注意顺序：`duration()` 内部除以声道数，声道数为 0 时会 panic ——
    // 因此它只能出现在 `check_container_fields` 之后。
    let frames = u64::from(reader.duration());
    check_read_budget(&format, frames, budget)?;
    let limit_samples = budget.interleaved_samples_limit();
    // 声明的交错样本数（`frames × channels`）：两数各在 `u32`／`u16` 内，
    // 乘积放得进 `u64`，不会回绕。
    let declared_samples = frames * u64::from(format.channels);
    let buffer = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => PcmBuffer::Int16(collect_samples_capped(
            reader.samples::<i16>(),
            declared_samples,
            limit_samples,
        )?),
        (SampleFormat::Int, 24) => PcmBuffer::Int24(collect_samples_capped(
            reader.samples::<i32>(),
            declared_samples,
            limit_samples,
        )?),
        (SampleFormat::Float, 32) => PcmBuffer::Float32(collect_samples_capped(
            reader.samples::<f32>(),
            declared_samples,
            limit_samples,
        )?),
        (_, bits) => return Err(WavError::UnsupportedDepth(bits)),
    };
    if !buffer.is_in_range() {
        return Err(WavError::RejectedFormat {
            field: "samples",
            detail: format!("读到的样本越界: {:?}", buffer.depth()),
        });
    }
    Ok((format, buffer))
}

/// 读一份普通 RIFF WAV 并折成**单声道 `f32`**（归一化到 `[-1, 1]`）。
///
/// 返回 `(单声道 PCM, 文件采样率 Hz, 如实描述)`；描述形如
/// `file(<path> frames=N rate=R)`。
///
/// ## 归一化口径（**唯一一份**，`app` 与 `mcp` 共用）
///
/// | 输入 | 处理 |
/// | :--- | :--- |
/// | `Float32` | **直用**（`BitDepth::scale` 对浮点会 panic ⇒ 必须先分流） |
/// | `Int16` / `Int24` | 除以 `BitDepth::scale()` = **`2^(bits-1)`**（`32768` / `8388608`） |
/// | 多声道 | 按声道数 `step_by(channels)` 取**第 0 声道**（⛔ 不做降混——本仓没有"怎么混"的裁决） |
///
/// ## 为什么分母是 `2^(bits-1)` 而**不是** `2^(bits-1) - 1`（`#254`）
///
/// 二补码 `n` 位的取值区间是 `[-2^(n-1), 2^(n-1) - 1]` —— **负端比正端多一个码**。
/// 除 `2^(n-1) - 1`（`full_scale_max`）⇒ 负满量程 `-32768` 映射到 `-1.0000305…`，
/// **越出满量程 1 LSB**；除 `2^(n-1)` ⇒ 得到 `[-1.0, 1 - 2^-(n-1)]`，负端**正好** `-1.0`
/// 且永不越界。等价理由：`BitDepth::scale()` 就是**量化器**里 `[-1, 1] → LSB` 的系数
/// （`dither::quantize_i16` / `quantize_i24`），本函数是它的**逆** ⇒ 用同一个 `2^(n-1)`
/// 才能让 `解码(量化(x)) == x` 对满量程也成立。
///
/// ⚠ `symphonia`（MCP 腿、`yeban-decode`）本来就用 `2^(n-1)`。`#253` 测出两侧
/// **峰值比 `32767/32768` ＝ `0.999969483`**、16-bit 素材摘要不同 —— 根因就在这里；
/// `#254` 把这条腿对齐到 `2^(n-1)` ⇒ 两侧对整数素材**逐位相同**。
///
/// ## 为什么这个函数住在 `yeban-render`
///
/// 归一化需要的三样东西（[`read_plain_wav`]、[`crate::dither::PcmBuffer`]、
/// [`crate::dither::BitDepth`]）**都已经在本 crate 里**，而 `yeban-app` 与
/// `yeban-mcp` **都**依赖本 crate。放在这里 ⇒ 两处调用方共用一份口径，
/// ⛔ 不需要新 crate、⛔ 不需要新依赖。
///
/// ## 字节腿（采样内嵌）
///
/// [`read_plain_wav_mono_f32_from_bytes`] 与本函数**同一份换算**
/// （[`mono_f32_from_plain`]），只差输入是内存字节而不是磁盘路径 ——
/// 内嵌样本（CAS 字节）与盘上样本解出的 PCM **逐位相同**，`display` 是
/// 渲染根相对键（跨机稳定的描述，不含本机绝对路径）。
///
/// # Errors
///
/// 与 [`read_plain_wav`] 同（位深不支持 / 格式整体不可用 / 样本越界 / I/O 失败）。
pub fn read_plain_wav_mono_f32(
    path: impl AsRef<Path>,
) -> Result<(Vec<f32>, u32, String), WavError> {
    let path = path.as_ref();
    let display = path.display().to_string();
    let (format, buffer) = read_plain_wav(path)?;
    mono_f32_from_plain(format, buffer, &display)
}

/// 与 [`read_plain_wav_mono_f32`] 同口径的**内存字节**腿：`bytes` 是一份完整 WAV
/// 的字节（通常来自容器 CAS 池），`display` 只进描述串（`file(<display> …)`）。
///
/// # Errors
///
/// 与 [`read_plain_wav_mono_f32`] 同；另：`bytes` 不是合法 WAV ⇒ `Hound` 错误。
pub fn read_plain_wav_mono_f32_from_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<(Vec<f32>, u32, String), WavError> {
    let (format, buffer) = read_plain_wav_bytes(bytes)?;
    mono_f32_from_plain(format, buffer, display)
}

/// ⭐ **保声道腿**（立体声样本通路片）：与 [`read_plain_wav_mono_f32`] **同一份
/// 换算**（[`interleaved_f32_from_plain`]），但⛔ 不折声道 —— 返回
/// `(交错样本, 声道数, 采样率, 描述)`，立体声文件左右声道逐帧交错原样保留。
///
/// 单声道腿与本腿共用换算本体 ⇒ 同一文件两腿的声道 0 **逐位相同**
/// （单声道腿 = 本腿输出按声道数 `step_by` 取 0，见 [`mono_f32_from_plain`]）。
/// 声道数 >2 的文件本腿同样原样读出（拒绝/告警是**调用方**的装载口径，
/// 本腿只如实交出文件里有什么）。
///
/// # Errors
///
/// 与 [`read_plain_wav_mono_f32`] 同。
pub fn read_plain_wav_f32(
    path: impl AsRef<Path>,
) -> Result<(Vec<f32>, u16, u32, String), WavError> {
    let path = path.as_ref();
    let display = path.display().to_string();
    let (format, buffer) = read_plain_wav(path)?;
    channels_f32_from_plain(format, buffer, &display)
}

/// 与 [`read_plain_wav_f32`] 同口径的**内存字节**腿（内嵌样本用）。
///
/// # Errors
///
/// 与 [`read_plain_wav_f32`] 同。
pub fn read_plain_wav_f32_from_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<(Vec<f32>, u16, u32, String), WavError> {
    let (format, buffer) = read_plain_wav_bytes(bytes)?;
    channels_f32_from_plain(format, buffer, display)
}

/// [`read_plain_wav`] 的内存字节腿：`bytes` 是一份完整 WAV 的字节。
///
/// # Errors
///
/// 与 [`read_plain_wav`] 同（位深不支持 / 格式整体不可用 / 样本越界 / 预算超限）。
pub fn read_plain_wav_bytes(bytes: &[u8]) -> Result<(PcmFormat, PcmBuffer), WavError> {
    read_plain_wav_bytes_with_budget(bytes, &WavReadBudget::default())
}

/// 与 [`read_plain_wav_bytes`] 同，但调用方显式给读取预算（见 [`WavReadBudget`]）。
///
/// # Errors
///
/// 与 [`read_plain_wav_bytes`] 同。
pub fn read_plain_wav_bytes_with_budget(
    bytes: &[u8],
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    match WavReader::new(std::io::Cursor::new(bytes)) {
        Ok(mut reader) => read_plain_wav_from_reader(&mut reader, budget),
        Err(hound_error) => read_lenient_wav_bytes(bytes, budget).map_err(|fallback_error| {
            WavError::Hound(format!(
                "hound: {hound_error}; lenient RIFF: {fallback_error}"
            ))
        }),
    }
}

/// 兼容 RIFF 的样本格式（只在 hound 拒绝时使用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LenientKind {
    Int16,
    Int24,
    Float32,
}

/// 一次 RIFF 扫描后的布局；不解码样本。
#[derive(Clone, Copy, Debug)]
struct LenientLayout {
    format: PcmFormat,
    kind: LenientKind,
    data_offset: usize,
    data_bytes: usize,
    frame_bytes: usize,
}

fn lenient_error(detail: impl Into<String>) -> WavError {
    WavError::Hound(format!("lenient RIFF: {}", detail.into()))
}

/// 严格扫描 RIFF 头、`fmt ` 与 `data`；只接受本仓支持的 PCM / IEEE float 位深。
///
/// 兼容点（都是 hound 会拒、但 RIFF 规范允许或野外常见的布局）：
/// - `data` 长度按帧对齐后最多余 1 字节：按 RIFF 的偶数字节填充规则丢弃该填充字节；
/// - `fmt ` 长度不是 16 / 18 / 40：读前 16 字节，忽略扩展尾巴；
/// - `WAVE_FORMAT_EXTENSIBLE`（`0xFFFE`）：从 SubFormat GUID 取真实格式。
///
/// 仍拒绝：坏 `RIFF/WAVE` 魔数、chunk 越界/截断、无 `fmt `/`data`、0 声道/0 采样率、
/// 不支持的位深、`data` 余数 >1（那是真损坏，不是填充）。
fn parse_lenient_layout(bytes: &[u8]) -> Result<LenientLayout, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(lenient_error("不是 RIFF/WAVE 容器"));
    }
    let mut pos = 12_usize;
    type FmtFields<'a> = (u16, u16, u32, u16, u16, &'a [u8]);
    let mut fmt: Option<FmtFields<'_>> = None;
    let mut data: Option<(usize, usize)> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let body = pos + 8;
        if size > bytes.len().saturating_sub(body) {
            return Err(lenient_error(format!(
                "chunk {:?} 声明 {size} 字节，文件只剩 {} 字节",
                String::from_utf8_lossy(id),
                bytes.len() - body
            )));
        }
        if id == b"fmt " {
            if size < 16 {
                return Err(lenient_error(format!("fmt chunk 只有 {size} 字节")));
            }
            let f = &bytes[body..body + size];
            let audio_format = u16::from_le_bytes([f[0], f[1]]);
            let channels = u16::from_le_bytes([f[2], f[3]]);
            let sample_rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            let block_align = u16::from_le_bytes([f[12], f[13]]);
            let container_bits = u16::from_le_bytes([f[14], f[15]]);
            fmt = Some((
                audio_format,
                channels,
                sample_rate,
                block_align,
                container_bits,
                f,
            ));
        } else if id == b"data" && data.is_none() {
            data = Some((body, size));
        }
        // RIFF chunk 本身按偶数字节对齐；size 为奇数时后面有一个填充字节。
        pos = body + size + (size & 1);
    }
    let (audio_format, channels, sample_rate, block_align, container_bits, f) =
        fmt.ok_or_else(|| lenient_error("缺少 fmt chunk"))?;
    let (data_offset, data_bytes) = data.ok_or_else(|| lenient_error("缺少 data chunk"))?;
    if channels == 0 || sample_rate == 0 {
        return Err(lenient_error("声道数或采样率为 0"));
    }

    let mut bits = container_bits;
    let mut format_code = audio_format;
    if audio_format == 0xFFFE {
        if f.len() < 40 {
            return Err(lenient_error(
                "WAVE_FORMAT_EXTENSIBLE 的 fmt chunk 不足 40 字节",
            ));
        }
        let valid_bits = u16::from_le_bytes([f[18], f[19]]);
        let subformat = u16::from_le_bytes([f[24], f[25]]);
        let guid_tail = &f[26..40];
        const EXPECTED_TAIL: [u8; 14] = [
            0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
        ];
        if guid_tail != EXPECTED_TAIL {
            return Err(lenient_error(
                "WAVE_FORMAT_EXTENSIBLE 的 SubFormat GUID 非法",
            ));
        }
        format_code = subformat;
        if (8..=container_bits).contains(&valid_bits) {
            bits = valid_bits;
        }
    }

    let kind = match (format_code, bits) {
        (1, 16) => LenientKind::Int16,
        (1, 24) => LenientKind::Int24,
        (3, 32) => LenientKind::Float32,
        (_, other_bits) => return Err(WavError::UnsupportedDepth(other_bits)),
    };
    let sample_bytes = match kind {
        LenientKind::Int16 => 2,
        LenientKind::Int24 => 3,
        LenientKind::Float32 => 4,
    };
    let frame_bytes = usize::from(channels) * sample_bytes;
    let declared_block_align = usize::from(block_align);
    // 允许 block_align 省略（0）；非零时必须与真实帧长一致，避免按错误步长
    // 抽出拼接样本。24-bit 的 24-in-32 布局不在本仓支持范围内，明确拒绝。
    if declared_block_align != 0 && declared_block_align != frame_bytes {
        return Err(lenient_error(format!(
            "block_align={declared_block_align} 与 {channels} 声道 × {sample_bytes} 字节不一致"
        )));
    }
    let remainder = data_bytes % frame_bytes;
    if remainder > 1 {
        return Err(lenient_error(format!(
            "data 长 {data_bytes} 字节，按 {frame_bytes} 字节/帧对齐后余 {remainder}（仅允许 1 字节 RIFF 填充）"
        )));
    }
    Ok(LenientLayout {
        format: PcmFormat {
            channels,
            sample_rate,
            bits_per_sample: bits,
            is_float: matches!(kind, LenientKind::Float32),
            channel_mask: None,
        },
        kind,
        data_offset,
        data_bytes,
        frame_bytes,
    })
}

fn read_lenient_wav_path(
    path: &Path,
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    let bytes = fs::read(path).map_err(|error| WavError::Io {
        path: path.to_path_buf(),
        action: "读取非标准 RIFF WAV",
        detail: error.to_string(),
    })?;
    read_lenient_wav_bytes(&bytes, budget)
}

fn read_lenient_wav_bytes(
    bytes: &[u8],
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    let layout = parse_lenient_layout(bytes)?;
    check_container_fields(&layout.format)?;
    let frames = u64::try_from(layout.data_bytes / layout.frame_bytes).unwrap_or(u64::MAX);
    check_read_budget(&layout.format, frames, budget)?;
    let usable = layout.data_bytes - (layout.data_bytes % layout.frame_bytes);
    if layout.data_bytes > 0 && usable == 0 {
        return Err(lenient_error(format!(
            "data 只有 {} 字节，不足一帧（{} 字节/帧），不是可忽略的填充",
            layout.data_bytes, layout.frame_bytes
        )));
    }
    let data = &bytes[layout.data_offset..layout.data_offset + usable];
    let buffer = match layout.kind {
        LenientKind::Int16 => PcmBuffer::Int16(
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|c| i16::from_le_bytes(*c))
                .collect(),
        ),
        LenientKind::Int24 => PcmBuffer::Int24(
            data.as_chunks::<3>()
                .0
                .iter()
                .map(|c| {
                    // 24-bit 小端，符号扩展到 i32 的高 8 位。
                    (i32::from(c[0]) | (i32::from(c[1]) << 8) | (i32::from(c[2]) << 16)) << 8 >> 8
                })
                .collect(),
        ),
        LenientKind::Float32 => PcmBuffer::Float32(
            data.as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect(),
        ),
    };
    if !buffer.is_in_range() {
        return Err(WavError::RejectedFormat {
            field: "samples",
            detail: format!("读到的样本越界: {:?}", buffer.depth()),
        });
    }
    Ok((layout.format, buffer))
}

fn probe_lenient_wav_path(path: &Path, budget: &WavReadBudget) -> Result<WavHeaderProbe, WavError> {
    let bytes = fs::read(path).map_err(|error| WavError::Io {
        path: path.to_path_buf(),
        action: "探测非标准 RIFF WAV",
        detail: error.to_string(),
    })?;
    let layout = parse_lenient_layout(&bytes)?;
    check_container_fields(&layout.format)?;
    let frames = u64::try_from(layout.data_bytes / layout.frame_bytes).unwrap_or(u64::MAX);
    check_read_budget(&layout.format, frames, budget)?;
    Ok(WavHeaderProbe {
        channels: layout.format.channels,
        sample_rate: layout.format.sample_rate,
    })
}

/// ⭐ **换算本体（全仓唯一一份）**：`hound` 读出的缓冲换成**交错** `f32`，
/// 声道原样保留（立体声样本通路片从 [`mono_f32_from_plain`] 拆出）。
///
/// ⚠ 顺序**必须**先判浮点：`BitDepth::scale` 对 `Float32` 是 panic。
/// `#254`：分母是 `2^(bits-1)`（`BitDepth::scale()`），⛔ 不是 `2^(bits-1) - 1`
/// （`full_scale_max()`）—— 后者把 `-32768` 映射成 `-1.0000305`，越出满量程。
/// 换算是**逐样本独立**的 ⇒ 先全量换算再按声道抽取，与先抽取再换算逐位相同。
fn interleaved_f32_from_plain(buffer: &PcmBuffer) -> Vec<f32> {
    let scale = match buffer.depth() {
        BitDepth::Float32 => 1.0_f32,
        depth => 1.0_f32 / depth.scale(),
    };
    match buffer {
        PcmBuffer::Int16(values) => values
            .iter()
            .map(|value| f32::from(*value) * scale)
            .collect(),
        PcmBuffer::Int24(values) => values.iter().map(|value| (*value as f32) * scale).collect(),
        PcmBuffer::Float32(values) => values.clone(),
    }
}

/// `hound` 读出的 `(格式, 缓冲)` 折成单声道 `f32`（与 [`read_plain_wav_mono_f32`]
/// 同一份换算，⛔ 不许各写一份：分母/声道口径漂移会直接改渲染字节）。
/// 折法 = 对 [`interleaved_f32_from_plain`] 的输出按声道数 `step_by` 取声道 0
/// ⇒ 与保声道腿的声道 0 逐位相同。
fn mono_f32_from_plain(
    format: PcmFormat,
    buffer: PcmBuffer,
    display: &str,
) -> Result<(Vec<f32>, u32, String), WavError> {
    let channels = usize::from(format.channels.max(1));
    let interleaved = interleaved_f32_from_plain(&buffer);
    let samples: Vec<f32> = interleaved.iter().step_by(channels).copied().collect();
    let describe = format!(
        "file({display} frames={} rate={})",
        samples.len(),
        format.sample_rate
    );
    Ok((samples, format.sample_rate, describe))
}

/// `hound` 读出的 `(格式, 缓冲)` 换成**保声道**交错 `f32`（[`read_plain_wav_f32`]
/// 的落点；换算本体与单声道腿共用，见 [`interleaved_f32_from_plain`]）。
fn channels_f32_from_plain(
    format: PcmFormat,
    buffer: PcmBuffer,
    display: &str,
) -> Result<(Vec<f32>, u16, u32, String), WavError> {
    let channels = format.channels.max(1);
    let samples = interleaved_f32_from_plain(&buffer);
    let describe = format!(
        "file({display} frames={} channels={} rate={})",
        samples.len() / usize::from(channels),
        channels,
        format.sample_rate
    );
    Ok((samples, channels, format.sample_rate, describe))
}

/// P3 流式：WAV 按需分页读取器（磁盘线程的 WAV 腿）。
///
/// ## 为什么是"按需读"而不是"映射"
///
/// 原定方案是内存映射（`mmap`）：文件映射进地址空间、按帧按需换算，
///
/// 常驻内存只有页表＋工作集。但 2026-11-04 实测推翻了前提：锁文件里唯一
/// 的映射库 `memmap2 0.9.11` 在 0.9 里把**全部**文件映射构造都改成了
/// `unsafe fn`（`Mmap::map`、`MmapOptions::map` 皆是，见其 `src/lib.rs`），
/// 而本 crate `#![forbid(unsafe_code)]` —— 按需读腿**不能**写进本 crate；
/// 新立一个允许 `unsafe` 的小 crate 又要改根清单（集成者专属，本线不动）。
/// 因此本腿改用纯 `std` 的 `Seek + Read` 按需读：**目标不变，机制换一条**。
///
/// 目标（与原定 mmap 腿逐条对齐）：整文件**不**解码进内存 —— 每次
/// `read_mono_frames`／`read_frames` 只 `seek` 到帧偏移、读一窗口字节、换算出 `f32`；
/// 常驻内存只有磁盘线程的环（有界）与本腿复用的窗口缓冲（有界）；
/// 页缓存仍由操作系统提供（`read` 同样走页缓存）。与 mmap 相比，唯一
/// 多出的是每窗口一次 `seek + read` 系统调用（页缓存命中时可忽略）
/// 与每缓存句柄一个打开的描述符（缓存上限 256 条 ⇒ 描述符上限同数，
/// 在默认 1024 软限制内）；而 mmap 的"零拷贝"在本架构里本就不存在 ——
/// 磁盘线程无论如何都要把样本**拷贝进环**（`SampleRing` 是独立缓冲）。
/// 接口与原定按需读腿同形（`open`／`frames`／`sample_hz`／`channels`／
/// `read_mono_frames`），将来若集成者授权新 crate 做映射隔离，本腿可直换。
/// 立体声样本通路（台账 §15.8 缺口二）后另加**保声道**的
/// [`read_frames`](PagedWav::read_frames)：交错读出全部声道，与整文件保声道腿
/// [`read_plain_wav_f32`] 逐位一致；`read_mono_frames` 保留原口径（取声道 0）。
///
/// ## 接受面（窄，⛔ 不贪）
///
/// 只接受 [`crate::rf64::parse_container`] 能解析、且满足下述全部条件的 WAV：
/// 整数 16/24 位、浮点 32 位；声道数 ≥ 1；采样率 > 0；`data` 负载长度是
/// `block_align` 的整数倍（末尾残帧 ⇒ 拒绝）。其余一切（ADPCM、8/32 位整数、
/// 扩展子格式之外的 GUID、残帧、非 WAV）一律 `Err` ⇒ 调用方**回落整文件腿**
/// （`read_plain_wav_mono_f32`），行为与 P2 之前逐字相同 —— 按需读腿只加速
/// 它能精确覆盖的格式，⛔ 不扩大"能读"的集合。
///
/// ## 逐位一致承诺
///
/// 同一文件，`read_mono_frames` 全量读出的 `f32` 与
/// [`read_plain_wav_mono_f32`] 的输出**逐位相同**：整数除数同为 `2^(bits-1)`
/// （`#254` 口径）、浮点直用、声道折叠同为"取第 0 声道"（⛔ 不降混）。
/// 判据见本模块测试（int16／int24／float32、单声道／立体声、data 前有
/// 杂 chunk 三组，全量比位）。
///
/// 同理，`read_frames` 全量交错读出与 [`read_plain_wav_f32`]（保声道腿）
/// **逐位相同**：两读法共用同一份逐样本换算（[`PagedWav::convert_sample`]），
/// 换算逐样本独立 ⇒ 取声道与换算顺序无关。判据见本模块测试
/// （立体声三位深全量比位＋窗口读切片对齐）。
///
/// ## 预算口径
///
/// 按需读腿**不**执行 `read_sample_file` 的单文件 64 MiB 上限：那条上限管的是
/// "解码拷贝常驻内存"，而按需读不拷贝 —— 常驻的是磁盘线程的环（有界）与窗口
/// 缓冲（有界）。文件数／帧数预算仍由调用方（装载层／预载收据）记账，
/// 本腿只报 `frames()`／`sample_hz()` 供记账。离线 P1 路径的 64 MiB 上限不动。
///
/// ## 生命周期
///
/// 句柄持有打开的 `File`（`open` 时定位一次 `data` 位置，之后每次读都
/// `seek` 回窗口起点 ⇒ **同一句柄可供多个声部共享**，磁盘线程串行喂环，
/// 共享不需要锁）；这正是 P3 样本回收缓存（`sfz_stream::SourceCache`）
/// 能缓存它的原因。流式解码器（FLAC／OGG）是有位置状态的，⛔ 不能这样共享。
pub struct PagedWav {
    file: std::fs::File,
    /// `data` 负载在文件里的起始偏移。
    data_start: u64,
    /// `data` 负载字节数（恒为 `block_align` 的整数倍，`open` 已验）。
    data_len: u64,
    /// 每帧字节数（`channels × bytes_per_sample`）。
    block_align: usize,
    /// 声道数（折叠时步长）。
    channels: usize,
    /// 采样率（Hz）。
    sample_rate: u32,
    /// 位深（整数 16／24；浮点时恒为 32）。
    bits: u16,
    /// 是否 IEEE 浮点容器。
    is_float: bool,
    /// 复用的窗口字节缓冲（磁盘线程侧分配，⛔ 不在音频回调里用）。
    scratch: Vec<u8>,
}

impl PagedWav {
    /// 打开一个 WAV 文件并定位 `data`（只读头、不解码、不拷贝样本）。
    ///
    /// # Errors
    ///
    /// 人话原因（调用方按"回落整文件腿"处理，⛔ 不是 `Fault`）：文件打不开、
    /// 不是 RIFF/RF64/WAVE 容器、`fmt `／`data` 缺失或非法、位深／声道／采样率
    /// 不在接受面、`data` 末尾残帧。注意：容器解析要读 `fmt ` 与 `data` 的位置，
    /// 因此 `open` 会把文件头读进一个临时缓冲（只读头，⛔ 不是整文件）；
    /// `data` 的声明长度按真实文件长度校验，`data` 负载超过 1 MiB 头不会误判；
    /// 头元数据本身超过 1 MiB（病态多 chunk）时同样 `Err` ⇒ 回落整文件腿。
    pub fn open(path: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        let mut file = std::fs::File::open(path)
            .map_err(|error| format!("{} ({})", path.display(), error.kind()))?;
        let len = file
            .metadata()
            .map_err(|error| format!("{}: 取长度失败 ({error})", path.display()))?
            .len();
        // 头缓冲上限 1 MiB：正常 WAV 的 fmt＋data 头在几百字节内；超限即回落。
        let head_len = len.min(1 << 20) as usize;
        let mut head = vec![0u8; head_len];
        file.read_exact(&mut head)
            .map_err(|error| format!("{}: 读头失败 ({error})", path.display()))?;
        let parsed = crate::rf64::parse_container_header(&head, len)
            .map_err(|error| format!("{}: 容器解析失败 ({error})", path.display()))?;
        let format = parsed.format;
        let data_range = parsed.data;
        let bytes_per_sample = usize::from(format.bytes_per_sample());
        let channels = usize::from(format.channels);
        let block_align = channels * bytes_per_sample;
        let data_len = (data_range.end - data_range.start) as u64;
        let int_ok = !format.is_float && matches!(format.bits_per_sample, 16 | 24);
        let float_ok = format.is_float && format.bits_per_sample == 32;
        if !int_ok && !float_ok {
            return Err(format!(
                "{}: 位深 {}（浮点：{}）不在按需读接受面（整数 16/24、浮点 32）",
                path.display(),
                format.bits_per_sample,
                format.is_float
            ));
        }
        if format.sample_rate == 0 {
            return Err(format!("{}: 采样率为 0", path.display()));
        }
        if block_align == 0 || !data_len.is_multiple_of(block_align as u64) {
            return Err(format!(
                "{}: data 负载 {} 字节不是帧对齐 {} 字节的整数倍",
                path.display(),
                data_len,
                block_align
            ));
        }
        Ok(Self {
            file,
            data_start: data_range.start as u64,
            data_len,
            block_align,
            channels,
            sample_rate: format.sample_rate,
            bits: format.bits_per_sample,
            is_float: format.is_float,
            scratch: Vec::new(),
        })
    }

    /// 总帧数（`data` 负载字节数 ÷ 帧对齐）。
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.data_len / (self.block_align as u64)
    }

    /// 采样率（Hz）。
    #[must_use]
    pub fn sample_hz(&self) -> u32 {
        self.sample_rate
    }

    /// 声道数。
    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// 把一帧字节里的第 `channel` 声道换算成 `f32`（两读法共用一份，
    /// ⛔ 不许各写一份：分母口径漂移会直接改渲染字节）。
    ///
    /// 换算口径与整文件腿 [`interleaved_f32_from_plain`] 逐字相同：整数除
    /// `2^(bits-1)`（`#254`）、浮点直用；逐样本独立 ⇒ 先换算哪个声道、
    /// 换算与取声道的先后都逐位相同。
    fn convert_sample(&self, frame_bytes: &[u8], channel: usize) -> f32 {
        let bytes_per_sample = self.block_align / self.channels;
        let sample = &frame_bytes[channel * bytes_per_sample..(channel + 1) * bytes_per_sample];
        if self.is_float {
            f32::from_le_bytes(sample.try_into().expect("浮点样本恰好 4 字节"))
        } else {
            match self.bits {
                16 => {
                    let value =
                        i16::from_le_bytes(sample.try_into().expect("16 位样本恰好 2 字节"));
                    f32::from(value) * (1.0_f32 / 32768.0)
                }
                24 => {
                    let raw =
                        (sample[0] as i32) | ((sample[1] as i32) << 8) | ((sample[2] as i32) << 16);
                    let value = if raw & 0x800000 != 0 {
                        raw - 0x1000000
                    } else {
                        raw
                    };
                    (value as f32) * (1.0_f32 / 8388608.0)
                }
                _ => unreachable!("open 已把整数位深收敛到 16/24，浮点只留 32 位直用分支"),
            }
        }
    }

    /// 读一窗口原始字节进复用缓冲：从 `start_frame` 起 `count` 帧。
    /// `seek`／读失败（文件被删／截断）返回 `None` —— 调用方按"流已尽"
    /// 处理（返回 0 帧），⛔ 不把 IO 错升级成音频路径里的错误。
    fn read_window(&mut self, start_frame: u64, count: usize) -> Option<()> {
        use std::io::{Read as _, Seek as _};
        let byte_count = count * self.block_align;
        if self.scratch.len() < byte_count {
            self.scratch.resize(byte_count, 0);
        }
        let byte_offset = self.data_start + start_frame * (self.block_align as u64);
        self.file.seek(std::io::SeekFrom::Start(byte_offset)).ok()?;
        self.file.read_exact(&mut self.scratch[..byte_count]).ok()
    }

    /// 从 `start_frame` 起读单声道（第 0 声道）帧进 `out`，返回实读帧数。
    ///
    /// 换算口径与 [`read_plain_wav_mono_f32`] 逐字相同（整数除 `2^(bits-1)`、
    /// 浮点直用）；`start_frame` 越界或 `out` 为空时返回 0。读盘中途出错
    /// （文件被删／截断）时返回 0 —— 调用方按"流已尽"处理，与
    /// 整文件腿读失败时的"恒静音＋已播完"结局同类（⛔ 不把 IO 错升级成
    /// 音频回调里的错误）。
    pub fn read_mono_frames(&mut self, start_frame: u64, out: &mut [f32]) -> usize {
        let total = self.frames();
        if start_frame >= total || out.is_empty() {
            return 0;
        }
        let count = (out.len() as u64).min(total - start_frame) as usize;
        if self.read_window(start_frame, count).is_none() {
            return 0;
        }
        for (frame_bytes, slot) in self
            .scratch
            .chunks_exact(self.block_align)
            .zip(out.iter_mut())
            .take(count)
        {
            *slot = self.convert_sample(frame_bytes, 0);
        }
        count
    }

    /// 从 `start_frame` 起**保声道**读帧进 `out`（交错：同一帧的各声道相邻），
    /// 返回实读帧数（台账 §15.8 缺口二：流式读腿立体声化）。
    ///
    /// `out` 按交错样本计长：至多读 `out.len() / channels()` 帧（不足一帧的
    /// 尾部样本不写）。全量读出与整文件保声道腿 [`read_plain_wav_f32`]
    /// **逐位相同**（共用 [`PagedWav::convert_sample`]，见结构体文档的
    /// 逐位一致承诺）；单声道文件上与 [`PagedWav::read_mono_frames`] 逐位相同。
    /// 越界／空 `out`／读盘出错时返回 0（口径与 `read_mono_frames` 同）。
    ///
    /// ⚠ 本腿如实交出文件里的全部声道（>2 声道也读）：声道数上限是
    /// **调用方**的装载口径（台账 §15.5），喂环层（`sfz_stream`）在打开后
    /// 按 `channels()` 响亮拒绝 >2，与 app 两条解码腿同口径。
    pub fn read_frames(&mut self, start_frame: u64, out: &mut [f32]) -> usize {
        let total = self.frames();
        if start_frame >= total || out.is_empty() {
            return 0;
        }
        let wanted = out.len() / self.channels;
        if wanted == 0 {
            return 0;
        }
        let count = (wanted as u64).min(total - start_frame) as usize;
        if self.read_window(start_frame, count).is_none() {
            return 0;
        }
        for (frame_index, frame_bytes) in self
            .scratch
            .chunks_exact(self.block_align)
            .take(count)
            .enumerate()
        {
            for channel in 0..self.channels {
                out[frame_index * self.channels + channel] =
                    self.convert_sample(frame_bytes, channel);
            }
        }
        count
    }
}

/// WAV 里的 chunk 布局（fourcc + 负载长度, 按文件顺序）。
///
/// 用 [`crate::rf64::chunk_order`] 与 [`crate::rf64::chunk_lengths`] 取得,
/// 于是"普通 WAV 的 chunk 顺序与长度"这条判据**不依赖 hound 的解析器**。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkLayout {
    /// `(fourcc, 负载长度)`。
    pub entries: Vec<([u8; 4], usize)>,
}

impl ChunkLayout {
    /// 顺序化的 fourcc 列表。
    #[must_use]
    pub fn order(&self) -> Vec<[u8; 4]> {
        self.entries.iter().map(|(fourcc, _)| *fourcc).collect()
    }

    /// 某个 chunk 的负载长度。
    #[must_use]
    pub fn len_of(&self, fourcc: &[u8; 4]) -> Option<usize> {
        self.entries
            .iter()
            .find(|(id, _)| id == fourcc)
            .map(|(_, len)| *len)
    }

    /// 从一个完整 WAV 的字节里读出 chunk 布局。
    ///
    /// # Errors
    ///
    /// 容器结构非法（转发 [`crate::rf64::parse_container`] 的错误）。
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, crate::rf64::Rf64Error> {
        let parsed = crate::rf64::parse_container(bytes)?;
        Ok(Self {
            entries: parsed
                .chunks
                .iter()
                .map(|chunk| (chunk.fourcc, chunk.payload_len))
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dither::quantize;
    use crate::rng::DeterministicDitherRng;

    fn ramp(len: usize) -> Vec<f32> {
        (0..len)
            .map(|index| {
                let t = index as f32 / len as f32;
                t * 1.6 - 0.8
            })
            .collect()
    }

    #[test]
    fn competing_create_only_wav_writes_keep_the_first_publish() {
        let directory = tempfile::tempdir().expect("scratch directory");
        let path = directory.path().join("race.wav");
        let format = PcmFormat::integer(1, 48_000, 16);
        let barrier = std::sync::Barrier::new(2);
        let first = PcmBuffer::Int16(vec![100; 32]);
        let second = PcmBuffer::Int16(vec![200; 32]);
        let publish = |buffer: &PcmBuffer| {
            barrier.wait();
            write_plain_wav_to_target(WavWriteTarget::CreateNew(&path), &format, buffer)
        };

        let (left, right) = std::thread::scope(|scope| {
            let left = scope.spawn(|| publish(&first));
            let right = publish(&second);
            (left.join().expect("writer thread"), right)
        });
        let winner = match (left, right) {
            (Ok(WavDurability::Durable), Err(WavPublishError::TargetExists { path: conflict })) => {
                assert_eq!(conflict, path);
                first
            }
            (Err(WavPublishError::TargetExists { path: conflict }), Ok(WavDurability::Durable)) => {
                assert_eq!(conflict, path);
                second
            }
            results => panic!("expected one successful publish and one conflict: {results:?}"),
        };
        let (_, samples) = read_plain_wav(&path).expect("read the winning file");
        assert_eq!(samples, winner);
        let entries = fs::read_dir(directory.path()).expect("list the directory");
        for entry in entries {
            assert_eq!(
                entry.expect("directory entry").path(),
                path,
                "temporary file leaked"
            );
        }
    }

    /// 判据 1: `hound` 能读回本 crate 写出的普通 RIFF WAV（逐样本一致）。
    #[test]
    fn hound_reads_the_wav_written_by_our_rf64_module() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("ours.wav");

        let input = ramp(512);
        let mut rng = DeterministicDitherRng::new(0x1234_5678);
        let pcm = quantize(&input, BitDepth::Int24, &mut rng);
        let format = PcmFormat::integer(2, 48_000, 24);
        let payload = pcm.to_le_bytes();

        let plan = crate::rf64::ContainerPlan::for_payload(
            crate::rf64::ContainerKind::Riff,
            format,
            payload.len() as u64,
            (input.len() / 2) as u64,
            None,
        );
        let mut file = std::fs::File::create(&path).expect("创建文件");
        crate::rf64::write_container(&mut file, &plan, &payload).expect("写入");
        drop(file);

        let (read_format, read_pcm) = read_plain_wav(&path).expect("hound 读回");
        assert_eq!(read_format.channels, 2);
        assert_eq!(read_format.sample_rate, 48_000);
        assert_eq!(read_format.bits_per_sample, 24);
        assert!(!read_format.is_float);
        assert_eq!(read_pcm, pcm, "hound 读到的样本必须与我们写的一致");
    }

    /// 写中失败（由测试注入在第 N 个样本前）必须保留旧目标、清掉同目录临时文件。
    ///
    /// 这条钉住的是“目标路径不留半成品”：旧实现直接 `WavWriter::create(path)`，
    /// 写到第 3 个样本就报错时，`path` 已被截成 68 字节的 RIFF 头；原子实现先写
    /// 临时文件，`finalize`/刷盘成功前绝不碰目标。
    #[test]
    fn a_mid_write_failure_preserves_the_target_and_leaves_no_temp() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("take.wav");
        let format = PcmFormat::integer(1, 48_000, 16);
        write_plain_wav(&path, &format, &PcmBuffer::Int16(vec![1, 2, 3, 4]))
            .expect("先写一份旧导出");
        let previous = std::fs::read(&path).expect("读旧导出");

        let buffer = PcmBuffer::Int16(vec![11, 22, 33, 44]);
        WAV_FAIL_AFTER_SAMPLE.with(|cell| cell.set(Some(2)));
        let error = write_plain_wav(&path, &format, &buffer).expect_err("注入的写中失败");
        WAV_FAIL_AFTER_SAMPLE.with(|cell| cell.set(None));

        assert!(
            matches!(
                error,
                WavError::Io {
                    action: "写 WAV 样本",
                    ..
                }
            ),
            "必须是写样本阶段的 I/O 失败，实际: {error:?}"
        );
        assert_eq!(
            std::fs::read(&path).expect("读旧导出"),
            previous,
            "写中失败后目标必须还是旧内容，绝不能被截断"
        );
        let leftovers: Vec<_> = std::fs::read_dir(directory.path())
            .expect("列临时目录")
            .map(|entry| entry.expect("目录项").file_name())
            .filter(|name| name.to_string_lossy().contains(WAV_TEMP_INFIX))
            .collect();
        assert!(
            leftovers.is_empty(),
            "失败后不得留下临时文件: {leftovers:?}"
        );
    }

    /// T-FIX-690：目录刷盘失败（注入）是"已提交、持久化未确认"，不是写入失败。
    ///
    /// `rename` 已成功 ⇒ 目标文件**已经**是新字节：写入口必须返回
    /// `Ok(WavDurability::Warning)`（带目录路径与底层错误），文件内容完整在位
    /// —— ⛔ 不报错、⛔ 不回滚、⛔ 不说"写入失败"。同时钉住健康路径字节逐位不变：
    /// 注入开与关写出的文件必须逐字节相同（第 3.5 步只刷目录，不碰文件字节）。
    #[test]
    #[cfg(unix)]
    fn a_dir_sync_failure_is_a_durability_warning_and_leaves_the_file_intact() {
        let format = PcmFormat::integer(1, 48_000, 16);
        let buffer = PcmBuffer::Int16(vec![1, 2, 3, 4, 5, 6, 7, 8]);

        let warned_dir = tempfile::tempdir().expect("临时目录");
        let warned_path = warned_dir.path().join("warned.wav");
        WAV_DIR_SYNC_INJECTION.with(|cell| cell.set(true));
        let durability = write_plain_wav_with_durability(&warned_path, &format, &buffer)
            .expect("注入的目录刷盘失败不能变成写入失败");
        WAV_DIR_SYNC_INJECTION.with(|cell| cell.set(false));

        let message = durability.warning().expect("必须是 Warning, 不是 Durable");
        assert!(
            message.contains("目录项未确认持久化"),
            "警告必须说清\"目录项未确认持久化\"这个事实，实际: {message}"
        );
        assert!(
            message.contains(&*warned_dir.path().to_string_lossy()),
            "警告必须带目录路径，实际: {message}"
        );
        assert!(
            message.contains("注入的目录刷盘失败"),
            "警告必须带底层错误，实际: {message}"
        );
        let warned_bytes = std::fs::read(&warned_path).expect("读警告路径文件");
        let (read_format, read_pcm) = read_plain_wav(&warned_path).expect("警告路径文件必须能读回");
        assert_eq!(read_format.sample_rate, 48_000);
        assert_eq!(read_pcm, buffer, "警告路径的文件样本必须完整在位");

        let clean_dir = tempfile::tempdir().expect("临时目录");
        let clean_path = clean_dir.path().join("clean.wav");
        let clean = write_plain_wav_with_durability(&clean_path, &format, &buffer)
            .expect("健康路径必须写得出去");
        assert_eq!(clean, WavDurability::Durable, "健康路径必须是 Durable");
        assert_eq!(
            std::fs::read(&clean_path).expect("读健康路径文件"),
            warned_bytes,
            "第 3.5 步只刷目录：注入开与关写出的文件必须逐字节相同"
        );
    }

    /// T-FIX-690：健康路径返回 `Durable`，且旧入口 `write_plain_wav` 仍能写
    /// （它把读数吞掉，见其文档；要读数请用 `write_plain_wav_with_durability`）。
    #[test]
    #[cfg(unix)]
    fn a_healthy_write_reports_durable() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("healthy.wav");
        let format = PcmFormat::integer(1, 48_000, 16);
        let buffer = PcmBuffer::Int16(vec![-1, 0, 1, 2]);
        let durability =
            write_plain_wav_with_durability(&path, &format, &buffer).expect("健康路径必须写得出去");
        assert_eq!(durability, WavDurability::Durable);
        assert!(durability.warning().is_none());
        write_plain_wav(&path, &format, &buffer).expect("旧入口仍能写");
    }

    /// 判据 2: 本 crate 的读取器能解析 `hound` 写出的 WAV, 且 `fmt `/`data` 长度正确。
    #[test]
    fn our_reader_parses_the_wav_written_by_hound() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("hound16.wav");

        let samples: Vec<f32> = ramp(64);
        let pcm = PcmBuffer::Int16(
            samples
                .iter()
                .map(|&sample| (sample * 32_768.0).clamp(-32_768.0, 32_767.0) as i16)
                .collect(),
        );
        let format = PcmFormat::integer(1, 44_100, 16);
        write_plain_wav(&path, &format, &pcm).expect("hound 写入");

        let bytes = std::fs::read(&path).expect("读文件");
        let parsed = crate::rf64::parse_container(&bytes).expect("我校的读取器解析");
        assert_eq!(parsed.kind, crate::rf64::ContainerKind::Riff);
        assert_eq!(parsed.format.channels, 1);
        assert_eq!(parsed.format.sample_rate, 44_100);
        assert_eq!(parsed.format.bits_per_sample, 16);
        assert_eq!(&bytes[parsed.data.clone()], pcm.to_le_bytes().as_slice());

        let layout = ChunkLayout::from_bytes(&bytes).expect("chunk 布局");
        assert_eq!(
            layout.len_of(b"fmt "),
            Some(16),
            "单声道 16-bit 用 16 字节 fmt"
        );
        assert_eq!(layout.len_of(b"data"), Some(64 * 2));
        assert!(layout.order().contains(b"data"));
    }

    /// 判据 3: 16 / 24 / 32f 三种位深经 `hound` 往返都逐位一致。
    #[test]
    fn every_bit_depth_round_trips_through_hound() {
        let directory = tempfile::tempdir().expect("临时目录");
        let input = ramp(256);
        let cases: [(BitDepth, PcmFormat); 3] = [
            (BitDepth::Int16, PcmFormat::integer(2, 48_000, 16)),
            (BitDepth::Int24, PcmFormat::integer(2, 48_000, 24)),
            (BitDepth::Float32, PcmFormat::float(2, 48_000, 32)),
        ];
        for (depth, format) in cases {
            let depth_bits = depth.bits();
            let path = directory.path().join(format!("depth{depth_bits}.wav"));
            let mut rng = DeterministicDitherRng::new(9);
            let pcm = quantize(&input, depth, &mut rng);
            write_plain_wav(&path, &format, &pcm).expect("hound 写入");
            let (read_format, read_pcm) = read_plain_wav(&path).expect("hound 读回");
            assert_eq!(read_format, format, "{depth:?} 的格式应该一致");
            assert_eq!(read_pcm, pcm, "{depth:?} 的样本应该逐位一致");
        }
    }

    /// 判据 4: 6 声道 `WAVE_FORMAT_EXTENSIBLE` 能被独立的第三方读取器接受。
    /// 这条把 `rf64` 的 EXTENSIBLE 头部（40 字节 `fmt `、`cbSize` 22、标准 GUID）
    /// 交给 `hound` 当裁判。
    #[test]
    fn hound_accepts_our_extensible_six_channel_header() {
        let directory = tempfile::tempdir().expect("临时目录");
        let format = PcmFormat {
            channel_mask: Some(0x3F),
            ..PcmFormat::float(6, 48_000, 32)
        };
        let payload = vec![0u8; 6 * 4 * 8];
        // `hound` 不支持 RF64 顶层 fourcc, 因此把同一份 `fmt ` 负载放进 RIFF 容器
        // 再交给它 —— 被验证的是 EXTENSIBLE 头部本身。
        let riff_path = directory.path().join("surround.riff.wav");
        let riff_plan = crate::rf64::ContainerPlan::for_payload(
            crate::rf64::ContainerKind::Riff,
            format,
            payload.len() as u64,
            8,
            None,
        );
        let mut riff_file = std::fs::File::create(&riff_path).expect("创建文件");
        crate::rf64::write_container(&mut riff_file, &riff_plan, &payload).expect("写入");
        drop(riff_file);

        let (read_format, read_pcm) = read_plain_wav(&riff_path).expect("hound 读回");
        assert_eq!(read_format.channels, 6);
        assert_eq!(read_format.bits_per_sample, 32);
        assert!(read_format.is_float);
        assert_eq!(read_pcm.len(), 48);
        assert!(read_pcm.to_le_bytes().iter().all(|&byte| byte == 0));
    }

    /// 判据 5: 格式与缓冲不匹配、以及不支持的位深都被明确拒绝。
    /// 判据 4b: 我们写出的**浮点** RIFF 现在带 `fact` chunk（非 PCM 的必填项,
    /// 见 [`crate::rf64`] 模块头的核验表）, 而独立的第三方读取器 `hound` **仍然**
    /// 能逐位读回 —— 这是"新增的 chunk 没有把文件读坏"的第三方见证。
    ///
    /// 同时本 crate 的读取器必须报告 `fact` 的载荷长度 = 4 字节（`u32` 帧数）。
    ///
    /// **两份写入器在这里刻意不同**（如实登记）: [`write_plain_wav`] 走 `hound`,
    /// 而 hound **从不写** `fact` —— 它 `src/write.rs` 的原话是 "Hound never writes a
    /// fact chunk. For all the formats that Hound can write, the fact chunk is
    /// redundant." 本仓库不改第三方实现 ⇒ 浮点 + `fact` 只由 [`crate::rf64`] 的
    /// 生产写入器提供; 本判据覆盖的也是那一条路径。
    #[test]
    fn hound_reads_the_float_riff_that_carries_our_fact_chunk() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("float-fact.wav");

        let format = PcmFormat::float(2, 48_000, 32);
        let samples = ramp(64);
        let payload: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let frames = (samples.len() / 2) as u64;
        let plan = crate::rf64::ContainerPlan::for_payload(
            crate::rf64::ContainerKind::Riff,
            format,
            payload.len() as u64,
            frames,
            None,
        );
        let mut file = std::fs::File::create(&path).expect("创建文件");
        crate::rf64::write_container(&mut file, &plan, &payload).expect("写入");
        drop(file);

        // 第三方裁判: `hound` 读回的格式与样本必须逐位一致。
        let (read_format, read_pcm) = read_plain_wav(&path).expect("hound 读回");
        assert_eq!(read_format, format);
        assert_eq!(read_pcm, PcmBuffer::Float32(samples));

        // 本 crate 的读取器: `fact` 必须存在, 长度是 4 字节。
        let bytes = std::fs::read(&path).expect("读文件");
        let layout = ChunkLayout::from_bytes(&bytes).expect("chunk 布局");
        assert_eq!(layout.len_of(b"fact"), Some(crate::rf64::FACT_PAYLOAD_LEN));
    }

    #[test]
    fn mismatched_format_and_buffer_are_rejected() {
        let format = PcmFormat::integer(2, 48_000, 16);
        let buffer = PcmBuffer::Int24(vec![0, 1, 2]);
        assert!(matches!(
            check_match(&format, &buffer),
            Err(WavError::FormatMismatch { .. })
        ));

        let float = PcmFormat::float(2, 48_000, 32);
        assert!(matches!(
            check_match(&float, &buffer),
            Err(WavError::FormatMismatch { .. })
        ));

        let odd = PcmFormat::integer(1, 48_000, 8);
        assert_eq!(hound_spec(&odd), Err(WavError::UnsupportedDepth(8)));

        let directory = tempfile::tempdir().expect("临时目录");
        let rejected = directory.path().join("x.wav");
        assert!(write_plain_wav(&rejected, &format, &buffer).is_err());
        assert!(
            !rejected.exists(),
            "被拒的写入**不得**留下任何字节; 实测此前会留下 68 字节的残缺头"
        );
    }

    /// 判据 8: `PcmBuffer::is_in_range` 的读数与规范端点**逐点**一致。
    ///
    /// 这是"位深边界"那条契约的机械读数：24-bit 的合法上界是 `2^23 − 1`
    /// （[`BitDepth::full_scale_max`] 的文档），**不是** `2^23`。
    /// 判据同时把两个端点（合法）与四个越界值（不合法）都走一遍，
    /// 因此"把上界改成 `2^23`"这一类注入会让它变红。
    #[test]
    fn pcm_buffer_knows_its_legal_sample_range() {
        // 三个变体的合法端点。
        assert!(PcmBuffer::Int16(vec![i16::MIN, i16::MAX, 0]).is_in_range());
        assert!(PcmBuffer::Int24(vec![-8_388_608, 8_388_607, 0]).is_in_range());
        assert!(PcmBuffer::Float32(vec![-1.0, 1.0, 0.0, f32::MIN, f32::MAX]).is_in_range());
        assert!(PcmBuffer::Int16(Vec::new()).is_in_range(), "空缓冲合法");

        // 越界样本：24-bit 的上界再加一个 LSB。
        assert!(!PcmBuffer::Int24(vec![8_388_608]).is_in_range());
        assert!(!PcmBuffer::Int24(vec![-8_388_609]).is_in_range());
        assert!(!PcmBuffer::Int24(vec![i32::MAX]).is_in_range());
        assert!(!PcmBuffer::Int24(vec![0, 1, i32::MIN]).is_in_range());

        // 浮点的"合法"就是有限。
        assert!(!PcmBuffer::Float32(vec![f32::NAN]).is_in_range());
        assert!(!PcmBuffer::Float32(vec![0.0, f32::INFINITY]).is_in_range());
        assert!(!PcmBuffer::Float32(vec![f32::NEG_INFINITY]).is_in_range());

        // 越界值的字节读数是**丢高位**, 不是截断到合法范围 —— 这条是"为什么要拦"的
        // 字面证据: `8_388_608` 的三个字节读回来是 −8_388_608（符号翻转）。
        assert_eq!(
            PcmBuffer::Int24(vec![8_388_608]).to_le_bytes(),
            [0x00, 0x00, 0x80]
        );
        assert_eq!(
            PcmBuffer::Int24(vec![i32::MAX]).to_le_bytes(),
            [0xFF, 0xFF, 0xFF]
        );
    }

    /// 判据 9: **零声道数**与**零采样率**在创建文件之前被明确拒绝 —— 不是 panic。
    ///
    /// 注入证明：改回旧行为（`check_match` 只看位深匹配）会让这条**以 panic 结束**：
    /// hound 的 `update_header` **现位于第 502 行**对 `spec.channels` 取模（除数为 0）；
    /// 写 `nBlockAlign` 的那处 **现位于第 332 行**对 `spec.sample_rate` 做除法。
    /// 两处都是**除数为 0 的 panic**，因此这条判据不是风格检查，是崩溃闸门。
    ///
    /// 同时钉住"拒绝时不留字节"：被拒之后路径上**没有**文件。
    #[test]
    fn a_zero_channel_count_is_refused_before_any_file_exists() {
        let directory = tempfile::tempdir().expect("临时目录");
        let mono = PcmBuffer::Int16(vec![0, 1, -1, 0]);

        // 零声道：格式校验、spec 转换、写入三处都拒绝，且都没有副作用。
        let zero_channels = PcmFormat::integer(0, 48_000, 16);
        assert!(matches!(
            check_match(&zero_channels, &mono),
            Err(WavError::RejectedFormat {
                field: "channels",
                ..
            })
        ));
        assert!(matches!(
            hound_spec(&zero_channels),
            Err(WavError::RejectedFormat {
                field: "channels",
                ..
            })
        ));
        let no_channels_path = directory.path().join("zero_channels.wav");
        assert!(write_plain_wav(&no_channels_path, &zero_channels, &mono).is_err());
        assert!(!no_channels_path.exists(), "被拒时不得留下文件");

        // 零采样率：空缓冲也一样（旧行为在空缓冲上也 panic）。
        let zero_rate = PcmFormat::integer(1, 0, 16);
        assert!(matches!(
            check_match(&zero_rate, &mono),
            Err(WavError::RejectedFormat {
                field: "sample_rate",
                ..
            })
        ));
        assert!(matches!(
            hound_spec(&zero_rate),
            Err(WavError::RejectedFormat {
                field: "sample_rate",
                ..
            })
        ));
        let no_rate_path = directory.path().join("zero_rate.wav");
        assert!(write_plain_wav(&no_rate_path, &zero_rate, &mono).is_err());
        assert!(
            write_plain_wav(
                directory.path().join("zero_rate_empty.wav"),
                &zero_rate,
                &PcmBuffer::Int16(Vec::new())
            )
            .is_err()
        );
        assert!(!no_rate_path.exists(), "被拒时不得留下文件");

        // 越界样本也走同一个"留不下文件"的出口。
        let over = PcmBuffer::Int24(vec![0, 8_388_608]);
        let int24 = PcmFormat::integer(1, 48_000, 24);
        assert!(matches!(
            check_match(&int24, &over),
            Err(WavError::RejectedFormat {
                field: "samples",
                ..
            })
        ));
        let over_path = directory.path().join("over.wav");
        assert!(write_plain_wav(&over_path, &int24, &over).is_err());
        assert!(!over_path.exists(), "越界样本被拒时不得留下文件");

        // 合法端点必须仍然写得进去（否则这条判据只是把功能关掉）。
        let edge = PcmBuffer::Int24(vec![8_388_607, -8_388_608]);
        let edge_path = directory.path().join("edge.wav");
        write_plain_wav(&edge_path, &int24, &edge).expect("合法端点必须能写");
        let (read_format, read_pcm) = read_plain_wav(&edge_path).expect("读回");
        assert_eq!(read_format, int24);
        assert_eq!(read_pcm, edge);
    }

    /// 判据 6: 空缓冲也能往返（0 帧文件是合法的）。
    #[test]
    fn empty_buffer_round_trips() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("empty.wav");
        let format = PcmFormat::integer(1, 48_000, 16);
        let pcm = PcmBuffer::Int16(Vec::new());
        write_plain_wav(&path, &format, &pcm).expect("写入");
        let (read_format, read_pcm) = read_plain_wav(&path).expect("读回");
        assert_eq!(read_format, format);
        assert!(read_pcm.is_empty());
    }

    /// 判据 7: `format_of` 与 `check_match` 互相自洽（否则判据 5 会自相矛盾）。
    #[test]
    fn format_of_agrees_with_check_match() {
        let buffer = PcmBuffer::Int24(vec![0; 6]);
        let format = format_of(&buffer, 2, 48_000);
        assert!(check_match(&format, &buffer).is_ok());
        assert_eq!(format.block_align(), 6);
    }

    /// 判据 (**类别 6: 缓冲变体 / 类别一致性**): [`format_of`] 对**三个**缓冲变体都反推出
    /// 同类别的格式 —— 浮点缓冲必须给出 `is_float = true` 的格式, 否则它自己反推出来的
    /// 格式会被自己的 [`check_match`] 拒绝。
    ///
    /// # 为什么既有判据测不到（本机实测的注入读数）
    ///
    /// 本机把 `BitDepth::Float32 => PcmFormat::float(channels, sample_rate, 32)` 注入成
    /// `PcmFormat::integer(channels, sample_rate, 32)` 时, 全量
    /// `cargo test -p yeban-render` **全绿**（`test result: ok. 176 passed; 0 failed`）——
    /// 既有的 `format_of_agrees_with_check_match` 只走了 `Int24` 这**一个**变体,
    /// 而 `mismatched_format_and_buffer_are_rejected` 里的浮点格式是**手写**的,
    /// 不经过 `format_of`。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: 三个变体各一份**合法**缓冲（`Int16` / `Int24` / `Float32`, 声道数 2,
    /// 采样率 48 kHz）。单位: 位深是**位/样本**。读数: `format_of` 的
    /// `bits_per_sample` 与 `is_float`, 以及 `check_match` 的判决。
    ///
    /// # 非空证明
    ///
    /// 三个变体覆盖了 `is_float` 的**两个**取值（`false` × 2 与 `true` × 1）——
    /// 只断言 `Int16`/`Int24` 的话, `is_float` 这一位根本没有判别力。
    #[test]
    fn format_of_covers_every_buffer_variant() {
        let cases = [
            (PcmBuffer::Int16(vec![0, 1]), 16u16, false),
            (PcmBuffer::Int24(vec![0, 1]), 24, false),
            (PcmBuffer::Float32(vec![0.0, 1.0]), 32, true),
        ];
        let mut float_cases = 0usize;
        for (buffer, bits, is_float) in cases {
            let format = format_of(&buffer, 2, 48_000);
            assert_eq!(format.channels, 2);
            assert_eq!(format.sample_rate, 48_000);
            assert_eq!(
                format.bits_per_sample, bits,
                "{buffer:?}: format_of 反推的位深"
            );
            assert_eq!(
                format.is_float, is_float,
                "{buffer:?}: 类别必须与缓冲的变体一致"
            );
            assert!(
                check_match(&format, &buffer).is_ok(),
                "{buffer:?}: format_of 与 check_match 必须自洽"
            );
            if is_float {
                float_cases += 1;
            }
        }
        assert!(float_cases > 0, "必须至少覆盖一个浮点变体");
    }

    /// 判据 10（**跨模块**）: 同一个 `PcmFormat` 在本 crate 的**两条写入器**上必须得到
    /// 同一个判决 —— 这里取 `bits_per_sample == 0` 这一格。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: **一个**格式 `channels = 2, sample_rate = 48_000, bits_per_sample = 0`
    /// （整数 PCM），分别交给 ① 本模块走 `hound` 的 [`write_plain_wav`],
    /// ② [`crate::rf64::ContainerPlan`] + [`crate::rf64::write_container`]。
    /// 单位: 判决（接受 / 拒绝）与 `out` / 磁盘上的**字节数**（都必须是 0）。
    ///
    /// # 为什么这条不属于本模块
    ///
    /// 本模块的拒绝理由在 [`check_container_fields`]（`bits ∉ {16, 24, 32}` ⇒
    /// [`WavError::UnsupportedDepth`]）, 而 0 位深在**另一条**写入器上修复前是**接受**的:
    /// `PcmFormat::bytes_per_sample` 对 0 位给 0, 于是那份 `fmt ` 声明
    /// `nBlockAlign = 0` / `nAvgBytesPerSec = 0` —— 合规解码器按 `nBlockAlign` 求帧数就是
    /// 除零。两条写入器对同一个显然不可用的格式给出两个判决, 与 `sample_rate == 0`
    /// 那一格是同一条纪律（那一格由 `crate::rf64::ContainerPlan::validate` 补上, 判据
    /// `crate::rf64::tests::a_zero_sample_rate_is_refused_before_any_byte`）。
    ///
    /// 容器侧的完整判据在 `crate::rf64::tests::a_zero_bit_depth_is_refused_before_any_byte`;
    /// 本判据只钉"两条写入器一致"这一个读数, 因此它**不**重复那边的网格。
    #[test]
    fn the_two_writers_in_this_crate_agree_on_a_zero_bit_depth() {
        let zero_bits = PcmFormat::integer(2, 48_000, 0);
        let buffer = PcmBuffer::Int16(vec![0, 1, -1, 0]);

        // ① 走 `hound` 的写入器: 拒绝, 且理由是位深（不是别的字段）。
        assert_eq!(
            hound_spec(&zero_bits),
            Err(WavError::UnsupportedDepth(0)),
            "0 位深必须由 check_container_fields 拒绝"
        );
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("zero_bits.wav");
        assert!(write_plain_wav(&path, &zero_bits, &buffer).is_err());
        assert!(!path.exists(), "被拒的写入不得留下文件（实测零字节）");

        // ② 自研容器写入器: 必须给出**同一个**判决（修复前是 `Ok` + 写出 52 字节）。
        let data = buffer.to_le_bytes();
        let plan = crate::rf64::ContainerPlan::for_payload(
            crate::rf64::ContainerKind::Riff,
            zero_bits,
            data.len() as u64,
            (data.len() / 4) as u64,
            None,
        );
        assert_eq!(
            plan.validate(),
            Err(crate::rf64::Rf64Error::ZeroBitsPerSample),
            "两条写入器必须对 0 位深给出同一个判决"
        );
        let mut file = Vec::new();
        assert_eq!(
            crate::rf64::write_container(&mut file, &plan, &data),
            Err(crate::rf64::Rf64Error::ZeroBitsPerSample)
        );
        assert!(file.is_empty(), "被拒的写入不得留下任何字节");

        // 防空判据: 只把位深换成 16, **同一个**声道布局/采样率/负载必须两条路都通。
        let good = PcmFormat::integer(2, 48_000, 16);
        let good_path = directory.path().join("good.wav");
        write_plain_wav(&good_path, &good, &buffer).expect("16 位必须写得出去");
        let (read_format, read_pcm) = read_plain_wav(&good_path).expect("读回");
        assert_eq!(read_format, good);
        assert_eq!(read_pcm, buffer);
        let plan = crate::rf64::ContainerPlan::for_payload(
            crate::rf64::ContainerKind::Riff,
            good,
            data.len() as u64,
            (data.len() / 4) as u64,
            None,
        );
        assert_eq!(plan.validate(), Ok(()), "16 位必须可写");
    }

    /// 判据 11（**读取器侧**）：声明了 0 采样率的外部文件必须被 [`read_plain_wav`] 拒绝。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: 一份**合法写出**的 16-bit 单声道 WAV, 只把 `fmt ` 负载里的两个字段改成 0 ——
    /// `nSamplesPerSec`（负载偏移 4, 单位 Hz）与 `nAvgBytesPerSec`（负载偏移 8, 单位
    /// 字节/秒）。两个都要改: `hound` 的读取器校验
    /// `nAvgBytesPerSec == nBlockAlign × nSamplesPerSec`, 只改一个会先被它拒
    /// （实测是 `Error::FormatError("inconsistent fmt chunk")`）, 那就测不到本模块的判决。
    /// 偏移从**同一份合法文件**的 chunk 表里取, 不写死常量。单位: 偏移是字节。
    ///
    /// # 为什么这一条不能由写入器侧的判据代替
    ///
    /// 读回的值来自**外部文件的内容**（[`read_plain_wav`] 的文档写明这一点）。写入器侧的
    /// `a_zero_channel_count_is_refused_before_any_file_exists` 只证明"我们不写这种文件",
    /// 证明不了"别人写的这种文件我们拒绝"。
    ///
    /// 注入证明（本机实测）: 删掉 [`read_plain_wav`] 里那句 `check_container_fields(&format)?`
    /// 之后本轮 90 次注入里的**这一次全绿**：当时全量 192 条判据（lib 168 ＋ 集成 10 ＋ 13 ＋
    /// doc 1）的 `test result` 全是 `ok`
    /// —— 读取器会把 `sample_rate = 0` 的容器当成合法读数交出去。本判据在那条注入下变红。
    #[test]
    fn the_reader_refuses_a_file_that_declares_a_zero_sample_rate() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("zero_rate_from_disk.wav");
        let format = PcmFormat::integer(1, 48_000, 16);
        write_plain_wav(&path, &format, &PcmBuffer::Int16(vec![0, 1, -1, 0]))
            .expect("先写一份合法文件");

        let mut bytes = std::fs::read(&path).expect("读文件");
        let parsed = crate::rf64::parse_container(&bytes).expect("自研读取器解析");
        let fmt = parsed
            .chunks
            .iter()
            .find(|chunk| &chunk.fourcc == b"fmt ")
            .expect("容器必须有 fmt ");
        let rate = fmt.payload_offset + 4;
        let byte_rate = fmt.payload_offset + 8;
        bytes[rate..rate + 4].copy_from_slice(&0u32.to_le_bytes());
        bytes[byte_rate..byte_rate + 4].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&path, &bytes).expect("写回");

        // 前提自证: 这份文件真的被独立的第三方读取器接受了 —— 否则测到的是它的拒绝。
        assert!(
            hound::WavReader::open(&path).is_ok(),
            "本判据要的是'hound 接受、我们拒绝'这一格"
        );
        assert!(
            matches!(
                read_plain_wav(&path),
                Err(WavError::RejectedFormat {
                    field: "sample_rate",
                    ..
                })
            ),
            "读取器必须拒绝声明 0 采样率的外部文件"
        );
    }

    /// 判据 12（**读取器侧**）：从外部文件读到的**非有限浮点样本**必须被拒绝。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: 一份 32-bit 浮点单声道 WAV, 载荷里第 2 个样本的位型被改成 `NaN`
    /// （`0x7FC0_0000`）。单位: 样本是 `f32` 位型, 偏移是字节。
    ///
    /// # 为什么这一格可达且必须拦住
    ///
    /// [`PcmBuffer::is_in_range`] 对浮点的定义就是**有限**（`NaN` / `±inf` 非法）。
    /// 整数变体由元素宽度自己保证落在合法区间里, 因此"读到的样本越界"这条拒绝
    /// **只可能由浮点文件触发** —— 它是那条判据唯一的可达入口。
    ///
    /// 注入证明（本机实测）: 删掉 [`read_plain_wav`] 里那句 `if !buffer.is_in_range()`
    /// 之后本轮注入里的这一次**全绿**（192 条判据无一变红）; 本判据在那条注入下变红。
    #[test]
    fn the_reader_refuses_a_file_that_carries_a_non_finite_float_sample() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("nan_from_disk.wav");
        let format = PcmFormat::float(1, 48_000, 32);
        let payload_samples = [0.25f32, 0.5, -0.75, 1.0];
        let mut payload: Vec<u8> = payload_samples
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        // 把第 2 个样本改成 `NaN`（IEEE-754 单精度静默 NaN 的规范位型）。
        payload[4..8].copy_from_slice(&0x7FC0_0000u32.to_le_bytes());
        let plan = crate::rf64::ContainerPlan::for_payload(
            crate::rf64::ContainerKind::Riff,
            format,
            payload.len() as u64,
            payload_samples.len() as u64,
            None,
        );
        let mut file = std::fs::File::create(&path).expect("创建文件");
        crate::rf64::write_container(&mut file, &plan, &payload).expect("写入");
        drop(file);

        // 前提自证: 容器本身是合法的（第三方读取器能打开）, 被拒的是那一格样本。
        let mut reader = hound::WavReader::open(&path).expect("hound 必须能打开这份容器");
        let raw: Vec<f32> = reader
            .samples::<f32>()
            .collect::<Result<_, _>>()
            .expect("读样本");
        assert!(raw[1].is_nan(), "前提: 文件里那个样本真的是 NaN");
        assert!(
            matches!(
                read_plain_wav(&path),
                Err(WavError::RejectedFormat {
                    field: "samples",
                    ..
                })
            ),
            "读取器必须拒绝携带 NaN 的外部文件"
        );
    }

    /// 判据 13：`format_of` 对**三个**位深都必须给出通过 [`check_match`] 的格式。
    ///
    /// # 为什么需要单独一条
    ///
    /// `format_of_agrees_with_check_match` 只用 `Int24` 一个缓冲。把 `Float32` 那一支
    /// 改写成整数格式之后它仍然全绿（本机实测: 注入那次全量 192 条判据的 `test result` 都是 `ok`）——
    /// 而那时 [`format_of`] 给出的格式会被同一个 [`check_match`] 拒绝, 也就是
    /// "由缓冲反推的格式与校验器自相矛盾"。
    ///
    /// 本判据对三个位深各跑一遍 `format_of` → `check_match` 的往返, 因此三支都必须自洽。
    #[test]
    fn format_of_pairs_every_depth_with_the_checker() {
        let channels = 2u16;
        let sample_rate = 48_000u32;
        let mut rng = DeterministicDitherRng::new(0x1234_5678);
        let samples = [0.0f32, 0.25, -0.25, 0.5, -0.5, 1.0];
        for depth in [BitDepth::Int16, BitDepth::Int24, BitDepth::Float32] {
            let buffer = quantize(&samples, depth, &mut rng);
            let format = format_of(&buffer, channels, sample_rate);
            assert_eq!(
                format.bits_per_sample,
                depth.bits(),
                "{depth:?}: format_of 必须报告缓冲自己的位深"
            );
            assert_eq!(
                format.is_float,
                matches!(depth, BitDepth::Float32),
                "{depth:?}: format_of 必须报告缓冲自己的类别"
            );
            assert!(
                check_match(&format, &buffer).is_ok(),
                "{depth:?}: format_of 的产物必须自己能过 check_match"
            );
        }
    }

    /// 判据 14：**同一个位深、不同类别**的格式与缓冲必须被拒 —— 判定的两半各自有判别力。
    ///
    /// # 为什么需要单独一条
    ///
    /// `mismatched_format_and_buffer_are_rejected` 里两个格式的**位深都与缓冲不同**
    /// （16 对 24、32 对 24）, 因此它只钉住"位深那一半"; 把类别那一半（`is_float`）
    /// **整条删掉**之后它仍然全绿（本机实测: 注入那次全量 192 条判据无一变红）。
    /// 这一格是能让两半分离的输入: `PcmFormat::integer(2, 48_000, 32)` 与
    /// `PcmBuffer::Float32` 的位深都是 32, 只有类别不同。
    ///
    /// 反向（浮点格式 + 32 位**整数**缓冲）在本 crate 的 [`PcmBuffer`] 里**不可达**
    /// （没有 `Int32` 变体）, 因此本判据只钉可达的那一个方向, 并如实说明。
    #[test]
    fn a_thirty_two_bit_integer_format_does_not_accept_a_float_buffer() {
        let int32 = PcmFormat::integer(2, 48_000, 32);
        let buffer = PcmBuffer::Float32(vec![0.0, 0.5, -0.5, 1.0]);
        assert_eq!(
            int32.bits_per_sample,
            buffer.depth().bits(),
            "本判据的前提是'两边的位深相同', 只有类别不同"
        );
        assert!(
            matches!(
                check_match(&int32, &buffer),
                Err(WavError::FormatMismatch { .. })
            ),
            "32 位整数格式不得接受浮点缓冲"
        );
        // 防空判据: 换成浮点格式, 同一个缓冲必须通过。
        let float32 = PcmFormat::float(2, 48_000, 32);
        assert!(check_match(&float32, &buffer).is_ok());
    }

    /// 判据 (**R58**): [`WavError`] 的相等必须读**变体与载荷**。
    ///
    /// # 为什么既有判据测不到（本机注入实测的读数, `--no-fail-fast`）
    ///
    /// `the_two_writers_in_this_crate_agree_on_a_zero_bit_depth` 用
    /// `assert_eq!(hound_spec(&odd), Err(WavError::UnsupportedDepth(8)))` 做**整值**比较
    /// （载荷 `8` 是关键: 它是**被拒绝的那个位深**）。把 `WavError` 的 `==` 削成
    /// "只比判别式"之后, 这条断言仍然通过, 且 `RejectedFormat { field, detail }` 的
    /// `field`/`detail` 也无人看管。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: 6 对 `WavError`（单位: 一个错误）。读数: `==` / `!=` 的判决。
    ///
    /// # 非空证明
    ///
    /// 6 对里既有跨变体, 也有**同变体不同载荷**（位深 8 vs 16、`field`/`detail`
    /// 的不同取值、`Hound` 的两条消息、`Io` 的路径与明细）⇒ "只比判别式"必红。
    #[test]
    fn the_wav_error_equality_reads_every_variant_and_payload() {
        let pairs: [(&str, WavError, WavError); 6] = [
            (
                "跨变体",
                WavError::UnsupportedDepth(8),
                WavError::UnsupportedDepth(16),
            ),
            (
                "RejectedFormat 的 field",
                WavError::RejectedFormat {
                    field: "channels",
                    detail: "0".to_owned(),
                },
                WavError::RejectedFormat {
                    field: "sample_rate",
                    detail: "0".to_owned(),
                },
            ),
            (
                "RejectedFormat 的 detail",
                WavError::RejectedFormat {
                    field: "channels",
                    detail: "0".to_owned(),
                },
                WavError::RejectedFormat {
                    field: "channels",
                    detail: "越界样本".to_owned(),
                },
            ),
            (
                "Hound 的消息",
                WavError::Hound("a".to_owned()),
                WavError::Hound("b".to_owned()),
            ),
            (
                "Io 的 path",
                WavError::Io {
                    path: PathBuf::from("a.wav"),
                    action: "写 WAV 样本",
                    detail: "模拟失败".to_owned(),
                },
                WavError::Io {
                    path: PathBuf::from("b.wav"),
                    action: "写 WAV 样本",
                    detail: "模拟失败".to_owned(),
                },
            ),
            (
                "Io 的 detail",
                WavError::Io {
                    path: PathBuf::from("a.wav"),
                    action: "写 WAV 样本",
                    detail: "失败甲".to_owned(),
                },
                WavError::Io {
                    path: PathBuf::from("a.wav"),
                    action: "写 WAV 样本",
                    detail: "失败乙".to_owned(),
                },
            ),
        ];
        assert_eq!(pairs.len(), 6);
        for (label, left, right) in &pairs {
            assert_ne!(left, right, "{label}: 必须不相等");
            assert_eq!(*left, left.clone(), "{label}: 自反");
        }
        // 非空证明: 至少 5 对是同变体不同载荷。
        let same_variant = pairs
            .iter()
            .filter(|(_, a, b)| std::mem::discriminant(a) == std::mem::discriminant(b))
            .count();
        assert!(
            same_variant >= 5,
            "至少 5 对同变体不同载荷, 实际 {same_variant}"
        );
    }

    /// 判据 (**R70② 字节契约: 上游决定字节**): `hound` 写出的 WAV **整体**必须钉在字面摘要上。
    ///
    /// # 上游是谁
    ///
    /// [`write_plain_wav`] **一个字节都不自己拼**: `WavSpec` 由我们给,
    /// 头部与样本由 **`hound::WavWriter`** 落盘。因此这条判据的"上游"是 `hound`,
    /// 它是一条**跨版本绊线**: `hound` 升级会红, 那正是要人显式复核一次的地方
    /// （与 `.als` 那条依赖 `flate2` 同理; `Cargo.lock` 钉住版本）。
    ///
    /// # 为什么既有判据测不到（本机复核的结论, 如实登记）
    ///
    /// 既有判据把 `hound` **当读者**（写出去、读回来比样本）与**当裁判**（它能读我们的
    /// `rf64` 容器）, 没有任何一条读**文件字节**。本判据的牙**无法用 in-crate 注入证明**:
    /// 四个 spec 字段（位深/样本格式/声道/采样率）全都有语义判据, 而字节层面的自由度
    /// **属于 `hound`** —— 换句话说, 它是"上游决定字节"这一类里最纯的一个, 只能靠版本绊线。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: 48 kHz 立体声、16 位、8 个样本的 WAV 文件（单位: 字节）。
    /// 读数: 字节数 ＋ SHA-256 十六进制串。
    ///
    /// # 非空证明
    ///
    /// ① 两个独立读数（长度 ＋ 摘要）;
    /// ② 夹具**真的写了样本**（下面断言文件长度 > 44 字节的规范头）。
    #[test]
    fn the_hound_written_wav_bytes_are_pinned() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("pinned.wav");
        let samples: Vec<i16> = vec![0, 1, -1, 32_767, -32_768, 1234, -4321, 7];
        let buffer = PcmBuffer::Int16(samples.clone());
        write_plain_wav(&path, &format_of(&buffer, 2, 48_000), &buffer).expect("写入");
        let bytes = std::fs::read(&path).expect("读回");
        // 非空证明 ②: 规范头 44 字节之外必须有载荷。
        assert!(bytes.len() > 44 + samples.len(), "夹具必须真的写了样本载荷");
        assert_eq!(bytes.len(), HOUND_WAV_PINNED_BYTES, "字节数");
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(
            digest, HOUND_WAV_PINNED_SHA256,
            "hound 写出的 WAV 字节流必须就是钉住的那一份"
        );
    }

    /// `hound` 写出的 WAV 字节数（实测）。
    const HOUND_WAV_PINNED_BYTES: usize = 60;
    /// 同一份字节流的 SHA-256（实测）。
    const HOUND_WAV_PINNED_SHA256: &str =
        "a0c9be6f09bc7f5d8e55c654369c8ef8436c9a804110b3d8209dfc84dd2cff23";

    /// 判据 (**R70② 字节契约的"两端"**): `hound` 写出的 WAV 在**零样本**与**单样本**两端也要钉住。
    ///
    /// # 上游是谁（R60 的两条契约）
    ///
    /// 字节仍由 **`hound::WavWriter`** 落盘（我们只给 `WavSpec` 与样本）⇒ 与主判据同源,
    /// 是一条**跨版本绊线**; 但"零样本"这一端还多了一条**我们自己的**契约:
    /// `data` 块长度字段必须写 **0** 而不是省掉整块（不同写入器在这里分道扬镳）。
    ///
    /// # 量的是什么（对象 + 单位）
    ///
    /// 对象: 2 个 WAV 文件（0 个样本 / 1 个样本, 48 kHz 立体声 16 位）。读数: 2 个字节数 ＋ 2 个摘要。
    ///
    /// # 非空证明
    ///
    /// 两个夹具的**样本数不同**（0 ≠ 1）⇒ "样本数为 0 时直接返回"的改法会在第一个夹具上分开,
    /// 而"少写最后一个样本"的改法会在第二个夹具上分开。
    #[test]
    fn the_hound_written_wav_bytes_at_the_size_extremes_are_pinned() {
        let cases: [(&str, usize, usize, &str); 2] = [
            ("零样本", 0, HOUND_WAV_EMPTY_BYTES, HOUND_WAV_EMPTY_SHA256),
            (
                "单帧（2 样本）",
                2,
                HOUND_WAV_ONE_BYTES,
                HOUND_WAV_ONE_SHA256,
            ),
        ];
        for (label, count, expected_len, expected_digest) in cases {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("extreme.wav");
            // ⚠ `hound` 要求"样本数必须是声道数的整数倍"（本机实测:
            // 立体声写 1 个样本会被拒）, 因此最小合法夹具是**一帧 = 2 个样本**。
            let buffer = PcmBuffer::Int16(vec![1234i16; count]);
            write_plain_wav(&path, &format_of(&buffer, 2, 48_000), &buffer).expect("写入");
            let bytes = std::fs::read(&path).expect("读回");
            assert_eq!(bytes.len(), expected_len, "{label}: 字节数");
            use sha2::{Digest, Sha256};
            let digest = Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(digest, expected_digest, "{label}: 字节流");
        }
        // 非空证明: 两端样本数不同。
        // R75: 这里原来是 `assert_ne!(0usize, 2usize)` —— 两个**字面量**互不相等是恒真的,
        // 什么也没测到（本机自审抓到的同义反复）。改成读**夹具表本身**。
        assert_ne!(
            cases[0].1, cases[1].1,
            "两个夹具必须是不同的样本数（读夹具表, 不是读字面量）"
        );
    }

    /// 零样本 WAV 的字节数（实测）。
    const HOUND_WAV_EMPTY_BYTES: usize = 44;
    /// 零样本 WAV 的 SHA-256（实测）。
    const HOUND_WAV_EMPTY_SHA256: &str =
        "4872b61c768dff943f9e021453d816f06e35adc8edd88ef183301f03e31b94a5";
    /// 单帧（2 样本）WAV 的字节数（实测）。
    const HOUND_WAV_ONE_BYTES: usize = 48;
    /// 单帧（2 样本）WAV 的 SHA-256（实测）。
    const HOUND_WAV_ONE_SHA256: &str =
        "c790bfd4ba8a9c1208d455be7ec986aae1a5cf022eb5daf174b5f67c4f7654aa";

    /// `read_plain_wav_mono_f32`：三种位深各自的归一化 + 多声道取第 0 声道。
    ///
    /// ⚠ 本判据是 `yeban-app::sfz_load::read_sample_file` 与
    /// `yeban-mcp::domain::sfz::read_sample_file` **共同的**口径判据 —— 那两处
    /// 现在都调本函数，因此这里钉的是**唯一一份**归一化。
    #[test]
    fn read_plain_wav_mono_f32_normalizes_each_depth_and_takes_the_first_channel() {
        // ---- ① 24-bit 常量样本（0.25）：极差为 0、值等于 0.25（±1/2^23）----
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("const24.wav");
            let format = PcmFormat::integer(1, 48_000, 24);
            let quarter = (0.25_f32 * ((1 << 23) - 1) as f32).round() as i32;
            let buffer = PcmBuffer::Int24(vec![quarter; 480]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let (pcm, rate, describe) = read_plain_wav_mono_f32(&path).expect("读回必须成功");
            assert_eq!(rate, 48_000, "采样率必须原样带出");
            assert_eq!(pcm.len(), 480, "单声道 ⇒ 帧数 = 样本数");
            let peak = pcm.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()));
            let min = pcm.iter().copied().fold(f32::INFINITY, f32::min);
            let max = pcm.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            println!(
                "[wav] 24-bit 常量样本: peak={peak:.6} 极差={:.6} len={}",
                max - min,
                pcm.len()
            );
            assert!(
                (peak - 0.25).abs() < 1e-6,
                "归一化后必须落在 0.25 附近（实得 {peak}）"
            );
            assert!(
                (max - min).abs() < 1e-6,
                "常量样本的极差必须是 0（实得 {}）",
                max - min
            );
            assert!(
                describe.starts_with("file("),
                "描述必须点名文件: {describe}"
            );
        }
        // ---- ② 16-bit 立体声：取第 0 声道（左），⛔ 不是两声道相加或右声道 ----
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("stereo16.wav");
            let format = PcmFormat::integer(2, 44_100, 16);
            // 交错的左右：左恒 +0.5、右恒 -0.5 ⇒ 取第 0 声道 ⇒ 全是 +0.5。
            let left = (0.5_f32 * i16::MAX as f32) as i16;
            let right = (-0.5_f32 * i16::MAX as f32) as i16;
            let mut interleaved = Vec::new();
            for _ in 0..64 {
                interleaved.push(left);
                interleaved.push(right);
            }
            let buffer = PcmBuffer::Int16(interleaved);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let (pcm, rate, _describe) = read_plain_wav_mono_f32(&path).expect("读回");
            assert_eq!(rate, 44_100);
            assert_eq!(pcm.len(), 64, "立体声 64 帧 ⇒ 单声道 64 个样本");
            assert!(
                pcm.iter().all(|value| *value > 0.4),
                "必须全取**左**声道（正半轴），实得 {:?}",
                &pcm[..4]
            );
        }
        // ---- ③ 32-bit 浮点：**直用**（不能被当成整数满量程去缩放）----
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("float32.wav");
            let format = PcmFormat::float(1, 48_000, 32);
            let buffer = PcmBuffer::Float32(vec![0.125, -0.25, 0.5, -1.0]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let (pcm, _rate, _describe) = read_plain_wav_mono_f32(&path).expect("读回");
            assert_eq!(pcm, vec![0.125, -0.25, 0.5, -1.0], "浮点必须逐样本直用");
        }
    }

    /// ⭐ **保声道腿**（立体声样本通路片）：立体声文件左右声道交错原样读出，
    /// 且与单声道腿的声道 0 **逐位相同**（两腿共用换算本体的钉）。
    #[test]
    fn read_plain_wav_f32_keeps_channels_and_matches_the_mono_leg_channel_zero() {
        // ---- 16-bit 立体声：左右用可区分的斜坡 ----
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("stereo16.wav");
        let format = PcmFormat::integer(2, 44_100, 16);
        let frames = 96usize;
        let mut interleaved_i16 = Vec::new();
        for frame in 0..frames {
            interleaved_i16.push((frame as i16) * 300 - 14_000);
            interleaved_i16.push(12_000 - (frame as i16) * 250);
        }
        let buffer = PcmBuffer::Int16(interleaved_i16.clone());
        write_plain_wav(&path, &format, &buffer).expect("写夹具");

        let (pcm, channels, rate, describe) = read_plain_wav_f32(&path).expect("保声道读回");
        assert_eq!(channels, 2, "声道数必须原样带出");
        assert_eq!(rate, 44_100);
        assert_eq!(pcm.len(), frames * 2, "交错样本数 = 帧数 × 声道数");
        let scale = 1.0_f32 / 32_768.0;
        for (index, value) in interleaved_i16.iter().enumerate() {
            assert_eq!(
                pcm[index],
                f32::from(*value) * scale,
                "第 {index} 个交错样本必须与源整数 × 2^-15 逐位相同"
            );
        }
        assert!(
            describe.contains("channels=2"),
            "描述必须点名声道数: {describe}"
        );

        // 单声道腿 = 保声道腿按声道数 step_by 取 0（逐位）。
        let (mono, _rate, _describe) = read_plain_wav_mono_f32(&path).expect("单声道读回");
        let folded: Vec<f32> = pcm.iter().step_by(2).copied().collect();
        assert_eq!(mono, folded, "单声道腿与保声道腿的声道 0 必须逐位相同");

        // 字节腿与路径腿逐位相同（保声道版）。
        let bytes = std::fs::read(&path).expect("读夹具字节");
        let (pcm_bytes, channels_bytes, _rate, _describe) =
            read_plain_wav_f32_from_bytes(&bytes, "fixture").expect("字节腿读回");
        assert_eq!(channels_bytes, 2);
        assert_eq!(pcm_bytes, pcm, "字节腿与路径腿必须逐位相同");

        // ---- 单声道文件走保声道腿：channels = 1，输出与单声道腿逐位相同 ----
        let mono_path = directory.path().join("mono24.wav");
        let mono_format = PcmFormat::integer(1, 48_000, 24);
        let mono_buffer = PcmBuffer::Int24(vec![-8_000_000, -1, 0, 1, 8_000_000]);
        write_plain_wav(&mono_path, &mono_format, &mono_buffer).expect("写单声道夹具");
        let (pcm1, channels1, _rate, _describe) = read_plain_wav_f32(&mono_path).expect("读回");
        assert_eq!(channels1, 1);
        let (mono1, _rate, _describe) = read_plain_wav_mono_f32(&mono_path).expect("单声道读回");
        assert_eq!(pcm1, mono1, "单声道文件两腿必须逐位相同");
    }

    /// 字节腿与路径腿**逐位相同**（采样内嵌：同一份 WAV 经 CAS 字节解出的 PCM
    /// 必须等于盘上读出的 PCM，否则跨机渲染的摘要会对不上）。
    ///
    /// 三种位深各一例；`display` 只进描述串，⛔ 不影响 PCM。
    #[test]
    fn read_plain_wav_mono_f32_from_bytes_matches_the_path_leg_bit_exactly() {
        // 16-bit 单声道：含负满量程（分母口径的试金石）与正满量程。
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("s16.wav");
            let format = PcmFormat::integer(1, 48_000, 16);
            let buffer = PcmBuffer::Int16(vec![i16::MIN, -1, 0, 1, i16::MAX, 12_345, -12_345]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let bytes = std::fs::read(&path).expect("读夹具字节");
            let (from_path, rate_path, _) = read_plain_wav_mono_f32(&path).expect("路径腿");
            let (from_bytes, rate_bytes, describe) =
                read_plain_wav_mono_f32_from_bytes(&bytes, "lib/s16.wav").expect("字节腿");
            assert_eq!(rate_bytes, rate_path, "采样率必须一致");
            assert_eq!(from_bytes, from_path, "16-bit PCM 必须逐位相同");
            assert!(
                describe.starts_with("file(lib/s16.wav frames=7 rate=48000)"),
                "字节腿的描述必须用调用方给的 display: {describe}"
            );
        }
        // 24-bit 立体声：取第 0 声道。
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("s24.wav");
            let format = PcmFormat::integer(2, 44_100, 24);
            let buffer = PcmBuffer::Int24(vec![1_000_000, -2_000_000, -8_388_608, 8_388_607]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let bytes = std::fs::read(&path).expect("读夹具字节");
            let (from_path, _, _) = read_plain_wav_mono_f32(&path).expect("路径腿");
            let (from_bytes, _, _) =
                read_plain_wav_mono_f32_from_bytes(&bytes, "lib/s24.wav").expect("字节腿");
            assert_eq!(from_bytes, from_path, "24-bit PCM 必须逐位相同");
            assert_eq!(from_bytes.len(), 2, "立体声 2 帧 ⇒ 单声道 2 个样本");
        }
        // 32-bit 浮点：直用。
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("f32.wav");
            let format = PcmFormat::float(1, 48_000, 32);
            let buffer = PcmBuffer::Float32(vec![0.125, -0.25, 0.5, -1.0, 0.0]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let bytes = std::fs::read(&path).expect("读夹具字节");
            let (from_path, _, _) = read_plain_wav_mono_f32(&path).expect("路径腿");
            let (from_bytes, _, _) =
                read_plain_wav_mono_f32_from_bytes(&bytes, "lib/f32.wav").expect("字节腿");
            assert_eq!(from_bytes, from_path, "浮点 PCM 必须逐位相同");
        }
        // 非 WAV 字节 ⇒ 明确错误（⛔ 不静默出空 PCM）。
        assert!(
            read_plain_wav_mono_f32_from_bytes(b"not a wav at all", "lib/bad.wav").is_err(),
            "非 WAV 字节必须报错"
        );
    }

    /// ⭐ `#254` 判据 ③：**负满量程必须落在 `-1.0`，⛔ 不是 `-1.0000305`**。
    ///
    /// 量的对象是"归一化后的 `f32`"（单位 1 = 满量程）：二补码 16-bit 的区间是
    /// `[-32768, 32767]`，负端多一个码 ⇒ 只有除 `2^15` 才能让 `-32768 → -1.0`；
    /// 除 `2^15 - 1` 会得到 `-1.0000305`（越出满量程 1 LSB）。
    ///
    /// 24-bit 同族一并钉住（`-8388608 → -1.0`，`8388607 → 1 - 2^-23`）。
    #[test]
    fn negative_full_scale_maps_to_exactly_minus_one_for_both_depths() {
        // ---- 16-bit：-32768 ⇒ -1.0（逐位），+32767 ⇒ 1 - 2^-15 ----
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("fullscale16.wav");
            let format = PcmFormat::integer(1, 48_000, 16);
            let buffer = PcmBuffer::Int16(vec![i16::MIN, i16::MAX]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let (pcm, _rate, _describe) = read_plain_wav_mono_f32(&path).expect("读回必须成功");
            println!(
                "[wav] 16-bit 满量程: -32768 ⇒ {:.9}（bits={:#010x}）/ +32767 ⇒ {:.9}（bits={:#010x}）",
                pcm[0],
                pcm[0].to_bits(),
                pcm[1],
                pcm[1].to_bits()
            );
            assert_eq!(
                pcm[0].to_bits(),
                (-1.0_f32).to_bits(),
                "负满量程必须**逐位**是 -1.0（实得 {:.9}）；若得 -1.0000305 说明分母是 32767",
                pcm[0]
            );
            assert_eq!(
                pcm[1],
                32_767.0_f32 / 32_768.0,
                "正满量程必须是 1 - 2^-15（⛔ 不是 1.0）"
            );
            // R102/R111/R114（`quantifier_lower_bounds`）：量词断言必须有**根绑定**的下界
            // ⇒ 先钉住 `pcm` 的长度（⛔ 不许"空集合上真空通过"）。
            assert_eq!(
                pcm.len(),
                2,
                "夹具只有两个样本（`i16::MIN` / `i16::MAX`）⇒ 读回必须是 2 个"
            );
            assert!(
                pcm.iter().all(|value| (-1.0..=1.0).contains(value)),
                "归一化结果必须全部落在 [-1, 1]（实得 {:?}）",
                &pcm[..2]
            );
            // 反证：旧口径（除 32767）在负端越界 1 LSB —— 这条断言让"旧口径"永远红。
            let old_negative = 32_768.0_f32 / 32_767.0;
            assert!(
                old_negative > 1.0,
                "旧口径 32768/32767 = {old_negative:.9} 必须 > 1.0（越界 1 LSB）"
            );
        }
        // ---- 24-bit：-8388608 ⇒ -1.0；+8388607 ⇒ 1 - 2^-23 ----
        {
            let directory = tempfile::tempdir().expect("临时目录");
            let path = directory.path().join("fullscale24.wav");
            let format = PcmFormat::integer(1, 48_000, 24);
            let buffer = PcmBuffer::Int24(vec![-(1 << 23), (1 << 23) - 1]);
            write_plain_wav(&path, &format, &buffer).expect("写夹具");
            let (pcm, _rate, _describe) = read_plain_wav_mono_f32(&path).expect("读回必须成功");
            println!(
                "[wav] 24-bit 满量程: -8388608 ⇒ {:.9}（bits={:#010x}）/ +8388607 ⇒ {:.9}（bits={:#010x}）",
                pcm[0],
                pcm[0].to_bits(),
                pcm[1],
                pcm[1].to_bits()
            );
            assert_eq!(pcm[0], -1.0_f32, "24-bit 负满量程必须正好是 -1.0");
            assert_eq!(pcm[0].to_bits(), (-1.0_f32).to_bits());
            assert_eq!(
                pcm[1],
                8_388_607.0_f32 / 8_388_608.0,
                "24-bit 正满量程必须是 1 - 2^-23"
            );
        }
    }

    /// P3 夹具：手写最小 RIFF WAV（可选 data 前的 JUNK chunk；奇长时带填充字节，
    /// 验 chunk 步进）。`data` 长度故意可由调用方控制（残帧情形）。
    fn riff_wav(
        channels: u16,
        sample_rate: u32,
        bits: u16,
        is_float: bool,
        data: &[u8],
        junk: &[u8],
    ) -> Vec<u8> {
        let block_align = channels * (bits / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let mut chunks = Vec::new();
        if !junk.is_empty() {
            chunks.extend_from_slice(b"JUNK");
            chunks.extend_from_slice(&(junk.len() as u32).to_le_bytes());
            chunks.extend_from_slice(junk);
            if junk.len() % 2 == 1 {
                chunks.push(0);
            }
        }
        chunks.extend_from_slice(b"fmt ");
        chunks.extend_from_slice(&16u32.to_le_bytes());
        chunks.extend_from_slice(&(if is_float { 3u16 } else { 1u16 }).to_le_bytes());
        chunks.extend_from_slice(&channels.to_le_bytes());
        chunks.extend_from_slice(&sample_rate.to_le_bytes());
        chunks.extend_from_slice(&byte_rate.to_le_bytes());
        chunks.extend_from_slice(&block_align.to_le_bytes());
        chunks.extend_from_slice(&bits.to_le_bytes());
        chunks.extend_from_slice(b"data");
        chunks.extend_from_slice(&(data.len() as u32).to_le_bytes());
        chunks.extend_from_slice(data);
        if data.len() % 2 == 1 {
            chunks.push(0);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&((4 + chunks.len()) as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(&chunks);
        out
    }

    /// 逐位相等断言（不用 `.all()`：`Vec<u32>` 整体 `assert_eq!`）。
    fn assert_bit_identical(left: &[f32], right: &[f32]) {
        let left_bits: Vec<u32> = left.iter().map(|value| value.to_bits()).collect();
        let right_bits: Vec<u32> = right.iter().map(|value| value.to_bits()).collect();
        assert_eq!(left_bits, right_bits);
    }

    /// 判据：`data` 超过 1 MiB 头缓冲时，`PagedWav::open` 必须按真实文件长度
    /// 接受 `data`，并能从 `data` 中部窗口读出正确样本；真截断仍必须拒绝。
    ///
    /// 怎么变红：让 `PagedWav::open` 继续把 1 MiB 头传给只接受完整负载的
    /// `parse_container`，或把 data 校验改回 `payload_end > head.len()`。
    #[test]
    fn paged_wav_opens_data_larger_than_one_mib_and_reads_mid_window() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("paged_large_data.wav");
        let frames = 600_000usize; // 16-bit mono = 1.2 MB data，故意超过 1 MiB 头。
        let mut data = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            data.extend_from_slice(&(frame as i16).wrapping_mul(3).to_le_bytes());
        }
        let bytes = riff_wav(1, 48_000, 16, false, &data, b"");
        assert!(
            bytes.len() > 1 << 20,
            "夹具 data 必须超过 1 MiB（实得 {} 字节）",
            bytes.len()
        );
        std::fs::write(&path, &bytes).expect("写大 data 夹具");

        let mut paged = PagedWav::open(&path).expect("大 data 必须能打开分页读腿");
        assert_eq!(paged.frames(), frames as u64);
        let start = 500_000usize;
        let count = 100usize;
        let mut out = vec![0.0_f32; count];
        assert_eq!(paged.read_mono_frames(start as u64, &mut out), count);
        for (offset, value) in out.iter().enumerate() {
            let expected =
                f32::from(((start + offset) as i16).wrapping_mul(3)) * (1.0_f32 / 32768.0);
            assert_eq!(
                value.to_bits(),
                expected.to_bits(),
                "帧 {} 必须与写入值逐位一致",
                start + offset
            );
        }

        // 真截断：文件比 data 声明短 4 字节 ⇒ 必须响亮拒绝，不能当成大文件放行。
        let truncated = directory.path().join("paged_large_data_truncated.wav");
        std::fs::write(&truncated, &bytes[..bytes.len() - 4]).expect("写截断夹具");
        let error = PagedWav::open(&truncated)
            .err()
            .expect("截断文件必须被拒绝");
        assert!(
            error.contains("data 负载") || error.contains("Truncated"),
            "截断错误必须点名 data 负载，实得: {error}"
        );
    }

    /// P3 判据：按需读腿全量读出与整文件腿逐位相同（int16／int24／float32）。
    #[test]
    fn paged_wav_reads_bit_identical_to_the_whole_file_leg_for_each_depth() {
        let directory = tempfile::tempdir().expect("临时目录");
        // int16 单声道（含负满量程与正满量程）。
        let path16 = directory.path().join("mmap16.wav");
        let buffer16 = PcmBuffer::Int16(vec![-32768, -16384, 0, 16384, 32767]);
        write_plain_wav(&path16, &PcmFormat::integer(1, 48_000, 16), &buffer16)
            .expect("写 int16 夹具");
        let (whole16, _, _) = read_plain_wav_mono_f32(&path16).expect("整文件腿读 int16");
        let mut mapped16 = PagedWav::open(&path16).expect("按需读腿开 int16");
        assert_eq!(mapped16.frames(), 5);
        assert_eq!(mapped16.sample_hz(), 48_000);
        assert_eq!(mapped16.channels(), 1);
        let mut out16 = vec![0.0_f32; 5];
        assert_eq!(mapped16.read_mono_frames(0, &mut out16), 5);
        assert_bit_identical(&out16, &whole16);
        // int24 单声道。
        let path24 = directory.path().join("mmap24.wav");
        let buffer24 = PcmBuffer::Int24(vec![-(1 << 23), -1, 0, 1, (1 << 23) - 1]);
        write_plain_wav(&path24, &PcmFormat::integer(1, 48_000, 24), &buffer24)
            .expect("写 int24 夹具");
        let (whole24, _, _) = read_plain_wav_mono_f32(&path24).expect("整文件腿读 int24");
        let mut mapped24 = PagedWav::open(&path24).expect("按需读腿开 int24");
        let mut out24 = vec![0.0_f32; 5];
        assert_eq!(mapped24.read_mono_frames(0, &mut out24), 5);
        assert_bit_identical(&out24, &whole24);
        // float32 单声道。
        let path32 = directory.path().join("mmapf32.wav");
        let buffer32 = PcmBuffer::Float32(vec![-1.0, -0.5, 0.0, 0.5, 1.0]);
        write_plain_wav(&path32, &PcmFormat::float(1, 48_000, 32), &buffer32)
            .expect("写 float32 夹具");
        let (whole32, _, _) = read_plain_wav_mono_f32(&path32).expect("整文件腿读 float32");
        let mut mapped32 = PagedWav::open(&path32).expect("按需读腿开 float32");
        let mut out32 = vec![0.0_f32; 5];
        assert_eq!(mapped32.read_mono_frames(0, &mut out32), 5);
        assert_bit_identical(&out32, &whole32);
    }

    /// P3 判据：立体声按需读腿只取第 0 声道（⛔ 不降混），与整文件腿一致。
    #[test]
    fn paged_wav_takes_the_first_channel_of_stereo() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("mmap_stereo.wav");
        // 交错 [L0, R0, L1, R1, L2, R2]：左恒 0.25 步进，右恒 -1.0（用 int16 表值）。
        let buffer = PcmBuffer::Int16(vec![8192, -32768, 16384, -32768, 24576, -32768]);
        write_plain_wav(&path, &PcmFormat::integer(2, 48_000, 16), &buffer).expect("写立体声夹具");
        let (whole, _, _) = read_plain_wav_mono_f32(&path).expect("整文件腿读立体声");
        assert_eq!(whole.len(), 3, "整文件腿应折出 3 帧左声道");
        let mut mapped = PagedWav::open(&path).expect("按需读腿开立体声");
        assert_eq!(mapped.frames(), 3);
        assert_eq!(mapped.channels(), 2);
        let mut out = vec![0.0_f32; 3];
        assert_eq!(mapped.read_mono_frames(0, &mut out), 3);
        assert_bit_identical(&out, &whole);
        assert_eq!(out[0].to_bits(), (8192.0_f32 / 32768.0).to_bits());
    }

    /// P3 判据：data 前有 JUNK chunk 时按需读腿仍能定位 data。
    ///
    /// 分两档：偶长 JUNK（两腿都能读 ⇒ 与整文件腿逐位比）；奇长 JUNK（带填充字节 ——
    /// hound 跳未知 chunk 时不跳填充字节，读这种文件会失败，见 hound `read.rs` 的
    /// `Unknown` 分支 —— 因此只断言按需读腿自己的读数，用手算值核对）。
    #[test]
    fn paged_wav_skips_a_junk_chunk_before_data() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("paged_junk.wav");
        let mut data = Vec::new();
        for value in [-32768_i16, 0, 32767] {
            data.extend_from_slice(&value.to_le_bytes());
        }
        // 偶长 JUNK：两腿一致。
        let bytes = riff_wav(1, 48_000, 16, false, &data, b"abcd");
        std::fs::write(&path, &bytes).expect("写 JUNK 夹具");
        let (whole, _, _) = read_plain_wav_mono_f32(&path).expect("整文件腿读 JUNK 夹具");
        let mut mapped = PagedWav::open(&path).expect("按需读腿开 JUNK 夹具");
        assert_eq!(mapped.frames(), 3);
        let mut out = vec![0.0_f32; 3];
        assert_eq!(mapped.read_mono_frames(0, &mut out), 3);
        assert_bit_identical(&out, &whole);
        // 奇长 JUNK：只核按需读腿（hound 读不了这种文件，不是本腿的问题）。
        let path_odd = directory.path().join("paged_junk_odd.wav");
        let bytes_odd = riff_wav(1, 48_000, 16, false, &data, b"abc");
        std::fs::write(&path_odd, &bytes_odd).expect("写奇长 JUNK 夹具");
        let mut mapped_odd = PagedWav::open(&path_odd).expect("按需读腿开奇长 JUNK 夹具");
        let mut out_odd = vec![0.0_f32; 3];
        assert_eq!(mapped_odd.read_mono_frames(0, &mut out_odd), 3);
        let expected = vec![-1.0_f32, 0.0, 32767.0_f32 / 32768.0];
        assert_bit_identical(&out_odd, &expected);
    }

    /// P3 判据：按需读腿窗口读（起帧偏移、超长 out、越界起帧）与整文件腿切片一致。
    #[test]
    fn paged_wav_partial_reads_are_windowed_correctly() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("mmap_window.wav");
        let values: Vec<i16> = (0..8).map(|index| (index * 4096 - 16384) as i16).collect();
        write_plain_wav(
            &path,
            &PcmFormat::integer(1, 48_000, 16),
            &PcmBuffer::Int16(values),
        )
        .expect("写窗口夹具");
        let (whole, _, _) = read_plain_wav_mono_f32(&path).expect("整文件腿读窗口夹具");
        let mut mapped = PagedWav::open(&path).expect("按需读腿开窗口夹具");
        let mut window = vec![0.0_f32; 4];
        assert_eq!(mapped.read_mono_frames(3, &mut window), 4);
        assert_bit_identical(&window, &whole[3..7]);
        let mut overlong = vec![0.0_f32; 10];
        assert_eq!(mapped.read_mono_frames(6, &mut overlong), 2);
        assert_bit_identical(&overlong[..2], &whole[6..8]);
        let mut empty = vec![0.0_f32; 4];
        assert_eq!(mapped.read_mono_frames(8, &mut empty), 0);
        assert_eq!(mapped.read_mono_frames(100, &mut empty), 0);
    }

    /// ⭐ §15.8 缺口二判据：**保声道**按需读（`read_frames`）全量交错读出与
    /// 整文件保声道腿逐位相同（三位深），且立体声的 side 分量真实可测
    /// （⛔ 不是把声道 0 复制两份的假立体声）。
    #[test]
    fn paged_wav_read_frames_keeps_stereo_bit_identical_and_measurably_wide() {
        let directory = tempfile::tempdir().expect("临时目录");
        // ---- int16 立体声：左右用方向相反的斜坡（side 分量大、mid 分量小）----
        let path16 = directory.path().join("paged_stereo16.wav");
        let frames = 96usize;
        let mut interleaved16 = Vec::new();
        for frame in 0..frames {
            interleaved16.push((frame as i16) * 300 - 14_000);
            interleaved16.push(12_000 - (frame as i16) * 250);
        }
        write_plain_wav(
            &path16,
            &PcmFormat::integer(2, 44_100, 16),
            &PcmBuffer::Int16(interleaved16),
        )
        .expect("写 int16 立体声夹具");
        let (whole16, channels16, _rate, _describe) =
            read_plain_wav_f32(&path16).expect("整文件保声道腿读 int16 立体声");
        assert_eq!(channels16, 2);
        let mut mapped16 = PagedWav::open(&path16).expect("按需读腿开 int16 立体声");
        assert_eq!(mapped16.channels(), 2);
        assert_eq!(mapped16.frames(), frames as u64);
        let mut out16 = vec![0.0_f32; frames * 2];
        assert_eq!(mapped16.read_frames(0, &mut out16), frames);
        assert_bit_identical(&out16, &whole16);
        // 单声道读法仍是声道 0（与保声道输出的偶数位逐位相同）。
        let mut mono16 = vec![0.0_f32; frames];
        assert_eq!(mapped16.read_mono_frames(0, &mut mono16), frames);
        let channel0: Vec<f32> = out16.iter().step_by(2).copied().collect();
        assert_bit_identical(&mono16, &channel0);
        // side/mid 可测：side = (L−R)/2 的 RMS 必须显著非零且大于 mid 的 RMS
        // （夹具左右反向斜坡 ⇒ 声像宽度是构造出来的，不是噪声级）。
        let (mut mid_sq, mut side_sq) = (0.0_f64, 0.0_f64);
        for frame in 0..frames {
            let (left, right) = (f64::from(out16[frame * 2]), f64::from(out16[frame * 2 + 1]));
            mid_sq += ((left + right) / 2.0).powi(2);
            side_sq += ((left - right) / 2.0).powi(2);
        }
        let mid_rms = (mid_sq / frames as f64).sqrt();
        let side_rms = (side_sq / frames as f64).sqrt();
        println!(
            "[wav] paged stereo16: side RMS={side_rms:.6}, mid RMS={mid_rms:.6}, side/mid={:.3}",
            side_rms / mid_rms
        );
        assert!(
            side_rms > 0.05,
            "side 分量必须真实可测（实测 {side_rms}）；若读法把声道 0 复制两份，这里恒为 0"
        );
        assert!(
            side_rms > mid_rms,
            "夹具声像以 side 为主（side {side_rms} 应大于 mid {mid_rms}）"
        );
        // ---- int24 立体声 ----
        let path24 = directory.path().join("paged_stereo24.wav");
        let buffer24 = PcmBuffer::Int24(vec![
            -8_000_000, 8_000_000, -1, 1, 0, 0, 1, -1, 8_388_607, -8_388_608,
        ]);
        write_plain_wav(&path24, &PcmFormat::integer(2, 48_000, 24), &buffer24)
            .expect("写 int24 立体声夹具");
        let (whole24, channels24, _rate, _describe) =
            read_plain_wav_f32(&path24).expect("整文件保声道腿读 int24 立体声");
        assert_eq!(channels24, 2);
        let mut mapped24 = PagedWav::open(&path24).expect("按需读腿开 int24 立体声");
        let mut out24 = vec![0.0_f32; 10];
        assert_eq!(mapped24.read_frames(0, &mut out24), 5);
        assert_bit_identical(&out24, &whole24);
        // ---- float32 立体声 ----
        let path32 = directory.path().join("paged_stereof32.wav");
        let buffer32 = PcmBuffer::Float32(vec![-1.0, 1.0, -0.5, 0.25, 0.0, -0.0, 0.75, -0.75]);
        write_plain_wav(&path32, &PcmFormat::float(2, 48_000, 32), &buffer32)
            .expect("写 float32 立体声夹具");
        let (whole32, channels32, _rate, _describe) =
            read_plain_wav_f32(&path32).expect("整文件保声道腿读 float32 立体声");
        assert_eq!(channels32, 2);
        let mut mapped32 = PagedWav::open(&path32).expect("按需读腿开 float32 立体声");
        let mut out32 = vec![0.0_f32; 8];
        assert_eq!(mapped32.read_frames(0, &mut out32), 4);
        assert_bit_identical(&out32, &whole32);
        // ---- 单声道文件走 read_frames：与 read_mono_frames 逐位相同 ----
        let path_mono = directory.path().join("paged_mono16.wav");
        write_plain_wav(
            &path_mono,
            &PcmFormat::integer(1, 48_000, 16),
            &PcmBuffer::Int16(vec![-32768, -1, 0, 1, 32767]),
        )
        .expect("写单声道夹具");
        let mut mapped_mono = PagedWav::open(&path_mono).expect("按需读腿开单声道");
        let mut out_mono = vec![0.0_f32; 5];
        assert_eq!(mapped_mono.read_frames(0, &mut out_mono), 5);
        let mut mono_leg = vec![0.0_f32; 5];
        assert_eq!(mapped_mono.read_mono_frames(0, &mut mono_leg), 5);
        assert_bit_identical(&out_mono, &mono_leg);
    }

    /// §15.8 缺口二判据：`read_frames` 窗口读（起帧偏移、超长 out、越界起帧、
    /// out 长度非声道数整数倍）与整文件保声道腿的交错切片逐帧对齐。
    #[test]
    fn paged_wav_read_frames_windowed_stereo_aligns_with_whole_file_slices() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("paged_stereo_window.wav");
        // 8 帧立体声：左 = 帧号×4096−16384，右 = −左（逐帧可辨）。
        let mut interleaved = Vec::new();
        for frame in 0..8_i16 {
            let left = frame * 4096 - 16384;
            interleaved.push(left);
            interleaved.push(-left);
        }
        write_plain_wav(
            &path,
            &PcmFormat::integer(2, 48_000, 16),
            &PcmBuffer::Int16(interleaved),
        )
        .expect("写立体声窗口夹具");
        let (whole, channels, _rate, _describe) =
            read_plain_wav_f32(&path).expect("整文件保声道腿读立体声窗口夹具");
        assert_eq!(channels, 2);
        let mut mapped = PagedWav::open(&path).expect("按需读腿开立体声窗口夹具");
        // 起帧 3、读 4 帧 ⇒ 交错切片 [3×2 .. 7×2]。
        let mut window = vec![0.0_f32; 8];
        assert_eq!(mapped.read_frames(3, &mut window), 4);
        assert_bit_identical(&window, &whole[6..14]);
        // 超长 out：只回剩余 2 帧（4 个样本），其余位置不写。
        let mut overlong = vec![9.0_f32; 20];
        assert_eq!(mapped.read_frames(6, &mut overlong), 2);
        assert_bit_identical(&overlong[..4], &whole[12..16]);
        assert_eq!(overlong[4], 9.0, "未读到的位置不得被写");
        // 越界起帧 ⇒ 0。
        let mut empty = vec![0.0_f32; 4];
        assert_eq!(mapped.read_frames(8, &mut empty), 0);
        assert_eq!(mapped.read_frames(100, &mut empty), 0);
        // out 长度 3（非声道数整数倍）：只读 1 帧（2 样本），尾样本不写。
        let mut odd = vec![9.0_f32; 3];
        assert_eq!(mapped.read_frames(0, &mut odd), 1);
        assert_bit_identical(&odd[..2], &whole[..2]);
        assert_eq!(odd[2], 9.0, "不足一帧的尾部样本不得被写");
    }

    /// P3 判据：接受面之外的格式按需读腿一律拒绝（调用方回落整文件腿，
    /// 整文件腿对 int32 同样拒绝 ⇒ 行为不扩大）。
    #[test]
    fn paged_wav_rejects_formats_outside_its_acceptance_surface() {
        let directory = tempfile::tempdir().expect("临时目录");
        // 32 位整数：按需读腿拒绝，整文件腿同样拒绝。
        let path_int32 = directory.path().join("mmap_int32.wav");
        let mut data32 = Vec::new();
        for value in [0_i32, 1_000_000] {
            data32.extend_from_slice(&value.to_le_bytes());
        }
        std::fs::write(&path_int32, riff_wav(1, 48_000, 32, false, &data32, b""))
            .expect("写 int32 夹具");
        assert!(
            PagedWav::open(&path_int32).is_err(),
            "按需读腿必须拒绝 32 位整数"
        );
        assert!(
            read_plain_wav_mono_f32(&path_int32).is_err(),
            "整文件腿同样拒绝 32 位整数 ⇒ 拒绝面一致"
        );
        // 残帧：mono int16 的 data 只有 3 字节（不是 2 的倍数）。
        let path_trunc = directory.path().join("mmap_trunc.wav");
        std::fs::write(
            &path_trunc,
            riff_wav(1, 48_000, 16, false, &[0u8, 1, 2], b""),
        )
        .expect("写残帧夹具");
        assert!(PagedWav::open(&path_trunc).is_err(), "按需读腿必须拒绝残帧");
        // 非 WAV。
        let path_text = directory.path().join("mmap_text.wav");
        std::fs::write(&path_text, b"not a wav file at all, just text........")
            .expect("写文本夹具");
        assert!(
            PagedWav::open(&path_text).is_err(),
            "按需读腿必须拒绝非 WAV"
        );
    }

    /// 判据（T-FIX-1015 红对照）：声道数超过读取预算的文件在**分配前**被拒绝。
    ///
    /// 65 声道 × 4 帧只有 520 字节样本，旧实现无界 `collect` 会原样读进内存；
    /// 新实现必须在读任何样本之前按声道数闸门（上限 64）拒绝。
    #[test]
    fn an_over_channel_count_wav_is_refused_before_any_samples_are_read() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("over_channels.wav");
        let data = vec![0u8; 4 * 65 * 2];
        std::fs::write(&path, riff_wav(65, 48_000, 16, false, &data, b"")).expect("写 65 声道夹具");
        assert_eq!(
            read_plain_wav(&path).unwrap_err(),
            WavError::BudgetExceeded {
                gate: "channels",
                actual: 65,
                limit: 64,
            }
        );
    }

    /// 判据（T-FIX-1015 红对照）：采样率超过读取预算的文件在**分配前**被拒绝。
    ///
    /// 769_000 Hz 只比上限 768_000 Hz 多 1 kHz、数据只有 4 帧，旧实现会原样读进内存；
    /// 新实现必须在读任何样本之前按采样率闸门拒绝。
    #[test]
    fn an_over_sample_rate_wav_is_refused_before_any_samples_are_read() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("over_rate.wav");
        let data = vec![0u8; 4 * 2];
        std::fs::write(&path, riff_wav(1, 769_000, 16, false, &data, b""))
            .expect("写 769 kHz 夹具");
        assert_eq!(
            read_plain_wav(&path).unwrap_err(),
            WavError::BudgetExceeded {
                gate: "sample_rate",
                actual: 769_000,
                limit: 768_000,
            }
        );
    }

    /// 判据（T-FIX-1015）：默认读取预算是**产品要求的函数**，不是拍出来的数字
    /// （与 `yeban-decode::limits::PcmBudget::default()` 同源；两边的数值一致性
    /// 由 `yeban-mcp` 的跨 crate 判据另行钉住）。
    #[test]
    fn default_wav_read_budget_is_recomputed_from_the_product_requirements() {
        let reference = wav_pcm_bytes_for(
            WAV_BUDGET_REFERENCE_SECONDS,
            WAV_BUDGET_REFERENCE_RATE,
            WAV_BUDGET_REFERENCE_CHANNELS,
        )
        .expect("3 h @ 96 kHz stereo");
        let multitrack = wav_pcm_bytes_for(
            WAV_BUDGET_MULTITRACK_SECONDS,
            WAV_BUDGET_REFERENCE_RATE,
            WAV_BUDGET_MULTITRACK_CHANNELS,
        )
        .expect("30 min @ 96 kHz 8 ch");
        let budget = WavReadBudget::default();
        assert_eq!(budget.max_pcm_bytes, reference.max(multitrack));
        assert_eq!(budget.interleaved_samples_limit(), budget.max_pcm_bytes / 4);
        assert_eq!(budget.max_channels, WAV_BUDGET_MAX_CHANNELS);
        assert_eq!(budget.max_sample_rate, WAV_BUDGET_MAX_SAMPLE_RATE);
        assert_eq!(budget.max_duration_secs, WAV_BUDGET_MAX_DURATION_SECS);

        // 同一预算折算成时长：96 kHz 立体声 3 小时 ⇔ 96 kHz 8 声道 45 分钟。
        let stereo_frames = budget.interleaved_samples_limit() / 2;
        assert_eq!(
            stereo_frames / u64::from(WAV_BUDGET_REFERENCE_RATE),
            3 * 60 * 60,
            "the default must still cover a 3-hour 96 kHz stereo session"
        );
        let multitrack_frames = budget.interleaved_samples_limit() / 8;
        assert_eq!(
            multitrack_frames / u64::from(WAV_BUDGET_REFERENCE_RATE),
            45 * 60,
            "the same budget is 45 minutes of 96 kHz 8-channel"
        );
        // 结构判据：预算必须是"可用的有限值"。
        assert!(budget.max_pcm_bytes > 0 && budget.max_pcm_bytes <= u64::MAX / 8);
        // 退化参数不产生预算。
        assert_eq!(wav_pcm_bytes_for(0, 96_000, 2), None);
        assert_eq!(wav_pcm_bytes_for(3_600, 0, 2), None);
        assert_eq!(wav_pcm_bytes_for(3_600, 96_000, 0), None);
        assert_eq!(wav_pcm_bytes_for(u64::MAX, 768_000, 64), None);
    }

    /// 判据（T-FIX-1015）：四道闸门**各自独立**、**闭区间**（恰好等于上限通过，
    /// 多一个单位即拒），且乘积溢出时不回绕成"通过"。
    #[test]
    fn check_read_budget_gates_are_independent_and_closed() {
        let loose = WavReadBudget {
            max_channels: u16::MAX,
            max_sample_rate: u32::MAX,
            max_duration_secs: u64::MAX,
            max_pcm_bytes: u64::MAX,
        };
        let format = PcmFormat::integer(2, 48_000, 16);
        assert_eq!(check_read_budget(&format, 10, &loose), Ok(()));

        // 声道数闸门：只收紧这一道。
        let by_channels = WavReadBudget {
            max_channels: 2,
            ..loose
        };
        assert_eq!(check_read_budget(&format, 10, &by_channels), Ok(()));
        assert_eq!(
            check_read_budget(&PcmFormat::integer(3, 48_000, 16), 10, &by_channels),
            Err(WavError::BudgetExceeded {
                gate: "channels",
                actual: 3,
                limit: 2,
            })
        );

        // 采样率闸门：只收紧这一道。
        let by_rate = WavReadBudget {
            max_sample_rate: 48_000,
            ..loose
        };
        assert_eq!(check_read_budget(&format, 10, &by_rate), Ok(()));
        assert_eq!(
            check_read_budget(&PcmFormat::integer(2, 48_001, 16), 10, &by_rate),
            Err(WavError::BudgetExceeded {
                gate: "sample_rate",
                actual: 48_001,
                limit: 48_000,
            })
        );

        // 时长闸门：60 秒 @ 8 kHz = 480_000 帧为界。
        let by_duration = WavReadBudget {
            max_duration_secs: 60,
            ..loose
        };
        let short = PcmFormat::integer(1, 8_000, 16);
        assert_eq!(check_read_budget(&short, 480_000, &by_duration), Ok(()));
        assert_eq!(
            check_read_budget(&short, 480_001, &by_duration),
            Err(WavError::BudgetExceeded {
                gate: "duration",
                actual: 480_001,
                limit: 480_000,
            })
        );

        // PCM 字节闸门：1_024 字节 = 256 个交错样本为界（2 声道 ⇒ 128 帧）。
        let by_bytes = WavReadBudget {
            max_pcm_bytes: 1_024,
            ..loose
        };
        assert_eq!(check_read_budget(&format, 128, &by_bytes), Ok(()));
        assert_eq!(
            check_read_budget(&format, 129, &by_bytes),
            Err(WavError::BudgetExceeded {
                gate: "pcm_bytes",
                actual: 258,
                limit: 256,
            })
        );

        // 乘积溢出：帧数 × 声道数放不进 `u64` 时必须拒绝（`actual` 饱和），
        // ⛔ 不能回绕成一个小数字然后"通过"。
        assert_eq!(
            check_read_budget(&format, u64::MAX, &by_bytes),
            Err(WavError::BudgetExceeded {
                gate: "pcm_bytes",
                actual: u64::MAX,
                limit: 256,
            })
        );
    }

    /// 判据（T-FIX-1015）：分块收集的第二道防线 —— 头字段说谎、实际产出多于声明时，
    /// 在超过上限的第一个样本处停下（而不是等 `collect` 把堆吃光）。
    #[test]
    fn collect_samples_capped_stops_a_lying_iterator_at_the_cap() {
        // 声明 10 个、实际也产 10 个，但上限只有 4 ⇒ 第 5 个样本处拒绝。
        let lying = (0..10_i16).map(Ok::<i16, hound::Error>);
        assert_eq!(
            collect_samples_capped(lying, 10, 4).unwrap_err(),
            WavError::BudgetExceeded {
                gate: "samples",
                actual: 5,
                limit: 4,
            }
        );
        // 恰好等于上限 ⇒ 通过，且一个不少。
        let exact = (0..4_i16).map(Ok::<i16, hound::Error>);
        assert_eq!(
            collect_samples_capped(exact, 4, 4).expect("恰好等于上限必须通过"),
            vec![0, 1, 2, 3]
        );
        // 实际少于声明 ⇒ 有多少收多少（截断文件在外层由 `hound` 报 EOF，
        // 这里只证明收集本身不补零、不多收）。
        let short = (0..2_i16).map(Ok::<i16, hound::Error>);
        assert_eq!(
            collect_samples_capped(short, 4, 4).expect("短流按实收"),
            vec![0, 1]
        );
    }

    /// 判据（T-FIX-1015）：小预算端到端 —— 一份只有 4 帧立体声的小文件，
    /// 在 16 字节 PCM 预算（4 个交错样本）下被拒绝、在 32 字节预算下恰好通过。
    #[test]
    fn a_tiny_budget_rejects_a_small_wav_before_allocation() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("tiny.wav");
        let data = vec![0u8; 4 * 2 * 2];
        std::fs::write(&path, riff_wav(2, 48_000, 16, false, &data, b""))
            .expect("写 4 帧立体声夹具");
        let tight = WavReadBudget {
            max_channels: 2,
            max_sample_rate: 48_000,
            max_duration_secs: 60,
            max_pcm_bytes: 16,
        };
        assert_eq!(
            read_plain_wav_with_budget(&path, &tight).unwrap_err(),
            WavError::BudgetExceeded {
                gate: "pcm_bytes",
                actual: 8,
                limit: 4,
            }
        );
        let exact = WavReadBudget {
            max_pcm_bytes: 32,
            ..tight
        };
        let (format, buffer) =
            read_plain_wav_with_budget(&path, &exact).expect("恰好等于预算必须通过");
        assert_eq!(format.channels, 2);
        assert_eq!(buffer.len(), 8);
    }

    /// 判据（T-FIX-1015）：边界布局仍可读 —— 64 声道、768 kHz 的小文件在默认预算下
    /// 读与探针都通过（否则这条判据只是把功能关掉）。
    #[test]
    fn budget_boundary_layouts_still_read() {
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("edge.wav");
        let data = vec![0u8; 2 * 64 * 2];
        std::fs::write(&path, riff_wav(64, 768_000, 16, false, &data, b""))
            .expect("写 64 声道 768 kHz 夹具");
        let probe = probe_plain_wav(&path).expect("边界布局探针必须通过");
        assert_eq!(probe.channels, 64);
        assert_eq!(probe.sample_rate, 768_000);
        let (format, buffer) = read_plain_wav(&path).expect("边界布局读取必须通过");
        assert_eq!(format.channels, 64);
        assert_eq!(format.sample_rate, 768_000);
        assert_eq!(buffer.len(), 2 * 64);
    }
    fn riff_chunk(id: [u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + body.len() + 1);
        out.extend_from_slice(&id);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() & 1 == 1 {
            out.push(0);
        }
        out
    }

    fn riff_file(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = chunks.iter().flatten().copied().collect();
        let mut out = Vec::with_capacity(12 + body.len());
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(4 + body.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(&body);
        out
    }

    fn fmt_chunk(
        format: u16,
        channels: u16,
        rate: u32,
        bits: u16,
        block_align: u16,
        extra: &[u8],
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&format.to_le_bytes());
        body.extend_from_slice(&channels.to_le_bytes());
        body.extend_from_slice(&rate.to_le_bytes());
        body.extend_from_slice(&(rate * u32::from(block_align)).to_le_bytes());
        body.extend_from_slice(&block_align.to_le_bytes());
        body.extend_from_slice(&bits.to_le_bytes());
        body.extend_from_slice(extra);
        riff_chunk(*b"fmt ", &body)
    }

    fn extensible_pcm16_extra() -> Vec<u8> {
        // cbSize=22, validBits=16, channelMask=0, SubFormat=KSDATAFORMAT_SUBTYPE_PCM。
        let mut extra = Vec::new();
        extra.extend_from_slice(&22u16.to_le_bytes());
        extra.extend_from_slice(&16u16.to_le_bytes());
        extra.extend_from_slice(&0u32.to_le_bytes());
        extra.extend_from_slice(&1u16.to_le_bytes());
        extra.extend_from_slice(&[
            0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
        ]);
        extra
    }

    /// 报错一：24-bit `data` 把末尾 RIFF 填充字节算进 chunk 长度（4 字节），
    /// hound 因 4 % 3 != 0 拒绝。兼容解析器必须只丢 1 个填充字节，保留真实样本。
    #[test]
    fn odd_data_chunk_ignores_one_riff_pad_byte() {
        let bytes = riff_file(&[
            fmt_chunk(1, 1, 48_000, 24, 3, &[]),
            // 0x001234 的 24-bit 小端 + 1 个 RIFF 填充字节（被错误计入 chunk size）。
            riff_chunk(*b"data", &[0x34, 0x12, 0x00, 0x7f]),
        ]);
        let (format, buffer) = read_plain_wav_bytes(&bytes).expect("非标准 data 长度应可装载");
        assert_eq!(format.bits_per_sample, 24);
        assert!(!format.is_float);
        assert_eq!(buffer, PcmBuffer::Int24(vec![0x0012_3400 >> 8]));

        // 路径腿（SFZ 实际走的入口）同一结果：0x1234 / 2^23。
        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("odd-data.wav");
        std::fs::write(&path, &bytes).expect("写夹具");
        let (mono, rate, _) = read_plain_wav_mono_f32(&path).expect("路径腿应装载");
        assert_eq!(rate, 48_000);
        assert_eq!(mono, vec![(0x1234_i32 as f32) / 8_388_608.0]);
    }

    /// 报错二：`fmt ` 长度 22（WAVEFORMATEX + 4 字节非标准尾巴），hound 只收
    /// 16/18/40 因而拒绝。兼容解析器读前 16 字节并忽略扩展尾巴。
    #[test]
    fn fmt_chunk_size_variant_reads_base_fields() {
        let bytes = riff_file(&[
            fmt_chunk(1, 1, 44_100, 16, 2, &[0, 0, 0, 0, 0, 0]),
            riff_chunk(*b"data", &[0xfe, 0xff, 0x03, 0x00]),
        ]);
        let (format, buffer) = read_plain_wav_bytes(&bytes).expect("fmt 尺寸变体应可装载");
        assert_eq!(format.channels, 1);
        assert_eq!(format.sample_rate, 44_100);
        assert_eq!(format.bits_per_sample, 16);
        assert_eq!(buffer, PcmBuffer::Int16(vec![-2, 3]));

        let directory = tempfile::tempdir().expect("临时目录");
        let path = directory.path().join("fmt-22.wav");
        std::fs::write(&path, &bytes).expect("写夹具");
        let probe = probe_plain_wav(&path).expect("探针也必须接受同一布局");
        assert_eq!(probe.channels, 1);
        assert_eq!(probe.sample_rate, 44_100);
    }

    /// WAVE_FORMAT_EXTENSIBLE：fmt 44 字节（40 标准 + 4 尾巴）触发 hound 的
    /// "unexpected fmt chunk size"；SubFormat GUID 必须被识别为 PCM。
    #[test]
    fn wave_format_extensible_resolves_subformat_guid() {
        let mut extra = extensible_pcm16_extra();
        extra.extend_from_slice(&[0, 0, 0, 0]);
        let bytes = riff_file(&[
            fmt_chunk(0xFFFE, 1, 48_000, 16, 2, &extra),
            riff_chunk(*b"data", &[0x01, 0x00, 0x02, 0x00]),
        ]);
        let (format, buffer) = read_plain_wav_bytes(&bytes).expect("EXTENSIBLE 应可装载");
        assert_eq!(format.bits_per_sample, 16);
        assert!(!format.is_float);
        assert_eq!(buffer, PcmBuffer::Int16(vec![1, 2]));
    }

    /// 真损坏：data chunk 声明 10 字节但文件只有 4 字节。⛔ 不得当作填充静默截断。
    #[test]
    fn truncated_data_chunk_still_fails_loudly() {
        let mut bytes = riff_file(&[
            fmt_chunk(1, 1, 48_000, 16, 2, &[]),
            riff_chunk(*b"data", &[0, 0, 0, 0]),
        ]);
        let data_size_at = bytes
            .windows(4)
            .position(|window| window == b"data")
            .expect("夹具含 data")
            + 4;
        bytes[data_size_at..data_size_at + 4].copy_from_slice(&10u32.to_le_bytes());
        let error = read_plain_wav_bytes(&bytes).expect_err("截断必须报错");
        let text = error.to_string();
        assert!(
            text.contains("hound") || text.contains("chunk") || text.contains("截断"),
            "错误必须响亮，实得: {text}"
        );
    }
}
