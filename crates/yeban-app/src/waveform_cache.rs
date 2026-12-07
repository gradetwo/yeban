//! 音频片段**真实波形包络**的会话缓存（ADR-0076 B1 第二步）。
//!
//! ## 它补的是哪一格
//!
//! 第一步（`bridge::compute_waveform_peaks` ＋ `TimelineBlockData::waveform_peaks` ＋
//! `arrangement.slint` 的竖条绘制）只把**链路**接好：峰值数组空着，界面照旧画
//! 「波形待分析 · 示意」。本模块负责把那份数组填上真实数据。
//!
//! ## 三条设计约束
//!
//! 1. **字节从哪来**：峰值必须从**资产字节**算（`ClipContent::Audio.asset` 指向
//!    `assets/{sha256}`），而字节在会话的 CAS 池里。投影层是 `ViewState` 的纯函数、
//!    拿不到端口，因此**泵**（`host::pump_waveform_analysis`）在心跳里把
//!    「哈希 + 字节」成批递进来，投影层只按哈希查缓存。
//! 2. **不许阻塞界面**：解码在**后台线程**上做（一批一个线程，⛔ 不并发两批）；
//!    UI 线程只做「取结果 / 查表 / 降采样」这些内存操作。
//! 3. **算一次就够**：每份资产只解一次，结果按最高分辨率（[`ENVELOPE_BINS`] 个 bin 的
//!    `|sample|` 最大值）存住；界面要多少根竖条都从这份包络**降采样**
//!    （[`downsample`]）得出。内容寻址 ⇒ 同哈希必同字节 ⇒ 同哈希必同包络。
//!
//! ## 诚实降级（⛔ 不许画假波形）
//!
//! 池里没有这块字节 / 解码被 `yeban-decode` 拒绝（零帧、损坏、超预算 …）⇒
//! [`peaks`] 返回**空** `Vec`，界面保持「波形待分析 · 示意」。解码失败按哈希记进
//! `failed`，⛔ 不每帧重试炸 CPU（泵会跳过它）。
//!
//! ## 线程模型
//!
//! 状态是一份 `Mutex<Store>`（`OnceLock` 惰性初始化）：UI 线程读表、后台线程写表。
//! 锁里**没有** Slint 对象、没有 I/O、没有解码 ⇒ 临界区是纯内存操作，微秒级。
//! ⛔ 本模块不进入音频回调（`[ARCH-RT-001]` 的零分配红线与之无关：音频线程根本不调它）。
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::bridge::compute_waveform_peaks;

/// 包络的最高分辨率（bin 数）。
///
/// 一份资产只解码一次，结果按这个分辨率存住；界面要多少根竖条都从这份包络降采样。
/// 取 1024 是因为它比最宽的片段（`host` 的柱数上限 200）还细一档 —— 再高只是内存开销。
pub const ENVELOPE_BINS: usize = 1024;

/// 包络缓存的上限（条目数）。超了整表清空：包络是**可重算的派生量**，
/// ⛔ 不是工程内容，清掉只会让下一批重新分析一次。
const MAX_CACHED_ASSETS: usize = 512;

/// 磁盘缓存魔数 + 版本。版本/形状变化时必须递增版本，旧文件按“版本不符”响亮降级。
const DISK_MAGIC: &[u8; 8] = b"YEBWF001";
const DISK_VERSION: u16 = 1;
/// 头部：magic 8 + version 2 + bins 2 + frames 8 + payload_len 8。
const DISK_HEADER_BYTES: usize = 28;
const DISK_CHECKSUM_BYTES: usize = 8;
const DISK_FILE_SUFFIX: &str = "wfc";

/// 磁盘写失败只报一次，避免每个资产/每次心跳刷屏；会话缓存照旧工作。
static DISK_WRITE_WARNED: AtomicBool = AtomicBool::new(false);
/// 平台缓存目录无法确定时只报一次。
static DISK_DIR_WARNED: AtomicBool = AtomicBool::new(false);
/// 测试/诊断用目录覆盖（⛔ 不是产品开关）。
static CACHE_DIR_OVERRIDE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 一份已分析的资产包络：最高分辨率峰值 + 解码得到的**总帧数**。
///
/// 帧数是审计 102 F5 切段的比例尺：`source_start_samples` / 消费帧数按
/// `frame * ENVELOPE_BINS / frames` 映射到包络 bin。⛔ 没有它就只能画整段资产，
/// 切分右半段的波形会与播放区间不一致。
#[derive(Clone, Debug, PartialEq)]
struct Envelope {
    peaks: Vec<f32>,
    frames: u64,
}

/// 缓存与批次状态。
#[derive(Default)]
struct Store {
    /// 已算好的包络（按资产规范文本索引，内容寻址 ⇒ 同键必同值）。
    envelopes: BTreeMap<String, Arc<Envelope>>,
    /// 解码**被拒绝**的资产：⛔ 泵不再为它起批次。
    failed: BTreeSet<String>,
    /// 有批次在飞。
    inflight: bool,
    /// 上一批已结束、且**还没被泵消费**（消费一次就落回去，泵只在真变化时重投影）。
    finished: bool,
}

/// 全局状态（惰性初始化，⛔ 不用 static mut）。
fn store() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    let mutex = STORE.get_or_init(|| Mutex::new(Store::default()));
    // 后台线程 panic 只会让锁中毒；状态本身是可重算的派生量 ⇒ 继续用，⛔ 不把
    // 一次 panic 升级成「整个界面再也画不出波形」。
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 某个资产在 `bins` 个 bin 上的峰值（未分析 / 解不出来 ⇒ 空，界面保持「示意」）。
///
/// `bins` 由调用方按块的**像素宽度**给（`host::waveform_bins_for_width`），
/// 内部夹到 `[1, ENVELOPE_BINS]`：包络已是最高分辨率，再多要没有信息。
#[must_use]
pub fn peaks(asset: &str, bins: usize) -> Vec<f32> {
    if asset.is_empty() || bins == 0 {
        return Vec::new();
    }
    let envelope = store().envelopes.get(asset).cloned();
    match envelope {
        Some(envelope) => downsample(&envelope.peaks, bins.min(ENVELOPE_BINS)),
        None => Vec::new(),
    }
}

/// 资产在 `[start_frame, start_frame + frame_count)` 这一段的峰值。
///
/// 审计 102 F5：切分 / 裁剪后的音频摆放从素材内起点播放，波形必须取**同一段**包络，
/// ⛔ 不能把整段资产从第 0 帧压缩到片段宽度。区间按包络 bin 等比映射后再降采样。
/// `frame_count == 0` / 未分析 / 资产帧数不明 ⇒ 按 [`peaks`] 的整段口径显示（诚实降级）。
#[must_use]
pub fn peaks_for_span(asset: &str, bins: usize, start_frame: u64, frame_count: u64) -> Vec<f32> {
    if asset.is_empty() || bins == 0 {
        return Vec::new();
    }
    let Some(envelope) = store().envelopes.get(asset).cloned() else {
        return Vec::new();
    };
    if envelope.frames == 0 || envelope.peaks.is_empty() {
        return downsample(&envelope.peaks, bins);
    }
    // `frame_count == 0` = 无素材帧概念（MIDI/未知内容/换算失败）⇒ 整段诚实降级，
    // ⛔ 不能在这里得到一个空区间并把波形抹掉。
    if frame_count == 0 {
        return downsample(&envelope.peaks, bins.min(ENVELOPE_BINS));
    }
    let total_frames = envelope.frames;
    let total_bins = u64::try_from(envelope.peaks.len()).unwrap_or(u64::MAX);
    let start = start_frame.min(total_frames);
    let end = start_frame.saturating_add(frame_count).min(total_frames);
    if end <= start {
        return Vec::new();
    }
    let first = usize::try_from(start * total_bins / total_frames).unwrap_or(usize::MAX);
    let last = usize::try_from(
        (end * total_bins / total_frames)
            .max(start * total_bins / total_frames + 1)
            .min(total_bins),
    )
    .unwrap_or(usize::MAX);
    let hi = last.max(first + 1).min(envelope.peaks.len());
    downsample(&envelope.peaks[first.min(hi)..hi], bins.min(ENVELOPE_BINS))
}

/// 这个资产的包络是否已经在缓存里（泵据此跳过重复分析）。
#[must_use]
pub fn is_cached(asset: &str) -> bool {
    store().envelopes.contains_key(asset)
}

/// 这个资产是否已经被判定解不出来（泵据此跳过重试）。
#[must_use]
pub fn is_failed(asset: &str) -> bool {
    store().failed.contains(asset)
}

/// 当前没有批次在飞。
#[must_use]
pub fn is_idle() -> bool {
    !store().inflight
}

/// 取走「上一批刚结束」这条信号（⛔ 不清空缓存）：为 true ⇒ 调用方应重投影一次。
pub fn take_finished() -> bool {
    let mut store = store();
    if store.finished {
        store.finished = false;
        true
    } else {
        false
    }
}

/// 起一批后台分析（一批一个线程；⛔ 不并发两批，泵会先问 [`is_idle`]）。
///
/// 传进来的 `jobs` 是「资产哈希 + 字节」：字节由泵从会话 CAS 池里取
/// （`UndoPort::asset_bytes`），因此本模块⛔ 不读盘、⛔ 不认识路径。
///
/// 批次结束后 [`take_finished`] 变 true、[`is_idle`] 变回 true。
pub fn spawn_batch(jobs: Vec<(String, Vec<u8>)>) {
    if jobs.is_empty() {
        return;
    }
    {
        let mut store = store();
        store.inflight = true;
        store.finished = false;
    }
    let spawned = std::thread::Builder::new()
        .name("yeban-waveform".to_owned())
        .spawn(move || {
            for (asset, bytes) in jobs {
                match decode_envelope(&bytes) {
                    Some(envelope) => {
                        write_envelope_to_disk(&asset, &envelope);
                        insert_envelope(asset, envelope);
                    }
                    None => {
                        store().failed.insert(asset);
                    }
                }
            }
            let mut store = store();
            store.inflight = false;
            store.finished = true;
        });
    if spawned.is_err() {
        // 起不了线程（极端资源耗尽）⇒ 如实回到空闲：泵下一跳会再试，
        // 界面停在「示意」基准线上（⛔ 假装分析过）。
        let mut store = store();
        store.inflight = false;
        store.finished = false;
    }
}

fn insert_envelope(asset: String, envelope: Envelope) {
    let mut store = store();
    if store.envelopes.len() >= MAX_CACHED_ASSETS {
        store.envelopes.clear();
    }
    store.envelopes.insert(asset, Arc::new(envelope));
}

/// 打开工程时在磁盘上查这个资产；命中就装进**会话缓存**并返回 `true`。
///
/// 读盘/校验/版本失败都会在标准错误上留一条具体原因，然后返回 `false`
/// ⇒ 泵照常把该资产送后台重解码，绝不画假波形。损坏文件会被删除，避免每次心跳重读。
#[must_use]
pub fn load_from_disk(asset: &str) -> bool {
    if !is_cache_key(asset) {
        return false;
    }
    let Some(path) = disk_envelope_path(asset) else {
        return false;
    };
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(error) => {
            eprintln!(
                "[yeban-app] 波形磁盘缓存：读 {} 失败（{}）⇒ 降级后台重解码",
                path.display(),
                error
            );
            return false;
        }
    };
    match decode_disk_envelope(&bytes) {
        Ok(envelope) => {
            insert_envelope(asset.to_owned(), envelope);
            true
        }
        Err(reason) => {
            eprintln!(
                "[yeban-app] 波形磁盘缓存：{} 不可用（{}）⇒ 降级后台重解码",
                path.display(),
                reason
            );
            let _ = fs::remove_file(&path);
            false
        }
    }
}

/// 测试/诊断用目录覆盖。传 `None` 恢复平台默认目录。
///
/// ⚠ 只影响本进程后续读写；⛔ 不是产品开关。
pub fn set_cache_dir_override(path: Option<PathBuf>) {
    let mutex = CACHE_DIR_OVERRIDE.get_or_init(|| Mutex::new(None));
    let mut guard = match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *guard = path;
}

fn cache_dir() -> Option<PathBuf> {
    if let Some(mutex) = CACHE_DIR_OVERRIDE.get()
        && let Ok(guard) = mutex.lock()
        && let Some(path) = guard.as_ref()
    {
        return Some(path.clone());
    }
    if let Some(path) = std::env::var_os("YEBAN_WAVEFORM_CACHE_DIR")
        && !path.is_empty()
    {
        return Some(PathBuf::from(path));
    }
    let base = platform_cache_dir();
    match base {
        Some(base) => Some(base.join("yeban/waveforms")),
        None => {
            if !DISK_DIR_WARNED.swap(true, Ordering::Relaxed) {
                eprintln!(
                    "[yeban-app] 波形磁盘缓存：无法确定平台缓存目录 ⇒ 退回会话缓存（不阻塞打开工程）"
                );
            }
            None
        }
    }
}

fn platform_cache_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Caches"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg));
        }
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache"))
    }
}

fn is_cache_key(asset: &str) -> bool {
    asset.len() == 64 && asset.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn disk_envelope_path(asset: &str) -> Option<PathBuf> {
    cache_dir().map(|dir| dir.join(format!("{asset}.{DISK_FILE_SUFFIX}")))
}

fn write_envelope_to_disk(asset: &str, envelope: &Envelope) {
    if !is_cache_key(asset) {
        return;
    }
    let Some(path) = disk_envelope_path(asset) else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if let Err(error) = fs::create_dir_all(parent) {
        warn_write_once(parent, &error);
        return;
    }
    let bytes = encode_disk_envelope(envelope);
    let tmp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&tmp, &bytes) {
        let _ = fs::remove_file(&tmp);
        warn_write_once(&tmp, &error);
        return;
    }
    // Windows 的 rename 不覆盖已存在目标；先删旧文件再换名。损坏/旧版本文件本来就要重写。
    let _ = fs::remove_file(&path);
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        warn_write_once(&path, &error);
    }
}

fn warn_write_once(path: &Path, error: &std::io::Error) {
    if !DISK_WRITE_WARNED.swap(true, Ordering::Relaxed) {
        eprintln!(
            "[yeban-app] 波形磁盘缓存：写 {} 失败（{}）⇒ 本次退回会话缓存（不阻塞打开工程）",
            path.display(),
            error
        );
    }
}

fn encode_disk_envelope(envelope: &Envelope) -> Vec<u8> {
    let bins = u16::try_from(envelope.peaks.len()).unwrap_or(u16::MAX);
    let payload_len = u64::try_from(envelope.peaks.len() * 4).unwrap_or(u64::MAX);
    let mut out =
        Vec::with_capacity(DISK_HEADER_BYTES + envelope.peaks.len() * 4 + DISK_CHECKSUM_BYTES);
    out.extend_from_slice(DISK_MAGIC);
    out.extend_from_slice(&DISK_VERSION.to_le_bytes());
    out.extend_from_slice(&bins.to_le_bytes());
    out.extend_from_slice(&envelope.frames.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    for peak in &envelope.peaks {
        out.extend_from_slice(&peak.to_le_bytes());
    }
    let checksum = fnv1a64(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

fn decode_disk_envelope(bytes: &[u8]) -> Result<Envelope, String> {
    if bytes.len() < DISK_HEADER_BYTES + DISK_CHECKSUM_BYTES {
        return Err(format!("长度 {} 小于最小头部", bytes.len()));
    }
    if &bytes[0..8] != DISK_MAGIC {
        return Err("魔数不符".to_owned());
    }
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != DISK_VERSION {
        return Err(format!("版本 {version} 不是 {DISK_VERSION}"));
    }
    let bins = u16::from_le_bytes([bytes[10], bytes[11]]);
    if usize::from(bins) != ENVELOPE_BINS {
        return Err(format!("包络宽度 {bins} 不是 {ENVELOPE_BINS}"));
    }
    let frames = u64::from_le_bytes([
        bytes[12], bytes[13], bytes[14], bytes[15], bytes[16], bytes[17], bytes[18], bytes[19],
    ]);
    if frames == 0 {
        return Err("帧数为 0".to_owned());
    }
    let payload_len = u64::from_le_bytes([
        bytes[20], bytes[21], bytes[22], bytes[23], bytes[24], bytes[25], bytes[26], bytes[27],
    ]);
    let payload_len = usize::try_from(payload_len).map_err(|_| "payload 长度溢出".to_owned())?;
    let expected = DISK_HEADER_BYTES
        .checked_add(payload_len)
        .and_then(|value| value.checked_add(DISK_CHECKSUM_BYTES))
        .ok_or_else(|| "文件长度溢出".to_owned())?;
    if expected != bytes.len() {
        return Err(format!("长度 {} 与头部声明 {expected} 不符", bytes.len()));
    }
    if payload_len != ENVELOPE_BINS * 4 {
        return Err(format!(
            "payload 长度 {payload_len} 不是 {}",
            ENVELOPE_BINS * 4
        ));
    }
    let stored = u64::from_le_bytes([
        bytes[bytes.len() - 8],
        bytes[bytes.len() - 7],
        bytes[bytes.len() - 6],
        bytes[bytes.len() - 5],
        bytes[bytes.len() - 4],
        bytes[bytes.len() - 3],
        bytes[bytes.len() - 2],
        bytes[bytes.len() - 1],
    ]);
    if fnv1a64(&bytes[..bytes.len() - 8]) != stored {
        return Err("校验和不符".to_owned());
    }
    let mut peaks = Vec::with_capacity(ENVELOPE_BINS);
    let (chunks, _) = bytes[DISK_HEADER_BYTES..bytes.len() - 8].as_chunks::<4>();
    for chunk in chunks {
        let peak = f32::from_le_bytes(*chunk);
        if !peak.is_finite() || !(0.0..=1.0).contains(&peak) {
            return Err(format!("峰值 {peak} 不在 0..=1"));
        }
        peaks.push(peak);
    }
    Ok(Envelope { peaks, frames })
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 清空缓存与失败表（判据用；打开新工程时也可用 —— 包络是可重算的派生量）。
pub fn clear() {
    let mut store = store();
    store.envelopes.clear();
    store.failed.clear();
    store.inflight = false;
    store.finished = false;
}

/// 资产字节 ⇒ 最高分辨率包络（解码失败 / 空素材 ⇒ None）。
///
/// 多声道交错 PCM 先按**帧**取各声道 `|s|` 的最大值（降成单声道包络），再交给
/// [`compute_waveform_peaks`]：这样立体声素材的左右差异不会互相抵消，画出来的是
/// 「这一刻有多响」而不是「这一声道有多响」。
fn decode_envelope(bytes: &[u8]) -> Option<Envelope> {
    let decoded =
        yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default()).ok()?;
    let channels = usize::from(decoded.channels()).max(1);
    let mono = fold_channels(decoded.samples(), channels);
    let frames = u64::try_from(mono.len()).unwrap_or(0);
    let peaks = compute_waveform_peaks(&mono, ENVELOPE_BINS);
    if peaks.is_empty() {
        None
    } else {
        Some(Envelope { peaks, frames })
    }
}

/// 交错 PCM ⇒ 每帧一个 `|s|` 最大值（单声道包络）。
fn fold_channels(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return samples.to_vec();
    }
    samples
        .chunks_exact(channels)
        .map(|frame| {
            frame
                .iter()
                .fold(0.0_f32, |acc, sample| acc.max(sample.abs()))
        })
        .collect()
}

/// 把最高分辨率包络**降采样**到 `bins` 根竖条（每根取源区间的最大值）。
///
/// `bins >= envelope.len()` 时原样返回：⛔ 不插值 —— 插值会造出素材里不存在的峰，
/// 而「缩小时间轴不该让峰值凭空长高」正是判据要钉的性质。
fn downsample(envelope: &[f32], bins: usize) -> Vec<f32> {
    if envelope.is_empty() || bins == 0 {
        return Vec::new();
    }
    if bins >= envelope.len() {
        return envelope.to_vec();
    }
    let mut out = Vec::with_capacity(bins);
    for index in 0..bins {
        let start = index * envelope.len() / bins;
        let end = ((index + 1) * envelope.len() / bins)
            .max(start + 1)
            .min(envelope.len());
        let peak = envelope[start..end]
            .iter()
            .fold(0.0_f32, |acc, value| acc.max(*value));
        out.push(peak.clamp(0.0, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    use super::{
        Envelope, clear, decode_disk_envelope, disk_envelope_path, downsample,
        encode_disk_envelope, fold_channels, is_cached, is_failed, is_idle, load_from_disk, peaks,
        peaks_for_span, set_cache_dir_override, spawn_batch, take_finished,
    };

    /// 判据之间共享同一份全局状态 ⇒ 串行执行（⛔ 不靠"应该不会撞"）。
    fn unit_disk_dir() -> PathBuf {
        static DISK: OnceLock<PathBuf> = OnceLock::new();
        DISK.get_or_init(|| {
            let path = std::env::temp_dir()
                .join(format!("yeban-waveform-unit-tests-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&path);
            path
        })
        .clone()
    }

    fn serial() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        set_cache_dir_override(Some(unit_disk_dir()));
        match LOCK.get_or_init(|| Mutex::new(())).lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    struct RestoreDiskDir(PathBuf);

    impl Drop for RestoreDiskDir {
        fn drop(&mut self) {
            set_cache_dir_override(Some(self.0.clone()));
        }
    }

    /// 最小的合法 PCM16 单声道 WAV（44 字节头 + 样本）。
    fn wav_pcm16_mono(samples: &[i16]) -> Vec<u8> {
        let channels: u16 = 1;
        let rate: u32 = 44_100;
        let bits: u16 = 16;
        let block_align = channels * (bits / 8);
        let data_len = u32::try_from(samples.len() * 2).expect("夹具不会超 u32");
        let byte_rate = rate * u32::from(block_align);
        let mut out = Vec::with_capacity(44 + samples.len() * 2);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    /// 等一批分析结束（最多 5 s）；超时返回 false ⇒ 判据报「没跑完」而不是「没分析」。
    fn wait_finished() -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if take_finished() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn fold_channels_takes_peak_across_channels() {
        // L/R 反相：单声道化必须留下**幅度**，⛔ 不是相加抵消成 0。
        let interleaved = [0.5_f32, -0.5, 0.25, 0.0, -0.75, 0.1];
        assert_eq!(fold_channels(&interleaved, 2), vec![0.5, 0.25, 0.75]);
    }

    #[test]
    fn fold_channels_is_identity_for_mono() {
        let mono = [0.1_f32, -0.9, 0.3];
        assert_eq!(fold_channels(&mono, 1), mono.to_vec());
    }

    #[test]
    fn fold_channels_ignores_a_ragged_tail() {
        // 交错样本数不是声道数的整数倍（损坏 / 截断素材）⇒ 尾部残余不参与
        // （chunks_exact），⛔ 不 panic。
        let interleaved = [0.2_f32, -0.4, 0.7];
        assert_eq!(fold_channels(&interleaved, 2), vec![0.4]);
    }

    #[test]
    fn downsample_keeps_the_loudest_source_bin() {
        let envelope = vec![0.0_f32, 0.25, 0.0, 0.0, 0.9, 0.0, 0.0, 0.1];
        // 8 → 2：前半（0..4）峰值 0.25，后半（4..8）峰值 0.9。
        assert_eq!(downsample(&envelope, 2), vec![0.25, 0.9]);
        // 要的比源还多 ⇒ 原样返回（⛔ 插值造峰）。
        assert_eq!(downsample(&envelope, 32), envelope);
    }

    #[test]
    fn spawn_batch_analyzes_bytes_and_reports_when_done() {
        let _guard = serial();
        clear();
        // 前 32 个样本满幅、后 32 个静音：包络必然是「前响后静」。
        let mut samples = vec![30_000_i16; 32];
        samples.extend(std::iter::repeat_n(0_i16, 32));
        let wav = wav_pcm16_mono(&samples);
        let hash = "a".repeat(64);
        spawn_batch(vec![(hash.clone(), wav)]);
        assert!(!is_idle(), "刚起的批次必须报「在飞」");
        assert!(wait_finished(), "批次 5 s 内必须结束");
        assert!(is_cached(&hash), "解成功必须进缓存");
        let bins = peaks(&hash, 4);
        assert_eq!(bins.len(), 4, "要几根给几根");
        assert!(bins[0] > 0.8, "前半段该是满幅：{bins:?}");
        assert_eq!(bins[3], 0.0, "后半段是静音：{bins:?}");
        clear();
    }

    #[test]
    fn undecodable_bytes_are_marked_failed_not_retried() {
        let _guard = serial();
        clear();
        let hash = "b".repeat(64);
        spawn_batch(vec![(hash.clone(), b"not a wav at all".to_vec())]);
        assert!(wait_finished(), "批次 5 s 内必须结束（失败也要结束）");
        assert!(is_failed(&hash), "解不出来必须记账");
        assert!(!is_cached(&hash));
        assert!(peaks(&hash, 8).is_empty(), "⛔ 不许画假波形");
        clear();
    }

    #[test]
    fn unknown_asset_yields_no_peaks() {
        let _guard = serial();
        clear();
        let hash = "c".repeat(64);
        assert!(peaks(&hash, 8).is_empty());
        assert!(!is_cached(&hash));
        assert!(!is_failed(&hash));
    }

    /// 审计 102 F5 红对照：同一份资产，整段 `peaks` 与按素材内起点切段的
    /// `peaks_for_span` 必须不同；旧路径（只按 hash）画的是整段资产，切分右半段
    /// 显示与播放不一致。这里用「前半响、后半静」的 WAV 钉住两者差异。
    #[test]
    fn peaks_for_span_follows_source_start_samples() {
        let _guard = serial();
        clear();
        let mut samples = vec![30_000_i16; 64];
        samples.extend(std::iter::repeat_n(0_i16, 64));
        let hash = "d".repeat(64);
        spawn_batch(vec![(hash.clone(), wav_pcm16_mono(&samples))]);
        assert!(wait_finished(), "批次 5 s 内必须结束");

        let whole = peaks(&hash, 4);
        let right_span = peaks_for_span(&hash, 4, 64, 64);
        assert!(
            whole[0] > 0.8 && whole[3] == 0.0,
            "整段包络：前响后静 {whole:?}"
        );
        assert_eq!(right_span.len(), 4, "右半段包络必须有 4 桶");
        assert!(
            right_span.iter().all(|&v| v == 0.0),
            "右半段从素材第 64 帧开始 ⇒ 全静，旧路径会错误地画成前响后静 {right_span:?}"
        );
        assert_ne!(whole, right_span, "红对照：旧路径与新路径必须不同");

        let left_span = peaks_for_span(&hash, 4, 0, 64);
        assert!(left_span[0] > 0.8, "左半段仍应响：{left_span:?}");
        assert!(
            !peaks_for_span(&hash, 4, 0, 0).is_empty(),
            "frame_count=0 走整段诚实降级，不得返回空"
        );
        clear();
    }

    fn envelope_with_peak(peak: f32) -> Envelope {
        let mut peaks = vec![0.0; super::ENVELOPE_BINS];
        peaks[0] = peak;
        Envelope { peaks, frames: 123 }
    }

    #[test]
    fn disk_envelope_codec_round_trips_version_length_and_checksum() {
        let _guard = serial();
        let envelope = envelope_with_peak(0.75);
        let bytes = encode_disk_envelope(&envelope);
        assert_eq!(decode_disk_envelope(&bytes).expect("回读"), envelope);

        let mut wrong_version = bytes.clone();
        wrong_version[8..10].copy_from_slice(&2u16.to_le_bytes());
        assert!(
            decode_disk_envelope(&wrong_version)
                .expect_err("版本不符必须拒绝")
                .contains("版本")
        );

        let mut wrong_length = bytes;
        wrong_length.pop();
        assert!(
            decode_disk_envelope(&wrong_length)
                .expect_err("长度不符必须拒绝")
                .contains("长度")
        );
    }

    #[test]
    fn corrupt_disk_file_is_loudly_dropped_and_redecoded() {
        let _guard = serial();
        clear();
        let hash = "e".repeat(64);
        let path = disk_envelope_path(&hash).expect("测试目录已覆盖");
        std::fs::create_dir_all(path.parent().expect("父目录")).expect("建目录");
        let mut bytes = encode_disk_envelope(&envelope_with_peak(0.9));
        let last = bytes.len() - 9;
        bytes[last] ^= 0x40;
        std::fs::write(&path, bytes).expect("写坏文件");
        assert!(!load_from_disk(&hash), "校验失败必须返回 false");
        assert!(!is_cached(&hash));
        assert!(!path.exists(), "坏文件必须删除，避免每次心跳重读");

        let mut samples = vec![30_000_i16; 32];
        samples.extend(std::iter::repeat_n(0_i16, 32));
        spawn_batch(vec![(hash.clone(), wav_pcm16_mono(&samples))]);
        assert!(wait_finished(), "降级重解码必须完成");
        assert!(is_cached(&hash));
        assert!(peaks(&hash, 4)[0] > 0.8);
        assert!(path.exists(), "重解码后必须写回磁盘");
        clear();
    }

    #[test]
    fn unwritable_cache_dir_degrades_to_session_cache() {
        let _guard = serial();
        let default_dir = unit_disk_dir();
        let _restore = RestoreDiskDir(default_dir.clone());
        clear();
        let blocker = default_dir.join("not-a-directory");
        std::fs::write(&blocker, b"x").expect("占位文件");
        set_cache_dir_override(Some(blocker.clone()));

        let hash = "1".repeat(64);
        spawn_batch(vec![(hash.clone(), wav_pcm16_mono(&[20_000_i16; 64]))]);
        assert!(wait_finished(), "目录不可写也必须完成解码");
        assert!(is_cached(&hash), "目录不可写必须退回会话缓存");
        assert!(peaks(&hash, 4)[0] > 0.0);
        let _ = std::fs::remove_file(&blocker);
        clear();
    }

    #[test]
    fn disk_hit_fills_the_session_cache_without_decoding() {
        let _guard = serial();
        clear();
        let hash = "f".repeat(64);
        let path = disk_envelope_path(&hash).expect("测试目录已覆盖");
        std::fs::create_dir_all(path.parent().expect("父目录")).expect("建目录");
        std::fs::write(&path, encode_disk_envelope(&envelope_with_peak(0.6))).expect("写缓存");
        assert!(load_from_disk(&hash), "合法磁盘缓存必须命中");
        assert!(is_cached(&hash));
        assert_eq!(peaks(&hash, 4)[0], 0.6, "命中后直接使用磁盘峰值");
        clear();
    }
}
