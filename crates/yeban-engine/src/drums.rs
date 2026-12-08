//! **每轨鼓机音源**的引擎侧接线：把 `TrackV3.devices` 里的一台
//! [`DeviceKind::InternalInstrument`] 设备投影成音频线程可执行的**鼓机**
//! （`yeban_dsp::drums`）。[ARCH-RT-001, ARCH-RT-004, ARCH-DSP-001, ARCH-DET-001]
//!
//! 识别用的名字表（键位 `note_slot` / 可选键位 `extra_note_slot` /
//! 旋钮 `apply_kit_knob` 与诊断 `unknown_kit_param_names` /
//! `incomplete_drum_note_map` / `consumes_drum_param`）**不住这里**：
//! T-FIX-846 把它们下移到了 `crates/yeban-model/src/drums.rs`
//! （Round 261/273 的取向：共享件下移到轻量 crate，而不是加依赖；
//! 引擎保留 `pub use` 再导出，`DrumsParams::from_devices` 的行为一个字未变）。
//!
//! 本模块是本 crate 接线的**第 12 个、也是最后一个** `yeban_dsp` 模块名
//! （量法：`grep -rn 'use yeban_dsp' crates/yeban-engine/src`，只数真实
//! `use` / `pub use` 行；接线前 `drums` 在该目录里只命中 3 行注释）。
//!
//! ## 1. 规范出处（原文引用）
//!
//! | 出处 | 原文 |
//! | :--- | :--- |
//! | `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:110` | 鼓机电路建模 ➔ `crates/yeban-dsp/src/drums/`（808/909 模拟电路物理建模） |
//! | `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:710` | `yeban-dsp/` …纯数学 DSP 库 (真峰值限制器, SSL 压缩, 通道条, 808/909) |
//! | `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:411` | `\| **内部 DSP 拓扑调度** \| - \| **1.00 ms** \| 声部合成、通道条 EQ/压缩与 PDC 延迟线插入计算 \|` |
//!
//! ⚠ 上述三处**没有**给出：鼓机的复音数、参数表、**打击乐键位映射**、以及
//! "一台内置乐器设备如何声明自己是鼓机"。器件侧已把"规范未定义细节"登记为
//! 核实过的结论（`crates/yeban-dsp/src/drums/mod.rs` §1 与 §0.1 的 22 条未实现清单，
//! 其中第 15／16 条点名**没有工程持久化**与**没有引擎接线**）。本次接线因此必须
//! 自己声明两件语义（见 §4），并把它们登记为缺口（见 §7）。
//!
//! ## 2. 为什么是**新模块**，不是 `crate::insert` 的第三个字段
//!
//! [`crate::insert`] 是**效果器链**：`ChannelStrip::process_mono` 与 `Reverb::process`
//! 都是"把轨道已经合成好的单声道/立体声信号逐样本改写"的变换
//! （实时侧消费点 `crates/yeban-engine/src/rt.rs` 的 `strip.process_mono(...)` 与
//! `reverb.process(...)`）。鼓机**不是**这种形状：
//!
//! 1. 它的公共面是**触发 + 渲染**，没有 `process_*`
//!    （`crates/yeban-dsp/src/drums/mod.rs` 的 `trigger` / `render`）；
//! 2. 它的输入不是"上游的样本"，而是**带绝对样本位置的事件**（[`DrumHit::start_sample`]）；
//! 3. 插入链那一段**没有任何事件输入**（`rt.rs` 的 3a' 与 3a''' 只有
//!    `&mut track_scratch[..frames]`），把一台鼓机武装在那里 ⇒ 它永远收不到触发，
//!    而 `DrumMachine::render` 在无占用槽位时**逐位填 0 并返回**
//!    （`crates/yeban-dsp/src/drums/mod.rs`）⇒ 那是"接了线但不发声"的假接线。
//!
//! 因此鼓机的正确位置是**音源**：轨道自己的渲染那一步
//! （[`crate::synth::SynthEngine::render_track`]），在插入链**之前**
//! —— 与 `insert` 模块文档 §8.3 记的插入点（"轨道自己的渲染之后、逐轨电平与 PDC 之前"）
//! 正好形成上下游。
//!
//! ## 3. 投影规则（完全确定、无猜测）
//!
//! 1. 只看 [`DeviceKind::InternalInstrument`] 的设备（[`DeviceKind::InternalEffect`]
//!    是插入链的地盘；`External*` 由插件宿主负责）；`bypassed` 的设备整体忽略；
//! 2. 在**第一个**"键位映射完整"的设备上取值（规则见 3.1）；更早的、
//!    映射不完整的设备**不是来源** ⇒ 继续往下找；
//! 3. 参数名大小写不敏感（`to_ascii_lowercase` 后比较）；同一设备内同名参数**后者胜**；
//! 4. 未出现的音色字段保持 `yeban_dsp` 的设备默认值（[`DrumKitParams::DEFAULT`]）；
//! 5. 非有限值（`NaN`/`±∞`）：**音色字段**按器件默认值取（绝不把 `NaN` 放进快照）；
//!    而**五个键位名**只要有一个缺失或非有限 ⇒ 这台设备**整体不识别**
//!    （理由见 3.1）；
//! 6. 全部取值经 [`DrumKitParams::sanitised`] 钳到合法域 ⇒ 快照里存的就是
//!    音频线程将要用的那一份数。
//!
//! ### 3.1 为什么"五个键位名必须写全"（本模块最重要的一条）
//!
//! 鼓机是**触发式**器件：没有"哪个音符打哪个鼓件"这条映射，它一个音也发不出来。
//! 这条映射**不在工程数据里**：`crates/yeban-model/src/music.rs` 的 `MidiNote` 只有
//! `pitch` / `velocity` / `probability` / `ratchet` / `micro_timing_ticks` / `slide` /
//! `pitch_bend_curve` / `syllable` / `phonemes` —— **没有**鼓件、通道或键位映射字段；
//! 识别用的名字表本身住在 `crates/yeban-model/src/drums.rs`（T-FIX-846 自本模块
//! 下移 —— 名字表是共享词表，不是工程数据）。
//!
//! 于是只有两条路：**(a)** 在引擎里发明一张默认映射（例如通用 MIDI 打击乐键位），
//! **(b)** 要求工程把映射逐件写出来。本模块选 **(b)** ——
//! 理由是 AGENTS.md §6.4 第 4 条的口径（"未证的语义要登记，不要补齐"）：
//! 通用 MIDI 的键位表是外部的、可引用的标准，但"本工程用哪张表"是**工程语义**，
//! 引擎猜一个默认值会让"没写映射的工程"听起来像"写错映射的工程"。
//!
//! 这条规则的第二个作用与 `crate::insert` 模块文档 §4.1 的"**没写旋钮的级不执行**"
//! 同款：**没写全映射的设备不是鼓机** ⇒ 该轨照旧走复音合成器 ⇒ 既有工程**逐位不变**
//! （实测见 §6）。
//!
//! ⭐ **识别失败不再静默**（P2-3 修复）：上述"不识别"对**只写了部分键位**的设备是
//! 误伤面 —— 漏写一个键位的工程得不到任何提示，整轨静音而回执正常。本模块因此
//! 给出诊断读数 [`yeban_model::drums::incomplete_drum_note_map`]：区分"一个键位名都没写"（不是鼓机，
//! 诊断为 `None`）与"写了但没写全"（诊断逐条点名缺的键位名）。用户面落点在工具面：
//! `yeban_edit_notes` 的 `insertDevice` 解析期响亮拒绝（`incompleteDrumNoteMap`），
//! 渲染回执对存量工程给同名预警。识别规则本身（[`DrumsParams::from_devices`]）
//! **一个字未改** ⇒ 完整五键与无键位工程逐位不变。
//!
//! ### 3.2 已识别的名字（每项列出目标字段）
//!
//! 权威名单是 `crates/yeban-model/src/drums.rs` 的三张 match 表
//! （`note_slot` / `extra_note_slot` / `apply_kit_knob`，T-FIX-846 下移）；
//! 下表只作阅读索引，改名只改模型侧。
//!
//! | 目标字段 | 名字 |
//! | :--- | :--- |
//! | `kick_note` | `kick_note` |
//! | `snare_note` | `snare_note` |
//! | `closed_hat_note` | `closed_hat_note` |
//! | `open_hat_note` | `open_hat_note` |
//! | `clap_note` | `clap_note` |
//! | 可选键位（2026-11-18 新增 8 件） | `rim_note`、`tom_low_note`、`tom_mid_note`、`tom_high_note`、`crash_note`、`ride_note`、`cowbell_note`、`shaker_note`（**可选**：不写 = 该件无键位、不触发，不影响五键识别；写了但非有限 = 整台不识别，与五键同规则 5。识别名单在**独立的** `extra_note_slot`，不进 `note_slot` —— 仓内判据按源码钉 `note_slot` 恰为五名） |
//! | `kit.kick.*` | `kick_tune_hz`、`kick_glide_hz`、`kick_glide_s`、`kick_attack_s`、`kick_decay_s`、`kick_level`、`kick_pan` |
//! | `kit.kick_style` | `kick_style`（`0` = 经典、`>= 0.5` = Anatomy，见 [`KickStyle::from_f32`]） |
//! | `kit.anatomy.*` | `anatomy_softness`、`anatomy_click_amount`、`anatomy_tame_highs`、`anatomy_grit`、`anatomy_boom_to_where`、`anatomy_hit_skin`、`anatomy_rumble`、`anatomy_base_pitch_hz`、`anatomy_volume`、`anatomy_sub_mute`、`anatomy_sub_solo`、`anatomy_thump_mute`、`anatomy_thump_solo`、`anatomy_click_mute`、`anatomy_click_solo` |
//! | `kit.snare.*` | `snare_tone_hz`、`snare_tone_ratio`、`snare_tone_decay_s`、`snare_tone_level`、`snare_noise_highpass_hz`、`snare_noise_lowpass_hz`、`snare_noise_decay_s`、`snare_noise_level`、`snare_attack_s`、`snare_level`、`snare_pan` |
//! | `kit.hihat.*` | `hihat_base_hz`、`hihat_highpass_hz`、`hihat_lowpass_hz`、`hihat_attack_s`、`hihat_closed_decay_s`、`hihat_open_decay_s`、`hihat_level`、`hihat_pan` |
//! | `kit.clap.*` | `clap_highpass_hz`、`clap_lowpass_hz`、`clap_bursts`、`clap_burst_decay_s`、`clap_burst_spacing_s`、`clap_attack_s`、`clap_decay_s`、`clap_level`、`clap_pan` |
//! | `kit.tom.*` | `tom_tune_hz`、`tom_glide_hz`、`tom_glide_s`、`tom_attack_s`、`tom_decay_s`、`tom_level`、`tom_pan` |
//! | `kit.rim.*` | `rim_tone_hz`、`rim_noise_highpass_hz`、`rim_noise_lowpass_hz`、`rim_decay_s`、`rim_attack_s`、`rim_level`、`rim_pan` |
//! | `kit.shaker.*` | `shaker_highpass_hz`、`shaker_lowpass_hz`、`shaker_attack_s`、`shaker_decay_s`、`shaker_level`、`shaker_pan` |
//! | `kit.cowbell.*` | `cowbell_freq_a_hz`、`cowbell_freq_b_hz`、`cowbell_highpass_hz`、`cowbell_lowpass_hz`、`cowbell_attack_s`、`cowbell_decay_s`、`cowbell_level`、`cowbell_pan` |
//! | `kit.crash.*` | `crash_base_hz`、`crash_highpass_hz`、`crash_lowpass_hz`、`crash_attack_s`、`crash_decay_s`、`crash_level`、`crash_pan` |
//! | `kit.ride.*` | `ride_base_hz`、`ride_highpass_hz`、`ride_lowpass_hz`、`ride_attack_s`、`ride_decay_s`、`ride_level`、`ride_pan` |
//! | `kit.bass808.*` | `bass808_tune_hz`、`bass808_glide_hz`、`bass808_glide_s`、`bass808_attack_s`、`bass808_decay_s`、`bass808_level`、`bass808_drive`、`bass808_pan`（逐件＋侧链期 4 新增：独立 808 低音，键位名 `bass808_note` 进可选名单槽位 8；`bass808_drive` 为 T-DRUM-12 新增的软饱和驱动量，0 = 逐位不变） |
//! | `kit.master_level` | `master_level` |
//!
//! ⛔ **没有别名**，这是**刻意**的：`crates/yeban-dsp/src/drums/mod.rs` 的音色参数是
//! **逐件**的（4 套配方 × 各自的字段），单名（例如 `level`）会把四个鼓件混成一件。
//! 与 `crate::insert` 模块文档 §4.3 拒收 `filter_cutoff_hz` 同款：**一个名字只指一处**，
//! 歧义直接不认，而不是猜。
//!
//! ## 4. 两条**明说的**语义（本模块声明的，规范没有要求）
//!
//! ### 4.1 鼓机是**音源** ⇒ 该轨不再渲染复音合成器
//!
//! 一条轨**至多一件音源**。出现规则 3.1 的完整映射 ⇒ 这一轨的音源是鼓机，
//! [`crate::synth::SynthEngine::render_track`] **不**调用该槽的复音合成器
//! （否则每一记鼓都会叠上一个波表音）。这条取舍是**明说的**：一台既有
//! `cutoff_hz`（复音合成器）又有完整鼓机映射的设备链，引擎解析为**鼓机优先**，
//! 且这个组合被登记为缺口（§7 的 needs-3）。
//!
//! ⭐ **任务单 `#70` 起，"被忽略"变成可读的**（sfz-needs-3 的信号腿，⛔ 不改次序）：
//! `render_track` 每量子把"本槽武装了几件音源"写进
//! [`crate::synth::SynthEngine::armed_sources`]（复音恒在场 ⇒ 至少 1；鼓机 +1、
//! SFZ +1）⇒ 鼓机＋SFZ＋复音同轨读 `3`、[`crate::synth::SynthEngine::ignored_sources`]
//! 读 `2`。⚠ §7 的 `needs-3` 说的是**模型面**（"一台设备链里几件音源"该由谁裁），
//! 那一半仍未闭合；本信号只让**引擎侧的取舍**对用户可见。
//!
//! ### 4.2 一个音高只触发**一个**鼓件（映射碰撞的裁决）
//!
//! 两个鼓件写了同一个音高时，按 [`DrumVoice`] 的判别值顺序
//! （`kick` → `snare` → `closed_hat` → `open_hat` → `clap`）取**第一个**。
//! 这是全序、与平台无关 [ARCH-DET-001]，不是"任选一个"。
//!
//! ## 5. 实时分类（[ADR-0001 D32]）
//!
//! - **构造期**（控制线程，[`DrumsParams::from_devices`]）：字符串比较、`Vec` 扫描、
//!   `DrumKitParams::sanitised` 的钳制 —— 允许分配。
//! - **快照边界**（音频线程，每个修订一次）：[`DrumMachine::set_params`] 与
//!   [`DrumMachine::set_sample_rate`] 会重算在响槽位的包络系数与滤波器系数
//!   （`exp`/`tan` ⇒ 超越函数类）。两者都**不碰堆**（`DrumMachine` 是定长数组：
//!   `crates/yeban-dsp/src/drums/mod.rs` 的 `[Slot; SLOTS]`）—— 实测由
//!   `crates/yeban-engine/tests/synth_rt_zero_alloc.rs` 的鼓机场景钉住。
//! - **逐样本**（[`DrumMachine::trigger`] / [`DrumMachine::render`]）：整数相位推进、
//!   包络乘加、一阶递归、环形缓冲读写；**零分配、零锁、零 I/O、零日志**
//!   [ARCH-RT-001 / MUST-GATE-001]。
//!
//! ## 6. 默认口径：没有完整映射的工程**逐位不变**
//!
//! `EngineSnapshot::drums` 只收录**识别出鼓机**的轨道 ⇒ 其余工程的实时侧
//! **整段不执行**鼓机代码（不是"参数取成透明"）。实测（同一个夹具、同一台机器、
//! 接线**前**测得的字面读数，接线后由 `tests/drums_instrument.rs` 的 D0 原样重测）：
//!
//! | 夹具 | 帧数 | 非零样本 | 峰值 | 指纹（FNV-1a 64，逐位） |
//! | :--- | :--- | :--- | :--- | :--- |
//! | 两个音符、无设备链 | 2560 | 5052 | 0.5478619 | `0x71dca4dc55b44df5` |
//! | 两个音符、`cutoff_hz = 800` / `resonance = 0.3` | 2560 | 5052 | 0.32756245 | `0x6eee378072730521` |
//! | 两个音符、设备链只有 `kick_tune_hz` / `snare_tone_hz`（无映射） | 2560 | 5052 | 0.5478619 | `0x71dca4dc55b44df5` |
//!
//! ⭐ 第三行就是规则 3.1 的实测：**只写音色旋钮**的设备与"根本没有设备链"逐位同解。
//!
//! ## 7. 这是**临时形状**，并登记三条缺口
//!
//! 与 [`crate::synth::ToneParams`] / [`crate::insert`] 同族：`yeban-model` 补齐
//! "乐器参数 → 音频线程"的投影（`docs/ledger/engine-mix-notes.md` §8.2 的 **N5**）之后，
//! 本模块的投影部分应整体删除，只保留 `pub use` 与参数类型的再导出。
//!
//! | # | 缺口 | 为什么需要模型侧裁决 |
//! | :--- | :--- | :--- |
//! | needs-1 | **"这台设备是鼓机"的类型级信息**：`DeviceKind` 只有 `InternalInstrument` / `InternalEffect` / `External*`（`crates/yeban-model/src/project.rs:403`），没有鼓机档 | 今天的识别靠"五个键位名写全"这一条**名称约定**；类型级信息落下后这条约定删除 |
//! | needs-2 | **打击乐键位映射的形状**：`MidiNote` 没有鼓件/通道字段（见 §3.1） | 今天由工程在设备参数里逐件写出；模型若给出 `InstrumentDefinition` 的键位表，这条要求删除 |
//! | needs-3 | ⭐ **已闭合（任务单 `#96`，模型面）**：同轨多件音源的裁决 —— 模型层**不禁止**同一轨既有 `TrackV3.sampler` 又有会被本模块当鼓机的 `InternalInstrument` 设备 | ⭐ 裁决：本条自己的措辞「**模型若禁止这种组合，本条删除**」那一支**不成立** ⇒ **本条删除**（`DeviceKind` 四档无鼓机档；识别用的名字表住在 `yeban-model/src/drums.rs`，T-FIX-846 下移）。引擎侧的既有权衡**照旧**、且**明说它是引擎的裁决**：`鼓机 ＞ SFZ ＞ 复音`（§4.1），可读信号 [`SynthEngine::armed_sources`]／[`SynthEngine::ignored_sources`]（`sfz-needs-3` 的信号腿，判据 S20）。常驻判据：`crates/yeban-model/tests/track_multi_source_coexistence.rs` 的 `model_allows_a_track_to_hold_both_a_sampler_and_a_drum_shaped_instrument` ＋ `the_five_key_names_are_exactly_the_models_drum_recognition_names` |
//!
//! ## 8. 判据与注入
//!
//! 单元判据（本文件 `mod tests`）+ 端到端判据（`tests/drums_instrument.rs`）。
//! 注入 → 变红的实测记录写在提交的报告里。
//!
//! ⚠ 源码级判据 `engine_drums_module_has_no_second_drum_implementation` 对**本文件的
//! 注释**也生效：注释里不许出现被禁的实现记号（用 `concat!` 拼记号，理由与
//! `crate::insert` 的三条同款判据相同）。

use yeban_model::drums::{
    EXTRA_NOTE_SLOTS, NOTE_SLOTS, apply_kit_knob, extra_note_slot, note_from_f32, note_slot,
};
use yeban_model::{DeviceDefinition, DeviceKind};

// 鼓机的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/drums/mod.rs`）。
// 本模块只转发：器件 + 它的四个音色参数类型 + 音色身份 + 一次触发请求。
// 判据（`tests/drums_instrument.rs` 的 D2）按这些名字断言"引擎的鼓机**就是** dsp 的鼓机"
// （类型同一性）。
pub use yeban_dsp::drums::{
    ANATOMY_KICK_PRESETS, AnatomyKickCategory, AnatomyKickParams, AnatomyKickPreset, ClapParams,
    CowbellParams, CrashParams, DRUM_SLOTS, DrumHit, DrumKitParams, DrumMachine, DrumVoice,
    HiHatParams, KickParams, KickStyle, RideParams, RimParams, ShakerParams, SnareParams,
    TomParams,
};

// 识别表住在 `yeban-model`（T-FIX-846 下移）；引擎保留再导出，
// 既有调用方（`synth.rs`、本模块判据）一个字不用改。
pub use yeban_model::drums::{
    consumes_drum_param, incomplete_drum_note_map, unknown_kit_param_names,
};

/// 一台鼓机的**键位映射**：五个必备鼓件 + 八个可选鼓件各自的 MIDI
/// 音高（`0..=127`）。
///
/// 它**必须**由工程逐件写出（模块文档 §3.1）：引擎不发明默认键位。
/// 一个音高只触发一个鼓件，碰撞时的裁决见模块文档 §4.2。可选九件
/// （2026-11-18）不写就没有键位、不影响五键识别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrumNoteMap {
    /// 底鼓的音高。
    kick: u8,
    /// 军鼓的音高。
    snare: u8,
    /// 闭镲的音高。
    closed_hat: u8,
    /// 开镲的音高。
    open_hat: u8,
    /// 拍手的音高。
    clap: u8,
    /// 可选九件的音高（下标 = [`yeban_model::drums::extra_note_slot`] 的槽位序；
    /// `None` = 工程没给这件写键位）。
    extra: [Option<u8>; EXTRA_NOTE_SLOTS],
}

impl DrumNoteMap {
    /// 逐件给出音高（构造期；值域 `0..=127` 由 [`DrumsParams::from_devices`] 保证）。
    /// 可选九件默认无键位，用 [`Self::with_extra`] 逐件补。
    #[must_use]
    pub const fn new(kick: u8, snare: u8, closed_hat: u8, open_hat: u8, clap: u8) -> Self {
        Self {
            kick,
            snare,
            closed_hat,
            open_hat,
            clap,
            extra: [None; EXTRA_NOTE_SLOTS],
        }
    }

    /// 给一件**可选**鼓件设键位（构造期链式调用）。核心五件走
    /// [`Self::new`]，传核心五件到这里是无操作（它们的键位不可被
    /// 可选通道覆盖）。
    #[must_use]
    pub const fn with_extra(mut self, voice: DrumVoice, note: u8) -> Self {
        match voice {
            DrumVoice::Rimshot => self.extra[0] = Some(note),
            DrumVoice::TomLow => self.extra[1] = Some(note),
            DrumVoice::TomMid => self.extra[2] = Some(note),
            DrumVoice::TomHigh => self.extra[3] = Some(note),
            DrumVoice::Crash => self.extra[4] = Some(note),
            DrumVoice::Ride => self.extra[5] = Some(note),
            DrumVoice::Cowbell => self.extra[6] = Some(note),
            DrumVoice::Shaker => self.extra[7] = Some(note),
            DrumVoice::Bass808 => self.extra[8] = Some(note),
            _ => {}
        }
        self
    }

    /// 该音高触发哪个鼓件（`None` = 本映射里没有它 ⇒ 不触发）。
    ///
    /// 顺序：核心五件先（判别值顺序，模块文档 §4.2 的碰撞裁决），
    /// 然后可选九件按 [`yeban_model::drums::DRUM_EXTRA_NOTE_NAMES`] 的槽位序。
    #[must_use]
    pub const fn voice_for(&self, pitch: u8) -> Option<DrumVoice> {
        if pitch == self.kick {
            Some(DrumVoice::Kick)
        } else if pitch == self.snare {
            Some(DrumVoice::Snare)
        } else if pitch == self.closed_hat {
            Some(DrumVoice::ClosedHat)
        } else if pitch == self.open_hat {
            Some(DrumVoice::OpenHat)
        } else if pitch == self.clap {
            Some(DrumVoice::Clap)
        } else {
            let mut index = 0;
            while index < EXTRA_NOTE_SLOTS {
                if let Some(note) = self.extra[index]
                    && note == pitch
                {
                    return Some(EXTRA_VOICES[index]);
                }
                index += 1;
            }
            None
        }
    }

    /// 该鼓件的音高（[`Self::voice_for`] 的逆，碰撞时可能不成立 —— 见模块文档 §4.2）。
    /// 可选九件未写键位时返回 `0`（哨兵值：用 [`Self::extra_note_for`]
    /// 区分"键位是 0"与"没写"）。
    #[must_use]
    pub const fn note_for(&self, voice: DrumVoice) -> u8 {
        match voice {
            DrumVoice::Kick => self.kick,
            DrumVoice::Snare => self.snare,
            DrumVoice::ClosedHat => self.closed_hat,
            DrumVoice::OpenHat => self.open_hat,
            DrumVoice::Clap => self.clap,
            _ => match self.extra_note_for(voice) {
                Some(note) => note,
                None => 0,
            },
        }
    }

    /// 可选九件的键位（`None` = 没写；核心五件恒 `Some`）。
    #[must_use]
    pub const fn extra_note_for(&self, voice: DrumVoice) -> Option<u8> {
        match voice {
            DrumVoice::Kick => Some(self.kick),
            DrumVoice::Snare => Some(self.snare),
            DrumVoice::ClosedHat => Some(self.closed_hat),
            DrumVoice::OpenHat => Some(self.open_hat),
            DrumVoice::Clap => Some(self.clap),
            DrumVoice::Rimshot => self.extra[0],
            DrumVoice::TomLow => self.extra[1],
            DrumVoice::TomMid => self.extra[2],
            DrumVoice::TomHigh => self.extra[3],
            DrumVoice::Crash => self.extra[4],
            DrumVoice::Ride => self.extra[5],
            DrumVoice::Cowbell => self.extra[6],
            DrumVoice::Shaker => self.extra[7],
            DrumVoice::Bass808 => self.extra[8],
        }
    }

    /// 五个音高，顺序 = [`DrumVoice::ALL`]（诊断与判据用）。
    #[must_use]
    pub const fn as_array(&self) -> [u8; 5] {
        [
            self.kick,
            self.snare,
            self.closed_hat,
            self.open_hat,
            self.clap,
        ]
    }

    /// 底鼓音高。
    #[must_use]
    pub const fn kick(&self) -> u8 {
        self.kick
    }

    /// 军鼓音高。
    #[must_use]
    pub const fn snare(&self) -> u8 {
        self.snare
    }

    /// 闭镲音高。
    #[must_use]
    pub const fn closed_hat(&self) -> u8 {
        self.closed_hat
    }

    /// 开镲音高。
    #[must_use]
    pub const fn open_hat(&self) -> u8 {
        self.open_hat
    }

    /// 拍手音高。
    #[must_use]
    pub const fn clap(&self) -> u8 {
        self.clap
    }
}

/// 一台轨的**鼓机投影**：音色参数 + 键位映射（**引擎侧临时形状**，见模块文档 §7）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrumsParams {
    /// 音色参数（4 套配方 + 总线电平）。
    kit: DrumKitParams,
    /// 键位映射。
    notes: DrumNoteMap,
}

impl DrumsParams {
    /// 组装（判据与离线渲染器用；生产路径走 [`Self::from_devices`]）。
    #[must_use]
    pub fn new(kit: DrumKitParams, notes: DrumNoteMap) -> Self {
        Self {
            kit: kit.sanitised(),
            notes,
        }
    }

    /// 从模型层的设备链投影（**构造期**；规则见模块文档 §3）。
    ///
    /// `None` = 这条轨的设备链里**没有**一台键位映射完整的鼓机 ⇒ 实时侧整段跳过
    /// ⇒ 该轨的输出与接线前**逐位相同**（模块文档 §6）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition]) -> Option<Self> {
        for device in devices {
            // 规则 1：只看非旁通的内置乐器。
            if device.bypassed || device.kind != DeviceKind::InternalInstrument {
                continue;
            }
            if let Some(params) = Self::from_device(device) {
                return Some(params);
            }
        }
        None
    }

    /// 单台设备 → 鼓机投影（`None` = 映射不完整或一件已识别的名字都没有）。
    fn from_device(device: &DeviceDefinition) -> Option<Self> {
        let mut kit = DrumKitParams::DEFAULT;
        // 五个键位：`None` = 没写或写了非有限值 ⇒ 这台设备不是鼓机（规则 5）。
        let mut notes: [Option<u8>; NOTE_SLOTS] = [None; NOTE_SLOTS];
        // 可选九件：不写 = 无键位（不影响识别）；写了但非有限 = 与
        // 五键同规则 5，整台不识别（`extra_broken`）。
        let mut extra: [Option<u8>; EXTRA_NOTE_SLOTS] = [None; EXTRA_NOTE_SLOTS];
        let mut extra_broken = false;
        for param in &device.params {
            let name = param.name.to_ascii_lowercase();
            let value = param.value;
            if let Some(index) = note_slot(&name) {
                notes[index] = note_from_f32(value);
                continue;
            }
            if let Some(index) = extra_note_slot(&name) {
                match note_from_f32(value) {
                    Some(note) => extra[index] = Some(note),
                    None => extra_broken = true,
                }
                continue;
            }
            apply_kit_knob(&mut kit, &name, value);
        }
        if extra_broken {
            return None;
        }
        let mut notes = DrumNoteMap::new(notes[0]?, notes[1]?, notes[2]?, notes[3]?, notes[4]?);
        for (index, note) in extra.iter().enumerate() {
            if let Some(note) = note {
                notes = notes.with_extra(EXTRA_VOICES[index], *note);
            }
        }
        // 规则 6：快照里存的就是音频线程将要用的那一份数。
        Some(Self {
            kit: kit.sanitised(),
            notes,
        })
    }

    /// 音色参数。
    #[must_use]
    pub const fn kit(&self) -> DrumKitParams {
        self.kit
    }

    /// 键位映射。
    #[must_use]
    pub const fn notes(&self) -> DrumNoteMap {
        self.notes
    }
}

/// 可选槽位 → 鼓件（下标与 [`yeban_model::drums::DRUM_EXTRA_NOTE_NAMES`] 同序）。
const EXTRA_VOICES: [DrumVoice; EXTRA_NOTE_SLOTS] = [
    DrumVoice::Rimshot,
    DrumVoice::TomLow,
    DrumVoice::TomMid,
    DrumVoice::TomHigh,
    DrumVoice::Crash,
    DrumVoice::Ride,
    DrumVoice::Cowbell,
    DrumVoice::Shaker,
    DrumVoice::Bass808,
];
