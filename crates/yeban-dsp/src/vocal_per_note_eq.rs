//! 逐音符 EQ 粒度：只在指定音符区间内对一个峰值频段做增益（P2-1，vocaledit Phase 2 第 6 项）。
//!
//! 本模块实现 Melodyne 式"选中一个音符、只修它的音色"的最小形态：调用方给
//! Phase 1 精修器（[`crate::vocal_refine`]）的音节结构（[`RefinedNote`]）
//! 加一条"峰值频段增益"（中心频率／增益／Q），本模块只在该音符的
//! `[pre_s, off_s]` 区间内施加这条 EQ，区间外输出与输入逐位相同。
//!
//! # 设计
//!
//! * **滤波器**：复用 [`crate::shaping`] 的 RBJ 峰值 biquad
//!   （`Biquad::peaking`，转置直接 II 型），每条 EQ 一只独立实例。
//!   滤波器**连续运转**：它对整段信号逐样本推进，状态不随区间开关而
//!   复位（复位会在边界处制造相位台阶）；开关只由包络做。
//! * **包络**：每条 EQ 一条升余弦包络：区间外恰好 `0.0`、区间内恰好
//!   `1.0`，两端各一段 [`PerNoteEqConfig::fade_s`] 的升余弦过渡
//!   （默认 5 ms，与 P1-1 的过渡淡入淡出同口径）。包络为 `0.0` 与 `1.0`
//!   的采样点走**分支直通**（`out = dry`／`out = wet`），不经过
//!   `dry * (1 - env) + wet * env` 的乘加 —— 浮点乘加在 `env = 0` 时
//!   仍可能改写 `-0.0` 的符号位，故区间外逐位相同必须靠分支保证，
//!   不能靠"乘 0"。
//! * **无 EQ 即恒等**：EQ 表为空，或某条增益为 `0.0 dB`（构造时跳过，
//!   记进收据），输出就是输入的逐位复制 —— `process` 里没有任何
//!   "默认滤波"分支。
//! * **非有限输入**：湿路入口过 [`crate::math::finite_or_zero`]
//!   （`NaN`／`±∞` 归 `0.0`），与 `shaping` 三节点同口径 —— 递归
//!   biquad 一旦吃进 `NaN` 就永久中毒；干路原样透传，区间外（含
//!   `NaN`）逐位不变。过渡区内的 `NaN` 仍会随干路混入输出（干路
//!   不消毒是逐位相同的前提）；内区（包络恰好 `1.0`）的 `NaN` 被
//!   湿路消毒，不中毒、不扩散。
//!
//! # 离线限定
//!
//! 本模块只用于离线渲染，绝不进入实时回调（与 `vocal_timemap` 同款
//! 离线限定）：`process` 本身零分配（全部状态在构造时建好），但离线
//! 入口 [`apply_per_note_eq`] 在开头分配一次输出缓冲。
//!
//! # 命名
//!
//! 增益以**分贝**（`gain_db`）为唯一输入口径；中心频率以 Hz 计；Q 值
//! 与 RBJ 定义一致（`alpha = sin(w0) / (2Q)`）。`formant_base` 式
//! 调用永不恢复 —— 本模块不做共振峰修正。
//!
//! # Clean-room
//!
//! 本模块是按 PLAN-vocaledit-phase2.md §3 第 6 项的验收描述独立写的
//! DSP（连续 biquad ＋ 包络混音），未打开、未对照、未粘贴任何 OpenTune
//! 代码。OpenTune 本体 AGPL-3.0，禁入 MIT 仓库。
//!
//! # 局限
//!
//! * 只处理单声道 take（人声 take 即单声道）；立体声须逐声道各建一个实例。
//! * 区间取自 [`RefinedNote`] 的 `pre_s..off_s`（整段音节跨度，含辅音
//!   起音）；只对**已锚定**音符生效，未锚定音符的 EQ 条目在构造时拒绝
//!   （调用方必须先排除未锚定音符，与 `refine_note` 的契约一致）。
//! * 多条 EQ 串联（按表内顺序）：后一条滤前一条的混音输出；同音符多
//!   频段即多条目。

use crate::MIN_SAMPLE_RATE;
use crate::math::finite_or_zero;
use crate::shaping::Biquad;
use crate::vocal_refine::RefinedNote;

/// 默认过渡淡入淡出时长（秒）：5 ms，与 P1-1 的过渡淡入淡出同口径，
/// 亦落在业界常用的 5–10 ms 微淡化量级内。
pub const DEFAULT_FADE_S: f32 = 0.005;
/// 过渡淡入淡出时长上限（秒）：超过此值构造时拒绝。
pub const MAX_FADE_S: f32 = 0.1;

/// 逐音符 EQ 的配置：全部阈值与开关均可配置，默认值钉死。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PerNoteEqConfig {
    /// 区间两端升余弦过渡时长（秒）。默认 `0.005`（5 ms）。
    /// `0.0` 表示硬开关（边界处有咔哒风险，仅调用方明确要求时用）。
    pub fade_s: f32,
}

impl Default for PerNoteEqConfig {
    fn default() -> Self {
        Self {
            fade_s: DEFAULT_FADE_S,
        }
    }
}

impl PerNoteEqConfig {
    /// 校验配置：非法值直接 panic（调用方错误，大声失败）。
    pub fn validate(&self) {
        assert!(
            self.fade_s.is_finite(),
            "fade_s 必须有限，实得 {}",
            self.fade_s
        );
        assert!(
            self.fade_s >= 0.0 && self.fade_s <= MAX_FADE_S,
            "fade_s 必须在 [0, {MAX_FADE_S}] 秒内，实得 {}",
            self.fade_s
        );
    }
}

/// 一条逐音符 EQ：一个音符区间里的一个峰值频段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteEqBand {
    /// 目标音符在 `notes` 切片里的下标。
    pub note_index: usize,
    /// 峰值中心频率（Hz），必须在 `(0, sample_rate / 2)` 内。
    pub center_hz: f32,
    /// 增益（dB）。`0.0` 表示本条无操作（构造时跳过，记进收据）。
    pub gain_db: f32,
    /// Q 值（带宽），必须 `> 0`。
    pub q: f32,
}

/// 构造收据：实际建好的 EQ 条目数与跳过的零增益条目数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerNoteEqReceipt {
    /// 实际建好的 EQ 条目数。
    pub applied: usize,
    /// 增益为 `0.0 dB` 而跳过的条目数。
    pub skipped_zero_gain: usize,
}

/// 一条已建好的 EQ：采样点区间＋过渡长度＋滤波器实例。
struct Entry {
    /// 区间起点（采样点，含）。
    start: u64,
    /// 区间终点（采样点，不含）。
    end: u64,
    /// 两端过渡长度（采样点），不超过区间长度的一半。
    fade: usize,
    /// RBJ 峰值 biquad（连续运转，状态不随区间开关复位）。
    filter: Biquad,
}

impl Entry {
    /// 该采样点的包络值：区间外恰好 `0.0`、区间内恰好 `1.0`，
    /// 两端升余弦过渡。
    fn envelope(&self, pos: u64) -> f32 {
        if pos < self.start || pos >= self.end {
            return 0.0;
        }
        let p = (pos - self.start) as usize;
        let len = (self.end - self.start) as usize;
        if self.fade == 0 || (p >= self.fade && p < len - self.fade) {
            return 1.0;
        }
        // 升余弦过渡只用钉死的 libm（不是宿主 libm），故 R77 分类里
        // 本路径是可硬断言类。
        let u = if p < self.fade {
            p as f64 / self.fade as f64
        } else {
            (p - (len - self.fade)) as f64 / self.fade as f64
        };
        let c = libm::cos(std::f64::consts::PI * u);
        if p < self.fade {
            (0.5 - 0.5 * c) as f32
        } else {
            (0.5 + 0.5 * c) as f32
        }
    }
}

/// 逐音符 EQ 处理器：构造时建好全部滤波器与区间，`process` 零分配。
///
/// 单声道。`process` 按 128 帧量子或整段调用均可；位置（[`Self::position`]）
/// 跨调用连续推进，`reset` 后回到 0。
pub struct PerNoteEq {
    /// 采样率（Hz）。
    sample_rate: u32,
    /// 已建好的 EQ 条目（按表内顺序串联）。
    entries: Vec<Entry>,
    /// 构造期预分配的活跃条目下标缓存（`process` 零分配）。
    active_indices: Vec<usize>,
    /// 已处理采样数（位置，跨调用连续；`reset` 后归零）。
    position: u64,
    /// 累计处理采样数（覆盖度自检用；`reset` **不**清零 —— 累计口径）。
    processed_samples: u64,
    /// 构造收据。
    receipt: PerNoteEqReceipt,
}

impl PerNoteEq {
    /// 构造：校验采样率、配置与每条 EQ，建好滤波器与区间。
    ///
    /// # Panics
    ///
    /// * 采样率低于 [`MIN_SAMPLE_RATE`]；
    /// * 配置非法（见 [`PerNoteEqConfig::validate`]）；
    /// * `note_index` 越界、目标音符未锚定；
    /// * `center_hz` 不在 `(0, sample_rate / 2)` 内、`q <= 0`、
    ///   `gain_db` 非有限。
    pub fn new(
        sample_rate: u32,
        notes: &[RefinedNote],
        bands: &[NoteEqBand],
        config: PerNoteEqConfig,
    ) -> Self {
        assert!(
            sample_rate >= MIN_SAMPLE_RATE as u32,
            "sample_rate {sample_rate} is below {}",
            MIN_SAMPLE_RATE as u32
        );
        config.validate();
        let sr_f64 = f64::from(sample_rate);
        let fade_samples = (f64::from(config.fade_s) * sr_f64).round().max(0.0) as usize;
        let mut entries = Vec::new();
        let mut applied = 0usize;
        let mut skipped_zero_gain = 0usize;
        for band in bands {
            assert!(
                band.note_index < notes.len(),
                "note_index {} 越界（notes 只有 {} 条）",
                band.note_index,
                notes.len()
            );
            let note = &notes[band.note_index];
            assert!(
                note.anchored,
                "note_index {} 的音符未锚定 —— 调用方必须先排除未锚定音符",
                band.note_index
            );
            assert!(
                band.center_hz.is_finite()
                    && band.center_hz > 0.0
                    && band.center_hz < sample_rate as f32 / 2.0,
                "center_hz 必须在 (0, {}) 内，实得 {}",
                sample_rate as f32 / 2.0,
                band.center_hz
            );
            assert!(
                band.q.is_finite() && band.q > 0.0,
                "q 必须有限且 > 0，实得 {}",
                band.q
            );
            assert!(
                band.gain_db.is_finite(),
                "gain_db 必须有限，实得 {}",
                band.gain_db
            );
            if band.gain_db == 0.0 {
                skipped_zero_gain += 1;
                continue;
            }
            let start = (note.pre_s * sr_f64).round().max(0.0) as u64;
            let end = (note.off_s * sr_f64).round().max(0.0) as u64;
            assert!(
                end > start,
                "note_index {} 的区间为空（pre_s {} / off_s {}）",
                band.note_index,
                note.pre_s,
                note.off_s
            );
            let len = (end - start) as usize;
            let fade = fade_samples.min(len / 2);
            let mut filter = Biquad::identity();
            filter.peaking(sample_rate as f32, band.center_hz, band.q, band.gain_db);
            entries.push(Entry {
                start,
                end,
                fade,
                filter,
            });
            applied += 1;
        }
        let active_indices = Vec::with_capacity(entries.len());
        Self {
            sample_rate,
            entries,
            active_indices,
            position: 0,
            processed_samples: 0,
            receipt: PerNoteEqReceipt {
                applied,
                skipped_zero_gain,
            },
        }
    }

    /// 处理一程：`input` 与 `output` 取较短长度，返回处理采样数。
    ///
    /// 零分配：本函数内无 `Vec`／`Box`／堆操作；全部状态在构造时建好。
    /// 位置跨调用连续推进；输出长度不足输入时只处理前 `output.len()` 个采样。
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> usize {
        const SUB_BLOCK: usize = 4096;
        let n = input.len().min(output.len());
        if n == 0 {
            return 0;
        }
        if self.entries.is_empty() {
            output[..n].copy_from_slice(&input[..n]);
            self.position += n as u64;
            self.processed_samples += n as u64;
            return n;
        }
        // 1.0 s 有界预热：2 阶峰值 biquad 1 秒脉冲响应衰减 < 1e-11（低于 f32 精度），
        // 既保证进入区间时无咔嗒声，又把长人声全轨 O(Samples × Bands) 降到 O(Samples × Active)。
        let preroll = u64::from(self.sample_rate);
        let mut offset = 0usize;
        while offset < n {
            let chunk = (n - offset).min(SUB_BLOCK);
            let sub_start = self.position + offset as u64;
            let sub_end = sub_start + chunk as u64;
            self.active_indices.clear();
            for (idx, entry) in self.entries.iter().enumerate() {
                if sub_start < entry.end && sub_end.saturating_add(preroll) > entry.start {
                    self.active_indices.push(idx);
                }
            }
            if self.active_indices.is_empty() {
                output[offset..offset + chunk].copy_from_slice(&input[offset..offset + chunk]);
            } else {
                for i in 0..chunk {
                    let pos = sub_start + i as u64;
                    let mut y = input[offset + i];
                    for &idx in &self.active_indices {
                        let entry = &mut self.entries[idx];
                        if pos >= entry.end || pos.saturating_add(preroll) < entry.start {
                            continue;
                        }
                        // 湿路入口过 finite_or_zero（干路原样透传）：递归 biquad
                        // 一旦吃进 NaN 就永久中毒；干路的 NaN 在区间外逐位保留。
                        let wet = entry.filter.process_sample(finite_or_zero(y));
                        let env = entry.envelope(pos);
                        if env == 0.0 {
                            // 区间外：分支直通，⛔ 不走乘加（乘 0 会改写 -0.0 的符号位）。
                        } else if env == 1.0 {
                            y = wet;
                        } else {
                            y = y * (1.0 - env) + wet * env;
                        }
                    }
                    output[offset + i] = y;
                }
            }
            offset += chunk;
        }
        self.position += n as u64;
        self.processed_samples += n as u64;
        n
    }

    /// 复位：位置归零，全部滤波器状态清零（系数保留）。
    /// `processed_samples` 是累计口径，**不**清零。
    pub fn reset(&mut self) {
        for entry in &mut self.entries {
            entry.filter.clear_state();
        }
        self.position = 0;
    }

    /// 采样率（Hz）。
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 当前位置（已处理采样数，自构造或 `reset` 以来）。
    pub fn position(&self) -> u64 {
        self.position
    }

    /// 累计处理采样数（覆盖度自检用；`reset` 不清零）。
    pub fn processed_samples(&self) -> u64 {
        self.processed_samples
    }

    /// 构造收据（实际建好的条目数／跳过的零增益条目数）。
    pub fn receipt(&self) -> PerNoteEqReceipt {
        self.receipt
    }
}

/// 离线入口：对整段 take 施加逐音符 EQ，返回处理后的全新缓冲与收据。
///
/// 只在开头分配一次输出缓冲；无 EQ 条目（或全为零增益）时输出与输入逐位相同。
pub fn apply_per_note_eq(
    source: &[f32],
    sample_rate: u32,
    notes: &[RefinedNote],
    bands: &[NoteEqBand],
    config: PerNoteEqConfig,
) -> (Vec<f32>, PerNoteEqReceipt) {
    let mut processor = PerNoteEq::new(sample_rate, notes, bands, config);
    let mut out = vec![0.0_f32; source.len()];
    let processed = processor.process(source, &mut out);
    debug_assert_eq!(processed, source.len());
    (out, processor.receipt())
}
