//! 音频片段**真实波形包络**的会话缓存（ADR-0076 B1 第二步）。
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// 峰值金字塔**最细一层**的桶大小（帧）。
pub const BASE_BUCKET_FRAMES: usize = 256;

/// 最细一层的桶数上限（内存闸）。超过 ⇒ 按 `ceil(frames / MAX_BASE_BINS)` 放大桶，
const MAX_BASE_BINS: usize = 131_072;

/// 最细一层的桶宽下限（帧）。短素材不放宽到 1 帧/桶：16 帧（48 kHz 0.33 ms）
const MIN_BASE_BUCKET_FRAMES: usize = 16;

/// 峰值模型的**节点上限**（每段片段最多投这么多根柱）。
pub const MAX_PEAK_NODES: usize = 200;

/// 历史常量（T-FIX-1439 / 102 的单层包络口径）。保留名字只为既有引用可编译；
pub const ENVELOPE_BINS: usize = 1024;

/// 包络缓存的上限（条目数）。超了整表清空：包络是**可重算的派生量**，
const MAX_CACHED_ASSETS: usize = 512;

/// 磁盘缓存魔数 + 版本。版本/形状变化时必须递增版本，旧文件按“版本不符”响亮降级。
const DISK_MAGIC: &[u8; 8] = b"YEBWF001";
const DISK_VERSION: u16 = 2;
/// 头部：magic 8 + version 2 + levels 2 + frames 8 + payload_len 8。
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
/// 缓存内容修订号：包络入库 / 清空 / 失效时递增，UI 峰值模型缓存以此作键。
static REVISION: AtomicU64 = AtomicU64::new(0);

/// 峰值金字塔的一层：每桶一个 **min** 与一个 **max**（`|sample|` 之前的带符号极值）。
#[derive(Clone, Debug, PartialEq)]
struct Level {
    bucket: usize,
    mins: Vec<f32>,
    maxs: Vec<f32>,
}

/// 一份已分析的资产：多分辨率 min/max 金字塔 + 解码得到的**总帧数**。
#[derive(Clone, Debug, PartialEq)]
struct Envelope {
    levels: Vec<Level>,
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
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 某个资产在 `bins` 个节点上的峰值（未分析 / 解不出来 ⇒ 空，界面保持「示意」）。
#[must_use]
pub fn peaks(asset: &str, bins: usize) -> Vec<f32> {
    if asset.is_empty() || bins == 0 {
        return Vec::new();
    }
    let envelope = store().envelopes.get(asset).cloned();
    match envelope {
        Some(envelope) => {
            let frames = envelope.frames;
            project_span(&envelope, bins, 0, frames)
        }
        None => Vec::new(),
    }
}

/// 资产在 `[start_frame, start_frame + frame_count)` 这一段的峰值（**可见窗模型**）。
#[must_use]
pub fn peaks_for_span(asset: &str, bins: usize, start_frame: u64, frame_count: u64) -> Vec<f32> {
    if asset.is_empty() || bins == 0 {
        return Vec::new();
    }
    let envelope = some_or_return!(store().envelopes.get(asset).cloned(), Vec::new());
    if envelope.frames == 0 || envelope.levels.is_empty() {
        return Vec::new();
    }
    if frame_count == 0 {
        let frames = envelope.frames;
        return project_span(&envelope, bins, 0, frames);
    }
    let total_frames = envelope.frames;
    let start = start_frame.min(total_frames);
    let end = start_frame.saturating_add(frame_count).min(total_frames);
    if end <= start {
        return Vec::new();
    }
    project_span(&envelope, bins, start, end)
}

/// 音频片段在弹性拉伸 / 反转后的可见窗峰值（ISS-MY7ONQ4P-4E1EB5）。
///
/// 与引擎同一时间轴口径：`start_frame` 是源素材起点，`frame_count` 是编排区
/// 可见宽度对应的输出帧数；`stretch_ratio` 拉长后的可见段只消费前
/// `frame_count / stretch_ratio` 源帧，`reverse` 反转该源切片。改动
/// stretch/反转会即时改变受影响片段的峰值；`pitch_shift_cents` 不改变幅度包络
/// 时间轴，但调用方模型缓存键仍包含它。
#[must_use]
pub fn peaks_for_clip(
    asset: &str,
    bins: usize,
    start_frame: u64,
    frame_count: u64,
    stretch_ratio: f32,
    _pitch_shift_cents: f32,
    reverse: bool,
) -> Vec<f32> {
    if asset.is_empty() || bins == 0 {
        return Vec::new();
    }
    let envelope = some_or_return!(store().envelopes.get(asset).cloned(), Vec::new());
    if envelope.frames == 0 || envelope.levels.is_empty() {
        return Vec::new();
    }
    if stretch_ratio == 1.0 && !reverse {
        return if frame_count == 0 {
            let frames = envelope.frames;
            project_span(&envelope, bins, 0, frames)
        } else {
            let total_frames = envelope.frames;
            let start = start_frame.min(total_frames);
            let end = start_frame.saturating_add(frame_count).min(total_frames);
            if end <= start {
                return Vec::new();
            }
            project_span(&envelope, bins, start, end)
        };
    }
    project_transformed_span(
        &envelope,
        bins,
        start_frame,
        frame_count,
        stretch_ratio,
        reverse,
    )
}

/// 资产在 `[start_frame, start_frame + frame_count)` 这一段的峰值幅度。
///
/// 与波形绘制同源（[`peaks_for_span`]）：裁切片段只看**摆放窗口内**的峰值，
/// 窗口外更响的瞬态不参与。未分析 / 区间为空 ⇒ `None`。
/// `frame_count == 0` 沿用 [`peaks_for_span`] 口径 = 整条资产。
#[must_use]
pub fn span_peak(asset: &str, start_frame: u64, frame_count: u64) -> Option<f32> {
    let peaks = peaks_for_span(asset, usize::MAX, start_frame, frame_count);
    if peaks.is_empty() {
        return None;
    }
    Some(peaks.iter().copied().fold(0.0_f32, f32::max))
}

/// 可见窗投影：把 `[start, end)` 帧投影成 `bins` 个节点（每节点一个幅度）。
fn project_span(envelope: &Envelope, bins: usize, start: u64, end: u64) -> Vec<f32> {
    let bins = bins.clamp(1, MAX_PEAK_NODES);
    if end <= start || envelope.levels.is_empty() {
        return Vec::new();
    }
    let span = end - start;
    #[allow(clippy::cast_precision_loss)]
    let frames_per_node = span as f64 / bins as f64;
    project_bins(envelope, bins, frames_per_node, |index| {
        let from = start + span * index as u64 / bins as u64;
        let to = (start + span * (index as u64 + 1) / bins as u64).max(from + 1);
        (from, to)
    })
}

/// 逐节点把源帧区间压成峰值（常规与弹性拉伸共用同一份金字塔求和）。
fn project_bins(
    envelope: &Envelope,
    bins: usize,
    frames_per_node: f64,
    mut node_range: impl FnMut(usize) -> (u64, u64),
) -> Vec<f32> {
    let level = &envelope.levels[envelope.level_index_for(frames_per_node)];
    let bucket = level.bucket as u64;
    let mut out = Vec::with_capacity(bins);
    for index in 0..bins {
        let (from, to) = node_range(index);
        if to <= from || from >= envelope.frames {
            out.push(0.0);
            continue;
        }
        let to = to.min(envelope.frames);
        let first = usize::try_from(from / bucket).unwrap_or(usize::MAX);
        let last = usize::try_from((to - 1) / bucket).unwrap_or(usize::MAX);
        let lo = first.min(level.mins.len().saturating_sub(1));
        let hi = (last + 1).min(level.mins.len());
        let mut min = 0.0_f32;
        let mut max = 0.0_f32;
        if lo < hi {
            min = level.mins[lo];
            max = level.maxs[lo];
            for i in lo + 1..hi {
                min = min.min(level.mins[i]);
                max = max.max(level.maxs[i]);
            }
        }
        out.push(min.abs().max(max.abs()).clamp(0.0, 1.0));
    }
    out
}

/// 把 `stretch`/`reverse` 后的可见窗映射回源素材帧区间再压峰值。
///
/// 与引擎同口径：摆放时长 `frame_count` 是编排区可见宽度对应的输出帧数；
/// 引擎把 `[raw_start, raw_start + raw_len)` 按 `stretch_ratio` 拉长为
/// `scale(frame_count, stretch_ratio)` 帧（因此可见宽度内只消费前
/// `frame_count / stretch_ratio` 的源帧，拉伸越大波形越「压缩」、所见不同）。
/// `reverse` 反转的是这段源切片（不是整条素材），故按切片尾端镜像。
fn project_transformed_span(
    envelope: &Envelope,
    bins: usize,
    start_frame: u64,
    frame_count: u64,
    stretch_ratio: f32,
    reverse: bool,
) -> Vec<f32> {
    let bins = bins.clamp(1, MAX_PEAK_NODES);
    if envelope.levels.is_empty() {
        return Vec::new();
    }
    let ratio = if stretch_ratio.is_finite() && stretch_ratio > 0.0 {
        f64::from(stretch_ratio)
    } else {
        1.0
    };
    let total_frames = envelope.frames;
    let raw_start = start_frame.min(total_frames);
    let base_frames = if frame_count == 0 {
        total_frames.saturating_sub(raw_start)
    } else {
        frame_count
    };
    if base_frames == 0 || total_frames == 0 {
        return Vec::new();
    }
    let out_total = u64::try_from(crate::audio_clip::scale_clip_frames(
        i64::try_from(base_frames).unwrap_or(i64::MAX),
        stretch_ratio,
    ))
    .unwrap_or(u64::MAX)
    .max(1);
    let raw_len = if stretch_ratio == 1.0 {
        out_total
    } else {
        let needed = (out_total as f64 / ratio).ceil();
        if !needed.is_finite() || needed <= 0.0 {
            1
        } else if needed >= (total_frames - raw_start) as f64 {
            total_frames - raw_start
        } else {
            needed as u64
        }
    }
    .max(1)
    .min(total_frames.saturating_sub(raw_start).max(1));
    let visible_out = base_frames.min(out_total).max(1);
    #[allow(clippy::cast_precision_loss)]
    let frames_per_node = (visible_out as f64 / bins as f64 / ratio).max(1.0);
    project_bins(envelope, bins, frames_per_node, |index| {
        let from = visible_out * index as u64 / bins as u64;
        let to = (visible_out * (index as u64 + 1) / bins as u64).max(from + 1);
        let offset_from = ((from as f64) / ratio).floor().max(0.0) as u64;
        let offset_to = (((to as f64) / ratio).ceil().max(0.0) as u64)
            .max(offset_from + 1)
            .min(raw_len);
        let offset_from = offset_from.min(raw_len.saturating_sub(1));
        if reverse {
            let mirrored_from = raw_start.saturating_add(raw_len.saturating_sub(offset_to));
            let mirrored_to = raw_start
                .saturating_add(raw_len.saturating_sub(offset_from))
                .max(mirrored_from + 1)
                .min(total_frames);
            (mirrored_from, mirrored_to)
        } else {
            (
                raw_start.saturating_add(offset_from).min(total_frames),
                raw_start.saturating_add(offset_to).min(total_frames),
            )
        }
    })
}

impl Envelope {
    /// 选层：取桶宽 `<= frames_per_node` 的**最细**一层（`levels[0]` 最细）。
    fn level_index_for(&self, frames_per_node: f64) -> usize {
        let base = self.levels[0].bucket as f64;
        if !frames_per_node.is_finite() || frames_per_node <= base {
            return 0;
        }
        let mut index = 0usize;
        while index + 1 < self.levels.len()
            && (self.levels[index + 1].bucket as f64) <= frames_per_node
        {
            index += 1;
        }
        index
    }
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
pub fn spawn_batch(jobs: Vec<(String, Vec<u8>)>) {
    let shared = jobs
        .into_iter()
        .map(|(asset, bytes)| (asset, std::sync::Arc::new(bytes)))
        .collect();
    spawn_batch_shared(shared);
}

/// 零拷贝共享版后台波形分析批次：UI 线程仅传 `Arc<Vec<u8>>` 指针，避免拷贝数十 MB 音频素材。
pub fn spawn_batch_shared(jobs: Vec<(String, std::sync::Arc<Vec<u8>>)>) {
    if jobs.is_empty() {
        return;
    }
    {
        let mut store = store();
        store.inflight = true;
        store.finished = false;
    }
    let mut seen_assets = BTreeSet::new();
    let jobs: Vec<(String, std::sync::Arc<Vec<u8>>)> = jobs
        .into_iter()
        .filter(|(asset, _)| seen_assets.insert(asset.clone()))
        .collect();
    let spawned = std::thread::Builder::new()
        .name("yeban-waveform".to_owned())
        .spawn(move || {
            let workers = if jobs.len() <= 1 {
                1
            } else {
                std::thread::available_parallelism()
                    .map(usize::from)
                    .unwrap_or(1)
                    .min(4)
                    .min(jobs.len())
            };
            if workers <= 1 {
                for (asset, bytes) in jobs {
                    process_waveform_job(asset, &bytes);
                }
            } else {
                let next = AtomicUsize::new(0);
                let jobs_ref = &jobs;
                std::thread::scope(|scope| {
                    for _ in 1..workers {
                        scope.spawn(|| {
                            loop {
                                let idx = next.fetch_add(1, Ordering::Relaxed);
                                if idx >= jobs_ref.len() {
                                    break;
                                }
                                let (ref asset, ref bytes) = jobs_ref[idx];
                                process_waveform_job(asset.clone(), bytes);
                            }
                        });
                    }
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= jobs_ref.len() {
                            break;
                        }
                        let (ref asset, ref bytes) = jobs_ref[idx];
                        process_waveform_job(asset.clone(), bytes);
                    }
                });
            }
            let mut store = store();
            store.inflight = false;
            store.finished = true;
        });
    if spawned.is_err() {
        let mut store = store();
        store.inflight = false;
        store.finished = false;
    }
}

fn process_waveform_job(asset: String, bytes: &[u8]) {
    if load_from_disk(&asset) {
        return;
    }
    match decode_envelope(bytes) {
        Some(envelope) => {
            write_envelope_to_disk(&asset, &envelope);
            insert_envelope(asset, envelope);
        }
        None => {
            store().failed.insert(asset);
        }
    }
}

fn insert_envelope(asset: String, envelope: Envelope) {
    let mut store = store();
    if store.envelopes.len() >= MAX_CACHED_ASSETS {
        store.envelopes.clear();
    }
    store.envelopes.insert(asset, Arc::new(envelope));
    drop(store);
    REVISION.fetch_add(1, Ordering::Release);
}

/// 打开工程时在磁盘上查这个资产；命中就装进**会话缓存**并返回 `true`。
#[must_use]
pub fn load_from_disk(asset: &str) -> bool {
    if !is_cache_key(asset) {
        return false;
    }
    let path = some_or_return!(disk_envelope_path(asset), false);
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
    let path = some_or_return!(disk_envelope_path(asset));
    let parent = some_or_return!(path.parent());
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
    let mut payload_len: u64 = 0;
    for level in &envelope.levels {
        payload_len = payload_len.saturating_add(
            8 + u64::try_from(level.mins.len())
                .unwrap_or(0)
                .saturating_mul(8),
        );
    }
    let capacity = DISK_HEADER_BYTES
        .saturating_add(
            usize::try_from(payload_len)
                .unwrap_or(0)
                .min(4 * 1024 * 1024),
        )
        .saturating_add(DISK_CHECKSUM_BYTES);
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(DISK_MAGIC);
    out.extend_from_slice(&DISK_VERSION.to_le_bytes());
    out.extend_from_slice(
        &u16::try_from(envelope.levels.len())
            .unwrap_or(u16::MAX)
            .to_le_bytes(),
    );
    out.extend_from_slice(&envelope.frames.to_le_bytes());
    out.extend_from_slice(&payload_len.to_le_bytes());
    for level in &envelope.levels {
        out.extend_from_slice(
            &u32::try_from(level.bucket)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        out.extend_from_slice(
            &u32::try_from(level.mins.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        for value in &level.mins {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for value in &level.maxs {
            out.extend_from_slice(&value.to_le_bytes());
        }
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
        return Err("bad magic".to_owned());
    }
    let version = u16::from_le_bytes([bytes[8], bytes[9]]);
    if version != DISK_VERSION {
        return Err(format!("版本 {version} 不是 {DISK_VERSION}"));
    }
    let level_count = usize::from(u16::from_le_bytes([bytes[10], bytes[11]]));
    if level_count == 0 || level_count > 64 {
        return Err(format!("层数 {level_count} 不合法"));
    }
    let frames = u64::from_le_bytes([
        bytes[12], bytes[13], bytes[14], bytes[15], bytes[16], bytes[17], bytes[18], bytes[19],
    ]);
    if frames == 0 {
        return Err("frame count is zero".to_owned());
    }
    let payload_len = u64::from_le_bytes([
        bytes[20], bytes[21], bytes[22], bytes[23], bytes[24], bytes[25], bytes[26], bytes[27],
    ]);
    let payload_len =
        usize::try_from(payload_len).map_err(|_| "payload length overflow".to_owned())?;
    let expected = DISK_HEADER_BYTES
        .checked_add(payload_len)
        .and_then(|value| value.checked_add(DISK_CHECKSUM_BYTES))
        .ok_or_else(|| "file length overflow".to_owned())?;
    if expected != bytes.len() {
        return Err(format!("长度 {} 与头部声明 {expected} 不符", bytes.len()));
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
        return Err("checksum mismatch".to_owned());
    }
    let payload = &bytes[DISK_HEADER_BYTES..bytes.len() - DISK_CHECKSUM_BYTES];
    let mut offset = 0usize;
    let mut levels = Vec::with_capacity(level_count);
    let mut prev_bucket: Option<usize> = None;
    let mut prev_count: Option<usize> = None;
    for index in 0..level_count {
        if offset + 8 > payload.len() {
            return Err("payload 在层头处截断".to_owned());
        }
        let bucket = usize::try_from(u32::from_le_bytes(
            payload[offset..offset + 4].try_into().expect("刚判过长度"),
        ))
        .unwrap_or(usize::MAX);
        let count = usize::try_from(u32::from_le_bytes(
            payload[offset + 4..offset + 8]
                .try_into()
                .expect("刚判过长度"),
        ))
        .unwrap_or(usize::MAX);
        offset += 8;
        if bucket == 0 || count == 0 {
            return Err(format!("第 {index} 层桶宽/桶数为 0"));
        }
        if let Some(prev) = prev_bucket
            && bucket != prev.saturating_mul(2)
        {
            return Err(format!(
                "第 {index} 层桶宽 {bucket} 不是上一层 {prev} 的两倍"
            ));
        }
        if let Some(prev) = prev_count
            && count != prev.div_ceil(2)
        {
            return Err(format!(
                "第 {index} 层桶数 {count} 不是上一层 {prev} 的一半（上取整）"
            ));
        }
        let need = count
            .checked_mul(8)
            .ok_or_else(|| "层 payload 长度溢出".to_owned())?;
        if offset + need > payload.len() {
            return Err("payload 在层数据处截断".to_owned());
        }
        let mut mins = Vec::with_capacity(count);
        let mut maxs = Vec::with_capacity(count);
        let (chunks, _) = payload[offset..offset + need].as_chunks::<4>();
        for (i, chunk) in chunks.iter().enumerate() {
            let value = f32::from_le_bytes(*chunk);
            if !value.is_finite() || !(-1.0..=1.0).contains(&value) {
                return Err(format!("第 {index} 层第 {i} 个值 {value} 不在 [-1, 1]"));
            }
            if i < count {
                mins.push(value);
            } else {
                maxs.push(value);
            }
        }
        if mins.len() != count || maxs.len() != count {
            return Err(format!("第 {index} 层解析出的桶数不对"));
        }
        for i in 0..count {
            if mins[i] > maxs[i] {
                return Err(format!("第 {index} 层第 {i} 个桶 min 大于 max"));
            }
        }
        offset += need;
        levels.push(Level { bucket, mins, maxs });
        prev_bucket = Some(bucket);
        prev_count = Some(count);
    }
    if offset != payload.len() {
        return Err(crate::tr!("payload 尾部有多余字节"));
    }
    let last = levels.last().expect("层数已判非零");
    if last.mins.len() != 1 {
        return Err(crate::tr!("最粗层必须只有 1 个桶"));
    }
    Ok(Envelope { levels, frames })
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 当前缓存修订号（单调查询；模型缓存键带上它即可感知包络变更）。
#[must_use]
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

/// 清空缓存与失败表（判据用；打开新工程时也可用 —— 包络是可重算的派生量）。
pub fn clear() {
    REVISION.fetch_add(1, Ordering::Release);
    let mut store = store();
    store.envelopes.clear();
    store.failed.clear();
    store.inflight = false;
    store.finished = false;
}

/// 资产字节 ⇒ 多分辨率 min/max 金字塔（解码失败 / 空素材 ⇒ None）。
/// 对标准未压缩 RIFF/WAVE 16-bit PCM 与 32-bit IEEE 浮点走流式直归约快路径，
/// 省去整段 `Vec<f32>` 中间缓冲分配与写后再读，与 `decode_bytes` + `build_envelope_from_interleaved` 逐位一致。
fn decode_envelope(bytes: &[u8]) -> Option<Envelope> {
    if let Some(envelope) = try_decode_wav_envelope_streaming(bytes) {
        return Some(envelope);
    }
    let decoded =
        yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default()).ok()?;
    let channels = usize::from(decoded.channels()).max(1);
    build_envelope_from_interleaved(decoded.samples(), channels)
}

#[inline]
fn base_bucket_for_frames(frames: usize) -> usize {
    if frames <= BASE_BUCKET_FRAMES.saturating_mul(MAX_PEAK_NODES) {
        frames
            .div_ceil(MAX_PEAK_NODES)
            .clamp(MIN_BASE_BUCKET_FRAMES, BASE_BUCKET_FRAMES)
    } else {
        frames.div_ceil(MAX_BASE_BINS).max(BASE_BUCKET_FRAMES)
    }
}

/// 解析标准 RIFF/WAVE 头并直接流式归约成 min/max 底层桶（零中间 `Vec<f32>` 分配）。
fn try_decode_wav_envelope_streaming(bytes: &[u8]) -> Option<Envelope> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.checked_add(size)?;
        if payload_end > bytes.len() {
            return None;
        }
        let payload = &bytes[payload_start..payload_end];
        if id == b"fmt " {
            if payload.len() < 16 {
                return None;
            }
            audio_format = Some(u16::from_le_bytes([payload[0], payload[1]]));
            channels = Some(u16::from_le_bytes([payload[2], payload[3]]));
            sample_rate = Some(u32::from_le_bytes([
                payload[4], payload[5], payload[6], payload[7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([payload[14], payload[15]]));
        } else if id == b"data" {
            data_slice = Some(payload);
            if audio_format.is_some() {
                break;
            }
        }
        offset = payload_end.checked_add(size & 1)?;
    }

    let fmt = audio_format?;
    let ch = usize::from(channels?);
    let sr = sample_rate?;
    let bits = bits_per_sample?;
    let data = data_slice?;
    if sr == 0 || !(ch == 1 || ch == 2) {
        return None;
    }
    match (fmt, bits) {
        (1, 16) => {
            let bytes_per_frame = ch * 2;
            let frames = data.len() / bytes_per_frame;
            if frames == 0 {
                return None;
            }
            let bucket = base_bucket_for_frames(frames);
            let bins = frames.div_ceil(bucket);
            let mut mins = Vec::with_capacity(bins);
            let mut maxs = Vec::with_capacity(bins);
            const INV_32768: f32 = 1.0 / 32_768.0;
            let used = &data[..frames * bytes_per_frame];
            if ch == 1 {
                let (pairs, _) = used.as_chunks::<2>();
                for slice in pairs.chunks(bucket) {
                    let first = i16::from_le_bytes(slice[0]);
                    let mut min = first;
                    let mut max = first;
                    for &raw in &slice[1..] {
                        let s = i16::from_le_bytes(raw);
                        if s < min {
                            min = s;
                        }
                        if s > max {
                            max = s;
                        }
                    }
                    mins.push(f32::from(min) * INV_32768);
                    maxs.push(f32::from(max) * INV_32768);
                }
            } else {
                let (quads, _) = used.as_chunks::<4>();
                for slice in quads.chunks(bucket) {
                    let abs_pair = |raw: [u8; 4]| -> u16 {
                        let l =
                            i32::from(i16::from_le_bytes([raw[0], raw[1]])).unsigned_abs() as u16;
                        let r =
                            i32::from(i16::from_le_bytes([raw[2], raw[3]])).unsigned_abs() as u16;
                        l.max(r)
                    };
                    let first = abs_pair(slice[0]);
                    let mut min = first;
                    let mut max = first;
                    for &raw in &slice[1..] {
                        let peak = abs_pair(raw);
                        if peak < min {
                            min = peak;
                        }
                        if peak > max {
                            max = peak;
                        }
                    }
                    mins.push(f32::from(min) * INV_32768);
                    maxs.push(f32::from(max) * INV_32768);
                }
            }
            Some(finish_envelope_pyramid(frames, bucket, mins, maxs))
        }
        (3, 32) => {
            let bytes_per_frame = ch * 4;
            let frames = data.len() / bytes_per_frame;
            if frames == 0 {
                return None;
            }
            let bucket = base_bucket_for_frames(frames);
            let bins = frames.div_ceil(bucket);
            let mut mins = Vec::with_capacity(bins);
            let mut maxs = Vec::with_capacity(bins);
            let used = &data[..frames * bytes_per_frame];
            if ch == 1 {
                let (quads, _) = used.as_chunks::<4>();
                for slice in quads.chunks(bucket) {
                    let first_raw = f32::from_le_bytes(slice[0]);
                    if !first_raw.is_finite() {
                        return None;
                    }
                    let first = first_raw.clamp(-1.0, 1.0);
                    let mut min = first;
                    let mut max = first;
                    for &raw in &slice[1..] {
                        let v = f32::from_le_bytes(raw);
                        if !v.is_finite() {
                            return None;
                        }
                        let s = v.clamp(-1.0, 1.0);
                        min = min.min(s);
                        max = max.max(s);
                    }
                    mins.push(min);
                    maxs.push(max);
                }
            } else {
                let (octs, _) = used.as_chunks::<8>();
                for slice in octs.chunks(bucket) {
                    let mut first_opt: Option<f32> = None;
                    let mut min = 0.0_f32;
                    let mut max = 0.0_f32;
                    for &raw in slice {
                        let l = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                        let r = f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                        if !l.is_finite() || !r.is_finite() {
                            return None;
                        }
                        let s = 0.0_f32
                            .max(l.clamp(-1.0, 1.0).abs())
                            .max(r.clamp(-1.0, 1.0).abs());
                        if first_opt.is_none() {
                            first_opt = Some(s);
                            min = s;
                            max = s;
                        } else {
                            min = min.min(s);
                            max = max.max(s);
                        }
                    }
                    mins.push(min);
                    maxs.push(max);
                }
            }
            Some(finish_envelope_pyramid(frames, bucket, mins, maxs))
        }
        _ => None,
    }
}

fn finish_envelope_pyramid(
    frames: usize,
    bucket: usize,
    mins: Vec<f32>,
    maxs: Vec<f32>,
) -> Envelope {
    let mut levels = vec![Level { bucket, mins, maxs }];
    while levels.last().is_some_and(|level| level.mins.len() > 1) {
        let previous = levels.last().expect("刚判过非空");
        let pairs = previous.mins.len().div_ceil(2);
        let mut mins = Vec::with_capacity(pairs);
        let mut maxs = Vec::with_capacity(pairs);
        for index in 0..pairs {
            let left = index * 2;
            let right = (left + 1).min(previous.mins.len() - 1);
            mins.push(previous.mins[left].min(previous.mins[right]));
            maxs.push(previous.maxs[left].max(previous.maxs[right]));
        }
        levels.push(Level {
            bucket: previous.bucket.saturating_mul(2),
            mins,
            maxs,
        });
    }
    Envelope {
        levels,
        frames: u64::try_from(frames).unwrap_or(u64::MAX),
    }
}

/// 交错 PCM 直接单遍归约成 min/max 金字塔底层（零中间 `mono` 缓冲区分配，结果与先折叠再建塔逐位一致）。
fn build_envelope_from_interleaved(samples: &[f32], channels: usize) -> Option<Envelope> {
    let frames = if channels <= 1 {
        samples.len()
    } else {
        samples.len() / channels
    };
    if frames == 0 {
        return None;
    }
    let bucket = base_bucket_for_frames(frames);
    let bins = frames.div_ceil(bucket);
    let mut mins = Vec::with_capacity(bins);
    let mut maxs = Vec::with_capacity(bins);

    if channels <= 1 {
        for slice in samples.chunks(bucket) {
            let first = slice[0];
            let mut min = first;
            let mut max = first;
            for &sample in &slice[1..] {
                min = min.min(sample);
                max = max.max(sample);
            }
            mins.push(min);
            maxs.push(max);
        }
    } else if channels == 2 {
        let (pairs, _) = samples.as_chunks::<2>();
        for slice in pairs.chunks(bucket) {
            let first = 0.0_f32.max(slice[0][0].abs()).max(slice[0][1].abs());
            let mut min = first;
            let mut max = first;
            for &[left, right] in &slice[1..] {
                let sample = 0.0_f32.max(left.abs()).max(right.abs());
                min = min.min(sample);
                max = max.max(sample);
            }
            mins.push(min);
            maxs.push(max);
        }
    } else {
        let used = &samples[..frames * channels];
        for chunk in used.chunks(bucket * channels) {
            let mut frame_iter = chunk.chunks_exact(channels);
            if let Some(first_frame) = frame_iter.next() {
                let first = first_frame
                    .iter()
                    .fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
                let mut min = first;
                let mut max = first;
                for frame in frame_iter {
                    let sample = frame.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()));
                    min = min.min(sample);
                    max = max.max(sample);
                }
                mins.push(min);
                maxs.push(max);
            }
        }
    }
    Some(finish_envelope_pyramid(frames, bucket, mins, maxs))
}

/// 测试夹具：前一半桶低幅、后一半桶高幅的两段式包络（用于验证波形随参数可见变化）。
#[cfg(test)]
pub(crate) fn test_install_two_band_envelope(asset: &str, low: f32, high: f32, frames: u64) {
    let bucket = BASE_BUCKET_FRAMES;
    let buckets = usize::try_from(frames.div_ceil(bucket as u64))
        .unwrap_or(1)
        .max(2);
    let half = buckets / 2;
    let mut maxs = vec![high; buckets];
    for slot in &mut maxs[..half] {
        *slot = low;
    }
    let envelope = Envelope {
        levels: vec![Level {
            bucket,
            mins: maxs.iter().map(|v| -v).collect(),
            maxs,
        }],
        frames,
    };
    insert_envelope(asset.to_owned(), envelope);
}

#[cfg(test)]
pub(crate) fn test_install_envelope(asset: &str, amplitude: f32) {
    test_install_envelope_frames(asset, amplitude, 48_000);
}

#[cfg(test)]
pub(crate) fn test_install_envelope_frames(asset: &str, amplitude: f32, frames: u64) {
    let envelope = Envelope {
        levels: vec![Level {
            bucket: BASE_BUCKET_FRAMES.max(1),
            mins: vec![-amplitude],
            maxs: vec![amplitude],
        }],
        frames,
    };
    insert_envelope(asset.to_owned(), envelope);
}

#[cfg(test)]
mod span_peak_tests {
    use super::{
        Envelope, Level, REVISION, peaks, peaks_for_clip, peaks_for_span, span_peak, store,
        test_install_two_band_envelope,
    };
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    /// T-FIX-2017877 B1：裁切片段归一化只看摆放窗口内峰值。
    /// 窗口外有满幅瞬态（桶 0 = 1.0）、窗口内峰值 0.25 时，
    /// 整资产峰值 = 1.0（旧口径，归一化后窗口只到 -13.0 dBFS，达不到 -1.0），
    /// 区间峰值必须 = 0.25，使增益公式把窗口峰值落到 -1.0 dBFS。
    #[test]
    fn span_peak_excludes_louder_transient_outside_window() {
        let asset = "t2017877-span-peak-fixture";
        // 10 桶 × 256 帧；桶 0 满幅，桶 1..=4 为 0.25，其余 0.1。
        let mut maxs = vec![0.1_f32; 10];
        maxs[0] = 1.0;
        for slot in &mut maxs[1..=4] {
            *slot = 0.25;
        }
        let envelope = Envelope {
            levels: vec![Level {
                bucket: 256,
                mins: maxs.iter().map(|v| -v).collect(),
                maxs,
            }],
            frames: 2560,
        };
        store()
            .envelopes
            .insert(asset.to_owned(), Arc::new(envelope));

        let whole = peaks(asset, usize::MAX)
            .iter()
            .copied()
            .fold(0.0_f32, f32::max);
        assert_eq!(whole, 1.0, "整资产峰值含窗口外瞬态（旧口径对照）");

        let span = span_peak(asset, 256, 256 * 4).expect("窗口内应有峰值");
        assert_eq!(span, 0.25, "区间峰值不得被窗口外瞬态抬高");

        // 归一化增益公式（old + (-1 - 20log10(peak))）作用于区间峰值后，
        // 窗口峰值恰落 -1.0 dBFS；作用于整资产峰值则差 12.04 dB。
        let target = 10.0_f32.powf(-1.0 / 20.0);
        let gain_db = -1.0 - 20.0 * span.log10();
        let landed = span * 10.0_f32.powf(gain_db / 20.0);
        assert!(
            (landed - target).abs() < 1e-6,
            "窗口峰值应落 -1.0 dBFS，实得 {landed}"
        );
        let old_gain_db = -1.0 - 20.0 * whole.log10();
        let old_landed = span * 10.0_f32.powf(old_gain_db / 20.0);
        assert!(
            old_landed < target * 0.5,
            "旧口径窗口峰值远低于 -1.0 dBFS（红对照），实得 {old_landed}"
        );

        assert_eq!(span_peak(asset, 2560, 256), None, "区间越界为空");
        assert_eq!(span_peak("t2017877-missing", 0, 256), None, "未分析为空");
        store().envelopes.remove(asset);
        REVISION.fetch_add(1, Ordering::Release);
    }
    /// T-FIX-2020380：stretch / reverse 必须改变可见窗峰值（此前波形只看原始
    /// 帧窗，改 stretch/pitch 后像素 0 变化）；恒等 / 纯 pitch 保持原窗。
    #[test]
    fn clip_peaks_reflect_stretch_and_reverse() {
        let asset = "t20380-waveform-stretch";
        test_install_two_band_envelope(asset, 0.2, 0.8, 16_384);
        let identity = peaks_for_clip(asset, 16, 0, 10_000, 1.0, 0.0, false);
        assert_eq!(
            identity,
            peaks_for_span(asset, 16, 0, 10_000),
            "恒等变换必须与既有可见窗投影逐位一致"
        );
        let stretched = peaks_for_clip(asset, 16, 0, 10_000, 1.2, 0.0, false);
        let doubled = peaks_for_clip(asset, 16, 0, 10_000, 2.0, 0.0, false);
        let pitch_only = peaks_for_clip(asset, 16, 0, 10_000, 1.0, 1200.0, false);
        let reversed = peaks_for_clip(asset, 16, 0, 10_000, 1.0, 0.0, true);
        assert_eq!(identity.len(), 16);
        assert_eq!(identity, pitch_only, "纯 pitch 不改变幅度包络时间轴");
        assert_ne!(identity, stretched, "stretch 后可见窗源区间必须改变波形");
        assert_ne!(stretched, doubled, "更强 stretch 必须改变投影源区间");
        assert_ne!(identity, reversed, "reverse 必须镜像可见窗波形");
        assert!(
            reversed[0] > reversed[15],
            "反转后应从源切片尾部（高幅段）开始：{reversed:?}"
        );
        store().envelopes.remove(asset);
        REVISION.fetch_add(1, Ordering::Release);
    }
}
