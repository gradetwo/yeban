//! 混音链的两件**母线级**器件：声相定律与母线峰值限制器。
//! [ARCH-DSP-001, ARCH-RT-001, ARCH-DET-001, MODEL-AST-002]
//!
//! `line/engine-sound` 让引擎真的出声了，但母线汇流只是**等增益复制**
//! （`sum_into_bus` 把单声道轨同时加到 L/R），于是 `TrackParams::pan` 与
//! `audio_config.pan_law` 都不影响输出；母线也没有任何峰值约束，实测峰值
//! **1.0058**（三个首尾相接的四分音符，前一个的释放尾与后一个的起音叠加）
//! 就是限制器缺席的直接后果。本模块补上这两件：
//!
//! ```text
//! 逐轨: synth.render_track → track_scratch(单声道, 声相之前) → 逐轨电平
//!         │
//!         │ pan_gains(TrackParams::pan)          ← 构造期算好的 (cos θ, sin θ)
//!         ▼
//!      母线左 += m × gain_l ; 母线右 += m × gain_r
//!         │
//!         ▼
//!      BusLimiter::process_stereo(...)            ← 前瞻 + 立即攻击/平滑释放
//!         │                                        （实现住在 yeban_dsp::limiter）
//!         ▼
//!      母线电平（限制**之后**）→ cpal / NullBackend
//! ```
//!
//! ## 1. 声相定律的口径
//!
//! [`PanLaw`] 的四个变体均已完整实现标准 DAW 曲线：
//!
//! | 变体 | 曲线公式 | 中心增益 | 居中衰减 | 能量/振幅守恒 |
//! | :--- | :--- | :--- | :--- | :--- |
//! | `ConstantPowerMinus3dB`（默认） | `cos θ, sin θ` | `√2/2 ≈ 0.7071` | −3.01 dB | 能量平方和恒等 1.0 |
//! | `Linear` | `1 - p, p` (`p = (pan+1)/2`) | `0.5` | −6.02 dB | 振幅线性之和恒等 1.0 |
//! | `ConstantPowerMinus4_5dB` | `cos^α θ, sin^α θ` (`α ≈ 1.4948677`) | `10^(-4.5/20) ≈ 0.5957` | −4.50 dB | 能量中心衰减精确 −4.5 dB |
//! | `ConstantPowerMinus6dB` | `cos² θ, sin² θ` | `0.5` | −6.02 dB | 振幅平方和恒等 1.0 |
//!
//! ⚠ **曲线 ≠ 落点**（任务单 `#300` 把这条写成字）：`pan == 0` 的**落点**由
//! [`centered_pan_gains`] 统一成 `(1.0, 1.0)` —— **源侧与输出级、监听与导出同一条**。
//! 于是 `pan = 0` 不衰减、`pan = ±ε` 走曲线 ⇒ 中心有一个台阶；
//! 这是离线渲染一直以来的既有规则（`yeban_render::automation::centered_pan_gains`），
//! `#300` 把监听对齐过去（导出是成品、有钉死摘要），⛔ 不是反过来让导出变小声。
//! [`pan_gains`] 仍是**曲线本身**：`pan != 0` 的每一档、以及 MCP／离线的曲线端口
//! 都读它；`#299` 量到的"监听比导出低 3.0103 dB"是修前**源侧落点**错用了曲线中心值。
//!
//! ## 2. 母线限制器：**实现已上移到 `yeban-dsp`**（本模块只 re-export）
//!
//! `BusLimiter` 的算法（前瞻窗口、立即攻击、速率上限释放、软膝天花板）**一行未改**，
//! 现在住在 [`yeban_dsp::limiter`]（`crates/yeban-dsp/src/limiter.rs`）。
//! 本模块只做两件事：
//!
//! ```text
//! pub use yeban_dsp::limiter::Limiter as BusLimiter;   // 类型（含方法与 Default）
//! pub use yeban_dsp::limiter::{LIMITER_CEILING, ...};  // 五个规范常量
//! ```
//!
//! 上移的裁决与方式（**逐条可查**）：
//!
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:107` 把限制器算法的目的地
//!   写成 `crates/yeban-dsp/src/limiter.rs`；
//! - `docs/adr/ADR-0001-workspace-topology-and-version-pinning.md:465`（D44(c)）写明
//!   上移之后 `yeban-engine` 侧**保留 `pub use` re-export**、**不得留第二份实现**
//!   —— 与 `level.rs` 上移 `yeban_dsp::meter` 是**同一条处理方式**；
//! - 因此本模块**没有**限制器的类型定义、没有它的固有实现块、没有两个私有辅助
//!   函数（软膝映射与 `NaN` 归零）、也没有那五个规范常量。这件事由
//!   `tests::engine_mixer_module_has_no_second_limiter_implementation`
//!   （`include_str!("mixer.rs")` 源码级检查）与
//!   `tests::engine_bus_limiter_is_literally_the_dsp_limiter`（类型/函数/常量同一性）
//!   两条判据机械钉住。
//!
//! ### 2.1 调用形状的变化（唯一的一处）
//!
//! 原 `BusLimiter::apply(&mut AudioBlock<FRAMES>, frames)` 的签名里含**本 crate 的块类型**
//! ⇒ 它不可能跟着实现一起上移（`yeban-dsp` 不认识 `AudioBlock`）。上移时入口改成
//! `process_stereo(&mut [f32], &mut [f32]) -> usize`（与 `yeban_dsp::compressor`、
//! `yeban_dsp::channel_strip` 的既有风格一致），语义**不变**：
//!
//! - `frames == 0` ⇒ 空操作（不推进状态）；
//! - `frames` 超界 ⇒ 按"两条切片长度的较小者"钳制（原实现按块容量钳制）。
//!
//! `crates/yeban-engine/src/rt.rs` 的调用点因此写成
//! `limiter.process_stereo(&mut left[..frames], &mut right[..frames])`；
//! 其余调用点（判据）用同样的方式把本量子的帧数切出来。
//!
//! ### 2.2 延迟的归属（**已回填**，不再是待办）
//!
//! 限制器的 [`LOOKAHEAD_SAMPLES`] = **33 帧**延迟**只在限制器开启时**按
//! [ADR-0001 D44(b)] 回填：`EngineSnapshot::from_project_with_limiter(.., true)`
//! 在**构造期**用 [`crate::graph::LatencyTable::add`] 把它登记到 `master` 的自身延迟上。
//!
//! ⭐ **任务单 `#302` 起默认关**：`from_project` 不跑限制器、不回填 ⇒
//! [`crate::graph::PdcPlan::output_latency`] 等于
//! [`crate::graph::PdcPlan::total_latency`]，监听与导出在样本层对齐。需要限制器的
//! 调用方显式用 `from_project_with_limiter(.., true)`。
//!
//! 它接在**总线求和之后**（`rt.rs` 的步骤 3b），因此 PDC 的对齐基准
//! [`crate::graph::PdcPlan::total_latency`]（= `L(master)`）**不含**这 33 帧 ——
//! 支路的 `D(v)` 一位没变 ⇒ **开启前后渲染只差 33 帧时间**（判据：
//! `tests/pdc_mix_path.rs`）。

// 母线限制器的唯一实现住在 yeban-dsp；这里只做转发（类型 + 五个规范常量）。
// ⚠ 名字保留 `BusLimiter`：它是引擎内全部调用点与判据使用的公共面，改名会让
// "搬家"对调用方可见（与 `level.rs` 保留模块名同理）。
pub use yeban_dsp::limiter::{
    LIMITER_CEILING, LIMITER_LATENCY_FRAMES, LIMITER_RELEASE_PER_SAMPLE, LIMITER_THRESHOLD,
    LOOKAHEAD_SAMPLES, Limiter as BusLimiter,
};

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

/// 母线限制器给**引擎输出**引入的固定延迟（**帧**，与采样率无关）。
///
/// 等于 [`LOOKAHEAD_SAMPLES`] = **33 帧** @48 kHz ≈ **0.688 ms**：前瞻环长就是写位置
/// 上的那个旧值"恰好是 33 帧前写进去的样本"（[`yeban_dsp::limiter`] 的不变量）。
/// 单位是帧而不是时间：环是定长数组，采样率变了帧数不变。
///
/// [ADR-0001 D44(b)] 要求"引擎链路上每一段延迟都可被 PDC 看见" ⇒
/// `EngineSnapshot::from_project_with_limiter(.., true)` 在**构造期**把它加到
/// `master` 节点的自身延迟上；默认档（`from_project`，任务单 `#302`）**不跑
/// 限制器、不回填**。因为它发生在**总线求和之后**，它只进
/// [`crate::graph::PdcPlan::output_latency`]，**不**进
/// [`crate::graph::PdcPlan::total_latency`]、也**不**产生任何 `D(v)`。
pub const BUS_LIMITER_LATENCY_FRAMES: u32 = LOOKAHEAD_SAMPLES as u32;

/// 声相衰减律的**引擎侧**枚举。
///
/// ⚠ 这是**引擎侧的临时形状**，不是模型层的第二份定义：模型层已经有
/// `yeban_model::PanLaw`（`audio_config.pan_law` 是它的唯一来源），
/// 本枚举只是把那个规范枚举的**四个变体名**在引擎侧重述一遍，
/// 以便 `yeban-engine` 在 `--no-default-features` 下也能独立编译与测试。
/// 两者的对应关系由 [`PanLaw::from_model`] 与
/// `tests/mix_render.rs::engine_pan_law_names_match_the_model`（穷举四个变体）钉住。
///
/// 模型线的对齐项：若将来把 `pan_law` 直接放进 `EngineSnapshot` 的类型签名
/// （即引擎公开依赖 `yeban_model::PanLaw`），本枚举应当**整体删除**，
/// 只保留 `pan_gains` 的曲线实现。见 `docs/ledger/engine-mix-notes.md` 的 needs。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PanLaw {
    /// 线性（`gain_l = 1 - p`、`gain_r = p`，其中 `p = (pan + 1) / 2`）。
    ///
    /// 中心增益为 `(0.5, 0.5)`（−6.02 dB），且对任意 pan 其左右振幅和恒为 1.0。
    Linear,
    /// 等功率 −3 dB：[`PanLaw::default`]。
    ///
    /// 曲线为 `(cos θ, sin θ)`，中心增益为 `(√2/2, √2/2)`（−3.01 dB），能量平方和恒等 1.0。
    #[default]
    ConstantPowerMinus3dB,
    /// 等功率 −4.5 dB。
    ///
    /// 曲线为 `(cos^α θ, sin^α θ)`，其中 `α = 0.45 / log10(2) ≈ 1.4948677`。
    /// 中心增益精确为 `10^(-4.5/20) ≈ 0.59566214`（−4.50 dB）。
    ConstantPowerMinus4_5dB,
    /// 等功率 −6 dB。
    ///
    /// 曲线为 `(cos² θ, sin² θ)`，中心增益为 `(0.5, 0.5)`（−6.02 dB），增益和恒为 1.0。
    ConstantPowerMinus6dB,
}

impl PanLaw {
    /// 模型层 `yeban_model::PanLaw` → 引擎侧枚举（穷举，无 `_` 兜底分支）。
    ///
    /// 刻意**不写通配分支**：模型层将来新增变体时，这里会**编译失败**而不是
    /// 悄悄把所有新变体当成默认律。
    #[must_use]
    pub const fn from_model(law: yeban_model::PanLaw) -> Self {
        match law {
            yeban_model::PanLaw::Linear => Self::Linear,
            yeban_model::PanLaw::ConstantPowerMinus3dB => Self::ConstantPowerMinus3dB,
            yeban_model::PanLaw::ConstantPowerMinus4_5dB => Self::ConstantPowerMinus4_5dB,
            yeban_model::PanLaw::ConstantPowerMinus6dB => Self::ConstantPowerMinus6dB,
        }
    }
}

/// 声相增益**曲线**：`(左, 右)`，由 `pan ∈ [-1, 1]` 与衰减律给出。
///
/// ⚠ 本函数是**曲线**，不是**落点**：`pan == 0` 时它给 `(√2/2, √2/2)`，而源侧与
/// 输出级的落点都经 [`centered_pan_gains`] ⇒ 中心恒等 `(1.0, 1.0)`（任务单 `#300`）。
///
/// **必须只在构造期调用**（控制线程）：它含 `cos`/`sin`，属 [ADR-0001 D32] 的
/// **超越函数类**（4096 ulp 预算）。实时侧只读 [`crate::snapshot::TrackParams::pan_gains`]
/// 里预计算好的那两个 `f32`。
///
/// 非有限输入按 `pan = 0`（居中）处理；越界输入先钳到 `[-1, 1]`。
/// 这两条与模型层的 [`TrackV3::pan`](yeban_model::TrackV3::pan) 语义一致：
/// 声相是一个有界的界面参数，退化值不该让整条链路变 `NaN`。
#[must_use]
pub fn pan_gains(pan: f32, law: PanLaw) -> (f32, f32) {
    let clamped = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    // θ = (pan + 1) · π/4：pan = -1 ⇒ 0（全左），pan = 0 ⇒ π/4（居中），pan = +1 ⇒ π/2（全右）。
    let angle = (clamped + 1.0) * core::f32::consts::FRAC_PI_4;
    match law {
        PanLaw::ConstantPowerMinus3dB => (libm::cosf(angle), libm::sinf(angle)),
        PanLaw::Linear => {
            let p = (clamped + 1.0) * 0.5;
            (1.0 - p, p)
        }
        PanLaw::ConstantPowerMinus4_5dB => {
            // 中心衰减 -4.5 dB (增益 10^(-4.5/20) ≈ 0.59566214)
            // 指数 α = 0.45 / log10(2) ≈ 1.4948677
            let c = libm::cosf(angle).max(0.0);
            let s = libm::sinf(angle).max(0.0);
            (libm::powf(c, 1.494_867_7), libm::powf(s, 1.494_867_7))
        }
        PanLaw::ConstantPowerMinus6dB => {
            // 中心衰减 -6.02 dB (增益 0.5)，振幅平方和恒为 1.0
            let c = libm::cosf(angle);
            let s = libm::sinf(angle);
            (c * c, s * s)
        }
    }
}

/// **声相位置的恒等规则**：`pan == 0`（或非有限）⇒ `(1.0, 1.0)`，否则走 [`pan_gains`]。
///
/// ## 谁用这条规则
///
/// **源侧与输出级共用同一条**（任务单 `#300` 起）：
///
/// - **逐轨源**：`crate::snapshot::TrackParams::pan_gains`（引擎监听）＋
///   `yeban_app::audio_clip::track_pan_gains`（CLI 离线）＋ MCP 的
///   `centered_pan_gains(source_pan, pan_gains)`；
/// - **总线／主总线输出级**：`crate::snapshot::BusOutputStage` 与 `master_pan_left/right`，
///   离线对应 `yeban_render::render::OutputStage::with_pan`（同一函数）。
///
/// ## 为什么中心必须恒等
///
/// `pan == 0` 是绝大多数工程的**中性**状态（也是"没有动过声相"的同义词）：
/// 若这里给 `(√2/2, √2/2)`，居中轨会无端低 3.01 dB，而离线导出（成品、有钉死摘要）
/// 在中心是 `(1.0, 1.0)` ⇒ 监听与导出之间出现一条**只在中性声相上**的 −3.0103 dB 差
/// （`#299` 逐字量到：监听 `0.548988640` / 导出 `0.776387155`）。
/// `#300` 的裁决是**监听对齐导出**：本函数现在是源侧的唯一落点。
///
/// ⚠ **如实登记**：这条规则在 `pan = 0` 与 `pan = ±ε` 之间有 3.01 dB 的台阶
/// （`#300` 未改，属离线的既有口径）；凡 `pan != 0` 的轨读数与修前**逐位相同**。
///
/// **必须只在构造期调用**（`cos`/`sin` 属超越函数类 [ADR-0001 D32]）。
#[must_use]
pub fn centered_pan_gains(pan: f32, law: PanLaw) -> (f32, f32) {
    if !pan.is_finite() || pan == 0.0 {
        (1.0, 1.0)
    } else {
        pan_gains(pan, law)
    }
}

/// ⭐⭐ **SFZ 立体声级**（声像族建模补全片）：对一对立体声缓冲**原地**施加
/// `width`（声场宽度）与 `position`（声像位置），是 sfizz 声像链的后两级。
///
/// ## 链条顺序（照 sfizz `Voice::panStageStereo`）
///
/// ```text
/// pan（区域声相，调用方先行施加） → width → position
/// ```
///
/// 本函数只做后两级：区域 `pan` 在夜半的落点是声部源侧的
/// [`centered_pan_gains`] 分配（见 `yeban-sfz` 摊平表的分声道通路），
/// 调用方先做完那一级再调本函数，顺序与 sfizz 一致。
///
/// ## 公式（sfizz `src/sfizz/Panning.cpp` 的 `tickWidth` / `tickPan`）
///
/// * `width`：`ν = width/100 ∈ [-1, 1]`、`w = (ν + 1) / 2`、
///   `c1 = cos(w·π/2)`、`c2 = sin(w·π/2)`；
///   `L' = c2·L + c1·R`、`R' = c1·L + c2·R`。
///   ⇒ `width = 0` 时 `L' = R' = (L + R)·√2/2`（合成单声道，自带求和补偿）；
///   `width = -100` 时左右**互换**；`width = 100` 时恒等。
///   用 mid/side 的话说：mid 增益 `c1 + c2`、side 增益 `c2 - c1`
///   （`width < 0` 时 side 反号 ⇒ 声像镜像）。
/// * `position`：与 `pan` **同一条**等功率律（[`pan_gains`] 的
///   `ConstantPowerMinus3dB`：`L ×= cos θ`、`R ×= sin θ`、
///   `θ = (position/100 + 1)·π/4`）—— sfizz 就是把 `position` 当作
///   第二个 `pan()` 级施加（**没有**交叉馈送项；交叉混合只在 `width`
///   级里）。与 `pan` 的区别只在位置：`pan` 是第一级（单声道时即其
///   定位、立体声时是平衡），`position` 在 `width` 之后移动**整个
///   已成形的声像**。
///
/// ## 中性与边界
///
/// * `width == 100 && position == 0`（即缺省组合）⇒ **逐位不变**
///   （两级各自短路跳过，⛔ 不做任何浮点运算）；
/// * 非有限的 `width` ⇒ 跳过 width 级；非有限的 `position` ⇒ 跳过
///   position 级（与 [`pan_gains`] 的非有限口径一致，⛔ 不产出 NaN 扩散）；
/// * 两缓冲长度不同 ⇒ 只处理共同前缀（`zip` 语义）；
/// * ⚠ **单声道源不要调用本函数**：sfizz 对单声道样本走 `panStageMono`，
///   `width` / `position` **完全不施加**（规范亦写明两者 "only operational
///   for stereo samples"）。夜半当前 SFZ 样本在摊平期是单声道 PCM
///   ⇒ 声部分声道通路**不**调用本函数（接线点在将来立体声样本通路的
///   源侧分配处）；本函数的判据用合成双声道缓冲钉住公式本身。
pub fn apply_stereo_width_position(left: &mut [f32], right: &mut [f32], width: f32, position: f32) {
    if width.is_finite() && width != 100.0 {
        let nu = (width / 100.0).clamp(-1.0, 1.0);
        let w = (nu + 1.0) * 0.5;
        let angle = w * core::f32::consts::FRAC_PI_2;
        let coeff1 = libm::cosf(angle);
        let coeff2 = libm::sinf(angle);
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (lv, rv) = (*l, *r);
            *l = lv * coeff2 + rv * coeff1;
            *r = lv * coeff1 + rv * coeff2;
        }
    }
    if position.is_finite() && position != 0.0 {
        let (gain_l, gain_r) = pan_gains(position / 100.0, PanLaw::ConstantPowerMinus3dB);
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            *l *= gain_l;
            *r *= gain_r;
        }
    }
}

/// 控制室 DIM 的线性增益：**−20 dB**（`10^(-20/20) = 0.1`）。
///
/// 常量写死 0.1 而不是现场算 `10f32.powf(-1.0)`：`powf` 属超越函数类，⛔ 不进
/// 实时路径；0.1 的 `f32` 近似与"先算 dB 再转线性"逐位相同（判据钉住）。
pub const MONITOR_DIM_GAIN: f32 = 0.1;

/// 监听总线 A / B（T-FIX-191）。
///
/// UI 叫 MON A / MON B（`active-monitor` 是 `"main"` / `"alt"`）；引擎侧叫
/// 总线 A / B：`A = main`（主监听），`B = alt`（备用监听）。两路各有独立的
/// 增益 trim 与静音（见 [`MonitorControls`]）；`switch-monitor` 选中的那一路
/// 喂给输出 —— 切换是**真路由**，不是界面状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MonitorBus {
    /// 主监听（UI 的 MON A / `active-monitor` 的 `"main"`）。
    A = 0,
    /// 备用监听（UI 的 MON B / `active-monitor` 的 `"alt"`）。
    B = 1,
}

impl MonitorBus {
    /// UI 传来的名字（`"main"` / `"alt"`）→ 总线；其它名字返回 `None`
    ///（调用方原样不动 —— 未知名字 ⛔ 不静默切总线）。
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "main" => Some(Self::A),
            "alt" => Some(Self::B),
            _ => None,
        }
    }

    /// 总线 → UI 名字（状态行回显用）。
    #[must_use]
    pub fn as_name(self) -> &'static str {
        match self {
            Self::A => "main",
            Self::B => "alt",
        }
    }
}

/// 控制室监听开关（DIM / MONO / SIDE）与监听总线 A/B 的**跨线程共享态**。
///
/// * **谁写**：控制线程（`yeban-app` 的控制室回调经 `EngineHost` 写）；
/// * **谁读**：实时线程（`EngineRuntime::process_quantum` 每块读一次快照）；
/// * **为什么是原子布尔**：设备腿上运行时归 cpal 回调线程所有，控制面拿不到
///   `&mut EngineRuntime` ⇒ 开关只能走共享原子（与 [`crate::transport::TransportMirror`]
///   的镜面纪律同一条：`Relaxed` 足够——标志是"下一块就生效"的量规，不参与任何
///   跨标志的排序契约；读到旧值最多晚一个量子，⛔ 不会撕裂）。
/// * **挥发性会话运行态**（与 [`crate::rt::EngineRuntime`] 的 `band_solo` 同层）：
///   ⛔ 不进快照、不进工程、不进撤销栈；`reload` 建新运行时由宿主把旧值拷过去
///   （见 `EngineHost::monitor_controls`），⛔ 不静默归零。
/// * **无状态**：三个开关都是逐样本的纯函数（见 [`apply_monitor`]），没有任何滤波器
///   状态 ⇒ 关掉的下一个量子输出与从未开过**逐位相同**。
/// * **监听总线（T-FIX-191）**：选中总线＋每路的增益 trim／静音也住在这里，
///   同样是原子（增益以 `f32` 位型存进 `AtomicU32` —— `Relaxed` 下读到的
///   永远是某一次完整写入的位型，⛔ 不会撕裂）；默认两路增益均为 1.0（unity）、
///   均不静音、选中 A —— 未校准前切换是透明的（见判据 B6），可听差异来自
///   各自独立的 trim／静音校准（判据 B1–B3 证明路由真实）。
pub struct MonitorControls {
    dim: AtomicBool,
    mono: AtomicBool,
    side: AtomicBool,
    bus: AtomicU8,
    bus_a_gain: AtomicU32,
    bus_b_gain: AtomicU32,
    bus_a_mute: AtomicBool,
    bus_b_mute: AtomicBool,
}

impl Default for MonitorControls {
    /// 全关、总线 A、两路增益 unity、均不静音的初始态。
    ///
    /// 手写 `Default`（不用 derive）：增益的零值是 0.0（静音），⛔ 不是 unity。
    fn default() -> Self {
        Self {
            dim: AtomicBool::new(false),
            mono: AtomicBool::new(false),
            side: AtomicBool::new(false),
            bus: AtomicU8::new(MonitorBus::A as u8),
            bus_a_gain: AtomicU32::new(1.0f32.to_bits()),
            bus_b_gain: AtomicU32::new(1.0f32.to_bits()),
            bus_a_mute: AtomicBool::new(false),
            bus_b_mute: AtomicBool::new(false),
        }
    }
}

impl MonitorControls {
    /// 全关的初始态。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 一次读出三个标志（实时侧每块读一次；`Relaxed` 见结构体文档）。
    #[must_use]
    pub fn snapshot(&self) -> (bool, bool, bool) {
        (
            self.dim.load(Ordering::Relaxed),
            self.mono.load(Ordering::Relaxed),
            self.side.load(Ordering::Relaxed),
        )
    }

    /// 一次读出**当前选中总线**的增益与静音（实时侧每块读一次，与 [`Self::snapshot`]
    /// 同一次量子里先后读 —— 总线选择与 trim 之间无跨字段排序契约，读到旧值
    /// 最多晚一个量子）。
    #[must_use]
    pub fn snapshot_bus(&self) -> (MonitorBus, f32, bool) {
        let bus = self.bus();
        (bus, self.bus_gain(bus), self.bus_mute(bus))
    }

    /// 把另一份的三个标志与总线状态拷过来（宿主在 `reload` / `open_device` 换代时用）。
    pub fn copy_from(&self, other: &Self) {
        let (dim, mono, side) = other.snapshot();
        self.set_dim(dim);
        self.set_mono(mono);
        self.set_side(side);
        self.set_bus(other.bus());
        self.set_bus_gain(MonitorBus::A, other.bus_gain(MonitorBus::A));
        self.set_bus_gain(MonitorBus::B, other.bus_gain(MonitorBus::B));
        self.set_bus_mute(MonitorBus::A, other.bus_mute(MonitorBus::A));
        self.set_bus_mute(MonitorBus::B, other.bus_mute(MonitorBus::B));
    }

    /// 选中监听总线（MON A / MON B 回调的落点）。
    pub fn set_bus(&self, bus: MonitorBus) {
        self.bus.store(bus as u8, Ordering::Relaxed);
    }

    /// 当前选中的监听总线（控制面读口；非法位型兜底为 A —— 位型只由本模块写，
    /// 正常情况下到不了这里）。
    #[must_use]
    pub fn bus(&self) -> MonitorBus {
        match self.bus.load(Ordering::Relaxed) {
            1 => MonitorBus::B,
            _ => MonitorBus::A,
        }
    }

    /// 某路总线的增益 trim（校准口；当前 UI 未暴露，由判据与后续校准面调用）。
    ///
    /// 非法值（非有限／负）钳到 0.0（静音、安全值）再存 —— 实时侧读到的永远
    /// 是可用的增益。
    pub fn set_bus_gain(&self, bus: MonitorBus, gain: f32) {
        let gain = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            0.0
        };
        match bus {
            MonitorBus::A => self.bus_a_gain.store(gain.to_bits(), Ordering::Relaxed),
            MonitorBus::B => self.bus_b_gain.store(gain.to_bits(), Ordering::Relaxed),
        }
    }

    /// 某路总线的增益 trim 当前值（控制面读口）。
    #[must_use]
    pub fn bus_gain(&self, bus: MonitorBus) -> f32 {
        let bits = match bus {
            MonitorBus::A => self.bus_a_gain.load(Ordering::Relaxed),
            MonitorBus::B => self.bus_b_gain.load(Ordering::Relaxed),
        };
        f32::from_bits(bits)
    }

    /// 某路总线的静音（校准口）。
    pub fn set_bus_mute(&self, bus: MonitorBus, mute: bool) {
        match bus {
            MonitorBus::A => self.bus_a_mute.store(mute, Ordering::Relaxed),
            MonitorBus::B => self.bus_b_mute.store(mute, Ordering::Relaxed),
        }
    }

    /// 某路总线的静音当前值（控制面读口）。
    #[must_use]
    pub fn bus_mute(&self, bus: MonitorBus) -> bool {
        match bus {
            MonitorBus::A => self.bus_a_mute.load(Ordering::Relaxed),
            MonitorBus::B => self.bus_b_mute.load(Ordering::Relaxed),
        }
    }

    /// DIM 开关（`true` = 输出 −20 dB）。
    pub fn set_dim(&self, dim: bool) {
        self.dim.store(dim, Ordering::Relaxed);
    }

    /// MONO 开关（`true` = `(L+R)/2` 送双声道）。
    pub fn set_mono(&self, mono: bool) {
        self.mono.store(mono, Ordering::Relaxed);
    }

    /// SIDE 开关（`true` = 双声道都送 `L−R`）。
    pub fn set_side(&self, side: bool) {
        self.side.store(side, Ordering::Relaxed);
    }

    /// DIM 当前值（控制面读口）。
    #[must_use]
    pub fn dim(&self) -> bool {
        self.dim.load(Ordering::Relaxed)
    }

    /// MONO 当前值（控制面读口）。
    #[must_use]
    pub fn mono(&self) -> bool {
        self.mono.load(Ordering::Relaxed)
    }

    /// SIDE 当前值（控制面读口）。
    #[must_use]
    pub fn side(&self) -> bool {
        self.side.load(Ordering::Relaxed)
    }
}

/// 控制室监听处理：把 DIM / MONO / SIDE 三个开关作用到一对立体声缓冲上。
///
/// 落点在 [`crate::rt::EngineRuntime::process_quantum`]（监听总线末端，`band_solo`
/// 之后、写出到声卡之前；母线电平已在 `render_block` 里按未处理的混音计完 ⇒
/// 监听开关**不污染电平读数**；离线渲染（`EngineHost::render_into`）走旁通 ⇒
/// 监听开关**不污染导出文件**）。
///
/// 顺序是**契约**的一部分（浮点乘法不满足结合律，且 MONO/SIDE 不交换）：
/// **先 SIDE、后 MONO、最后 DIM**。SIDE 先算差分（`L−R`）再下混 ⇒
/// SIDE+MONO 同时开仍是差分信号（可听）；反过来（先 MONO 后 SIDE）会把
/// `(L+R)/2` 的左右相减得 **0** ⇒ 双开变静音，那是错的。
/// DIM 是纯标量增益，放最后（差分/下混在满刻度上算，精度最好）。
///
/// * `side`：两声道都写 `L−R`（`S = L−R`，即"只听差分"）；
/// * `mono`：两声道都写 `(L+R)/2`（与单声道下混 `(L+R)·0.5` 同式）；
/// * `dim`：两声道各乘 [`MONITOR_DIM_GAIN`]（−20 dB）。
///
/// 实时约束：逐样本只有加/减/乘（每帧至多 3 次乘加），**零分配、零锁、零 I/O、零除法、
/// 零超越函数** [MUST-GATE-001]。三开关全关时**整段跳过、一个样本都不碰**
/// ⇒ 默认态的输出与接线前**逐位相同**（与 `pan_bus` / `scale_bus` 的跳过口径同一条）。
/// 两缓冲长度不同时只处理共同前缀（`zip` 语义，与 [`apply_stereo_width_position`] 同条）。
pub fn apply_monitor(left: &mut [f32], right: &mut [f32], dim: bool, mono: bool, side: bool) {
    if !dim && !mono && !side {
        return;
    }
    if side {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let s = *l - *r;
            *l = s;
            *r = s;
        }
    }
    if mono {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let m = (*l + *r) * 0.5;
            *l = m;
            *r = m;
        }
    }
    if dim {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            *l *= MONITOR_DIM_GAIN;
            *r *= MONITOR_DIM_GAIN;
        }
    }
}

/// 监听总线级（T-FIX-191 / 审计 050）：把**当前选中总线**的增益 trim／静音与
/// B 路的单声道参考口径作用到一对立体声缓冲上。
///
/// 落点与 [`apply_monitor`] 同一处（`process_quantum`，监听总线最末端），跑在
/// DIM/MONO/SIDE **之前**：总线增益是该路监听的校准 trim、静音是该路的 mute；
/// 下游的 DIM/MONO/SIDE 是监听段的全局处理，对选中的那一路生效。
///
/// * **A 路（main，近场全频立体声）**：逐位保持 T-FIX-191 的旧路径 —— 静音写 0、
///   增益 `== 1.0` 时一个样本都不碰，否则双声道各乘 `gain`。
/// * **B 路（alt，单声道参考）**：先写 `m = (L+R) * 0.5`（**等幅**下混，不是
///   等功率；不额外加 3 dB），再令 `L = R = m * gain`。静音仍全写 0。
///   B 路因此永远是单声道；A 路没有被这套下混碰到。
///
/// 顺序是**约定**（判据逐位钉住组合结果）：总线级先定走哪路、该路多响，监听
/// 开关再对选中的路做差分／下混／衰减 —— 路由在前、处理在后。
///
/// * `gain`：选中总线的 trim（默认 1.0）；
/// * `mute`：选中总线静音 ⇒ 双声道写 0（⛔ 不是"跳过" —— 静音必须真的出 0）。
///
/// 实时约束与 [`apply_monitor`] 同条：逐样本只有加／乘／写 0，**零分配、零锁、
/// 零 I/O、零除法、零超越函数** [MUST-GATE-001]。两缓冲长度不同时只处理共同
/// 前缀（`zip` 语义）。
pub fn apply_monitor_bus(
    left: &mut [f32],
    right: &mut [f32],
    bus: MonitorBus,
    gain: f32,
    mute: bool,
) {
    if mute {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            *l = 0.0;
            *r = 0.0;
        }
        return;
    }
    match bus {
        MonitorBus::A => {
            if gain == 1.0 {
                return;
            }
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                *l *= gain;
                *r *= gain;
            }
        }
        MonitorBus::B => {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                let m = (*l + *r) * 0.5;
                *l = m * gain;
                *r = m * gain;
            }
        }
    }
}

/// 盲听 A/B 的等功率交叉淡化时长（毫秒）—— [ARCH-RT-005] / [RSK-30]。
///
/// 规范值 **30 ms**；48 kHz 下折合 [`crossfade_len_frames`] = **1440** 采样点。
pub const AUDITION_CROSSFADE_MS: f32 = 30.0;

/// 盲听预滚缓冲（采样点）—— [ARCH-RT-005]。
///
/// 规范值 **2048**（42.7 ms @ 48 kHz），**足以覆盖** 30 ms 淡化所需的 1440 采样点；
/// 这一覆盖关系由 `tests::preroll_covers_the_crossfade_at_any_supported_rate` 钉住。
pub const AUDITION_PREROLL_SAMPLES: usize = 2048;

/// 30 ms 淡化在给定采样率下的**帧数**。
///
/// ⚠ **不写死 1440**：1440 只是 48 kHz 的取值；本函数按
/// `采样率 × 时长` 换算 ⇒ 96 kHz 得 2880。⛔ 任何把 1440 当常量的做法都会
/// 让 96 kHz 的淡化缩短一半。
///
/// 非有限或非正的采样率按 **1 帧**兜底（⛔ 不返回 0 —— 0 会让淡化**从不下拍**）。
#[must_use]
pub fn crossfade_len_frames(sample_rate: f32) -> usize {
    let frames = (sample_rate * AUDITION_CROSSFADE_MS / 1000.0).round();
    if frames.is_finite() && frames >= 1.0 {
        frames as usize
    } else {
        1
    }
}

/// [ARCH-RT-005] 片 3：**按采样率放大后的**预滚帧数 —— 调用侧必须用它，
/// ⛔ **不要**直接用 [`AUDITION_PREROLL_SAMPLES`]。
///
/// ## 为什么需要这个函数
///
/// [`AUDITION_PREROLL_SAMPLES`] = **2048** 是**按 48 kHz 定**的：它覆盖 48 kHz 的
/// 30 ms 淡化（1440）绰绰有余。但 96 kHz 的 30 ms 淡化需要
/// [`crossfade_len_frames`]`(96_000.0)` = **2880 > 2048** ⇒ 在那个采样率下，
/// 用裸常量会让第二分支的**准备时间短于淡化本身**。
/// 这条边界不是猜的：`tests::preroll_covers_the_crossfade_at_any_supported_rate`
/// 里已经登记了它，并写着"调用侧须放大预滚" —— 本函数就是那个调用侧口径。
///
/// ## 口径
///
/// 1. **至少覆盖一整段淡化**（`crossfade_len_frames`）；
/// 2. **不低于**规范下限 [`AUDITION_PREROLL_SAMPLES`]（48 kHz 下结果不变 ⇒ 零回退）；
/// 3. 再**向上取到 2 的幂**：预滚环按位与取模（`& (len − 1)`），⛔ 回调里不做除法。
///
/// ⚠ 非有限 / 非正的采样率由 [`crossfade_len_frames`] 兜到 1，再被第 2 条抬到 2048
/// ⇒ 结果永远 ≥ 2048 且是 2 的幂。
#[must_use]
pub fn audition_preroll_frames(sample_rate: f32) -> usize {
    crossfade_len_frames(sample_rate)
        .max(AUDITION_PREROLL_SAMPLES)
        .next_power_of_two()
}

/// 等功率交叉淡化的增益对 `(淡出, 淡入)`，`t ∈ [0, 1]`。
///
/// 曲线是**精确**的正弦/余弦：`淡出 = cos(t·π/2)`、`淡入 = sin(t·π/2)`，于是
/// **`淡出² + 淡入² = 1`**（[RSK-30]：⛔ 不用线性淡化 —— 那在中点掉到
/// `0.5² + 0.5² = 0.5`，即 **−3 dB 的功率凹陷**）。
///
/// 越界 `t` 先钳到 `[0, 1]`；非有限按 `t = 0`（起淡）处理。本函数**无堆分配**、
/// 无锁、无 I/O，可在实时回调内逐样本调用。
#[must_use]
pub fn crossfade_gains(t: f32) -> (f32, f32) {
    let clamped = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let angle = clamped * core::f32::consts::FRAC_PI_2;
    (libm::cosf(angle), libm::sinf(angle))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [ARCH-RT-005] / [RSK-30]：淡化曲线必须是**等功率**的，⛔ 不是线性。
    ///
    /// 读数一（等功率）：145 个位置上 `淡出² + 淡入²` 与 1 的偏差 ≤ 1e-5。
    /// 读数二（反线性）：中点 `t = 0.5` 的增益必须 ≈ **0.7071**，并且与**线性**值 0.5
    /// 相差 ≥ **0.2** ⇒ ⭐ 这一条才是"曲线不是线性"的证据（⛔ 只测等式测不出线性凹陷）。
    #[test]
    fn audition_crossfade_is_equal_power_not_linear() {
        let mut worst = 0.0f32;
        for index in 0..=144 {
            let t = index as f32 / 144.0;
            let (out_gain, in_gain) = crossfade_gains(t);
            let power = out_gain * out_gain + in_gain * in_gain;
            worst = worst.max((power - 1.0).abs());
        }
        println!("[mixer] 等功率最大偏差 = {worst:e}");
        assert!(worst <= 1e-5, "等功率偏差过大：{worst}");

        let (out_mid, in_mid) = crossfade_gains(0.5);
        let linear = 0.5f32;
        println!("[mixer] 中点 淡出={out_mid} 淡入={in_mid}；线性值={linear}");
        assert!(
            (out_mid - core::f32::consts::FRAC_1_SQRT_2).abs() <= 1e-5,
            "中点淡出必须 ≈ 1/√2 = 0.7071，实得 {out_mid}"
        );
        assert!(
            (out_mid - linear).abs() >= 0.2,
            "⭐ 反线性证据：中点必须明显偏离线性 0.5（实得 {out_mid}）⇒ 否则说明用了线性淡化"
        );
        assert!(
            (in_mid - out_mid).abs() <= 1e-6,
            "中点两侧必须对称（实得 {in_mid}）"
        );
    }

    /// [ARCH-RT-005]：端点与单调性 —— `t = 0` 全淡出、`t = 1` 全淡入，
    /// 且淡出**不增**、淡入**不减**（逐样本无回头）。
    #[test]
    fn audition_crossfade_endpoints_and_monotonicity() {
        assert_eq!(crossfade_gains(0.0), (1.0, 0.0), "t=0：必须全淡出");
        let (out_end, in_end) = crossfade_gains(1.0);
        assert!(
            out_end.abs() <= 1e-7 && (in_end - 1.0).abs() <= 1e-7,
            "t=1：必须全淡入"
        );
        // 越界与非有限：钳制/兜底（⛔ 不得产生 NaN 或反向增益）
        assert_eq!(crossfade_gains(-1.0), (1.0, 0.0), "负 t 钳到 0");
        assert_eq!(crossfade_gains(2.0), crossfade_gains(1.0), "t>1 钳到 1");
        assert_eq!(crossfade_gains(f32::NAN), (1.0, 0.0), "NaN 按起淡处理");
        let mut previous_out = f32::INFINITY;
        let mut previous_in = f32::NEG_INFINITY;
        for index in 0..=1000 {
            let (out_gain, in_gain) = crossfade_gains(index as f32 / 1000.0);
            assert!(
                out_gain <= previous_out + 1e-6,
                "淡出必须单调不增（第 {index} 点）"
            );
            assert!(
                in_gain >= previous_in - 1e-6,
                "淡入必须单调不减（第 {index} 点）"
            );
            previous_out = out_gain;
            previous_in = in_gain;
        }
    }

    /// [ARCH-RT-005]：**30 ms 是按时间定义**的 ⇒ 长度必须随采样率换算（⛔ 不写死 1440）。
    #[test]
    fn audition_crossfade_length_is_time_derived() {
        assert_eq!(crossfade_len_frames(48_000.0), 1440, "48 kHz ⇒ 规范值 1440");
        assert_eq!(
            crossfade_len_frames(96_000.0),
            2880,
            "96 kHz ⇒ 2880（⭐ 证明未写死）"
        );
        assert_eq!(
            crossfade_len_frames(44_100.0),
            1323,
            "44.1 kHz ⇒ 1323（30 ms 四舍五入）"
        );
        // 退化输入兜底：⛔ 不得为 0（0 会让淡化永不下拍）
        assert_eq!(crossfade_len_frames(0.0), 1, "0 采样率兜底为 1");
        assert_eq!(crossfade_len_frames(f32::NAN), 1, "NaN 采样率兜底为 1");
        println!(
            "[mixer] 淡化帧数: 48k={} 96k={} 44.1k={}",
            crossfade_len_frames(48_000.0),
            crossfade_len_frames(96_000.0),
            crossfade_len_frames(44_100.0)
        );
    }

    /// [ARCH-RT-005]：预滚缓冲 **2048** 必须**覆盖** 30 ms 淡化所需的帧数（规范说"充分覆盖"）。
    ///
    /// ⭐ 这是**不等式**判据（⛔ 不是"计数 ≥ 地板"那类反向指标）：左边是规范常量，
    /// 右边是按时长算出的**实际需要** ⇒ 两者都会变，等式/不等式才有信息量。
    #[test]
    fn preroll_covers_the_crossfade_at_any_supported_rate() {
        assert_eq!(AUDITION_PREROLL_SAMPLES, 2048, "规范值 2048");
        let needed_48k = crossfade_len_frames(48_000.0);
        let margin = AUDITION_PREROLL_SAMPLES.saturating_sub(needed_48k);
        println!(
            "[mixer] 预滚余量（48k）= {AUDITION_PREROLL_SAMPLES} − {needed_48k} = {margin} 采样点"
        );
        assert!(
            AUDITION_PREROLL_SAMPLES >= needed_48k,
            "预滚必须覆盖 48 kHz 的 30 ms 淡化（需要 {needed_48k}）"
        );
        assert!(margin > 0, "⭐ 余量必须报数值且为正（实得 {margin}）");
        // 96 kHz 下 30 ms 需要 2880 > 2048 ⇒ ⭐ 这正是"2048 是按 48 kHz 定的"的证据，
        // 也是本项**未在 96 kHz 下声称覆盖**的诚实边界（登记为下一件待做的调用侧约束）。
        let needed_96k = crossfade_len_frames(96_000.0);
        println!(
            "[mixer] ⚠ 96 kHz 需要 {needed_96k} > 预滚 {AUDITION_PREROLL_SAMPLES} ⇒ 调用侧须放大预滚"
        );
        assert!(
            needed_96k > AUDITION_PREROLL_SAMPLES,
            "96 kHz 的边界必须成立，否则上面那行注释失真"
        );
    }

    /// 声相定律：左/中/右三点的增益必须落在**声明值**上（公式 + 容差）。
    #[test]
    fn pan_gains_land_on_the_declared_constant_power_curve() {
        let law = PanLaw::ConstantPowerMinus3dB;
        let (left, right) = pan_gains(-1.0, law);
        assert!((left - 1.0).abs() < 1e-7, "全左的左增益必须是 1.0: {left}");
        assert!(right.abs() < 1e-7, "全左的右增益必须 ≈ 0: {right}");

        let (left, right) = pan_gains(1.0, law);
        assert!(left.abs() < 1e-7, "全右的左增益必须 ≈ 0: {left}");
        assert!(
            (right - 1.0).abs() < 1e-7,
            "全右的右增益必须是 1.0: {right}"
        );

        let (left, right) = pan_gains(0.0, law);
        assert!(
            (left - core::f32::consts::FRAC_1_SQRT_2).abs() < 1e-7,
            "居中的左增益必须是 √2/2: {left}"
        );
        assert!((left - right).abs() < 1e-7, "居中必须左右对称");
    }

    /// ⭐ 输出级的中心恒等：`pan == 0` ⇒ **逐位** `(1, 1)`；非零 ⇒ 与 `pan_gains` 逐位相同。
    ///
    /// 这条判据同时是"中性总线/中性主总线不衰减"的**构造期**证据：
    /// 实时侧只看这对增益的 `!= 1.0` 分支，因此 `(1,1)` 就意味着一个样本都不碰。
    #[test]
    fn centered_pan_gains_is_exactly_identity_at_the_centre_and_the_curve_elsewhere() {
        let law = PanLaw::ConstantPowerMinus3dB;
        for pan in [0.0f32, -0.0] {
            let (left, right) = centered_pan_gains(pan, law);
            assert_eq!(
                (left.to_bits(), right.to_bits()),
                (1.0f32.to_bits(), 1.0f32.to_bits()),
                "pan={pan}（含 -0.0）必须逐位恒等 (1,1)"
            );
        }
        for pan in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (left, right) = centered_pan_gains(pan, law);
            assert_eq!(
                (left.to_bits(), right.to_bits()),
                (1.0f32.to_bits(), 1.0f32.to_bits()),
                "非有限 pan={pan} 必须退回恒等 (1,1)"
            );
        }
        for pan in [-1.0f32, -0.5, 0.25, 0.5, 1.0] {
            let centered = centered_pan_gains(pan, law);
            let raw = pan_gains(pan, law);
            assert_eq!(
                (centered.0.to_bits(), centered.1.to_bits()),
                (raw.0.to_bits(), raw.1.to_bits()),
                "非零 pan={pan} 必须与 pan_gains 逐位相同（同一条曲线）"
            );
        }
    }

    /// 等功率性：`gain_l² + gain_r² == 1` 在整条 `pan` 范围上成立（0.1 步长扫描）。
    #[test]
    fn constant_power_holds_across_the_pan_range() {
        let law = PanLaw::ConstantPowerMinus3dB;
        let mut pan = -1.0f32;
        while pan <= 1.0 {
            let (left, right) = pan_gains(pan, law);
            let power = left * left + right * right;
            assert!(
                (power - 1.0).abs() < 1e-6,
                "pan {pan}: 增益平方和应恒为 1, 实际 {power}"
            );
            pan += 0.1;
        }
    }

    /// **判据**：全部四种声相衰减律均满足端点契约、中心衰减契约与对称性契约。
    #[test]
    fn all_pan_laws_meet_boundary_and_center_contracts() {
        for law in [
            PanLaw::ConstantPowerMinus3dB,
            PanLaw::Linear,
            PanLaw::ConstantPowerMinus4_5dB,
            PanLaw::ConstantPowerMinus6dB,
        ] {
            // 端点契约：全左 pan = -1.0 时左声道 1.0、右声道 0.0；全右 pan = 1.0 时左声道 0.0、右声道 1.0
            let (l_left, r_left) = pan_gains(-1.0, law);
            assert!(
                (l_left - 1.0).abs() < 1e-6 && r_left.abs() < 1e-6,
                "law={law:?} pan=-1.0 端点异常: left={l_left}, right={r_left}"
            );
            let (l_right, r_right) = pan_gains(1.0, law);
            assert!(
                l_right.abs() < 1e-6 && (r_right - 1.0).abs() < 1e-6,
                "law={law:?} pan=1.0 端点异常: left={l_right}, right={r_right}"
            );

            // 对称性契约：pan_gains(-p) 与 pan_gains(p) 互为左右镜像
            for p in [0.25f32, 0.5, 0.75] {
                let (l_pos, r_pos) = pan_gains(p, law);
                let (l_neg, r_neg) = pan_gains(-p, law);
                assert!(
                    (l_pos - r_neg).abs() < 1e-6 && (r_pos - l_neg).abs() < 1e-6,
                    "law={law:?} 对称性异常: p={p}"
                );
            }

            // 恒等落点契约：centered_pan_gains 在居中时必须保持 (1.0, 1.0)
            let centered = centered_pan_gains(0.0, law);
            assert_eq!(
                centered,
                (1.0, 1.0),
                "law={law:?} 居中必须保持恒等 (1.0, 1.0)"
            );
        }

        // 中心衰减精确度验证
        let (l_3db, r_3db) = pan_gains(0.0, PanLaw::ConstantPowerMinus3dB);
        let center_3db = 20.0 * libm::log10f(l_3db);
        assert!(
            (center_3db - (-3.0103)).abs() < 0.01,
            "3dB 中心衰减异常: {center_3db}"
        );
        assert_eq!(l_3db, r_3db);

        let (l_lin, r_lin) = pan_gains(0.0, PanLaw::Linear);
        assert!((l_lin - 0.5).abs() < 1e-6);
        assert!((r_lin - 0.5).abs() < 1e-6);
        // Linear 线性守恒：整条范围内 left + right == 1.0
        let mut p = -1.0f32;
        while p <= 1.0 {
            let (l, r) = pan_gains(p, PanLaw::Linear);
            assert!((l + r - 1.0).abs() < 1e-6, "Linear 线性增益和异常: {l}+{r}");
            p += 0.1;
        }

        let (l_4_5db, r_4_5db) = pan_gains(0.0, PanLaw::ConstantPowerMinus4_5dB);
        let center_4_5db = 20.0 * libm::log10f(l_4_5db);
        assert!(
            (center_4_5db - (-4.5000)).abs() < 0.01,
            "4.5dB 中心衰减异常: {center_4_5db}"
        );
        assert!((l_4_5db - r_4_5db).abs() < 1e-6);

        let (l_6db, r_6db) = pan_gains(0.0, PanLaw::ConstantPowerMinus6dB);
        assert!((l_6db - 0.5).abs() < 1e-6, "6dB 中心衰减异常: {l_6db}");
        assert!((r_6db - 0.5).abs() < 1e-6, "6dB 中心衰减异常: {r_6db}");
        assert!(
            (l_6db - r_6db).abs() < 1e-6,
            "6dB 左右对称异常: {l_6db} vs {r_6db}"
        );
        // ConstantPowerMinus6dB 恒等能量守恒: cos² + sin² == 1.0
        let mut p = -1.0f32;
        while p <= 1.0 {
            let (l, r) = pan_gains(p, PanLaw::ConstantPowerMinus6dB);
            assert!((l + r - 1.0).abs() < 1e-6, "6dB 增益和异常: {l}+{r}");
            p += 0.1;
        }
    }

    /// 退化输入：`NaN`/越界 `pan` 必须被钳制，绝不产生 `NaN`。
    #[test]
    fn degenerate_pan_values_are_clamped() {
        for pan in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let (left, right) = pan_gains(pan, PanLaw::ConstantPowerMinus3dB);
            assert!(
                left.is_finite() && right.is_finite(),
                "pan {pan} 产生了非有限增益"
            );
        }
        let (left, right) = pan_gains(-3.0, PanLaw::ConstantPowerMinus3dB);
        assert!(
            (left - 1.0).abs() < 1e-7 && right.abs() < 1e-7,
            "越界必须钳到全左"
        );
        let (left, right) = pan_gains(3.0, PanLaw::ConstantPowerMinus3dB);
        assert!(
            left.abs() < 1e-7 && (right - 1.0).abs() < 1e-7,
            "越界必须钳到全右"
        );
    }

    // -----------------------------------------------------------------------
    // 上移的机械证据（类型/函数/常量同一性 + 无第二份实现）
    // -----------------------------------------------------------------------

    /// 判据：engine 的 `BusLimiter` 与 dsp 的 `Limiter` **是同一个东西**（不是同构复制品）。
    ///
    /// 这是编译期判据（类型赋值）+ 运行期判据（函数地址相等 + 常量位模式相等）。
    /// 注入：在 engine 里偷偷加回一份自己的限制器类型或 `soft_knee`
    /// ⇒ 类型赋值与 `fn_addr_eq` 双双编译失败/变红。
    #[test]
    fn engine_bus_limiter_is_literally_the_dsp_limiter() {
        // 类型同一性（编译期）：dsp 类型的变量可以直接由 engine 路径构造。
        let via_engine: yeban_dsp::limiter::Limiter = BusLimiter::new();
        let via_dsp: yeban_dsp::limiter::Limiter = yeban_dsp::limiter::Limiter::new();
        assert_eq!(via_engine.gain().to_bits(), via_dsp.gain().to_bits());

        // 方法同一性（地址相等）：这些**必须**是同一个函数项，而不是两份同构实现。
        let engine_process: fn(&mut BusLimiter, &mut [f32], &mut [f32]) -> usize =
            BusLimiter::process_stereo;
        let dsp_process: fn(&mut yeban_dsp::limiter::Limiter, &mut [f32], &mut [f32]) -> usize =
            yeban_dsp::limiter::Limiter::process_stereo;
        assert!(core::ptr::fn_addr_eq(engine_process, dsp_process));

        let engine_new: fn() -> BusLimiter = BusLimiter::new;
        let dsp_new: fn() -> yeban_dsp::limiter::Limiter = yeban_dsp::limiter::Limiter::new;
        assert!(core::ptr::fn_addr_eq(engine_new, dsp_new));

        let engine_reset: fn(&mut BusLimiter) = BusLimiter::reset;
        let dsp_reset: fn(&mut yeban_dsp::limiter::Limiter) = yeban_dsp::limiter::Limiter::reset;
        assert!(core::ptr::fn_addr_eq(engine_reset, dsp_reset));

        // 常量同一性（逐位）：engine 路径读到的五个规范常量就是 dsp 的那五个。
        assert_eq!(LOOKAHEAD_SAMPLES, yeban_dsp::limiter::LOOKAHEAD_SAMPLES);
        assert_eq!(
            LIMITER_LATENCY_FRAMES,
            yeban_dsp::limiter::LIMITER_LATENCY_FRAMES
        );
        assert_eq!(
            LIMITER_THRESHOLD.to_bits(),
            yeban_dsp::limiter::LIMITER_THRESHOLD.to_bits()
        );
        assert_eq!(
            LIMITER_CEILING.to_bits(),
            yeban_dsp::limiter::LIMITER_CEILING.to_bits()
        );
        assert_eq!(
            LIMITER_RELEASE_PER_SAMPLE.to_bits(),
            yeban_dsp::limiter::LIMITER_RELEASE_PER_SAMPLE.to_bits()
        );

        // 母线限制器给**引擎输出**引入的延迟常量（[ADR-0001 D44(b)] 回填用的那个数）
        // 必须是 dsp 环长的 u32 投影 —— 不许在 engine 侧写死第二个 33。
        assert_eq!(
            usize::try_from(BUS_LIMITER_LATENCY_FRAMES).expect("33 能装进 usize"),
            yeban_dsp::limiter::LOOKAHEAD_SAMPLES,
            "BUS_LIMITER_LATENCY_FRAMES 必须等于 dsp 的前瞻环长"
        );
        assert_eq!(BUS_LIMITER_LATENCY_FRAMES, 33, "前瞻环长是 33 帧");
    }

    /// 判据：**engine 侧没有第二份限制器实现**（源码级机械检查）。
    ///
    /// `include_str!("mixer.rs")` 读到本文件自身的源码；断言其中不出现实现记号。
    /// 记号用 `concat!` 拼出来，避免判据自己的字面量命中自己。
    ///
    /// 注入：把 `yeban_dsp::limiter` 的实现复制进本文件（例如加回环形缓冲与
    /// `soft_knee`）⇒ 本判据立即变红。
    #[test]
    fn engine_mixer_module_has_no_second_limiter_implementation() {
        let source = include_str!("mixer.rs");
        let forbidden = [
            concat!("struct", " BusLimiter", " {"),
            concat!("impl", " BusLimiter"),
            concat!("struct", " Limiter", " {"),
            concat!("impl", " Limiter"),
            concat!("fn", " soft_knee("),
            concat!("fn", " nan_to_zero("),
            concat!("const", " LOOKAHEAD_SAMPLES"),
            concat!("const", " LIMITER_LATENCY_FRAMES"),
            concat!("const", " LIMITER_THRESHOLD"),
            concat!("const", " LIMITER_CEILING"),
            concat!("const", " LIMITER_RELEASE_PER_SAMPLE"),
        ];
        for needle in forbidden {
            assert!(
                !source.contains(needle),
                "engine 的 mixer.rs 里出现了实现记号 `{needle}` —— 上移之后这里只允许 `pub use`"
            );
        }
        assert!(
            source.contains("pub use yeban_dsp::limiter::"),
            "engine 的 mixer.rs 必须是 dsp 限制器的再导出"
        );
    }
    /// 判据（**R60：两条契约**）：声相律的**两个端点**，f32 实测读数。
    ///
    /// * 硬左（`pan = -1`）：右增益**恰好**是 `+0.0`（`sin(0) == 0`，逐位成立）；
    /// * 硬右（`pan = +1`）：左增益**不是 0** —— `cos(FRAC_PI_2 as f32)` 实测
    ///   `-4.371139e-8`（f32 的 `π/2` 不精确）⇒ 契约写成"有限、且落在 `[-1e-6, 0.0]`"，
    ///   ⛔ 不写"等于 0"（那是错的）。
    ///
    /// ⚠ **负号是真的**：控制侧把这两个增益发进引擎之前**必须 clamp 到 `>= 0`**，
    /// 否则引擎"有限且非负"的值规则会拒掉硬右的左增益（静默丢失）。
    /// `rt.rs` 有一条判据钉住"负值被计数拒绝"。
    #[test]
    fn pan_law_endpoints_are_exact_zero_on_one_side_and_tiny_negative_on_the_other() {
        let (left_l, left_r) = pan_gains(-1.0, PanLaw::default());
        assert_eq!(left_l, 1.0, "硬左的左增益是 1.0");
        assert!(
            left_r == 0.0,
            "硬左的右增益必须恰好是 +0.0（实得 {left_r:?}）"
        );
        let (right_l, right_r) = pan_gains(1.0, PanLaw::default());
        assert!(
            right_l.is_finite() && right_r.is_finite(),
            "两个端点都必须有限"
        );
        assert!(
            (-1e-6..=0.0).contains(&right_l),
            "硬右的左增益是「极小负值或 0」（实测 -4.371139e-8，实得 {right_l:?}）"
        );
        assert_eq!(right_r, 1.0, "硬右的右增益是 1.0");
        // R58：等号判据的 `assert_ne!` 落在同一个表达式上（两个端点必须真的不同）。
        assert_ne!(left_r, right_r, "硬左与硬右的右增益必须不同");
    }

    /// [ARCH-RT-005] 片 3：预滚**按采样率放大**，⛔ 不是裸常量。
    ///
    /// ⭐ **这条判据存在的理由**：`AUDITION_PREROLL_SAMPLES` = 2048 是按 48 kHz 定的，
    /// 而 96 kHz 的 30 ms 淡化需要 2880 ⇒ 裸常量在那个采样率下**不够**。
    #[test]
    fn audition_preroll_scales_with_the_crossfade_length() {
        // 48 kHz：等于规范下限 ⇒ 零回退。
        assert_eq!(
            audition_preroll_frames(48_000.0),
            AUDITION_PREROLL_SAMPLES,
            "48 kHz 下预滚必须仍等于规范下限（零回退）"
        );
        // 96 kHz：⭐ 本条的核心 —— 裸 2048 **不够**。
        let needed_96k = crossfade_len_frames(96_000.0);
        assert_eq!(needed_96k, 2880, "96 kHz 的 30 ms ⇒ 2880");
        assert!(
            AUDITION_PREROLL_SAMPLES < needed_96k,
            "裸常量在 96 kHz 必须是不够的（否则本函数没有存在的理由）"
        );
        let preroll_96k = audition_preroll_frames(96_000.0);
        assert!(
            preroll_96k >= needed_96k,
            "96 kHz 预滚必须覆盖淡化：需要 {needed_96k}，实得 {preroll_96k}"
        );
        assert_eq!(preroll_96k, 4096, "2880 向上取到 2 的幂 ⇒ 4096");
        // 全部支持档位：覆盖淡化 + 2 的幂（预滚环按位与取模）+ 不低于下限。
        for rate in [44_100.0, 48_000.0, 88_200.0, 96_000.0, 192_000.0] {
            let frames = audition_preroll_frames(rate);
            assert!(
                frames >= crossfade_len_frames(rate),
                "{rate} ⇒ {frames} 必须覆盖淡化 {}",
                crossfade_len_frames(rate)
            );
            assert!(frames.is_power_of_two(), "{rate} ⇒ {frames} 必须是 2 的幂");
            assert!(
                frames >= AUDITION_PREROLL_SAMPLES,
                "{rate} ⇒ {frames} 不得低于规范下限"
            );
        }
        // 退化输入：兜到下限（⛔ 不是 0）。
        assert_eq!(audition_preroll_frames(0.0), AUDITION_PREROLL_SAMPLES);
        assert_eq!(audition_preroll_frames(f32::NAN), AUDITION_PREROLL_SAMPLES);
    }

    /// ⭐ **声像族建模补全片判据（立体声级本体，照 sfizz `Panning.cpp`)**：
    /// 合成双声道缓冲上逐条钉 `apply_stereo_width_position` 的公式行为。
    #[test]
    fn stereo_width_position_stage_matches_the_sfizz_formulas() {
        let orig_left = [0.8f32, -0.4, 0.2, 0.0];
        let orig_right = [0.1f32, 0.5, -0.6, 0.3];
        let run = |width: f32, position: f32| {
            let mut left = orig_left;
            let mut right = orig_right;
            apply_stereo_width_position(&mut left, &mut right, width, position);
            (left, right)
        };
        let bits = |buf: &[f32]| buf.iter().map(|v| v.to_bits()).collect::<Vec<u32>>();
        let close = |a: &[f32], b: &[f32]| {
            // ⭐ **stage 28**：给遍历**加一条显式的规模界**（`assertion_bounds_audit`
            // 的棘轮要求：`.all(` 站点必须由 `len()`／`is_empty()` 界定，或逐条登记理由）。
            // 这里两者长度本来就必须相等（同一个声相阶段的左右输出），把前提写成断言
            // 比登记成"例外"更结实。
            assert_eq!(a.len(), b.len(), "两个待比缓冲的长度必须相等");
            a.iter()
                .zip(b.iter())
                .all(|(x, y)| (x - y).abs() <= 1e-6 * (1.0 + x.abs().max(y.abs())))
        };

        // ① 缺省中性（width=100、position=0）⇒ 逐位不变。
        let (left, right) = run(100.0, 0.0);
        assert_eq!(bits(&left), bits(&orig_left));
        assert_eq!(bits(&right), bits(&orig_right));

        // ② width=0 ⇒ 两声道相等（浮点容差内）：L' == R' == (L+R)·√2/2。
        let (left, right) = run(0.0, 0.0);
        assert!(
            close(&left, &right),
            "width=0 时 L 必须 == R：{left:?} vs {right:?}"
        );
        let mid: Vec<f32> = orig_left
            .iter()
            .zip(orig_right.iter())
            .map(|(l, r)| (l + r) * core::f32::consts::FRAC_1_SQRT_2)
            .collect();
        assert!(
            close(&left, &mid),
            "width=0 的公共值必须是 mid·√2/2：{left:?}"
        );

        // ③ width=-100 ⇒ side 反转：左右内容互换。
        let (left, right) = run(-100.0, 0.0);
        assert!(close(&left, &orig_right), "width=-100 时 L 必须 == 原 R");
        assert!(close(&right, &orig_left), "width=-100 时 R 必须 == 原 L");

        // ④ position 两极端（width 中性）：+100 ⇒ 左 ≈ 0、右原样；
        //    -100 ⇒ 右 ≈ 0、左原样（position 是第二级 pan，无交叉馈送）。
        let (left, right) = run(100.0, 100.0);
        assert!(
            left.iter().all(|v| v.abs() <= 1e-6),
            "position=100 时左声道必须 ≈ 0：{left:?}"
        );
        assert!(close(&right, &orig_right), "position=100 时右声道必须原样");
        let (left, right) = run(100.0, -100.0);
        assert!(close(&left, &orig_left), "position=-100 时左声道必须原样");
        assert!(
            right.iter().all(|v| v.abs() <= 1e-6),
            "position=-100 时右声道必须 ≈ 0：{right:?}"
        );

        // ⑤ 顺序钉：先 width 后 position —— width=0 的单声道和经
        //    position=100 必须整体落到右声道（左 ≈ 0、右 == mid·√2/2）。
        let (left, right) = run(0.0, 100.0);
        assert!(left.iter().all(|v| v.abs() <= 1e-6));
        assert!(
            close(&right, &mid),
            "width→position 的顺序结果必须是 mid 落右：{right:?}"
        );

        // ⑥ 非有限输入只跳过**自己那一级**（逐级独立守卫），⛔ 不把 NaN
        //    扩散进缓冲、也不连坐另一级：width=NaN + position=0 ⇒ 全不动；
        //    width=0 + position=∞ ⇒ width 级照常单声道化、position 级跳过。
        let (left, right) = run(f32::NAN, 0.0);
        assert_eq!(bits(&left), bits(&orig_left));
        assert_eq!(bits(&right), bits(&orig_right));
        let (left, right) = run(0.0, f32::INFINITY);
        assert!(
            close(&left, &right),
            "position 非有限时 width 级必须照常生效：{left:?} vs {right:?}"
        );
    }

    /// T-FIX-190：控制室监听三开关的公式本身（逐位钉）。
    ///
    /// * DIM：每样本 `== 原值 × 0.1`（逐位），且 RMS 恰好 −20 dB；
    /// * MONO：双声道都 `== (L+R)×0.5`（逐位）；
    /// * SIDE：双声道都 `== L−R`（逐位）；
    /// * 全关：逐位不动（跳过分支的证据）；
    /// * 顺序：SIDE+MONO 双开 == 先 SIDE 后 MONO（差分信号），⛔ 不是先 MONO
    ///   后 SIDE 的 0（双开变静音是错的）。
    #[test]
    fn monitor_switches_apply_the_specified_formulas_bit_exactly() {
        let orig_left = [0.8f32, -0.4, 0.2, 0.0];
        let orig_right = [0.2f32, 0.6, -0.3, 0.5];
        let bits = |buf: &[f32]| buf.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let run = |dim: bool, mono: bool, side: bool| {
            let mut left = orig_left;
            let mut right = orig_right;
            apply_monitor(&mut left, &mut right, dim, mono, side);
            (left, right)
        };

        // ① 全关 ⇒ 逐位不动。
        let (left, right) = run(false, false, false);
        assert_eq!(bits(&left), bits(&orig_left), "全关时左声道必须逐位不动");
        assert_eq!(bits(&right), bits(&orig_right), "全关时右声道必须逐位不动");

        // ② DIM ⇒ 每样本逐位等于原值 × 0.1。
        let (left, right) = run(true, false, false);
        let expect_l: Vec<f32> = orig_left.iter().map(|v| v * MONITOR_DIM_GAIN).collect();
        let expect_r: Vec<f32> = orig_right.iter().map(|v| v * MONITOR_DIM_GAIN).collect();
        assert_eq!(
            bits(&left),
            bits(&expect_l),
            "DIM 左声道必须逐位 == 原值×0.1"
        );
        assert_eq!(
            bits(&right),
            bits(&expect_r),
            "DIM 右声道必须逐位 == 原值×0.1"
        );
        assert_eq!(MONITOR_DIM_GAIN, 0.1, "DIM 增益必须是 0.1（−20 dB）");
        let rms = |buf: &[f32]| {
            (buf.iter()
                .map(|v| f64::from(*v) * f64::from(*v))
                .sum::<f64>()
                / buf.len() as f64)
                .sqrt()
        };
        let ratio_db = 20.0 * (rms(&left) / rms(&orig_left)).log10();
        println!("[mixer] DIM 实测衰减 = {ratio_db:.3} dB（须为 −20 dB）");
        assert!(
            (ratio_db + 20.0).abs() < 1e-4,
            "DIM 必须恰好 −20 dB，实测 {ratio_db} dB"
        );

        // ③ MONO ⇒ 双声道都逐位等于 (L+R)×0.5。
        let (left, right) = run(false, true, false);
        let expect: Vec<f32> = orig_left
            .iter()
            .zip(orig_right.iter())
            .map(|(l, r)| (l + r) * 0.5)
            .collect();
        assert_eq!(bits(&left), bits(&expect), "MONO 左声道必须逐位 == (L+R)/2");
        assert_eq!(
            bits(&right),
            bits(&expect),
            "MONO 右声道必须逐位 == (L+R)/2"
        );

        // ④ SIDE ⇒ 双声道都逐位等于 L−R。
        let (left, right) = run(false, false, true);
        let expect: Vec<f32> = orig_left
            .iter()
            .zip(orig_right.iter())
            .map(|(l, r)| l - r)
            .collect();
        assert_eq!(bits(&left), bits(&expect), "SIDE 左声道必须逐位 == L−R");
        assert_eq!(bits(&right), bits(&expect), "SIDE 右声道必须逐位 == L−R");

        // ⑤ 顺序：SIDE+MONO 双开 == 先 SIDE 后 MONO（仍是差分信号），且 ⛔ 不是 0。
        let (left, right) = run(false, true, true);
        let expect: Vec<f32> = orig_left
            .iter()
            .zip(orig_right.iter())
            .map(|(l, r)| l - r)
            .collect();
        assert_eq!(bits(&left), bits(&expect), "SIDE+MONO 双开必须仍是差分信号");
        assert_eq!(
            bits(&right),
            bits(&expect),
            "SIDE+MONO 双开必须仍是差分信号"
        );
        assert!(
            left.iter().any(|v| *v != 0.0),
            "SIDE+MONO 双开 ⛔ 不许变静音（先 MONO 后 SIDE 会得 0）"
        );
    }

    /// T-FIX-190：`MonitorControls` 的读写与跨代拷贝。
    #[test]
    fn monitor_controls_share_state_and_copy_across_generations() {
        let controls = MonitorControls::new();
        assert_eq!(controls.snapshot(), (false, false, false), "初始须全关");
        controls.set_dim(true);
        controls.set_side(true);
        assert_eq!(controls.snapshot(), (true, false, true));
        assert!(controls.dim() && !controls.mono() && controls.side());

        let next = MonitorControls::new();
        next.copy_from(&controls);
        assert_eq!(
            next.snapshot(),
            (true, false, true),
            "换代拷贝必须原样带走三标志"
        );
        controls.set_dim(false);
        assert_eq!(
            next.snapshot(),
            (true, false, true),
            "拷贝后两份是独立原子 ⇒ 旧份再改不影响新份"
        );
    }

    /// T-FIX-191：总线选择与每路增益／静音的读写、名字映射与跨代拷贝。
    #[test]
    fn monitor_bus_state_names_and_copy_across_generations() {
        // 默认：总线 A、两路增益 unity、均不静音。
        let controls = MonitorControls::new();
        assert_eq!(controls.bus(), MonitorBus::A, "默认须选中总线 A");
        assert_eq!(
            controls.bus_gain(MonitorBus::A),
            1.0,
            "A 路默认增益须为 1.0"
        );
        assert_eq!(
            controls.bus_gain(MonitorBus::B),
            1.0,
            "B 路默认增益须为 1.0"
        );
        assert!(!controls.bus_mute(MonitorBus::A) && !controls.bus_mute(MonitorBus::B));
        assert_eq!(controls.snapshot_bus(), (MonitorBus::A, 1.0, false));

        // 名字映射：只有 "main"/"alt" 有效，其它名字不切总线。
        assert_eq!(MonitorBus::from_name("main"), Some(MonitorBus::A));
        assert_eq!(MonitorBus::from_name("alt"), Some(MonitorBus::B));
        assert_eq!(MonitorBus::from_name("bogus"), None);
        assert_eq!(MonitorBus::from_name(""), None);
        assert_eq!(MonitorBus::A.as_name(), "main");
        assert_eq!(MonitorBus::B.as_name(), "alt");

        // 两路增益／静音独立：改 B 不动 A。
        controls.set_bus(MonitorBus::B);
        controls.set_bus_gain(MonitorBus::B, 0.5);
        controls.set_bus_mute(MonitorBus::A, true);
        assert_eq!(controls.bus(), MonitorBus::B);
        assert_eq!(controls.bus_gain(MonitorBus::B), 0.5);
        assert_eq!(
            controls.bus_gain(MonitorBus::A),
            1.0,
            "改 B 路增益 ⛔ 不动 A 路"
        );
        assert!(controls.bus_mute(MonitorBus::A));
        assert!(!controls.bus_mute(MonitorBus::B));
        assert_eq!(controls.snapshot_bus(), (MonitorBus::B, 0.5, false));

        // 非法增益钳到 0.0（静音、安全值）。
        controls.set_bus_gain(MonitorBus::B, f32::NAN);
        assert_eq!(controls.bus_gain(MonitorBus::B), 0.0);
        controls.set_bus_gain(MonitorBus::B, -2.0);
        assert_eq!(controls.bus_gain(MonitorBus::B), 0.0);
        controls.set_bus_gain(MonitorBus::B, 0.5);

        // 换代拷贝带走总线选择与两路增益／静音。
        let next = MonitorControls::new();
        next.copy_from(&controls);
        assert_eq!(next.bus(), MonitorBus::B);
        assert_eq!(next.bus_gain(MonitorBus::B), 0.5);
        assert_eq!(next.bus_gain(MonitorBus::A), 1.0);
        assert!(next.bus_mute(MonitorBus::A));
        assert!(!next.bus_mute(MonitorBus::B));
    }

    /// 审计 050：`apply_monitor_bus` 的公式逐位校验。
    ///
    /// A 路保持旧路径（增益乘法、静音写 0、unity 跳过）；B 路是单声道参考，
    /// 等幅下混 `(L+R)*0.5` 后再乘该路 gain，左右必须逐位相等。
    #[test]
    fn monitor_bus_a_is_bit_exact_and_b_is_true_mono() {
        let orig_left = [0.4f32, -0.8, 0.0, 1.0];
        let orig_right = [-0.2f32, 0.6, 0.0, -1.0];
        let bits = |buf: &[f32]| buf.iter().map(|v| v.to_bits()).collect::<Vec<_>>();

        // A 路：增益 0.5 ⇒ 双声道逐位 == 原值 × 0.5。
        let (mut left, mut right) = (orig_left, orig_right);
        apply_monitor_bus(&mut left, &mut right, MonitorBus::A, 0.5, false);
        assert_eq!(bits(&left), bits(&[0.2f32, -0.4, 0.0, 0.5]));
        assert_eq!(bits(&right), bits(&[-0.1f32, 0.3, 0.0, -0.5]));

        // A 路：静音 ⇒ 双声道全写 0（与增益无关）。
        let (mut left, mut right) = (orig_left, orig_right);
        apply_monitor_bus(&mut left, &mut right, MonitorBus::A, 0.5, true);
        assert_eq!(bits(&left), bits(&[0.0f32; 4]));
        assert_eq!(bits(&right), bits(&[0.0f32; 4]));

        // A 路：unity 且不静音 ⇒ 一个样本都不碰。
        let (mut left, mut right) = (orig_left, orig_right);
        apply_monitor_bus(&mut left, &mut right, MonitorBus::A, 1.0, false);
        assert_eq!(bits(&left), bits(&orig_left));
        assert_eq!(bits(&right), bits(&orig_right));

        // B 路：unity 下混 ⇒ 每帧 (L+R)*0.5，左右逐位相等。
        let mono: Vec<f32> = orig_left
            .iter()
            .zip(orig_right.iter())
            .map(|(l, r)| (*l + *r) * 0.5)
            .collect();
        let (mut left, mut right) = (orig_left, orig_right);
        apply_monitor_bus(&mut left, &mut right, MonitorBus::B, 1.0, false);
        assert_eq!(bits(&left), bits(&mono));
        assert_eq!(bits(&right), bits(&mono));

        // B 路：gain 0.5 在下混之后乘 ⇒ 每帧 == ((L+R)*0.5)*0.5。
        let half: Vec<f32> = mono.iter().map(|m| *m * 0.5).collect();
        let (mut left, mut right) = (orig_left, orig_right);
        apply_monitor_bus(&mut left, &mut right, MonitorBus::B, 0.5, false);
        assert_eq!(bits(&left), bits(&half));
        assert_eq!(bits(&right), bits(&half));

        // B 路：静音仍全写 0。
        let (mut left, mut right) = (orig_left, orig_right);
        apply_monitor_bus(&mut left, &mut right, MonitorBus::B, 0.5, true);
        assert_eq!(bits(&left), bits(&[0.0f32; 4]));
        assert_eq!(bits(&right), bits(&[0.0f32; 4]));
    }
}
