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
    let Some(envelope) = store().envelopes.get(asset).cloned() else {
        return Vec::new();
    };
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    use super::{
        BASE_BUCKET_FRAMES, Envelope, MAX_PEAK_NODES, MIN_BASE_BUCKET_FRAMES, build_envelope,
        clear, decode_disk_envelope, disk_envelope_path, encode_disk_envelope, fold_channels,
        is_cached, is_failed, is_idle, load_from_disk, peaks, peaks_for_span, project_span,
        set_cache_dir_override, spawn_batch, take_finished,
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
    fn pyramid_merges_pairs_and_keeps_min_and_max() {
        // 4096 帧 ⇒ 最细桶按内存闸/下限算；第 0 桶满幅、其余 0.1。
        let mut mono = vec![0.1_f32; 4096];
        for sample in &mut mono[0..16] {
            *sample = 0.9;
        }
        let envelope = build_envelope(&mono).expect("非空素材必须建出金字塔");
        let bucket = envelope.levels[0].bucket;
        assert!((MIN_BASE_BUCKET_FRAMES..=BASE_BUCKET_FRAMES).contains(&bucket));
        assert_eq!(envelope.frames, 4096);
        assert_eq!(envelope.levels[0].mins.len(), 4096 / bucket);
        assert_eq!(envelope.levels[1].bucket, bucket * 2);
        // 最细层第 0 桶有满幅；上一层第 0 桶覆盖源桶 0–1 ⇒ 也带满幅。
        assert!((envelope.levels[0].maxs[0] - 0.9).abs() < 1e-6);
        assert!((envelope.levels[1].maxs[0] - 0.9).abs() < 1e-6);
        // 层间两两合并：上一层第 1 桶只覆盖源桶 2–3（全 0.1）。
        assert!((envelope.levels[1].maxs[1] - 0.1).abs() < 1e-6);
        // 最粗层只剩 1 个桶 ⇒ 全局 min/max。
        let last = envelope.levels.last().expect("至少一层");
        assert_eq!(last.mins.len(), 1);
        assert!((last.maxs[0] - 0.9).abs() < 1e-6);
    }

    #[test]
    fn one_second_window_refines_with_the_finest_level() {
        // 10 s：每 512 帧在 1.0 / 0.1 之间交替。整段 200 节点落到粗层（桶 ≥ 2400 帧），
        // 每桶都跨过亮暗两态 ⇒ 全 1.0；1 秒窗的 200 节点落到细层，必须还能看出交替。
        let frames = 480_000;
        let mono: Vec<f32> = (0..frames)
            .map(|index| if (index / 512) % 2 == 0 { 1.0 } else { 0.1 })
            .collect();
        let envelope = build_envelope(&mono).expect("非空素材必须建出金字塔");
        let coarse = project_span(&envelope, MAX_PEAK_NODES, 0, envelope.frames);
        assert_eq!(coarse.len(), MAX_PEAK_NODES);
        assert!(
            coarse.iter().all(|&value| value > 0.99),
            "粗层每节点都覆盖亮暗两态 ⇒ 应全为 1.0：{coarse:?}"
        );
        let fine = project_span(&envelope, MAX_PEAK_NODES, 0, 48_000);
        assert_eq!(fine.len(), MAX_PEAK_NODES);
        let loud = fine.iter().filter(|&&value| value > 0.99).count();
        let quiet = fine.iter().filter(|&&value| value < 0.2).count();
        assert!(
            loud > 50 && quiet > 50,
            "1 秒窗必须细化出亮暗交替（亮 {loud} / 暗 {quiet}），⛔ 不许拉伸粗包络"
        );
        assert_ne!(coarse, fine, "红对照：整段粗投影不得等于 1 秒窗细投影");
    }

    #[test]
    fn projection_caps_nodes_at_max_peak_nodes() {
        let mono = vec![0.5_f32; 4096];
        let envelope = build_envelope(&mono).expect("非空素材必须建出金字塔");
        let nodes = project_span(&envelope, 100_000, 0, envelope.frames);
        assert_eq!(nodes.len(), MAX_PEAK_NODES, "节点上限必须写死");
        assert!(nodes.iter().all(|&value| value > 0.49));
    }

    /// 改动前后对照（60 s / 48 kHz 合成素材）：节点数只由像素宽度决定，
    /// 这里量**构建一次**的耗时与**每帧查询**的耗时；数字由 `--nocapture` 落进证据。
    #[test]
    fn peak_model_before_after_timing() {
        let frames = 60 * 48_000;
        let mono: Vec<f32> = (0..frames)
            .map(|index| {
                let phase = (index % 2048) as f32 / 2048.0;
                (phase * std::f32::consts::TAU).sin().abs() * 0.9
            })
            .collect();
        let started = Instant::now();
        let envelope = build_envelope(&mono).expect("非空素材必须建出金字塔");
        let build_us = started.elapsed().as_micros();

        // 旧路径：1024 桶 `|sample|` 最大值包络 + 每帧降采样到 200 节点。
        let started = Instant::now();
        let legacy: Vec<f32> = {
            let bins = 1024usize;
            (0..bins)
                .map(|bin| {
                    let lo = bin * frames / bins;
                    let hi = ((bin + 1) * frames / bins).max(lo + 1);
                    mono[lo..hi.min(frames)]
                        .iter()
                        .fold(0.0_f32, |acc, sample| acc.max(sample.abs()))
                })
                .collect()
        };
        let legacy_build_us = started.elapsed().as_micros();
        let legacy_downsample = |source: &[f32], bins: usize| -> Vec<f32> {
            if bins >= source.len() {
                return source.to_vec();
            }
            (0..bins)
                .map(|bin| {
                    let lo = bin * source.len() / bins;
                    let hi = ((bin + 1) * source.len() / bins).max(lo + 1);
                    source[lo..hi].iter().copied().fold(0.0_f32, f32::max)
                })
                .collect()
        };

        let legacy_started = Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(legacy_downsample(&legacy, MAX_PEAK_NODES));
        }
        let legacy_query_us = legacy_started.elapsed().as_micros();
        let new_started = Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(project_span(&envelope, MAX_PEAK_NODES, 0, envelope.frames));
        }
        let new_query_us = new_started.elapsed().as_micros();
        let zoom_started = Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(project_span(&envelope, MAX_PEAK_NODES, 0, 48_000));
        }
        let zoom_query_us = zoom_started.elapsed().as_micros();
        eprintln!(
            "PEAK_MODEL frames={frames} nodes_before={MAX_PEAK_NODES} nodes_after={MAX_PEAK_NODES} \
            build_us={build_us} legacy_build_us={legacy_build_us} \
            legacy_query_us_per_1000={legacy_query_us} new_query_us_per_1000={new_query_us} \
            zoom_1s_query_us_per_1000={zoom_query_us} levels={} finest_bucket={}",
            envelope.levels.len(),
            envelope.levels[0].bucket
        );
        assert_eq!(legacy.len(), 1024);
        assert_eq!(envelope.frames, u64::try_from(frames).unwrap());
        assert!(
            new_query_us < 100_000 && zoom_query_us < 100_000,
            "每次查询必须低于 100 µs：{new_query_us} / {zoom_query_us}（每 1000 次）"
        );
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
        // 两层小金字塔：第 0 桶带峰值、其余静默；粗层 1 桶覆盖全部。
        let level0 = super::Level {
            bucket: MIN_BASE_BUCKET_FRAMES,
            mins: vec![-peak, 0.0],
            maxs: vec![peak, 0.0],
        };
        let level1 = super::Level {
            bucket: MIN_BASE_BUCKET_FRAMES * 2,
            mins: vec![-peak],
            maxs: vec![peak],
        };
        Envelope {
            levels: vec![level0, level1],
            frames: 123,
        }
    }

    #[test]
    fn disk_envelope_codec_round_trips_version_length_and_checksum() {
        let _guard = serial();
        let envelope = envelope_with_peak(0.75);
        let bytes = encode_disk_envelope(&envelope);
        assert_eq!(decode_disk_envelope(&bytes).expect("回读"), envelope);

        // v1（单层包络）现在是被拒绝的旧版本：响亮降级的第一道证据。
        let mut wrong_version = bytes.clone();
        wrong_version[8..10].copy_from_slice(&1u16.to_le_bytes());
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
    fn disk_v1_single_layer_file_is_loudly_rejected() {
        // v1 文件（1024 bin 单层包络）无法重建 min/max 金字塔 ⇒ 必须被版本检查
        // 响亮拒绝（调用方删文件、后台重解码），⛔ 不得静默读成粗金字塔。
        // 校验和是合法的，拒绝必须只来自版本。
        let mut bytes = Vec::with_capacity(
            super::DISK_HEADER_BYTES + super::ENVELOPE_BINS * 4 + super::DISK_CHECKSUM_BYTES,
        );
        bytes.extend_from_slice(super::DISK_MAGIC);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&(super::ENVELOPE_BINS as u16).to_le_bytes());
        bytes.extend_from_slice(&123u64.to_le_bytes());
        bytes.extend_from_slice(&(super::ENVELOPE_BINS as u64 * 4).to_le_bytes());
        for _ in 0..super::ENVELOPE_BINS {
            bytes.extend_from_slice(&0.5f32.to_le_bytes());
        }
        let checksum = super::fnv1a64(&bytes);
        bytes.extend_from_slice(&checksum.to_le_bytes());
        assert!(
            decode_disk_envelope(&bytes)
                .expect_err("v1 单层文件必须被拒绝")
                .contains("版本")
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
