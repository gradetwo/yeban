//! ⭐ ⭐ **发布装载的后台线程**（CODE_AUDIT_REPORT P0-7；L-03 全异步化）：把 SFZ

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc::{Receiver, Sender, channel},
};

use yeban_engine::audio_clip::{AudioClipTransformKey, AudioPcm};
use yeban_engine::sfz_instrument::SfzPlan;
use yeban_model::{AssetHash, EntityId};

use crate::audio_inject::DecodeOutcome;
use crate::sfz_load::{SfzLoadError, SfzLoadGeneration};

/// 常驻工作线程数（L-03：启动期一次性创建；其中一条起不来 ⇒ 剩一条继续）。
const RESIDENT_WORKER_THREADS: usize = 2;

/// 一件后台工作的**键**（去重与"在飞"判定的单位）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArmJobKey {
    /// SFZ 摊平：轨＋缓存键（解析后路径＋八度覆盖后缀）＋采样率位型。
    Sfz {
        /// 轨。
        track: EntityId,
        /// 缓存键（与 `SfzPlanCache` 的键逐字相同）。
        key: String,
        /// 引擎采样率位型（`f32::to_bits`）。
        hz_bits: u32,
    },
    /// 音频解码：素材哈希＋目标采样率。
    Audio {
        /// 素材哈希。
        hash: AssetHash,
        /// 目标采样率（快照率）。
        target_rate: u32,
    },
    /// 音频片段弹性变换：精确的素材/源区间/参数键（后台预渲染，主线程不再同步跑 DSP）。
    AudioTransform {
        /// 精确变换键。
        key: AudioClipTransformKey,
    },
    /// 冻结轨离线烘焙：轨＋逐轨缓存键（避免 60Hz 心跳主线程阻塞离线渲染）。
    #[cfg(feature = "in-process-mcp")]
    FreezeBake {
        /// 目标轨。
        track: EntityId,
        /// 逐轨缓存键。
        cache_key: String,
    },
    /// CLAP 外部插件后台装载。
    ClapEffect {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
    },
    /// VST3 外部插件后台装载。
    Vst3Effect {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
    },
    /// CLAP 外部乐器后台装载。
    ClapInstrument {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
    },
    /// VST3 外部乐器后台装载。
    Vst3Instrument {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
    },
}

/// 交给 worker 的一件工作（纯数据，`Send`）。
pub enum ArmJob {
    /// 解码一份 SFZ（路径已在主线程解析完毕）。
    Sfz {
        /// 轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率位型。
        hz_bits: u32,
        /// 原始采样器路径串（用于同步预热 UI 侧 `bridge::sampler_display` 缓存）。
        raw_path: String,
        /// 解析后的 SFZ 文件路径。
        resolved: PathBuf,
        /// 引擎采样率。
        hz: f32,
        /// 八度覆盖（半音；随项收集，与同步管线同一口径）。
        octave_override: Option<i32>,
        /// 代际取消令牌（L-03）：派发时该轨计数器的当前值；解码每个样本前
        generation: SfzLoadGeneration,
    },
    /// 解码一份音频素材的字节（字节已在主线程从资产来源取好）。
    Audio {
        /// 素材哈希。
        hash: AssetHash,
        /// 目标采样率。
        target_rate: u32,
        /// 素材字节。
        bytes: Vec<u8>,
    },
    /// 按精确键渲染一段弹性变换 PCM（源 PCM 已由后台解码并缓存）。
    AudioTransform {
        /// 精确变换键。
        key: AudioClipTransformKey,
        /// 源素材 PCM（`Arc` 样本共享，克隆开销常数）。
        pcm: AudioPcm,
    },
    /// 冻结轨离线烘焙（后台工作线程运行，消除主线程数秒假死）。
    #[cfg(feature = "in-process-mcp")]
    FreezeBake {
        /// 目标轨。
        track: EntityId,
        /// 逐轨缓存键。
        cache_key: String,
        /// 工程快照。
        project: Box<yeban_model::YebanProjectV1>,
        /// 工程落盘路径（用于相对路径解析）。
        project_path: PathBuf,
        /// 当前时间戳（毫秒）。
        now_ms: u64,
        /// 会话 CAS 音频素材字节表（`Arc` 共享，多轨并发烘焙零克隆）。
        assets: Arc<BTreeMap<AssetHash, Vec<u8>>>,
    },
    /// CLAP 插件动态库加载、实例化与激活（后台工作线程运行，消除 UI 线程卡死）。
    ClapEffect {
        /// 效果器规格。
        spec: crate::clap_live::ClapEffectSpec,
        /// 引擎采样率。
        sample_rate: u32,
    },
    /// VST3 插件实时宿主进程启动（后台工作线程运行，消除 UI 线程卡死）。
    Vst3Effect {
        /// 效果器规格。
        spec: crate::vst3_live::Vst3EffectSpec,
        /// 引擎采样率。
        sample_rate: u32,
    },
    /// CLAP 外部乐器动态库加载、实例化与激活（后台工作线程运行）。
    ClapInstrument {
        /// 乐器规格。
        spec: crate::clap_live::ClapEffectSpec,
        /// 引擎采样率。
        sample_rate: u32,
    },
    /// VST3 外部乐器加载、实例化与激活（后台工作线程运行）。
    Vst3Instrument {
        /// 乐器规格。
        spec: crate::vst3_live::Vst3InstrumentSpec,
        /// 引擎采样率。
        sample_rate: u32,
    },
}

impl ArmJob {
    /// 这件工作的键。
    #[must_use]
    pub fn key(&self) -> ArmJobKey {
        match self {
            Self::Sfz {
                track,
                key,
                hz_bits,
                ..
            } => ArmJobKey::Sfz {
                track: *track,
                key: key.clone(),
                hz_bits: *hz_bits,
            },
            Self::Audio {
                hash, target_rate, ..
            } => ArmJobKey::Audio {
                hash: hash.clone(),
                target_rate: *target_rate,
            },
            Self::AudioTransform { key, .. } => ArmJobKey::AudioTransform { key: key.clone() },
            #[cfg(feature = "in-process-mcp")]
            Self::FreezeBake {
                track, cache_key, ..
            } => ArmJobKey::FreezeBake {
                track: *track,
                cache_key: cache_key.clone(),
            },
            Self::ClapEffect { spec, sample_rate } => ArmJobKey::ClapEffect {
                track: spec.track,
                key: spec.key.clone(),
                sample_rate: *sample_rate,
            },
            Self::Vst3Effect { spec, sample_rate } => ArmJobKey::Vst3Effect {
                track: spec.track,
                key: spec.key.clone(),
                sample_rate: *sample_rate,
            },
            Self::ClapInstrument { spec, sample_rate } => ArmJobKey::ClapInstrument {
                track: spec.track,
                key: spec.key.clone(),
                sample_rate: *sample_rate,
            },
            Self::Vst3Instrument { spec, sample_rate } => ArmJobKey::Vst3Instrument {
                track: spec.track,
                key: spec.key.clone(),
                sample_rate: *sample_rate,
            },
        }
    }
}

/// worker 交回的一件结果（与 [`ArmJob`] 一一对应）。
pub enum ArmOutcome {
    /// SFZ 摊平结果（成功 = 摊平表；失败 = 原始错误，⛔ 不吞）。
    Sfz {
        /// 轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率位型。
        hz_bits: u32,
        /// 解码结果（`SfzPlan` 较大 ⇒ 装箱过通道，⛔ 不让枚举体积被它撑大）。
        result: Result<Box<SfzPlan>, SfzLoadError>,
    },
    /// 音频解码结果（定形产物／形状拒绝／解码失败，见 [`DecodeOutcome`]）。
    Audio {
        /// 素材哈希。
        hash: AssetHash,
        /// 目标采样率。
        target_rate: u32,
        /// 解码结果。
        outcome: DecodeOutcome,
    },
    /// 音频片段弹性变换结果（成功 = 可直接注入的快照 PCM）。
    AudioTransform {
        /// 精确变换键。
        key: AudioClipTransformKey,
        /// 渲染结果或逐字错误。
        result: Result<Arc<AudioPcm>, String>,
    },
    /// 冻结轨离线烘焙结果。
    #[cfg(feature = "in-process-mcp")]
    FreezeBake {
        /// 目标轨。
        track: EntityId,
        /// 逐轨缓存键。
        cache_key: String,
        /// 烘焙 PCM ＋ 预计算摘要，或错误原因。
        result: Result<(yeban_engine::snapshot::FrozenAudio, String), String>,
    },
    /// CLAP 插件装载结果。
    ClapEffect {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
        /// 已激活的 CLAP 实例或错误文本。
        result: Result<crate::clap_live::LiveClap, String>,
    },
    /// VST3 插件装载结果。
    Vst3Effect {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
        /// 已激活的 VST3 实例或错误文本。
        result: Result<crate::vst3_live::LiveVst3, String>,
    },
    /// CLAP 外部乐器装载结果。
    ClapInstrument {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
        /// 已激活的 CLAP 乐器实例或错误文本。
        result: Result<crate::clap_live::LiveClapInstrument, String>,
    },
    /// VST3 外部乐器装载结果。
    Vst3Instrument {
        /// 目标轨。
        track: EntityId,
        /// 缓存键。
        key: String,
        /// 引擎采样率。
        sample_rate: u32,
        /// 已激活的 VST3 乐器实例或错误文本。
        result: Result<crate::vst3_live::LiveVst3Instrument, String>,
    },
}

/// 一件工作的**失败形态**（worker panic 时用；文本如实说是内部失败，⛔ 不伪装）。
fn failure_outcome(job: &ArmJob) -> ArmOutcome {
    match job {
        ArmJob::Sfz {
            track,
            key,
            hz_bits,
            ..
        } => ArmOutcome::Sfz {
            track: *track,
            key: key.clone(),
            hz_bits: *hz_bits,
            result: Err(SfzLoadError::Parse(
                "后台解码线程内部失败（panic 已被拦下并转为本错误）".to_owned(),
            )),
        },
        ArmJob::Audio {
            hash, target_rate, ..
        } => ArmOutcome::Audio {
            hash: hash.clone(),
            target_rate: *target_rate,
            outcome: DecodeOutcome::Failed(
                "后台解码线程内部失败（panic 已被拦下并转为本错误）".to_owned(),
            ),
        },
        ArmJob::AudioTransform { key, .. } => ArmOutcome::AudioTransform {
            key: key.clone(),
            result: Err(
                "background audio transform worker panicked (converted to error)".to_owned(),
            ),
        },
        #[cfg(feature = "in-process-mcp")]
        ArmJob::FreezeBake {
            track, cache_key, ..
        } => ArmOutcome::FreezeBake {
            track: *track,
            cache_key: cache_key.clone(),
            result: Err(crate::tr!(
                "后台冻结烘焙线程内部失败（panic 已被拦下并转为本错误）"
            )),
        },
        ArmJob::ClapEffect { spec, sample_rate } => ArmOutcome::ClapEffect {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(crate::tr!(
                "后台 CLAP 装载线程内部失败（panic 已被拦下并转为本错误）"
            )),
        },
        ArmJob::Vst3Effect { spec, sample_rate } => ArmOutcome::Vst3Effect {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(crate::tr!(
                "后台 VST3 装载线程内部失败（panic 已被拦下并转为本错误）"
            )),
        },
        ArmJob::ClapInstrument { spec, sample_rate } => ArmOutcome::ClapInstrument {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(crate::tr!(
                "后台 CLAP 乐器装载线程内部失败（panic 已被拦下并转为本错误）"
            )),
        },
        ArmJob::Vst3Instrument { spec, sample_rate } => ArmOutcome::Vst3Instrument {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(crate::tr!(
                "后台 VST3 乐器装载线程内部失败（panic 已被拦下并转为本错误）"
            )),
        },
    }
}

/// 线程不可用时的响亮失败结果（L-03）：解码**未执行**，错误经既有通道回主线程。
fn unavailable_outcome(job: &ArmJob) -> ArmOutcome {
    match job {
        ArmJob::Sfz {
            track,
            key,
            hz_bits,
            ..
        } => ArmOutcome::Sfz {
            track: *track,
            key: key.clone(),
            hz_bits: *hz_bits,
            result: Err(SfzLoadError::Read(
                "后台装载线程不可用，SFZ 解码未执行（工作线程启动失败或已退出）".to_owned(),
            )),
        },
        ArmJob::Audio {
            hash, target_rate, ..
        } => ArmOutcome::Audio {
            hash: hash.clone(),
            target_rate: *target_rate,
            outcome: DecodeOutcome::Failed(
                "后台装载线程不可用，音频解码未执行（工作线程启动失败或已退出）".to_owned(),
            ),
        },
        ArmJob::AudioTransform { key, .. } => ArmOutcome::AudioTransform {
            key: key.clone(),
            result: Err(
                "background loader worker unavailable; audio transform was not executed".to_owned(),
            ),
        },
        #[cfg(feature = "in-process-mcp")]
        ArmJob::FreezeBake {
            track, cache_key, ..
        } => ArmOutcome::FreezeBake {
            track: *track,
            cache_key: cache_key.clone(),
            result: Err(
                "后台装载线程不可用，冻结烘焙未执行（工作线程启动失败或已退出）".to_owned(),
            ),
        },
        ArmJob::ClapEffect { spec, sample_rate } => ArmOutcome::ClapEffect {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(
                "后台装载线程不可用，CLAP 装载未执行（工作线程启动失败或已退出）".to_owned(),
            ),
        },
        ArmJob::Vst3Effect { spec, sample_rate } => ArmOutcome::Vst3Effect {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(
                "后台装载线程不可用，VST3 装载未执行（工作线程启动失败或已退出）".to_owned(),
            ),
        },
        ArmJob::ClapInstrument { spec, sample_rate } => ArmOutcome::ClapInstrument {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(
                "后台装载线程不可用，CLAP 乐器装载未执行（工作线程启动失败或已退出）".to_owned(),
            ),
        },
        ArmJob::Vst3Instrument { spec, sample_rate } => ArmOutcome::Vst3Instrument {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate: *sample_rate,
            result: Err(
                "后台装载线程不可用，VST3 乐器装载未执行（工作线程启动失败或已退出）".to_owned(),
            ),
        },
    }
}

/// 执行一件工作（worker 线程专用，⛔ 不在主线程调用 —— L-03 已删除内联退路）。
fn run_job(job: ArmJob) -> ArmOutcome {
    match job {
        ArmJob::Sfz {
            track,
            key,
            hz_bits,
            raw_path,
            resolved,
            hz,
            octave_override,
            generation,
        } => {
            if generation.is_cancelled() {
                return ArmOutcome::Sfz {
                    track,
                    key,
                    hz_bits,
                    result: Err(SfzLoadError::Cancelled(
                        "SFZ 装载已被新请求取代（代际已前进）".to_owned(),
                    )),
                };
            }
            let result = crate::sfz_load::decode_sfz_plan_with_override_and_generation(
                &resolved,
                hz,
                octave_override,
                &generation,
            )
            .map(|(plan, _report)| Box::new(plan));
            if result.is_ok() {
                crate::bridge::prewarm_sampler_display(&raw_path, octave_override);
            }
            ArmOutcome::Sfz {
                track,
                key,
                hz_bits,
                result,
            }
        }
        ArmJob::Audio {
            hash,
            target_rate,
            bytes,
        } => ArmOutcome::Audio {
            hash: hash.clone(),
            target_rate,
            outcome: crate::audio_inject::decode_and_shape(&hash, &bytes, target_rate),
        },
        ArmJob::AudioTransform { key, pcm } => ArmOutcome::AudioTransform {
            key: key.clone(),
            result: yeban_engine::audio_clip::render_transformed_for_key(&pcm, &key)
                .map_err(|error| error.to_string()),
        },
        #[cfg(feature = "in-process-mcp")]
        ArmJob::FreezeBake {
            track,
            cache_key,
            project,
            project_path,
            now_ms,
            assets,
        } => ArmOutcome::FreezeBake {
            track,
            cache_key,
            result: crate::freeze_bake::bake_frozen_track(
                &project,
                track,
                &project_path,
                now_ms,
                &assets,
            )
            .map(|audio| {
                let digest = crate::freeze_bake::frozen_audio_digest(&audio);
                (audio, digest)
            })
            .map_err(|error| error.to_string()),
        },
        ArmJob::ClapEffect { spec, sample_rate } => ArmOutcome::ClapEffect {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate,
            result: crate::clap_live::load_clap_effect(&spec, sample_rate),
        },
        ArmJob::Vst3Effect { spec, sample_rate } => ArmOutcome::Vst3Effect {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate,
            result: crate::vst3_live::load_vst3_effect(&spec, sample_rate),
        },
        ArmJob::ClapInstrument { spec, sample_rate } => ArmOutcome::ClapInstrument {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate,
            result: crate::clap_live::load_clap_instrument(&spec, sample_rate),
        },
        ArmJob::Vst3Instrument { spec, sample_rate } => ArmOutcome::Vst3Instrument {
            track: spec.track,
            key: spec.key.clone(),
            sample_rate,
            result: crate::vst3_live::load_vst3_instrument(&spec, sample_rate),
        },
    }
}

/// 一条常驻工作线程的主循环（每条线程独占无锁 `Receiver`，避免持锁阻塞 `recv`）。
fn worker_loop(job_receiver: Receiver<ArmJob>, outcome_sender: Sender<ArmOutcome>) {
    while let Ok(job) = job_receiver.recv() {
        let fallback = failure_outcome(&job);
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_job(job)))
        {
            Ok(outcome) => outcome,
            Err(_panic) => {
                eprintln!("[yeban-app] 后台装载线程拦下一件解码 panic");
                fallback
            }
        };
        if outcome_sender.send(outcome).is_err() {
            break;
        }
    }
}

/// ⭐ 宿主私有的后台装载线程（L-03：启动期常驻 1–2 条、任务队列、代际取消）。
pub struct ArmWorker {
    /// 每条常驻工作线程各自独立的工作通道发送端（空 = 线程不可用 ⇒ 派发改走响亮失败）。
    job_senders: Vec<Sender<ArmJob>>,
    /// 轮询派发游标（在多条独立 worker 通道间均衡派发）。
    next_worker: usize,
    /// 常驻工作线程句柄，[`Drop`] 时断开通道后丢弃（detach），不阻塞进程退出。
    worker_handles: Vec<std::thread::JoinHandle<()>>,
    /// 结果通道接收端。
    outcome_receiver: Receiver<ArmOutcome>,
    /// 结果通道发送端（`new` 时建对，克隆一份给每条工作线程）。
    outcome_sender: Sender<ArmOutcome>,
    /// 已派发、结果还没收走的工作键。
    in_flight: BTreeSet<ArmJobKey>,
    /// 线程不可用时当场产生的响亮失败结果暂存（下一次 `drain` 立即可取）。
    unavailable_done: Vec<ArmOutcome>,
    /// 工作线程是否可用（启动期至少起了一条常驻线程；通道断裂 ⇒ 假，终态）。
    worker_available: bool,
    /// 实际起来的常驻工作线程数（1–2；0 ⇒ 不可用）。
    worker_threads: usize,
    /// 每轨一个的代际计数器（L-03）：派发该轨新 SFZ 请求时 +1。
    sfz_load_generation: BTreeMap<EntityId, Arc<AtomicU64>>,
}

impl Drop for ArmWorker {
    fn drop(&mut self) {
        // 先清空全部发送端，使每条工作线程的 `recv()` 立即收到断开信号退出。
        self.job_senders.clear();
        // 不在这里 join：EngineHost 可能在 thread_local 析构（录音/输入监听槽）时
        // 才 drop，此时 join 会触发 std 的 "threads should not terminate unexpectedly"。
        // 丢弃 JoinHandle 即 detach；worker 已收到断开信号，会自行退出。
        self.worker_handles.clear();
    }
}

impl Default for ArmWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl ArmWorker {
    /// 新 worker：**启动期一次性创建常驻工作线程**（L-03）。
    #[must_use]
    pub fn new() -> Self {
        let (outcome_sender, outcome_receiver) = channel();
        let mut worker = Self {
            job_senders: Vec::with_capacity(RESIDENT_WORKER_THREADS),
            next_worker: 0,
            worker_handles: Vec::with_capacity(RESIDENT_WORKER_THREADS),
            outcome_receiver,
            outcome_sender,
            in_flight: BTreeSet::new(),
            unavailable_done: Vec::new(),
            worker_available: false,
            worker_threads: 0,
            sfz_load_generation: BTreeMap::new(),
        };
        worker.spawn_resident_threads();
        worker
    }

    /// 拉起常驻工作线程（启动期调用；每条独立 channel，能起几条就几条，⛔ 不为起不来的重试）。
    fn spawn_resident_threads(&mut self) {
        for index in 0..RESIDENT_WORKER_THREADS {
            let (job_sender, job_receiver) = channel::<ArmJob>();
            let outcome_sender = self.outcome_sender.clone();
            match std::thread::Builder::new()
                .name(format!("yeban-arm-{index}"))
                .spawn(move || worker_loop(job_receiver, outcome_sender))
            {
                Ok(handle) => {
                    self.job_senders.push(job_sender);
                    self.worker_handles.push(handle);
                }
                Err(error) => {
                    eprintln!(
                        "[yeban-app] 后台装载线程 yeban-arm-{index} 启动失败（{error}），剩余线程继续工作"
                    );
                }
            }
        }
        self.worker_threads = self.job_senders.len();
        if self.worker_threads > 0 {
            self.worker_available = true;
        } else {
            eprintln!(
                "[yeban-app] 后台装载线程全部启动失败，解码改走响亮失败（发布不挂死，⛔ 不内联执行）"
            );
        }
    }

    /// 工作线程是否可用（启动期至少起了一条常驻线程）。
    #[must_use]
    pub fn worker_available(&self) -> bool {
        self.worker_available
    }

    /// 常驻工作线程数（L-03：启动期创建 1–2 条）。
    #[must_use]
    pub fn worker_threads(&self) -> usize {
        self.worker_threads
    }

    /// 为该轨取一份新的代际令牌（L-03）：计数器 +1，旧请求即被取消。
    #[must_use]
    pub fn next_sfz_generation(&mut self, track: EntityId) -> SfzLoadGeneration {
        let counter = self
            .sfz_load_generation
            .entry(track)
            .or_insert_with(|| Arc::new(AtomicU64::new(0)));
        let generation = counter.fetch_add(1, Ordering::SeqCst) + 1;
        SfzLoadGeneration::new(Arc::clone(counter), generation)
    }

    /// 这件工作是否已在飞（已派发、结果未收走）。
    #[must_use]
    pub fn in_flight(&self, key: &ArmJobKey) -> bool {
        self.in_flight.contains(key)
    }

    /// 是否有任何后台装载任务正在执行。
    #[must_use]
    pub fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// 派发一件工作。线程不可用 ⇒ 当场产生响亮失败结果（下一次 `drain`
    pub fn dispatch(&mut self, job: ArmJob) {
        let key = job.key();
        if !self.worker_available {
            eprintln!(
                "[yeban-app] 后台装载线程不可用，{key:?} 未执行（改走响亮失败，⛔ 不阻塞主线程）"
            );
            self.unavailable_done.push(unavailable_outcome(&job));
            return;
        }
        if self.job_senders.is_empty() {
            self.unavailable_done.push(unavailable_outcome(&job));
            return;
        }
        let mut pending = job;
        while !self.job_senders.is_empty() {
            let idx = self.next_worker % self.job_senders.len();
            self.next_worker = idx.wrapping_add(1);
            match self.job_senders[idx].send(pending) {
                Ok(()) => {
                    self.in_flight.insert(key);
                    return;
                }
                Err(error) => {
                    self.job_senders.swap_remove(idx);
                    self.worker_threads = self.job_senders.len();
                    pending = error.0;
                }
            }
        }
        eprintln!(
            "[yeban-app] 后台装载通道全部断裂，{key:?} 未执行（改走响亮失败，⛔ 不阻塞主线程）"
        );
        self.worker_available = false;
        self.worker_threads = 0;
        self.in_flight.clear();
        self.unavailable_done.push(unavailable_outcome(&pending));
    }

    /// 收走全部已就绪的结果（非阻塞）。在飞集合同步清掉对应键。
    pub fn drain(&mut self) -> Vec<ArmOutcome> {
        let mut outcomes = std::mem::take(&mut self.unavailable_done);
        loop {
            match self.outcome_receiver.try_recv() {
                Ok(outcome) => outcomes.push(outcome),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if !self.in_flight.is_empty() {
                        eprintln!(
                            "[yeban-app] 后台装载通道断裂，{} 件在飞工作将由后续发布重新派发",
                            self.in_flight.len()
                        );
                        self.in_flight.clear();
                        self.job_senders.clear();
                        self.worker_available = false;
                        self.worker_threads = 0;
                    }
                    break;
                }
            }
        }
        for outcome in &outcomes {
            self.in_flight.remove(&outcome_key(outcome));
        }
        outcomes
    }
}

/// 一件结果对应的键（与 [`ArmJob::key`] 同形）。
fn outcome_key(outcome: &ArmOutcome) -> ArmJobKey {
    match outcome {
        ArmOutcome::Sfz {
            track,
            key,
            hz_bits,
            ..
        } => ArmJobKey::Sfz {
            track: *track,
            key: key.clone(),
            hz_bits: *hz_bits,
        },
        ArmOutcome::Audio {
            hash, target_rate, ..
        } => ArmJobKey::Audio {
            hash: hash.clone(),
            target_rate: *target_rate,
        },
        ArmOutcome::AudioTransform { key, .. } => ArmJobKey::AudioTransform { key: key.clone() },
        #[cfg(feature = "in-process-mcp")]
        ArmOutcome::FreezeBake {
            track, cache_key, ..
        } => ArmJobKey::FreezeBake {
            track: *track,
            cache_key: cache_key.clone(),
        },
        ArmOutcome::ClapEffect {
            track,
            key,
            sample_rate,
            ..
        } => ArmJobKey::ClapEffect {
            track: *track,
            key: key.clone(),
            sample_rate: *sample_rate,
        },
        ArmOutcome::Vst3Effect {
            track,
            key,
            sample_rate,
            ..
        } => ArmJobKey::Vst3Effect {
            track: *track,
            key: key.clone(),
            sample_rate: *sample_rate,
        },
        ArmOutcome::ClapInstrument {
            track,
            key,
            sample_rate,
            ..
        } => ArmJobKey::ClapInstrument {
            track: *track,
            key: key.clone(),
            sample_rate: *sample_rate,
        },
        ArmOutcome::Vst3Instrument {
            track,
            key,
            sample_rate,
            ..
        } => ArmJobKey::Vst3Instrument {
            track: *track,
            key: key.clone(),
            sample_rate: *sample_rate,
        },
    }
}

/// 已就绪的音频结果暂存（宿主侧）：键 = (素材, 目标率)。
pub type AudioOutcomeMap = BTreeMap<(AssetHash, u32), DecodeOutcome>;
