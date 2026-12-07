//! # yeban-dsp — 纯数学 DSP 原语
//!
//! 本 crate 是最底层的纯数学信号处理库：无 I/O、无分配、无锁、无时钟。
//! 所有算法必须能在实时音频回调内以固定块长运行且**零堆分配** [ARCH-RT-001]。
//!
//! ## 设计纪律
//!
//! 1. **零堆分配**：所有 DSP 类型的容量在构造期确定（表、缓冲均为定长数组或
//!    构造期一次性建好的 `Vec`）。`process*` 类函数内不做任何 `push`/`Box::new`/
//!    `format!`/`collect`，也不调用会阻塞的系统调用 [ARCH-RT-001]。
//! 2. **无全局状态**：不存在可变的 `static`。参数由调用方逐实例设置，
//!    采样率**显式传入**（不作为隐式上下文）。
//! 3. **参数一律 `f32`、频率一律 Hz、时间一律秒**。
//! 4. **`#![forbid(unsafe_code)]`** [AGENTS.md 红线 8]。本文档内所有 SIMD 路径
//!    只保留标量实现：不为了向量化引入 `unsafe` 或内联汇编。
//! 5. **确定性**：所有随机源是显式播种的 xorshift，跨运行、跨平台同序 [ARCH-DET-001]。
//!
//! ## 复用来源 (Reuse provenance)
//!
//! 本 crate 是 `synth/crates/synth-core`（MIT, Copyright (c) 2026 GROOVE SYNTH
//! GS-1 contributors）中 `src/dsp/**` + `fx_shaping.rs` 的**改写移植**，
//! 不是逐行转译：接口、命名、采样率传递方式都按夜半的约定重写。
//!
//! - 逐文件裁决（来源 → 目标 → 改了哪里 → 为什么）：`docs/ledger/dsp-core-provenance.md`
//! - 复用审计结论：`docs/ledger/legacy-reuse-audit.md`
//! - 需要集成者登记的 `THIRD_PARTY_LICENSES.md` 条目原文见 provenance 文档 §6。
//!
//! 明确**不**移植的来源文件及其理由见 provenance 文档 §4（`alloc_arena.rs`、
//! `shim.rs`、`dual_filter.rs`、vendored C/C++、`dsp/fmath.rs`）。
//!
//! ## 模块地图
//!
//! | 模块 | 内容 | 来源 |
//! | :--- | :--- | :--- |
//! | [`block`] | 定长块的标量混音/峰值原语 | `dsp/simd.rs`（仅标量路径） |
//! | [`math`] | 音高换算、软限幅、线性插值、共享 FFT | `dsp/util.rs` |
//! | [`noise`] | 确定性 xorshift RNG 与白/粉/棕噪声 | `dsp/noise.rs` |
//! | [`smoothing`] | 一阶低通参数平滑（τ≈5ms） | 新写 [ARCH-DSP-001] |
//! | [`loop_window`] | 64 点升余弦循环点微平滑窗 | 新写 [ARCH-DSP-001] |
//! | [`meter`] | 电平口径（峰值/峰值保持/RMS/平滑 RMS/dBFS/钳位/取最新）+ **8×/16× 真峰值**（HD-26） | engine `level.rs` 上移 [ARCH-UI-002, ROAD-M2-008] |
//! | [`loudness`] | K 加权（BS.1770-4，44.1/48/88.2/96/192 kHz）+ 门限积分 LUFS（−70 LUFS / −10 LU）+ 瞬时/短时窗口（HD-27） | 新写 [ARCH-UI-002] |
//! | [`envelope`] | 可覆盖 release 的 ADSR | `dsp/adsr.rs` |
//! | [`filter`] | TPT/ZDF 4 极梯形低通 + 有界饱和 | `dsp/ladder.rs` |
//! | [`oscillator`] | mipmap 限带波表振荡器 + 全局 LFO | `dsp/wavetable.rs`、`dsp/lfo.rs` |
//! | [`oversample`] | 2× 过采样往返（显式延迟语义） | `dsp/oversample.rs` |
//! | [`delay`] | 插值延迟线 | `dsp/delay.rs` |
//! | [`comb`] | 梳状/全通滤波单元 | `dsp/comb.rs` |
//! | [`reverb`] | Freeverb 风格混响 | `dsp/reverb.rs` |
//! | [`convolution`] | 均匀分块卷积（UPOLA + 频域延迟线）：真实脉冲响应卷积混响的核，**零延迟**、逐块零分配 | 新写 [ARCH-RT-001, ARCH-PDC-001] |
//! | [`convolution_stereo`] | 真立体声（四通路）卷积：四条 [`convolution`] 按 2×2 矩阵装配（`h_LL`/`h_LR`/`h_RL`/`h_RR`），**零延迟**、逐样本零分配 | 装配 [ARCH-RT-001, ARCH-PDC-001] |
//! | [`convolution_reverb`] | 卷积混响**外壳**：四通路核 ＋ 湿路预延迟（≤100 ms）＋ 独立湿/干电平 ＋ IR 增益（dB），**零延迟**、逐样本零分配 | 装配 [ARCH-RT-001, ARCH-PDC-001] |
//! | [`shaping`] | bitcrusher / shaping EQ / transient shaper | `fx_shaping.rs` |
//! | [`compressor`] | 前馈式压缩器：软膝静态曲线 + RMS 检波 + 线性域增益弹道（**零延迟**） | 新写 [ARCH-RT-001]；本机无移植源，见该模块 §8 |
//! | [`clipper`] | 母带软削波器：软膝渐近 ceiling + Oversampler2x 级联过采样（1/2/4/8×） | 新写 [第五份报告 C-1] |
//! | [`tape`] | 磁带饱和：链级饱和器（`pade_tanh`＋2x 过采样＋湿路低通），覆盖采样器轨 | 新写 [ADR-0062] |
//! | [`channel_strip`] | 通道条：输入增益 → EQ → 滤波 → 动态（压缩） → 输出增益（**组合**既有器件，零延迟） | 组合 [ARCH-DSP-001]，见该模块 §2 |
//! | [`gate`] | 噪声门 / 扩展器 / 闪避器：侧链键滤波 + 峰值/RMS 检波 + 迟滞与保持 + 线性域弹道（**零延迟**） | 新写 [ARCH-RT-001, ARCH-DSP-001] |
//! | [`limiter`] | 母线前瞻式峰值限制器（立体声联动、33 帧延迟、立即攻击/速率上限释放、软膝天花板） | engine `mixer.rs` 上移 [ARCH-DSP-001, ARCH-PDC-001]，见该模块 §0 |
//! | [`polysynth`] | 双振荡器减法复音合成器（定容声部池 + 确定性窃取 + 3 ms 指数淡出 + 整数相位波表 + 声部级梯形低通） | engine `synth.rs` 上移 [ARCH-RT-001, ARCH-RT-004, ARCH-DET-001]，见该模块 §0 |
//! | [`device_param`] | 设备参数落点表：三个器件族的字段枚举 ＋ 拼写表 ＋ 与器件同次的钳制（`read`/`store`/`sanitise`）| 从 `yeban_render::inserts` 下移（依赖方向 `render → engine → dsp`）|
//! | [`drums`] | 4 音色鼓机（底鼓/军鼓/踩镲/拍手）的**合成配方** + 定容槽位池 + 确定性窃取 + 3 ms 指数淡出 + 闭镲 choke 开镲。⚠ **不是** 808/909 电路建模（未实现清单见该模块 §0.1） | 新写 [ARCH-RT-001, ARCH-RT-004, ARCH-DET-001] |
//! | [`vocal_chunk`] | 静音感知分块：只在静音段内落刀的渲染 chunk 边界规划 + 分块渲染（硬切／lead-in 交叠）+ 收据（**离线限定**，不进实时回调） | 新写 [vocaledit Phase 2 P1-2] |
//! | `vocal_key_detect`（仅测试编译） | K-S 调式检测：F0 轨迹 → 调式（根音＋大／小）与置信度（**离线限定**）。⛔ **产品构建不编译、零调用点**（T-FIX-258） | 新写 [vocaledit Phase 2 P2-2] |
//! | [`vocal_per_note_eq`] | 逐音符 EQ 粒度：指定音符区间内单峰值频段增益，区间外逐位不变（**离线限定**） | 新写 [vocaledit Phase 2 P2-1] |
//! | `vocal_pitch_route`（仅测试编译） | 75 音分混合移调路由：DSP 腿（P1-1 移调器）＋神经腿（后端 trait，未配置大声失败）＋逐 chunk 收据（**离线限定**）。⛔ **产品构建不编译、零调用点**；`ADR-0070` D1 明写「不接它的神经后端 trait、不进渲染链」（T-FIX-258） | 新写 [vocaledit Phase 2 P0-1] |
//! | [`vocal_pitch_shift`] | 周期重采样移调器：逐样本类 PSOLA 修音 + snap／valid 开关 + 逐 chunk 收据（**离线限定**，不进实时回调） | 新写 [vocaledit Phase 2 P1-1] |
//! | [`vocal_refine`] | 本地声学边界精修器：±80 ms 窗内 VOP/起音/收音精修 + F0/HNR/置信度 + 换气分段 + ad-lib 检出（**离线限定**） | 新写 [ADR-0067] |
//! | [`vocal_timemap`] | 连续流式 timemap 人声对齐：单实例拉伸渲染 + VOP 锚定映射构造 + 门检 verdict（**离线限定**，不进实时回调） | 新写 [ADR-0067] |
//! | [`slicer`] | 音频切片：onset 检测切出片段 → tape 变速变调 / shift 移调 / stretch 拉伸 → 4/10 ms 淡入淡出（**离线限定**，不进实时回调） | 新写 [缺口分级 C 级 ②] |
//! | [`audio_clip_transform`] | 音频片段弹性拉伸 ＋ 音高移动：`signalsmith-stretch` 一次整段渲染（**离线限定**，不进实时回调） | 新写 [ARCH-DSP-004] |
//! | [`band_solo`] | 频段独奏监听滤波器：RBJ 二阶带通，中心取频段几何平均、Q 定带宽（−3 dB 点落频段两端），只滤监听总线 | 新写 [Songmap follow-ons (a)] |
//!
//! ## 规范来源 (Normative)
//!
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §3.2–§3.4 / §4.1
//!   （`ARCH-RT-001`、`ARCH-RT-003`、`ARCH-RT-004`、`ARCH-PDC-001`、`ARCH-DSP-001`）
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` §2.2
//! - `docs/ledger/legacy-reuse-audit.md` §2 复用纪律
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod audio_clip_transform;
pub mod band_solo;
pub mod block;
pub mod channel_strip;
pub mod clipper;
pub mod comb;
pub mod compressor;
pub mod convolution;
pub mod convolution_reverb;
pub mod convolution_stereo;
pub mod delay;
pub mod device_param;
pub mod drums;
pub mod envelope;
pub mod filter;
pub mod gate;
pub mod limiter;
pub mod loop_window;
pub mod loudness;
pub mod math;
pub mod meter;
/// 原生模态共振器核心（T-FIX-317）：四模型 + 噪声/mallet 激励 + 单共振器声部。
pub mod modal;
pub mod modulation;
pub mod noise;
pub mod noise_source;
pub mod oscillator;
pub mod oversample;
pub mod phase_align_auto;
pub mod polysynth;
pub mod reverb;
pub mod sample_delay;
pub mod sample_edit;
pub mod shaping;
pub mod slicer;
pub mod smoothing;
pub mod song_overview;
pub mod song_overview_report;
pub mod tape;
pub mod vocal_chunk;
// ⛔ T-FIX-258：本模块全仓零调用点，且 `ADR-0070` D1 明写不接它的神经后端 trait。
// 产品构建（含 release）**不编译**它；判据仍随 `cargo test -p yeban-dsp --lib` 跑。
#[cfg(test)]
mod vocal_key_detect;
pub mod vocal_per_note_eq;
#[cfg(test)]
mod vocal_pitch_route;
pub mod vocal_pitch_shift;
pub mod vocal_refine;
pub mod vocal_timemap;
pub mod voice_filter;

/// 采样率的合法性下限（Hz）。所有需要采样率的构造/配置入口都用它做钳制，
/// 以免调用方传 0 或负数时把系数算成 `NaN`/`inf` [ARCH-DSP-001]。
pub const MIN_SAMPLE_RATE: f32 = 1_000.0;
