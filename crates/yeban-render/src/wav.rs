//! 普通 RIFF WAV 的读写, 走 `hound` 作为**独立第三方实现**。

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use yeban_model::path_limits::{windows_file_name_violation, windows_path_limit_violation};

use crate::dither::{BitDepth, PcmBuffer};
use crate::rf64::{ContainerKind, ContainerPlan, PcmFormat, requires_rf64};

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
    /// 目标路径加上同目录临时文件名后超出 Windows 传统 `MAX_PATH`。
    PathTooLong {
        /// 调用方给的目标路径（用户可见的落点）。
        target: PathBuf,
        /// 实际要打开的临时路径（比目标多出临时名后缀）。
        temporary: PathBuf,
        /// 临时路径按 Windows 口径计的 UTF-16 单元数。
        utf16_units: usize,
        /// 生效上限（259，不含结尾 NUL）。
        max_utf16_units: usize,
    },
    /// 位深/样本格式与缓冲不匹配。
    FormatMismatch {
        /// 期望的格式。
        expected: String,
        /// 实际拿到的。
        got: String,
    },
    /// 读取预算被超（声道数／采样率／时长／PCM 字节任一闸门）：在**分配之前**
    BudgetExceeded {
        /// 哪道闸门（`channels` / `sample_rate` / `duration` / `pcm_bytes` /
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
    /// 写入被调用方取消（临时文件已清理，目标文件未改动）。
    Cancelled,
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
            Self::PathTooLong {
                target,
                temporary,
                utf16_units,
                max_utf16_units,
            } => write!(
                f,
                "路径过长：WAV 导出目标 `{}` 加上临时文件名后为 `{}`，共 {utf16_units} 个 \
                 UTF-16 单元，超过 Windows MAX_PATH 上限 {max_utf16_units}（不含结尾 NUL）；\
                 已在写出前拒绝，未写任何字节",
                target.display(),
                temporary.display()
            ),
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
            Self::Cancelled => write!(f, "WAV 写入已取消（目标文件未改动）"),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WavDurability {
    /// 文件内容与目录项都已落盘（rename 后的刷目录成功；`Windows` 分支不刷目录，
    Durable,
    /// 文件内容已提交，但目录项持久化或临时文件清理未能确认。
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
pub fn write_plain_wav(
    path: impl AsRef<Path>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
) -> Result<(), WavError> {
    write_plain_wav_with_durability(path, format, buffer).map(|_| ())
}

/// 用 `hound` 写一份普通 RIFF WAV（**原子落盘**），并返回持久化读数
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

/// 在**渲染/写样本之前**检查目标路径：目标 + 同目录临时文件名不得超过
/// Windows 传统 `MAX_PATH`。
///
/// 这是给调用方做早拒绝的入口；[`write_plain_wav_to_target`] 自己也会在
/// 创建临时文件前调用同一份判据（防止绕过预检的调用方）。
pub fn preflight_wav_target(target: WavWriteTarget<'_>) -> Result<(), WavPublishError> {
    let path = target.path();
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let non_regular = (meta.file_type().is_symlink() && std::fs::metadata(path).is_err())
            || meta.is_dir()
            || std::fs::metadata(path).is_ok_and(|m| !m.is_file());
        if non_regular {
            return Err(WavPublishError::Write(WavError::Io {
                path: path.to_path_buf(),
                action: "preflight output target",
                detail:
                    "output target is not a regular file (FIFO/device/socket/dir/dangling symlink)"
                        .to_owned(),
            }));
        }
    }
    let temp_path = temporary_sibling(path)?;
    check_wav_target_path(path, &temp_path)
}

/// 普通 WAV 的容器计划：预估文件大小超过 RIFF 上限时自动升级 RF64
/// （`ContainerPlan` 单一定义头部/`ds64` 逻辑，T-FIX-2019512）。
fn plain_wav_container_plan(
    format: &PcmFormat,
    payload_len: u64,
    frame_count: u64,
) -> ContainerPlan {
    ContainerPlan::for_payload(ContainerKind::Riff, *format, payload_len, frame_count, None)
}

/// 该计划是否已越过 RIFF 上限、必须写 RF64 头。判据与
/// `ContainerPlan::for_payload` 的升级条件等价：未升级时
/// `riff_size + 8` 就是预估文件大小，升级后还多出 `ds64` 头。
fn plan_upgrades_to_rf64(plan: &ContainerPlan) -> bool {
    requires_rf64(plan.sizes.riff_size.saturating_add(8))
}

/// Stage and sync a WAV before publishing it with the requested target policy.
///
/// 预估超过 4 GiB 时自动写 RF64/`ds64` 头（与 MCP 同一升级口径），
/// 不再静默写出长度字段溢出的普通 RIFF；未超限时输出与现状逐字节一致。
pub fn write_plain_wav_to_target(
    target: WavWriteTarget<'_>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
) -> Result<WavDurability, WavPublishError> {
    let (durability, _) = write_plain_wav_to_target_with_sha256(target, format, buffer)?;
    Ok(durability)
}

/// 与 [`write_plain_wav_to_target`] 相同，但在标准 RIFF 快速路径写盘的同时在线计算文件字节的
/// SHA-256（零额外磁盘回读；RF64 或回退路径返回 `None`）。
pub fn write_plain_wav_to_target_with_sha256(
    target: WavWriteTarget<'_>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
) -> Result<(WavDurability, Option<[u8; 32]>), WavPublishError> {
    write_plain_wav_to_target_with_sha256_cancellable(target, format, buffer, None)
}

/// 与 [`write_plain_wav_to_target_with_sha256`] 相同，但在分块写样本与最终发布前
/// 检查 `cancel` 令牌：置位时立即停止、删除同目录临时文件并返回 [`WavError::Cancelled`]，
/// 目标文件保持原状（创建新文件时不出现残档，替换时不截断旧文件）。
pub fn write_plain_wav_to_target_with_sha256_cancellable(
    target: WavWriteTarget<'_>,
    format: &PcmFormat,
    buffer: &PcmBuffer,
    cancel: Option<&AtomicBool>,
) -> Result<(WavDurability, Option<[u8; 32]>), WavPublishError> {
    let is_cancelled = || cancel.is_some_and(|token| token.load(Ordering::Acquire));
    if is_cancelled() {
        return Err(WavError::Cancelled.into());
    }
    let temp_path = temporary_sibling(target.path())?;
    check_wav_target_path(target.path(), &temp_path)?;
    check_match(format, buffer)?;
    let spec = hound_spec(format)?;
    let frame_count =
        u64::try_from(buffer.len() / usize::from(format.channels.max(1))).unwrap_or(u64::MAX);
    let plan = plain_wav_container_plan(
        format,
        u64::try_from(buffer.byte_len()).unwrap_or(u64::MAX),
        frame_count,
    );
    let rf64_plan = plan_upgrades_to_rf64(&plan).then_some(plan);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|source| WavError::Io {
            path: temp_path.clone(),
            action: "创建临时 WAV",
            detail: source.to_string(),
        })?;
    let outcome =
        write_temporary_then_commit(&temp_path, target, spec, buffer, file, rf64_plan, cancel);
    if outcome.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    outcome
}

/// 临时文件名里的固定中缀（与 app 的 `save::TEMP_INFIX` 同形）。
pub const WAV_TEMP_INFIX: &str = ".yeban.tmp-";

/// 临时名序号；同进程同纳秒内也不撞名。
static NEXT_TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 构造普通 WAV 原子落盘使用的同目录临时文件名：
/// `<目标文件名>.yeban.tmp-<pid>-<nanos>-<seq>`。
#[must_use]
pub fn wav_temp_file_name(file_name: &OsStr, pid: u32, nanos: u128, seq: u64) -> OsString {
    let mut temp_name = OsString::from(file_name);
    temp_name.push(WAV_TEMP_INFIX);
    temp_name.push(format!("{pid}-{nanos}-{seq}"));
    temp_name
}

/// 从同目录候选文件名解析 WAV 临时文件的所有者 pid。
/// 仅当名字严格匹配 [`WAV_TEMP_INFIX`] 后的三段纯数字时返回 `Some`；
/// 其余名字（含用户文件、缺少字段或多余后缀）一律返回 `None`，不得误删。
#[must_use]
pub fn wav_temp_owner_pid(target_file_name: &OsStr, candidate_file_name: &OsStr) -> Option<u32> {
    let target = target_file_name.to_str()?;
    let candidate = candidate_file_name.to_str()?;
    let rest = candidate
        .strip_prefix(target)?
        .strip_prefix(WAV_TEMP_INFIX)?;
    let mut parts = rest.split('-');
    let pid = parts.next()?;
    let nanos = parts.next()?;
    let seq = parts.next()?;
    if parts.next().is_some()
        || pid.is_empty()
        || nanos.is_empty()
        || seq.is_empty()
        || !pid.bytes().all(|byte| byte.is_ascii_digit())
        || !nanos.bytes().all(|byte| byte.is_ascii_digit())
        || !seq.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let pid = pid.parse::<u32>().ok()?;
    (pid != 0).then_some(pid)
}

/// 与目标同目录的临时路径。`create_new` 的排他建文件是最后一道撞名校验。
fn temporary_sibling(path: &Path) -> Result<PathBuf, WavError> {
    let Some(file_name) = path.file_name() else {
        return Err(WavError::Io {
            path: path.to_path_buf(),
            action: "创建临时 WAV",
            detail: "目标路径没有文件名，无法构造同目录临时文件".to_owned(),
        });
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_name = wav_temp_file_name(
        file_name,
        std::process::id(),
        nanos,
        NEXT_TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed),
    );
    Ok(path.with_file_name(temp_name))
}

/// 落盘前判据：Windows 上先校验目标文件名本身（非法字符/保留名/尾随点空格），
/// 再按临时路径的实际长度判 `MAX_PATH`；非 Windows 时放行（冒号等在 POSIX 合法）。
///
/// 文件名校验必须在创建临时文件**之前**：临时名由目标文件名拼成，冒号在 NTFS
/// 上会被解释为备用数据流（ADS）分隔符，先建临时文件会留下 0 B 主文件与
/// ADS 临时 WAV，失败清理也删不干净（T-FIX-2021407）。
fn check_wav_target_path(target: &Path, temporary: &Path) -> Result<(), WavPublishError> {
    if !cfg!(windows) {
        return Ok(());
    }
    if let Some(file_name) = target.file_name().and_then(|name| name.to_str())
        && let Some(reason) = windows_file_name_violation(file_name)
    {
        return Err(WavPublishError::Write(WavError::Io {
            path: target.to_path_buf(),
            action: "校验导出文件名",
            detail: format!("导出被拒绝：{reason}；请更换文件名后重试，未写任何字节"),
        }));
    }
    let Some(length) = windows_path_limit_violation(temporary) else {
        return Ok(());
    };
    Err(WavPublishError::Write(WavError::PathTooLong {
        target: target.to_path_buf(),
        temporary: length.path,
        utf16_units: length.utf16_units,
        max_utf16_units: length.max_utf16_units,
    }))
}

/// Finalize and sync the temporary WAV, publish it, then sync the directory.
fn write_temporary_then_commit(
    temp_path: &Path,
    destination: WavWriteTarget<'_>,
    spec: hound::WavSpec,
    buffer: &PcmBuffer,
    file: File,
    rf64_plan: Option<ContainerPlan>,
    cancel: Option<&AtomicBool>,
) -> Result<(WavDurability, Option<[u8; 32]>), WavPublishError> {
    let target = destination.path();
    let is_cancelled = || cancel.is_some_and(|token| token.load(Ordering::Acquire));
    #[cfg(test)]
    let has_injected_fault = WAV_FAIL_AFTER_SAMPLE.with(std::cell::Cell::get).is_some();
    #[cfg(not(test))]
    let has_injected_fault = false;

    let mut streamed_sha256: Option<[u8; 32]> = None;
    if !has_injected_fault && let Some(plan) = &rf64_plan {
        write_rf64_temporary(file, target, temp_path, plan, buffer, cancel)?;
    } else if !has_injected_fault
        && let Some(result) = try_write_wav_fast(
            file.try_clone().ok(),
            target,
            temp_path,
            spec,
            buffer,
            cancel,
        )
    {
        drop(file);
        streamed_sha256 = Some(result?);
    } else {
        let mut writer =
            WavWriter::new(BufWriter::with_capacity(256 * 1024, file), spec).map_err(|source| {
                WavError::Io {
                    path: target.to_path_buf(),
                    action: "写 WAV 头",
                    detail: source.to_string(),
                }
            })?;
        write_samples(&mut writer, target, buffer, cancel)?;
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
    }
    if is_cancelled() {
        return Err(WavError::Cancelled.into());
    }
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
        Ok((WavDurability::Durable, streamed_sha256))
    } else {
        Ok((
            WavDurability::Warning {
                message: warnings.join("；"),
            },
            streamed_sha256,
        ))
    }
}

/// 第 3.5 步的本体（Unix）：打开目录并 `sync_all`。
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

#[cfg(all(test, unix))]
thread_local! {
    static WAV_DIR_SYNC_INJECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// 写盘同时在线累加 SHA-256 的轻量透传包装（消除写后整文件回读磁盘）。
struct HashingWriter<W> {
    inner: W,
    hasher: sha2::Sha256,
}

impl<W: std::io::Write> std::io::Write for HashingWriter<W> {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        use sha2::Digest as _;
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    #[inline]
    fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        use sha2::Digest as _;
        self.inner.write_all(buf)?;
        self.hasher.update(buf);
        Ok(())
    }

    #[inline]
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// 批量写出与 `hound::WavWriter` 逐字节一致的标准 RIFF/WAVE 文件，同时在线计算 SHA-256 并 `sync_all`。
fn try_write_wav_fast(
    file: Option<File>,
    target: &Path,
    temp_path: &Path,
    spec: hound::WavSpec,
    buffer: &PcmBuffer,
    cancel: Option<&AtomicBool>,
) -> Option<Result<[u8; 32], WavError>> {
    use sha2::Digest as _;
    use std::io::Write;
    let file = file?;
    let data_bytes = buffer.byte_len();
    let data_u32 = u32::try_from(data_bytes).ok()?;
    let pad = data_bytes & 1;

    // 借 hound 写出零样本文件头（~0.2 µs），保证与各声道数/位深逐字节一致，再回填两处长度。
    let mut cursor = std::io::Cursor::new(Vec::with_capacity(72));
    {
        let writer = WavWriter::new(&mut cursor, spec).ok()?;
        writer.finalize().ok()?;
    }
    let mut header = cursor.into_inner();
    if header.len() < 44
        || &header[0..4] != b"RIFF"
        || &header[header.len() - 8..header.len() - 4] != b"data"
    {
        return None;
    }
    let riff_payload = (header.len() - 8)
        .checked_add(data_bytes)?
        .checked_add(pad)?;
    let riff_u32 = u32::try_from(riff_payload).ok()?;
    header[4..8].copy_from_slice(&riff_u32.to_le_bytes());
    let data_len_offset = header.len() - 4;
    header[data_len_offset..].copy_from_slice(&data_u32.to_le_bytes());

    let mut out = HashingWriter {
        inner: BufWriter::with_capacity(256 * 1024, file),
        hasher: sha2::Sha256::new(),
    };
    if let Err(source) = out.write_all(&header) {
        return Some(Err(WavError::Io {
            path: target.to_path_buf(),
            action: "写 WAV 头",
            detail: source.to_string(),
        }));
    }

    let write_res: Result<(), WavError> = (|| {
        write_pcm_payload(&mut out, buffer, target, cancel)?;
        if pad == 1 {
            out.write_all(&[0u8]).map_err(|source| WavError::Io {
                path: target.to_path_buf(),
                action: "写 WAV 样本",
                detail: source.to_string(),
            })?;
        }
        Ok(())
    })();
    if let Err(error) = write_res {
        return Some(Err(error));
    }
    let sha256: [u8; 32] = out.hasher.finalize().into();
    let file = match out.inner.into_inner() {
        Ok(f) => f,
        Err(source) => {
            return Some(Err(WavError::Io {
                path: target.to_path_buf(),
                action: "写完 WAV 头",
                detail: source.into_error().to_string(),
            }));
        }
    };
    if let Err(source) = file.sync_all() {
        return Some(Err(WavError::Io {
            path: temp_path.to_path_buf(),
            action: "刷盘临时 WAV",
            detail: source.to_string(),
        }));
    }
    Some(Ok(sha256))
}

/// 把 PCM 缓冲按小端交织字节流分块写出（`data` chunk 负载本体，
/// 与 [`PcmBuffer::to_le_bytes`] 逐字节一致，不整份物化负载）。
/// 每写一块前检查 `cancel` 令牌，置位即停止并返回 [`WavError::Cancelled`]。
fn write_pcm_payload(
    out: &mut impl std::io::Write,
    buffer: &PcmBuffer,
    target: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<(), WavError> {
    const CHUNK_BYTES: usize = 65_536;
    let mut scratch = [0u8; CHUNK_BYTES];
    let write_chunk = |out: &mut dyn std::io::Write, bytes: &[u8]| -> Result<(), WavError> {
        if cancel.is_some_and(|token| token.load(Ordering::Acquire)) {
            return Err(WavError::Cancelled);
        }
        out.write_all(bytes).map_err(|source| WavError::Io {
            path: target.to_path_buf(),
            action: "写 WAV 样本",
            detail: source.to_string(),
        })
    };
    match buffer {
        PcmBuffer::Int16(samples) => {
            for chunk in samples.chunks(CHUNK_BYTES / 2) {
                let bytes = &mut scratch[..chunk.len() * 2];
                for (dst, &sample) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(chunk) {
                    *dst = sample.to_le_bytes();
                }
                write_chunk(out, bytes)?;
            }
        }
        PcmBuffer::Int24(samples) => {
            for chunk in samples.chunks(CHUNK_BYTES / 3) {
                let bytes = &mut scratch[..chunk.len() * 3];
                for (dst, &sample) in bytes.as_chunks_mut::<3>().0.iter_mut().zip(chunk) {
                    let raw = sample.to_le_bytes();
                    *dst = [raw[0], raw[1], raw[2]];
                }
                write_chunk(out, bytes)?;
            }
        }
        PcmBuffer::Float32(samples) => {
            for chunk in samples.chunks(CHUNK_BYTES / 4) {
                let bytes = &mut scratch[..chunk.len() * 4];
                for (dst, &sample) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(chunk) {
                    *dst = sample.to_le_bytes();
                }
                write_chunk(out, bytes)?;
            }
        }
    }
    Ok(())
}

/// 超过 RIFF 上限的普通 WAV：写 `ContainerPlan` 的 RF64/`ds64` 头，
/// 负载分块流式写出（不整份物化），刷盘后由外层原子发布。
fn write_rf64_temporary(
    file: File,
    target: &Path,
    temp_path: &Path,
    plan: &ContainerPlan,
    buffer: &PcmBuffer,
    cancel: Option<&AtomicBool>,
) -> Result<(), WavPublishError> {
    use std::io::Write as _;
    let mut out = BufWriter::with_capacity(256 * 1024, file);
    out.write_all(&plan.header_bytes())
        .map_err(|source| WavError::Io {
            path: target.to_path_buf(),
            action: "写 RF64 头",
            detail: source.to_string(),
        })?;
    write_pcm_payload(&mut out, buffer, target, cancel)?;
    if buffer.byte_len() % 2 == 1 {
        out.write_all(&[0u8]).map_err(|source| WavError::Io {
            path: target.to_path_buf(),
            action: "写 WAV 样本",
            detail: source.to_string(),
        })?;
    }
    let file = out.into_inner().map_err(|source| WavError::Io {
        path: target.to_path_buf(),
        action: "写完 RF64 头",
        detail: source.into_error().to_string(),
    })?;
    file.sync_all().map_err(|source| WavError::Io {
        path: temp_path.to_path_buf(),
        action: "刷盘临时 WAV",
        detail: source.to_string(),
    })?;
    Ok(())
}

/// 逐样本写入；任一样本失败都由外层删除临时文件，目标仍是旧内容。
fn write_samples(
    writer: &mut WavWriter<BufWriter<File>>,
    target: &Path,
    buffer: &PcmBuffer,
    cancel: Option<&AtomicBool>,
) -> Result<(), WavError> {
    #[cfg(test)]
    let fail_after = WAV_FAIL_AFTER_SAMPLE.with(std::cell::Cell::get);
    #[cfg(test)]
    let mut index = 0usize;
    let mut seen = 0usize;
    macro_rules! write_all {
        ($samples:expr) => {
            for &sample in $samples {
                if seen.is_multiple_of(4096)
                    && cancel.is_some_and(|token| token.load(Ordering::Acquire))
                {
                    return Err(WavError::Cancelled);
                }
                seen += 1;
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

#[cfg(test)]
thread_local! {
    static WAV_FAIL_AFTER_SAMPLE: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

/// 用 `hound` 读回一份 WAV, 返回 `(格式, 缓冲)`。
pub fn read_plain_wav(path: impl AsRef<Path>) -> Result<(PcmFormat, PcmBuffer), WavError> {
    read_plain_wav_with_budget(path, &WavReadBudget::default())
}

/// 与 [`read_plain_wav`] 同，但调用方显式给读取预算（见 [`WavReadBudget`]）。
pub fn read_plain_wav_with_budget(
    path: impl AsRef<Path>,
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    let path = path.as_ref();
    if let Ok(meta) = fs::metadata(path)
        && meta.len() <= FAST_WAV_READ_MAX_BYTES
        && let Ok(bytes) = fs::read(path)
        && let Some(result) = try_read_fast_wav_pcm(&bytes, budget)
    {
        return result;
    }
    match WavReader::open(path) {
        Ok(mut reader) => read_plain_wav_from_reader(&mut reader, budget),
        Err(hound_error) => read_lenient_wav_path(path, budget).map_err(|fallback_error| {
            WavError::Hound(format!(
                "hound: {hound_error}; lenient RIFF: {fallback_error}"
            ))
        }),
    }
}

/// WAV **文件头**探针：只解析 `fmt ` 与容器字段，不读取任何样本帧。
pub fn probe_plain_wav(path: impl AsRef<Path>) -> Result<WavHeaderProbe, WavError> {
    probe_plain_wav_with_budget(path, &WavReadBudget::default())
}

/// 从内存 WAV 字节仅解析文件头获取总帧数与采样率，避免全量 PCM 解码。
pub fn probe_plain_wav_frames_from_bytes(bytes: &[u8]) -> Result<(u64, u32), WavError> {
    if let Ok(reader) = WavReader::new(std::io::Cursor::new(bytes)) {
        let spec = reader.spec();
        let format = PcmFormat {
            channels: spec.channels,
            sample_rate: spec.sample_rate,
            bits_per_sample: spec.bits_per_sample,
            is_float: spec.sample_format == SampleFormat::Float,
            channel_mask: None,
        };
        let frames = u64::from(reader.duration());
        check_container_fields(&format)?;
        check_read_budget(&format, frames, &WavReadBudget::default())?;
        return Ok((frames, spec.sample_rate));
    }
    let (samples, sample_rate, _) = read_plain_wav_mono_f32_from_bytes(bytes, "probe-frames")?;
    Ok((samples.len() as u64, sample_rate))
}

/// 与 [`probe_plain_wav`] 同，但调用方显式给读取预算（见 [`WavReadBudget`]）。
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WavReadBudget {
    /// 声道数上限。
    pub max_channels: u16,
    /// 采样率上限 (Hz)。
    pub max_sample_rate: u32,
    /// 单次读取允许的音频时长上限（秒）。与声道数无关，因此能独立约束"低采样率 ×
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
    let max_frames = budget.max_duration_frames(format.sample_rate);
    if frames > max_frames {
        return Err(WavError::BudgetExceeded {
            gate: "duration",
            actual: frames,
            limit: max_frames,
        });
    }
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
    let frames = u64::from(reader.duration());
    check_read_budget(&format, frames, budget)?;
    let limit_samples = budget.interleaved_samples_limit();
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

/// 单遍直接 RIFF/WAVE 解码上限（64 MiB，覆盖常规采样文件；超大文件走流式 hound）。
const FAST_WAV_READ_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 尝试直接从标准 RIFF/WAVE 字节单遍批量解码为 `PcmBuffer`（零 hound 逐样本开销）。
/// 遇到非标准或未对齐容器返回 `None`，由调用方回退到既有 hound + lenient 路径以保持错误口径一致。
fn try_read_fast_wav_pcm(
    bytes: &[u8],
    budget: &WavReadBudget,
) -> Option<Result<(PcmFormat, PcmBuffer), WavError>> {
    let layout = parse_lenient_layout(bytes).ok()?;
    if layout.data_bytes % layout.frame_bytes != 0 {
        return None;
    }
    if let Err(err) = check_container_fields(&layout.format) {
        return Some(Err(err));
    }
    let frames = u64::try_from(layout.data_bytes / layout.frame_bytes).unwrap_or(u64::MAX);
    if let Err(err) = check_read_budget(&layout.format, frames, budget) {
        return Some(Err(err));
    }
    let data = &bytes[layout.data_offset..layout.data_offset + layout.data_bytes];
    let channels = usize::from(layout.format.channels);
    let sample_count = (layout.data_bytes / layout.frame_bytes) * channels;
    let buffer = match layout.kind {
        LenientKind::Int16 => {
            let mut out = Vec::new();
            if out.try_reserve_exact(sample_count).is_err() {
                return Some(Err(WavError::AllocationRefused {
                    samples: u64::try_from(sample_count).unwrap_or(u64::MAX),
                }));
            }
            out.extend(
                data.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| i16::from_le_bytes(*c)),
            );
            PcmBuffer::Int16(out)
        }
        LenientKind::Int24 => {
            let mut out = Vec::new();
            if out.try_reserve_exact(sample_count).is_err() {
                return Some(Err(WavError::AllocationRefused {
                    samples: u64::try_from(sample_count).unwrap_or(u64::MAX),
                }));
            }
            out.extend(data.as_chunks::<3>().0.iter().map(|c| {
                (i32::from(c[0]) | (i32::from(c[1]) << 8) | (i32::from(c[2]) << 16)) << 8 >> 8
            }));
            PcmBuffer::Int24(out)
        }
        LenientKind::Float32 => {
            let mut out = Vec::new();
            if out.try_reserve_exact(sample_count).is_err() {
                return Some(Err(WavError::AllocationRefused {
                    samples: u64::try_from(sample_count).unwrap_or(u64::MAX),
                }));
            }
            for c in data.as_chunks::<4>().0 {
                let v = f32::from_le_bytes(*c);
                if !v.is_finite() {
                    return Some(Err(WavError::RejectedFormat {
                        field: "samples",
                        detail: format!("读到的样本越界: {:?}", BitDepth::Float32),
                    }));
                }
                out.push(v);
            }
            PcmBuffer::Float32(out)
        }
    };
    Some(Ok((layout.format, buffer)))
}

/// 尝试直接从标准 RIFF/WAVE 字节单遍解码为 `f32`（零中间整数 Vec，与 hound 路径逐位等价）。
/// 遇到非标准或损坏容器返回 `None`，由调用方回退到既有的 hound + lenient 路径以保持错误口径完全一致。
fn try_read_fast_wav_f32(
    bytes: &[u8],
    budget: &WavReadBudget,
    mono: bool,
) -> Option<Result<(PcmFormat, Vec<f32>), WavError>> {
    let layout = parse_lenient_layout(bytes).ok()?;
    if let Err(err) = check_container_fields(&layout.format) {
        return Some(Err(err));
    }
    let frames = u64::try_from(layout.data_bytes / layout.frame_bytes).unwrap_or(u64::MAX);
    if let Err(err) = check_read_budget(&layout.format, frames, budget) {
        return Some(Err(err));
    }
    let usable = layout.data_bytes - (layout.data_bytes % layout.frame_bytes);
    if layout.data_bytes > 0 && usable == 0 {
        return None;
    }
    let data = &bytes[layout.data_offset..layout.data_offset + usable];
    let channels = usize::from(layout.format.channels.max(1));
    let out_len = if mono {
        usable / layout.frame_bytes
    } else {
        (usable / layout.frame_bytes) * channels
    };
    let mut out = Vec::new();
    if out.try_reserve_exact(out_len).is_err() {
        return Some(Err(WavError::AllocationRefused {
            samples: u64::try_from(out_len).unwrap_or(u64::MAX),
        }));
    }
    match layout.kind {
        LenientKind::Int16 => {
            let scale = 1.0_f32 / BitDepth::Int16.scale();
            let chunks = data.as_chunks::<2>().0;
            if mono && channels > 1 {
                out.extend(
                    chunks
                        .iter()
                        .step_by(channels)
                        .map(|c| f32::from(i16::from_le_bytes(*c)) * scale),
                );
            } else {
                out.extend(
                    chunks
                        .iter()
                        .map(|c| f32::from(i16::from_le_bytes(*c)) * scale),
                );
            }
        }
        LenientKind::Int24 => {
            let scale = 1.0_f32 / BitDepth::Int24.scale();
            let chunks = data.as_chunks::<3>().0;
            if mono && channels > 1 {
                out.extend(chunks.iter().step_by(channels).map(|c| {
                    let v = (i32::from(c[0]) | (i32::from(c[1]) << 8) | (i32::from(c[2]) << 16))
                        << 8
                        >> 8;
                    (v as f32) * scale
                }));
            } else {
                out.extend(chunks.iter().map(|c| {
                    let v = (i32::from(c[0]) | (i32::from(c[1]) << 8) | (i32::from(c[2]) << 16))
                        << 8
                        >> 8;
                    (v as f32) * scale
                }));
            }
        }
        LenientKind::Float32 => {
            let chunks = data.as_chunks::<4>().0;
            if mono && channels > 1 {
                for (idx, c) in chunks.iter().enumerate() {
                    let v = f32::from_le_bytes(*c);
                    if !v.is_finite() {
                        return Some(Err(WavError::RejectedFormat {
                            field: "samples",
                            detail: format!("读到的样本越界: {:?}", BitDepth::Float32),
                        }));
                    }
                    if idx % channels == 0 {
                        out.push(v);
                    }
                }
            } else {
                for c in chunks {
                    let v = f32::from_le_bytes(*c);
                    if !v.is_finite() {
                        return Some(Err(WavError::RejectedFormat {
                            field: "samples",
                            detail: format!("读到的样本越界: {:?}", BitDepth::Float32),
                        }));
                    }
                    out.push(v);
                }
            }
        }
    }
    Some(Ok((layout.format, out)))
}

/// 读一份普通 RIFF WAV 并折成**单声道 `f32`**（归一化到 `[-1, 1]`）。
pub fn read_plain_wav_mono_f32(
    path: impl AsRef<Path>,
) -> Result<(Vec<f32>, u32, String), WavError> {
    let path = path.as_ref();
    let display = path.display().to_string();
    if let Ok(meta) = fs::metadata(path)
        && meta.len() <= FAST_WAV_READ_MAX_BYTES
        && let Ok(bytes) = fs::read(path)
        && let Some(result) = try_read_fast_wav_f32(&bytes, &WavReadBudget::default(), true)
    {
        let (format, samples) = result?;
        let describe = format!(
            "file({display} frames={} rate={})",
            samples.len(),
            format.sample_rate
        );
        return Ok((samples, format.sample_rate, describe));
    }
    let (format, buffer) = read_plain_wav(path)?;
    mono_f32_from_plain(format, buffer, &display)
}

/// 与 [`read_plain_wav_mono_f32`] 同口径的**内存字节**腿：`bytes` 是一份完整 WAV
pub fn read_plain_wav_mono_f32_from_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<(Vec<f32>, u32, String), WavError> {
    if let Some(result) = try_read_fast_wav_f32(bytes, &WavReadBudget::default(), true) {
        let (format, samples) = result?;
        let describe = format!(
            "file({display} frames={} rate={})",
            samples.len(),
            format.sample_rate
        );
        return Ok((samples, format.sample_rate, describe));
    }
    let (format, buffer) = read_plain_wav_bytes(bytes)?;
    mono_f32_from_plain(format, buffer, display)
}

/// ⭐ **保声道腿**（立体声样本通路片）：与 [`read_plain_wav_mono_f32`] **同一份
pub fn read_plain_wav_f32(
    path: impl AsRef<Path>,
) -> Result<(Vec<f32>, u16, u32, String), WavError> {
    let path = path.as_ref();
    let display = path.display().to_string();
    if let Ok(meta) = fs::metadata(path)
        && meta.len() <= FAST_WAV_READ_MAX_BYTES
        && let Ok(bytes) = fs::read(path)
        && let Some(result) = try_read_fast_wav_f32(&bytes, &WavReadBudget::default(), false)
    {
        let (format, samples) = result?;
        let channels = format.channels.max(1);
        let describe = format!(
            "file({display} frames={} channels={} rate={})",
            samples.len() / usize::from(channels),
            channels,
            format.sample_rate
        );
        return Ok((samples, channels, format.sample_rate, describe));
    }
    let (format, buffer) = read_plain_wav(path)?;
    channels_f32_from_plain(format, buffer, &display)
}

/// 与 [`read_plain_wav_f32`] 同口径的**内存字节**腿（内嵌样本用）。
pub fn read_plain_wav_f32_from_bytes(
    bytes: &[u8],
    display: &str,
) -> Result<(Vec<f32>, u16, u32, String), WavError> {
    if let Some(result) = try_read_fast_wav_f32(bytes, &WavReadBudget::default(), false) {
        let (format, samples) = result?;
        let channels = format.channels.max(1);
        let describe = format!(
            "file({display} frames={} channels={} rate={})",
            samples.len() / usize::from(channels),
            channels,
            format.sample_rate
        );
        return Ok((samples, channels, format.sample_rate, describe));
    }
    let (format, buffer) = read_plain_wav_bytes(bytes)?;
    channels_f32_from_plain(format, buffer, display)
}

/// [`read_plain_wav`] 的内存字节腿：`bytes` 是一份完整 WAV 的字节。
pub fn read_plain_wav_bytes(bytes: &[u8]) -> Result<(PcmFormat, PcmBuffer), WavError> {
    read_plain_wav_bytes_with_budget(bytes, &WavReadBudget::default())
}

/// 与 [`read_plain_wav_bytes`] 同，但调用方显式给读取预算（见 [`WavReadBudget`]）。
pub fn read_plain_wav_bytes_with_budget(
    bytes: &[u8],
    budget: &WavReadBudget,
) -> Result<(PcmFormat, PcmBuffer), WavError> {
    if let Some(result) = try_read_fast_wav_pcm(bytes, budget) {
        return result;
    }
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
        } else if id == b"data" {
            if data.is_some() {
                return Err(lenient_error(
                    "WAV contains multiple `data` chunks; use yeban-decode for multi-data concatenation",
                ));
            }
            data = Some((body, size));
        }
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
fn interleaved_f32_from_plain(buffer: PcmBuffer) -> Vec<f32> {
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
        PcmBuffer::Float32(values) => values,
    }
}

/// `hound` 读出的 `(格式, 缓冲)` 折成单声道 `f32`（与 [`read_plain_wav_mono_f32`]
fn mono_f32_from_plain(
    format: PcmFormat,
    buffer: PcmBuffer,
    display: &str,
) -> Result<(Vec<f32>, u32, String), WavError> {
    let channels = usize::from(format.channels.max(1));
    let samples: Vec<f32> = if channels == 1 {
        interleaved_f32_from_plain(buffer)
    } else {
        let scale = match buffer.depth() {
            BitDepth::Float32 => 1.0_f32,
            depth => 1.0_f32 / depth.scale(),
        };
        match buffer {
            PcmBuffer::Int16(values) => values
                .iter()
                .step_by(channels)
                .map(|value| f32::from(*value) * scale)
                .collect(),
            PcmBuffer::Int24(values) => values
                .iter()
                .step_by(channels)
                .map(|value| (*value as f32) * scale)
                .collect(),
            PcmBuffer::Float32(values) => values.iter().step_by(channels).copied().collect(),
        }
    };
    let describe = format!(
        "file({display} frames={} rate={})",
        samples.len(),
        format.sample_rate
    );
    Ok((samples, format.sample_rate, describe))
}

/// `hound` 读出的 `(格式, 缓冲)` 换成**保声道**交错 `f32`（[`read_plain_wav_f32`]
fn channels_f32_from_plain(
    format: PcmFormat,
    buffer: PcmBuffer,
    display: &str,
) -> Result<(Vec<f32>, u16, u32, String), WavError> {
    let channels = format.channels.max(1);
    let samples = interleaved_f32_from_plain(buffer);
    let describe = format!(
        "file({display} frames={} channels={} rate={})",
        samples.len() / usize::from(channels),
        channels,
        format.sample_rate
    );
    Ok((samples, channels, format.sample_rate, describe))
}

/// P3 流式：WAV 按需分页读取器（磁盘线程的 WAV 腿）。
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
    /// 当前文件句柄偏移（顺序流式读取时免重复 `seek` 系统调用）。
    file_pos: u64,
    /// 复用的窗口字节缓冲（磁盘线程侧分配，⛔ 不在音频回调里用）。
    scratch: Vec<u8>,
}

impl PagedWav {
    /// 打开一个 WAV 文件并定位 `data`（只读头、不解码、不拷贝样本）。
    pub fn open(path: &Path) -> Result<Self, String> {
        use std::io::Read as _;
        let mut file = std::fs::File::open(path)
            .map_err(|error| format!("{} ({})", path.display(), error.kind()))?;
        let len = file
            .metadata()
            .map_err(|error| format!("{}: 取长度失败 ({error})", path.display()))?
            .len();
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
            file_pos: head_len as u64,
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

    /// 读一窗口原始字节进复用缓冲：从 `start_frame` 起 `count` 帧。
    fn read_window(&mut self, start_frame: u64, count: usize) -> Option<()> {
        use std::io::{Read as _, Seek as _};
        let byte_count = count * self.block_align;
        if self.scratch.len() < byte_count {
            self.scratch.resize(byte_count, 0);
        }
        let byte_offset = self.data_start + start_frame * (self.block_align as u64);
        if self.file_pos != byte_offset {
            self.file.seek(std::io::SeekFrom::Start(byte_offset)).ok()?;
            self.file_pos = byte_offset;
        }
        match self.file.read_exact(&mut self.scratch[..byte_count]) {
            Ok(()) => {
                self.file_pos = byte_offset + byte_count as u64;
                Some(())
            }
            Err(_) => {
                self.file_pos = u64::MAX;
                None
            }
        }
    }

    /// 从 `start_frame` 起读单声道（第 0 声道）帧进 `out`，返回实读帧数。
    pub fn read_mono_frames(&mut self, start_frame: u64, out: &mut [f32]) -> usize {
        let total = self.frames();
        if start_frame >= total || out.is_empty() {
            return 0;
        }
        let count = (out.len() as u64).min(total - start_frame) as usize;
        if self.read_window(start_frame, count).is_none() {
            return 0;
        }
        let bytes = &self.scratch[..count * self.block_align];
        let dst = &mut out[..count];
        if self.is_float {
            for (frame_bytes, slot) in bytes.chunks_exact(self.block_align).zip(dst.iter_mut()) {
                *slot = f32::from_le_bytes([
                    frame_bytes[0],
                    frame_bytes[1],
                    frame_bytes[2],
                    frame_bytes[3],
                ]);
            }
        } else {
            match self.bits {
                16 => {
                    for (frame_bytes, slot) in
                        bytes.chunks_exact(self.block_align).zip(dst.iter_mut())
                    {
                        let value = i16::from_le_bytes([frame_bytes[0], frame_bytes[1]]);
                        *slot = f32::from(value) * (1.0_f32 / 32768.0);
                    }
                }
                24 => {
                    for (frame_bytes, slot) in
                        bytes.chunks_exact(self.block_align).zip(dst.iter_mut())
                    {
                        let value =
                            i32::from_le_bytes([0, frame_bytes[0], frame_bytes[1], frame_bytes[2]])
                                >> 8;
                        *slot = (value as f32) * (1.0_f32 / 8388608.0);
                    }
                }
                _ => unreachable!("open 已把整数位深收敛到 16/24，浮点只留 32 位直用分支"),
            }
        }
        count
    }

    /// 从 `start_frame` 起**保声道**读帧进 `out`（交错：同一帧的各声道相邻），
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
        let total_samples = count * self.channels;
        let bytes = &self.scratch[..count * self.block_align];
        let dst = &mut out[..total_samples];
        if self.is_float {
            for (raw, slot) in bytes.as_chunks::<4>().0.iter().zip(dst.iter_mut()) {
                *slot = f32::from_le_bytes(*raw);
            }
        } else {
            match self.bits {
                16 => {
                    for (raw, slot) in bytes.as_chunks::<2>().0.iter().zip(dst.iter_mut()) {
                        *slot = f32::from(i16::from_le_bytes(*raw)) * (1.0_f32 / 32768.0);
                    }
                }
                24 => {
                    for (raw, slot) in bytes.as_chunks::<3>().0.iter().zip(dst.iter_mut()) {
                        let value = i32::from_le_bytes([0, raw[0], raw[1], raw[2]]) >> 8;
                        *slot = (value as f32) * (1.0_f32 / 8388608.0);
                    }
                }
                _ => unreachable!("open 已把整数位深收敛到 16/24，浮点只留 32 位直用分支"),
            }
        }
        count
    }
}

/// WAV 里的 chunk 布局（fourcc + 负载长度, 按文件顺序）。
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
mod rf64_upgrade_tests {
    use super::*;
    use crate::rf64::{SENTINEL_U32, parse_container};

    /// 边界判据（T-FIX-2019512）：预估恰在阈值下走 RIFF，超阈值升级
    /// RF64 且 `ds64` 长度三元组正确；不真写 4 GiB，只测计划层。
    #[test]
    fn plain_wav_plan_upgrades_to_rf64_past_riff_limit() {
        // 立体声 24-bit 整数：fmt chunk 24 字节，无 fact，头共 44 字节。
        let format = PcmFormat::integer(2, 48_000, 24);
        let under_payload = u64::from(SENTINEL_U32) - 45;
        let under = plain_wav_container_plan(&format, under_payload, under_payload / 6);
        assert_eq!(under.kind, ContainerKind::Riff);
        assert!(!plan_upgrades_to_rf64(&under));

        let over_payload = u64::from(SENTINEL_U32) - 43;
        let over = plain_wav_container_plan(&format, over_payload, over_payload / 6);
        assert_eq!(over.kind, ContainerKind::Rf64);
        assert!(plan_upgrades_to_rf64(&over));
        assert_eq!(over.sizes.data_size, over_payload);
        assert_eq!(over.sizes.sample_count, over_payload / 6);
        assert_eq!(over.sizes.riff_size, 44 + 36 + over_payload - 8);
        let header = over.header_bytes();
        assert_eq!(header.len(), 80);
        assert_eq!(&header[0..4], b"RF64");
        assert_eq!(&header[4..8], &SENTINEL_U32.to_le_bytes());
        assert_eq!(&header[12..16], b"ds64");
        assert_eq!(&header[72..76], b"data");
        assert_eq!(&header[76..80], &SENTINEL_U32.to_le_bytes());
    }

    /// RF64 流式写出（奇数负载带补位）能被本 crate 读取器解析回来。
    #[test]
    fn rf64_streamed_write_round_trips_through_parser() {
        let dir = std::env::temp_dir().join(format!("yeban-rf64-upgrade-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let temp = dir.join("streamed.wav.tmp");
        let target = dir.join("streamed.wav");
        let format = PcmFormat::integer(1, 48_000, 24);
        let buffer = PcmBuffer::Int24(vec![0x010203, -0x040506, 7]);
        let plan = ContainerPlan::for_payload(
            ContainerKind::Rf64,
            format,
            buffer.byte_len() as u64,
            3,
            None,
        );
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .unwrap();
        write_rf64_temporary(file, &target, &temp, &plan, &buffer, None).unwrap();
        let bytes = std::fs::read(&temp).unwrap();
        assert_eq!(bytes.len(), 80 + 9 + 1);
        let parsed = parse_container(&bytes).unwrap();
        assert_eq!(parsed.kind, ContainerKind::Rf64);
        assert_eq!(parsed.sizes.data_size, 9);
        assert_eq!(parsed.sizes.sample_count, 3);
        assert_eq!(&bytes[parsed.data.clone()], &buffer.to_le_bytes()[..]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 取消令牌已置位时：响亮返回 Cancelled，替换目标不改旧文件、不残留临时文件。
    #[test]
    fn cancellable_write_honours_cancel_without_touching_target() {
        let dir = std::env::temp_dir().join(format!("yeban-wav-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("existing.wav");
        std::fs::write(&target, b"old-sentinel").unwrap();
        let format = PcmFormat::integer(2, 48_000, 16);
        let buffer = PcmBuffer::Int16(vec![1, -2, 3, -4, 5, -6, 7, -8]);
        let cancel = AtomicBool::new(true);
        let error = write_plain_wav_to_target_with_sha256_cancellable(
            WavWriteTarget::Replace(&target),
            &format,
            &buffer,
            Some(&cancel),
        )
        .unwrap_err();
        assert!(
            matches!(error, WavPublishError::Write(WavError::Cancelled)),
            "pre-cancel must report Cancelled: {error:?}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"old-sentinel");
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["existing.wav".to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 未超限仍写普通 RIFF，文件长度与现状一致。
    #[test]
    fn small_plain_wav_still_writes_riff() {
        let dir = std::env::temp_dir().join(format!("yeban-riff-small-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("small.wav");
        let format = PcmFormat::integer(2, 48_000, 16);
        let buffer = PcmBuffer::Int16(vec![1, -2, 3, -4]);
        write_plain_wav_to_target(WavWriteTarget::Replace(&target), &format, &buffer).unwrap();
        let bytes = std::fs::read(&target).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(bytes.len(), 44 + 8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
