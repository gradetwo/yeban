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
