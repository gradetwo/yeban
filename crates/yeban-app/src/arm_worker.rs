//! ⭐ ⭐ **发布装载的后台线程**（CODE_AUDIT_REPORT P0-7；L-03 全异步化）：把 SFZ
//! 摊平与音频解码移出 UI 线程。
//!
//! ## 它解决的那一个问题
//!
//! `EngineHost::publish_project` 由 60 Hz UI 心跳驱动。缓存未命中的 SFZ 要
//! 读盘＋解析＋解码它引用的全部样本，音频片段要解码＋重采样 —— 原本全在
//! **主线程同步**发生：挂载大音源库后第一次发布冻结界面数秒（P0-7）。
//!
//! ## 模型（照仓内既有 `waveform_cache` 的后台线程模式，但所有权不同）
//!
//! * **每台宿主一条**：worker 住在 [`crate::engine_host::EngineHost`] 的私有
//!   字段里（与 `sfz_cache` 同一条所有权裁决：生命周期＝这一代宿主、单写者、
//!   判据可隔离），⛔ 不是全局。`waveform_cache` 的值是可丢弃的派生数据
//!   （波形峰值），丢了重算即可；装载结果**不可丢弃**（发布在等它），因此
//!   不用全局表＋轮询的形态，而用宿主私有的请求/结果通道。
//! * **启动期常驻线程（L-03）**：`new()` 时一次性创建 **2 条**常驻工作线程
//!   （名为 `yeban-arm-0` / `yeban-arm-1`，共用一条任务通道）；没有未命中
//!   ⇒ 线程空闲等待，⛔ 不再“第一件工作才拉起”。两条线程让多轨 SFZ 与音频
//!   解码并行；其中一条起不来 ⇒ 剩一条继续（1–2 条均可工作）。
//! * **结果经通道回主线程**：worker 只做纯解码（SFZ 文件 ⇒ `SfzPlan`、
//!   字节 ⇒ 定形 PCM），不碰缓存、不碰快照；主线程在下一次发布时收走结果
//!   并入缓存（`SfzPlanCache::store_prepared`／`AudioPcmCache::absorb`）。
//! * **失败响亮**：解码失败是结果的一种形态，经通道原样回主线程，由发布
//!   路径以既有错误形态报出（SFZ ⇒ `EngineHostError::Sfz`；音频 ⇒ 注入
//!   报告的跳过原因），⛔ 不在 worker 里吞掉。
//! * **代际取消（L-03）**：每轨一个 `sfz_load_generation` 计数器；派发该轨
//!   的新 SFZ 请求时计数器 +1，旧请求在解码每个样本前检查代际 —— 已前进
//!   ⇒ 立即中止（`SfzLoadError::Cancelled`），⛔ 不再解码后续样本、不再摊
//!   平。被取代的结果由宿主静默丢弃（⛔ 不是失败：新请求会送来真正的摊平
//!   表）。快速连切音色 ⇒ 仅最后一次完成解码注入。
//! * **线程不可用时响亮、⛔ 不内联（L-03）**：工作线程起不来（启动期
//!   `spawn` 失败）或通道断裂 ⇒ 派发当场产生**响亮失败结果**（SFZ ⇒
//!   `SfzLoadError::Read`“后台装载线程不可用，SFZ 解码未执行”；音频 ⇒
//!   `DecodeOutcome::Failed` 同文），经既有通道回主线程（SFZ ⇒
//!   `sfz_arm_failures` ⇒ 下一跳 `EngineHostError::Sfz` ⇒ 状态栏横幅；
//!   音频 ⇒ 注入报告跳过原因），⛔ 绝不在主线程内联执行解码、⛔ 绝不阻塞
//!   主线程。旧的“起不来就主线程内联”退路已删除（那正是 L-03 要消除的主
//!   线程同步解码残留口子）。
//! * **解码 panic 不许楔死发布**：worker 里 panic ⇒ 被 `catch_unwind`
//!   拦下转成响亮失败结果（在飞集合照常清掉，⛔ 不让发布永远等）；通道断
//!   裂 ⇒ 在飞集合清掉，后续派发改走响亮失败（线程已不可用），⛔ 不静默丢件。
//!
//! ## 线程边界
//!
//! worker 线程只做**控制侧纯计算**（读盘/解码/分配都允许），⛔ 不在任何
//! 实时回调路径上；音频线程仍只读快照里已装好的表/PCM [MUST-GATE-001]。
//! 资产字节由主线程从 `AudioAssetSource` 取好后随工作交给 worker ——
//! 那个来源是 `Box<dyn Fn>`、**不是 `Send`**，⛔ 不能搬进 worker。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
    mpsc::{Receiver, Sender, channel},
};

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
        /// 解析后的 SFZ 文件路径。
        resolved: PathBuf,
        /// 引擎采样率。
        hz: f32,
        /// 八度覆盖（半音；随项收集，与同步管线同一口径）。
        octave_override: Option<i32>,
        /// 代际取消令牌（L-03）：派发时该轨计数器的当前值；解码每个样本前
        /// 检查它，已前进 ⇒ 旧请求中止。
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
    }
}

/// 执行一件工作（worker 线程专用，⛔ 不在主线程调用 —— L-03 已删除内联退路）。
fn run_job(job: ArmJob) -> ArmOutcome {
    match job {
        ArmJob::Sfz {
            track,
            key,
            hz_bits,
            resolved,
            hz,
            octave_override,
            generation,
        } => {
            // ⭐ L-03：还没开始解码就已被取代 ⇒ 直接取消，⛔ 不读盘、不解码。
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
            ArmOutcome::Sfz {
                track,
                key,
                hz_bits,
                result: crate::sfz_load::decode_sfz_plan_with_override_and_generation(
                    &resolved,
                    hz,
                    octave_override,
                    &generation,
                )
                .map(|(plan, _report)| Box::new(plan)),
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
    }
}

/// 一条常驻工作线程的主循环（两条线程共用同一条任务通道）。
fn worker_loop(job_receiver: Arc<Mutex<Receiver<ArmJob>>>, outcome_sender: Sender<ArmOutcome>) {
    loop {
        let job = {
            let guard = job_receiver
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            guard.recv()
        };
        // 全部发送端已丢 ⇒ 宿主已析构，退出（⛔ 不留僵尸）。
        let Ok(job) = job else {
            break;
        };
        // ⭐ panic 不许楔死发布：拦下并转成响亮失败结果，在飞集合
        //    才能被宿主正常清掉（解码代码 panic 在旧同步路径下是
        //    直接崩发布，转成错误只会更诚实）。失败形态先按 job
        //    算好（run_job 会消费 job）。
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
    /// 工作通道发送端（`None` = 线程不可用 ⇒ 派发改走响亮失败）。
    job_sender: Option<Sender<ArmJob>>,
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
    ///
    /// ⚠ 条目只随派发增长（每轨一个 `Arc`＋计数器，体积极小）；轨从工程
    /// 删除后计数器仍留表中 —— 有界增长（≤ 历史轨数），刻意不回收。
    sfz_load_generation: BTreeMap<EntityId, Arc<AtomicU64>>,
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
        let (job_sender, job_receiver) = channel::<ArmJob>();
        let job_receiver = Arc::new(Mutex::new(job_receiver));
        let mut worker = Self {
            job_sender: None,
            outcome_receiver,
            outcome_sender,
            in_flight: BTreeSet::new(),
            unavailable_done: Vec::new(),
            worker_available: false,
            worker_threads: 0,
            sfz_load_generation: BTreeMap::new(),
        };
        worker.spawn_resident_threads(job_sender, job_receiver);
        worker
    }

    /// 拉起常驻工作线程（启动期调用；能起几条就几条，⛔ 不为起不来的重试）。
    fn spawn_resident_threads(
        &mut self,
        job_sender: Sender<ArmJob>,
        job_receiver: Arc<Mutex<Receiver<ArmJob>>>,
    ) {
        let mut spawned = 0usize;
        for index in 0..RESIDENT_WORKER_THREADS {
            let receiver = Arc::clone(&job_receiver);
            let sender = self.outcome_sender.clone();
            match std::thread::Builder::new()
                .name(format!("yeban-arm-{index}"))
                .spawn(move || worker_loop(receiver, sender))
            {
                // ⚠ JoinHandle 直接丢弃（detach）：宿主 Drop 时 job_sender
                //    随之 Drop ⇒ recv 返回 Err ⇒ 线程自己退出，⛔ 不留僵尸。
                Ok(_handle) => spawned += 1,
                Err(error) => {
                    eprintln!(
                        "[yeban-app] 后台装载线程 yeban-arm-{index} 启动失败（{error}），\
                         剩余线程继续工作"
                    );
                }
            }
        }
        self.worker_threads = spawned;
        if spawned > 0 {
            self.worker_available = true;
            self.job_sender = Some(job_sender);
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
    ///
    /// 调用方在派发 SFZ 工作前取令牌，随工作一起交给 worker；代际检查由
    /// 解码管线在每个样本前执行。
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

    /// 派发一件工作。线程不可用 ⇒ 当场产生响亮失败结果（下一次 `drain`
    /// 立即可取），⛔ 不内联执行、⛔ 不阻塞主线程（L-03）。
    ///
    /// ⚠ 调用方负责先查 [`Self::in_flight`] 去重；重复派发同一键会让结果
    /// 通道里出现两份同键结果（宿主按"后到覆盖"处理，不出错但白解码一次）。
    pub fn dispatch(&mut self, job: ArmJob) {
        let key = job.key();
        if !self.worker_available {
            // 线程不可用：响亮失败，不执行、不阻塞。
            eprintln!(
                "[yeban-app] 后台装载线程不可用，{key:?} 未执行（改走响亮失败，⛔ 不阻塞主线程）"
            );
            self.unavailable_done.push(unavailable_outcome(&job));
            return;
        }
        let Some(sender) = &self.job_sender else {
            // 防御性分支（`worker_available` 为真 ⇒ 发送端必有）：响亮失败。
            self.unavailable_done.push(unavailable_outcome(&job));
            return;
        };
        match sender.send(job) {
            Ok(()) => {
                self.in_flight.insert(key);
            }
            Err(error) => {
                // 通道断裂（worker 已死）：标记不可用、清掉在飞集合，
                // 本件改走响亮失败，后续派发同理。⛔ 不静默丢件、⛔ 不内联执行。
                eprintln!(
                    "[yeban-app] 后台装载通道断裂，{key:?} 未执行（改走响亮失败，⛔ 不阻塞主线程）"
                );
                self.job_sender = None;
                self.worker_available = false;
                self.worker_threads = 0;
                self.in_flight.clear();
                self.unavailable_done.push(unavailable_outcome(&error.0));
            }
        }
    }

    /// 收走全部已就绪的结果（非阻塞）。在飞集合同步清掉对应键。
    ///
    /// 通道断裂且在飞非空 ⇒ 在飞集合清掉（那些工作不会再有结果，后续
    /// 发布会重新派发；见模块文档），⛔ 不让发布永远等下去。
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
                        self.job_sender = None;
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
    }
}

/// 已就绪的音频结果暂存（宿主侧）：键 = (素材, 目标率)。
pub type AudioOutcomeMap = BTreeMap<(AssetHash, u32), DecodeOutcome>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// 写一份多采样 SFZ 夹具：`count` 个区域，各引一份不同的常量 WAV。
    fn write_multi_sample_sfz(dir: &std::path::Path, count: usize) -> PathBuf {
        use yeban_render::dither::PcmBuffer;
        use yeban_render::rf64::PcmFormat;
        use yeban_render::wav::write_plain_wav;
        let mut text = String::new();
        for index in 0..count {
            let sample_name = format!("s{index:02}.wav");
            let samples: Vec<i16> = vec![8_192; 4_800];
            write_plain_wav(
                dir.join(&sample_name),
                &PcmFormat::integer(1, 48_000, 16),
                &PcmBuffer::Int16(samples),
            )
            .expect("写样本夹具");
            text.push_str(&format!(
                "<region> sample={sample_name} key={} pitch_keycenter={}\n",
                60 + (index % 24),
                60 + (index % 24)
            ));
        }
        let sfz = dir.join("multi.sfz");
        std::fs::write(&sfz, text).expect("写 SFZ 夹具");
        sfz
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "yeban-arm-worker-{tag}-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn sfz_job(worker: &mut ArmWorker, track: EntityId, key: &str, resolved: PathBuf) -> ArmJob {
        let generation = worker.next_sfz_generation(track);
        ArmJob::Sfz {
            track,
            key: key.to_owned(),
            hz_bits: 48_000f32.to_bits(),
            resolved,
            hz: 48_000.0,
            octave_override: None,
            generation,
        }
    }

    #[test]
    fn resident_threads_exist_at_new() {
        let worker = ArmWorker::new();
        assert!(
            worker.worker_available(),
            "⭐ L-03：new() 时常驻线程必须已经起来（⛔ 不懒启动）"
        );
        assert_eq!(
            worker.worker_threads(),
            2,
            "⭐ L-03：启动期创建 2 条常驻线程（实际 {}）",
            worker.worker_threads()
        );
    }

    #[test]
    fn dispatch_without_worker_reports_loud_error_without_inline_decode() {
        let dir = scratch("unavailable");
        let sfz = write_multi_sample_sfz(&dir, 4);
        let mut worker = ArmWorker::new();
        // 模拟线程不可用（启动失败的终态）：发送端清掉、标记不可用。
        worker.job_sender = None;
        worker.worker_available = false;
        worker.worker_threads = 0;
        let track = EntityId::new();
        let started = Instant::now();
        let job = sfz_job(&mut worker, track, "keys", sfz);
        worker.dispatch(job);
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(50),
            "⭐ L-03：线程不可用时派发必须立即返回（⛔ 不阻塞主线程；实耗 {elapsed:?}）"
        );
        let outcomes = worker.drain();
        assert_eq!(
            outcomes.len(),
            1,
            "⭐ 线程不可用 ⇒ 当场一件响亮失败结果（实收 {}）",
            outcomes.len()
        );
        match &outcomes[0] {
            ArmOutcome::Sfz { result, .. } => {
                let error = result
                    .as_ref()
                    .expect_err("⭐ 线程不可用 ⇒ 必须是失败结果（⛔ 不是内联解码的成功）");
                assert!(
                    error.to_string().contains("后台装载线程不可用"),
                    "⭐ 失败原文必须点名线程不可用（实际 {error}）"
                );
                assert!(
                    !error.to_string().contains("取消"),
                    "⭐ 不可用 ≠ 被取代（实际 {error}）"
                );
            }
            _ => panic!("必须是 SFZ 结果"),
        }
        // 解码**未执行**：有效 SFZ 若被内联解码会返回 Ok —— 上面已断言是 Err，
        // 即内联退路确实不存在。
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn generation_cancel_aborts_stale_sfz_job() {
        let dir = scratch("cancel");
        // 48 份样本：旧工作足够长，第二次派发必定落在它的解码循环中途。
        let first = write_multi_sample_sfz(&dir, 48);
        let second_dir = scratch("cancel-second");
        let second = write_multi_sample_sfz(&second_dir, 48);
        let mut worker = ArmWorker::new();
        assert!(worker.worker_available(), "worker 必须可用");
        let track = EntityId::new();
        // 旧请求先派发，随即派发同轨新请求（代际 +1 ⇒ 旧请求被取消）。
        let first_job = sfz_job(&mut worker, track, "first", first);
        worker.dispatch(first_job);
        let bumped = Instant::now();
        let second_job = sfz_job(&mut worker, track, "second", second);
        worker.dispatch(second_job);
        // 先等旧请求的 Cancelled 结果：它必须在代际前进后 200ms 内到达
        // （工作线程在下一个样本边界即停，⛔ 不等新请求解完）。
        let deadline = bumped + Duration::from_secs(10);
        let mut cancelled_at: Option<Duration> = None;
        let mut outcomes: Vec<ArmOutcome> = Vec::new();
        while outcomes.len() < 2 {
            assert!(
                Instant::now() < deadline,
                "10 s 内没有收齐 2 件后台结果（实收 {}）",
                outcomes.len()
            );
            outcomes.extend(worker.drain());
            if cancelled_at.is_none()
                && outcomes.iter().any(|outcome| {
                    matches!(outcome, ArmOutcome::Sfz { key, result, .. }
                        if key == "first" && matches!(result, Err(SfzLoadError::Cancelled(_))))
                })
            {
                cancelled_at = Some(bumped.elapsed());
            }
            if outcomes.len() < 2 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let cancelled_at = cancelled_at.expect("旧请求的 Cancelled 结果必须到达");
        assert!(
            cancelled_at < Duration::from_millis(200),
            "⭐ L-03：旧请求必须在代际前进后 200ms 内停止新工作（实耗 {cancelled_at:?}）"
        );
        let mut cancelled = 0usize;
        let mut completed = 0usize;
        for outcome in &outcomes {
            match outcome {
                ArmOutcome::Sfz { key, result, .. } if key == "first" => match result {
                    Err(SfzLoadError::Cancelled(_)) => cancelled += 1,
                    other => panic!("旧请求必须以 Cancelled 中止（实得 {other:?}）"),
                },
                ArmOutcome::Sfz { key, result, .. } if key == "second" => match result {
                    Ok(_) => completed += 1,
                    Err(error) => panic!("新请求必须成功完成（实得 {error}）"),
                },
                _ => panic!("只应有两件 SFZ 结果"),
            }
        }
        assert_eq!(cancelled, 1, "⭐ 旧请求恰好一件以 Cancelled 中止");
        assert_eq!(completed, 1, "⭐ 新请求恰好一件成功完成");
        assert!(
            !worker.in_flight(&ArmJobKey::Sfz {
                track,
                key: "first".to_owned(),
                hz_bits: 48_000f32.to_bits(),
            }),
            "⭐ 取消后在飞集合必须清掉旧键"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&second_dir).ok();
    }
}
