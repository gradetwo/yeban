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
