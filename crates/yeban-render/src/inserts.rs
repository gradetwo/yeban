//! **每轨插入链**的离线投影与运行态：[通道条（增益 → EQ → 低通）] ＋ [调制（合唱/镶边/颤音）] ＋ [磁带饱和] ＋ [Freeverb] ＋ [卷积混响] ＋ [乒乓延迟]。
//!
//! ## 0. 这一份是**副本** —— 必须下移到 `yeban-dsp`（待办）
//!
//! 投影规则不是本模块发明的，逐条抄自实时引擎：
//!
//! | 内容 | 来源（base `1d60e5eb`） |
//! | :--- | :--- |
//! | `InsertParams::from_devices` 的"首个含已识别参数名的设备是来源"规则 | `crates/yeban-engine/src/insert.rs:704` |
//! | 通道条参数名白名单（增益 / EQ / 滤波 / 动态 / 级开关） | `crates/yeban-engine/src/insert.rs:869-1100` |
//! | 混响参数名白名单（⚠ `reverb_mix` / `reverb_width` **刻意不认**） | `crates/yeban-engine/src/insert.rs:1055-1070` |
//! | 卷积混响参数名白名单 ＋ IR 合成 | `crates/yeban-engine/src/insert.rs:622-654` |
//! | DSP 本体 | `crates/yeban-dsp/src/channel_strip.rs`（通道条；内含 `shaping.rs:123` 的 3 段 EQ）、`reverb.rs:239`（Freeverb）、`convolution_reverb.rs:182` |
//!
//! 为什么是副本而不是直接调用引擎：`crates/yeban-mcp` **不能依赖** `yeban-engine`
//! （`scripts/gates/check_mcp_dependency_direction.py` 的 `FORBIDDEN` 逐字含它），
//! 而本条线的调用方就是 `yeban-mcp` 的离线导出。`yeban-render` 已依赖 `yeban-dsp`，
//! 因此 DSP 本体是**同一份**；只有"参数名 → 器件参数"这段投影被复制。
//!
//! ⚠ **待办（ADR 建议）**：把 `InsertChain` / `from_devices` / 四个白名单搬到
//! `yeban-dsp`（或一个 model 级 `yeban-mix`），让引擎与离线渲染共用**同一条**投影，
//! 本模块只保留运行态。在那之前，**改白名单必须同时改两处**，而两处漂移只有
//! `crates/yeban-render/tests/insert_chain.rs` 的镜像判据能抓住。
//!
//! ## 1. 本切片接了什么 / 没接什么
//!
//! **接**：通道条的**输入增益 → 3 段 EQ → 低通滤波 → 动态（压缩）→ 输出增益**
//! （与引擎同一个 `yeban_dsp::ChannelStrip`）＋ Freeverb ＋ 卷积混响。
//!
//! ### 1.1 ⭐ 压缩级接通（任务单 `#303`；**这是行为变更**）
//!
//! `#303` 之前 [`InsertChain::effective_strip`] 无条件写
//! `params.compressor_enabled = false`（旧 `:357`）⇒ 离线导出里**压缩级整级不执行**，
//! 只有压缩参数的通道条被判成空链。三条前置裁决之后接通：
//!
//! 1. **检波参考点 = 声相之前**（与实时 `crates/yeban-engine/src/rt.rs:1857-1867`
//!    → `:1888-1903` 同序：插入 → PDC → 声相）。离线为此加一条 **pre-pan tap**：
//!    **会执行压缩的纯源轨**把声相从源侧搬到 [`crate::render::OutputStage`]
//!    （插入链之后），源侧 `pan` 取 `(1, 1)` ⇒ 检波器看到的就是声相之前的信号。
//!    ⚠ 总线 / 主总线的声相本来就在输出级 ⇒ 它们的插入点**一直**在声相之前。
//!    ⭐ 这条搬迁**只对会压缩的轨生效**（生产判据 =
//!    [`crate::automation::compressing_nodes_with_lanes`]：静态投影
//!    [`statically_compressing_nodes`] ∪ 非恒等 `compressor_enabled` 泳道，`#309` 起）：
//!    其余轨的声相仍在源侧，**一个落点都不改**。
//! 2. **接上就生效，没有"启用压缩"开关**（与 Logic Pro 一致）：写了一组压缩参数
//!    （`threshold_db` / `ratio` / … 或显式 `compressor_enabled`）⇒ 该级执行；
//!    一个都没写 ⇒ 不执行。
//! 3. **无 lookahead、零延迟**：`yeban_dsp::compressor::Compressor::latency_samples()
//!    == 0`（`compressor.rs:679-690`）⇒ **PDC 一条不动**。
//!
//! **旧工程兼容说明（行为变更，⛔ 不是回归）**：`#303` 之前导出的工程若写了压缩参数，
//! 那台压缩器**从未执行**（母带里没有压缩）；`#303` 起同一份工程**会真的压** ⇒
//! 导出字节与旧版本不同。没有写压缩参数的工程**逐字节不变**（会压缩的轨集合为空）。
//!
//! ⚠ **旧 §1 那句话已作废**：原文写"离线接在声相与求和之后（等功率居中时每声道
//! −3 dB）"—— **"−3 dB"这一半今天已经是假的**：[`crate::automation::centered_pan_gains`]
//! 对 `pan == 0` 返回 `(1.0, 1.0)`（`#255` 之后的裁决，⛔ 0.707），所以居中信号在两条
//! 路上本来就是同一个电平。仍在的差异只有"声相 ≠ 0 时声相乘在哪一级"的浮点结合顺序
//! （见 §2）。
//!
//! **没接**：
//!
//! - **卷积 IR 形状**（`conv_ir_decay*` / `conv_ir_seed` / `conv_ir_stereo`）：构造期烘焙，自动化不落点
//!   （与 `#293` 的边界同款：静态生效 ≠ 可自动化）；
//! - **未知旋钮 / 外部器件**：同一条如实登记口径。
//!
//! ⭐ **压缩参数的自动化自 `#304` 起接通**：压缩的 14 个拼写（8 个字段）并入了
//! [`StripField::SPELLINGS`]，成为**唯一名字表**的一部分（⛔ 不再有第二张
//! `STRIP_COMPRESSOR_SPELLINGS`）。`DeviceParam` 泳道改的是同一台
//! `ChannelStrip` 的压缩参数；`Compressor::set_params` 的"弹道状态不重置"是这条
//! 接线的依据（逐字见 `yeban-dsp/src/compressor.rs`）。⚠ 两条边界（一条**已修**）：
//! ① 静态 `compressor_enabled == false` 时，非 `compressor_enabled` 的压缩参数泳道
//! 仍会**报 applied 但听不出**（与 `eq_enabled: 0` ＋ EQ 参数泳道同款）；
//! ② 把静态关闭的压缩器从 `0` 自动到 `1` 时，pre-pan tap 的预扫描曾只看静态位
//! （`#304` 登记）；⭐ `#309` 起生产判据改为
//! [`crate::automation::compressing_nodes_with_lanes`]（静态 ∪ 非恒等
//! `compressor_enabled` 泳道）⇒ 该轨的检波器仍在声相之前，⛔ 不再是登记边界。
//! - **主总线插入**（⚠ 本节在任务单 `#173` **已接通**，原文见 §1 的修订段）：
//!   本模块的 [`crate::render::RenderPlan`] 现在给**每个**节点挂链，**包括 master**。
//!   - **为什么改**：`#173` 之前实时引擎的逐轨循环**跳过 master**
//!     （`crates/yeban-engine/src/rt.rs` 的 `render_branch` 只处理轨道），而离线侧
//!     也把 master 的链写成 `None` ⇒ 主总线上挂设备**两条路都听不到**。
//!   - **改法（实时）**：主总线在汇流之后（3a⁗⁗）跑**同一条**链：立体声和
//!     `(L+R)·0.5` 下混 → 通道条（增益 / EQ / 滤波）→ 混响 → 卷积 → 复制回两路（裁决 (甲)，与 `#158`
//!     的总线插入同一条）。**改法（离线）**：`render_node` 的"求和之后"那一行对
//!     master 也执行 ⇒ 真立体声插入。
//!   - **仍存在的两路差异**（如实登记，⛔ 不是沉默）：实时是单声道插入，
//!     离线是立体声插入 ⇒ 主总线上**只要**有已武装器件（哪怕湿声为 0），
//!     实时母线的左右差异就会被下混折掉；居中信号逐位等价，硬声相信号不同。
//!     这与逐轨/总线插入的 `#155`／`#158` 差异**同族**。
//!
//! ## 2. 顺序差异（⚠ 必须登记）
//!
//! ```text
//! 实时：声源 → 插入（单声道）→ PDC → 声相 → 母线求和
//! 离线：声源 → [会压缩的纯源轨：插入 → 声相；其余轨：声相 → 插入] → 母线求和
//! ```
//!
//! - **增益 / EQ / 滤波逐声道线性等价**：声相是每声道的常数增益，线性时不变器件
//!   与常数乘法可交换（`F(p·x) = p·F(x)`），所以这三级的**位置**差异不改变可听结果
//!   （只差浮点舍入顺序）。低通的两声道各有一份状态，居中信号下与实时的单声道
//!   滤波器逐样本同值。
//! - **压缩的检波参考点已对齐**（§1.1 的 pre-pan tap）：会压缩的纯源轨插入在声相
//!   之前 ⇒ 检波电平与实时同一个口径（声相之前的能量 `1.0`；居中时 `pan = (1,1)`
//!   本来就逐位相同）。⚠ 剩余差异两条，都**只影响会压缩的轨**：
//!   (a) 实时是**单声道**插入、离线是**立体声联动**插入（检波 `max(l², r²)`）⇒
//!   逐轨单声道源在居中/硬声相下都与实时同解，只有**总线立体声内容**才不同；
//!   (b) 同一节点有 MIDI ＋ 音频片段时，**会压缩的**轨把声相乘在**求和之后**
//!   （整条通道），而其余轨仍是逐源乘 ⇒ 两者只差浮点结合顺序（实测 ≤ 1 ulp；
//!   读数见 `crates/yeban-app/tests/compressor_export.rs`）。
//! - **Freeverb 的干湿比与宽度会有差异**：实时侧把**声相之前**的单声道信号同时喂给
//!   L/R 再取中值；离线侧拿到的是**声相之后**的立体声（可能左右不同）。湿路径的输入
//!   因此不同，`width` 的展开也不同。这是**听得见的口径差**，不是 bug；人耳验收时要
//!   拿同一条轨的监听与导出对照。
//! - **卷积混响**同款：实时侧是把单声道复制成 L/R 再取中值；离线侧是真立体声输入。
//!   两条对角通路都是同一条 IR，交叉通路为零 ⇒ 单声道源在居中声相下**逐位等价**，
//!   有声相时湿路的左右分配不同。
//!
//! ## 3. 默认口径（逐位不退化）
//!
//! 没有设备 / 全部旁通 / 参数名一个都不认识 ⇒ [`InsertChain::is_empty`] ⇒ 编译期
//! **不挂运行态**，`render_node` 整段跳过 ⇒ 输出与接线前逐位相同（`C0` 口径）。
//! 设备写了 `eq_enabled: 0` / `reverb_wet: 0` ⇒ 链里的该级为 `None` ⇒ 同样整级跳过
//! （器件状态**不推进**，与 `Reverb::is_active` / `ConvolutionReverb::is_active` 同口径）。
//! 例外是 §3.1 的强制实例化：有**非恒等**泳道时该族器件仍会被建出来（否则块边界
//! 没有落点），但恒等泳道下这条默认口径逐字不变。
//!
//! ### 3.1 设备参数自动化的**编译期强制实例化**（任务单 `#266`/`#293`）
//!
//! 一条 `DeviceParam` 泳道（`#266` 只接 `output_gain_db`；`#267` 接通道条整组；
//! `#293` 接 Freeverb 与卷积的标量字段）要改的是**器件的参数**，不是增益乘子。
//!
//! - **通道条**：若静态参数恰好是"全恒等"（`0 dB` ＋ 三级全关），
//!   [`InsertChain::effective_strip`] 会返回 `None` ⇒ 编译期根本没有器件可改。
//!   因此调用方在**编译计划之前**用 [`ForcedInsertInstances::strip`] 声明"本轨有非恒等
//!   的通道条泳道" ⇒ 该轨的通道条被**强制实例化**（参数取投影值）。
//! - **Freeverb / 卷积**：静态 `reverb_wet: 0` / `conv_wet: 0` 时，投影里的器件
//!   `is_active()` 为假，[`InsertRuntime::new`] 会把它丢掉 ⇒ 一条非恒等泳道会
//!   `attach` 成功、被报成 applied，却**静默无效**。因此 [`ForcedInsertInstances::reverb`]
//!   / [`ForcedInsertInstances::convolution`] 让运行态仍然建出器件（IR 仍是构造期烘好的
//!   那一份；`set_params` 零分配）。
//!
//! 恒等泳道（无点 / `read_enabled:false` / 处处等于静态值）**不**强实例化 ⇒ 产物
//! 与没有泳道逐字节相同。四族**分开**置位：混响泳道不会白实例化一条恒等通道条。
//!
//! ## 4. 音频线程边界
//!
//! [`InsertRuntime`] 的全部缓冲在构造期分配（[`InsertRuntime::new`]）。逐块
//! [`InsertRuntime::process`] 只有环形缓冲读写与乘加：**零分配、零锁、零 I/O**。
//!
//! ## 5. 瞬态塑形与比特碾碎（鼓机缺口 D3/D4 接线）
//!
//! `yeban_dsp::shaping` 的两件器件自本线起进链。级序（`process` 与
//! `process_with_key` 同序）：采样延迟 → 通道条 → **瞬态塑形** → 磁带 →
//! **比特碾碎** → 削波 → 混响 → 卷积 → 延迟 → 限制器。
//!
//! - 瞬态放在磁带**之前**：包络跟随器看的是磁带柔化前的信号，塑形量不被
//!   磁带自身的瞬态软化抵消；
//! - 碾碎是**介质退化**级，与染色级同段（磁带后、削波前）：削波与限制器
//!   仍在其后兜底碾碎后的峰值；混响/延迟吃的是碾碎后的干声 ⇒ 尾巴是
//!   "碾碎鼓的混响"，不是"混响被碾碎"；
//! - 与限制器/削波器（C-1）同一先例：本线只接离线/渲染侧（含逐件链），
//!   实时引擎 `insert.rs` 不接这两族；
//! - 建级门：瞬态参数恒等（两量皆 0 = 逐位恒等）且未强制时不建器件
//!   （与延迟的 `mix = 0` 门同理）；碾碎缺省（16 bit / 1 / 0）**不是**
//!   逐位恒等（量化步长真实改低位）⇒ 投影为 `Some` 即建，不设恒等门。
//!
//! ## 6. 噪声源（鼓机缺口 D5 新器件）
//!
//! `yeban_dsp::noise_source` 的噪声源自本线起进链。它是全链唯一的
//! **加性源**（静音输入也产出信号），级序（`process` 与 `process_with_key`
//! 同序）：采样延迟 → **噪声源** → 通道条 → **调制（合唱/镶边/颤音）** → 瞬态塑形 → 磁带 → 比特碾碎
//! → 削波 → 混响 → 卷积 → 延迟 → 限制器。
//!
//! - 放在链头（采样延迟之后）：黑胶底噪与爆裂声是"录在素材里的"成分，
//!   应当与节目信号一起被 EQ 塑形、被压缩、被磁带与碾碎染色、被混响
//!   送进空间；放在链尾（限制器之前）会让底噪绕开 lofi 的全部暗色
//!   处理，比节目更亮更靠前，且爆裂峰值逃过削波级的驯服；
//! - 采样延迟仍在它之前：那一级只是整段信号的时间平移（相位对齐），
//!   噪声与节目必须同移，不许相对错位；
//! - 限制器仍在链尾兜底：噪声（含爆裂峰值）计入真峰值预算，不许从
//!   限制器之后再加任何东西；
//! - 种子可复现：随机流只由 `noise_seed` 决定，逐样本抽取顺序与块
//!   大小无关（见 `noise_source` 模块文档），同工程双渲逐位一致；
//! - 建级门：参数恒等（底噪电平 0 且爆裂声关 = 逐位恒等）且未强制时
//!   不建器件（与瞬态塑形同理）；
//! - 与 D3/D4 同一先例：本线只接离线/渲染侧（含逐件链），实时引擎
//!   `insert.rs` 不接噪声族。
//!
//! ## 7. 调制效果（合唱/镶边/颤音）
//!
//! `yeban_dsp::modulation` 的唯一实现在离线与实时共用。级序见 §5/§6 的两条
//! 链序：通道条之后、瞬态塑形与磁带之前。理由：调制是短延迟梳状/相位
//! 处理，必须先于磁带柔化与瞬态包络（否则 LFO 的相位差被磁带自身的
//! wow/flutter 再调制一次，两侧不再同口径）；混响/延迟吃的是调制后的干声，
//! 尾巴不再被 LFO 二次扫动。
//!
//! - 建成门：`mix = 0` 时不推进状态（调用点守门，器件自身也早返回）；
//!   但**投影仍保留**，块边界自动化可从 0 拉起（`ForcedInsertInstances::modulation`）。
//! - 参数名：`chorus_*` / `flanger_*` / `vibrato_*`，拼写表唯一住在
//!   `yeban_dsp::device_param::ModulationField`，投影与自动化共用。
//! - 延迟线容量 40 ms（30 ms 基延迟 + 10 ms 深度），48 kHz 构造期分配，
//!   192 kHz 仍在 [`yeban_dsp::modulation::MAX_DELAY_SAMPLES`] 内。

use std::collections::{BTreeMap, BTreeSet};

use yeban_dsp::channel_strip::{ChannelStrip, ChannelStripParams, MONO_BELOW_BYPASS_HZ};
use yeban_dsp::clipper::{Clipper, ClipperParams};
use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
use yeban_dsp::delay::{Delay, DelayParams};
use yeban_dsp::limiter::{InsertLimiter, LimiterParams};
use yeban_dsp::modulation::{Modulation, ModulationParams};
use yeban_dsp::noise_source::{NoiseParams, NoiseSource};
use yeban_dsp::oversample::{OS_LATENCY, OS_TAPS};
use yeban_dsp::reverb::{Reverb, ReverbParams};
use yeban_dsp::sample_delay::{SampleDelay, SampleDelayParams};
use yeban_dsp::shaping::{BitCrusher, CrushParams, EqParams, TransientParams, TransientShaper};
use yeban_dsp::tape::{TapeParams, TapeSaturation};
use yeban_model::{DeviceDefinition, DeviceKind, EntityId, TrackV3, YebanProjectV1};

// [T-FIX-1546] 卷积计划/IR 合成/卷积白名单已下移 yeban_mix。
// 本模块通过 re-export 转发类型与 getter；InsertChain 只保留运行态与离线调度。
pub use yeban_mix::ConvolutionPlan;
pub use yeban_mix::convolution_ir_frames;

/// 一条轨的**插入链投影**（通道条、调制、瞬态塑形、磁带、比特碾碎、削波、Freeverb、
/// 卷积混响、乒乓延迟、采样延迟、限制器）。
///
/// 四件**各自独立**取来源（与引擎 `InsertParams::from_devices` 同口径）：同一台设备
/// 可以同时是四者或其中之一的来源。`None` 表示"本轨没有这一件" ⇒ 运行态整级跳过。
#[derive(Clone, Debug, PartialEq)]
pub struct InsertChain {
    /// 通道条参数（增益 / EQ / 滤波 / 压缩）；空 = 没有通道条来源。
    ///
    /// ⚠ 投影**如实**保留引擎给出的 `compressor_enabled`；`#303` 起运行态**照它执行**
    /// （之前是无条件关掉）。是否真的执行某一级由 [`Self::is_empty`] 与运行态共同决定。
    strip: Vec<ChannelStripParams>,
    /// 磁带饱和参数；空 = 本轨没有磁带饱和。
    saturation: Vec<TapeParams>,
    /// Freeverb 参数；空 = 本轨没有混响。
    reverb: Vec<ReverbParams>,
    /// 卷积混响计划；空 = 本轨没有卷积混响。
    convolution: Vec<ConvolutionPlan>,
    /// 乒乓延迟参数（音符同步已在投影期按工程 `bpm` 换算成 `time_s`）；
    /// 空 = 本轨没有延迟。
    delay: Vec<DelayParams>,
    /// 采样延迟参数（手动相位对齐第一层）；空 = 本轨没有采样延迟。
    ///
    /// 位置是链的**最前**（通道条之前）：它只是把整段信号在时间上平移，
    /// 放在任何音色处理之前才与"对齐波峰波谷"的语义相符。`delay_samples = 0`
    /// 且 `invert = false` 的链仍投影为 `Some`（与乒乓延迟同口径），
    /// 运行态按恒等门决定建不建器件；一条非恒等采样延迟泳道经
    /// [`Self::force_sample_delay`] 强制建器件（与 `#293` 同理），
    /// 否则恒等静态链丢掉器件会让泳道"报 applied 却静默无效"。
    sample_delay: Vec<SampleDelayParams>,
    /// 调制效果参数（合唱 / 镶边 / 颤音）；空 = 本轨没有调制效果。
    modulation: Vec<ModulationParams>,
    /// 插入式限制器参数；空 = 本轨没有限制器。
    ///
    /// ⚠ 它的前瞻延迟（[`LimiterParams::latency_frames`]）**不走模型声明**：
    /// 渲染计划在离线累加处按参数推导后加进本节点的 `latency`
    /// （见 [`crate::render::track_latencies`]），否则多轨合流时这一轨整体
    /// 前移一个前瞻长度。与它同族的离线推导还有磁带饱和与软削波的过采样
    /// 往返延迟（[`tape_latency_frames`] / [`clipper_latency_frames`]，
    /// 裁决见 ADR-0078）；⛔ 它**不是**本链唯一会引入延迟的器件。
    limiter: Vec<LimiterParams>,
    /// 软削波器参数；空 = 本轨没有削波器（C-1）。
    ///
    /// 链上位置在磁带饱和**之后**、限制器**之前**（母带链 Strip → Tape →
    /// Clipper → Limiter 的同一顺序）：削波降 crest，限制器只兜底真峰值。
    clipper: Vec<ClipperParams>,
    /// 瞬态塑形参数；空 = 本轨没有瞬态塑形（D3 接线）。
    ///
    /// 链上位置在通道条**之后**、磁带**之前**（见模块头 §5）。
    transient: Vec<TransientParams>,
    /// 比特碾碎参数；空 = 本轨没有比特碾碎（D4 接线）。
    ///
    /// 链上位置在磁带**之后**、削波器**之前**（见模块头 §5）。
    crusher: Vec<CrushParams>,
    /// 噪声源参数；空 = 本轨没有噪声源（D5 新器件）。
    ///
    /// 链上位置在采样延迟**之后**、通道条**之前**（链头，见模块头 §6）。
    noise: Vec<NoiseParams>,
    /// **编译期强制实例化通道条**（任务单 `#266`）。
    ///
    /// `true` = 本轨有**非恒等**的 `DeviceParam` 泳道 ⇒ 即使投影结果是"全恒等"
    /// （`0 dB` ＋ 三级全关，[`Self::effective_strip`] 本来会返回 `None`），也必须有
    /// 一台器件让块边界的 `set_params` 有落点。恒等泳道**不**置这一位。
    force_strip: bool,
    /// **编译期强制实例化磁带饱和**（`ADR-0062`）。与 [`Self::force_reverb`] 同理：
    /// `tape_mix: 0` 的静态链会让 [`InsertRuntime`] 丢掉器件。
    force_saturation: bool,
    /// **编译期强制实例化 Freeverb**（`#293`）。
    ///
    /// `true` = 本轨有**非恒等**的混响 `DeviceParam` 泳道。投影里 `reverb` 已经是
    /// `Some`（泳道目标的那个参数名就是 `reverb_of` 的来源），但若静态值是
    /// `reverb_wet: 0`，[`InsertRuntime::new`] 会因 `is_active()` 为假把器件丢掉 ⇒
    /// 块边界没有东西可改（“报 applied 却静默无效”）。这一位让运行态仍然建出器件。
    force_reverb: bool,
    /// **编译期强制实例化卷积混响**（`#293`）。与 [`Self::force_reverb`] 同理：
    /// `conv_wet: 0` 的静态链会让 `InsertRuntime` 丢掉器件。
    force_convolution: bool,
    /// **编译期强制实例化乒乓延迟**（与 `#293` 同理）：静态 `delay_mix: 0`
    /// 时运行态不建器件，但一条非恒等延迟泳道会在块边界把它拉起来。
    force_delay: bool,
    /// **编译期强制实例化限制器**（与 `#293` 同理）：一条非恒等的限制器泳道
    /// 在块边界改参数时，器件必须已经存在。
    force_limiter: bool,
    /// **编译期强制实例化削波器**（与 `#293` 同理）：静态 `clipper_mix: 0`
    /// 时运行态不建器件，但一条非恒等削波泳道会在块边界把它拉起来。
    force_clipper: bool,
    /// **编译期强制实例化瞬态塑形**（与 `#293` 同理）：静态参数恒等
    /// （两量皆 0）时运行态不建器件，但一条非恒等塑形泳道会在块边界
    /// 把它拉起来 —— 且包络状态必须从头推进，迟建会让第一块的塑形量不对。
    force_transient: bool,
    /// **编译期强制实例化比特碾碎**（与 `#293` 同理）：碾碎投影为 `Some`
    /// 即建器件，本位只为族口径齐整（强制位语义与其余族一致）。
    force_crusher: bool,
    /// **编译期强制实例化噪声源**（与 `#293` 同理）：静态参数恒等
    /// （底噪关且爆裂声关）时运行态不建器件，但一条非恒等噪声泳道会在
    /// 块边界把它拉起来 —— 且随机流必须从第一块起按种子推进，迟建会
    /// 让拉起后的噪声排布与从头建器件的渲染不一致。
    force_noise: bool,
    /// **编译期强制实例化采样延迟**（与 `#293` 同理）：静态参数恒等
    /// （零延迟且不反转）时运行态不建器件，但一条非恒等采样延迟泳道会在
    /// 块边界把它拉起来 —— 延迟线容量在构造期按满上限配好，迟建会让
    /// 拉起前的块少算延迟，产物与从头建器件的渲染不一致。
    force_sample_delay: bool,
}

impl InsertChain {
    /// **空链**：本轨没有可执行的插入器件。
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            strip: Vec::new(),
            saturation: Vec::new(),
            reverb: Vec::new(),
            convolution: Vec::new(),
            delay: Vec::new(),
            sample_delay: Vec::new(),
            modulation: Vec::new(),
            limiter: Vec::new(),
            clipper: Vec::new(),
            transient: Vec::new(),
            crusher: Vec::new(),
            noise: Vec::new(),
            force_strip: false,
            force_saturation: false,
            force_reverb: false,
            force_convolution: false,
            force_delay: false,
            force_limiter: false,
            force_clipper: false,
            force_transient: false,
            force_crusher: false,
            force_noise: false,
            force_sample_delay: false,
        }
    }

    /// 从模型层的设备链投影（**构造期**，允许分配：卷积的 IR 在这里合成）。
    ///
    /// 规则与引擎 `InsertParams::from_devices` 逐条一致：
    ///
    /// 1. 只看**非旁通**的 [`DeviceKind::InternalEffect`]；
    /// 2. 十一件各自取**全部**含该件已识别参数名的设备，按设备链顺序串联执行
    ///    （T-FIX-2006378：旧口径"每件只取第一个"已废止——它会让后一台同族设备静默零贡献）；
    /// 3. 未出现的字段保持 `yeban-dsp` 的默认值；
    /// 4. 同名参数**后者胜**；参数名大小写不敏感；
    /// 5. 没写旋钮的级不执行（`eq_enabled` 等开关写过的优先）。
    ///
    /// `bpm` 只在延迟那一支用到（音符同步换算，见 [`delay_params_from_stage`]）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition], sample_rate: u32, bpm: f64) -> Self {
        // [T-FIX-1546] 唯一投影在 yeban_mix::InsertProjection::from_devices。
        // 本方法取全部器件参数，加上运行态 force_* 位（默认全 false），签名/语义不变。
        let p = yeban_mix::InsertProjection::from_devices(devices, sample_rate, bpm);
        Self {
            strip: p.strip,
            saturation: p.saturation,
            reverb: p.reverb,
            convolution: p.convolution,
            delay: p.delay,
            sample_delay: p.sample_delay,
            modulation: p.modulation,
            limiter: p.limiter,
            clipper: p.clipper,
            transient: p.transient,
            crusher: p.crusher,
            noise: p.noise,
            force_strip: false,
            force_saturation: false,
            force_reverb: false,
            force_convolution: false,
            force_delay: false,
            force_limiter: false,
            force_clipper: false,
            force_transient: false,
            force_crusher: false,
            force_noise: false,
            force_sample_delay: false,
        }
    }

    /// 置"强制实例化通道条"位（任务单 `#266`；见模块头 §3.1）。
    ///
    /// 调用方在**编译渲染计划之前**按"本轨有没有非恒等的设备参数泳道"设置它；
    /// `project_inserts_with_forced_instances` 是唯一的生产调用者。
    #[must_use]
    pub const fn with_forced_strip(mut self, force: bool) -> Self {
        self.force_strip = force;
        self
    }

    /// 置"强制实例化磁带饱和"位（`ADR-0062`）。见 [`Self::force_saturation`]。
    #[must_use]
    pub const fn with_forced_saturation(mut self, force: bool) -> Self {
        self.force_saturation = force;
        self
    }

    /// 置"强制实例化 Freeverb"位（任务单 `#293`）。见 [`Self::force_reverb`]。
    #[must_use]
    pub const fn with_forced_reverb(mut self, force: bool) -> Self {
        self.force_reverb = force;
        self
    }

    /// 置"强制实例化卷积混响"位（任务单 `#293`）。见 [`Self::force_convolution`]。
    #[must_use]
    pub const fn with_forced_convolution(mut self, force: bool) -> Self {
        self.force_convolution = force;
        self
    }

    /// 置"强制实例化乒乓延迟"位（与 `#293` 同理）。见 [`Self::force_delay`]。
    #[must_use]
    pub const fn with_forced_delay(mut self, force: bool) -> Self {
        self.force_delay = force;
        self
    }

    /// 本链是否被编译期强制实例化了通道条（读数用）。
    #[must_use]
    pub const fn is_forced_strip(&self) -> bool {
        self.force_strip
    }

    /// 本链是否被编译期强制实例化了磁带饱和（读数用）。
    #[must_use]
    pub const fn is_forced_saturation(&self) -> bool {
        self.force_saturation
    }

    /// 本链是否被编译期强制实例化了 Freeverb（读数用）。
    #[must_use]
    pub const fn is_forced_reverb(&self) -> bool {
        self.force_reverb
    }

    /// 本链是否被编译期强制实例化了卷积混响（读数用）。
    #[must_use]
    pub const fn is_forced_convolution(&self) -> bool {
        self.force_convolution
    }

    /// 本链是否被编译期强制实例化了乒乓延迟（读数用）。
    #[must_use]
    pub const fn is_forced_delay(&self) -> bool {
        self.force_delay
    }

    /// 置"强制实例化限制器"位（与 `#293` 同理）。见 [`Self::force_limiter`]。
    #[must_use]
    pub const fn with_forced_limiter(mut self, force: bool) -> Self {
        self.force_limiter = force;
        self
    }

    /// 本链是否被编译期强制实例化了限制器（读数用）。
    #[must_use]
    pub const fn is_forced_limiter(&self) -> bool {
        self.force_limiter
    }

    /// 本链的插入式限制器参数（读数用；按设备链顺序）。
    #[must_use]
    pub fn limiter(&self) -> &[LimiterParams] {
        &self.limiter
    }

    /// 置"强制实例化削波器"位（与 `#293` 同理）。见 [`Self::force_clipper`]。
    #[must_use]
    pub const fn with_forced_clipper(mut self, force: bool) -> Self {
        self.force_clipper = force;
        self
    }

    /// 本链是否被编译期强制实例化了削波器（读数用）。
    #[must_use]
    pub const fn is_forced_clipper(&self) -> bool {
        self.force_clipper
    }

    /// 本链的软削波器参数（读数用；按设备链顺序）。
    #[must_use]
    pub fn clipper(&self) -> &[ClipperParams] {
        &self.clipper
    }

    /// 置"强制实例化瞬态塑形"位（与 `#293` 同理）。见 [`Self::force_transient`]。
    #[must_use]
    pub const fn with_forced_transient(mut self, force: bool) -> Self {
        self.force_transient = force;
        self
    }

    /// 本链是否被编译期强制实例化了瞬态塑形（读数用）。
    #[must_use]
    pub const fn is_forced_transient(&self) -> bool {
        self.force_transient
    }

    /// 本链的瞬态塑形参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn transient(&self) -> &[TransientParams] {
        &self.transient
    }

    /// 置"强制实例化比特碾碎"位（与 `#293` 同理）。见 [`Self::force_crusher`]。
    #[must_use]
    pub const fn with_forced_crusher(mut self, force: bool) -> Self {
        self.force_crusher = force;
        self
    }

    /// 本链是否被编译期强制实例化了比特碾碎（读数用）。
    #[must_use]
    pub const fn is_forced_crusher(&self) -> bool {
        self.force_crusher
    }

    /// 本链的比特碾碎参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn crusher(&self) -> &[CrushParams] {
        &self.crusher
    }

    /// 置"强制实例化噪声源"位（与 `#293` 同理）。见 [`Self::force_noise`]。
    #[must_use]
    pub const fn with_forced_noise(mut self, force: bool) -> Self {
        self.force_noise = force;
        self
    }

    /// 本链是否被编译期强制实例化了噪声源（读数用）。
    #[must_use]
    pub const fn is_forced_noise(&self) -> bool {
        self.force_noise
    }

    /// 本链的噪声源参数（读数用；已 sanitised；按设备链顺序）。
    #[must_use]
    pub fn noise(&self) -> &[NoiseParams] {
        &self.noise
    }

    /// 置"强制实例化采样延迟"位（与 `#293` 同理）。见 [`Self::force_sample_delay`]。
    #[must_use]
    pub const fn with_forced_sample_delay(mut self, force: bool) -> Self {
        self.force_sample_delay = force;
        self
    }

    /// 本链是否被编译期强制实例化了采样延迟（读数用）。
    #[must_use]
    pub const fn is_forced_sample_delay(&self) -> bool {
        self.force_sample_delay
    }

    /// 本链是否为空（没有任何**离线会执行**的器件）。
    ///
    /// ⭐ `#303`：**只有压缩参数的通道条算非空** —— 压缩级现在真的执行（§1.1）。
    /// 反过来说，`compressor_enabled: 0` 且增益/EQ/滤波全关仍是空链（逐位不退化）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.effective_strip().is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.sample_delay.is_empty()
            && self.modulation.is_empty()
            && self.limiter.is_empty()
            && self.clipper.is_empty()
            && self.transient.is_empty()
            && self.crusher.is_empty()
            && self.noise.is_empty()
    }

    /// 本链的**静态投影**是否会执行**压缩级**（读数用；⛔ 不是生产判据）。
    ///
    /// ⚠ `statically` 是边界，⛔ 不是修饰：pre-pan tap 的**生产唯一判据**是
    /// [`crate::automation::compressing_nodes_with_lanes`]（静态 ∪ 非恒等
    /// `compressor_enabled` 泳道，`#309` 起）。本方法只看静态投影 ⇒ 静态关而泳道
    /// `0 → 1` 时返回 `false`（那正是 `#308` 的缺陷面）；⛔ **拿它做 pre-pan 判据会
    /// 退回 `#308`**。要判"这条轨会不会压缩"请用上面那个并集入口。
    ///
    /// `true` 的条件：投影里有通道条、且 `compressor_enabled` 为真（写了一组压缩参数，
    /// 或显式 `compressor_enabled != 0`）—— 与 [`Self::effective_strip`] 同一份参数，
    /// ⛔ 不是第二套判定。
    #[must_use]
    pub fn compresses_statically(&self) -> bool {
        self.effective_strip()
            .iter()
            .any(|params| params.compressor_enabled)
    }

    /// 投影出来的通道条参数（判据用：把"将要交给器件的那个数"变成可读的；按设备链顺序）。
    ///
    /// ⚠ 这里保留投影的**原样**（包括 `compressor_enabled`）；`#303` 起运行态照它执行
    /// （之前是无条件关掉）。
    #[must_use]
    pub fn strip(&self) -> &[ChannelStripParams] {
        &self.strip
    }

    /// 实际会交给运行态的通道条参数：`compressor_enabled` **照投影执行**，
    /// 且"三级全关 + 增益 0 dB + 其余各级都在旁通位"⇒ `None`。
    ///
    /// ⭐ **`#348`：无开关的级也要算进"是否恒等"**。`hpf` / `dyn_eq` / `width` /
    /// `mono_below_hz` / `ms_mid_*` 这五处**没有布尔开关**（旁通位就是"参数在
    /// 中性值"），所以旧判据只看三个 `*_enabled` 与两个增益时，一台**只写了**
    /// `hpf_hz`（或只写了 `deq_*`、只写了 `width`）的设备会被判成"恒等 ⇒
    /// 不建级"，整条通道条连一遍都不跑 —— 参数照常进运行态、读出来也对，
    /// 但**一个样本都没被处理过**。
    ///
    /// 实测（Nightfall v12/v13）：总线路由节点上 `hpf_hz = 2000 Hz` 与基线
    /// **逐字节相同**，而 `runtime_strip` 里明明有 `Some(1000.0)`；7 条声部轨的
    /// `deq` 开到 `cut 18 dB / threshold −60` 也**一位不动**。两处都是这一条。
    ///
    /// 例外：[`Self::force_strip`] 为真时**恒返回 `Some`** —— 那是"有设备参数泳道要改
    /// 这台器件"的编译期声明（任务单 `#266`），此时"全恒等参数"不是"没有器件"，
    /// 而是"器件此刻是恒等、等泳道来改它"。
    /// 实际会交给运行态的通道条参数**列表**（按设备链顺序；已滤掉全恒等者）。
    ///
    /// `force_strip` 为真且投影为空时返回一台恒等器件（见 [`Self::effective_strip`] 的
    /// 单台版说明）；否则只保留非恒等者 —— 一台全恒等通道条不建级（逐位不退化）。
    fn effective_strip(&self) -> Vec<ChannelStripParams> {
        if self.force_strip && self.strip.is_empty() {
            return vec![forced_identity_strip()];
        }
        let mut out: Vec<ChannelStripParams> = self
            .strip
            .iter()
            .copied()
            .filter(|params| !Self::strip_is_transparent(params))
            .collect();
        if self.force_strip && out.is_empty() {
            // 全部恒等但有泳道要改 ⇒ 仍需一台器件当落点（取首台原样，不过滤）。
            if let Some(first) = self.strip.first().copied() {
                out.push(first);
            }
        }
        out
    }

    /// 一台通道条**是否完全透明**（＝跑与不跑逐位相同 ⇒ 可以不建级）。
    ///
    /// 判据必须覆盖**全部**级：三个带开关的级看 `*_enabled`，五个不带开关的级看
    /// 各自的中性值（`#348`）。少看任何一级，那一级就会"参数写进去了但永远不执行"——
    /// 而这种失败**没有错误码**，只能靠耳朵或逐字节比对发现。
    fn strip_is_transparent(params: &ChannelStripParams) -> bool {
        params.input_gain_db == 0.0
            && params.output_gain_db == 0.0
            && !params.eq_enabled
            && !params.filter_enabled
            && !params.compressor_enabled
            // ⭐ 无开关的五级（`#348`）：旁通位就是"在中性值"。
            && params.hpf.is_bypassed()
            && params.dyn_eq.is_bypassed()
            && params.width == 1.0
            && params.mono_below_hz == MONO_BELOW_BYPASS_HZ
            && params.ms_mid_gain_db == 0.0
    }

    /// 投影出来的 EQ 参数（判据用；取首台启用了 EQ 级的通道条；都没有时为 `None`）。
    #[must_use]
    pub fn eq(&self) -> Option<EqParams> {
        self.strip
            .iter()
            .find(|params| params.eq_enabled)
            .map(|params| params.eq)
    }

    /// 投影出来的磁带饱和参数（判据用；未 sanitised，器件 `set_params` 再钳制；按设备链顺序）。
    #[must_use]
    pub fn saturation(&self) -> &[TapeParams] {
        &self.saturation
    }

    /// 投影出来的混响参数（判据用；按设备链顺序）。
    #[must_use]
    pub fn reverb(&self) -> &[ReverbParams] {
        &self.reverb
    }

    /// 投影出来的卷积计划（判据用；按设备链顺序）。
    #[must_use]
    pub fn convolution(&self) -> &[ConvolutionPlan] {
        &self.convolution
    }

    /// 投影出来的延迟参数（判据用；音符同步已按工程 `bpm` 换算；按设备链顺序）。
    #[must_use]
    pub fn delay(&self) -> &[DelayParams] {
        &self.delay
    }

    /// 投影出来的采样延迟参数（判据用；手动相位对齐第一层；按设备链顺序）。
    #[must_use]
    pub fn sample_delay(&self) -> &[SampleDelayParams] {
        &self.sample_delay
    }
}

impl Default for InsertChain {
    fn default() -> Self {
        Self::empty()
    }
}

/// 把整个工程的每轨设备链投成"节点 → 插入链"（**只收录非空链**）。
///
/// 调用方把这张表交给 [`crate::render::RenderPlan::compile_with_latencies_and_inserts`]。
/// 本函数**不剔除任何节点**（包括 master）：`#173` 起渲染计划对**每个**节点挂链，
/// 主总线与其它总线走同一条"求和之后 → 插入"⇒ 这里若偷偷剔掉 master，导出里
/// 主总线的设备就又听不到了。⛔ 本函数不做"猜主总线"的第二套判断。
#[must_use]
pub fn project_inserts(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
) -> BTreeMap<EntityId, InsertChain> {
    project_inserts_with_forced_instances(
        tracks,
        sample_rate,
        bpm,
        &ForcedInsertInstances::default(),
    )
}

/// 编译期强制实例化的**按器件族**集合（任务单 `#293`；`#266` 的通道条是其中一族）。
///
/// 由 `yeban_render::automation::forced_insert_instances` 从“非恒等的 `DeviceParam`
/// 泳道”算出来 —— 两个导出（MCP / app）用**同一份**扫描器。空集等价于
/// [`project_inserts`]（逐字节不退化）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForcedInsertInstances {
    /// 需要强制实例化通道条的轨。
    pub strip: BTreeSet<EntityId>,
    /// 需要强制实例化磁带饱和的轨。
    pub saturation: BTreeSet<EntityId>,
    /// 需要强制实例化 Freeverb 的轨。
    pub reverb: BTreeSet<EntityId>,
    /// 需要强制实例化卷积混响的轨。
    pub convolution: BTreeSet<EntityId>,
    /// 需要强制实例化乒乓延迟的轨。
    pub delay: BTreeSet<EntityId>,
    /// 需要强制实例化限制器的轨。
    pub limiter: BTreeSet<EntityId>,
    /// 需要强制实例化削波器的轨。
    pub clipper: BTreeSet<EntityId>,
    /// 需要强制实例化瞬态塑形的轨（D3 接线）。
    pub transient: BTreeSet<EntityId>,
    /// 需要强制实例化比特碾碎的轨（D4 接线）。
    pub crusher: BTreeSet<EntityId>,
    /// 需要强制实例化噪声源的轨（D5 新器件）。
    pub noise: BTreeSet<EntityId>,
    /// 需要强制实例化采样延迟的轨（手动相位对齐第一层）。
    pub sample_delay: BTreeSet<EntityId>,
    /// 需要为调制效果保有实例的轨（`T-FIX-2012500`；静态 `mix = 0` 也可由泳道拉起）。
    pub modulation: BTreeSet<EntityId>,
}

impl ForcedInsertInstances {
    /// 各族都空。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strip.is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.limiter.is_empty()
            && self.clipper.is_empty()
            && self.transient.is_empty()
            && self.crusher.is_empty()
            && self.noise.is_empty()
            && self.sample_delay.is_empty()
            && self.modulation.is_empty()
    }
}

/// 与 [`project_inserts`] 相同，但按 [`ForcedInsertInstances`] **强制实例化**对应器件。
///
/// 理由见模块头 §3.1（通道条）与本单 `#293`（混响/卷积的 `wet = 0` 静态链）：
/// 恒等泳道**不**进集合 ⇒ 产物与没有泳道逐字节相同。
#[must_use]
pub fn project_inserts_with_forced_instances(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
    forced: &ForcedInsertInstances,
) -> BTreeMap<EntityId, InsertChain> {
    tracks
        .iter()
        .filter_map(|(&id, track)| {
            let chain = InsertChain::from_devices(&track.devices, sample_rate, bpm)
                .with_forced_strip(forced.strip.contains(&id))
                .with_forced_saturation(forced.saturation.contains(&id))
                .with_forced_reverb(forced.reverb.contains(&id))
                .with_forced_convolution(forced.convolution.contains(&id))
                .with_forced_delay(forced.delay.contains(&id))
                .with_forced_limiter(forced.limiter.contains(&id))
                .with_forced_clipper(forced.clipper.contains(&id))
                .with_forced_transient(forced.transient.contains(&id))
                .with_forced_crusher(forced.crusher.contains(&id))
                .with_forced_noise(forced.noise.contains(&id))
                .with_forced_sample_delay(forced.sample_delay.contains(&id));
            if chain.is_empty() {
                None
            } else {
                Some((id, chain))
            }
        })
        .collect()
}

/// 与 [`project_inserts`] 相同，但给 `forced_strip` 里的每条轨**强制实例化通道条**
/// （任务单 `#266`；理由见模块头 §3.1）。
///
/// 这是 [`project_inserts_with_forced_instances`] 的**只含通道条**的包装：保留它
/// 是为了既有调用点/判据的签名不变；混响与卷积的强制位由新函数承担。
#[must_use]
pub fn project_inserts_with_forced_strips(
    tracks: &BTreeMap<EntityId, TrackV3>,
    sample_rate: u32,
    bpm: f64,
    forced_strip: &BTreeSet<EntityId>,
) -> BTreeMap<EntityId, InsertChain> {
    let forced = ForcedInsertInstances {
        strip: forced_strip.clone(),
        ..ForcedInsertInstances::default()
    };
    project_inserts_with_forced_instances(tracks, sample_rate, bpm, &forced)
}

/// 本工程里**静态投影**会执行压缩级的节点集合（任务单 `#303` 的 pre-pan tap 预扫描）。
///
/// ⚠ 自 `#309` 起这**不是**生产判据的完整答案：pre-pan tap 还要看**非恒等
/// `compressor_enabled` 泳道**（静态关的压缩器可以被泳道打开）。生产唯一入口是
/// [`crate::automation::compressing_nodes_with_lanes`]，它把本函数（静态那一半）与
/// 泳道那一半取并集；本函数保留为"静态投影"的可读投影与判据的对照。
///
/// ## 为什么需要"预扫描"
///
/// 两个导出（app 的 `render_core` / MCP 的 `domain::render`）必须在**构造音源之前**
/// 知道"哪些轨会压缩" —— 因为"检波器看声相之前"这条裁决要求把**这些轨**的声相从
/// 源侧搬到 `RenderPlan` 的输出级。插入链本身在音源之后才投影，所以这里用
/// **同一份投影入口**（[`strip_source_params`]，与 `from_devices` 同一条"首个来源"
/// 规则）做一次轻量预扫描：⛔ 不建运行态、⛔ 不烘卷积 IR。
///
/// 返回集合与 [`InsertChain::compresses_statically`] 在**同一份工程 + 同一份设备链**上
/// 必须同解；判据 `statically_compressing_nodes_agree_with_the_compiled_chains`
/// （`tests/insert_chain.rs`）钉住。
#[must_use]
pub fn statically_compressing_nodes(tracks: &BTreeMap<EntityId, TrackV3>) -> BTreeSet<EntityId> {
    tracks
        .iter()
        .filter(|(_, track)| {
            strip_source_params(track).is_some_and(|params| params.compressor_enabled)
        })
        .map(|(&id, _)| id)
        .collect()
}

/// 本轨是否仍有**离线路径没有消费**的设备参数（MCP 的 `deviceChainDsp` 登记口径）。
///
/// 返回 `true` 的条件（任一成立）：
///
/// - 有**非旁通**设备是外部插件（[`DeviceKind::ExternalInstrument`] /
///   [`DeviceKind::ExternalEffect`]）；
/// - 有**非旁通**的 [`DeviceKind::InternalInstrument`] 设备带着**引擎不认**的
///   参数名（音源参数自 `#268` 起由 `yeban-engine` 的
///   [`ToneParams::from_devices`] 真实求值 —— 音色/`osc*_wave` 就在其中；
///   名单是引擎的权威清单 [`yeban_engine::synth::is_consumed_instrument_param`]，
///   ⛔ 不是本 crate 手抄的第二张表；**全部参数都在名单里**（含**空参数** ⇒
///   出厂默认音色）⇒ 这条设备**不再**登记）；
/// - 有**非旁通**的 [`DeviceKind::InternalEffect`] 设备一个参数都没写
///   （"没有参数可求值"不是"已经求值"—— 与既有 MCP 判据的口径一致）；
/// - 有**非旁通** [`DeviceKind::InternalEffect`] 设备的任一参数名不在本切片的
///   白名单里（未知第三方旋钮 / 刻意不认的 `filter_cutoff_hz` / `reverb_mix` /
///   `reverb_width`）；
///
/// 全部非旁通设备都被**某条**离线路径真的执行 ⇒ `false` ⇒ MCP 不再登记
/// `deviceChainDsp`（报一个已经做到的键就是假话）。增益 / EQ / 滤波 / 压缩
/// （T-FIX-2014226：通道条第二台及之后的设备不再登记——多源已执行；自动化仍只落来源设备。）
/// 由通道条执行（压缩自 `#303` 起，见 §1.1）；音源参数由引擎执行（自 `#268`，
/// G5 把这一半如实接进本判据）。
#[must_use]
pub fn track_has_unhandled_dsp(track: &TrackV3) -> bool {
    let hosted = hosted_external_device_indices(track);
    track
        .devices
        .iter()
        .enumerate()
        .any(|(index, device)| device_has_unhandled_dsp(device, Some(index), hosted))
}

/// 本次装配**真的宿主并消费**的外部设备槽位（ADR-0069 的 first-source 口径）：
/// 首个非旁通、带绑定的外部乐器 / 外部效果器。
///
/// 返回 `(hosted_plugin_index, hosted_effect_index)`。MCP 的 `externalPlugins`
/// 与 `deviceChainDsp` 两条登记共用这一份事实 —— 两处各算一份必然漂移。
#[must_use]
pub fn hosted_external_device_indices(track: &TrackV3) -> (Option<usize>, Option<usize>) {
    let plugin = track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::ExternalInstrument && device.plugin.is_some()
    });
    let effect = track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::ExternalEffect && device.plugin.is_some()
    });
    (plugin, effect)
}

/// 一台**轨**设备有没有未被任何离线路径消费的部分（[`track_has_unhandled_dsp`]
/// 的逐台核，两处共用一条，⛔ 不许抄第二份）。
///
/// `index` 是设备在**轨设备链**里的槽位；lane 链没有宿主外部器件的执行路径，
/// 传 `None` 与 `(None, None)` ⇒ 外部器件一律算未消费。
fn device_has_unhandled_dsp(
    device: &DeviceDefinition,
    index: Option<usize>,
    hosted: (Option<usize>, Option<usize>),
) -> bool {
    if device.bypassed {
        return false;
    }
    match device.kind {
        DeviceKind::InternalEffect => {
            device.params.is_empty()
                || device
                    .params
                    .iter()
                    .any(|param| !is_supported_param(&param.name.to_ascii_lowercase()))
        }
        DeviceKind::InternalInstrument => device.params.iter().any(|param| {
            !yeban_engine::synth::is_consumed_instrument_param(&param.name.to_ascii_lowercase())
        }),
        DeviceKind::ExternalInstrument | DeviceKind::ExternalEffect => {
            // ⭐ T-FIX-417：只有**本次真的被宿主并消费**的那台（first-source）不算
            // 未消费；第二台及未绑定/未宿主的仍如实登记（⛔ 不许把真缺口也修没）。
            match index {
                Some(index) => Some(index) != hosted.0 && Some(index) != hosted.1,
                None => true,
            }
        }
    }
}

/// ⭐ 逐件链版的未消费判据（逐件处理线期 3）：`track.lane_chains` 里的设备
/// 有没有**不会被逐件渲染执行**的部分。与轨版同口径、但执行面不同：
///
/// - lane 链由 [`InsertChain::from_devices`] 在**链内**投影（多源规则在
///   链内同样成立：T-FIX-2014226，链内第二台起的通道条设备同样逐台串联执行，不再登记）；
/// - 链内**没有**乐器与外部器件的执行路径：非旁通的
///   `InternalInstrument` / `ExternalInstrument` / `ExternalEffect`
///   放在 lane 链里永远不会发声 ⇒ 一律算未消费（⛔ 不许静默装作支持）；
/// - `InternalEffect` 的名字口径与轨版逐字相同（同一张拼写表）。
#[must_use]
pub fn lane_chain_has_unhandled_dsp(track: &TrackV3) -> bool {
    track.lane_chains.iter().any(|chain| {
        chain
            .devices
            .iter()
            .enumerate()
            .any(|(index, device)| device_has_unhandled_dsp(device, Some(index), (None, None)))
    })
}

/// 本切片**消费**的参数名（小写）全集。
///
/// 它**不是**另一张表：名字来自 [`DeviceParamField::from_name`]（通道条 — 含自
/// `#304` 起的压缩 14 拼写 — / 磁带饱和 / 混响 / 卷积标量 / 延迟的**同一张**拼写表）＋ 四个
/// **构造期** IR 形状名字（`conv_ir_decay*` / `conv_ir_seed` / `conv_ir_stereo`，静态投影会消费它们，
/// 但自动化不落点）。
///
/// ⚠ 自 `#304` 起**压缩不再有第二张表**：14 个拼写住在 [`StripField::SPELLINGS`]，
/// 静态投影（[`StripProjection::apply`]）与自动化（`DeviceParamField::from_name`）
/// 读的是同一组名字。刻意**不**在里面的仍是 `reverb_mix` / `reverb_width`
/// （引擎同样不认）。写这些名字的设备会被 [`track_has_unhandled_dsp`] 如实登记。
fn is_supported_param(name: &str) -> bool {
    DeviceParamField::from_name(name).is_some()
        || matches!(
            name,
            "conv_ir_decay_s" | "conv_ir_decay" | "conv_ir_seed" | "conv_ir_stereo"
        )
        // 内置乐器参数：PolySynth 与模态都由 `ToneParams::from_devices` 在每次
        // 快照构造时重新投影 ⇒ setParam 写入会改变导出声音。名单读引擎的权威
        // 常量（含 24 个 PolySynth 键 + 13 个 modal_* 键），⛔ 不在渲染层另抄。
        || yeban_engine::synth::CONSUMED_INSTRUMENT_PARAMS.contains(&name)
}

/// 本轨通道条的**来源设备下标**：`from_devices` 的"首个含已识别通道条名字的设备"规则。
///
/// 与 [`InsertChain::from_devices`] 同式：跳过**旁通**设备与非 [`DeviceKind::InternalEffect`]
/// 设备，再要求 `strip_of` 认出一组通道条名字。`None` = 本轨没有通道条来源。
///
/// 设备参数自动化（任务单 `#266`）只能落在**这一台**设备上：`AutomationTarget::DeviceParam`
/// 的 `slot_index` 若是别的下标，那个参数**不是**进 DSP 的那一份 ⇒ 不落点
/// （由 [`crate::automation::device_param_lane_is_applicable`] 如实回答）。
///
/// 其余带通道条名字的设备（T-FIX-2014226：多源已执行——它们的通道条参数由投影逐台串联执行；
/// “来源”只决定自动化落点与静态投影基值，不再决定哪些参数执行）。
#[must_use]
pub fn strip_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && strip_of(device).is_some()
    })
}

/// 本轨通道条**来源设备**的投影参数（已 `sanitised`，与 `from_devices` 交给器件的同一份）。
#[must_use]
pub fn strip_source_params(track: &TrackV3) -> Option<ChannelStripParams> {
    let slot = strip_source_slot(track)?;
    strip_of(&track.devices[slot]).map(ChannelStripParams::sanitised)
}

/// 本轨磁带饱和**来源设备**的投影参数（未 sanitised；器件 `set_params` 再钳制）。
#[must_use]
pub fn saturation_source_params(track: &TrackV3) -> Option<TapeParams> {
    let slot = saturation_source_slot(track)?;
    tape_of(&track.devices[slot])
}

/// 本轨 **磁带饱和来源设备**的下标（`from_devices` 的“首个含已识别饱和名字的设备”）。
///
/// 与 [`strip_source_slot`] 同一条规则；自动化只能落在这一台上，指向别的下标
/// 那个参数**不是**进 DSP 的那一份。
#[must_use]
pub fn saturation_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && tape_of(device).is_some()
    })
}

/// 本轨 **Freeverb 来源设备**的下标（`from_devices` 的“首个含已识别混响名字的设备”）。
///
/// 与 [`strip_source_slot`] 同一条规则；自动化只能落在这一台上，指向别的下标
/// 那个参数**不是**进 DSP 的那一份。
#[must_use]
pub fn reverb_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && reverb_of(device).is_some()
    })
}

/// 本轨 Freeverb **来源设备**的投影参数（未 sanitised；器件 `set_params` 再钳制）。
#[must_use]
pub fn reverb_source_params(track: &TrackV3) -> Option<ReverbParams> {
    let slot = reverb_source_slot(track)?;
    reverb_of(&track.devices[slot])
}

/// 本轨 **卷积混响来源设备**的下标（`from_devices` 的“首个含已识别卷积名字的设备”）。
#[must_use]
pub fn convolution_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && convolution_projection(device).is_some()
    })
}

/// 本轨卷积混响**来源设备**的四个标量参数（不合成 IR；IR 形状由静态投影烘）。
#[must_use]
pub fn convolution_source_params(track: &TrackV3) -> Option<ConvolutionReverbParams> {
    let slot = convolution_source_slot(track)?;
    convolution_projection(&track.devices[slot]).map(|(params, _decay_s, _seed, _stereo)| params)
}

/// 本轨 **乒乓延迟来源设备**的下标（`from_devices` 的“首个含已识别延迟名字的设备”）。
///
/// 与 [`strip_source_slot`] 同一条规则；自动化只能落在这一台上，指向别的下标
/// 那个参数**不是**进 DSP 的那一份。
#[must_use]
pub fn delay_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && delay_projection(device).is_some()
    })
}

/// 单台设备 → 限制器参数（`None` = 一个已识别的限制器名字都没有）。
///
/// 与 [`tape_of`] 同式：只认 [`LimiterField::SPELLINGS`]（`limiter_` 前缀），
/// 未写字段保持 [`LimiterParams::DEFAULT`]。
///
/// ⚠ 这里**不**做 dB→线性换算：换算需要采样率，而采样率在
/// [`InsertRuntime::new`] 手里。投影只负责"哪些字段被写过"。
fn limiter_of(device: &DeviceDefinition) -> Option<LimiterParams> {
    // [T-FIX-1546] 委托 yeban_mix 的唯一投影（签名不变，供 source_* 判据）。
    yeban_mix::limiter_of(device)
}

/// 本轨 **限制器来源设备**的下标（`from_devices` 的"首个含已识别限制器名字的设备"）。
///
/// 与 [`strip_source_slot`] 同一条规则；自动化只能落在这一台上。
#[must_use]
pub fn limiter_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && limiter_of(device).is_some()
    })
}

/// 本轨限制器**来源设备**的投影参数（未 sanitised；器件 `config` 再净化一次）。
#[must_use]
pub fn limiter_source_params(track: &TrackV3) -> Option<LimiterParams> {
    let slot = limiter_source_slot(track)?;
    limiter_of(&track.devices[slot])
}

/// 本轨限制器引入的**上报延迟**（帧）——**全部**限制器设备的前瞻之和。
///
/// 渲染计划（[`crate::render::track_latencies`]）要用它，才能让 PDC 把这一轨的
/// 前瞻延迟补回去。没有限制器 ⇒ 0 帧。
///
/// T-FIX-2006378：多台限制器逐台串联执行，每台的前瞻都要补 ⇒ 求和（旧口径只读
/// 首台来源设备，会让第二台起的前瞻漏报）。旁通设备不计入（`limiter_of` 只看
/// 非旁通设备，与"器件真的会被建出来"同一条规则）。
#[must_use]
pub fn limiter_latency_frames(track: &TrackV3) -> u32 {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(limiter_of)
        .map(LimiterParams::latency_frames)
        .fold(0u32, u32::saturating_add)
}

/// 本轨磁带饱和引入的**离线推导延迟**（帧）[ADR-0078]。
///
/// 磁带与削波的过采样往返延迟**不写进模型声明**：声明被实时计划共用，而
/// 实时插入池根本不执行这两族器件（`yeban-engine` 的 `rt.rs` 只有采样延迟、
/// 通道条、混响、卷积混响四级），写进声明会让实时侧为不存在的延迟多补。
/// 因此与限制器前瞻同一口径：离线累加处（[`crate::render::track_latencies`]）
/// 按参数推导。裁决全文见 ADR-0078。
///
/// 推导方法与 [`InsertRuntime::new`] 的建成判定**逐字同构**：按来源设备的
/// 投影参数构造一台 [`TapeSaturation`]，`configure` 到渲染采样率后读它自己的
/// 读数 —— 武装（`drive > 0` 且 `mix > 0`）时 [`TapeSaturation::latency_samples`]
/// （固定 2 倍过采样往返 = [`OS_LATENCY`]），wow/flutter 武装时再加
/// [`TapeSaturation::modulation_latency_samples`]（中心延迟名义值，随参数与
/// 采样率变）。公式只存在于 `yeban-dsp` 一处，本函数不复制。
///
/// ⚠ 静态边界：运行态在「静态不武装但有非恒等自动化泳道」时经强制实例化
/// 仍会建出器件（`force_saturation`），那种情形下块边界拉起的延迟不在本
/// 静态读数内 —— 与 [`limiter_latency_frames`] 只读静态参数同一条边界。
#[must_use]
pub fn tape_latency_frames(track: &TrackV3, sample_rate: u32) -> u32 {
    // T-FIX-2006378：多台磁带逐台串联执行，每台武装的过采样往返都要补 ⇒ 求和
    // （旧口径只读首台来源设备）。不武装的设备不建级 ⇒ 不计入。
    let mut total = 0u32;
    for params in track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(tape_of)
    {
        let mut state = TapeSaturation::new();
        state.configure(sample_rate as f32);
        state.set_params(params);
        if !state.is_active() {
            continue;
        }
        let frames = state.latency_samples() + state.modulation_latency_samples();
        total = total.saturating_add(u32::try_from(frames).unwrap_or(u32::MAX));
    }
    total
}

/// 本轨软削波引入的**离线推导延迟**（帧）[ADR-0078]。
///
/// 与 [`tape_latency_frames`] 同一裁决：过采样往返延迟只在离线累加处推导，
/// ⛔ 不写模型声明。判决点只有 [`clipper_source_slot`] 一处，且与运行态的
/// 建成门同一条规则（净化后 `mix == 0` ⇒ 恒等 ⇒ 运行态不建器件 ⇒ 0 帧）。
///
/// 级联通式（从 `yeban-dsp/src/clipper.rs` 的 `process_channel` 级联结构读出，
/// 并经冲激响应实测钉死，T-DRUM-9）：第 k 级（0 起）是一台
/// [`yeban_dsp::oversample::Oversampler2x`]，其往返延迟是 [`OS_LATENCY`]
/// 个**它自己的基础速率**样本 ⇒ 折回基础采样率是 `OS_LATENCY / 2^k`；
/// 上行 s 级与下行 s 级对称，总延迟
/// `2 · Σ_{k=0}^{s-1} OS_LATENCY / 2^k = 2 · OS_LATENCY · (1 − 2^(−s))`。
/// 实测（48 kHz，冲激响应质心）：1 倍 = 0、2 倍 = 31.000、4 倍 = 46.500、
/// 8 倍 = 54.25。PDC 表是整帧 ⇒ 就近取整（半值向上）：31 / 47 / 54；
/// 4 倍档残余的半帧在帧网格之下，不可再补。
/// 单台削波器的过采样往返延迟（帧；恒等或 0 级 ⇒ 0）。
fn clipper_latency_frames_for(params: ClipperParams) -> u32 {
    let params = params.sanitised();
    if params.is_identity() {
        return 0;
    }
    let stages = params.oversample_stages();
    if stages == 0 {
        return 0;
    }
    // 整数式：round(2 · OS_LATENCY · (2^s − 1) / 2^s)，半值向上。
    let denom = 1u32 << stages;
    let numerator = 2 * OS_LATENCY as u32 * (denom - 1);
    (numerator + denom / 2) / denom
}

/// 本轨软削波引入的**离线推导延迟**（帧）——**全部**削波设备的过采样往返之和。
///
/// 与 tape_latency_frames 同一裁决：过采样往返延迟只在离线累加处推导，
/// ⛔ 不写模型声明。T-FIX-2006378：多台削波逐台串联执行，每台的往返都要补 ⇒
/// 求和（旧口径只读首台来源设备）。恒等参数不建级 ⇒ 不计入。
#[must_use]
pub fn clipper_latency_frames(track: &TrackV3) -> u32 {
    // T-FIX-2006378：多台削波逐台串联执行，每台的过采样往返都要补 ⇒ 求和
    // （旧口径只读首台来源设备）。恒等参数不建级 ⇒ 不计入。
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .filter_map(clipper_of)
        .map(clipper_latency_frames_for)
        .fold(0u32, u32::saturating_add)
}

/// 单台设备 → 削波器参数（`None` = 一个已识别的削波器名字都没有）。
///
/// 与 [`limiter_of`] 同式：只认 [`ClipperField::SPELLINGS`]（`clipper_` 前缀），
/// 未写字段保持 [`ClipperParams::DEFAULT`]。
fn clipper_of(device: &DeviceDefinition) -> Option<ClipperParams> {
    yeban_mix::clipper_of(device)
}

/// 本轨 **削波器来源设备**的下标（`from_devices` 的"首个含已识别削波器名字的设备"）。
#[must_use]
pub fn clipper_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && clipper_of(device).is_some()
    })
}

/// 本轨削波器**来源设备**的投影参数（已 sanitised 口径由 `from_devices` 统一处理；
/// 本入口返回投影原值，器件 `set_params` 再净化一次）。
#[must_use]
pub fn clipper_source_params(track: &TrackV3) -> Option<ClipperParams> {
    let slot = clipper_source_slot(track)?;
    clipper_of(&track.devices[slot])
}
/// 单台设备 → 瞬态塑形参数（`None` = 一个已识别的塑形名字都没有）。
///
/// 与 [`clipper_of`] 同式：只认 [`TransientField::SPELLINGS`]（`transient_`
/// 前缀），未写字段保持 [`TransientParams::DEFAULT`]。
fn transient_of(device: &DeviceDefinition) -> Option<TransientParams> {
    yeban_mix::transient_of(device)
}

/// 本轨 **瞬态塑形来源设备**的下标（`from_devices` 的"首个含已识别塑形名字的设备"）。
#[must_use]
pub fn transient_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && transient_of(device).is_some()
    })
}

/// 本轨瞬态塑形**来源设备**的投影参数（已 sanitised 口径由 `from_devices`
/// 统一处理；本入口返回投影原值，器件 `process` 入口再净化一次）。
#[must_use]
pub fn transient_source_params(track: &TrackV3) -> Option<TransientParams> {
    let slot = transient_source_slot(track)?;
    transient_of(&track.devices[slot])
}

/// 单台设备 → 比特碾碎参数（`None` = 一个已识别的碾碎名字都没有）。
///
/// 与 [`transient_of`] 同式：只认 [`CrusherField::SPELLINGS`]（`crush_`
/// 前缀），未写字段保持 [`CrushParams::DEFAULT`]。
fn crusher_of(device: &DeviceDefinition) -> Option<CrushParams> {
    yeban_mix::crusher_of(device)
}

/// 本轨 **比特碾碎来源设备**的下标（`from_devices` 的"首个含已识别碾碎名字的设备"）。
#[must_use]
pub fn crusher_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && crusher_of(device).is_some()
    })
}

/// 本轨比特碾碎**来源设备**的投影参数（口径与 [`transient_source_params`] 同）。
#[must_use]
pub fn crusher_source_params(track: &TrackV3) -> Option<CrushParams> {
    let slot = crusher_source_slot(track)?;
    crusher_of(&track.devices[slot])
}

/// 单台设备 → 噪声源参数（`None` = 一个已识别的噪声名字都没有）。
///
/// 与 [`crusher_of`] 同式：只认 [`NoiseField::SPELLINGS`]（`noise_`
/// 前缀），未写字段保持 [`NoiseParams::DEFAULT`]。
fn noise_of(device: &DeviceDefinition) -> Option<NoiseParams> {
    yeban_mix::noise_of(device)
}

/// 本轨 **噪声源来源设备**的下标（`from_devices` 的"首个含已识别噪声名字的设备"）。
#[must_use]
pub fn noise_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed && device.kind == DeviceKind::InternalEffect && noise_of(device).is_some()
    })
}

/// 本轨噪声源**来源设备**的投影参数（口径与 [`crusher_source_params`] 同）。
#[must_use]
pub fn noise_source_params(track: &TrackV3) -> Option<NoiseParams> {
    let slot = noise_source_slot(track)?;
    noise_of(&track.devices[slot])
}

/// 本轨乒乓延迟**来源设备**的投影期参数（未换算；音符同步换算在 `delay_of` 里做，
/// 与 `from_devices` 交给器件的同一份换算前输入）。
#[must_use]
pub fn delay_source_params(track: &TrackV3) -> Option<DelayStageParams> {
    let slot = delay_source_slot(track)?;
    delay_projection(&track.devices[slot])
}

/// 设备参数落点表（四个器件族的字段枚举 ＋ 拼写表 ＋ 钳制）现读
/// [`yeban_dsp::device_param`]，这里只做 **re-export**。
///
/// 为什么要下移：依赖方向是 `render → engine → dsp`，而实时插入链
/// （`crates/yeban-engine/src/insert.rs`）与离线渲染链必须读**同一组**"哪个名字有落点、
/// 落点字段怎么钳制"的规则 ⇒ 唯一能共享的位置是 `yeban-dsp`。⛔ 这里不得再长出第二张表。
///
/// ⚠ **导入路径不变**：`yeban_render::inserts::{StripField, TapeField, ReverbField, ConvolutionField,
/// DelayField, DelayStageParams, DeviceParamField, DeviceParamFamily, sanitised_output_gain_db}` 仍然可用（消费方现读 **7** 个
/// 文件：`yeban-render/src/automation.rs`、`yeban-app/src/engine_host.rs`、
/// `yeban-app/tests/{compressor_export,device_param_automation_export}.rs`、
/// `yeban-mcp/src/domain/notes.rs`、`yeban-mcp/tests/{render_audio_clips,fault_vocabulary}.rs`）。
pub use yeban_dsp::device_param::{
    ClipperField, ConvolutionField, CrusherField, DelayField, DelayStageParams, DeviceParamFamily,
    DeviceParamField, LimiterField, NoiseField, ReverbField, SampleDelayField, StripField,
    TapeField, TransientField, sanitised_output_gain_db,
};

/// 通道条被**强制实例化**、但本轨没有投影来源时的参数（任务单 `#266` 的缝）。
///
/// 三级全关 ＋ 增益 `0 dB` ⇒ 器件是**逐样本恒等**的直通，只是"此刻由泳道来改它"。
/// [`InsertChain::effective_strip`] 与
/// [`crate::automation::applicable_device_param`] 的静态基值都用**这一份**
/// ⇒ "器件拿到的静态参数"与"恒等判定比的那个静态值"不可能各写一套。
#[must_use]
pub fn forced_identity_strip() -> ChannelStripParams {
    ChannelStripParams {
        eq_enabled: false,
        filter_enabled: false,
        compressor_enabled: false,
        ..ChannelStripParams::DEFAULT
    }
}

/// 一次**成功解析**的设备参数地址（序数 → 稳定身份）。
///
/// 为什么需要翻译：`AutomationTarget::DeviceParam` 的 `slot_index` / `param_index`
/// 是 `track.devices` / `device.params` 两个 `Vec` 的**下标**，而模型自己的寻址
/// 口径是 `track_id` + `device_id`（`crates/yeban-model/src/ops.rs` 的
/// `SetDeviceBypassed` 逐字写着"⛔ 不用下标（`Vec`，增删会移位）"）。于是**中途插一台
/// 设备**会让泳道静默改指另一台设备，而 `AutomationTarget::validate_against` 仍
/// `Ok(())`（新下标仍在范围）。本结构不改变那个行为，只把"此刻指到谁"变成读数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDeviceParam {
    /// 这个序数**此刻**指到的设备身份。
    pub device_id: EntityId,
    /// 这个序数**此刻**指到的参数名（**原文**，不改大小写）。
    pub param_name: String,
    /// 该名字是否在**本切片真的消费**的白名单里（[`is_supported_param`]，大小写不敏感）。
    ///
    /// ⚠ 只判**名字**：不看 `bypassed` / `kind` —— "这台设备会不会被执行"由
    /// [`track_has_unhandled_dsp`] 与 [`InsertChain`] 各自回答。
    pub is_supported: bool,
}

impl ResolvedDeviceParam {
    /// 名字解析到了、但 DSP 不认时的**唯一**原因串。
    ///
    /// `None` = 名字在[`is_supported_param`] 里。返回 `&'static str` 而不是让调用方
    /// 各自拼字面量：MCP 读数里 `unresolved: "paramNotSupported"` 只有这一处来源。
    #[must_use]
    pub const fn unresolved_reason(&self) -> Option<&'static str> {
        if self.is_supported {
            None
        } else {
            Some("paramNotSupported")
        }
    }
}

/// 序数地址**解析失败**的原因。
///
/// 变体刻意与 `yeban_model::ModelError` 的三种下标错误一一对应，但**不**携带
/// `len` / 缺失实体：MCP 读数只要一个稳定的原因串，长度由模型的对账入口自己报。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnresolvedReason {
    /// 音轨不存在（`project.tracks` 里没有这个身份）。
    TrackNotFound,
    /// `slot_index` 越界（`track.devices` 没有这个下标）。
    SlotOutOfRange,
    /// `param_index` 越界（该设备的 `params` 没有这个下标）。
    ParamIndexOutOfRange,
}

impl UnresolvedReason {
    /// 进 JSON 的逐字原因串（MCP 读数 `unresolved` 的唯一词表）。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TrackNotFound => "trackNotFound",
            Self::SlotOutOfRange => "slotOutOfRange",
            Self::ParamIndexOutOfRange => "paramIndexOutOfRange",
        }
    }
}

/// 把 `(track_id, slot_index, param_index)` 这组**序数**翻译成稳定名字
/// （**唯一实现**：MCP 只调用它，⛔ 不复制一份解析）。
///
/// 范围规则与 `AutomationTarget::validate_against`（`crates/yeban-model/src/automation.rs`）
/// **同式**：先 `track.devices.get(slot_index)`，再 `param_index >= device.params.len()`。
/// 因此"解析失败"与"模型判目标不存在"不会互相矛盾；反过来，**解析成功也不代表泳道
/// 没改指** —— 插设备之后同一个序数仍解析成功，只是 `device_id` 换了一台。
///
/// # Errors
///
/// - 音轨不存在 → [`UnresolvedReason::TrackNotFound`]；
/// - `slot_index` 越界 → [`UnresolvedReason::SlotOutOfRange`]；
/// - `param_index` 越界 → [`UnresolvedReason::ParamIndexOutOfRange`]。
pub fn resolve_device_param(
    project: &YebanProjectV1,
    track_id: EntityId,
    slot_index: usize,
    param_index: usize,
) -> Result<ResolvedDeviceParam, UnresolvedReason> {
    let track = project
        .track(&track_id)
        .map_err(|_| UnresolvedReason::TrackNotFound)?;
    let device = track
        .devices
        .get(slot_index)
        .ok_or(UnresolvedReason::SlotOutOfRange)?;
    let param = device
        .params
        .get(param_index)
        .ok_or(UnresolvedReason::ParamIndexOutOfRange)?;
    Ok(ResolvedDeviceParam {
        device_id: device.id,
        param_name: param.name.clone(),
        is_supported: is_supported_param(&param.name.to_ascii_lowercase()),
    })
}

/// 单台设备 → 通道条参数（`None` = 一个已识别的通道条名字都没有）。
///
/// 逐字镜像引擎 `crates/yeban-engine/src/insert.rs` 的 `strip_of` /
/// `StripProjection`（`from_devices` 的"首个来源"规则也包括在内）：离线与实时
/// 必须识别**同一组名字**、推导**同一组级开关**，否则 `deviceChainDsp` 的登记
/// 会与真实求值脱节。镜像由测试 `strip_names_are_the_engine_whitelist` 对账。
fn strip_of(device: &DeviceDefinition) -> Option<ChannelStripParams> {
    // [T-FIX-1546] 委托 yeban_mix 的唯一投影。
    yeban_mix::strip_of(device)
}

/// 单台设备 → 混响参数（`None` = 本设备不是混响来源）。
///
/// 名字表是 [`ReverbField::SPELLINGS`]（与自动化**同一张**）；⚠ `reverb_mix` /
/// `reverb_width` **刻意不认**：与引擎的 `ReverbProjection::apply` 逐字同口径
/// （这两个名字属于"单声道插入点"那一组，见引擎模块文档 §8.1）。
fn reverb_of(device: &DeviceDefinition) -> Option<ReverbParams> {
    yeban_mix::reverb_of(device)
}

/// 单台设备 → 磁带饱和参数（`None` = 一个已识别的饱和名字都没有）。
///
/// 与 [`reverb_of`] 同式：只认 [`TapeField::SPELLINGS`]，⛔ 不认裸 `mix` /
/// `drive`（那是通道条的名字）；未写字段保持 `TapeParams::DEFAULT`。
fn tape_of(device: &DeviceDefinition) -> Option<TapeParams> {
    yeban_mix::tape_of(device)
}

/// 单台设备 → 卷积的**投影中间态**：`(标量参数, IR 衰减秒, IR 种子, IR 立体声开关)`。
///
/// 与 [`convolution_of`] 的识别规则**同一份**；单独拆出来是为了让“来源设备”判定与
/// 标量参数读取**不用重烘 IR**（[`convolution_source_slot`] /
/// [`convolution_source_params`]）。`None` = 本设备不是卷积来源。
fn convolution_projection(
    device: &DeviceDefinition,
) -> Option<(ConvolutionReverbParams, f32, u32, bool)> {
    yeban_mix::convolution_projection(device)
}

/// 单台设备 → 延迟的**投影中间态**（`None` = 本设备不是延迟来源）。
///
/// 与 [`convolution_projection`] 同一款拆分：让"来源设备"判定与"器件参数"读取
/// 不用重复换算（[`delay_source_slot`] / [`delay_source_params`]）。
/// 名字表是 [`DelayField::SPELLINGS`]（与自动化**同一张**）。
fn delay_projection(device: &DeviceDefinition) -> Option<DelayStageParams> {
    yeban_mix::delay_projection(device)
}

/// 单台设备 → 采样延迟参数（`None` = 本设备不是采样延迟来源）。
fn sample_delay_of(device: &DeviceDefinition) -> Option<SampleDelayParams> {
    yeban_mix::sample_delay_of(device)
}

/// 单台设备 → 延迟参数（供本模块的历史确定性判据；生产路径已走共享 from_devices）。
#[cfg(test)]
fn delay_of(device: &DeviceDefinition, bpm: f64) -> Option<DelayParams> {
    yeban_mix::delay_of(device, bpm)
}

/// 本轨 **采样延迟来源设备**的下标（`from_devices` 的"首个含已识别采样延迟名字的设备"）。
///
/// 与 [`strip_source_slot`] 同一条规则；自动化只能落在这一台上，指向别的下标
/// 那个参数**不是**进 DSP 的那一份。
#[must_use]
pub fn sample_delay_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && sample_delay_of(device).is_some()
    })
}

/// 本轨采样延迟**来源设备**的投影参数（未 sanitised；`SampleDelayField::sanitise`
/// 与器件 `process` 的钳制是同一次，恒等判定用它）。
#[must_use]
pub fn sample_delay_source_params(track: &TrackV3) -> Option<SampleDelayParams> {
    let slot = sample_delay_source_slot(track)?;
    sample_delay_of(&track.devices[slot])
}

/// 本轨第一台调制效果设备的参数（按设备链顺序；旁通/非内置效果器不算）。
#[must_use]
pub fn modulation_source_params(track: &TrackV3) -> Option<ModulationParams> {
    track
        .devices
        .iter()
        .filter(|device| !device.bypassed && device.kind == DeviceKind::InternalEffect)
        .find_map(yeban_mix::modulation_of)
}

/// 本轨调制效果来源的下标（与 [`modulation_source_params`] 同一个扫描顺序）。
#[must_use]
pub fn modulation_source_slot(track: &TrackV3) -> Option<usize> {
    track.devices.iter().position(|device| {
        !device.bypassed
            && device.kind == DeviceKind::InternalEffect
            && yeban_mix::modulation_of(device).is_some()
    })
}

/// 一条链的**运行态**（每个渲染节点一份）。
///
/// 构造期把全部缓冲与器件状态准备好；逐块处理**零分配**。器件状态跨块存活，
/// 因此 [`Self::reset`] 必须在每次 `execute` 开始时调用（复位契约）。
pub(crate) struct InsertRuntime {
    /// 通道条状态（输入增益 → EQ → 低通 → **动态** → 输出增益；动态级自 `#303` 起执行）。
    strip: Vec<ChannelStrip>,
    /// 磁带饱和状态；`None` = 不动（`drive = 0` 或 `mix = 0` 或没有）。
    saturation: Vec<TapeSaturation>,
    /// Freeverb 状态；`None` = 不动（`mix = 0` 或没有）。
    reverb: Vec<Reverb>,
    /// 卷积混响状态；`None` = 不动（`wet = 0` 或没有）。
    convolution: Vec<ConvolutionReverb>,
    /// 乒乓延迟状态；`None` = 不动（静态 `delay_mix` 钳制后为 0 且未强制）。
    delay: Vec<Delay>,
    /// 延迟当前参数（块边界自动化改这一份；`process` 按钳制后 `mix` 门控，
    /// 见 [`Self::process`] 的 `-0.0` 注记）。
    delay_params: Vec<DelayParams>,
    /// 采样延迟状态（手动相位对齐第一层）；`None` = 不动（恒等参数）。
    ///
    /// 位置是链的**最前**（通道条之前）：`process` / `process_with_key` 都在
    /// 去交错之后、通道条之前先过它。
    sample_delay: Vec<SampleDelay>,
    /// 采样延迟当前参数（块边界自动化改这一份；`process` 每块读它）。
    sample_delay_params: Vec<SampleDelayParams>,
    /// 调制效果状态（合唱 / 镶边 / 颤音）。
    modulation: Vec<Modulation>,
    /// 插入式限制器状态；`None` = 本轨没有限制器。
    limiter: Vec<InsertLimiter>,
    /// 限制器当前参数（块边界自动化改这一份，再 `configure` 成器件配置）。
    limiter_params: Vec<LimiterParams>,
    /// 软削波器状态；`None` = 不动（`clipper_mix` 钳制后为 0 且未强制）。
    clipper: Vec<Clipper>,
    /// 削波器当前参数（块边界自动化改这一份，再 `set_params`）。
    clipper_params: Vec<ClipperParams>,
    /// 瞬态塑形状态；`None` = 不动（参数恒等且未强制，或本轨没有塑形）。
    transient: Vec<TransientShaper>,
    /// 瞬态塑形当前参数（块边界自动化改这一份；器件按块读它）。
    transient_params: Vec<TransientParams>,
    /// 比特碾碎状态；`None` = 本轨没有碾碎。
    crusher: Vec<BitCrusher>,
    /// 比特碾碎当前参数（块边界自动化改这一份；器件按块读它）。
    crusher_params: Vec<CrushParams>,
    /// 噪声源状态；`None` = 不动（参数恒等且未强制，或本轨没有噪声源）。
    noise: Vec<NoiseSource>,
    /// 噪声源当前参数（块边界自动化改这一份；器件按块读它，种子变化
    /// 在块头重播种）。
    noise_params: Vec<NoiseParams>,
    /// 采样率：只为把限制器的 dB/ms 参数换算成器件域（构造期一次，之后复用）。
    sample_rate: f32,
    /// 左声道去交错缓冲。
    left: Vec<f32>,
    /// 右声道去交错缓冲。
    right: Vec<f32>,
    /// 键左声道去交错缓冲（仅 `process_with_key` 用，按块大小分配）。
    key_left: Vec<f32>,
    /// 键右声道去交错缓冲（仅 `process_with_key` 用，按块大小分配）。
    key_right: Vec<f32>,
    /// 磁带饱和过采样缓冲（`2 × block_size`；`TapeSaturation::process` 的工作区）。
    tape_upsampled: Vec<f32>,
    /// 磁带饱和过采样划痕缓冲（`OS_TAPS − 1 + 2 × block_size`；同上）。
    tape_scratch: Vec<f32>,
}

/// 通道条**动态级**的只读读数（任务单 `#303`；[`crate::render::InsertMeterReading`]
/// 的原料）。
///
/// 全部来自器件自己的计数器 —— ⛔ 本层不另做测量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StripMeter {
    /// 通道条处理过的帧数（自本次 `execute` 起）。
    pub(crate) strip_frames: u64,
    /// 被压缩过的帧数。
    pub(crate) gain_reductions: u64,
    /// 全程最大增益衰减（dB，`≥ 0`）。
    pub(crate) max_reduction_db: f32,
    /// 读到的那一刻的增益衰减（dB，`≥ 0`）。
    pub(crate) current_reduction_db: f32,
    /// 检波器看到的电平（dBFS）。
    pub(crate) detector_level_db: f32,
}

impl InsertRuntime {
    /// 通道条的动态级读数；`None` = 本题没有通道条运行态。
    pub(crate) fn strip_meter(&self) -> Option<StripMeter> {
        let strip = self.strip.first()?;
        Some(StripMeter {
            strip_frames: strip.processed_frames(),
            gain_reductions: strip.gain_reduction_count(),
            max_reduction_db: strip.max_gain_reduction_db(),
            current_reduction_db: strip.current_gain_reduction_db(),
            detector_level_db: strip.detector_level_db(),
        })
    }

    /// 从一条非空链构造运行态（`block_size` 是单块帧数，`sample_rate` 是采样率）。
    ///
    /// **只在控制路径调用**（允许分配：卷积核与混响延迟线在这里建起来）。
    pub(crate) fn new(chain: &InsertChain, sample_rate: u32, block_size: usize) -> Self {
        let sample_rate_f32 = sample_rate as f32;
        // T-FIX-2006378：每族按设备链顺序建**全部**器件（旧口径只取第一台已废止）。
        // 带 `*_params` 的族（延迟 / 采样延迟 / 限制器 / 削波 / 瞬态 / 碾碎 / 噪声）
        // 状态与参数**同进同出**（只建出状态才推参数），长度恒相等；自动化仍只改
        // 实例 0（见 `apply_device_params`）。
        let strip = chain
            .effective_strip()
            .into_iter()
            .map(|params| ChannelStrip::new(params, sample_rate_f32))
            .collect::<Vec<_>>();
        let saturation = chain
            .saturation
            .iter()
            .filter_map(|&params| {
                let mut state = TapeSaturation::new();
                state.configure(sample_rate_f32);
                state.set_params(params);
                // ⭐ `ADR-0062`：与 Freeverb 同一条缝（静态 `tape_mix: 0`）。
                if state.is_active() || chain.is_forced_saturation() {
                    Some(state)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let reverb = chain
            .reverb
            .iter()
            .filter_map(|&params| {
                let mut state = Reverb::new();
                state.set_sample_rate(sample_rate_f32);
                state.set_params(params);
                // ⭐ `#293`：静态 `reverb_wet: 0` 时器件 `is_active()` 为假，但一条
                // 非恒等泳道会在块边界把它拉起来 ⇒ 强制位为真时必须保留这个实例，
                // 否则“报 applied、却静默无效”。
                if state.is_active() || chain.is_forced_reverb() {
                    Some(state)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        let convolution = chain
            .convolution
            .iter()
            .filter_map(|plan| {
                let mut state = ConvolutionReverb::new();
                state.set_sample_rate(sample_rate_f32);
                let ir = plan.ir();
                let silence = vec![0.0f32; ir.len()];
                // 立体声开：四通路喂（左 IR，零，零，右 IR）；关：双单声道（与修前逐位相同）。
                let frames = match plan.ir_r() {
                    Some(right) => state.set_impulse_response(ir, &silence, &silence, right),
                    None => state.set_impulse_response(ir, &silence, &silence, ir),
                };
                if frames == 0 {
                    return None;
                }
                state.set_params(plan.params());
                // ⭐ `#293`：与 Freeverb 同一条缝（静态 `conv_wet: 0`）。
                if state.is_active() || chain.is_forced_convolution() {
                    Some(state)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        // 乒乓延迟：建级门是钳制后 `mix != 0`（与 `#293` 同一条缝：静态
        // `delay_mix: 0` 时不建器件，强制位为真时保留实例供块边界拉起）。
        // 门用钳制值（非有限 ⇒ 0 ⇒ 不建），不用原始值：`NaN != 0.0` 为真，
        // 拿原始值当门会把一台恒 0 的器件建出来。
        let mut delay = Vec::new();
        let mut delay_params = Vec::new();
        let delay_source: Vec<DelayParams> = if chain.delay.is_empty() && chain.is_forced_delay() {
            vec![DelayParams::default()]
        } else {
            chain.delay.clone()
        };
        for params in delay_source {
            let mut state = Delay::new();
            state.configure(sample_rate_f32);
            if DelayField::Mix.sanitise(params.mix) != 0.0 || chain.is_forced_delay() {
                delay.push(state);
                delay_params.push(params);
            }
        }
        let modulation = chain
            .modulation
            .iter()
            .filter_map(|&params| {
                if !params.is_active() {
                    return None;
                }
                let mut state = Modulation::new(sample_rate_f32);
                state.set_params(params);
                Some(state)
            })
            .collect::<Vec<_>>();
        let mut limiter = Vec::new();
        let mut limiter_params = Vec::new();
        let limiter_source: Vec<LimiterParams> =
            if chain.limiter.is_empty() && chain.is_forced_limiter() {
                vec![LimiterParams::default()]
            } else {
                chain.limiter.clone()
            };
        for params in limiter_source {
            limiter.push(InsertLimiter::with_config(params.config(sample_rate_f32)));
            limiter_params.push(params);
        }
        // 采样延迟：建级门是**非恒等**（零延迟且不反转 ⇒ 直通，不建器件）。
        // 强制位为真时保留实例供块边界拉起（与瞬态/噪声同理）：延迟线容量在
        // 构造期按满上限配好，迟建会让拉起前的块少算延迟。
        // 容量 = 满上限（离线侧不省缓冲：块与块之间没有武装期重建，`configure`
        // 一次建满 `MAX + 1` 帧；`process` 按参数钳制到 `容量 − 1`）。
        let mut clipper = Vec::new();
        let mut clipper_params = Vec::new();
        let clipper_source: Vec<ClipperParams> =
            if chain.clipper.is_empty() && chain.is_forced_clipper() {
                vec![ClipperParams::default()]
            } else {
                chain.clipper.clone()
            };
        for params in clipper_source {
            let mut state = Clipper::new();
            state.configure(sample_rate_f32);
            state.set_params(params);
            if state.is_active() || chain.is_forced_clipper() {
                clipper.push(state);
                clipper_params.push(params);
            }
        }
        let mut sample_delay = Vec::new();
        let mut sample_delay_params = Vec::new();
        let sample_delay_source: Vec<SampleDelayParams> =
            if chain.sample_delay.is_empty() && chain.is_forced_sample_delay() {
                vec![SampleDelayParams::default()]
            } else {
                chain.sample_delay.clone()
            };
        for params in sample_delay_source {
            if params.is_identity() && !chain.is_forced_sample_delay() {
                continue;
            }
            let mut state = SampleDelay::new();
            state.configure(sample_rate_f32);
            state.set_params(params);
            sample_delay.push(state);
            sample_delay_params.push(params);
        }
        // 瞬态塑形：建级门是**非恒等**（两量皆 0 是逐位恒等 ⇒ 整级跳过、
        // 状态不推进，与恒等同解）；强制位为真时保留实例供块边界拉起，
        // 且包络状态从第一块起推进（迟建会让拉起后的塑形量不对）。
        let mut transient = Vec::new();
        let mut transient_params = Vec::new();
        let transient_source: Vec<TransientParams> =
            if chain.transient.is_empty() && chain.is_forced_transient() {
                vec![TransientParams::default()]
            } else {
                chain.transient.clone()
            };
        for params in transient_source {
            if params.is_identity() && !chain.is_forced_transient() {
                continue;
            }
            transient.push(TransientShaper::new());
            transient_params.push(params);
        }
        // 比特碾碎：缺省参数不是逐位恒等（16 bit 量化真实改低位）⇒
        // 没有恒等门，投影为 `Some` 即建（与限制器同款）。
        let mut crusher = Vec::new();
        let mut crusher_params = Vec::new();
        let crusher_source: Vec<CrushParams> =
            if chain.crusher.is_empty() && chain.is_forced_crusher() {
                vec![CrushParams::default()]
            } else {
                chain.crusher.clone()
            };
        for params in crusher_source {
            crusher.push(BitCrusher::new());
            crusher_params.push(params);
        }
        // 噪声源：建级门是**非恒等**（底噪关且爆裂声关是逐位恒等 ⇒ 整级
        // 跳过、随机流不推进，与恒等同解）；强制位为真时保留实例供块边界
        // 拉起，且随机流从第一块起按种子推进（迟建会让拉起后的排布与
        // 从头建器件的渲染不一致）。实例按投影种子构造。
        let mut noise = Vec::new();
        let mut noise_params = Vec::new();
        let noise_source: Vec<NoiseParams> = if chain.noise.is_empty() && chain.is_forced_noise() {
            vec![NoiseParams::default()]
        } else {
            chain.noise.clone()
        };
        for params in noise_source {
            if params.is_identity() && !chain.is_forced_noise() {
                continue;
            }
            noise.push(NoiseSource::new(params));
            noise_params.push(params);
        }
        Self {
            strip,
            saturation,
            reverb,
            convolution,
            delay,
            delay_params,
            sample_delay,
            sample_delay_params,
            modulation,
            limiter,
            limiter_params,
            clipper,
            clipper_params,
            transient,
            transient_params,
            crusher,
            crusher_params,
            noise,
            noise_params,
            sample_rate: sample_rate_f32,
            left: vec![0.0; block_size],
            right: vec![0.0; block_size],
            key_left: vec![0.0; block_size],
            key_right: vec![0.0; block_size],
            tape_upsampled: vec![0.0; 2 * block_size],
            tape_scratch: vec![0.0; OS_TAPS - 1 + 2 * block_size],
        }
    }

    /// 复位全部器件的时间状态（下一次 `execute` 与"刚编译"逐位等价）。
    pub(crate) fn reset(&mut self) {
        for strip in &mut self.strip {
            strip.reset();
        }
        for saturation in &mut self.saturation {
            saturation.reset();
        }
        for reverb in &mut self.reverb {
            reverb.reset();
        }
        for convolution in &mut self.convolution {
            convolution.reset();
        }
        for delay in &mut self.delay {
            delay.reset();
        }
        for sample_delay in &mut self.sample_delay {
            sample_delay.reset();
        }
        for modulation in &mut self.modulation {
            modulation.reset();
        }
        for limiter in &mut self.limiter {
            limiter.reset();
        }
        for clipper in &mut self.clipper {
            clipper.reset();
        }
        for transient in &mut self.transient {
            transient.reset();
        }
        for crusher in &mut self.crusher {
            crusher.reset();
        }
        for noise in &mut self.noise {
            noise.reset();
        }
    }

    /// 把一个新的**原生绝对值**交给某个插入器件的字段并**重算系数**
    /// （`#266` 开 `output_gain_db` / `#267` 扩到通道条整组 / `#293` 扩到 Freeverb
    /// 与卷积的标量字段 / `#304` 扩到压缩 8 字段；`ChannelStrip::set_params` /
    /// `Reverb::set_params` / `ConvolutionReverb::set_params` 是各自**唯一**入口）。
    ///
    /// 调用纪律（器件自己不做平滑，模块头 §4 的器件纪律）：
    ///
    /// - **只在块边界**调用（自动化块的 128 帧起点）—— 改的是**参数**，⛔ 不是逐样本
    ///   乘一个增益；
    /// - 三个 `set_params` 都**不清状态**（EQ 双二阶 / 滤波器 / 梳状线 / 卷积尾 /
    ///   **压缩器弹道**保留），因此块与块之间没有复位爆音；混响/卷积的 `set_params`
    ///   的预延迟长度变化会清对应延迟线（器件文档 §6 / §2.2，本单不另做平滑）；
    /// - 写哪个字段由 [`DeviceParamField`] 决定（对应器件为 `None` 时什么都没发生 ——
    ///   恒等泳道根本不会走到这里）。
    pub(crate) fn apply_device_params(&mut self, field: DeviceParamField, value: f32) {
        match field {
            DeviceParamField::Strip(field) => {
                // T-FIX-2006378：自动化仍只落实例 0（首台设备；`strip_source_index` 同口径）。
                if let Some(strip) = self.strip.first_mut() {
                    let mut params = strip.params();
                    field.store(&mut params, value);
                    strip.set_params(params);
                }
            }
            DeviceParamField::Tape(field) => {
                if let Some(saturation) = self.saturation.first_mut() {
                    let mut params = saturation.params();
                    field.store(&mut params, value);
                    saturation.set_params(params);
                }
            }
            DeviceParamField::Reverb(field) => {
                if let Some(reverb) = self.reverb.first_mut() {
                    let mut params = reverb.params();
                    field.store(&mut params, value);
                    reverb.set_params(params);
                }
            }
            DeviceParamField::Convolution(field) => {
                if let Some(convolution) = self.convolution.first_mut() {
                    let mut params = convolution.params();
                    field.store(&mut params, value);
                    convolution.set_params(params);
                }
            }
            // 限制器：五个字段先落进参数结构，再整体 `configure`。
            // `configure` 不清状态（增益不会被块边界拉回 1.0），因此没有复位爆音。
            // ⚠ 前瞻若在块边界被改，真实延迟变了而上报值没变 —— 见 `LimiterField` 的文档。
            DeviceParamField::Limiter(field) => {
                if let (Some(params), Some(limiter)) =
                    (self.limiter_params.first_mut(), self.limiter.first_mut())
                {
                    field.store(params, value);
                    let config = params.config(self.sample_rate);
                    limiter.configure(config);
                }
            }
            // 削波器：五字段落进参数结构，再 `set_params`（不清状态）。
            DeviceParamField::Clipper(field) => {
                if let (Some(params), Some(clipper)) =
                    (self.clipper_params.first_mut(), self.clipper.first_mut())
                {
                    field.store(params, value);
                    clipper.set_params(*params);
                }
            }
            // 瞬态塑形 / 比特碾碎：器件不持有参数（按块读运行态这一份），
            // 块边界只改参数结构，`process` 下一块自然读到（与延迟同款）。
            DeviceParamField::Transient(field) => {
                if let Some(params) = self.transient_params.first_mut() {
                    field.store(params, value);
                }
            }
            DeviceParamField::Crusher(field) => {
                if let Some(params) = self.crusher_params.first_mut() {
                    field.store(params, value);
                }
            }
            // 噪声源：与瞬态/碾碎同款（器件按块读运行态这一份）；种子
            // 字段的变化由器件在下一块块头重播种（`process_in_place`
            // 的种子口径），不在这里动状态。
            DeviceParamField::Noise(field) => {
                if let Some(params) = self.noise_params.first_mut() {
                    field.store(params, value);
                }
            }
            // 采样延迟：与瞬态/碾碎/噪声同款（器件按块读运行态这一份）。
            // `SampleDelay::process` 每块按参数读延迟线（容量构造期已按
            // 满上限配好），块边界改参数不需要重建器件。
            DeviceParamField::SampleDelay(field) => {
                if let Some(params) = self.sample_delay_params.first_mut() {
                    field.store(params, value);
                }
            }
            DeviceParamField::Modulation(kind, field) => {
                if let Some(device) = self.modulation.first_mut() {
                    let mut params = device.params();
                    if params.kind == kind {
                        field.store(&mut params, value);
                        device.set_params(params);
                    }
                }
            }
            // 延迟的 5 个器件字段直接写进运行参数（`Delay::process` 每块读它）；
            // 同步四字段是**投影期输入**，块边界没有 `bpm` 可重算 ⇒ 这里不改
            // `time_s`（同步泳道仍报 applied、仍强制建器件，见 ADR-0061）。
            DeviceParamField::Delay(field) => {
                if let Some(params) = self.delay_params.first_mut() {
                    match field {
                        DelayField::TimeS => params.time_s = value,
                        DelayField::Feedback => params.feedback = value,
                        DelayField::Mix => params.mix = value,
                        DelayField::Damp => params.damp = value,
                        DelayField::PingPong => params.ping_pong = value != 0.0,
                        DelayField::SyncEnabled
                        | DelayField::SyncNum
                        | DelayField::SyncDen
                        | DelayField::SyncDotted => {}
                    }
                }
            }
        }
    }

    /// 原地处理一个**立体声交错**块（`buffer.len() == frames * 2`）。
    ///
    /// 顺序：采样延迟 → 噪声源 → 通道条 → 瞬态塑形 → 磁带饱和 → 比特碾碎
    /// → 削波 → Freeverb → 卷积混响 → 乒乓延迟 → 限制器（模块头 §5/§6）。
    /// 各级在参数为 0 时
    /// 整级跳过（状态不推进），与器件自己的 `is_active` 守卫同口径。
    ///
    /// ⚠ 延迟的 `mix = 0` 必须**整级跳过**、不能靠"乘零"混过去：`x + 0·w` 在
    /// `x = -0.0` 时符号翻转（`-0.0 + 0.0 = +0.0`）。门用钳制后 `mix`（非有限 ⇒ 0）。
    pub(crate) fn process(&mut self, buffer: &mut [f32]) {
        let frames = buffer.len() / 2;
        if frames == 0 {
            return;
        }
        let Self {
            strip,
            saturation,
            reverb,
            convolution,
            delay,
            delay_params,
            sample_delay,
            sample_delay_params,
            modulation,
            limiter,
            clipper,
            transient,
            transient_params,
            crusher,
            crusher_params,
            noise,
            noise_params,
            sample_rate,
            left,
            right,
            tape_upsampled,
            tape_scratch,
            ..
        } = self;
        for frame in 0..frames {
            left[frame] = buffer[2 * frame];
            right[frame] = buffer[2 * frame + 1];
        }
        // ⓪ 采样延迟是链的**最前**一级（通道条之前）：纯时间平移，放在任何
        // 音色处理之前才与"对齐波峰波谷"的语义相符。
        for (sample_delay, params) in sample_delay.iter_mut().zip(sample_delay_params.iter()) {
            sample_delay.process(*params, &mut left[..frames], &mut right[..frames]);
        }
        // 噪声源在采样延迟之后、通道条之前（模块头 §6）：链头加性源，
        // 底噪与爆裂声与节目一起被后续全部级处理。
        for (noise, params) in noise.iter_mut().zip(noise_params.iter()) {
            noise.process_in_place(
                &mut left[..frames],
                &mut right[..frames],
                *params,
                *sample_rate,
            );
        }
        for strip in strip {
            strip.process_stereo(&mut left[..frames], &mut right[..frames]);
        }
        // 调制效果（合唱/镶边/颤音）在通道条之后、瞬态塑形/磁带之前。
        for modulation in modulation.iter_mut() {
            modulation.process_stereo(&mut left[..frames], &mut right[..frames]);
        }
        // 瞬态塑形在通道条之后、磁带之前（模块头 §5）：包络跟随器看磁带
        // 柔化前的信号。
        for (transient, params) in transient.iter_mut().zip(transient_params.iter()) {
            transient.process_in_place(
                &mut left[..frames],
                &mut right[..frames],
                *params,
                *sample_rate,
            );
        }
        for saturation in saturation {
            saturation.process(
                &mut left[..frames],
                &mut right[..frames],
                &mut tape_upsampled[..2 * frames],
                &mut tape_scratch[..OS_TAPS - 1 + 2 * frames],
            );
        }
        // 比特碾碎在磁带之后、削波器之前（模块头 §5）：介质退化级，
        // 削波与限制器仍在其后兜底峰值。
        for (crusher, params) in crusher.iter_mut().zip(crusher_params.iter()) {
            crusher.process_in_place(
                &mut left[..frames],
                &mut right[..frames],
                *params,
                *sample_rate,
            );
        }
        // 削波器在磁带之后、限制器之前（C-1 母带链序）：先削 crest，限制器兜底。
        for clipper in clipper {
            clipper.process(&mut left[..frames], &mut right[..frames]);
        }
        for reverb in reverb {
            reverb.process(&mut left[..frames], &mut right[..frames]);
        }
        for convolution in convolution {
            for frame in 0..frames {
                buffer[2 * frame] = left[frame];
                buffer[2 * frame + 1] = right[frame];
            }
            convolution.process(&mut buffer[..2 * frames]);
            for frame in 0..frames {
                left[frame] = buffer[2 * frame];
                right[frame] = buffer[2 * frame + 1];
            }
        }
        for (delay, params) in delay.iter_mut().zip(delay_params.iter()) {
            if DelayField::Mix.sanitise(params.mix) != 0.0 {
                delay.process(*params, &mut left[..frames], &mut right[..frames]);
            }
        }
        // 限制器是链上**最后**一级：它要看到全部前级处理之后的峰值。
        // 它永远执行（没有 `mix` 概念），因此不走"按参数门控"的那条路。
        for limiter in limiter {
            limiter.process_stereo(&mut left[..frames], &mut right[..frames]);
        }
        for frame in 0..frames {
            buffer[2 * frame] = left[frame];
            buffer[2 * frame + 1] = right[frame];
        }
    }

    /// 原地处理一个**立体声交错**块（键模式）：与 [`Self::process`] 同形，
    /// 唯通道条的动态级检波器输入取自 `key`（与节目块同帧对齐的交错键信号）。
    /// 混响与卷积一律读节目；键不进混音。条不存在时与 [`Self::process`] 一位不动。
    ///
    /// `key_gain` 是这条侧链边的**键增益**（线性，来自边的 `gain_db`；`1.0` = 不缩放）。
    /// 乘在去交错这一步，因此既不额外分配、也不改`key`本身的样本：同一个抽头缓冲
    /// 可以按各自的增益喂多个目的。
    ///
    /// 调用方契约：`key.len() == buffer.len()`（`render_node` 传抽头缓冲的同宽切片）；
    /// 块帧数恒 `<= block_size` ⇒ 键去交错缓冲不越界。
    pub(crate) fn process_with_key(&mut self, buffer: &mut [f32], key: &[f32], key_gain: f32) {
        let frames = buffer.len() / 2;
        if frames == 0 {
            return;
        }
        let Self {
            strip,
            saturation,
            reverb,
            convolution,
            delay,
            delay_params,
            sample_delay,
            sample_delay_params,
            left,
            right,
            modulation,
            limiter,
            clipper,
            transient,
            transient_params,
            crusher,
            crusher_params,
            noise,
            noise_params,
            sample_rate,
            key_left,
            key_right,
            tape_upsampled,
            tape_scratch,
            ..
        } = self;
        for frame in 0..frames {
            left[frame] = buffer[2 * frame];
            right[frame] = buffer[2 * frame + 1];
            key_left[frame] = key[2 * frame] * key_gain;
            key_right[frame] = key[2 * frame + 1] * key_gain;
        }
        // ⓪ 采样延迟是链的**最前**一级（与 `process` 同一位；键信号不延时）。
        for (sample_delay, params) in sample_delay.iter_mut().zip(sample_delay_params.iter()) {
            sample_delay.process(*params, &mut left[..frames], &mut right[..frames]);
        }
        // 噪声源与 `process` 同位（键只喂通道条检波器，噪声不读键）。
        for (noise, params) in noise.iter_mut().zip(noise_params.iter()) {
            noise.process_in_place(
                &mut left[..frames],
                &mut right[..frames],
                *params,
                *sample_rate,
            );
        }
        for strip in strip {
            strip.process_stereo_with_key(
                &mut left[..frames],
                &mut right[..frames],
                &key_left[..frames],
                &key_right[..frames],
            );
        }
        for modulation in modulation.iter_mut() {
            modulation.process_stereo(&mut left[..frames], &mut right[..frames]);
        }
        // 瞬态塑形与比特碾碎读节目、不读键（键只喂通道条检波器），
        // 位置与 `process` 同序（模块头 §5）。
        for (transient, params) in transient.iter_mut().zip(transient_params.iter()) {
            transient.process_in_place(
                &mut left[..frames],
                &mut right[..frames],
                *params,
                *sample_rate,
            );
        }
        for saturation in saturation {
            saturation.process(
                &mut left[..frames],
                &mut right[..frames],
                &mut tape_upsampled[..2 * frames],
                &mut tape_scratch[..OS_TAPS - 1 + 2 * frames],
            );
        }
        for (crusher, params) in crusher.iter_mut().zip(crusher_params.iter()) {
            crusher.process_in_place(
                &mut left[..frames],
                &mut right[..frames],
                *params,
                *sample_rate,
            );
        }
        // 削波器在磁带之后、限制器之前（C-1 母带链序，与 `process` 同一位）。
        for clipper in clipper {
            clipper.process(&mut left[..frames], &mut right[..frames]);
        }
        for reverb in reverb {
            reverb.process(&mut left[..frames], &mut right[..frames]);
        }
        for convolution in convolution {
            for frame in 0..frames {
                buffer[2 * frame] = left[frame];
                buffer[2 * frame + 1] = right[frame];
            }
            convolution.process(&mut buffer[..2 * frames]);
            for frame in 0..frames {
                left[frame] = buffer[2 * frame];
                right[frame] = buffer[2 * frame + 1];
            }
        }
        for (delay, params) in delay.iter_mut().zip(delay_params.iter()) {
            if DelayField::Mix.sanitise(params.mix) != 0.0 {
                delay.process(*params, &mut left[..frames], &mut right[..frames]);
            }
        }
        // 键模式同样落在限制器上（它读节目、不读键 —— 键只喂检波器）。
        for limiter in limiter {
            limiter.process_stereo(&mut left[..frames], &mut right[..frames]);
        }
        for frame in 0..frames {
            buffer[2 * frame] = left[frame];
            buffer[2 * frame + 1] = right[frame];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_dsp::channel_strip::{MAX_CUTOFF_HZ, MAX_GAIN_DB, MIN_CUTOFF_HZ, MIN_GAIN_DB};
    use yeban_dsp::compressor::{
        MAX_KNEE_DB, MAX_MAKEUP_DB, MAX_RATIO, MAX_THRESHOLD_DB, MIN_LEVEL_DB, MIN_TIME_S,
    };
    use yeban_model::ParameterValue;

    fn device(params: &[(&str, f32)]) -> DeviceDefinition {
        DeviceDefinition {
            id: EntityId::default(),
            name: "strip".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: params
                .iter()
                .map(|(name, value)| ParameterValue {
                    name: (*name).to_owned(),
                    value: *value,
                    unit: None,
                })
                .collect(),
            latency_samples: 0,
            plugin: None,
        }
    }

    /// 每个字段一个"非默认"的样本值：`strip_of` 必须认出它（⛔ 不能落进
    /// `params != DEFAULT` 的兜底缝，否则测的就不是投影）。
    fn sample(field: StripField) -> f32 {
        match field {
            StripField::InputGainDb | StripField::OutputGainDb => 3.0,
            StripField::EqEnabled | StripField::FilterEnabled | StripField::CompressorEnabled => {
                1.0
            }
            StripField::EqLowGain => 3.0,
            StripField::EqLowFreq => 800.0,
            StripField::EqMidGain => -3.0,
            StripField::EqMidFreq => 2_000.0,
            StripField::EqMidQ => 1.5,
            StripField::EqMid2Gain => -3.0,
            StripField::EqMid2Freq => 2_000.0,
            StripField::EqMid2Q => 1.5,
            StripField::EqHighGain => -3.0,
            StripField::EqHighFreq => 6_000.0,
            StripField::CutoffHz => 5_000.0,
            StripField::Resonance | StripField::Drive => 0.5,
            StripField::ThresholdDb => -20.0,
            StripField::Ratio => 4.0,
            StripField::KneeDb => 6.0,
            StripField::DetectorS => 0.005,
            StripField::AttackS => 0.010,
            StripField::ReleaseS => 0.100,
            StripField::MakeupDb => 3.0,
            StripField::HpfHz => 120.0,
            StripField::DynEqFreq => 320.0,
            StripField::DynEqThresholdDb => -28.0,
            StripField::DynEqMaxCutDb => 4.0,
            StripField::DynEqQ => 2.8,
            StripField::DynEqRatio => 8.0,
            StripField::Width => 1.4,
            StripField::MonoBelowHz => 120.0,
            StripField::MsMidGainDb => 3.0,
            StripField::MsMidFreqHz => 3_000.0,
        }
    }

    /// 每个**设备参数落点**一个“非默认”的样本值：静态投影必须认出它，且落在
    /// 器件合法域内（这样“投影读数”与“钳制镜像”可以直接按位比）。
    fn sample_device(field: DeviceParamField) -> f32 {
        match field {
            DeviceParamField::Strip(field) => sample(field),
            DeviceParamField::Tape(TapeField::Drive | TapeField::Mix) => 0.8,
            DeviceParamField::Tape(TapeField::TrimDb) => -6.0,
            DeviceParamField::Tape(TapeField::HfHz) => 8_000.0,
            DeviceParamField::Tape(TapeField::Asym) => 0.3,
            DeviceParamField::Tape(TapeField::WowRateHz) => 1.25,
            DeviceParamField::Tape(TapeField::WowDepthMs) => 3.0,
            DeviceParamField::Tape(TapeField::FlutterRateHz) => 9.0,
            DeviceParamField::Tape(TapeField::FlutterDepthMs) => 0.8,
            DeviceParamField::Tape(TapeField::Seed) => 2026.0,
            DeviceParamField::Reverb(ReverbField::Size | ReverbField::Damp | ReverbField::Wet) => {
                0.72
            }
            DeviceParamField::Reverb(ReverbField::Predelay) => 0.05,
            DeviceParamField::Reverb(ReverbField::Kind) => 2.0,
            DeviceParamField::Reverb(ReverbField::Decay) => 1.6,
            DeviceParamField::Convolution(ConvolutionField::PreDelay) => 0.05,
            DeviceParamField::Convolution(ConvolutionField::Dry | ConvolutionField::Wet) => 0.72,
            DeviceParamField::Convolution(ConvolutionField::IrGainDb) => -7.5,
            DeviceParamField::Delay(DelayField::TimeS) => 0.5,
            DeviceParamField::Delay(DelayField::Feedback) => 0.4,
            DeviceParamField::Delay(DelayField::Mix) => 0.5,
            DeviceParamField::Delay(DelayField::Damp) => 0.3,
            DeviceParamField::Delay(DelayField::PingPong | DelayField::SyncEnabled) => 1.0,
            DeviceParamField::Delay(DelayField::SyncDotted) => 0.0,
            DeviceParamField::Delay(DelayField::SyncNum) => 4.0,
            DeviceParamField::Delay(DelayField::SyncDen) => 4.0,
            DeviceParamField::Limiter(LimiterField::ThresholdDb) => -6.0,
            DeviceParamField::Limiter(LimiterField::CeilingDb) => -1.5,
            DeviceParamField::Limiter(LimiterField::ReleaseMs) => 250.0,
            DeviceParamField::Limiter(LimiterField::Lookahead) => 96.0,
            DeviceParamField::Limiter(LimiterField::TruePeak) => 0.0,
            DeviceParamField::Clipper(ClipperField::DriveDb) => 12.0,
            DeviceParamField::Clipper(ClipperField::CeilingDb) => -2.0,
            DeviceParamField::Clipper(ClipperField::KneeDb) => 4.0,
            DeviceParamField::Clipper(ClipperField::Mix) => 0.8,
            DeviceParamField::Clipper(ClipperField::Oversample) => 8.0,
            DeviceParamField::Transient(TransientField::Attack) => 0.45,
            DeviceParamField::Transient(TransientField::Sustain) => -0.3,
            DeviceParamField::Crusher(CrusherField::Bits) => 10.0,
            DeviceParamField::Crusher(CrusherField::Down) => 4.0,
            DeviceParamField::Crusher(CrusherField::Aa) => 0.6,
            DeviceParamField::Noise(NoiseField::Level) => 0.035,
            DeviceParamField::Noise(NoiseField::Color) => 0.85,
            DeviceParamField::Noise(NoiseField::CrackleDensity) => 5.0,
            DeviceParamField::Noise(NoiseField::CrackleLevel) => 0.4,
            DeviceParamField::Noise(NoiseField::Seed) => 2026.0,
            DeviceParamField::SampleDelay(SampleDelayField::Samples) => 240.0,
            DeviceParamField::SampleDelay(SampleDelayField::Invert) => 1.0,
            // 三族调制默认都在合法域里，0.5 对每个字段都成立（含反馈的 ±0.9）。
            DeviceParamField::Modulation(_, _) => 0.5,
        }
    }

    /// ⭐ `#267`/`#293` 判据：`APPLIED_DEVICE_PARAM_NAMES` 的**每一个拼写**都投影到
    /// 它自己那个字段，且恒等判定用的钳制值与**真实器件**读数是同一个。
    ///
    /// 这条就是"名单 ↔ 投影 ↔ 器件"三者的镜像判据：只改名单（不加字段表分支）⇒
    /// `from_name` 返回 `None` ⇒ 红；只改投影（不扩字段表）⇒ 投影值读不出来 ⇒ 红；
    /// 钳制镜像与器件漂移 ⇒ 红（混响/卷积走的是 `new → set_params → params` 的真实实例）。
    #[test]
    fn every_applied_name_projects_to_its_own_field() {
        for &name in crate::automation::APPLIED_DEVICE_PARAM_NAMES {
            let field = DeviceParamField::from_name(name)
                .unwrap_or_else(|| panic!("名单里的 {name} 必须是设备参数字段"));
            let value = sample_device(field);
            match field {
                DeviceParamField::Strip(strip) => {
                    let projected = strip_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 strip_of 认出来"))
                        .sanitised();
                    assert_eq!(
                        strip.read(&projected).to_bits(),
                        strip.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Tape(tape) => {
                    let projected = tape_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 tape_of 认出来"));
                    let mut device = TapeSaturation::new();
                    device.configure(48_000.0);
                    device.set_params(projected);
                    assert_eq!(
                        tape.read(&device.params()).to_bits(),
                        tape.sanitise(value).to_bits(),
                        "{name} 的器件读数与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Reverb(reverb) => {
                    let projected = reverb_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 reverb_of 认出来"));
                    let mut device = Reverb::new();
                    device.set_sample_rate(48_000.0);
                    device.set_params(projected);
                    assert_eq!(
                        reverb.read(&device.params()).to_bits(),
                        reverb.sanitise(value).to_bits(),
                        "{name} 的器件读数与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Convolution(convolution_field) => {
                    let (projected, _, _, _) = convolution_projection(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 convolution_of 认出来"));
                    let mut device = ConvolutionReverb::new();
                    device.set_sample_rate(48_000.0);
                    device.set_params(projected);
                    assert_eq!(
                        convolution_field.read(&device.params()).to_bits(),
                        convolution_field.sanitise(value).to_bits(),
                        "{name} 的器件读数与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Limiter(limiter_field) => {
                    let projected = limiter_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 limiter_of 认出来"))
                        .sanitised();
                    // 器件侧再走一次 own 换算：`config` 是唯一一份 dB→线性，
                    // 判据比的是"投影读数"与"恒等判定读数"，两者都来自同一份 `sanitised`。
                    let limiter = InsertLimiter::with_config(projected.config(48_000.0));
                    assert_eq!(
                        limiter_field.read(&projected.sanitised()).to_bits(),
                        limiter_field.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                    assert_eq!(
                        limiter.latency_samples(),
                        projected.latency_frames() as usize
                    );
                }
                DeviceParamField::Delay(delay_field) => {
                    let projected = delay_projection(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 delay_projection 认出来"));
                    assert_eq!(
                        delay_field.read(&projected).to_bits(),
                        delay_field.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Clipper(clipper_field) => {
                    let projected = clipper_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 clipper_of 认出来"));
                    let mut device = Clipper::new();
                    device.configure(48_000.0);
                    device.set_params(projected);
                    assert_eq!(
                        clipper_field.read(&device.params()).to_bits(),
                        clipper_field.sanitise(value).to_bits(),
                        "{name} 的器件读数与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Transient(transient_field) => {
                    // 器件不持有参数（按块传入）：判据比"投影读数"与
                    // "恒等判定读数"，两者都来自同一份 `sanitised`（与延迟同款）。
                    let projected = transient_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 transient_of 认出来"));
                    assert_eq!(
                        transient_field.read(&projected.sanitised()).to_bits(),
                        transient_field.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Crusher(crusher_field) => {
                    let projected = crusher_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 crusher_of 认出来"));
                    assert_eq!(
                        crusher_field.read(&projected.sanitised()).to_bits(),
                        crusher_field.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Noise(noise_field) => {
                    let projected = noise_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 noise_of 认出来"));
                    assert_eq!(
                        noise_field.read(&projected.sanitised()).to_bits(),
                        noise_field.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::SampleDelay(sample_delay_field) => {
                    // 器件按块读运行态这一份（与瞬态/碾碎/噪声同款）：判据比
                    // "投影读数"与"恒等判定读数"，两者都来自同一份 `sanitise`。
                    // `SampleDelayParams` 没有 `sanitised()`，直接读投影参数。
                    let projected = sample_delay_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 sample_delay_of 认出来"));
                    assert_eq!(
                        sample_delay_field.read(&projected).to_bits(),
                        sample_delay_field.sanitise(value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
                DeviceParamField::Modulation(modulation_kind, modulation_field) => {
                    // 调制与延迟同款：投影只搬家，族判定用 `kind` 的同一份 `sanitise`。
                    let projected = yeban_mix::modulation_of(&device(&[(name, value)]))
                        .unwrap_or_else(|| panic!("{name}={value} 必须被 modulation_of 认出来"));
                    assert_eq!(projected.kind, modulation_kind);
                    assert_eq!(
                        modulation_field.read(&projected).to_bits(),
                        modulation_field.sanitise(modulation_kind, value).to_bits(),
                        "{name} 的投影值与恒等判定值必须同一个"
                    );
                }
            }
        }
    }

    /// 别名与规范名指向**同一个**落点（⛔ 不允许一个别名被投影认、被自动化拒）。
    #[test]
    fn aliases_resolve_to_the_same_field() {
        for field in StripField::ALL {
            assert_eq!(StripField::from_name(field.canonical_name()), Some(*field));
        }
        for field in TapeField::ALL {
            assert_eq!(TapeField::from_name(field.canonical_name()), Some(*field));
        }
        for field in ReverbField::ALL {
            assert_eq!(ReverbField::from_name(field.canonical_name()), Some(*field));
        }
        for field in ConvolutionField::ALL {
            assert_eq!(
                ConvolutionField::from_name(field.canonical_name()),
                Some(*field)
            );
        }
        for field in DelayField::ALL {
            assert_eq!(DelayField::from_name(field.canonical_name()), Some(*field));
        }
        for field in TransientField::ALL {
            assert_eq!(
                TransientField::from_name(field.canonical_name()),
                Some(*field)
            );
        }
        for field in CrusherField::ALL {
            assert_eq!(
                CrusherField::from_name(field.canonical_name()),
                Some(*field)
            );
        }
        for field in NoiseField::ALL {
            assert_eq!(NoiseField::from_name(field.canonical_name()), Some(*field));
        }
        for (alias, field) in [
            ("input_gain", StripField::InputGainDb),
            ("trim_db", StripField::InputGainDb),
            ("output_gain", StripField::OutputGainDb),
            ("fader_db", StripField::OutputGainDb),
            ("low_gain", StripField::EqLowGain),
            ("low_freq", StripField::EqLowFreq),
            ("mid_gain", StripField::EqMidGain),
            ("mid_freq", StripField::EqMidFreq),
            ("mid_q", StripField::EqMidQ),
            ("high_gain", StripField::EqHighGain),
            ("high_freq", StripField::EqHighFreq),
            ("filter_resonance", StripField::Resonance),
            ("filter_drive", StripField::Drive),
            // ⭐ `#304`：压缩 6 个别名（每个都指向与规范名同一个落点）。
            ("threshold", StripField::ThresholdDb),
            ("knee", StripField::KneeDb),
            ("detector", StripField::DetectorS),
            ("attack", StripField::AttackS),
            ("release", StripField::ReleaseS),
            ("makeup", StripField::MakeupDb),
        ] {
            assert_eq!(StripField::from_name(alias), Some(field), "{alias}");
            assert_eq!(
                StripField::from_name(&alias.to_ascii_uppercase()),
                Some(field),
                "大小写不敏感：{alias}"
            );
        }
        for (alias, field) in [
            ("saturation_drive", TapeField::Drive),
            ("saturation_mix", TapeField::Mix),
            ("saturation_trim_db", TapeField::TrimDb),
            ("saturation_hf_hz", TapeField::HfHz),
        ] {
            assert_eq!(
                DeviceParamField::from_name(alias),
                Some(DeviceParamField::Tape(field)),
                "{alias}"
            );
        }
        for (alias, field) in [
            ("reverb_wet_mix", ReverbField::Wet),
            ("reverb_predelay", ReverbField::Predelay),
        ] {
            assert_eq!(
                DeviceParamField::from_name(alias),
                Some(DeviceParamField::Reverb(field)),
                "{alias}"
            );
        }
        for (alias, field) in [
            ("conv_pre_delay_s", ConvolutionField::PreDelay),
            ("conv_predelay", ConvolutionField::PreDelay),
            ("conv_wet_mix", ConvolutionField::Wet),
            ("conv_ir_gain", ConvolutionField::IrGainDb),
        ] {
            assert_eq!(
                DeviceParamField::from_name(alias),
                Some(DeviceParamField::Convolution(field)),
                "{alias}"
            );
        }
        for (alias, field) in [
            ("delay_time", DelayField::TimeS),
            ("delay_fb", DelayField::Feedback),
            ("delay_wet", DelayField::Mix),
            ("delay_damping", DelayField::Damp),
            ("delay_pingpong", DelayField::PingPong),
            ("delay_sync", DelayField::SyncEnabled),
        ] {
            assert_eq!(
                DeviceParamField::from_name(alias),
                Some(DeviceParamField::Delay(field)),
                "{alias}"
            );
        }
        for (alias, field) in [
            ("sample_delay", SampleDelayField::Samples),
            ("sample_delay_polarity_invert", SampleDelayField::Invert),
        ] {
            assert_eq!(
                DeviceParamField::from_name(alias),
                Some(DeviceParamField::SampleDelay(field)),
                "{alias}"
            );
        }
        for field in SampleDelayField::ALL {
            assert_eq!(
                SampleDelayField::from_name(field.canonical_name()),
                Some(*field)
            );
        }
    }

    /// ⛔ IR 形状 / 未知名字**不是**设备参数落点；混响/卷积标量**不是**
    /// 通道条字段（但它们有各自的落点）。⭐ `#304` 起压缩 14 拼写**是**通道条字段。
    #[test]
    fn non_applied_names_are_not_device_param_fields() {
        for name in [
            "conv_ir_decay_s",
            "conv_ir_decay",
            "conv_ir_seed",
            "conv_ir_stereo",
            "reverb_mix",
            "reverb_width",
            "filter_cutoff_hz",
            "mix",
            "",
        ] {
            assert_eq!(DeviceParamField::from_name(name), None, "{name}");
            assert_eq!(StripField::from_name(name), None, "{name}");
        }
        // ⭐ `#304`：压缩 14 拼写全部有落点（与静态投影同一张表）。
        for name in [
            "compressor_enabled",
            "threshold_db",
            "threshold",
            "ratio",
            "knee_db",
            "knee",
            "detector_s",
            "detector",
            "attack_s",
            "attack",
            "release_s",
            "release",
            "makeup_db",
            "makeup",
        ] {
            assert!(
                DeviceParamField::from_name(name).is_some(),
                "{name} 自 #304 起必须有设备参数落点"
            );
            assert_eq!(
                DeviceParamField::from_name(name),
                StripField::from_name(name).map(DeviceParamField::Strip),
                "{name} 必须解析到通道条字段"
            );
        }
        for name in [
            "reverb_size",
            "reverb_damp",
            "reverb_wet",
            "reverb_predelay",
            "conv_predelay_s",
            "conv_dry",
            "conv_wet",
            "conv_ir_gain_db",
            "tape_drive",
            "tape_mix",
            "tape_trim_db",
            "tape_hf_hz",
        ] {
            assert_eq!(StripField::from_name(name), None, "{name} 不是通道条字段");
            assert!(
                DeviceParamField::from_name(name).is_some(),
                "{name} 必须有设备参数落点"
            );
        }
    }

    /// 钳制是**器件那一份**（⛔ 不复制上下界）：几个不对称的边界。
    #[test]
    fn the_field_clamp_is_the_device_clamp() {
        assert_eq!(StripField::CutoffHz.sanitise(1.0e9), MAX_CUTOFF_HZ);
        assert_eq!(
            StripField::CutoffHz.sanitise(f32::NAN).to_bits(),
            MAX_CUTOFF_HZ.to_bits(),
            "非有限截止频率归**上界**（低通最保守的一侧）"
        );
        assert_eq!(StripField::CutoffHz.sanitise(1.0), MIN_CUTOFF_HZ);
        assert_eq!(StripField::OutputGainDb.sanitise(-1.0e9), MIN_GAIN_DB);
        assert_eq!(StripField::OutputGainDb.sanitise(1.0e9), MAX_GAIN_DB);
        assert_eq!(
            StripField::InputGainDb.sanitise(f32::NAN).to_bits(),
            0.0f32.to_bits(),
            "非有限增益归 0 dB（逐位透明）"
        );
        assert_eq!(StripField::Resonance.sanitise(5.0), 1.0);
        assert_eq!(StripField::Drive.sanitise(-5.0), 0.0);
        assert_eq!(StripField::EqEnabled.sanitise(0.0), 0.0);
        assert_eq!(StripField::EqEnabled.sanitise(0.25), 1.0);
        assert_eq!(StripField::EqEnabled.sanitise(-2.0), 1.0);
        // ⭐ `#304`：压缩字段的钳制走同一次 `ChannelStripParams::sanitised`。
        assert_eq!(StripField::CompressorEnabled.sanitise(0.0), 0.0);
        assert_eq!(StripField::CompressorEnabled.sanitise(0.25), 1.0);
        assert_eq!(StripField::CompressorEnabled.sanitise(-2.0), 1.0);
        assert_eq!(StripField::ThresholdDb.sanitise(-1.0e9), MIN_LEVEL_DB);
        assert_eq!(StripField::ThresholdDb.sanitise(1.0e9), MAX_THRESHOLD_DB);
        assert_eq!(StripField::Ratio.sanitise(0.0), 1.0);
        assert_eq!(StripField::Ratio.sanitise(1.0e9), MAX_RATIO);
        assert_eq!(StripField::KneeDb.sanitise(-1.0), 0.0);
        assert_eq!(StripField::KneeDb.sanitise(1.0e9), MAX_KNEE_DB);
        assert_eq!(
            StripField::DetectorS.sanitise(f32::NAN).to_bits(),
            MIN_TIME_S.to_bits(),
            "非有限时间常数归下界（与器件同一条裁决）"
        );
        assert_eq!(StripField::MakeupDb.sanitise(1.0e9), MAX_MAKEUP_DB);
    }

    /// ⭐ `#293`：混响字段的钳制镜像必须与**真实器件**逐位一致（含非有限值与越界）。
    ///
    /// 这是“⛔ 不是会漂移的第二套钳制”的机械证明：`yeban-dsp` 的 sanitise 是私有的，
    /// 这里只能镜像；对账对象是 `Reverb::new → set_params → params()` 的真读数。
    #[test]
    fn reverb_field_clamp_is_the_device_clamp() {
        for field in ReverbField::ALL {
            for value in [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -1.0,
                0.0,
                0.25,
                0.72,
                1.0,
                2.0,
                f32::MIN,
                f32::MAX,
            ] {
                let mut projected = ReverbParams::default();
                field.store(&mut projected, value);
                let mut device = Reverb::new();
                device.set_sample_rate(48_000.0);
                device.set_params(projected);
                assert_eq!(
                    field.sanitise(value).to_bits(),
                    field.read(&device.params()).to_bits(),
                    "{field:?} {value}"
                );
            }
        }
    }

    /// ⭐ `#293`：卷积标量字段的钳制镜像必须与**真实器件**逐位一致。
    #[test]
    fn convolution_field_clamp_is_the_device_clamp() {
        for field in ConvolutionField::ALL {
            for value in [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -1.0,
                0.0,
                0.05,
                0.25,
                0.75,
                1.0,
                2.0,
                f32::MIN,
                f32::MAX,
            ] {
                let mut projected = ConvolutionReverbParams::default();
                field.store(&mut projected, value);
                let mut device = ConvolutionReverb::new();
                device.set_sample_rate(48_000.0);
                device.set_params(projected);
                assert_eq!(
                    field.sanitise(value).to_bits(),
                    field.read(&device.params()).to_bits(),
                    "{field:?} {value}"
                );
            }
        }
    }

    /// ⭐ `#293` 判据 2（机制层）：静态 `reverb_wet: 0` 的链在**不强制**时**不建**器件；
    /// 一置 `force_reverb`，运行态就真的有一台 Freeverb 可让块边界改它。
    ///
    /// 没有这一位，`attach_device_param_automation` 会成功、MCP 会报 applied，而
    /// `apply_device_params` 找不到 `self.reverb` ⇒ **静默无效**。
    #[test]
    fn forced_reverb_keeps_a_wet_zero_instance_alive() {
        let chain = InsertChain::from_devices(&[device(&[("reverb_wet", 0.0)])], 48_000, 120.0);
        assert!(!chain.reverb().is_empty(), "静态投影认得 `reverb_wet`");
        assert!(!chain.is_empty(), "链本身非空");
        let quiet = InsertRuntime::new(&chain, 48_000, 128);
        assert!(
            quiet.reverb.is_empty(),
            "没有强制位 ⇒ 静态 `wet = 0` 仍整级跳过（既有口径）"
        );

        let forced = chain.with_forced_reverb(true);
        assert!(forced.is_forced_reverb());
        let mut runtime = InsertRuntime::new(&forced, 48_000, 128);
        assert!(
            !runtime.reverb.is_empty(),
            "强制位 ⇒ 运行态必须有器件，否则泳道静默无效"
        );

        // 真的能改：从 0 拉到 1 之后器件是 active 的。
        runtime.apply_device_params(DeviceParamField::Reverb(ReverbField::Wet), 1.0);
        let reverb = runtime.reverb.first().expect("器件");
        assert_eq!(reverb.params().mix.to_bits(), 1.0f32.to_bits());
        assert!(reverb.is_active());
    }

    /// ⭐ `#293` 判据 2（机制层）：卷积同一条缝。
    #[test]
    fn forced_convolution_keeps_a_wet_zero_instance_alive() {
        let chain = InsertChain::from_devices(&[device(&[("conv_wet", 0.0)])], 48_000, 120.0);
        assert!(!chain.convolution().is_empty());
        let quiet = InsertRuntime::new(&chain, 48_000, 128);
        assert!(quiet.convolution.is_empty(), "静态 `wet = 0` 整级跳过");

        let forced = chain.with_forced_convolution(true);
        assert!(forced.is_forced_convolution());
        let mut runtime = InsertRuntime::new(&forced, 48_000, 128);
        assert!(!runtime.convolution.is_empty(), "强制位 ⇒ 运行态必须有器件");
        runtime.apply_device_params(DeviceParamField::Convolution(ConvolutionField::Wet), 1.0);
        let convolution = runtime.convolution.first().expect("器件");
        assert_eq!(convolution.params().wet.to_bits(), 1.0f32.to_bits());
        assert!(convolution.is_active());
    }

    /// 强制实例化 + 没有投影来源 ⇒ 器件拿到的就是 [`forced_identity_strip`]
    /// （静态基值与器件参数**同一份**）。
    #[test]
    fn a_forced_strip_without_a_source_uses_the_identity_params() {
        let chain = InsertChain::empty().with_forced_strip(true);
        assert_eq!(chain.effective_strip(), vec![forced_identity_strip()]);
        let params = forced_identity_strip();
        assert!(!params.eq_enabled && !params.filter_enabled && !params.compressor_enabled);
        assert_eq!(params.input_gain_db.to_bits(), 0.0f32.to_bits());
        assert_eq!(params.output_gain_db.to_bits(), 0.0f32.to_bits());
    }

    /// ⭐ **`#348`：没有开关的五级也必须算进"是否恒等"**。
    ///
    /// 判据：一台**只写了** `hpf_hz` / `deq_*` / `width` / `mono_below_hz` /
    /// `ms_mid_gain_db` 之一的设备，运行态必须真的建出通道条 —— 否则参数投影
    /// 全部正确、MCP 读数也漂亮，唯独**一个样本都不会被处理**。
    ///
    /// 补丁前这五条全部返回 `None`（实测：总线 `hpf_hz = 2000` 与基线逐字节相同、
    /// `deq` 开到 `cut 18 dB / threshold −60` 也一位不动）。
    #[test]
    fn a_strip_with_only_a_switchless_stage_still_builds_a_channel_strip() {
        // 每条都是"只写了某一级"的**完整**写法（只有 `deq_freq` 没有 `deq_cut_db`
        // 的 `deq` 本来就是旁通 —— `max_cut_db <= 0`；那不是缺陷，别拿它当判据）。
        let cases: [(&str, &[(&str, f32)]); 5] = [
            ("hpf", &[("hpf_hz", 2_000.0)]),
            ("deq", &[("deq_freq", 4_800.0), ("deq_cut_db", 6.0)]),
            ("width", &[("strip_width", 0.5)]),
            ("mono-maker", &[("mono_below_hz", 180.0)]),
            (
                "ms-mid",
                &[("ms_mid_gain_db", 0.6), ("ms_mid_freq_hz", 3_000.0)],
            ),
        ];
        for (label, params) in cases {
            let chain = InsertChain::from_devices(&[device(params)], 48_000, 120.0);
            let projected = chain
                .effective_strip()
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("`{label}` 单独出现时必须算「有器件」"));
            let runtime = InsertRuntime::new(&chain, 48_000, 128);
            assert!(
                !runtime.strip.is_empty(),
                "`{label}` 单独出现 ⇒ 运行态必须建出通道条（否则该级静默空转）"
            );
            // 同时确认"其余各级仍在旁通位"：只有被写的那一级是活的。
            assert!(
                !projected.eq_enabled && !projected.filter_enabled && !projected.compressor_enabled
            );
        }
        // 反例 1：什么都没写 ⇒ 不建级（既有口径，⛔ 不为修这条把恒等判据拆掉）。
        let empty = InsertChain::from_devices(&[device(&[])], 48_000, 120.0);
        assert!(empty.effective_strip().is_empty());
        assert!(InsertRuntime::new(&empty, 48_000, 128).strip.is_empty());
        // 反例 2：写了但落在旁通位（`deq` 只给频率、`mono` 给 0）⇒ 仍不建级。
        let inert = InsertChain::from_devices(&[device(&[("deq_freq", 4_800.0)])], 48_000, 120.0);
        assert!(inert.effective_strip().is_empty());
    }

    /// 延迟字段的钳制表（与 `Delay::process` 的入口钳制同一组界）。
    #[test]
    fn delay_field_sanitise_grid() {
        assert_eq!(DelayField::TimeS.sanitise(0.5), 0.5);
        assert_eq!(DelayField::TimeS.sanitise(99.0), 2.0);
        assert_eq!(DelayField::TimeS.sanitise(f32::NAN), 0.001);
        assert_eq!(DelayField::Feedback.sanitise(2.0), 0.95);
        assert_eq!(DelayField::Feedback.sanitise(f32::NAN), 0.0);
        assert_eq!(DelayField::Mix.sanitise(2.0), 1.0);
        assert_eq!(DelayField::Mix.sanitise(f32::NAN), 0.0);
        assert_eq!(DelayField::Damp.sanitise(-1.0), 0.0);
        assert_eq!(DelayField::PingPong.sanitise(0.25), 1.0);
        assert_eq!(DelayField::PingPong.sanitise(0.0), 0.0);
        assert_eq!(DelayField::SyncNum.sanitise(99.0), 16.0);
        assert_eq!(DelayField::SyncNum.sanitise(f32::NAN), 3.0);
        assert_eq!(DelayField::SyncDen.sanitise(0.0), 1.0);
        assert_eq!(DelayField::SyncDen.sanitise(f32::NAN), 8.0);
    }

    /// 延迟的器件钳制与钳制表同解（`Delay::process` 的行为断言，不是抄数字）。
    #[test]
    fn delay_device_clamps_match_the_table() {
        // 工具：单脉冲过一台指定参数的延迟，返回整段输出。
        fn run(params: DelayParams, frames: usize) -> Vec<f32> {
            let mut delay = Delay::new();
            delay.configure(48_000.0);
            let mut left = vec![0.0; frames];
            let mut right = vec![0.0; frames];
            left[0] = 1.0;
            right[0] = 1.0;
            delay.process(params, &mut left, &mut right);
            left
        }
        let base = DelayParams {
            time_s: 0.01,
            feedback: 0.0,
            mix: 1.0,
            damp: 0.0,
            ping_pong: false,
        };
        // mix 2.0 ≡ 1.0（钳到 1）；feedback 2.0 ≡ 0.95；time 99 ≡ 2.0。
        let over_mix = DelayParams { mix: 2.0, ..base };
        assert_eq!(run(over_mix, 600), run(base, 600));
        let over_fb = DelayParams {
            feedback: 2.0,
            ..base
        };
        let at_cap = DelayParams {
            feedback: 0.95,
            ..base
        };
        assert_eq!(run(over_fb, 1200), run(at_cap, 1200));
        let over_time = DelayParams {
            time_s: 99.0,
            ..base
        };
        let at_max = DelayParams {
            time_s: 2.0,
            ..base
        };
        assert_eq!(run(over_time, 96_100), run(at_max, 96_100));
        // mix NaN ⇒ 湿路为 0 ⇒ 输出就是干信号。
        let nan_mix = DelayParams {
            mix: f32::NAN,
            ..base
        };
        let out = run(nan_mix, 600);
        assert_eq!(out[0], 1.0);
        assert!(out[1..].iter().all(|&v| v == 0.0));
    }

    /// 延迟在链尾：脉冲过运行态，乒乓回声左右交替（480 帧左、960 帧右 @48 kHz）。
    #[test]
    fn delay_ping_pong_alternates_at_runtime() {
        let chain = InsertChain::from_devices(
            &[device(&[
                ("delay_time_s", 0.01),
                ("delay_feedback", 0.5),
                ("delay_mix", 1.0),
                ("delay_damp", 0.0),
                ("delay_ping_pong", 1.0),
            ])],
            48_000,
            120.0,
        );
        let params = chain.delay().first().expect("延迟应被识别");
        assert_eq!(params.time_s, 0.01);
        assert!(params.ping_pong);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        assert!(!runtime.delay.is_empty());
        // 128 帧一块喂 10 块；脉冲在全局第 0 帧（左右同 1.0）。
        let mut blocks: Vec<Vec<f32>> = Vec::new();
        for block in 0..10 {
            let mut buffer = vec![0.0; 256];
            if block == 0 {
                buffer[0] = 1.0;
                buffer[1] = 1.0;
            }
            runtime.process(&mut buffer);
            blocks.push(buffer);
        }
        // 干信号：块 0 第 0 帧。
        assert_eq!(blocks[0][0], 1.0);
        assert_eq!(blocks[0][1], 1.0);
        // 第一回声：全局 480 帧 = 块 3 偏移 96，只在左。
        assert_eq!(blocks[3][96 * 2], 1.0);
        assert_eq!(blocks[3][96 * 2 + 1], 0.0);
        // 第二回声：全局 960 帧 = 块 7 偏移 64，只在右（反馈 0.5）。
        assert_eq!(blocks[7][64 * 2], 0.0);
        assert_eq!(blocks[7][64 * 2 + 1], 0.5);
    }

    /// `delay_mix = 0` 的运行态整级跳过：输出与输入**逐位**相同（含 `-0.0`）。
    #[test]
    fn delay_mix_zero_skips_bit_exact() {
        let chain = InsertChain::from_devices(&[device(&[("delay_mix", 0.0)])], 48_000, 120.0);
        assert!(!chain.delay().is_empty(), "静态投影认得 `delay_mix`");
        assert!(!chain.is_empty(), "链本身非空");
        let quiet = InsertRuntime::new(&chain, 48_000, 128);
        assert!(quiet.delay.is_empty(), "静态 `mix = 0` ⇒ 不建器件");

        let forced = chain.with_forced_delay(true);
        assert!(forced.is_forced_delay());
        let mut runtime = InsertRuntime::new(&forced, 48_000, 128);
        assert!(!runtime.delay.is_empty(), "强制位 ⇒ 运行态必须有器件");
        let mut buffer = vec![0.0f32; 256];
        buffer[0] = -0.0;
        buffer[1] = 0.5;
        buffer[2] = -0.0;
        let input = buffer.clone();
        runtime.process(&mut buffer);
        assert_eq!(
            buffer.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            input.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "`mix = 0` 时不得乘零翻转 `-0.0` 的符号"
        );
    }

    /// `#293` 同款缝：强制位让 `delay_mix = 0` 的器件活着，块边界能把它拉起来。
    #[test]
    fn forced_delay_keeps_a_mix_zero_instance_alive() {
        let chain = InsertChain::from_devices(&[device(&[("delay_mix", 0.0)])], 48_000, 120.0);
        let forced = chain.with_forced_delay(true);
        let mut runtime = InsertRuntime::new(&forced, 48_000, 128);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::Mix), 1.0);
        assert_eq!(
            runtime
                .delay_params
                .first()
                .expect("延迟参数")
                .mix
                .to_bits(),
            1.0f32.to_bits()
        );
    }

    /// `#293` 同款缝：强制位让恒等静态参数（0 采样、不反转）的采样延迟器件活着，
    /// 块边界能把它拉起来 —— 否则一条非恒等采样延迟泳道"报 applied 却静默无效"。
    #[test]
    fn forced_sample_delay_keeps_an_identity_instance_alive() {
        let chain =
            InsertChain::from_devices(&[device(&[("sample_delay_samples", 0.0)])], 48_000, 120.0);
        assert!(!chain.is_forced_sample_delay(), "默认不强制");
        let forced = chain.with_forced_sample_delay(true);
        assert!(forced.is_forced_sample_delay());
        let mut runtime = InsertRuntime::new(&forced, 48_000, 128);
        assert!(
            !runtime.sample_delay.is_empty(),
            "强制位必须让恒等链也建器件"
        );
        runtime.apply_device_params(
            DeviceParamField::SampleDelay(SampleDelayField::Samples),
            4.0,
        );
        assert_eq!(
            runtime
                .sample_delay_params
                .first()
                .expect("采样延迟参数")
                .delay_samples,
            4
        );
        // 块边界拉起后，脉冲真的延时 4 采样。
        let mut buffer = vec![0.0f32; 2 * 128];
        buffer[0] = 1.0;
        buffer[1] = 1.0;
        runtime.process(&mut buffer);
        assert_eq!(buffer[0], 0.0, "延时 4：帧 0 必须为空");
        assert_eq!(buffer[2 * 4], 1.0, "延时 4：脉冲必须在帧 4");
        assert_eq!(buffer[2 * 4 + 1], 1.0, "右声道同样延时");
        // 反例：不强制时恒等链不建器件，块边界的值无落点（参数保持 0）。
        let chain =
            InsertChain::from_devices(&[device(&[("sample_delay_samples", 0.0)])], 48_000, 120.0);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        assert!(runtime.sample_delay.is_empty(), "不强制时恒等链不建器件");
        runtime.apply_device_params(
            DeviceParamField::SampleDelay(SampleDelayField::Samples),
            4.0,
        );
        // T-FIX-2006378：未建器件时参数表为空（旧口径单值字段恒为缺省 0）——
        // 块边界的值无落点，等价于"参数保持 0"。
        assert!(
            runtime.sample_delay_params.is_empty(),
            "不强制时恒等链不建器件，块边界的值无落点"
        );
    }

    /// 判据：采样延迟投影——**全部**含 `sample_delay_` 参数名的设备按链序串联
    /// （T-FIX-2006378：旧口径"首个来源胜"已废止）；小数采样四舍五入；旁通设备
    /// 不算来源；无已识别参数 ⇒ 空；含采样延迟的链不是空链
    /// （与引擎 `InsertParams::is_empty` 同口径）。
    #[test]
    fn sample_delay_projection_collects_every_recognised_device() {
        let first = device(&[
            ("sample_delay_samples", 240.4),
            ("sample_delay_invert", 1.0),
        ]);
        let second = device(&[("sample_delay_samples", 480.0)]);
        let chain = InsertChain::from_devices(&[first, second], 48_000, 120.0);
        assert_eq!(
            chain.sample_delay(),
            &[
                SampleDelayParams {
                    delay_samples: 240,
                    invert: true,
                },
                SampleDelayParams {
                    delay_samples: 480,
                    invert: false,
                },
            ],
            "小数采样四舍五入；两台按链序都收"
        );
        assert!(!chain.is_empty(), "含采样延迟的链不是空链");
        // 别名 `sample_delay` 同样认；旁通设备不算来源。
        let aliased = device(&[("sample_delay", 48.0)]);
        assert_eq!(
            InsertChain::from_devices(&[aliased], 48_000, 120.0).sample_delay(),
            &[SampleDelayParams {
                delay_samples: 48,
                invert: false,
            }]
        );
        let mut bypassed = device(&[("sample_delay_samples", 48.0)]);
        bypassed.bypassed = true;
        assert!(
            InsertChain::from_devices(&[bypassed], 48_000, 120.0)
                .sample_delay()
                .is_empty()
        );
        // `sample_delay_ms` 不是拼写：毫秒不是本层的单位。
        let ms_only = device(&[("sample_delay_ms", 5.0)]);
        assert!(
            InsertChain::from_devices(&[ms_only], 48_000, 120.0)
                .sample_delay()
                .is_empty()
        );
        assert!(
            InsertChain::from_devices(&[], 48_000, 120.0)
                .sample_delay()
                .is_empty()
        );
    }

    /// 判据：离线链的采样延迟是**最前**一级——脉冲延时 N 采样后峰值位置精确移动 N；
    /// 极性反转后信号取反；恒等参数（0 采样、不反转）不建器件（输出逐位不变）。
    #[test]
    fn sample_delay_stage_shifts_pulse_and_inverts() {
        // 延时 4 采样：帧 0 的脉冲在同一块里出现在帧 4。
        let chain =
            InsertChain::from_devices(&[device(&[("sample_delay_samples", 4.0)])], 48_000, 120.0);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        let mut buffer = vec![0.0f32; 2 * 128];
        buffer[0] = 1.0;
        buffer[1] = 1.0;
        runtime.process(&mut buffer);
        assert_eq!(buffer[0], 0.0, "延时 4：帧 0 必须为空（延迟线初值）");
        assert_eq!(buffer[2 * 4], 1.0, "延时 4：脉冲必须在帧 4");
        assert_eq!(buffer[2 * 4 + 1], 1.0, "右声道同样延时");
        // 跨块：上一块末尾的脉冲在**再下一块**开头 3 帧后出现（4 − 1）。
        let mut buffer2 = vec![0.0f32; 2 * 128];
        buffer2[2 * 127] = 0.5;
        buffer2[2 * 127 + 1] = 0.5;
        runtime.process(&mut buffer2);
        assert_eq!(buffer2[2 * 3], 0.0, "跨块：第二块帧 3 尚未到脉冲");
        let mut buffer3 = vec![0.0f32; 2 * 128];
        runtime.process(&mut buffer3);
        assert_eq!(buffer3[2 * 3], 0.5, "跨块：脉冲必须在第三块帧 3");
        assert_eq!(buffer3[2 * 3 + 1], 0.5);
        // 极性反转（零延时）：同一帧取反。
        let chain =
            InsertChain::from_devices(&[device(&[("sample_delay_invert", 1.0)])], 48_000, 120.0);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        let mut buffer = vec![0.0f32; 2 * 128];
        buffer[0] = 1.0;
        buffer[1] = -0.5;
        runtime.process(&mut buffer);
        assert_eq!(buffer[0], -1.0, "反转：1.0 → −1.0");
        assert_eq!(buffer[1], 0.5, "反转：−0.5 → 0.5");
        // 延时 + 反转：帧 4 出 −1.0。
        let chain = InsertChain::from_devices(
            &[device(&[
                ("sample_delay_samples", 4.0),
                ("sample_delay_invert", 1.0),
            ])],
            48_000,
            120.0,
        );
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        let mut buffer = vec![0.0f32; 2 * 128];
        buffer[0] = 1.0;
        buffer[1] = 1.0;
        runtime.process(&mut buffer);
        assert_eq!(buffer[2 * 4], -1.0, "延时 + 反转：帧 4 出 −1.0");
        assert_eq!(buffer[2 * 4 + 1], -1.0);
        // 恒等参数不建器件：输出逐位不变。
        let chain =
            InsertChain::from_devices(&[device(&[("sample_delay_samples", 0.0)])], 48_000, 120.0);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        let mut buffer = vec![0.0f32; 2 * 128];
        buffer[0] = 1.0;
        buffer[2 * 127 + 1] = -0.25;
        let input = buffer.clone();
        runtime.process(&mut buffer);
        assert_eq!(
            buffer.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            input.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "恒等采样延迟不得改动任何样本"
        );
    }

    /// 块边界改 5 个器件字段进运行参数；同步字段不改 `time_s`（投影期口径）。
    #[test]
    fn delay_apply_updates_device_fields_but_not_sync_time() {
        let chain = InsertChain::from_devices(
            &[device(&[
                ("delay_time_s", 0.3),
                ("delay_mix", 0.5),
                ("delay_ping_pong", 0.0),
            ])],
            48_000,
            120.0,
        );
        let mut runtime = InsertRuntime::new(&chain, 48_000, 128);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::TimeS), 0.7);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::Feedback), 0.6);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::Mix), 0.9);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::Damp), 0.2);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::PingPong), 1.0);
        assert_eq!(runtime.delay_params.first().expect("延迟参数").time_s, 0.7);
        assert_eq!(
            runtime.delay_params.first().expect("延迟参数").feedback,
            0.6
        );
        assert_eq!(runtime.delay_params.first().expect("延迟参数").mix, 0.9);
        assert_eq!(runtime.delay_params.first().expect("延迟参数").damp, 0.2);
        assert!(runtime.delay_params.first().expect("延迟参数").ping_pong);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::SyncNum), 1.0);
        runtime.apply_device_params(DeviceParamField::Delay(DelayField::SyncDen), 2.0);
        assert_eq!(
            runtime.delay_params.first().expect("延迟参数").time_s,
            0.7,
            "同步字段块边界不重算 `time_s`（见 ADR-0061）"
        );
    }

    /// 投影期音符同步换算：84 BPM 附点二分钳到 2.0 s；同步关保留写值。
    #[test]
    fn delay_of_converts_sync_at_projection() {
        let synced = device(&[
            ("delay_sync_enabled", 1.0),
            ("delay_sync_num", 1.0),
            ("delay_sync_den", 2.0),
            ("delay_sync_dotted", 1.0),
            ("delay_time_s", 0.3),
        ]);
        let params = delay_of(&synced, 84.0).expect("同步设备应被识别");
        assert_eq!(params.time_s, 2.0, "84 BPM 附点二分 2.1429 s ⇒ 钳到 2.0 s");
        let plain = device(&[("delay_time_s", 0.3)]);
        assert_eq!(
            delay_of(&plain, 84.0).expect("普通设备").time_s,
            0.3,
            "同步关时写值原样进器件"
        );
        let unknown = device(&[("delay_foo", 1.0)]);
        assert!(delay_of(&unknown, 120.0).is_none(), "未知名字不是延迟来源");
    }

    /// 延迟来源规则：**全部**含延迟名字的设备按链序串联；旁通设备跳过；
    /// 同一台可兼多族来源（T-FIX-2006378：旧口径"首个来源胜"已废止）。
    #[test]
    fn delay_projection_collects_every_source_in_chain_order() {
        let first = device(&[("delay_time_s", 0.5)]);
        let second = device(&[("delay_mix", 0.9)]);
        let chain = InsertChain::from_devices(&[first, second], 48_000, 120.0);
        assert_eq!(chain.delay().len(), 2, "两台延迟都收");
        let params = chain.delay().first().expect("延迟应被识别");
        assert_eq!(params.time_s, 0.5);
        assert_eq!(
            params.mix, 0.0,
            "第一台的缺省 mix = 0 不被第二台覆盖（各台参数独立）"
        );
        assert_eq!(chain.delay()[1].mix, 0.9, "第二台的 mix 独立保留");

        let mut bypassed = device(&[("delay_time_s", 0.5)]);
        bypassed.bypassed = true;
        let second_again = device(&[("delay_mix", 0.9)]);
        let chain = InsertChain::from_devices(&[bypassed, second_again], 48_000, 120.0);
        assert_eq!(chain.delay().len(), 1, "旁通跳过后只剩第二台");
        let params = chain.delay().first().expect("旁通跳过后第二台成来源");
        assert_eq!(params.mix, 0.9);

        let both = device(&[("conv_wet", 1.0), ("delay_mix", 0.5)]);
        let chain = InsertChain::from_devices(&[both], 48_000, 120.0);
        assert!(!chain.convolution().is_empty(), "同一台可兼卷积来源");
        assert!(!chain.delay().is_empty(), "同一台可兼延迟来源");
    }
    /// ⭐ `ADR-0062`：磁带饱和字段的钳制镜像必须与**真实器件**逐位一致。
    #[test]
    fn tape_field_clamp_is_the_device_clamp() {
        for field in TapeField::ALL {
            for value in [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -1.0,
                0.0,
                0.25,
                0.72,
                1.0,
                2.0,
                f32::MIN,
                f32::MAX,
            ] {
                let mut projected = TapeParams::default();
                field.store(&mut projected, value);
                let mut device = TapeSaturation::new();
                device.configure(48_000.0);
                device.set_params(projected);
                assert_eq!(
                    field.sanitise(value).to_bits(),
                    field.read(&device.params()).to_bits(),
                    "{field:?} {value}"
                );
            }
        }
    }

    /// ⭐ `ADR-0062`：饱和名字进链、来源槽一致；裸 `mix` / `drive` 不是饱和名字。
    #[test]
    fn tape_names_project_and_source_slot_agrees() {
        let dev = device(&[("tape_drive", 0.5), ("saturation_mix", 0.7)]);
        let chain = InsertChain::from_devices(&[dev], 48_000, 120.0);
        let params = chain.saturation().first().expect("饱和投影");
        assert_eq!(params.drive.to_bits(), 0.5f32.to_bits());
        assert_eq!(params.mix.to_bits(), 0.7f32.to_bits());
        assert!(!chain.is_empty(), "含饱和的链非空");
        // 来源槽：用一轨设备链验（track 构造走 TrackV3 的 devices 字段）。
        let track = yeban_model::TrackV3 {
            devices: vec![device(&[("tape_drive", 0.5)])],
            ..Default::default()
        };
        assert_eq!(saturation_source_slot(&track), Some(0));
        assert_eq!(
            saturation_source_params(&track).map(|p| p.drive.to_bits()),
            Some(0.5f32.to_bits())
        );
        // 裸名不认：只有 `mix` 的设备不是饱和来源。
        assert_eq!(tape_of(&device(&[("mix", 0.7)])), None);
        assert_eq!(tape_of(&device(&[("drive", 0.5)])), None);
    }

    /// ⭐ `ADR-0062` 判据 2（机制层）：静态 `tape_mix: 0` 的链在**不强制**时**不建**
    /// 器件；一置 `force_saturation`，运行态就真的有一台饱和器可让块边界改它。
    #[test]
    fn forced_saturation_keeps_a_mix_zero_instance_alive() {
        let chain = InsertChain::from_devices(
            &[device(&[("tape_drive", 0.5), ("tape_mix", 0.0)])],
            48_000,
            120.0,
        );
        assert!(!chain.saturation().is_empty(), "静态投影认得饱和名字");
        assert!(!chain.is_empty(), "链本身非空");
        let quiet = InsertRuntime::new(&chain, 48_000, 128);
        assert!(
            quiet.saturation.is_empty(),
            "没有强制位 ⇒ 静态 `mix = 0` 仍整级跳过（既有口径）"
        );

        let forced = chain.with_forced_saturation(true);
        assert!(forced.is_forced_saturation());
        let mut runtime = InsertRuntime::new(&forced, 48_000, 128);
        assert!(
            !runtime.saturation.is_empty(),
            "强制位 ⇒ 运行态必须有器件，否则泳道静默无效"
        );

        // 真的能改：从 0 拉到 1 之后器件是 active 的。
        runtime.apply_device_params(DeviceParamField::Tape(TapeField::Mix), 1.0);
        let saturation = runtime.saturation.first().expect("器件");
        assert_eq!(saturation.params().mix.to_bits(), 1.0f32.to_bits());
        assert!(saturation.is_active());
    }

    /// ⭐ `ADR-0062`：运行态里饱和级真的处理（drive 1.0 / mix 1.0 的 0.9 常量块
    /// 稳态 ≈ `pade_tanh(9)/10 = 0.12857`）；`mix = 0` 时整级丢掉 ⇒ 直通。
    #[test]
    fn tape_runtime_saturates_and_drops_an_inactive_stage() {
        let chain = InsertChain::from_devices(
            &[device(&[("tape_drive", 1.0), ("tape_mix", 1.0)])],
            48_000,
            120.0,
        );
        let mut runtime = InsertRuntime::new(&chain, 48_000, 512);
        assert!(!runtime.saturation.is_empty());
        let mut buffer = vec![0.0; 2 * 512];
        for frame in 0..512 {
            buffer[2 * frame] = 0.9;
            buffer[2 * frame + 1] = 0.9;
        }
        runtime.process(&mut buffer);
        for frame in 128..512 {
            let sample = buffer[2 * frame];
            assert!(
                (sample - 0.128_571_4).abs() < 1e-3,
                "稳态饱和值偏离 pade_tanh(9)/10，第 {frame} 帧实读 {sample}"
            );
        }

        let quiet_chain = InsertChain::from_devices(
            &[device(&[("tape_drive", 1.0), ("tape_mix", 0.0)])],
            48_000,
            120.0,
        );
        let mut quiet = InsertRuntime::new(&quiet_chain, 48_000, 512);
        assert!(quiet.saturation.is_empty(), "mix = 0 ⇒ 不建器件");
        let mut passthrough = vec![0.0; 2 * 512];
        for frame in 0..512 {
            passthrough[2 * frame] = 0.9;
            passthrough[2 * frame + 1] = -0.4;
        }
        quiet.process(&mut passthrough);
        for frame in 0..512 {
            assert_eq!(passthrough[2 * frame].to_bits(), 0.9f32.to_bits());
            assert_eq!(passthrough[2 * frame + 1].to_bits(), (-0.4f32).to_bits());
        }
    }

    /// ⭐ ADR-0078：磁带离线推导读数。武装（drive > 0 且 mix > 0）= 31 帧
    /// 过采样往返；wow/flutter 武装时再加中心延迟名义值（随采样率换算）；
    /// 未武装 / 旁通 / 无来源一律 0 —— 与运行态的建成门逐字同构。
    #[test]
    fn tape_latency_frames_derives_the_oversample_round_trip() {
        let track_with = |devices: Vec<DeviceDefinition>| yeban_model::TrackV3 {
            devices,
            ..Default::default()
        };
        // 无磁带来源 ⇒ 0。
        assert_eq!(tape_latency_frames(&track_with(vec![]), 48_000), 0);
        // 武装、无调制 ⇒ 31（OS_LATENCY，冲激实测质心 31.000）。
        let armed = track_with(vec![device(&[("tape_drive", 0.5), ("tape_mix", 1.0)])]);
        assert_eq!(tape_latency_frames(&armed, 48_000), 31);
        // lofi 形调制（0.9 + 0.04 + 0.5 ms 边距 = 1.44 ms）：48 kHz ⇒ 69，
        // 合计 100；96 kHz ⇒ 138，合计 169（名义值随采样率走）。
        let lofi = track_with(vec![device(&[
            ("tape_drive", 0.5),
            ("tape_mix", 1.0),
            ("tape_wow_depth_ms", 0.9),
            ("tape_flutter_depth_ms", 0.04),
        ])]);
        assert_eq!(tape_latency_frames(&lofi, 48_000), 100);
        assert_eq!(tape_latency_frames(&lofi, 96_000), 169);
        // 静态未武装（mix = 0）⇒ 运行态不建器件 ⇒ 0（强制实例化边界见函数文档）。
        let idle = track_with(vec![device(&[("tape_drive", 0.5), ("tape_mix", 0.0)])]);
        assert_eq!(tape_latency_frames(&idle, 48_000), 0);
        // 旁通 ⇒ 不是来源 ⇒ 0。
        let mut bypassed = device(&[("tape_drive", 0.5), ("tape_mix", 1.0)]);
        bypassed.bypassed = true;
        assert_eq!(tape_latency_frames(&track_with(vec![bypassed]), 48_000), 0);
    }

    /// ⭐ ADR-0078：削波离线推导读数。级联通式 `2 · OS_LATENCY · (1 − 2^(−s))`
    /// 就近取整（冲激实测质心 0 / 31.000 / 46.500 / 54.25）；
    /// 恒等（mix = 0）/ 旁通 / 无来源一律 0。
    #[test]
    fn clipper_latency_frames_derives_the_cascade_round_trip() {
        let track_with = |devices: Vec<DeviceDefinition>| yeban_model::TrackV3 {
            devices,
            ..Default::default()
        };
        assert_eq!(clipper_latency_frames(&track_with(vec![])), 0);
        for (oversample, expected) in [(1.0f32, 0u32), (2.0, 31), (4.0, 47), (8.0, 54)] {
            let track = track_with(vec![device(&[
                ("clipper_mix", 1.0),
                ("clipper_oversample", oversample),
            ])]);
            assert_eq!(
                clipper_latency_frames(&track),
                expected,
                "过采样 {oversample} 倍的级联往返推导读数"
            );
        }
        // 未写 oversample ⇒ 缺省 4 倍 ⇒ 47（与运行态同一缺省）。
        let defaulted = track_with(vec![device(&[("clipper_mix", 1.0)])]);
        assert_eq!(clipper_latency_frames(&defaulted), 47);
        // mix = 0 ⇒ 恒等、运行态不建器件 ⇒ 0。
        let idle = track_with(vec![device(&[
            ("clipper_mix", 0.0),
            ("clipper_oversample", 4.0),
        ])]);
        assert_eq!(clipper_latency_frames(&idle), 0);
        // 旁通 ⇒ 不是来源 ⇒ 0。
        let mut bypassed = device(&[("clipper_mix", 1.0), ("clipper_oversample", 4.0)]);
        bypassed.bypassed = true;
        assert_eq!(clipper_latency_frames(&track_with(vec![bypassed])), 0);
    }

    /// C-1：削波器投影 + 运行态处理（1× 路径）：强驱动常量块被渐近压到
    /// ceiling 之下；`clipper_mix = 0` 时整级丢掉 ⇒ 直通。
    /// 母带链序由 `process` 的调用顺序保证（Tape → Clipper → Limiter），
    /// 本判据同时断言三级投影齐备（strip/tape/clipper/limiter 可同链共存）。
    #[test]
    fn clipper_runtime_clips_and_drops_an_inactive_stage() {
        let chain = InsertChain::from_devices(
            &[device(&[
                ("tape_drive", 0.5),
                ("tape_mix", 1.0),
                ("clipper_drive_db", 12.0),
                ("clipper_ceiling_db", -1.0),
                ("clipper_knee_db", 3.0),
                ("clipper_mix", 1.0),
                ("clipper_oversample", 1.0),
                ("limiter_threshold_db", -1.0),
            ])],
            48_000,
            120.0,
        );
        assert!(!chain.saturation().is_empty(), "tape 级投影必须在");
        assert!(!chain.clipper().is_empty(), "clipper 级投影必须在");
        assert!(!chain.limiter().is_empty(), "limiter 级投影必须在");
        let mut runtime = InsertRuntime::new(&chain, 48_000, 512);
        assert!(!runtime.clipper.is_empty());
        assert!(!runtime.limiter.is_empty());
        let mut buffer = vec![0.0; 2 * 512];
        for frame in 0..512 {
            buffer[2 * frame] = 0.9;
            buffer[2 * frame + 1] = 0.9;
        }
        runtime.process(&mut buffer);
        let ceiling = 10.0f32.powf(-1.0 / 20.0);
        // 前段含 limiter 前瞻延迟（48 帧环形缓冲初值为 0）与 tape 过采样瞬态，
        // 只断言稳态段（128 帧起）。
        for frame in 128..512 {
            let sample = buffer[2 * frame];
            assert!(
                sample <= ceiling + 1e-6,
                "第 {frame} 帧 {sample} 越过 clipper/limiter 天花板 {ceiling}"
            );
            assert!(sample > 0.5, "常量块应被驱动后贴近天花板，实读 {sample}");
        }

        let quiet_chain = InsertChain::from_devices(
            &[device(&[("clipper_drive_db", 12.0), ("clipper_mix", 0.0)])],
            48_000,
            120.0,
        );
        let quiet = InsertRuntime::new(&quiet_chain, 48_000, 512);
        assert!(quiet.clipper.is_empty(), "mix = 0 ⇒ 不建器件");
    }

    /// D3/D4 接线：瞬态与碾碎的名字进链、首来源胜、旁通跳过、来源槽一致；
    /// 裸 `attack` 是通道条的起振时间，⛔ 不是瞬态来源。
    #[test]
    fn transient_and_crusher_projection_collects_every_source_in_chain_order() {
        let first = device(&[("transient_attack", 0.45)]);
        let second = device(&[("transient_sustain", -0.3)]);
        let chain = InsertChain::from_devices(&[first, second], 48_000, 120.0);
        assert_eq!(chain.transient().len(), 2, "两台瞬态都收");
        let params = chain.transient().first().expect("瞬态应被识别");
        assert_eq!(params.attack_amt.to_bits(), 0.45f32.to_bits());
        assert_eq!(
            params.sustain_amt.to_bits(),
            0.0f32.to_bits(),
            "第一台的缺省 sustain 不被第二台覆盖（各台参数独立）"
        );
        assert_eq!(
            chain.transient()[1].sustain_amt.to_bits(),
            (-0.3f32).to_bits(),
            "第二台的 sustain 独立保留"
        );

        let mut bypassed = device(&[("transient_attack", 0.45)]);
        bypassed.bypassed = true;
        let second_again = device(&[("transient_sustain", -0.3)]);
        let chain = InsertChain::from_devices(&[bypassed, second_again], 48_000, 120.0);
        assert_eq!(chain.transient().len(), 1, "旁通跳过后只剩第二台");
        let params = chain.transient().first().expect("旁通跳过后第二台成来源");
        assert_eq!(params.sustain_amt.to_bits(), (-0.3f32).to_bits());

        let first = device(&[("crush_bits", 10.0)]);
        let second = device(&[("crush_down", 4.0)]);
        let chain = InsertChain::from_devices(&[first, second], 48_000, 120.0);
        assert_eq!(chain.crusher().len(), 2, "两台碾碎都收");
        let params = chain.crusher().first().expect("碾碎应被识别");
        assert_eq!(params.bits.to_bits(), 10.0f32.to_bits());
        assert_eq!(
            params.down.to_bits(),
            1.0f32.to_bits(),
            "第一台的缺省 down 不被第二台覆盖（各台参数独立）"
        );
        assert_eq!(
            chain.crusher()[1].down.to_bits(),
            4.0f32.to_bits(),
            "第二台的 down 独立保留"
        );

        // 来源槽与参数同口径。
        let track = yeban_model::TrackV3 {
            devices: vec![
                device(&[("tape_drive", 0.5)]),
                device(&[("transient_attack", 0.2), ("crush_aa", 0.6)]),
            ],
            ..Default::default()
        };
        assert_eq!(transient_source_slot(&track), Some(1));
        assert_eq!(
            transient_source_params(&track).map(|p| p.attack_amt.to_bits()),
            Some(0.2f32.to_bits())
        );
        assert_eq!(crusher_source_slot(&track), Some(1));
        assert_eq!(
            crusher_source_params(&track).map(|p| p.aa.to_bits()),
            Some(0.6f32.to_bits())
        );

        // 裸名不认：`attack` 属通道条，`bits` 不是任何族的名字。
        assert_eq!(transient_of(&device(&[("attack", 0.5)])), None);
        assert_eq!(crusher_of(&device(&[("bits", 8.0)])), None);
    }

    /// D5 新器件：噪声的名字进链、首来源胜、旁通跳过、来源槽一致；
    /// 裸 `level` / `seed` 不是噪声来源（撞名防线）。
    #[test]
    fn noise_projection_collects_every_source_in_chain_order() {
        let first = device(&[("noise_level", 0.035)]);
        let second = device(&[("noise_seed", 7.0)]);
        let chain = InsertChain::from_devices(&[first, second], 48_000, 120.0);
        assert_eq!(chain.noise().len(), 2, "两台噪声都收");
        let params = chain.noise().first().expect("噪声应被识别");
        assert_eq!(params.level.to_bits(), 0.035f32.to_bits());
        assert_eq!(
            params.seed.to_bits(),
            0.0f32.to_bits(),
            "第一台的缺省 seed 不被第二台覆盖（各台参数独立）"
        );
        assert_eq!(
            chain.noise()[1].seed.to_bits(),
            7.0f32.to_bits(),
            "第二台的 seed 独立保留"
        );

        let mut bypassed = device(&[("noise_level", 0.035)]);
        bypassed.bypassed = true;
        let second_again = device(&[("noise_seed", 7.0)]);
        let chain = InsertChain::from_devices(&[bypassed, second_again], 48_000, 120.0);
        assert_eq!(chain.noise().len(), 1, "旁通跳过后只剩第二台");
        let params = chain.noise().first().expect("旁通跳过后第二台成来源");
        assert_eq!(params.seed.to_bits(), 7.0f32.to_bits());

        let track = yeban_model::TrackV3 {
            devices: vec![
                device(&[("tape_drive", 0.5)]),
                device(&[("noise_level", 0.02), ("noise_crackle_level", 0.4)]),
            ],
            ..Default::default()
        };
        assert_eq!(noise_source_slot(&track), Some(1));
        assert_eq!(
            noise_source_params(&track).map(|p| p.level.to_bits()),
            Some(0.02f32.to_bits())
        );

        assert_eq!(noise_of(&device(&[("level", 0.5)])), None);
        assert_eq!(noise_of(&device(&[("seed", 3.0)])), None);
    }

    /// D3/D4 接线（机制层）：中性瞬态 (0,0) 在不强制时**不建**器件（恒等门，
    /// 逐位直通）；强制位置位则建台，自动化才有着力点。碾碎**无恒等门**：
    /// 缺省 (16,1,0) 也建台且真改样本（16 位量化步进 3.05e-5）。
    #[test]
    fn transient_identity_gate_and_crusher_runtime() {
        // 瞬态真处理：衰减脉冲串过 attack 0.45 后与输入不同。
        let chain = InsertChain::from_devices(
            &[device(&[
                ("transient_attack", 0.45),
                ("transient_sustain", 0.15),
            ])],
            48_000,
            120.0,
        );
        let mut runtime = InsertRuntime::new(&chain, 48_000, 512);
        assert!(!runtime.transient.is_empty(), "非恒等瞬态必须建台");
        let mut buffer = vec![0.0; 2 * 512];
        for frame in 0..512 {
            let v = 0.8 * (1.0 - (frame % 128) as f32 / 128.0);
            buffer[2 * frame] = v;
            buffer[2 * frame + 1] = v;
        }
        let input = buffer.clone();
        runtime.process(&mut buffer);
        assert_ne!(buffer, input, "瞬态定值必须改动样本");

        // 恒等门：(0,0) 不建台、逐位直通。
        let neutral = InsertChain::from_devices(
            &[device(&[
                ("transient_attack", 0.0),
                ("transient_sustain", 0.0),
            ])],
            48_000,
            120.0,
        );
        assert!(!neutral.transient().is_empty(), "静态投影认得瞬态名字");
        let quiet = InsertRuntime::new(&neutral, 48_000, 512);
        assert!(quiet.transient.is_empty(), "(0,0) 恒等 ⇒ 不建器件");
        let mut passthrough = input.clone();
        let mut quiet = quiet;
        quiet.process(&mut passthrough);
        assert_eq!(passthrough, input, "恒等门下整链逐位直通");

        // 强制位：(0,0) 也建台（自动化泳道的着力点）。
        let forced = neutral.with_forced_transient(true);
        assert!(forced.is_forced_transient());
        let runtime = InsertRuntime::new(&forced, 48_000, 512);
        assert!(!runtime.transient.is_empty(), "强制位 ⇒ 运行态必须有器件");

        // 碾碎无恒等门：只写 crush_bits = 16（余缺省）也建台且改样本。
        let chain = InsertChain::from_devices(&[device(&[("crush_bits", 16.0)])], 48_000, 120.0);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 512);
        assert!(!runtime.crusher.is_empty(), "碾碎缺省也建台（无恒等门）");
        let mut sine = vec![0.0; 2 * 512];
        for frame in 0..512 {
            let v = 0.5 * (std::f32::consts::TAU * 440.0 * frame as f32 / 48_000.0).sin();
            sine[2 * frame] = v;
            sine[2 * frame + 1] = v;
        }
        let input = sine.clone();
        runtime.process(&mut sine);
        assert_ne!(sine, input, "16 位量化必须真改低位样本");
    }
}

#[cfg(test)]
mod modulation_tests {
    use super::*;
    use yeban_model::ParameterValue;

    fn device(params: &[(&str, f32)]) -> DeviceDefinition {
        DeviceDefinition {
            id: EntityId::default(),
            name: "chorus".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: params
                .iter()
                .map(|(name, value)| ParameterValue {
                    name: (*name).to_owned(),
                    value: *value,
                    unit: None,
                })
                .collect(),
            latency_samples: 0,
            plugin: None,
        }
    }

    #[test]
    fn modulation_projects_into_offline_chain_and_changes_audio() {
        let chain = InsertChain::from_devices(
            &[device(&[
                ("chorus_rate", 1.0),
                ("chorus_depth_ms", 8.0),
                ("chorus_mix", 0.5),
            ])],
            48_000,
            120.0,
        );
        assert!(!chain.is_empty());
        assert_eq!(chain.modulation.len(), 1);
        let mut runtime = InsertRuntime::new(&chain, 48_000, 512);
        let mut block = vec![0.0f32; 1024];
        for frame in 0..512 {
            let v = 0.25 * (std::f32::consts::TAU * 440.0 * frame as f32 / 48_000.0).sin();
            block[2 * frame] = v;
            block[2 * frame + 1] = v;
        }
        let dry = block.clone();
        runtime.process(&mut block);
        assert_ne!(block, dry, "chorus 必须进入离线链并改变样本");
        assert!(block.iter().all(|sample| sample.is_finite()));
    }
}
