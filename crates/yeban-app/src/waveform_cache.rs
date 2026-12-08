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
//!    UI 线程只做「取结果 / 查表 / 投影」这些内存操作。
//! 3. **算一次就够**：每份资产只解一次，结果按多分辨率 min/max **峰值金字塔**
//!    （最细层 [`BASE_BUCKET_FRAMES`] 帧/桶，逐层两两合并）存住；界面要多少根竖条
//!    都从这份金字塔按像素选层投影（[`project_span`]）得出。内容寻址 ⇒ 同哈希必
//!    同字节 ⇒ 同哈希必同包络。磁盘缓存（[`DISK_VERSION`]）存同一份金字塔。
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

/// 峰值金字塔**最细一层**的桶大小（帧）。
///
/// ⭐ T-FIX-2012352：单层 1024 bin 在分钟级资产上是「几十秒一个桶」，放大到 1 秒窗
/// 只能把粗包络拉伸充数。现在每份资产按**至多** `256` 帧（48 kHz 约 5.3 ms）建
/// **最细一层**，再逐层两两合并成 min/max 金字塔 ⇒ 1 秒窗仍有约 190 个真实桶；
/// 短素材（或内存闸下）桶更细（见 [`build_envelope`] 的桶宽公式），⛔ 不硬凑 256。
pub const BASE_BUCKET_FRAMES: usize = 256;

/// 最细一层的桶数上限（内存闸）。超过 ⇒ 按 `ceil(frames / MAX_BASE_BINS)` 放大桶，
/// 保证每份资产的金字塔 ≤ 约 131 072 × 2 个 `f32`（1 MiB 上限）。
const MAX_BASE_BINS: usize = 131_072;

/// 最细一层的桶宽下限（帧）。短素材不放宽到 1 帧/桶：16 帧（48 kHz 0.33 ms）
/// 已远细于任何屏幕像素，⛔ 用内存换看不见的精度。
const MIN_BASE_BUCKET_FRAMES: usize = 16;

/// 峰值模型的**节点上限**（每段片段最多投这么多根柱）。
///
/// 与 `host::waveform_bins_for_width` 的 `8..=200` 同一个上限：柱数只由**像素宽度**
/// 决定，⛔ 不随资产长度增长；金字塔只决定"每根柱子里有多少真实桶"。
pub const MAX_PEAK_NODES: usize = 200;

/// 历史常量（T-FIX-1439 / 102 的单层包络口径）。保留名字只为既有引用可编译；
/// ⭐ T-FIX-2012352 起**不再用它建包络**（金字塔的最细层见 [`BASE_BUCKET_FRAMES`]）。
pub const ENVELOPE_BINS: usize = 1024;

/// 包络缓存的上限（条目数）。超了整表清空：包络是**可重算的派生量**，
/// ⛔ 不是工程内容，清掉只会让下一批重新分析一次。
const MAX_CACHED_ASSETS: usize = 512;

/// 磁盘缓存魔数 + 版本。版本/形状变化时必须递增版本，旧文件按“版本不符”响亮降级。
/// v2（⭐ T-FIX-2014356）：与金字塔协调后存**全部层级**（最细层起）；v1 的 1024 bin
/// 单层包络无法重建 min/max 层级 ⇒ 版本不符即响亮丢弃、后台重解码（见 [`load_from_disk`]）。
const DISK_MAGIC: &[u8; 8] = b"YEBWF001";
const DISK_VERSION: u16 = 2;
/// 头部：magic 8 + version 2 + levels 2 + frames 8 + payload_len 8。
/// payload：每层依次 `bucket u32 + count u32 + mins[count] f32 + maxs[count] f32`。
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

/// 峰值金字塔的一层：每桶一个 **min** 与一个 **max**（`|sample|` 之前的带符号极值）。
///
/// `bucket` 是这一层的桶宽（帧）；`mins[i]` / `maxs[i]` 覆盖
/// `[i × bucket, (i+1) × bucket)`。层与层之间严格两两合并（层 k+1 的桶宽是层 k 的 2 倍）。
#[derive(Clone, Debug, PartialEq)]
struct Level {
    bucket: usize,
    mins: Vec<f32>,
    maxs: Vec<f32>,
}

/// 一份已分析的资产：多分辨率 min/max 金字塔 + 解码得到的**总帧数**。
///
/// 帧数是审计 102 F5 切段的比例尺：`source_start_samples` / 消费帧数按帧映射到桶。
/// `levels[0]` 最细（[`BASE_BUCKET_FRAMES`]），最后一层只有 1 个桶（全局 min/max）。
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
    // 后台线程 panic 只会让锁中毒；状态本身是可重算的派生量 ⇒ 继续用，⛔ 不把
    // 一次 panic 升级成「整个界面再也画不出波形」。
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// 某个资产在 `bins` 个节点上的峰值（未分析 / 解不出来 ⇒ 空，界面保持「示意」）。
///
/// `bins` 由调用方按块的**像素宽度**给（`host::waveform_bins_for_width`），
/// 内部夹到 `1..=MAX_PEAK_NODES`：节点数只由像素宽度决定，⛔ 不随资产长度增长。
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
///
/// 审计 102 F5：切分 / 裁剪后的音频摆放从素材内起点播放，波形必须取**同一段**，
/// ⛔ 不能把整段资产从第 0 帧压缩到片段宽度。
/// ⭐ T-FIX-2012352：不再"先把 1024 bin 压到 N 根"，而是按 `frames_per_node`
/// **选层**（取桶宽不超过每节点帧数的最细一层），每节点只扫 1–2 个桶（常数个），
/// 因此放大到 1 秒窗时形状随最细层细化，⛔ 不是拉伸粗包络。
///
/// `frame_count == 0` / 帧数不明 ⇒ 按 [`peaks`] 的整段口径显示（诚实降级）。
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

/// 可见窗投影：把 `[start, end)` 帧投影成 `bins` 个节点（每节点一个幅度）。
///
/// 幅度 = `max(|min|, |max|)`：界面目前是上下对称的竖条；min/max **两层都留着**，
/// 归一化与判据要的是幅度，将来画非对称波形只需换投影，不必重建金字塔。
fn project_span(envelope: &Envelope, bins: usize, start: u64, end: u64) -> Vec<f32> {
    let bins = bins.clamp(1, MAX_PEAK_NODES);
    if end <= start || envelope.levels.is_empty() {
        return Vec::new();
    }
    let span = end - start;
    #[allow(clippy::cast_precision_loss)]
    let frames_per_node = span as f64 / bins as f64;
    let level = &envelope.levels[envelope.level_index_for(frames_per_node)];
    let mut out = Vec::with_capacity(bins);
    for index in 0..bins {
        let from = start + span * index as u64 / bins as u64;
        let to = (start + span * (index as u64 + 1) / bins as u64).max(from + 1);
        let bucket = level.bucket as u64;
        let first = usize::try_from(from / bucket).unwrap_or(usize::MAX);
        // 覆盖到 `to - 1` 帧所在的桶 ⇒ 每节点扫 1–2 个桶（选层保证
        // `bucket <= frames_per_node`，跨度不超过 2）。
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

impl Envelope {
    /// 选层：取桶宽 `<= frames_per_node` 的**最细**一层（`levels[0]` 最细）。
    ///
    /// 每节点帧数比最细桶还小 ⇒ 用最细层（一个桶覆盖多个像素时如实显示同一个值，
    /// ⛔ 不插值造峰）；比最粗层还大 ⇒ 用最粗层（1 个桶）。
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
    // payload 上限与内存中的金字塔同量级（最细层 ≤ MAX_BASE_BINS 桶 × 2 f32，
    // 各层合计约 2 倍）；容量按 payload 截断估算，⛔ 不为恶意长度预分配。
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
        return Err("魔数不符".to_owned());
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
        return Err("payload 尾部有多余字节".to_owned());
    }
    let last = levels.last().expect("层数已判非零");
    if last.mins.len() != 1 {
        return Err("最粗层必须只有 1 个桶".to_owned());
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

/// 清空缓存与失败表（判据用；打开新工程时也可用 —— 包络是可重算的派生量）。
pub fn clear() {
    let mut store = store();
    store.envelopes.clear();
    store.failed.clear();
    store.inflight = false;
    store.finished = false;
}

/// 资产字节 ⇒ 多分辨率 min/max 金字塔（解码失败 / 空素材 ⇒ None）。
///
/// 多声道交错 PCM 先按**帧**取各声道 `|s|` 的最大值（降成单声道包络），再建金字塔：
/// 这样立体声素材的左右差异不会互相抵消，画出来的是「这一刻有多响」。
fn decode_envelope(bytes: &[u8]) -> Option<Envelope> {
    let decoded =
        yeban_decode::decode_bytes(bytes, &yeban_decode::DecodeOptions::default()).ok()?;
    let channels = usize::from(decoded.channels()).max(1);
    let mono = fold_channels(decoded.samples(), channels);
    build_envelope(&mono)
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

/// 单声道 PCM ⇒ min/max 金字塔（**构建一次**，查询按像素选层）。
///
/// 最细层桶宽 = [`BASE_BUCKET_FRAMES`]，桶数超过 [`MAX_BASE_BINS`] 时放大桶宽
/// （内存闸）；之后每层把上一层两两合并（`bucket × 2`、桶数减半）直到只剩 1 个桶。
/// 每桶存**带符号** min/max：幅度投影在查询侧做，归一化也只看幅度。
fn build_envelope(mono: &[f32]) -> Option<Envelope> {
    if mono.is_empty() {
        return None;
    }
    let frames = mono.len();
    // 最细桶宽：短素材取 16 帧下限（切分边界不丢样本），长素材按内存闸放大，但**至多** 256 帧。
    let bucket = frames
        .div_ceil(MAX_BASE_BINS)
        .clamp(MIN_BASE_BUCKET_FRAMES, BASE_BUCKET_FRAMES);
    let bins = frames.div_ceil(bucket);
    let mut mins = Vec::with_capacity(bins);
    let mut maxs = Vec::with_capacity(bins);
    for index in 0..bins {
        let start = index * bucket;
        let end = ((index + 1) * bucket).min(frames);
        let slice = &mono[start..end];
        let mut min = 0.0_f32;
        let mut max = 0.0_f32;
        if let Some(first) = slice.first() {
            min = *first;
            max = *first;
        }
        for &sample in slice {
            min = min.min(sample);
            max = max.max(sample);
        }
        mins.push(min);
        maxs.push(max);
    }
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
    Some(Envelope {
        levels,
        frames: u64::try_from(frames).unwrap_or(u64::MAX),
    })
}
