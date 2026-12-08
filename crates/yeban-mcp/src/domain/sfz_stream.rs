//! P3 磁盘流式引擎：后台读盘线程＋逐声部无锁环＋起音预载＋样本回收＋声部池。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use yeban_decode::DecodeOptions;
use yeban_decode::decode::StreamingDecoder;
use yeban_decode::error::DecodeError;
use yeban_render::wav::PagedWav;
use yeban_sfz::voice_pool::{NoteOnOutcome, VoiceHandle, VoicePool};
use yeban_sfz::{SfzError, instrument::Instrument};

use super::sfz::{DemandLoadFilter, is_plain_wav_suffix, read_sample_file, resolve_sample_path};

/// 磁盘线程喂环的块大小缺省值（帧）。
const DEFAULT_CHUNK_FRAMES: usize = 4096;
/// 声部环容量缺省值（帧；约 0.34 s @ 48 kHz）。
const DEFAULT_RING_FRAMES: usize = 16384;
/// 起音预载缺省值（帧；约 85 ms @ 48 kHz）。
const DEFAULT_PRELOAD_FRAMES: usize = 4096;
/// 环空时磁盘线程的退让间隔：只发生在"环满且消费侧停读"时，
const RING_FULL_BACKOFF: Duration = Duration::from_millis(1);

/// 单生产者／单消费者无锁环：样本以 `f32` 位模式存在 `AtomicU32` 槽里。
#[derive(Debug)]
pub struct SampleRing {
    slots: Box<[AtomicU32]>,
    /// 容量掩码（容量恒为 2 的幂 ⇒ 下标用 `& mask` 回绕）。
    mask: usize,
    write_pos: AtomicU64,
    read_pos: AtomicU64,
}

impl SampleRing {
    /// 建一个容量为 `samples` 个槽（向上取到 2 的幂，夹在 `[2, 2^30]`）的环。
    #[must_use]
    pub fn new(samples: usize) -> Self {
        let capacity = samples.clamp(2, 1 << 30).next_power_of_two();
        let mut slots = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            slots.push(AtomicU32::new(0));
        }
        Self {
            slots: slots.into_boxed_slice(),
            mask: capacity - 1,
            write_pos: AtomicU64::new(0),
            read_pos: AtomicU64::new(0),
        }
    }

    /// 容量（样本槽；构造时向上取到的 2 的幂）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// 环里可读的样本数（生产者已发布、消费者未读）。
    #[must_use]
    pub fn available(&self) -> usize {
        let write = self.write_pos.load(Ordering::Acquire);
        let read = self.read_pos.load(Ordering::Relaxed);
        write.wrapping_sub(read) as usize
    }

    /// 环里还能写的样本数（`capacity - available`，饱和）。
    #[must_use]
    pub fn free(&self) -> usize {
        self.capacity().saturating_sub(self.available())
    }

    /// 生产者写：写 `min(samples.len(), free())` 个样本，返回实际写下的样本数。
    pub fn write(&self, samples: &[f32]) -> usize {
        let read = self.read_pos.load(Ordering::Acquire);
        let write = self.write_pos.load(Ordering::Relaxed);
        let in_use = write.wrapping_sub(read) as usize;
        let free = self.capacity().saturating_sub(in_use);
        let n = samples.len().min(free);
        for (i, &sample) in samples[..n].iter().enumerate() {
            let index = (write as usize + i) & self.mask;
            self.slots[index].store(sample.to_bits(), Ordering::Relaxed);
        }
        self.write_pos.store(write + n as u64, Ordering::Release);
        n
    }

    /// 消费者读：读 `min(out.len(), available())` 个样本，剩余位置零，返回实读样本数。
    pub fn read(&self, out: &mut [f32]) -> usize {
        let write = self.write_pos.load(Ordering::Acquire);
        let read = self.read_pos.load(Ordering::Relaxed);
        let available = write.wrapping_sub(read) as usize;
        let n = out.len().min(available);
        for (i, slot) in out[..n].iter_mut().enumerate() {
            let index = (read as usize + i) & self.mask;
            *slot = f32::from_bits(self.slots[index].load(Ordering::Relaxed));
        }
        for slot in &mut out[n..] {
            *slot = 0.0;
        }
        self.read_pos.store(read + n as u64, Ordering::Release);
        n
    }
}

/// 一次 `read_block` 的读数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceRead {
    /// 本次从环里读到的帧数（实声）。
    pub from_ring: usize,
    /// 本次因环空而补零的帧数（欠载）。
    pub underrun: usize,
    /// 读完后该声部是否已播完（`eof` 且已读帧数 ≥ 总帧数）。
    pub finished: bool,
}

/// 声部的累计读数（任意线程可读，只含原子量 ⇒ 读数本身不阻塞音频线程）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceStats {
    /// 累计从环里读到的帧数（实声）。
    pub frames_read: u64,
    /// 累计补零的帧数（欠载）。
    pub underrun_frames: u64,
    /// 当前环里可读的帧数。
    pub available: usize,
    /// 是否已播完。
    pub finished: bool,
    /// 磁盘线程是否读盘失败（文件不存在／超 256 MiB／解码失败 ⇒ 本声部恒静音）。
    pub failed: bool,
}

/// 声部的共享状态（磁盘线程与消费侧各持一份 `Arc`）。
#[derive(Debug)]
struct VoiceState {
    /// 交错样本环：磁盘线程知道声道数后才建（见 [`VoiceState::open_ring`]）；
    ring: OnceLock<SampleRing>,
    /// 环的帧容量（触发时定；实际槽数 = 本值 × 声道数）。
    ring_frames: usize,
    /// 声道数：磁盘线程打开源后发布（打开前为 0）；只写一次，⛔ 不复位。
    channels: AtomicUsize,
    preload_frames: usize,
    /// 起音闩：磁盘线程发布够 `preload_frames` 帧（或文件播完）后置真，⛔ 不复位。
    preloaded: AtomicBool,
    eof: AtomicBool,
    failed: AtomicBool,
    /// 声部丢弃标志：`StreamVoice::drop` 置真 ⇒ 磁盘线程放弃本作业。
    cancelled: AtomicBool,
    /// 磁盘线程解码后才知道的总帧数（未知时为 0；`eof` 为真时它已是终值）。
    total_frames: AtomicU64,
    frames_read: AtomicU64,
    underrun_frames: AtomicU64,
}

impl VoiceState {
    /// 磁盘线程发布声道数并建环（喂第一块之前调；重复调无副作用——
    fn open_ring(&self, channels: usize) {
        self.channels.store(channels, Ordering::Release);
        let _ = self.ring.set(SampleRing::new(self.ring_frames * channels));
    }

    /// 把声部标成"读盘失败＋已播完"（本层的响亮结局：`stats().failed`
    fn fail(&self) {
        self.failed.store(true, Ordering::Release);
        self.eof.store(true, Ordering::Release);
    }
}

/// 一条声部流：磁盘线程在后台喂环，消费侧用 [`Self::read_block`] 取声。
#[derive(Debug)]
pub struct StreamVoice {
    state: Arc<VoiceState>,
}

impl StreamVoice {
    /// 起音是否已就位：磁盘线程已发布够 `preload_frames` 帧，或文件已播完。
    #[must_use]
    pub fn ready(&self) -> bool {
        self.state.preloaded.load(Ordering::Acquire)
    }

    /// 本声部的声道数（1 或 2）：磁盘线程打开源后发布；打开前为 0。
    #[must_use]
    pub fn channels(&self) -> usize {
        self.state.channels.load(Ordering::Acquire)
    }

    /// 是否已播完（`eof` 且已读帧数 ≥ 总帧数；读盘失败的声部也算播完——恒静音）。
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state.eof.load(Ordering::Acquire)
            && self.state.frames_read.load(Ordering::Relaxed)
                >= self.state.total_frames.load(Ordering::Acquire)
    }

    /// 读一块：从环里取声、环空处补零，返回本次读数（按**帧**计）。
    pub fn read_block(&self, out: &mut [f32]) -> VoiceRead {
        let channels = self.state.channels.load(Ordering::Acquire).max(1);
        let frames_out = out.len() / channels;
        let usable = frames_out * channels;
        let from_samples = match self.state.ring.get() {
            Some(ring) => ring.read(&mut out[..usable]),
            None => {
                for slot in &mut out[..usable] {
                    *slot = 0.0;
                }
                0
            }
        };
        for slot in &mut out[usable..] {
            *slot = 0.0;
        }
        let from_ring = from_samples / channels;
        let underrun = frames_out - from_ring;
        self.state
            .frames_read
            .fetch_add(from_ring as u64, Ordering::Relaxed);
        self.state
            .underrun_frames
            .fetch_add(underrun as u64, Ordering::Relaxed);
        VoiceRead {
            from_ring,
            underrun,
            finished: self.is_finished(),
        }
    }

    /// 累计读数（诊断用；音频线程调它也不阻塞——全是原子读）。
    #[must_use]
    pub fn stats(&self) -> VoiceStats {
        VoiceStats {
            frames_read: self.state.frames_read.load(Ordering::Relaxed),
            underrun_frames: self.state.underrun_frames.load(Ordering::Relaxed),
            available: self.state.ring.get().map_or(0, |ring| {
                ring.available() / self.state.channels.load(Ordering::Acquire).max(1)
            }),
            finished: self.is_finished(),
            failed: self.state.failed.load(Ordering::Acquire),
        }
    }
}

impl Drop for StreamVoice {
    fn drop(&mut self) {
        self.state.cancelled.store(true, Ordering::Release);
    }
}

/// 样本回收缓存的配置（P3 策略，见模块文档）。
#[derive(Clone, Copy, Debug)]
pub struct StreamCacheConfig {
    /// 缓存条目上限（句柄数；超过时按 `last_used` 最旧淘汰）。
    pub max_entries: usize,
    /// 闲置超时（秒；每次作业开始时扫一遍，清掉超时未用的条目）。
    pub idle_timeout_secs: u64,
}

impl Default for StreamCacheConfig {
    fn default() -> Self {
        Self {
            max_entries: 256,
            idle_timeout_secs: 300,
        }
    }
}

/// 缓存读数快照（调用方线程可读；磁盘线程用原子量维护，⛔ 不加锁）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// 缓存命中次数。
    pub hits: u64,
    /// 缓存未命中次数（含失效后重开）。
    pub misses: u64,
    /// 淘汰次数（上限淘汰＋闲置超时＋失效，三者之和）。
    pub evictions: u64,
    /// 当前条目数。
    pub entries: usize,
}

/// [`CacheStats`] 的磁盘线程侧共享计数器（引擎与磁盘线程各持一份 `Arc`）。
#[derive(Debug, Default)]
struct CacheStatsInner {
    hits: AtomicU64,
    misses: AtomicU64,
    evictions: AtomicU64,
    entries: AtomicUsize,
}

impl CacheStatsInner {
    fn snapshot(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            entries: self.entries.load(Ordering::Relaxed),
        }
    }
}

/// 一条缓存条目：位置无关的按需读句柄＋失效快照＋最近使用时间。
struct CacheEntry {
    wav: PagedWav,
    /// `open` 时的文件长度（失效判定用）。
    len: u64,
    /// `open` 时的修改时间（失效判定用；`None` ＝ 当时取不到时间 ⇒ 永不因时间失效）。
    modified: Option<SystemTime>,
    last_used: Instant,
}

/// P3 样本回收缓存：只活在磁盘线程里（⛔ 不跨线程、不加锁）。
struct SourceCache {
    entries: BTreeMap<PathBuf, CacheEntry>,
    config: StreamCacheConfig,
}

impl SourceCache {
    fn new(config: StreamCacheConfig) -> Self {
        Self {
            entries: BTreeMap::new(),
            config,
        }
    }

    /// 命中：`stat` 校验通过 ⇒ 刷新 `last_used` 并交出句柄；
    fn get_mut(&mut self, path: &Path, stats: &CacheStatsInner) -> Option<&mut PagedWav> {
        let entry = self.entries.get(path)?;
        let (len, modified) = (entry.len, entry.modified);
        let fresh = std::fs::metadata(path).ok().is_some_and(|metadata| {
            metadata.len() == len
                && match (metadata.modified().ok(), modified) {
                    (Some(now), Some(then)) => now == then,
                    (None, None) => true,
                    _ => false,
                }
        });
        if !fresh {
            self.entries.remove(path);
            stats.evictions.fetch_add(1, Ordering::Relaxed);
            stats.entries.store(self.entries.len(), Ordering::Relaxed);
            return None;
        }
        let entry = self.entries.get_mut(path)?;
        entry.last_used = Instant::now();
        Some(&mut entry.wav)
    }

    /// 存入（调用方已喂完、句柄不再被借用时调）：满了先按最旧淘汰。
    fn insert(&mut self, path: PathBuf, wav: PagedWav, stats: &CacheStatsInner) {
        let len = std::fs::metadata(&path).ok().map(|metadata| metadata.len());
        let modified = std::fs::metadata(&path)
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        let entry = CacheEntry {
            wav,
            len: len.unwrap_or(0),
            modified,
            last_used: Instant::now(),
        };
        while self.entries.len() >= self.config.max_entries.max(1) {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(path, _)| path.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
            stats.evictions.fetch_add(1, Ordering::Relaxed);
        }
        self.entries.insert(path, entry);
        stats.entries.store(self.entries.len(), Ordering::Relaxed);
    }

    /// 清闲置超时条目（每次作业开始时调一次）。
    fn sweep(&mut self, stats: &CacheStatsInner) {
        let timeout = Duration::from_secs(self.config.idle_timeout_secs);
        let now = Instant::now();
        let before = self.entries.len();
        self.entries
            .retain(|_, entry| now.duration_since(entry.last_used) <= timeout);
        let removed = before - self.entries.len();
        if removed > 0 {
            stats.evictions.fetch_add(removed as u64, Ordering::Relaxed);
        }
        stats.entries.store(self.entries.len(), Ordering::Relaxed);
    }
}

/// 触发声部时的选项（全部是帧数）。
#[derive(Clone, Copy, Debug)]
pub struct StreamOptions {
    /// 起音预载帧数（`ready()` 的门槛；0 ＝ 触发即就绪）。
    pub preload_frames: usize,
    /// 声部环容量（帧；实际槽数 = 帧 × 声道数，再向上取到 2 的幂）。
    pub ring_frames: usize,
    /// 磁盘线程每次喂环的块大小（⛔ 不得为 0，触发时钳到 ≥ 1）。
    pub chunk_frames: usize,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            preload_frames: DEFAULT_PRELOAD_FRAMES,
            ring_frames: DEFAULT_RING_FRAMES,
            chunk_frames: DEFAULT_CHUNK_FRAMES,
        }
    }
}

/// 磁盘线程的一项作业：把一个文件喂进一个声部的环。
struct StreamJob {
    state: Arc<VoiceState>,
    path: PathBuf,
    chunk_frames: usize,
}

/// 磁盘流式引擎：一条后台读盘线程，服务全部声部。
#[derive(Debug)]
pub struct StreamEngine {
    sender: Option<mpsc::Sender<StreamJob>>,
    shutdown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    cache_stats: Arc<CacheStatsInner>,
}

impl StreamEngine {
    /// 建引擎并起磁盘线程（线程起不来时退化：`trigger` 给恒静音声部）。
    #[must_use]
    pub fn new() -> Self {
        Self::with_cache_config(StreamCacheConfig::default())
    }

    /// 建引擎并起磁盘线程，样本回收缓存用给定配置（测试用小上限强制淘汰时用）。
    #[must_use]
    pub fn with_cache_config(config: StreamCacheConfig) -> Self {
        let (sender, receiver) = mpsc::channel::<StreamJob>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_shutdown = Arc::clone(&shutdown);
        let stats = Arc::new(CacheStatsInner::default());
        let thread_stats = Arc::clone(&stats);
        let thread = thread::Builder::new()
            .name("yeban-sfz-stream".to_owned())
            .spawn(move || disk_main(receiver, thread_shutdown, config, thread_stats))
            .ok();
        Self {
            sender: if thread.is_some() { Some(sender) } else { None },
            shutdown,
            thread,
            cache_stats: stats,
        }
    }

    /// 磁盘线程是否在跑（`false` ＝ 退化态，本引擎触发的声部恒静音）。
    #[must_use]
    pub fn is_thread_running(&self) -> bool {
        self.thread.is_some()
    }

    /// 样本回收缓存的读数快照（命中／未命中／淘汰／当前条目数）。
    #[must_use]
    pub fn cache_stats(&self) -> CacheStats {
        self.cache_stats.snapshot()
    }

    /// 触发一个声部：磁盘线程在后台读 `path`、按块喂环。
    #[must_use]
    pub fn trigger(&self, path: &Path, options: StreamOptions) -> StreamVoice {
        let state = Arc::new(VoiceState {
            ring: OnceLock::new(),
            ring_frames: options.ring_frames,
            channels: AtomicUsize::new(0),
            preload_frames: options.preload_frames,
            preloaded: AtomicBool::new(options.preload_frames == 0),
            eof: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            total_frames: AtomicU64::new(0),
            frames_read: AtomicU64::new(0),
            underrun_frames: AtomicU64::new(0),
        });
        let job = StreamJob {
            state: Arc::clone(&state),
            path: path.to_path_buf(),
            chunk_frames: options.chunk_frames.max(1),
        };
        let sent = self
            .sender
            .as_ref()
            .is_some_and(|sender| sender.send(job).is_ok());
        if !sent {
            state.fail();
        }
        StreamVoice { state }
    }
}

impl Default for StreamEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for StreamEngine {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.sender.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// 磁盘线程主循环：顺序喂作业，发送端丢了（引擎已 `Drop`）即退出。
fn disk_main(
    receiver: mpsc::Receiver<StreamJob>,
    shutdown: Arc<AtomicBool>,
    config: StreamCacheConfig,
    stats: Arc<CacheStatsInner>,
) {
    let mut cache = SourceCache::new(config);
    while let Ok(job) = receiver.recv() {
        if shutdown.load(Ordering::Acquire) {
            break;
        }
        feed_job(&job, &shutdown, &mut cache, &stats);
    }
}

/// 流式通路的声道数上限（台账 §15.5：只收 1/2 声道，>2 响亮拒绝）。
const MAX_STREAM_CHANNELS: usize = 2;

/// 喂环的块源：每次产出一块**交错**帧进 `out`（至多 `max_frames` 帧），
trait ChunkSource {
    fn next_chunk(
        &mut self,
        out: &mut [f32],
        max_frames: usize,
    ) -> Result<Option<usize>, DecodeError>;
    /// 声道数（块源构造时已知为 >0；流式解码腿首包解出前为 0，
    fn channels(&self) -> usize;
    /// 播完时的总帧数（喂环结束时写进声部状态；流式腿到 EOF 才知道）。
    fn final_total(&self) -> u64;
}

/// 整文件腿的块源（回落用）：整段交错 PCM 的滑动窗口。
struct WholeFileSource<'a> {
    pcm: &'a [f32],
    channels: usize,
    offset: usize,
}

impl ChunkSource for WholeFileSource<'_> {
    fn next_chunk(
        &mut self,
        out: &mut [f32],
        max_frames: usize,
    ) -> Result<Option<usize>, DecodeError> {
        let total_frames = self.pcm.len() / self.channels;
        let done_frames = self.offset / self.channels;
        if done_frames >= total_frames {
            return Ok(None);
        }
        let take = (total_frames - done_frames)
            .min(max_frames)
            .min(out.len() / self.channels);
        if take == 0 {
            return Ok(None);
        }
        let samples = take * self.channels;
        out[..samples].copy_from_slice(&self.pcm[self.offset..self.offset + samples]);
        self.offset += samples;
        Ok(Some(take))
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn final_total(&self) -> u64 {
        (self.pcm.len() / self.channels) as u64
    }
}

/// 按需读腿的块源：[`PagedWav`] 的帧窗口（位置无关，⛔ 不持有文件外状态）。
struct PagedSource<'a> {
    wav: &'a mut PagedWav,
    offset: u64,
}

impl ChunkSource for PagedSource<'_> {
    fn next_chunk(
        &mut self,
        out: &mut [f32],
        max_frames: usize,
    ) -> Result<Option<usize>, DecodeError> {
        let channels = self.wav.channels();
        let usable = max_frames.min(out.len() / channels) * channels;
        let n = self.wav.read_frames(self.offset, &mut out[..usable]);
        if n == 0 {
            return Ok(None);
        }
        self.offset += n as u64;
        Ok(Some(n))
    }

    fn channels(&self) -> usize {
        self.wav.channels()
    }

    fn final_total(&self) -> u64 {
        self.wav.frames()
    }
}

/// 流式解码腿的块源：[`StreamingDecoder`] 的交错输出**原样**通过
struct StreamedSource<'s> {
    decoder: StreamingDecoder<'s>,
    inter: Vec<f32>,
    inter_pos: usize,
    inter_len: usize,
    channels: usize,
}

impl<'s> StreamedSource<'s> {
    fn new(decoder: StreamingDecoder<'s>) -> Self {
        Self {
            decoder,
            inter: Vec::new(),
            inter_pos: 0,
            inter_len: 0,
            channels: 0,
        }
    }
}

impl ChunkSource for StreamedSource<'_> {
    fn next_chunk(
        &mut self,
        out: &mut [f32],
        max_frames: usize,
    ) -> Result<Option<usize>, DecodeError> {
        if self.inter_pos >= self.inter_len {
            if self.decoder.is_finished() {
                return Ok(None);
            }
            if self.inter.is_empty() {
                self.inter.resize(out.len().max(1) * 2, 0.0);
            }
            loop {
                let frames = self.decoder.fill(&mut self.inter)?;
                if frames > 0 {
                    let channels = self.decoder.channels().ok_or(DecodeError::EmptyStream)?;
                    if usize::from(channels) > MAX_STREAM_CHANNELS {
                        return Err(DecodeError::TooManyStreamChannels {
                            channels,
                            limit: MAX_STREAM_CHANNELS as u16,
                        });
                    }
                    self.channels = usize::from(channels);
                    self.inter_pos = 0;
                    self.inter_len = frames * self.channels;
                    break;
                }
                if self.decoder.is_finished() {
                    return Ok(None);
                }
                self.inter.resize(self.inter.len() * 2, 0.0);
            }
        }
        let available_frames = (self.inter_len - self.inter_pos) / self.channels.max(1);
        let take = available_frames
            .min(max_frames)
            .min(out.len() / self.channels.max(1));
        if take == 0 {
            return Ok(None);
        }
        let samples = take * self.channels;
        out[..samples].copy_from_slice(&self.inter[self.inter_pos..self.inter_pos + samples]);
        self.inter_pos += samples;
        Ok(Some(take))
    }

    fn channels(&self) -> usize {
        self.channels
    }

    fn final_total(&self) -> u64 {
        self.decoder.decoded_frames()
    }
}

/// 喂环循环的公共骨架：取消／关停检查、环满退让、预载闩、EOF 旗全部共用；
fn feed_loop(
    job: &StreamJob,
    shutdown: &AtomicBool,
    initial_total: Option<u64>,
    source: &mut dyn ChunkSource,
) -> Result<(), DecodeError> {
    let state = &job.state;
    if let Some(total) = initial_total {
        state.total_frames.store(total, Ordering::Release);
    }
    if source.channels() > 0 {
        state.open_ring(source.channels());
    }
    let mut scratch = vec![0.0_f32; job.chunk_frames * MAX_STREAM_CHANNELS];
    let mut published = 0u64;
    loop {
        if state.cancelled.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(frames) = source.next_chunk(&mut scratch, job.chunk_frames)? else {
            break;
        };
        if frames == 0 {
            break;
        }
        let channels = source.channels();
        if state.ring.get().is_none() {
            state.open_ring(channels);
        }
        let ring = state.ring.get().expect("open_ring 后环必已建");
        let samples = frames * channels;
        let mut written_samples = 0usize;
        while written_samples < samples {
            if state.cancelled.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) {
                return Ok(());
            }
            let free_frames = ring.free() / channels;
            if free_frames == 0 {
                thread::sleep(RING_FULL_BACKOFF);
                continue;
            }
            let want = (samples - written_samples).min(free_frames * channels);
            let written = ring.write(&scratch[written_samples..written_samples + want]);
            if written == 0 {
                thread::sleep(RING_FULL_BACKOFF);
                continue;
            }
            written_samples += written;
            published += (written / channels) as u64;
            if published >= state.preload_frames as u64 {
                state.preloaded.store(true, Ordering::Release);
            }
        }
    }
    state
        .total_frames
        .store(source.final_total(), Ordering::Release);
    state.preloaded.store(true, Ordering::Release);
    state.eof.store(true, Ordering::Release);
    Ok(())
}

/// 把一个文件喂进一个声部的环：按后缀分腿（P3），失败时声部恒静音。
fn feed_job(
    job: &StreamJob,
    shutdown: &AtomicBool,
    cache: &mut SourceCache,
    stats: &CacheStatsInner,
) {
    let state = &job.state;
    cache.sweep(stats);
    if is_plain_wav_suffix(&job.path) {
        if let Some(wav) = cache.get_mut(&job.path, stats) {
            stats.hits.fetch_add(1, Ordering::Relaxed);
            if wav.channels() > MAX_STREAM_CHANNELS {
                state.fail();
                return;
            }
            let total = wav.frames();
            let mut source = PagedSource { wav, offset: 0 };
            let _ = feed_loop(job, shutdown, Some(total), &mut source);
            return;
        }
        stats.misses.fetch_add(1, Ordering::Relaxed);
        match PagedWav::open(&job.path) {
            Ok(mut wav) => {
                if wav.channels() > MAX_STREAM_CHANNELS {
                    state.fail();
                    return;
                }
                let total = wav.frames();
                let mut source = PagedSource {
                    wav: &mut wav,
                    offset: 0,
                };
                let _ = feed_loop(job, shutdown, Some(total), &mut source);
                cache.insert(job.path.clone(), wav, stats);
            }
            Err(_) => feed_whole(job, shutdown),
        }
        return;
    }
    match StreamingDecoder::open_path(&job.path, &DecodeOptions::default()) {
        Ok(decoder) => {
            let mut source = StreamedSource::new(decoder);
            if feed_loop(job, shutdown, None, &mut source).is_err() {
                state.fail();
            }
        }
        Err(_) => {
            state.fail();
        }
    }
}

/// 回落整文件腿（P2 原行为）：整文件解码后分块喂环，读不到即失败＋已播完。
fn feed_whole(job: &StreamJob, shutdown: &AtomicBool) {
    let state = &job.state;
    let reading = match read_sample_file(&job.path) {
        Ok(reading) => reading,
        Err(_) => {
            state.fail();
            return;
        }
    };
    let total = reading.frames;
    let mut source = WholeFileSource {
        pcm: &reading.pcm,
        channels: usize::from(reading.channels),
        offset: 0,
    };
    let _ = feed_loop(job, shutdown, Some(total), &mut source);
}

/// 收集预载源文件：去重（同一文件多区域只列一次）、按路径排序（确定性）。
fn collect_sources(
    sfz_path: &Path,
    instrument: &Instrument<'_>,
    wanted: Option<&DemandLoadFilter>,
) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for region in instrument.regions() {
        if let Some(filter) = wanted
            && !filter.wants(region)
        {
            continue;
        }
        if region.is_builtin_silence() {
            continue;
        }
        let sample = region.sample_path();
        if sample.trim().is_empty() {
            continue;
        }
        let resolved = match resolve_sample_path(sfz_path, &sample) {
            Ok(resolved) => resolved,
            Err(_) => continue,
        };
        if seen.insert(resolved.clone()) {
            out.push(resolved);
        }
    }
    out
}

/// 预览预载源：本谱子会用到的区域的样本文件（去重、路径排序）。
#[must_use]
pub fn preview_sources(
    sfz_path: &Path,
    instrument: &Instrument<'_>,
    filter: &DemandLoadFilter,
) -> Vec<PathBuf> {
    let filter = filter.with_cc_seeds(instrument.cc_defaults());
    collect_sources(sfz_path, instrument, Some(&filter))
}

/// 实时预载源：整件乐器的样本文件（去重、路径排序），不看谱子。
#[must_use]
pub fn realtime_sources(sfz_path: &Path, instrument: &Instrument<'_>) -> Vec<PathBuf> {
    collect_sources(sfz_path, instrument, None)
}

/// dB 转线性增益（与 `yeban-dsp` 的 `db_to_gain` **同一条公式**，
fn db_to_gain(db: f32) -> f32 {
    if db <= -120.0 {
        0.0
    } else {
        (db / 6.020_6).exp2()
    }
}

/// 池内一条声部：流式声部＋触发时 `VoicePool` 给的句柄（代数随槽位走）。
#[derive(Debug)]
struct PoolVoice {
    voice: StreamVoice,
    handle: VoiceHandle,
}

/// P3 流式声部池：`VoicePool`（分配／窃取／退役淡出）＋ [`StreamEngine`]
#[derive(Debug)]
pub struct StreamingVoicePool {
    pool: VoicePool,
    engine: StreamEngine,
    voices: Vec<Option<PoolVoice>>,
    scratch: Vec<f32>,
}

impl StreamingVoicePool {
    /// 建池：`capacity` 个槽位、`sample_rate` 定 3 ms 淡出长度、
    pub fn new(capacity: usize, sample_rate: f32, scratch_frames: usize) -> Result<Self, SfzError> {
        Self::with_cache_config(
            capacity,
            sample_rate,
            scratch_frames,
            StreamCacheConfig::default(),
        )
    }

    /// 建池（样本回收缓存用给定配置；测试用小上限强制淘汰时用）。
    pub fn with_cache_config(
        capacity: usize,
        sample_rate: f32,
        scratch_frames: usize,
        cache_config: StreamCacheConfig,
    ) -> Result<Self, SfzError> {
        let pool = VoicePool::new(capacity, sample_rate)?;
        let capacity = pool.capacity();
        Ok(Self {
            pool,
            engine: StreamEngine::with_cache_config(cache_config),
            voices: (0..capacity).map(|_| None).collect(),
            scratch: vec![0.0_f32; scratch_frames.max(1) * MAX_STREAM_CHANNELS],
        })
    }

    /// 池容量（槽位数）。
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.pool.capacity()
    }

    /// 当前在场声部数。
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.pool.active_count()
    }

    /// 样本回收缓存的读数快照（透传引擎）。
    #[must_use]
    pub fn cache_stats(&self) -> CacheStats {
        self.engine.cache_stats()
    }

    /// 触发一个声部：池分配槽位（满时窃取并丢弃被窃者的流），
    #[must_use]
    pub fn trigger(
        &mut self,
        note: u8,
        velocity: u8,
        level_db: f32,
        path: &Path,
        options: StreamOptions,
    ) -> NoteOnOutcome {
        let outcome = self.pool.note_on(note, velocity, level_db);
        if let Some(victim) = outcome.victim() {
            self.voices[victim.index as usize].take();
        }
        let started = outcome.started();
        let voice = self.engine.trigger(path, options);
        self.voices[started.index as usize] = Some(PoolVoice {
            voice,
            handle: started,
        });
        outcome
    }

    /// 槽位声部是否就绪（`ready()`；句柄失效或槽位已换主时返回 `None`）。
    #[must_use]
    pub fn voice_ready(&self, handle: VoiceHandle) -> Option<bool> {
        let pool_voice = self.voices.get(handle.index as usize)?.as_ref()?;
        if pool_voice.handle != handle {
            return None;
        }
        Some(pool_voice.voice.ready())
    }

    /// note-off：进 Release 阶段并开始 3 ms 退役淡出（`retire`）。
    pub fn note_off(&mut self, handle: VoiceHandle) -> Result<(), SfzError> {
        self.pool.note_off(handle)?;
        self.pool.retire(handle)?;
        Ok(())
    }

    /// 改槽位电平（透传 `VoicePool::set_level`）。
    pub fn set_level(&mut self, handle: VoiceHandle, level_db: f32) -> Result<(), SfzError> {
        self.pool.set_level(handle, level_db)
    }

    /// 渲染一块：全部在场声部按电平＋包络增益求和进 `out`（立体声交错）。
    pub fn render_block(&mut self, out: &mut [f32]) {
        let scratch_len = self.scratch.len();
        for chunk in out.chunks_mut(scratch_len) {
            for slot in chunk.iter_mut() {
                *slot = 0.0;
            }
            let frames = chunk.len() / MAX_STREAM_CHANNELS;
            if frames == 0 {
                break;
            }
            let fade = self.pool.steal_fade();
            let fade_samples = fade.samples();
            for index in 0..self.voices.len() {
                let Some(pool_voice) = &self.voices[index] else {
                    continue;
                };
                let Some(info) = self.pool.voice_at(index) else {
                    continue;
                };
                if !info.active {
                    continue;
                }
                let channels = pool_voice.voice.channels();
                if channels == 0 {
                    continue;
                }
                let read = pool_voice
                    .voice
                    .read_block(&mut self.scratch[..frames * channels]);
                let _ = read;
                let level = db_to_gain(info.level_db);
                if level == 0.0 {
                    continue;
                }
                for frame in 0..frames {
                    let envelope = if info.retiring {
                        let elapsed =
                            fade_samples.saturating_sub(info.fade_remaining) + frame as u32;
                        fade.gain_at(elapsed)
                    } else if info.fade_in_remaining > 0 {
                        let remaining = info.fade_in_remaining.saturating_sub(frame as u32);
                        fade.gain_at(remaining)
                    } else {
                        1.0
                    };
                    let gain = level * envelope;
                    if channels == 1 {
                        let sample = self.scratch[frame] * gain;
                        chunk[frame * 2] += sample;
                        chunk[frame * 2 + 1] += sample;
                    } else {
                        chunk[frame * 2] += self.scratch[frame * 2] * gain;
                        chunk[frame * 2 + 1] += self.scratch[frame * 2 + 1] * gain;
                    }
                }
            }
            self.pool.process(frames as u32);
            self.reap_finished();
        }
    }

    /// 回收扫描（每块结束时）：被 `process` 回收的槽位清流；
    fn reap_finished(&mut self) {
        for index in 0..self.voices.len() {
            let (handle, finished) = match &self.voices[index] {
                Some(pool_voice) => (pool_voice.handle, pool_voice.voice.is_finished()),
                None => continue,
            };
            match self.pool.voice_at(index) {
                None => {
                    self.voices[index].take();
                }
                Some(info) if !info.active => {
                    self.voices[index].take();
                }
                Some(info) if finished && !info.retiring => {
                    let _ = self.pool.finish(handle);
                    self.voices[index].take();
                }
                _ => {}
            }
        }
    }
}
