//! 双振荡器减法复音合成器（器件化）[ARCH-RT-001, ARCH-RT-004, ARCH-DSP-001, ARCH-DET-001]。
//!
//! ## 0. 来源与归属：本模块**不是**第二份合成器实现
//!
//! 本模块的声部层逐条来自 `crates/yeban-engine/src/synth.rs`（上移前 **1449** 行，
//! 本机实测 `wc -l`）—— 也就是引擎**唯一**的那台复音合成器：
//! 定长声部池、整数相位累加、mip 波表线性插值、声部级四极梯形低通、ADSR，
//! 以及 [ARCH-RT-004] 的确定性窃取与 3 ms 指数淡出。裁决依据三处规范原文：
//!
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:111`
//!   —— "减法合成器 ➔ `crates/yeban-dsp/src/polysynth.rs`（双振荡器减法复音合成器）"；
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:347`
//!   —— 参考工程 A 含 "16 个 PolySynth 减法合成器"；
//! - `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:445`
//!   —— "纯 Rust 建模合成器 (PolySynth, GS-1, 808/909)"。
//!
//! 另外两处约束本模块形状的原文：
//!
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:383`（[ARCH-RT-004]）：
//!   "激活确定性声部窃取算法：优先窃取处于 Release 阶段尾部、振幅能量最低（<-60dBFS）
//!   或最早被触发的声音；"（窃取淡出时长见下方的**刻意偏离**）；
//! - `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:426`（[ARCH-DSP-001]）：
//!   "分配器对被偷取声部强制施加 5.0ms 升余弦窗 … 或五次多项式平滑窗快速淡出"。
//!
//! ## 1. 引擎侧只剩 `pub use`（"全仓不许有两份合成器实现"）
//!
//! `crates/yeban-engine/src/synth.rs` 现在只保留**调度**（`NoteSchedule` /
//! `ScheduledNote` / tick → 样本的构造期换算 / 轨道槽与游标）并把本器件再导出。
//! 与 `yeban-dsp::limiter` 上移的先例同形（`crates/yeban-engine/src/mixer.rs`
//! 只 `pub use` 限制器）。逐位一致的强度因此是构造性的：逐样本算式、运算顺序、
//! 状态初值都与上移前**同一串字符**。
//!
//! ## 2. 双振荡器：两个独立的相位累加器
//!
//! 规范（`:111`）要求**双振荡器**。上移前的引擎只有**一个**波表振荡器
//! （`Wavetable::from_recipe(HOLLOW)`，逐声部一份相位）。本模块把它扩成两条
//! 独立振荡器支路：各自一张波表（[`PolySynthTables`] 里的下标）、各自电平、
//! 各自以音分表示的失谐、各自 `u32` 相位累加器。
//!
//! ⚠ **默认只有一个在发声**：`PolySynthParams::default()` 的 `osc1` 是
//! `table 0 / level 1.0 / detune 0`，`osc2` 是 `level 0.0`（关）。
//! 关掉时第二条（`osc2`）支路的代码**一帧也不执行**（不是"乘 0 求和"）。
//! 这条规则首先是**性能与结构**上的保证：只开一条时，逐样本开销与上移前的
//! 单振荡器**完全相同**。它**不是**数值上的必要条件 —— 实测（报告里的注入 I6）：
//! 把 `if osc2_on` 去掉、恒做 `first + second`（`second = interp2 × 0.0 = +0.0`）
//! 之后，本 crate 的位模式判据与引擎的 5 个指纹**都没有改变**；唯一会变的是
//! `first` 恰为 `-0.0` 的情形（`-0.0 + 0.0 = +0.0`），本夹具没有构造出那个位模式。
//! ⇒ "引擎走默认参数时的输出与上移前逐位相同"由**整条算式的字面一致**保证（见 §0），
//! 不是靠这个分支。
//!
//! ## 3. 实时侧纪律（[ARCH-RT-001] / `MUST-GATE-001`）
//!
//! [`PolySynth::render`]（及其带音高探针的形态 [`PolySynth::render_with_pitch`]）
//! 与 [`PolySynth::note_on`] 是实时路径：
//!
//! | 禁令 | 本模块的做法 |
//! | :--- | :--- |
//! | 堆分配 | 声部池是 `[PolyVoice; VOICES]`（定长数组）；波表在 `new()` 之前建好 |
//! | 堆释放 | 声部状态是 `Copy` 值类型；没有 `Box`/`Vec`/`Rc` |
//! | 锁 | 器件自身没有任何锁，也不调用任何会加锁的东西 |
//! | 阻塞 I/O | 器件没有 I/O，也不打印 |
//! | 日志 | `render`/`note_on` 里没有 `println!`/`eprintln!`/`format!` |
//!
//! 运行期由 `crates/yeban-dsp/tests/polysynth_rt_zero_alloc.rs`（计数型全局分配器）
//! 钉住：10 000 个量子 × 每个量子 128 帧的窗口内 `allocations == 0`。
//!
//! ⚠ 波表**不**在 `set_params` / `note_on` 里重建：`Wavetable::from_recipe` 会分配
//! （9 级 × 2048 点 ≈ 72 KiB / 张）。因此波表库由调用方在**打开设备之前**
//! 建好（[`PolySynthTables::from_recipes`]），实时侧只读它。
//!
//! ## 4. 确定性（[ARCH-DET-001]）
//!
//! 1. **无随机源**：本模块不持有 RNG；波表内容在构造期由配方唯一确定；
//! 2. **状态少且只前向依赖**：每个声部的状态是 `u32` 相位、`f32` 包络电平、
//!    梯形滤波器的四个状态变量与几个整数；逐样本只读"上一帧的自己" ⇒
//!    与块切分**构造性无关**（判据：`determinism.rs` 的多种切分逐位比对）；
//! 3. **相位推进用整数**：`phase.wrapping_add(inc)` 无累积误差、不受 FTZ/DAZ 影响。
//!    浮点相位累加会在长音符上漂移，且漂移量取决于累加次数 —— 那正是非确定性的来源；
//! 4. **窃取选择是全序**：`(优先级, start_sample, 下标)` 三级比较，任何平台同解；
//! 5. ⭐ **音高网格的控制率运算**（`#311b`，§9）：每声部每 [`PITCH_UPDATE_SAMPLES`]
//!    个**音符局部**样本做一次 `exp2(cents/1200)`（libm）＋ 一次
//!    [`phase_increment`] 的 `f64` 乘除与 `round` ＋ 一次 [`crate::oscillator::level_for_freq`]
//!    （纯整数循环）⇒ 按 `ADR-0001` D32 属于**超越函数类（T）**，与
//!    `set_sample_rate` 的 `retune` 同一类；**逐样本路径仍然一次都没有**。
//!    网格锚在音符局部时间 ⇒ 与块切分**构造性无关**（§9 第 2 条）。
//!
//! ## 5. 与规范的一处**刻意偏离**（不改，登记）
//!
//! [ARCH-DSP-001]（`…AND_SYSTEM_DESIGN.md:426`）写的是 **5.0 ms 升余弦窗**；
//! 本模块用的是 [ARCH-RT-004] 的 **3 ms 指数淡出**（[`STEAL_RELEASE_SECONDS`]）。
//! 这不是本次上移引入的：上移前就是 3 ms，且 `crates/yeban-engine/tests/steal_fade.rs`
//! 的 S4 把 `144 帧 = 3 ms @48 kHz` 写成了**既有期望值**。
//! 本票遵守"既有判据不许弱化、期望值一个字不改" ⇒ 保持 3 ms，并把
//! 5 ms 升余弦登记为**未做**（引擎侧的 `light` 门禁与 CI 都读不到这条差异）。
//!
//! ## 6. 延迟上报（[ARCH-PDC-001]）
//!
//! [`PolySynth::latency_samples`] 恒为 **0 帧**。理由不是"没有观察到延迟"，
//! 而是本器件是**声源**、不是输入信号的处理器：
//!
//! 1. **没有前视缓冲**：`render` 的第 `i` 帧只依赖此刻的声部状态，
//!    不读任何未来的样本；
//! 2. **没有延迟线**：本模块不引用 `crate::delay`；
//! 3. **没有过采样往返**：本模块不引用 `crate::oversample`
//!    （[`LadderFilter`] 在基础采样率上直接跑，没有半带滤波器的群延迟）。
//!
//! 构造性依据（可对账，不是断言）：把同一个音符的 `start_sample` 从 `0` 移到
//! `P`，渲染结果恰是原结果**整体后移 `P` 帧**，且 `[0, P)` 全为 `0.0`。
//! 判据 `tests/polysynth_rt_zero_alloc.rs` 的
//! `a_delayed_trigger_shifts_the_waveform_by_exactly_the_trigger_offset` 钉住这条，
//! 同文件的 `the_reported_latency_is_the_zero_constant` 钉住读数；
//! `tests/polysynth_render.rs` 的 P3 另有"包络起振落在第 0 个块"这条既有读数。
//! ⚠ 上报口径的**唯一事实源**仍是模型层的 `DeviceDefinition::latency_samples`
//!（本成员是它的构造性依据，不改变任何输出）。
//!
//! ## 7. 采样率变化：**在响声部**一起重算（本轮补齐的成员）
//!
//! [`PolySynth::set_sample_rate`] 过去只重算两样东西：窃取淡出帧数与
//! **滤波器模板**（供此后触发的声部）。已经在响的声部**一样也不动** —— 而它们身上
//! 的采样率相关量有**四**处：两条振荡器的相位增量 `inc = freq / 采样率`、两条振荡器
//! 的 mip 级（`level_for` 是 `(频率, 采样率)` 的函数）、包络的三段系数、声部低通的
//! 系数。因此"设备采样率从 48 kHz 切到 96 kHz"会让在鸣的音符**以两倍频率回放**，
//! 而同一个 crate 里的 [`crate::drums::DrumMachine::set_sample_rate`] 对**在响槽位**
//! 做的是相反的事（重算系数、保留状态）。
//!
//! 现在 `set_sample_rate` 用 [`OscState::retune`] 把在响声部（含被窃取声部**挂起**的
//! 新音符：它的两条支路与那只包络）重算到新采样率上，重算用的是**触发路径的同一对函数**
//!（[`phase_increment`] 与 [`crate::oscillator::level_for_freq`]）⇒ 换采样率之后的
//! 在响声部与"在新采样率下同刻新触发的声部"在系数上**逐位相同**。相位、波表下标、
//! 增益、包络电平与阶段、滤波器状态、起止样本、淡出剩余**一个都不动**
//! ⇒ 换采样率不切断、不重触发在鸣的音符。
//!
//! ⚠ 两条明说的边界：① 音符的**时长**（`start_sample` / `end_sample` 是绝对样本位置）
//! 由调用方按当时的采样率折算，换采样率要由调用方重新投影，本器件只保证音高与系数；
//! ② 在响声部的滤波器系数用**调用时刻**的参数重算（细节与理由见
//! [`PolySynth::set_sample_rate`] 的文档第 2 条）。
//!
//! 运行期判据：`tests/polysynth_rt_zero_alloc.rs` 的观测窗口里现在夹着换采样率
//! （`allocations == 0`）；行为判据三条 —— 音高在 `tests/polysynth_render.rs` 的
//! `p10_a_sample_rate_change_keeps_the_sounding_pitch`，系数逐位对账与包络时标在
//! 本文件的 `a_sample_rate_change_retunes_the_sounding_voices` /
//! `a_sample_rate_change_keeps_the_envelope_time_scale`。
//!
//! ## 8. 窃取淡出之后的**常规释放**：挂起的新音符带自己那只包络（本轮补齐的成员）
//!
//! 软窃取（`steal_fade_frames != 0`，即默认路径）把新音符**挂起**在被窃取声部的
//! `pending` 上，淡出走完的那一帧才起音。过去那一帧做的是
//! `voice.env.reset(); voice.env.gate_on();` —— 复用**旧声部那只**包络。而旧声部的
//! release 已经被 [`Adsr::start_steal_fade`] 覆盖成 [`STEAL_RELEASE_SECONDS`]（3 ms）。
//! 于是"下一次松键时的释放"用的是 **3 ms**，而不是 patch 里配的
//! `PolySynthParams::release_s`（本机实测：`release_s = 0.5 s` 时，窃取臂的释放尾巴
//! **221** 帧、全新实例上同一音符 **36839** 帧，比值 **166.69**）。
//!
//! 同一个 crate 的 [`crate::drums::DrumMachine`] 没有这个问题：它的 `PendingHit` 带
//! 一整份**触发时造好**的 `Generator`（含四只包络），复用时
//! `Slot::arm` 直接把那份新状态装进槽位 ⇒ 旧一击被覆盖成 3 ms 的那只包络随旧
//! `Generator` 一起被丢弃。
//!
//! 现在 [`PendingNote`] 与它同形：多带一只 [`Adsr`]（[`PendingNote::env`]，
//! 由 [`PolySynth::env_for`] 在 `note_on` 里造好），淡出走完的那一帧
//! `voice.env = pending.env`。因此**空槽路径、硬窃取路径、软窃取路径**装的是
//! **同一份构造**的包络（`fresh_voice` 因此不再自己造包络：一次 `note_on` 只造
//! 一只，三条路径共用）。
//!
//! ⚠ 明说的边界：`note_on` 因此比过去多一次 `env_for`（含两次 `exp`），只在
//! **软窃取**那一条路径上；`note_on` 本来就是允许 `exp` 的触发路径
//!（空槽路径早就走 `env_for`）。逐样本的 `render` 路径**一次超越函数都没有加**。
//! 换采样率时挂起包络的系数一起重算（[`PolySynth::retune_sounding_voices`]），
//! 否则新音符的起振/释放时标会停在旧采样率上。
//!
//! 运行期判据：`tests/polysynth_rt_zero_alloc.rs`（窃取在窗口内反复发生 ⇒
//! 新分支的运行期零分配是被测的）；行为判据两条 —— 释放时标在
//! `a_stolen_voice_starts_its_new_note_with_the_configured_release`，
//! 挂起包络的换采样率重算在 `a_sample_rate_change_retunes_a_pending_note`。
//!
//! ## 9. ⭐ **音高随时间变化**：弯音曲线 ＋ 滑音（`#311b`，`ADR-0012` D4/D5/D9/D10）
//!
//! 本器件过去**没有音高输入口**：`inc` 在 `note_on` 里由 `resolve_osc` 算一次，
//! 之后只由 [`PolySynth::set_sample_rate`] 重算 ⇒ 一个音符的增量是常量。
//! 现在多一条**控制率**通道：
//!
//! | 环节 | 落点 |
//! | :--- | :--- |
//! | 曲线本体 | **不在器件里**（任意长 `Vec` 会破 `Copy`）：引擎的 `NoteSchedule::pitch_shapes` 旁表 |
//! | 身份 | [`PolyVoice::pitch_shape`]：`u16` 下标（[`NO_PITCH_SHAPE`] = 无），由 [`NoteEvent::with_pitch_shape`] 带进来 |
//! | 值 | [`PolySynth::render_with_pitch`] 的探针 `Option<&dyn Fn(u16, u64) -> f32>`（音符局部样本 → 音分），与引擎的 `cc` 探针同形 |
//! | 生效 | 每 [`PITCH_UPDATE_SAMPLES`]（**64**）个**音符局部**样本：`inc = phase_increment(level_freq × 2^(cents/1200))`，`level` 同步 |
//!
//! 五条明说的口径（每条都有判据）：
//!
//! 1. **相位连续**：网格只换 `inc`／`level`，相位仍是整数累加器 ⇒ 频率是阶梯、
//!    相位不跳（`pitch_updates_land_on_the_note_local_grid_*`）。
//! 2. **网格锚在音符、⛔ 不在调用块**：离线导出已提交的判据要求"64/128/256 帧
//!    三种切法 ⇒ 三个位级摘要必须相同"（`crates/yeban-render/src/engine_source.rs`）
//!    ⇒ 把网格钉在 `render` 的调用块上会推翻它（判据
//!    `the_pitch_grid_is_anchored_to_the_note_and_not_to_the_caller_block`）。
//! 3. **配对键不变**：`voice.freq_hz` 与 `osc.level_freq` **永不**被弯音改写
//!    ⇒ [`PolySynth::note_off`] 仍按 base 频率配对、`retune` 仍从 base 重算
//!    （判据 `note_off_pairs_by_the_base_frequency_while_the_note_is_bent`）。
//! 4. **窃取窗口冻结**：淡出分支在 `continue` 之前不调用音高更新 ⇒ 被窃取者的
//!    最后 3 ms 保持窃取前的 `inc`；新音符的形状**立刻**写进槽位（与
//!    `pending_freq_hz` 同一时机），提升点 `local == 0` 落进网格 ⇒ 用新曲线起振。
//! 5. **空 ⇒ 逐位不变**：没有形状的声部**一次探针调用都没有**，`pitch = None` 时
//!    整个分支不存在（判据 `an_empty_pitch_probe_is_bit_identical_to_plain_render`）。
//!
//! ⚠ 两条登记（⛔ 不声称）：
//!
//! - 换采样率时 [`OscState::retune`] 先把 `inc` 算回**未弯**值，最迟 64 样本
//!   （@48 kHz ≈ 1.33 ms）后由网格修正 —— 一段极短的音高毛刺；
//! - 控制率是 **0.75 kHz**（@48 kHz）：最陡的 1200 cents / 0.5 s ⇒ **3.2 cents/步**。
//!   听感未测（本机不跑人耳判据）。
//!
//! ## 10. ⭐ **全局 LFO**（`T-FIX-277`：`lfo_wave` / `lfo_rate_hz` / `lfo_depth` /
//! `lfo_target`）
//!
//! **作用域（本票的裁决，写进回执与文档）**：**每槽一份全局 LFO** ——
//! [`crate::oscillator`] 模块文档 §二"所有声部共用一个 LFO"的那一句，
//! 现在是真的：[`PolySynth`] 持一份 [`Lfo`] 状态，槽里所有声部共用它。
//! per-note 颤音（每声部一份 LFO）**不在**本票范围：那需要每声部一份状态，
//! 会动 [`PolyVoice`] 的尺寸钉（见 §9 的尺寸登记），且与"全局"这句来源文档冲突；
//! 如需 per-note 能力另立一票。
//!
//! | 环节 | 落点 |
//! | :--- | :--- |
//! | 状态 | [`PolySynth`] 持一份 [`Lfo`]（相位 + 上一值 + one-shot 标志，`Copy`） |
//! | 参数 | [`PolySynthParams::with_lfo`]：波形 / 速率（Hz）/ 深度 / 目标（互斥） |
//! | 推进 | 每**发声帧** [`Lfo::process`] 一次（复用现有 DSP，无第二份实现） |
//! | 应用 | 音高/截止走**绝对位置 64 样本网格**；振幅是逐样本乘数 |
//!
//! **量纲（`lfo_depth` 按目标解释）**：音高是**音分**（`0..=1200`，最多一个八度）；
//! 振幅是**线性增益分数**（渲染时再钳到 `0..=1`，乘数 `1 + depth × LFO 值`，
//! 钳到 `>= 0`）；截止频率是**八度**（渲染时再钳到 `0..=4`，
//! `cutoff × 2^(depth × LFO 值)`）。
//!
//! **逐位无损**：`depth == 0` 时推进与应用两个分支都不存在，`render` 与接线前
//! **逐位相同**（判据 `tests/polysynth_lfo.rs` 的 L1）；`depth > 0` 时：
//!
//! 1. **推进只看发声帧**：LFO 只在"本帧至少一个声部发声"时推进 ⇒ 推进量是
//!    "哪些绝对帧在发声"（音符排程的函数），与块切分无关；空渲染调用（early
//!    return）与块边界都不会让相位漂移（判据 L5/L6：64/128/256 三种切法逐位
//!    相同；先空渲染再触发与直接触发逐位相同）。
//! 2. **应用锚在绝对网格**：音高/截止只在 `now % 64 == 0` 的帧应用 ⇒ 逐样本路径
//!    不加超越函数（与 §9 的音高网格同一控制率 `0.75 kHz`）；淡出窗口内的声部
//!    不更新（旧音符的最后 3 ms 保持窃取前的状态）；`voice.freq_hz` /
//!    `osc.level_freq` **永不改写** ⇒ `note_off` 的配对键与 `retune` 仍是 base 频率。
//! 3. **弯音探针相加不覆盖**：有音高形状的声部，LFO 音分折进探针应用
//!    （`probe_cents + lfo_cents`，同一口子）；无形状的声部走绝对网格。
//! 4. **截止是系数重配置**：[`LadderFilter::configure`] 只写系数、不动状态 ⇒
//!    网格上重配置没有咔哒；共振/驱动取**当前**参数（与 `set_sample_rate` "在响
//!    声部的滤波器系数用调用时刻的参数重算"同一条纪律）。
//!
//! ⚠ 三条登记（⛔ 不声称）：
//!
//! - **快照边界改 LFO 参数时，在鸣声部保持最后一次网格弯音值直到重触发**
//!   （`depth → 0` / 换目标都一样）：与 `set_params` 不动在鸣声部滤波器系数
//!   同一条纪律 —— 快照参数只影响**新触发**的声部。有音高形状的声部不受影响
//!   （探针每 64 样本重算总音分，LFO 关掉后下一网格即回到纯探针值）。
//! - **截止目标要求滤波器启用**：旁通时滤波器一次也不调用，调制无处可落
//!   （读数仍可由 [`PolySynth::debug_lfo_cutoff_hz`] 读到）。
//! - **速率上限 `100 Hz`**：超过即钳住；`0.0` 是合法值（LFO 冻结在
//!   `shape(wave, 0)` 的常数值上，见 [`PolySynthParams::with_lfo`]）。
//!
//! **成本**：`depth > 0` 时每发声帧一次 [`Lfo::process`]（正弦含一次 `sinf`，
//! 其余波形是分支算术）＋ 每帧一次"有无发声声部"扫描（16 声部定长）；
//! `depth == 0` 时**零额外成本**（分支不存在）。运行期由
//! `tests/polysynth_rt_zero_alloc.rs` 的观测窗口钉住（零分配）。

use crate::MIN_SAMPLE_RATE;
use crate::envelope::{Adsr, AdsrStage, STEAL_RELEASE_SECONDS};
use crate::filter::LadderFilter;
use crate::math::exp2;
use crate::oscillator::{HOLLOW, Lfo, LfoWave, WaveRecipe, Wavetable};

/// 一个器件实例的**声部池容量**（复音上限），定长数组的长度。
///
/// 引擎侧的轨道槽用它作为"每轨复音数"（上移前是 `synth.rs` 的
/// `VOICES_PER_TRACK = 16`，值不变）。规格没有给出复音数；
/// `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:347` 的 "16 个 PolySynth"
/// 数是**实例数**（轨道数），不是每实例声部数 —— 本注释刻意区分这两件事。
pub const VOICES_PER_SLOT: usize = 16;

/// 相位小数的位宽：`u32` 相位里取最高的 12 位作线性插值的小数。
///
/// 12 位是"抖动可忽略、整数运算便宜"的折中：量化误差约 −72 dBFS，
/// 且**完全确定**（没有浮点相位累积）。
const FRAC_BITS: u32 = 12;

/// `1 / 2^FRAC_BITS`，可精确表示 ⇒ 该乘法是 IEEE 精确类。
const FRAC_SCALE: f32 = 1.0 / (1u32 << FRAC_BITS) as f32;

/// 一周期对应的定点相位数（`2³²`）。
const PHASE_ONE: f64 = 4_294_967_296.0;

/// 失谐的上界（音分）：±4 个八度。超出即钳制，非有限值按 0 取。
const MAX_DETUNE_CENTS: f32 = 4_800.0;

/// ⭐ **音高更新网格的步长（音符局部样本数）** —— `#311b`。
///
/// 弯音/滑音的 `phase_inc` 不是逐样本重算（那要在逐样本路径上做 `exp2`），
/// 而是每 `64` 个**音符局部样本**重算一次：
///
/// - 网格锚在**音符自己的起点**（`local = now − start_sample` 的 `local`），
///   ⛔ **不是**调用方的块边界。这一点是**必须**的：离线导出侧
///   （`crates/yeban-render/src/engine_source.rs`）已提交的判据是"同一个源用
///   64 / 128 / 256 帧三种切法渲染同一段总帧数 ⇒ 三个位级摘要**必须相同**"，
///   而"逐 `render` 调用重算"会让弯音音符的输出随块切分变化 ⇒ 直接推翻它。
/// - 相位**连续**：`phase` 仍是整数累加器，网格只换 `inc`（频率是阶梯，相位没有跳变）。
/// - 量化步长（算出来的数）：1200 cents / 0.5 s @48 kHz ⇒ `24000 / 64 = 375` 次更新
///   ⇒ 最陡处 **3.2 cents/步**（`0.75 kHz` 控制率）。
/// - 换采样率时 [`OscState::retune`] 先把 `inc` 算回**未弯**值，最迟 `64` 样本
///   （@48 kHz ≈ **1.33 ms**）后由本网格修正 —— 登记在模块文档 §8。
pub const PITCH_UPDATE_SAMPLES: u64 = 64;

/// ⭐ **全局 LFO 的调制网格步长（绝对样本数）** —— `T-FIX-277`.
///
/// 与 [`PITCH_UPDATE_SAMPLES`] 同一个数值（`64` ⇒ @48 kHz 控制率 `0.75 kHz`），
/// 但锚点不同：LFO 网格锚在**绝对位置**（`now % 64 == 0` 的帧），⛔ 不是音符局部
/// 时间 —— LFO 是**每槽一份**的全局状态（所有声部共用），它的相位只取决于
/// "哪些绝对帧在发声"，与"哪条音符在响"无关。锚在绝对位置 ⇒ 块切分不变性与
/// §9 的音高网格同一条论证（见模块文档 §10）。
pub const LFO_UPDATE_SAMPLES: u64 = 64;

/// 滤波器包络深度的上限（**八度**；⭐ `T-FIX-276`）：`cutoff × 2^(depth × 包络)`
/// 最多把截止频率推高 16 倍，与 LFO 的截止目标同一个上限。
pub const MAX_FILTER_ENV_DEPTH_OCTAVES: f32 = 4.0;

/// ⭐ **全局 LFO 的调制目标**（`T-FIX-277`）。
///
/// 三个目标共享同一个 `lfo_depth` 字段，量纲按目标解释（见
/// [`PolySynthParams::with_lfo`]）：音高是**音分**（`0..=1200`）、振幅是
/// **线性增益分数**（`0..=1`）、截止频率是**八度**（`0..=4`）。
/// 目标之间是**互斥**的：同一时刻只调一个目标（设备参数只有一个 `lfo_target` 键）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LfoTarget {
    /// 音高：`cents = lfo_depth × LFO 值`，经 [`OscState::bend_to`] 改相位增量。
    Pitch,
    /// 振幅：逐样本乘数 `1 + lfo_depth × LFO 值`（钳到 `>= 0`）。
    Amplitude,
    /// 截止频率：`cutoff × 2^(lfo_depth × LFO 值)`，经声部滤波器重配置。
    Cutoff,
}

impl LfoTarget {
    /// 按**设备参数下标**取目标（⭐ `T-FIX-277`：与 [`LfoWave::from_index`]
    /// 同口径，引擎侧先用取整口径把 `f32` 参数值化成下标）。
    ///
    /// `0` = 音高、`1` = 振幅，`2` 及以上 = 截止频率（越界下标钳到最后一档）。
    #[must_use]
    pub const fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Pitch,
            1 => Self::Amplitude,
            _ => Self::Cutoff,
        }
    }
}

/// 单条振荡器支路的设置（[`PolySynthParams`] 的一半）。
///
/// 全部取值在构造期钳制 ⇒ 逐样本路径上不出现 `NaN`/`inf`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OscSettings {
    table: usize,
    level: f32,
    detune_cents: f32,
}

impl OscSettings {
    /// 构造：`table` 是 [`PolySynthTables`] 里的波表下标（取值时按库长度钳制），
    /// `level` 钳到 `0.0..=1.0`（**非有限值 ⇒ `1.0`**，即该参数的默认值；
    /// 求"关掉"请显式传 `0.0` 或用 [`OscSettings::off`]），
    /// `detune_cents` 钳到 `±MAX_DETUNE_CENTS`（非有限值 ⇒ `0.0`）。
    ///
    /// 手写钳制（而不是 `f32::clamp`）是为了让它是 `const fn` ——
    /// [`PolySynthParams::new`] 要用它在常量上下文里建默认参数。
    /// "非有限值退回该参数的默认值"与 `ToneParams::new`、`Adsr::set_params`
    /// 的口径一致：非法输入绝不把 `NaN` 灌进逐样本路径。
    #[must_use]
    pub const fn new(table: usize, level: f32, detune_cents: f32) -> Self {
        let level = if level.is_finite() {
            if level < 0.0 {
                0.0
            } else if level > 1.0 {
                1.0
            } else {
                level
            }
        } else {
            1.0
        };
        let detune_cents = if detune_cents.is_finite() {
            if detune_cents < -MAX_DETUNE_CENTS {
                -MAX_DETUNE_CENTS
            } else if detune_cents > MAX_DETUNE_CENTS {
                MAX_DETUNE_CENTS
            } else {
                detune_cents
            }
        } else {
            0.0
        };
        Self {
            table,
            level,
            detune_cents,
        }
    }

    /// **关掉**这条支路（`level = 0`）。
    ///
    /// 关掉的支路在 [`PolySynth::render`] 里**一帧也不执行** ——
    /// 既不算波形也不推进相位。这条规则是**零开销**的保证（只开一条振荡器时
    /// 逐样本不碰第二条）；它**不是**数值上的必要条件，见模块文档 §2 的注入 I6。
    #[must_use]
    pub const fn off() -> Self {
        Self {
            table: 0,
            level: 0.0,
            detune_cents: 0.0,
        }
    }

    /// 波表下标（按库长度钳制后才生效）。
    #[must_use]
    pub const fn table(&self) -> usize {
        self.table
    }

    /// 电平（`0.0` = 关）。
    #[must_use]
    pub const fn level(&self) -> f32 {
        self.level
    }

    /// 失谐（音分）。
    #[must_use]
    pub const fn detune_cents(&self) -> f32 {
        self.detune_cents
    }

    /// 这条支路是否参与发声（`level != 0`）。
    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.level != 0.0
    }
}

impl Default for OscSettings {
    /// 默认：`table 0`、满电平、不失谐。
    fn default() -> Self {
        Self::new(0, 1.0, 0.0)
    }
}

/// 器件的**静态参数**：双振荡器 + 声部低通 + 振幅包络 + 全局 LFO（⭐ `T-FIX-277`）。
///
/// 参数只在快照边界或构造期写入，逐样本路径只读它。
/// 默认值刻意等于上移前 `synth.rs` 的硬编码音色
/// （`HOLLOW` 波表、旁通滤波器、5 ms 起音 / 80 ms 衰减 / 0.7 延音 / 50 ms 释放；
/// LFO 默认深度 `0` ⇒ 默认不调制，输出与接线前逐位相同）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolySynthParams {
    osc1: OscSettings,
    osc2: OscSettings,
    cutoff_hz: f32,
    resonance: f32,
    drive: f32,
    filter_bypass: bool,
    attack_s: f32,
    decay_s: f32,
    sustain: f32,
    release_s: f32,
    /// ⭐ 全局 LFO 的波形（`T-FIX-277`）。
    lfo_wave: LfoWave,
    /// ⭐ 全局 LFO 的速率（Hz；`T-FIX-277`）。
    lfo_rate_hz: f32,
    /// ⭐ 全局 LFO 的深度（`T-FIX-277`；量纲按目标解释，见 [`Self::with_lfo`]）。
    lfo_depth: f32,
    /// ⭐ 全局 LFO 的调制目标（`T-FIX-277`）。
    lfo_target: LfoTarget,
    /// ⭐ 滤波器包络的时间常数与电平（`T-FIX-276`；秒 / 秒 / 0..1 / 秒）。
    filter_env_attack_s: f32,
    /// ⭐ 滤波器包络的衰减时间（秒；`T-FIX-276`）。
    filter_env_decay_s: f32,
    /// ⭐ 滤波器包络的延音电平（0..1；`T-FIX-276`）。
    filter_env_sustain: f32,
    /// ⭐ 滤波器包络的释放时间（秒；`T-FIX-276`）。
    filter_env_release_s: f32,
    /// ⭐ 滤波器包络的深度（**八度**；`T-FIX-276`）：cutoff 乘 `2^(depth × 包络)`。
    filter_env_depth: f32,
}

impl PolySynthParams {
    /// 默认参数：单振荡器（`osc2` 关）、滤波器**旁通**、最小可用包络。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            osc1: OscSettings::new(0, 1.0, 0.0),
            osc2: OscSettings::off(),
            cutoff_hz: TONE_BYPASS_CUTOFF_HZ,
            resonance: 0.0,
            drive: 0.0,
            filter_bypass: true,
            attack_s: DEFAULT_ATTACK_SECONDS,
            decay_s: DEFAULT_DECAY_SECONDS,
            sustain: DEFAULT_SUSTAIN,
            release_s: DEFAULT_RELEASE_SECONDS,
            lfo_wave: LfoWave::Sine,
            lfo_rate_hz: DEFAULT_LFO_RATE_HZ,
            lfo_depth: DEFAULT_LFO_DEPTH,
            lfo_target: LfoTarget::Pitch,
            filter_env_attack_s: 0.0,
            filter_env_decay_s: 0.0,
            filter_env_sustain: 1.0,
            filter_env_release_s: 0.0,
            filter_env_depth: 0.0,
        }
    }

    /// 设置两条振荡器支路。
    #[must_use]
    pub const fn with_oscillators(mut self, osc1: OscSettings, osc2: OscSettings) -> Self {
        self.osc1 = osc1;
        self.osc2 = osc2;
        self
    }

    /// 设置声部低通（三个旋钮 + 旁通）。
    ///
    /// 钳制口径与引擎侧临时形状 `ToneParams::new` 逐条一致：
    /// 非有限截止频率 ⇒ `12 kHz`；共振与驱动 ⇒ `0.0..=1.0`；非有限 ⇒ `0.0`。
    /// `bypass` 为真时**渲染路径一次也不调用**滤波器（逐位恒等，不是"系数取透明"）。
    #[must_use]
    pub fn with_filter(mut self, cutoff_hz: f32, resonance: f32, drive: f32, bypass: bool) -> Self {
        self.cutoff_hz = if cutoff_hz.is_finite() {
            cutoff_hz
        } else {
            DEFAULT_CUTOFF_HZ
        };
        self.resonance = if resonance.is_finite() {
            resonance.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.drive = if drive.is_finite() {
            drive.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.filter_bypass = bypass;
        self
    }

    /// 设置振幅包络（秒 / 秒 / 0..1 / 秒）。
    ///
    /// 非有限值或负值退回该参数的默认值 —— 包络系数含 `exp`，
    /// 让非法输入穿过去会产生 `NaN` 包络，那是整条链路的静默死亡。
    #[must_use]
    pub fn with_envelope(
        mut self,
        attack_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
    ) -> Self {
        self.attack_s = positive_or(attack_s, DEFAULT_ATTACK_SECONDS);
        self.decay_s = positive_or(decay_s, DEFAULT_DECAY_SECONDS);
        self.sustain = if sustain.is_finite() {
            sustain.clamp(0.0, 1.0)
        } else {
            DEFAULT_SUSTAIN
        };
        self.release_s = positive_or(release_s, DEFAULT_RELEASE_SECONDS);
        self
    }

    /// 设置全局 LFO（⭐ `T-FIX-277`）。
    ///
    /// - `wave`：波形（[`LfoWave`]；正弦/三角/方波/锯齿）；
    /// - `rate_hz`：速率（Hz）。非有限或负值 ⇒ 默认 [`DEFAULT_LFO_RATE_HZ`]
    ///   （`5.0`）；钳到 `0.0 ..= 100.0`。`0.0` 是**合法值** = LFO 冻结在
    ///   `shape(wave, 0)` 那个常数值上（正弦/三角是 `0` ⇒ 无调制，方波是 `1` ⇒
    ///   恒定偏移），不是"没写"；
    /// - `depth`：深度，**量纲按 `target` 解释**：音高目标是**音分**
    ///   （`0..=1200`，即最多一个八度）；振幅目标是**线性增益分数**
    ///   （渲染时再钳到 `0..=1`）；截止频率目标是**八度**（渲染时再钳到
    ///   `0..=4`）。非有限或负值 ⇒ `0.0`（关）；钳到 `0.0 ..= 1200.0`。
    ///   `0.0` 是**合法值** = 关掉调制，渲染路径因此与接线前**逐位相同**
    ///   （判据 `tests/polysynth_lfo.rs` 的 L1）；
    /// - `target`：调制目标（[`LfoTarget`]；三者互斥，同一时刻只调一个）。
    ///
    /// ⚠ 本层**不**做"LFO 与滤波器旁通的联动"：截止频率目标只在滤波器**启用**时
    ///   才出声（旁通时滤波器一次也不调用，调制无处可落）；音高/振幅目标与
    ///   旁通无关。
    #[must_use]
    pub fn with_lfo(mut self, wave: LfoWave, rate_hz: f32, depth: f32, target: LfoTarget) -> Self {
        self.lfo_wave = wave;
        self.lfo_rate_hz = if rate_hz.is_finite() && rate_hz >= 0.0 {
            rate_hz.min(100.0)
        } else {
            DEFAULT_LFO_RATE_HZ
        };
        self.lfo_depth = if depth.is_finite() && depth >= 0.0 {
            depth.min(1200.0)
        } else {
            DEFAULT_LFO_DEPTH
        };
        self.lfo_target = target;
        self
    }

    /// 设置**滤波器包络**（⭐ `T-FIX-276`）：四个时间/电平 + 深度。
    ///
    /// 量纲：三个时间单位是**秒**（`0.0` 合法 = 立即到位）；`sustain` 是 `0..=1`
    /// 的包络电平；`depth` 是**八度**（渲染时钳到 `0..=4`，
    /// `cutoff × 2^(depth × 包络值)`），与 [`Self::with_lfo`] 的截止目标同一量纲同一上限。
    ///
    /// `depth == 0` 是**合法值** = 关掉滤波器包络：声部**不**推进第二只包络、
    /// 网格上**不**重配置滤波器 ⇒ 渲染路径与接线前**逐位相同**（判据
    /// `tests/polysynth_filter_env.rs` 的 f1）。
    ///
    /// ⚠ 与旁通的关系同 [`Self::with_lfo`] 的截止目标：滤波器旁通时一次也不
    /// `process`，包络无处可落（读数仍由 [`Self::filter_env_depth`] 等取值器给出）。
    #[must_use]
    pub fn with_filter_env(
        mut self,
        attack_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
        depth: f32,
    ) -> Self {
        self.filter_env_attack_s = positive_or(attack_s, DEFAULT_ATTACK_SECONDS);
        self.filter_env_decay_s = positive_or(decay_s, DEFAULT_DECAY_SECONDS);
        self.filter_env_sustain = if sustain.is_finite() {
            sustain.clamp(0.0, 1.0)
        } else {
            DEFAULT_SUSTAIN
        };
        self.filter_env_release_s = positive_or(release_s, DEFAULT_RELEASE_SECONDS);
        self.filter_env_depth = if depth.is_finite() && depth >= 0.0 {
            depth.min(MAX_FILTER_ENV_DEPTH_OCTAVES)
        } else {
            0.0
        };
        self
    }

    /// 滤波器包络的起振时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_attack_s(&self) -> f32 {
        self.filter_env_attack_s
    }

    /// 滤波器包络的衰减时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_decay_s(&self) -> f32 {
        self.filter_env_decay_s
    }

    /// 滤波器包络的延音电平（0..1；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_sustain(&self) -> f32 {
        self.filter_env_sustain
    }

    /// 滤波器包络的释放时间（秒；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_release_s(&self) -> f32 {
        self.filter_env_release_s
    }

    /// 滤波器包络的深度（八度；⭐ `T-FIX-276`）。
    #[must_use]
    pub const fn filter_env_depth(&self) -> f32 {
        self.filter_env_depth
    }

    /// 振荡器 1 的设置。
    #[must_use]
    pub const fn osc1(&self) -> OscSettings {
        self.osc1
    }

    /// 振荡器 2 的设置。
    #[must_use]
    pub const fn osc2(&self) -> OscSettings {
        self.osc2
    }

    /// 低通截止频率 (Hz)。
    #[must_use]
    pub const fn cutoff_hz(&self) -> f32 {
        self.cutoff_hz
    }

    /// 低通共振（0..1 旋钮值）。
    #[must_use]
    pub const fn resonance(&self) -> f32 {
        self.resonance
    }

    /// 低通驱动（0..1 旋钮值）。
    #[must_use]
    pub const fn drive(&self) -> f32 {
        self.drive
    }

    /// 低通是否旁通。
    #[must_use]
    pub const fn filter_bypass(&self) -> bool {
        self.filter_bypass
    }

    /// 起振时间（秒）。
    #[must_use]
    pub const fn attack_s(&self) -> f32 {
        self.attack_s
    }

    /// 衰减时间（秒）。
    #[must_use]
    pub const fn decay_s(&self) -> f32 {
        self.decay_s
    }

    /// 延音电平（0..1）。
    #[must_use]
    pub const fn sustain(&self) -> f32 {
        self.sustain
    }

    /// 释放时间（秒）。
    #[must_use]
    pub const fn release_s(&self) -> f32 {
        self.release_s
    }

    /// 全局 LFO 的波形（⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_wave(&self) -> LfoWave {
        self.lfo_wave
    }

    /// 全局 LFO 的速率（Hz；⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_rate_hz(&self) -> f32 {
        self.lfo_rate_hz
    }

    /// 全局 LFO 的深度（⭐ `T-FIX-277`；量纲按目标解释，见 [`Self::with_lfo`]）。
    #[must_use]
    pub const fn lfo_depth(&self) -> f32 {
        self.lfo_depth
    }

    /// 全局 LFO 的调制目标（⭐ `T-FIX-277`）。
    #[must_use]
    pub const fn lfo_target(&self) -> LfoTarget {
        self.lfo_target
    }
}

impl Default for PolySynthParams {
    fn default() -> Self {
        Self::new()
    }
}

/// 滤波旁通时的截止频率（Hz）。它不参与声音，只让字段在任何状态下都有确定值
/// （便于 `PartialEq` 与诊断）。与引擎侧临时形状 `ToneParams` 的取值一致。
const TONE_BYPASS_CUTOFF_HZ: f32 = 20_000.0;

/// 非有限截止频率的退回值（Hz）。
const DEFAULT_CUTOFF_HZ: f32 = 12_000.0;

/// 默认起振（秒）：5 ms 不咔哒。
const DEFAULT_ATTACK_SECONDS: f32 = 0.005;
/// 默认衰减（秒）：80 ms 衰减到延音。
const DEFAULT_DECAY_SECONDS: f32 = 0.08;
/// 默认延音电平。
const DEFAULT_SUSTAIN: f32 = 0.7;
/// 默认释放（秒）：50 ms 让"音符终点"在判据里可界。
const DEFAULT_RELEASE_SECONDS: f32 = 0.05;

/// 默认 LFO 速率（Hz；⭐ `T-FIX-277`）：`5.0` 是常见的颤音速率。
/// 深度默认 `0` 时它不参与声音，因此这个值只是"写了深度但没写速率"时的 fallback。
const DEFAULT_LFO_RATE_HZ: f32 = 5.0;
/// 默认 LFO 深度（⭐ `T-FIX-277`）：`0.0` = 关掉调制。
const DEFAULT_LFO_DEPTH: f32 = 0.0;

/// 非有限或非正值退回默认值。
#[must_use]
fn positive_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value >= 0.0 {
        value
    } else {
        fallback
    }
}

/// **波形库**：`PolySynth` 逐样本只读的一组 mip 波表。
///
/// # 为什么波表不在器件里
///
/// 一张 [`Wavetable`] 是 9 级 × 2048 点 `f32` ≈ **72 KiB**。引擎有 16 个轨道槽，
/// 若每个槽各建一份，代价是 16 倍（且 `Wavetable::from_recipe` 会**分配**）。
/// 更硬的理由是实时性：引擎在**音频线程**上应用快照，而波表构建会分配 ——
/// 因此波表必须在打开设备之前建好，运行期只读。库由调用方持有，
/// 器件按 [`OscSettings::table`] 的下标选取。
#[derive(Clone, Debug)]
pub struct PolySynthTables {
    tables: Vec<Wavetable>,
}

impl PolySynthTables {
    /// 按配方列表建库（**构造期**；会分配，绝不在实时路径上调用）。
    ///
    /// 空切片按内置 [`HOLLOW`] 建**一张**表：本器件在"零张表"上无法发声，
    /// 而"悄悄静音"比"按文档退回内置配方"更难排查。这条规则是显式的、确定性的。
    #[must_use]
    pub fn from_recipes(recipes: &[WaveRecipe]) -> Self {
        let tables: Vec<Wavetable> = if recipes.is_empty() {
            vec![Wavetable::from_recipe(HOLLOW)]
        } else {
            recipes
                .iter()
                .map(|recipe| Wavetable::from_recipe(recipe))
                .collect()
        };
        Self { tables }
    }

    /// 库里的波表张数（恒 ≥ 1）。
    #[must_use]
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    /// 库是否为空（恒为 `false`；存在只为满足 `len`/`is_empty` 配对约定）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// 某张表的 mip 级数（诊断用）。
    #[must_use]
    pub fn level_count(&self, table: usize) -> usize {
        self.wavetable(table).level_count()
    }

    /// 某个回放频率在某张表上应选的 mip 级号（越界下标钳到最后一张表）。
    #[must_use]
    pub fn level_for(&self, table: usize, freq_hz: f32, sample_rate: f32) -> usize {
        self.wavetable(table).level_for(freq_hz, sample_rate)
    }

    /// 只读访问某张表某一级的原始采样（离线分析与判据用）。
    #[must_use]
    pub fn samples(&self, table: usize, level: usize) -> &[f32] {
        self.wavetable(table).level_samples(level)
    }

    /// 越界下标钳制（`tables` 恒非空 ⇒ 不会 panic）。
    #[must_use]
    fn wavetable(&self, table: usize) -> &Wavetable {
        &self.tables[table.min(self.tables.len().saturating_sub(1))]
    }
}

/// 一次**音符触发请求**（构造期或控制侧组装；实时侧只读）。
///
/// `freq_hz` 与 `gain` 由调用方给出（引擎侧的 tick → 样本换算与增益投影在
/// `crate::snapshot` 完成）；相位定标是**合成器的不变量**，因此
/// `phase_inc` 由本模块的 [`phase_increment`] 从 `freq_hz`/`sample_rate` 推出，
/// 不让每个调用点各自记住 `2³²`。
///
/// ## ⭐ `pitch_shape`：音高**随时间**变化的那条通道（`#311b`）
///
/// 本结构只带**形状下标**，⛔ 不带曲线本身：曲线是任意长的 `Vec`，塞进来会破
/// `Copy`，而 `NoteEvent` 在实时触发路径上逐音符拷贝。曲线的**值**由
/// [`PolySynth::render_with_pitch`] 的**探针**在控制率上求值
/// （`Option<&dyn Fn(u16, u64) -> f32>`，与引擎的 `cc` 探针同形）。
///
/// - [`NO_PITCH_SHAPE`]（`u16::MAX`）= 本音符没有形状 ⇒ ⛔ 一次探针调用都不发生；
/// - 下标越界由探针自己返回 `0`（防 `panic`，见引擎的 `NoteSchedule::cents_at`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteEvent {
    start_sample: u64,
    end_sample: u64,
    freq_hz: f32,
    gain: f32,
    /// ⭐ 音高形状下标（`#311b`）；[`NO_PITCH_SHAPE`] = 无。
    pitch_shape: u16,
}

/// ⭐ **没有音高形状**（`#311b`）：`NoteEvent::new` 的默认值，也是空槽声部的哨兵。
///
/// 取值 `u16::MAX` 而不是 `0`：`0` 是一个**合法的**旁表下标，用它当哨兵会让
/// "第 0 条曲线"与"没有曲线"混为一谈。
pub const NO_PITCH_SHAPE: u16 = u16::MAX;

impl NoteEvent {
    /// 组装一次触发请求。非有限 `gain` ⇒ `0.0`（绝不把 `NaN` 灌进声部）。
    ///
    /// 音高形状默认 [`NO_PITCH_SHAPE`]（= 无弯音/滑音）⇒ 本构造的既有 48 个调用点
    /// **一个字都不用改**，且输出逐位不变。
    #[must_use]
    pub fn new(start_sample: u64, end_sample: u64, freq_hz: f32, gain: f32) -> Self {
        Self {
            start_sample,
            end_sample,
            freq_hz,
            gain: if gain.is_finite() { gain } else { 0.0 },
            pitch_shape: NO_PITCH_SHAPE,
        }
    }

    /// ⭐ 给本音符挂一个**音高形状下标**（`#311b`；构造期/控制侧调用）。
    #[must_use]
    pub const fn with_pitch_shape(mut self, shape: u16) -> Self {
        self.pitch_shape = shape;
        self
    }

    /// ⭐ 本音符的音高形状下标（[`NO_PITCH_SHAPE`] = 无）。
    #[must_use]
    pub const fn pitch_shape(&self) -> u16 {
        self.pitch_shape
    }

    /// 起点（绝对样本位置）。
    #[must_use]
    pub const fn start_sample(&self) -> u64 {
        self.start_sample
    }

    /// 终点（绝对样本位置，开区间）。
    #[must_use]
    pub const fn end_sample(&self) -> u64 {
        self.end_sample
    }

    /// 回放频率 (Hz)。
    #[must_use]
    pub const fn freq_hz(&self) -> f32 {
        self.freq_hz
    }

    /// 逐样本增益。
    #[must_use]
    pub const fn gain(&self) -> f32 {
        self.gain
    }
}

/// 相位增量：`freq_hz / sample_rate` 的一周期 = `2³²` 定标。
///
/// - `inc == 0` 会让声部永久停在相位 0（静音）⇒ 钳到下界 1；
/// - 上界钳到 `u32::MAX`（频率 ≥ `sample_rate` 时回绕成"每样本整周期"）；
/// - 非有限 `freq_hz` ⇒ 0（再钳到 1）；`sample_rate` 非法 ⇒ 按 48 kHz 算。
///
/// 一次 `f64` 乘除 + `round`：这一步**不在**逐样本路径上（每次触发一次），
/// `round` 本身是 IEEE 精确类（`ADR-0001` D32 §1）。
#[must_use]
pub fn phase_increment(freq_hz: f32, sample_rate: f32) -> u32 {
    let sample_rate = if sample_rate.is_finite() && sample_rate >= 1.0 {
        f64::from(sample_rate)
    } else {
        48_000.0
    };
    let freq_hz = if freq_hz.is_finite() {
        f64::from(freq_hz).max(0.0)
    } else {
        0.0
    };
    let increment = (freq_hz / sample_rate * PHASE_ONE).round();
    if !increment.is_finite() || increment < 1.0 {
        return 1;
    }
    if increment >= f64::from(u32::MAX) {
        return u32::MAX;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let increment = increment as u32;
    increment.max(1)
}

/// 窃取淡出的帧数：`STEAL_RELEASE_SECONDS`（3 ms）× 采样率。
///
/// 上限 0.5 s（采样率异常大时也不会把声部卡死几秒），下限 1 帧
/// （0 帧就是硬窃取 —— 那正是要消灭的行为，但它必须可注入 ⇒
/// [`PolySynth::set_steal_fade_frames`] 可以把它覆盖成 0）。
#[must_use]
pub fn steal_fade_frames_for(sample_rate: f32) -> u32 {
    if !sample_rate.is_finite() || sample_rate <= 0.0 {
        return 1;
    }
    let frames = (STEAL_RELEASE_SECONDS * sample_rate).round();
    if !frames.is_finite() || frames <= 0.0 {
        return 1;
    }
    if frames >= 0.5 * sample_rate {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let capped = (0.5 * sample_rate) as u32;
        return capped.max(1);
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let frames = frames as u32;
    frames.max(1)
}

/// 一条振荡器支路的逐声部状态。
#[derive(Clone, Copy, Debug)]
struct OscState {
    /// 整数相位（一周期 = `2³²`）。
    phase: u32,
    /// 每样本相位增量。
    inc: u32,
    /// 波表下标。
    table: usize,
    /// mip 级（触发时由频率选出）。
    level: usize,
    /// 这一支路的**回放频率**（Hz）＝ `NoteEvent::freq_hz × 失谐比`。
    ///
    /// 它是 `inc` 与 `level` 的唯一自变量，因此在触发时算一次并**留着**：
    /// 采样率变化时 [`OscState::retune`] 用它把两者一起重算到新采样率上
    /// （见 [`PolySynth::set_sample_rate`]）。留着它是**必需**的 ——
    /// [`NoteEvent`] 只在触发那一帧经过 `note_on` 的手里，`PolyVoice` 不持有它。
    level_freq: f32,
    /// 逐样本增益（= `OscSettings::level`）。
    gain: f32,
}

impl OscState {
    const IDLE: Self = Self {
        phase: 0,
        inc: 1,
        table: 0,
        level: 0,
        level_freq: 0.0,
        gain: 0.0,
    };

    /// 把本支路的**采样率相关量**重算到 `sample_rate`。
    ///
    /// **只动** `inc` 与 `level`：相位、波表下标、增益、以及声部上的其余状态
    /// （包络电平与阶段、起止样本、淡出剩余）一个比特都不碰 —— 换采样率不许切断
    /// 在鸣的音符（与 [`PolySynth::set_params`] 同一条纪律）。
    ///
    /// 重算的两个式子与触发路径 [`resolve_osc`] 用的是**同两个函数**
    /// （[`phase_increment`] 与 [`crate::oscillator::level_for_freq`]），因此
    /// "换采样率之后的在响声部"与"在新采样率下同刻新触发的声部"在 `inc` 与 `level`
    /// 上**逐位相同**（判据 `a_sample_rate_change_retunes_the_sounding_voices`）。
    ///
    /// **逐样本零分配**：两次纯标量计算，不经堆 [ARCH-RT-001]。
    fn retune(&mut self, sample_rate: f32) {
        self.inc = phase_increment(self.level_freq, sample_rate);
        self.level = crate::oscillator::level_for_freq(self.level_freq, sample_rate);
    }

    /// ⭐ 把本支路**弯到 `cents` 音分**（`#311b`；控制率调用，每
    /// [`PITCH_UPDATE_SAMPLES`] 个音符局部样本一次）。
    ///
    /// 只动 `inc` 与 `level` —— 与 [`Self::retune`] 同一对口子，理由相同：相位/波表/
    /// 增益一个比特都不碰，因此**相位连续**（频率换挡、相位不跳）。
    ///
    /// - 以 `level_freq`（＝ `freq_hz × 失谐比`，**未弯**）为基准 ⇒ 失谐与弯音**相乘**、
    ///   ⛔ 不是相加；`level_freq` 自己**永远不被改写**（`note_off` 的配对键与
    ///   换采样率的 [`Self::retune`] 都依赖它保持 base 值）。
    /// - 非有限/非正倍率 ⇒ **保留原 `inc`**（绝不把 `NaN` 变成频率）；
    ///   `cents` 的有限性由探针负责（引擎侧只做 `+ ×` 与 `ease`）。
    fn bend_to(&mut self, cents: f32, sample_rate: f32) {
        let ratio = crate::math::exp2(cents / 1_200.0);
        if !(ratio.is_finite() && ratio > 0.0) {
            return;
        }
        let freq = self.level_freq * ratio;
        self.inc = phase_increment(freq, sample_rate);
        self.level = crate::oscillator::level_for_freq(freq, sample_rate);
    }
}

/// 一个**已挂起**的新音符：窃取淡出走完的那一帧才启用。
///
/// 它带**整份起音状态**：两条振荡器支路 ＋ 一只**在触发那一刻新造的包络**
/// （[`PendingNote::env`]）。这与 [`crate::drums`] 的 `PendingHit` 带整份
/// `Generator` 是同一条纪律，理由也一样：被窃取声部身上那只包络已经被
/// [`Adsr::start_steal_fade`] 改成 **3 ms** 释放，**复用**它当新音符的包络，
/// 等于让"窃取用的 3 ms 淡出"变成新音符的**常规释放**（本机实测：同一个音符
/// 在窃取臂上释放 **221** 帧、在全新实例上 **36839** 帧，比值 **166.69**）。
#[derive(Clone, Copy, Debug)]
struct PendingNote {
    start_sample: u64,
    end_sample: u64,
    gain: f32,
    /// ⭐ **请求频率**（＝ `NoteEvent::freq_hz`，⭐ 不带失谐）⇒ 供 [`PolySynth::note_off`]
    /// **精确**配对（⛔ 不用 `osc1.freq`，⭐ 那一支路带失谐 ⇒ 反查有歧义）。
    freq_hz: f32,
    osc1: OscState,
    osc2: OscState,
    /// 新音符的包络：由 [`PolySynth::env_for`] 在 `note_on` 里造好（已 `gate_on`、
    /// 电平 `0`），与 [`PolySynth::fresh_voice`] 给空槽装的那一只**同一份构造**。
    env: Adsr,
    /// ⭐ 新音符的**滤波器包络**（`T-FIX-276`）：与 `env` 同一帧 `gate_on`，
    /// 由 [`PolySynth::filter_env_for`] 造好；提升点原样搬进声部。
    filter_env: Adsr,
}

/// 一个声部的全部状态。
#[derive(Clone, Copy, Debug)]
struct PolyVoice {
    active: bool,
    osc1: OscState,
    osc2: OscState,
    /// 逐样本增益（力度 × 轨道音量，构造期算好）。
    gain: f32,
    /// ⭐ **请求频率**（触发时记下）⇒ [`PolySynth::note_off`] 按它配对。
    ///
    /// ⚠ 淡出窗口内它**仍然是**被窃取者的频率（⭐ 触发时写下、⭐ 窃取时**不**改写、
    /// ⭐ 直到提升点才换成新音符的）—— ⭐ 这是**有意的**：⭐ 窗口里"⭐ 指向旧频率的
    /// 释放"必须照旧作用于**被窃取者**（⭐ 槽位此刻宣称的就是它）；⭐ 指向**新**频率
    /// 的释放走 [`Self::pending_freq_hz`] 那一支路。
    freq_hz: f32,
    /// 起点（绝对样本位置）。
    start_sample: u64,
    /// 终点（绝对样本位置）。
    end_sample: u64,
    env: Adsr,
    /// ⭐ 声部的**滤波器包络**（`T-FIX-276`）：与 `env` 同一帧 `gate_on/gate_off`；
    /// 只在深度 `> 0` 且滤波器启用时推进。
    filter_env: Adsr,
    /// 声部级四极低通（旁通时**不**被调用）。
    filter: LadderFilter,
    /// 本声部是否处于"窃取淡出"窗口内（>0 表示还剩多少帧）。
    fade_remaining: u32,
    /// 是否有**已挂起的新音符**（淡出走完立刻起音）。
    pending: Option<PendingNote>,
    /// ⭐ 挂起音符的**请求频率**（＝ [`PendingNote::freq_hz`]）：窃取那一刻从
    /// `pending` 抄一份到声部上，⭐ 让淡出窗口内到达的 `NoteOff` 能**在提升之前**
    /// 就认出挂起音符（见 [`PolySynth::note_off`] 的第二支路）。
    ///
    /// ⚠ **哨兵是 `f32::NAN`**：空槽、[`Self::IDLE`]、以及空槽路径
    /// （[`PolySynth::fresh_voice`]）装的声部都用它。⭐ 与 `NaN` 的 `==` **恒为假**
    /// （IEEE 754 的 `NaN != NaN`）⇒ ⭐ 这些声部的 `pending_freq_hz == freq_hz`
    /// 永远不成立 ⇒ ⛔ 不会被第二支路误命中（⭐ 即使 `freq_hz` 本身也是 `NaN`）。
    pending_freq_hz: f32,
    /// ⭐ **挂起音符已经收到过指向它的释放**：⭐ 淡出窗口内来的 `NoteOff` 落在
    /// `pending` 上（⭐ 此刻槽位仍宣称**被窃取者**的频率 ⇒ `note_off` 的第一支路
    /// 匹配不到它），⭐ 记在这里；⭐ 提升点见它为 `true` 就补一次
    /// [`Adsr::gate_off`] ⇒ ⭐ 新音符不会带着 `gate` 一直发声。
    pending_released: bool,
    /// ⭐ **音高形状下标**（`#311b`；[`NO_PITCH_SHAPE`] = 无弯音/滑音）。
    ///
    /// ⚠ **它长在声部上、⛔ 不在 [`PendingNote`] 上**：`PendingNote` 现在**恰好**
    /// 是 `128` 字节（字段和就是 128，没有可用的 padding），加一个 `u16` 会把
    /// `Option<PendingNote>` 从 `128` 撑到 `136`，进而把本结构从 `296` 撑到 `304`
    /// （实测，见判据 `the_voice_size_is_pinned_after_adding_the_requested_frequency`）。
    /// 而本结构有**尾部 2 字节 padding**（字段和 294 ⇒ 296）⇒ `u16` 放进来
    /// **零增长**（实测 `296`）。
    ///
    /// 被窃取时新音符的形状**立刻**写到这里（与 `pending_freq_hz` 同一时机），
    /// 但**淡出窗口内不做音高更新**（`render` 的淡出分支在 `continue` 之前就把
    /// 旧音符的 `inc` 留在原处）⇒ 旧音符的最后 3 ms 保持窃取前的频率，
    /// ⛔ 不会误用新音符的曲线。
    pitch_shape: u16,
}

impl PolyVoice {
    const IDLE: Self = Self {
        active: false,
        osc1: OscState::IDLE,
        osc2: OscState::IDLE,
        gain: 0.0,
        freq_hz: 0.0,
        start_sample: 0,
        end_sample: 0,
        env: Adsr::new(),
        filter_env: Adsr::new(),
        filter: LadderFilter::new(),
        fade_remaining: 0,
        pending: None,
        pending_freq_hz: f32::NAN,
        pending_released: false,
        pitch_shape: NO_PITCH_SHAPE,
    };

    /// 推进两条在用的振荡器支路的相位。
    #[inline]
    fn advance(&mut self, osc2_on: bool) {
        self.osc1.phase = self.osc1.phase.wrapping_add(self.osc1.inc);
        if osc2_on {
            self.osc2.phase = self.osc2.phase.wrapping_add(self.osc2.inc);
        }
    }

    /// ⭐ 在**音符局部**网格点上把两条支路弯到 `cents`（`#311b`）。
    ///
    /// 局部时间 `local = now − start_sample` 由调用方算（`now >= start_sample`
    /// 已由 `render` 的循环头保证）。相位与包络一个比特都不碰 ⇒ 相位连续。
    #[inline]
    fn apply_pitch(&mut self, cents: f32, sample_rate: f32) {
        self.osc1.bend_to(cents, sample_rate);
        self.osc2.bend_to(cents, sample_rate);
    }
}

/// 窃取优先级：`0` = 正在释放（或已低于 −60 dBFS），`1` = 仍在持续发声。
///
/// 数字小者优先被窃取。−60 dBFS ≈ `0.001` 是 [ARCH-RT-004] 原文给的阈值。
#[must_use]
fn steal_priority(voice: &PolyVoice) -> u8 {
    let releasing = matches!(voice.env.stage(), AdsrStage::Release);
    if releasing || voice.env.value() < 0.001 {
        0
    } else {
        1
    }
}

/// 按 `u32` 定点相位在某一级波表上做线性插值。
///
/// `phase < 2³²` ⇒ `index < len`：整数乘 + 右移代替除法，且对任意 `len`
/// （不要求 2 的幂）都正确。末端回绕用一次比较代替取模（整数，精确）。
#[inline]
#[must_use]
fn interpolate(samples: &[f32], phase: u32) -> f32 {
    let len = samples.len();
    let scaled = u64::from(phase) * len as u64;
    let index = (scaled >> 32) as usize;
    let first = samples[index];
    let next = index + 1;
    let second = samples[if next == len { 0 } else { next }];
    let fraction = ((scaled & 0xFFFF_FFFF) >> (32 - FRAC_BITS)) as f32 * FRAC_SCALE;
    first + (second - first) * fraction
}

/// 本帧的振荡器和：`osc2` 关时**只算 `osc1`**（零开销；数值上的强度见模块文档 §2）。
#[inline]
#[must_use]
fn oscillator_sample(tables: &PolySynthTables, voice: &PolyVoice, osc2_on: bool) -> f32 {
    let first = interpolate(
        tables.samples(voice.osc1.table, voice.osc1.level),
        voice.osc1.phase,
    ) * voice.osc1.gain;
    if osc2_on {
        let second = interpolate(
            tables.samples(voice.osc2.table, voice.osc2.level),
            voice.osc2.phase,
        ) * voice.osc2.gain;
        first + second
    } else {
        first
    }
}

/// 把一条振荡器设置解析成逐声部状态（触发时一次）。
///
/// `base_inc` 是不失谐时的相位增量；失谐为 0 时**直接复用**它，
/// 让默认参数的输出与上移前逐位相同（`exp2(0)` 不参与）。
#[must_use]
fn resolve_osc(
    settings: OscSettings,
    freq_hz: f32,
    base_inc: u32,
    sample_rate: f32,
    tables: &PolySynthTables,
) -> OscState {
    let table = settings.table.min(tables.len().saturating_sub(1));
    let (inc, level_freq) = if settings.detune_cents == 0.0 {
        (base_inc, freq_hz)
    } else {
        let ratio = exp2(settings.detune_cents / 1_200.0);
        let detuned = if ratio.is_finite() && ratio > 0.0 {
            freq_hz * ratio
        } else {
            freq_hz
        };
        (phase_increment(detuned, sample_rate), detuned)
    };
    OscState {
        phase: 0,
        inc,
        table,
        level: tables.level_for(table, level_freq, sample_rate),
        level_freq,
        gain: settings.level,
    }
}

/// 双振荡器减法复音合成器：**定容预分配声部池** + 确定性窃取 + 3 ms 指数淡出。
///
/// 容量 `VOICES` 是编译期常量（默认 [`VOICES_PER_SLOT`]）⇒ 声部池是定长数组，
/// `render` 与 `note_on` 均**零分配、零锁、零 I/O**（模块文档 §3）。
/// 形状参照 `crates/yeban-sfz/src/voice_pool.rs` 的"定容池 + 确定性窃取 + 3 ms
/// 指数淡出"，但**不依赖** `yeban-sfz`（那会给 `yeban-dsp` 加一条内部依赖）。
#[derive(Clone, Copy, Debug)]
pub struct PolySynth<const VOICES: usize = VOICES_PER_SLOT> {
    voices: [PolyVoice; VOICES],
    params: PolySynthParams,
    sample_rate: f32,
    /// 滤波器模板：系数在参数写入时算好（含 `tan`），触发时按值拷进声部
    /// ⇒ 逐样本路径不含超越函数。
    filter_template: LadderFilter,
    /// 窃取淡出帧数（默认 3 ms ⇒ @48k = 144 帧）。判据可覆盖成 0（硬窃取）。
    steal_fade_frames: u32,
    voice_steals: u64,
    notes_triggered: u64,
    /// ⭐ **全局 LFO 的状态**（`T-FIX-277`）：每槽一份，所有声部共用
    /// （[`crate::oscillator`] 模块文档 §二"所有声部共用一个 LFO"）。
    ///
    /// 它是 `Copy` 的标量状态（相位 + 上一值 + one-shot 标志）⇒ 器件保持
    /// `Copy`，逐样本路径不分配。相位只在**发声帧**推进（见
    /// [`Self::render_with_pitch`]），`depth == 0` 时一次也不推进。
    lfo: Lfo,
    /// ⭐ **实时弯音轮的全局音分偏移**（本单新增）：所有实时声部在各自的音高
    /// 更新网格上叠加这一份音分。默认 `0.0` ⇒ 与接线前逐位相同（`exp2(0)=1`）。
    live_bend_cents: f32,
}

impl<const VOICES: usize> PolySynth<VOICES> {
    /// 构造：定长生部池 + 默认参数。**允许分配**（这一步在打开设备之前；
    /// 本构造自身不分配，波表由调用方另行构建）。
    ///
    /// `sample_rate` 先按传入值武装；真正的采样率由 [`Self::set_sample_rate`] 校准。
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sample_rate = sanitise_sample_rate(sample_rate);
        let params = PolySynthParams::new();
        Self {
            voices: [PolyVoice::IDLE; VOICES],
            params,
            sample_rate,
            filter_template: configure_filter(&params, sample_rate),
            steal_fade_frames: steal_fade_frames_for(sample_rate),
            voice_steals: 0,
            notes_triggered: 0,
            lfo: Lfo::new(),
            live_bend_cents: 0.0,
        }
    }

    /// ⭐ **设实时弯音偏移**（音分；本单新增）。
    ///
    /// 只影响**尚未开始**的音高网格更新：与音符自己的弯音/滑音探针**相加**，
    /// ⛔ 不改写 `freq_hz` / `level_freq`，也不碰窃取淡出窗口。非有限值按 `0.0`
    /// 处理（与 [`OscState::bend_to`] 同一条兜底）。`0.0` ⇒ 逐位不变。
    pub fn set_live_bend_cents(&mut self, cents: f32) {
        self.live_bend_cents = if cents.is_finite() { cents } else { 0.0 };
    }

    /// 当前实时弯音偏移（音分）。
    #[must_use]
    pub const fn live_bend_cents(&self) -> f32 {
        self.live_bend_cents
    }

    /// 当前采样率 (Hz)。
    #[must_use]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// 声部池容量（复音上限）。
    #[must_use]
    pub const fn voices(&self) -> usize {
        VOICES
    }

    /// 当前活跃声部数。
    #[must_use]
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
    }

    /// 池满时的**软窃取**次数：每次窃取都给被终止声部套上 3 ms 淡出 [ARCH-RT-004]。
    /// 把淡出帧数设为 0（[`Self::set_steal_fade_frames`]）即回到"硬窃取"，
    /// 但计数口径不变。
    #[must_use]
    pub const fn voice_steals(&self) -> u64 {
        self.voice_steals
    }

    /// 累计触发过的音符数。
    #[must_use]
    pub const fn notes_triggered(&self) -> u64 {
        self.notes_triggered
    }

    /// 当前窃取淡出帧数（默认 `3 ms × 采样率`）。
    #[must_use]
    pub const fn steal_fade_frames(&self) -> u32 {
        self.steal_fade_frames
    }

    /// 覆盖窃取淡出帧数（**判据/注入用**；0 = 硬窃取）。
    ///
    /// 产物路径不调用它：帧数由采样率与 [`STEAL_RELEASE_SECONDS`] 决定。
    /// 存在的理由是"淡出后无跳变"这条判据必须能对着**硬窃取**变红 ——
    /// 否则它可能在"根本没窃取"的夹具上永真。
    pub fn set_steal_fade_frames(&mut self, frames: u32) {
        self.steal_fade_frames = frames;
    }

    /// 当前参数。
    #[must_use]
    pub const fn params(&self) -> PolySynthParams {
        self.params
    }

    /// 校准采样率（快照边界）。采样率**真的变了**时，它重算**四类**采样率相关量，
    /// 只重置一类：
    ///
    /// | 量 | 处置 |
    /// | :--- | :--- |
    /// | 窃取淡出帧数（3 ms × 采样率） | 重算 |
    /// | 声部低通的**模板**（`tan(π·fc/fs)`）| 重算（供此后触发的声部） |
    /// | **在响声部**的相位增量与 mip 级 | 重算（相位/波表/增益不动）|
    /// | **在响声部**的包络系数与滤波器系数 | 重算（包络电平与阶段、滤波器状态不动）|
    /// | 声部池 | **不重置**（换采样率不许切断在鸣的音符）|
    ///
    /// "只重算模板"是不够的：`inc` 是 `freq / 采样率`，包络与滤波器的系数也都是
    /// 采样率的函数。一台在 48 kHz 上触发的音符，在设备切到 96 kHz 之后仍带着
    /// `freq / 48000` 的增量 ⇒ 它以**两倍**频率回放（判据
    /// `tests/polysynth_render.rs` 的 `p10_a_sample_rate_change_keeps_the_sounding_pitch`
    /// 本机实测：撤掉重算时 96 kHz 那一读 **880.0000 Hz**，期望 **440.0000 Hz**）。
    /// 同 crate 的 [`crate::drums::DrumMachine::set_sample_rate`] 早就对**在响槽位**
    /// 做同一件事（重算系数、保留状态），本方法此前是那张表里的例外。
    ///
    /// ⚠ 两条明说的边界（不隐藏）：
    ///
    /// 1. 在响声部**没有**的采样率相关量这里一样也修不了：[`NoteEvent`] 的
    ///    `start_sample` / `end_sample` 是**绝对样本位置**，由调用方按**当时的**
    ///    采样率折算。换采样率会改变同一个音乐时刻对应的样本数，因此音符的**时长**
    ///    要由调用方重新投影；本器件只保证**音高与系数**是正确的。这也是
    ///    `set_sample_rate` 由引擎在**快照边界**调用的原因。
    /// 2. 在响声部的滤波器系数用**调用时刻**的 [`Self::params`] 重算（与同刻新触发的
    ///    声部一致）。这与 [`Self::set_params`] 的取舍不同：那里**不**重算在响声部的
    ///    系数（参数不是采样率，逐块改参数不该切断在鸣的音符）。因此"先改参数、
    ///    再换采样率"会把当前参数一并应用到在响声部的滤波器上；顺序相反则不会。
    ///
    /// **逐样本零分配**（只写标量），可以在实时线程的快照边界调用 [ARCH-RT-001]；
    /// 运行期由 `tests/polysynth_rt_zero_alloc.rs` 的观测窗口钉住。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sample_rate = sanitise_sample_rate(sample_rate);
        if sample_rate == self.sample_rate {
            return;
        }
        self.sample_rate = sample_rate;
        self.steal_fade_frames = steal_fade_frames_for(sample_rate);
        self.filter_template = configure_filter(&self.params, sample_rate);
        self.retune_sounding_voices(sample_rate);
    }

    /// 把**在响声部**的全部采样率相关量重算到 `sample_rate`（只重算，不重置）。
    ///
    /// 覆盖三种在响声部的状态：两个振荡器支路（[`OscState::retune`]）、包络
    /// （[`Adsr::set_sample_rate`]，只重算系数）、声部低通（[`LadderFilter::configure`]，
    /// 只重算系数）；被窃取声部**挂起**的新音符（`pending`）也一起重算 —— 它还没发声，
    /// 但它的两条支路与**那只包络**同样是按旧采样率造的。
    ///
    /// 正在走 3 ms 窃取淡出的声部**照重算**（与 [`crate::drums::DrumMachine`] 的
    /// "跳过淡出槽位"不同，理由是本函数只动**系数**）：`Adsr::set_sample_rate`
    /// 从存下来的时间重算系数而**不**改写时间，因此 `start_steal_fade` 覆盖出来的
    /// 3 ms release 仍然是 3 ms。
    fn retune_sounding_voices(&mut self, sample_rate: f32) {
        let (cutoff, resonance, drive) = (
            self.params.cutoff_hz(),
            self.params.resonance(),
            self.params.drive(),
        );
        for voice in &mut self.voices {
            if !voice.active {
                continue;
            }
            voice.osc1.retune(sample_rate);
            voice.osc2.retune(sample_rate);
            if let Some(pending) = &mut voice.pending {
                pending.osc1.retune(sample_rate);
                pending.osc2.retune(sample_rate);
                // 挂起新音符的**包络**也是按旧采样率造的（三段系数都是采样率的
                // 函数）⇒ 一起重算。只重算系数、不改写时间与电平（`Adsr` 的
                // `set_sample_rate` 语义），因此新音符的起振/释放**时标**跟着
                // 新采样率走（判据 `a_sample_rate_change_retunes_a_pending_note`）。
                pending.env.set_sample_rate(sample_rate);
                pending.filter_env.set_sample_rate(sample_rate);
            }
            voice.env.set_sample_rate(sample_rate);
            voice.filter_env.set_sample_rate(sample_rate);
            voice
                .filter
                .configure(sample_rate, cutoff, resonance, drive);
        }
    }

    /// 写入参数（快照边界/构造期）。`tables` 只用于把波表下标钳进库长度。
    ///
    /// 滤波器系数在此处算好（含 `tan`，超越函数类）⇒ 逐样本路径不含 `tan`。
    /// **不重触发、不重置声部**：参数变化不得切断在鸣的音符。
    pub fn set_params(&mut self, params: PolySynthParams, tables: &PolySynthTables) {
        let params = PolySynthParams {
            osc1: clamp_table(params.osc1, tables),
            osc2: clamp_table(params.osc2, tables),
            ..params
        };
        self.params = params;
        self.filter_template = configure_filter(&params, self.sample_rate);
    }

    /// 释放全部声部（走带 seek 的接入点）。不重算参数、不改采样率。
    ///
    /// ⭐ `T-FIX-277`：LFO 相位也一起复位 —— seek 是"从新位置重新开始"，
    /// LFO 从周期起点重走与"重新渲染同一段 ⇒ 同一位模式"同一条纪律；
    /// 不复位会让"seek 后重渲染"与"从头渲染"的 LFO 相位对不上。
    pub fn reset(&mut self) {
        self.voices = [PolyVoice::IDLE; VOICES];
        self.lfo.reset();
    }

    /// 本器件引入的处理延迟：**恒为 `0` 帧** [ARCH-PDC-001]。
    ///
    /// 本器件是**声源**，不是输入信号的处理器：没有前视缓冲、没有延迟线、
    /// 没有过采样往返（本模块不引用 `crate::oversample`）。`render` 的第 `i` 帧
    /// 只依赖此刻的声部状态，`NoteEvent::start_sample` 就是发声的首帧。
    ///
    /// 构造性依据与判据见模块文档 §6。**实时路径**：`const fn`，零分配、零锁。
    #[must_use]
    pub const fn latency_samples(&self) -> usize {
        0
    }

    /// ⭐ **这个请求频率上还有声部吗**（零分配、零锁；T-FIX-274）。
    ///
    /// 踏板踩下时引擎要判断"这次松键到底挂住了什么"：有 ⇒ 记挂起位并算作命中，
    /// 没有 ⇒ ⛔ 不记（否则踏板抬起时会去放一个不存在的键，`orphan_note_offs`
    /// 这类诊断读数也会跟着虚增）。
    ///
    /// ⚠ 匹配口径与 [`Self::note_off`] **逐字相同**（`freq_hz` 精确相等，含
    /// `pending_freq_hz` 那条支路）—— 两个方法对"同频"的判断必须一致，否则
    /// "记了挂起却放不掉"会在实时路径上留下卡住的音。
    #[must_use]
    pub fn holds(&self, freq_hz: f32) -> bool {
        self.voices.iter().any(|voice| {
            (voice.active && voice.freq_hz == freq_hz)
                || (voice.pending.is_some() && voice.pending_freq_hz == freq_hz)
        })
    }

    /// 回收"已过终点且包络已静音"的声部（快照边界的游标校正一并做）。
    ///
    /// 仍在释放段的声部**保留** —— 快照切换不得切断在鸣的音符。
    /// ⭐ **松开**某个频率上的**一个**音符：把**请求频率等于 `freq_hz`** 的活跃声部中
    /// **最早触发的那一个**送进 release（⭐ 器件里"松键"的既有入口是 [`Adsr::gate_off`]）。
    ///
    /// ⚠ **一次松键只释放一个声部**（T-FIX-275）：同频重叠时（实时试听/实时 MIDI 上
    /// 两个同音同时按住）"一次松键 = 一个键"，⛔ 不能把另一个仍按住的音符一起送进
    /// 释放段 —— 那会把正在发声的音提前截短。要放掉第二个就再调一次。
    ///
    /// ⚠ **选择是全序的**（任何平台同解）：先比 `start_sample`（⭐ 最早触发者优先），
    /// 并列比声部下标（⭐ 下标最小者优先）。
    ///
    /// ⚠ **口径（合并，⛔ 不区分原因）**：返回 `1` = 命中了同频声部（⭐ 仍在按住的
    /// 挑一个放掉；⭐ 同频声部**全在释放段**时维持旧口径，幂等地再 `gate_off` 最先那个）；
    /// 返回 `0` 表示**没有同频活跃声部** —— 本方法**不区分**"⭐ 从未存在过"与
    /// "⭐ 已被窃取/⭐ 已换音"；调用方（引擎的 `orphan_note_offs`）按这个**合并口径**登记。
    ///
    /// ⚠ 配对用**请求频率**（触发时记下的 `NoteEvent::freq_hz`）⇒ ⭐ 两侧是**同一个算式**
    /// 的同一个值 ⇒ ⭐ **精确相等是有意的**（⛔ 近似匹配会让两条不同的音互相误松）。
    ///
    /// ⚠ **双支路匹配（⭐ 现频率优先）**：⭐ 第一支路按 `voice.freq_hz`（⭐ 槽位**此刻
    /// 宣称**的频率）；⭐ **否则**（`else if`）在 `pending.is_some()` 时按
    /// [`PolyVoice::pending_freq_hz`]（⭐ 挂起音符自己的请求频率）⇒ ⭐ 置
    /// [`PolyVoice::pending_released`]（⭐ 由提升点补 `gate_off`）。
    ///
    /// ⚠ ⭐ **为什么现频率优先**：⭐ 淡出窗口里槽位**仍宣称被窃取者**的频率（⭐ 见
    /// [`PolyVoice::freq_hz`]）⇒ ⭐ 一条指向**旧频率**的释放必须照旧落在被窃取者身上
    ///（⭐ 那正是"⭐ 槽位说它是谁"的语义）；⭐ 指向**新频率**的释放才走第二支路。
    /// ⭐ 两条支路是 `else if` ⇒ ⭐ 同一个声部**最多计一次**（⛔ 不会重复 `released`）。
    ///
    /// ⚠ **逐位不变**：本方法**只**调 `env.gate_off()` / 写两个新字段；⭐ 既有渲染路径
    /// **不调用**它 ⇒ ⭐ 老的触发/渲染路径逐位不变（新入口的唯一调用者是引擎的新分支）。
    ///
    /// **实时路径**：零分配、零锁、零 I/O。
    pub fn note_off(&mut self, freq_hz: f32) -> u32 {
        // ⭐ 第一支路（现频率）：只挑**一个** —— 优先"仍在按住"（未进 Release）的声部，
        // `start_sample` 最小者，并列取下标最小者。⛔ 不要遍历即释放：同频重叠时
        // 那会把另一个仍按住的音符一起截短（T-FIX-275）。
        let mut victim: Option<(u64, usize)> = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active || voice.freq_hz != freq_hz || voice.env.stage() == AdsrStage::Release
            {
                continue;
            }
            let key = (voice.start_sample, index);
            if victim.is_none_or(|current| key < current) {
                victim = Some(key);
            }
        }
        // ⭐ 同频声部**全都在释放段**（单声部重复松键、同 pitch 重触发的"先松再触发"）：
        // 维持旧口径 —— 仍命中最先那个并报 1（`gate_off` 幂等），⛔ 不让调用方的
        // `retriggered` 判定从 true 掉成 false。
        if victim.is_none() {
            for (index, voice) in self.voices.iter().enumerate() {
                if !voice.active || voice.freq_hz != freq_hz {
                    continue;
                }
                let key = (voice.start_sample, index);
                if victim.is_none_or(|current| key < current) {
                    victim = Some(key);
                }
            }
        }
        if let Some((_, index)) = victim {
            self.voices[index].env.gate_off();
            self.voices[index].filter_env.gate_off();
            return 1;
        }
        // ⭐ 第二支路（挂起音符）：语义不变 —— ⛔ 不现在 `gate_off`，只**记下**，
        // 由提升点在新包络上补；同样只挑一个，排序键用挂起音符自己的 `start_sample`。
        let mut pending: Option<(u64, usize)> = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                continue;
            }
            let Some(note) = voice.pending.as_ref() else {
                continue;
            };
            if voice.pending_freq_hz != freq_hz {
                continue;
            }
            let key = (note.start_sample, index);
            if pending.is_none_or(|current| key < current) {
                pending = Some(key);
            }
        }
        if let Some((_, index)) = pending {
            self.voices[index].pending_released = true;
            return 1;
        }
        0
    }

    /// ⭐ **只放"活声部"**（T-FIX-389）：候选集合与 [`Self::note_off`] 同一套挑选口径，
    /// 但**限定在开区间音符上**（`end_sample == u64::MAX`）—— 那是实时触发（`NoteOn`
    /// 建声部、`NoteOff` 结束）的形态；时间轴排音一律带**有限** `end_sample`，由器件在
    /// `now >= end_sample` 时自己关 gate（见 [`Self::render`] 的 `gate` 判定）。
    ///
    /// ## ⛔ 为什么实时松键必须收窄到这个子集
    ///
    /// 两条触发通路**共处同一个池**：实时（环事件）与时间轴/回放（快照投影 → `note_on`）。
    /// 若实时松键沿用 [`Self::note_off`] 的"同频最早者优先"口径，当时间轴上恰好有同音
    /// 排音时，被挑走的是**时间轴那条**（`start_sample` 更早）⇒ 用户松开自己按的键，
    /// 被截短的却是正在回放的音符；而用户按下的活声部（`u64::MAX`）没有任何事件再释放
    /// ⇒ 一直占槽，直到池满被窃取（用户听到"卡住的音"）。同一场景两次松键就是
    /// T-FIX-406 复验里那条"尾部持续音"的**无踏板版本**。
    ///
    /// ⚠ 判定"活"用 `end_sample == u64::MAX` 是**既有不变量**（[`Self::note_on`] 的
    /// 构造与文档逐字写明"开区间：活音符由 `NoteOff` 结束"）⇒ ⛔ 不新增字段、
    /// ⛔ 不改 `PolyVoice` 尺寸（尺寸判据在 `polysynth.rs` 的测试里钉着 296 B）。
    ///
    /// ## 口径
    ///
    /// * 与 [`Self::note_off`] 逐条一致：返回 `1` = 命中一条活声部并送进 Release；
    ///   `0` = 该频率上**没有**可放的活声部 ⇒ 调用方（引擎的 `orphan_note_offs`）按
    ///   孤儿松键登记 —— ⛔ 不再把正在回放的时间轴音符当成"找到了"。
    /// * 同频活声部**全在释放段**时维持幂等口径（再 `gate_off` 最先那个、照样返回 1），
    ///   否则引擎的 `retriggered` 会在"上一个重触发还在 Release"时掉成 false。
    /// * 挑选仍是全序（先 `start_sample`、并列取下标最小）⇒ 任何平台同解。
    /// * 挂起支路（被窃取者）同样只认 `pending.end_sample == u64::MAX` 的那一条。
    ///
    /// **实时路径**：零分配、零锁、零 I/O（只遍历固定 16 个槽位）。
    pub fn note_off_live(&mut self, freq_hz: f32) -> u32 {
        let mut victim: Option<(u64, usize)> = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active
                || voice.freq_hz != freq_hz
                || voice.end_sample != u64::MAX
                || voice.env.stage() == AdsrStage::Release
            {
                continue;
            }
            let key = (voice.start_sample, index);
            if victim.is_none_or(|current| key < current) {
                victim = Some(key);
            }
        }
        // 同频活声部全在释放段：维持幂等口径（与 `note_off` 的兜底同一条理由）。
        if victim.is_none() {
            for (index, voice) in self.voices.iter().enumerate() {
                if !voice.active || voice.freq_hz != freq_hz || voice.end_sample != u64::MAX {
                    continue;
                }
                let key = (voice.start_sample, index);
                if victim.is_none_or(|current| key < current) {
                    victim = Some(key);
                }
            }
        }
        if let Some((_, index)) = victim {
            self.voices[index].env.gate_off();
            self.voices[index].filter_env.gate_off();
            return 1;
        }
        // 挂起支路：只认开区间的那条（时间轴音符不会进 pending，这里的过滤是同一口径的闭合）。
        let mut pending: Option<(u64, usize)> = None;
        for (index, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                continue;
            }
            let Some(note) = voice.pending.as_ref() else {
                continue;
            };
            if note.end_sample != u64::MAX || voice.pending_freq_hz != freq_hz {
                continue;
            }
            let key = (note.start_sample, index);
            if pending.is_none_or(|current| key < current) {
                pending = Some(key);
            }
        }
        if let Some((_, index)) = pending {
            self.voices[index].pending_released = true;
            return 1;
        }
        0
    }

    /// ⭐ **放掉某个频率上仍被按住的全部声部**（T-FIX-406：踏板抬起 / 离场排水用）。
    ///
    /// 与 [`Self::note_off`] 的**唯一**差别：一次调用放掉全部仍在按住的同频声部，而不是
    /// 最多一个。语义来源是"踏板抬起"这件事本身 —— 抬起的是**踏板**，不是某一根键：
    /// 同频重叠（时间轴两段同音高 ＋ 实时试听声部）时，挂起表里只有**一个** bool，
    /// 抬起一次必须把它们**全部**放掉，否则剩下的那一个 `end_sample = u64::MAX`
    /// 的实时声部再没有任何事件会释放（复验探针实测尾部 RMS 0.46 的持续音）。
    ///
    /// ## ⛔ 为什么不能用 `while holds(freq) { note_off(freq) }`
    ///
    /// [`Self::holds`] 把**已在 Release 段**的声部也算"有"（它按 `active` 判，而
    /// `active` 要到 [`Self::retire_finished`] 才翻），而 [`Self::note_off`] 在
    /// "同频声部全在释放段"时会**幂等地**再 `gate_off` 最先那个并**照样返回 1**。
    /// 两句合起来在实时线程上就是**死循环**：`holds` 永远真、`note_off` 永远返回 1、
    /// 声部状态再也不变。本方法是那个循环的**正确形状**：按"还没进 Release"这个
    /// 一次性谓词扫一遍，扫完即止。
    ///
    /// ## 口径
    ///
    /// * 只动 `stage() != Release` 的声部（已在释放段的**不重复** `gate_off`）。
    /// * 挂起音符（被窃取者）走第二支路：`pending_freq_hz == freq_hz` 且未
    ///   `pending_released` ⇒ 置 `pending_released`（与 [`Self::note_off`] 同一个补法）。
    /// * **四趟扫描的次序与 [`Self::note_off`] 无关**：这里是"全部"，不需要全序挑一个，
    ///   扫过即全部 `gate_off` ⇒ 任何平台同解。
    /// * 返回值 ＝ **这次真正送进 Release 的声部数**（0 ＝ 该频率上没有仍被按住的声部）。
    ///
    /// **实时路径**：零分配、零锁、零 I/O（只遍历固定 16 个槽位）。
    pub fn release_all(&mut self, freq_hz: f32) -> u32 {
        let mut released = 0u32;
        for voice in &mut self.voices {
            if voice.active && voice.freq_hz == freq_hz && voice.env.stage() != AdsrStage::Release {
                voice.env.gate_off();
                voice.filter_env.gate_off();
                released = released.saturating_add(1);
            }
        }
        // 挂起支路：被窃取者还没提升，`gate_off` 要落到**新**包络上 ⇒ 只记标记。
        for voice in &mut self.voices {
            if !voice.active || voice.pending_released {
                continue;
            }
            if voice.pending.is_some() && voice.pending_freq_hz == freq_hz {
                voice.pending_released = true;
                released = released.saturating_add(1);
            }
        }
        released
    }

    /// 回收**已结束**的声部：包络已回到 `Idle` 且 `end_sample <= position` 的声部空槽化
    /// ⇒ 空槽可被下一次 `note_on` 复用（零分配）。
    pub fn retire_finished(&mut self, position: u64) {
        for voice in &mut self.voices {
            if voice.active && voice.end_sample <= position && !voice.env.is_active() {
                *voice = PolyVoice::IDLE;
            }
        }
    }

    /// 触发一个音符：占用空槽；池满时按 [ARCH-RT-004] **软窃取**。
    ///
    /// ## 窃取算法的三条口径（都是确定性的）
    ///
    /// 1. **优先级**（[ARCH-RT-004] 原文："优先窃取处于 Release 阶段尾部、振幅能量
    ///    最低（< −60 dBFS）或最早被触发的声音"）：包络已进入 `Release` 段**或**
    ///    当前电平 < −60 dBFS（`0.001`）的声部优先；同档内取 `start_sample`
    ///    **最小**者（最早触发）；仍然并列 ⇒ 取**下标最小**者。
    ///    三级比较合起来是全序 ⇒ 任何平台/编译器下选出同一个声部。
    /// 2. **淡出**：被窃取声部进入 `fade_remaining = steal_fade_frames` 帧的指数淡出
    ///    （默认 3 ms），新音符**挂起**在同一槽位上，淡出走完立刻从 0 起 attack。
    ///    池满时"旧声部淡出"与"新音符起音"因此**永不同时发声** ⇒ 不可能叠加爆音。
    ///    新音符带**自己那只**在本次 `note_on` 里造好的包络（[`PendingNote::env`]）
    ///    ⇒ 那条 3 ms 只属于被窃取声部的淡出，**不**变成新音符的常规释放（模块文档 §8）。
    /// 3. **`fade_frames == 0` 退化为硬窃取**（判据注入用）：不动旧声部，直接覆盖。
    ///    这时输出会出现"旧波形硬切到新波形"的样本间跃变。
    ///
    /// ## 逐位保真的一处怪癖（**不改**）
    ///
    /// 进入淡出时，被窃取声部的 **mip 级**被换成新音符的（上移前 `synth.rs` 的
    /// `trigger` 结尾就是 `victim.level = level`），而相位/增量/增益仍是**旧音符**的。
    /// 这是既有行为，`crates/yeban-engine/tests/steal_fade.rs` 的读数是对着它记的，
    /// 本票逐位保真 ⇒ 原样保留，只在 `pending` 里存整份新音符状态。
    ///
    /// **实时路径**：零分配、零锁、零 I/O。
    pub fn note_on(&mut self, note: NoteEvent, tables: &PolySynthTables) {
        let base_inc = phase_increment(note.freq_hz, self.sample_rate);
        let osc1 = resolve_osc(
            self.params.osc1,
            note.freq_hz,
            base_inc,
            self.sample_rate,
            tables,
        );
        let osc2 = resolve_osc(
            self.params.osc2,
            note.freq_hz,
            base_inc,
            self.sample_rate,
            tables,
        );
        let pending = PendingNote {
            start_sample: note.start_sample,
            end_sample: note.end_sample,
            gain: note.gain,
            freq_hz: note.freq_hz,
            osc1,
            osc2,
            env: self.env_for(),
            filter_env: self.filter_env_for(),
        };

        if let Some(index) = self.voices.iter().position(|voice| !voice.active) {
            let voice = self.fresh_voice(&pending, note.pitch_shape);
            self.voices[index] = voice;
            self.notes_triggered = self.notes_triggered.saturating_add(1);
            return;
        }

        // 池满：选一个被终止者（三级比较，见本节文档 §1）。
        let mut best = 0usize;
        for (index, voice) in self.voices.iter().enumerate() {
            let candidate = (steal_priority(voice), voice.start_sample, index);
            let current = (
                steal_priority(&self.voices[best]),
                self.voices[best].start_sample,
                best,
            );
            if candidate < current {
                best = index;
            }
        }
        self.voice_steals = self.voice_steals.saturating_add(1);
        self.notes_triggered = self.notes_triggered.saturating_add(1);

        let fade_frames = self.steal_fade_frames;
        if fade_frames == 0 || !self.voices[best].active {
            // 硬窃取（注入路径 / 显式配置）：直接覆盖，不留淡出。
            let voice = self.fresh_voice(&pending, note.pitch_shape);
            self.voices[best] = voice;
            return;
        }
        let victim = &mut self.voices[best];
        if victim.fade_remaining == 0 {
            // 先把旧声部推进淡出（`start_steal_fade` 覆盖 release 为 3 ms 并 gate_off）。
            victim.env.start_steal_fade();
            victim.fade_remaining = fade_frames;
            // 相位/增量/增益/表仍是**旧音符**的（淡出的是旧声音）；
            // 只有 mip 级被换成新音符的（见本节文档的"逐位保真的怪癖"）。
            victim.osc1.level = pending.osc1.level;
            victim.osc2.level = pending.osc2.level;
        }
        // 挂起新音符：淡出走完的那一帧换成它（起音从 0 开始）。
        victim.end_sample = pending.end_sample;
        victim.pending = Some(pending);
        // ⭐ 挂起音符的请求频率 ＋ 释放标记：⭐ `freq_hz` **不动** —— 淡出窗口里
        // 槽位必须继续宣称**被窃取者**的频率（⭐ 口径见 [`PolySynth::note_off`]）；
        // 指向新音符的释放走 `pending_freq_hz` 那一支路。
        victim.pending_freq_hz = pending.freq_hz;
        victim.pending_released = false;
        // ⭐ **音高形状**立刻换成新音符的（`#311b`）：它与 `pending_released` 同一
        // 时机写、与 `pending_freq_hz` 同一语义（"槽位为谁保留"）。淡出窗口内
        // `render` 的淡出分支在 `continue` 之前不调用 `apply_pitch` ⇒ 旧音符的最后
        // 3 ms 保持窃取前的 `inc`，⛔ 不会误用新音符的曲线 [`PolyVoice::pitch_shape`]。
        victim.pitch_shape = note.pitch_shape;
    }

    /// 渲染本器件的下一个块（**实时路径**）。`out.len()` 就是本块的有效帧数。
    ///
    /// `position` 是 `out[0]` 对应的**绝对样本位置**（由调用方的播放头给出）——
    /// 声部只在 `now >= start_sample` 时发声，`gate` 由 `now < end_sample` 决定。
    ///
    /// 本方法是 [`Self::render_with_pitch`] 传 `pitch = None` 的**薄包装**：
    /// 没有音高形状时它与接线前**逐位相同**（判据
    /// `an_empty_pitch_probe_is_bit_identical_to_plain_render`）。
    ///
    /// **实时路径**：零分配、零释放、零锁、零阻塞 I/O、零日志
    /// [ARCH-RT-001 / `MUST-GATE-001`]。
    ///
    /// ⚠ **播放头在时间轴末端饱和**：第 `k` 帧的绝对位置是
    /// `position.saturating_add(k)`，不是 `position + k`。后者在
    /// `position > u64::MAX - out.len()` 时溢出 —— debug 档 panic（音频线程上
    /// 的一次真实崩溃），release 档回绕成一个小位置（**已经释放掉的音符会重新
    /// 起振**，那是一次静默的错误发声）。饱和把末端定义成一个总函数：所有越界帧
    /// 共用 `u64::MAX`，输出仍然有限、仍然确定。
    pub fn render(&mut self, tables: &PolySynthTables, position: u64, out: &mut [f32]) {
        self.render_with_pitch(tables, position, out, None);
    }

    /// ⭐ **带音高探针的渲染入口**（`#311b`）：语义、状态推进与实时纪律**逐字**沿用
    /// [`Self::render`]（见那份文档 —— 本函数只多**一个**参数）。
    ///
    /// ## 探针契约
    ///
    /// `pitch(shape, local) -> cents`：
    /// - `shape` ＝ 声部上的 [`PolyVoice::pitch_shape`]（触发时由
    ///   [`NoteEvent::with_pitch_shape`] 带进来）；
    /// - `local` ＝ **音符局部**样本位置（`now − start_sample`，`now >= start_sample`）；
    /// - 返回**相对本音符 base 音高**的音分偏移（弯音＋滑音已经在探针里相加，
    ///   见引擎的 `NoteSchedule::cents_at`）；非有限值由探针负责，器件侧
    ///   [`OscState::bend_to`] 还会再挡一次。
    ///
    /// ## 网格：音符局部 `64` 样本（⛔ 不是调用块）
    ///
    /// `inc` 只在 `local % `[`PITCH_UPDATE_SAMPLES`]` == 0` 的帧重算 ⇒
    /// **相位连续**（频率阶梯、相位不跳），且**与块切分无关**：离线导出已提交的
    /// 判据要求"64/128/256 帧三种切法 ⇒ 三个位级摘要必须相同"
    /// （`crates/yeban-render/src/engine_source.rs`），把网格钉在调用块上会推翻它。
    ///
    /// ## 逐位无损的三条
    ///
    /// 1. `pitch == None` 或 `pitch_shape == NO_PITCH_SHAPE` ⇒ **一次**探针调用都没有、
    ///    **一次**浮点运算都不加；
    /// 2. 窃取淡出窗口内**不更新**（旧音符保持窃取前的 `inc`，⛔ 不会误用新曲线）；
    /// 3. `voice.freq_hz` / `osc.level_freq` **永不改写** ⇒ [`Self::note_off`] 的配对键与
    ///    [`Self::set_sample_rate`] 的 `retune` 都还是 base 频率。
    ///
    /// ⭐ 全局 LFO（`T-FIX-277`，见模块文档 §10）：`lfo_depth == 0` 时上面三条
    /// 逐字成立（LFO 分支不存在）；`depth > 0` 时 LFO 音分只与探针音分**相加**，
    /// 不改写 `freq_hz` / `level_freq`，也不碰淡出窗口内的声部。
    ///
    /// **实时路径**：零分配、零释放、零锁、零 I/O（探针是 `&dyn Fn` 借用）。
    pub fn render_with_pitch(
        &mut self,
        tables: &PolySynthTables,
        position: u64,
        out: &mut [f32],
        pitch: Option<&dyn Fn(u16, u64) -> f32>,
    ) {
        out.fill(0.0);
        if !self.voices.iter().any(|voice| voice.active) {
            return;
        }
        let filter_bypass = self.params.filter_bypass;
        let osc2_on = self.params.osc2.is_on();
        let sample_rate = self.sample_rate;
        // ⭐ 全局 LFO（`T-FIX-277`）：读进局部量（快照边界之外参数不变），
        // `depth == 0` 时下面整个 LFO 分支不存在 ⇒ 与接线前逐位相同。
        let lfo_active = self.params.lfo_depth > 0.0;
        let lfo_wave = self.params.lfo_wave;
        let lfo_rate = self.params.lfo_rate_hz;
        let lfo_depth = self.params.lfo_depth;
        let lfo_target = self.params.lfo_target;
        let lfo_amp_active = lfo_active && lfo_target == LfoTarget::Amplitude;
        let lfo_cutoff_base = self.params.cutoff_hz;
        let lfo_resonance = self.params.resonance;
        let lfo_drive = self.params.drive;
        // ⭐ 滤波器包络（`T-FIX-276`）：`depth == 0` 或滤波器旁通时整条分支
        // （推进 + 网格重配置）都不存在 ⇒ 渲染路径与接线前**逐位相同**。
        let filter_env_active = self.params.filter_env_depth > 0.0 && !filter_bypass;
        let filter_env_depth = self
            .params
            .filter_env_depth
            .min(MAX_FILTER_ENV_DEPTH_OCTAVES);
        // 预筛本块可能发声的声部下标（每块一次，而非逐样本扫完整个声部池）。
        // 仅在无 LFO 且滤波器旁通（或仅 1 活跃声部）时走声部外层循环；
        // 多声部开滤波器时保持帧外层循环，让 CPU 乱序执行并行掩盖多条 LadderFilter 串行链。
        let block_end = position.saturating_add(out.len() as u64);
        let mut active_slots = [0usize; VOICES];
        let mut active_count = 0usize;
        for (idx, voice) in self.voices.iter().enumerate() {
            if voice.active && voice.start_sample < block_end {
                active_slots[active_count] = idx;
                active_count += 1;
            }
        }
        if active_count == 0 {
            return;
        }
        if !lfo_active && (filter_bypass || active_count == 1) {
            for &idx in &active_slots[..active_count] {
                let voice = &mut self.voices[idx];
                let first_frame = voice.start_sample.saturating_sub(position) as usize;
                let has_pitch = pitch.is_some() && voice.pitch_shape != NO_PITCH_SHAPE;
                if voice.fade_remaining == 0 && !filter_env_active && !has_pitch {
                    let t1 = tables.samples(voice.osc1.table, voice.osc1.level);
                    let g1 = voice.osc1.gain;
                    let inc1 = voice.osc1.inc;
                    let mut ph1 = voice.osc1.phase;
                    let vgain = voice.gain;
                    let end_sample = voice.end_sample;
                    let mut retired = false;
                    if osc2_on {
                        let t2 = tables.samples(voice.osc2.table, voice.osc2.level);
                        let g2 = voice.osc2.gain;
                        let inc2 = voice.osc2.inc;
                        let mut ph2 = voice.osc2.phase;
                        for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                            let now = position.saturating_add((first_frame + offset) as u64);
                            let envelope = voice.env.process(now < end_sample);
                            if !voice.env.is_active() {
                                *voice = PolyVoice::IDLE;
                                retired = true;
                                break;
                            }
                            let osc = interpolate(t1, ph1) * g1 + interpolate(t2, ph2) * g2;
                            let mut sample = osc * envelope * vgain;
                            if !filter_bypass {
                                sample = voice.filter.process(sample);
                            }
                            *output += sample;
                            ph1 = ph1.wrapping_add(inc1);
                            ph2 = ph2.wrapping_add(inc2);
                        }
                        if !retired {
                            voice.osc1.phase = ph1;
                            voice.osc2.phase = ph2;
                        }
                    } else {
                        for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                            let now = position.saturating_add((first_frame + offset) as u64);
                            let envelope = voice.env.process(now < end_sample);
                            if !voice.env.is_active() {
                                *voice = PolyVoice::IDLE;
                                retired = true;
                                break;
                            }
                            let mut sample = interpolate(t1, ph1) * g1 * envelope * vgain;
                            if !filter_bypass {
                                sample = voice.filter.process(sample);
                            }
                            *output += sample;
                            ph1 = ph1.wrapping_add(inc1);
                        }
                        if !retired {
                            voice.osc1.phase = ph1;
                        }
                    }
                    continue;
                }
                for (offset, output) in out[first_frame..].iter_mut().enumerate() {
                    let now = position.saturating_add((first_frame + offset) as u64);
                    if now < voice.start_sample {
                        continue;
                    }
                    if voice.fade_remaining > 0 {
                        voice.fade_remaining -= 1;
                        let envelope = voice.env.process(false);
                        if voice.fade_remaining == 0 && voice.pending.is_some() {
                            if let Some(pending) = voice.pending.take() {
                                voice.osc1 = OscState {
                                    phase: 0,
                                    ..pending.osc1
                                };
                                voice.osc2 = OscState {
                                    phase: 0,
                                    ..pending.osc2
                                };
                                voice.gain = pending.gain;
                                voice.start_sample = pending.start_sample.max(now);
                                voice.end_sample = pending.end_sample;
                                voice.env = pending.env;
                                voice.filter_env = pending.filter_env;
                                voice.freq_hz = pending.freq_hz;
                                if voice.pending_released {
                                    voice.env.gate_off();
                                    voice.filter_env.gate_off();
                                }
                                voice.pending_released = false;
                            }
                        } else {
                            let mut sample =
                                oscillator_sample(tables, voice, osc2_on) * envelope * voice.gain;
                            if !filter_bypass {
                                sample = voice.filter.process(sample);
                            }
                            *output += sample;
                            voice.advance(osc2_on);
                            if !voice.env.is_active() {
                                *voice = PolyVoice::IDLE;
                                break;
                            }
                            continue;
                        }
                    }
                    let gate = now < voice.end_sample;
                    if filter_env_active {
                        let filter_env_value = voice.filter_env.process(gate);
                        if now.is_multiple_of(LFO_UPDATE_SAMPLES) {
                            let cutoff =
                                lfo_cutoff_base * exp2(filter_env_depth * filter_env_value);
                            voice
                                .filter
                                .configure(sample_rate, cutoff, lfo_resonance, lfo_drive);
                        }
                    }
                    if let Some(probe) = pitch
                        && voice.pitch_shape != NO_PITCH_SHAPE
                    {
                        let local = now - voice.start_sample;
                        if local.is_multiple_of(PITCH_UPDATE_SAMPLES) {
                            let cents = probe(voice.pitch_shape, local);
                            voice.apply_pitch(cents, sample_rate);
                        }
                    }
                    let envelope = voice.env.process(gate);
                    if !voice.env.is_active() {
                        *voice = PolyVoice::IDLE;
                        break;
                    }
                    let mut sample =
                        oscillator_sample(tables, voice, osc2_on) * envelope * voice.gain;
                    if !filter_bypass {
                        sample = voice.filter.process(sample);
                    }
                    *output += sample;
                    voice.advance(osc2_on);
                }
            }
            return;
        }
        for (frame, output) in out.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let now = position.saturating_add(frame as u64);
            let mut accumulator = 0.0f32;
            // --- ⭐ 全局 LFO 的推进（`T-FIX-277`）：每槽一份，所有声部共用 ---
            //
            // 只在"本帧至少一个声部发声"时推进一帧（[`Lfo::process`]，复用现有
            // DSP，不新建第二份）：推进量因此只取决于"哪些绝对帧在发声"
            // （音符排程的函数），与块切分无关；无声部发声的帧不推进 ⇒ 空渲染
            // 调用（上面的 early return）与块边界都不会让相位漂移。
            // 振幅目标是逐样本乘数，在这里随 LFO 值每帧算好（一次乘加，无超越函数）；
            // 音高/截止目标走下面的绝对网格（§10）。
            let mut lfo_value = self.lfo.value;
            let mut lfo_amp = 1.0f32;
            if lfo_active {
                let frame_sounds = active_slots[..active_count].iter().any(|&slot| {
                    let voice = &self.voices[slot];
                    voice.active && now >= voice.start_sample
                });
                if frame_sounds {
                    lfo_value = self.lfo.process(lfo_wave, lfo_rate, sample_rate);
                    if lfo_amp_active {
                        lfo_amp = (1.0 + lfo_depth.min(1.0) * lfo_value).max(0.0);
                    }
                }
            }
            for &slot in &active_slots[..active_count] {
                let voice = &mut self.voices[slot];
                if !voice.active || now < voice.start_sample {
                    continue;
                }
                // --- 窃取淡出：旧音符指数淡出，期满换成挂起的新音符 ---
                //
                // 输出的是**旧音符**的样本 × 旧增益 × 正在下降的包络
                //（`gate = false` ⇒ `Adsr` 走 Release 段，系数已在
                // `start_steal_fade` 里覆盖成 3 ms）。新音符的值只在
                // `fade_remaining` 归零的那一帧启用。
                if voice.fade_remaining > 0 {
                    voice.fade_remaining -= 1;
                    let envelope = voice.env.process(false);
                    if voice.fade_remaining == 0 && voice.pending.is_some() {
                        // 新音符从 0 起 attack：相位归零、起始位置改为当前帧、
                        // 包络换成**触发那一刻造好的那一只**。新音符**从这一帧**
                        // 开始发声，而旧音符在上一帧已经衰减到 ≈0（`Adsr` 在 < 1e-4
                        // 时归零）⇒ 中间不存在"两个波形的和"。
                        if let Some(pending) = voice.pending.take() {
                            voice.osc1 = OscState {
                                phase: 0,
                                ..pending.osc1
                            };
                            voice.osc2 = OscState {
                                phase: 0,
                                ..pending.osc2
                            };
                            voice.gain = pending.gain;
                            voice.start_sample = pending.start_sample.max(now);
                            voice.end_sample = pending.end_sample;
                            // ⚠ 换包络，**不**复用旧声部那只：旧声部的 release 已被
                            // `start_steal_fade` 覆盖成 3 ms，复用会让新音符的常规
                            // 释放变成 3 ms。新包络与 `fresh_voice`（空槽路径）装的
                            // 是同一份构造 ⇒ 两条窃取路径与空槽路径给出同一条释放。
                            voice.env = pending.env;
                            voice.filter_env = pending.filter_env;
                            // ⭐ 提升点补齐**请求频率**：⭐ 在此之前槽位宣称的是
                            // 被窃取者的频率 ⇒ ⭐ 新音符自己的 `NoteOff` 配不上
                            //（⭐ 旧行为漏了这一笔 ⇒ 被窃取过的音符自己松不掉、
                            // ⭐ 一直响到池满再被窃取）。
                            voice.freq_hz = pending.freq_hz;
                            // ⭐ 淡出窗口里**已经**来过指向新音符的释放：⭐ 那只
                            // `NoteOff` 打在 `pending` 上、只记了标记（⭐ 当时
                            // `gate_off` 会误伤被窃取者的 3 ms 淡出包络）⇒ ⭐ 现在
                            // 在新包络上补上，否则新音符从 `gate_on` 起振后不会进
                            // release。
                            if voice.pending_released {
                                voice.env.gate_off();
                                voice.filter_env.gate_off();
                            }
                            voice.pending_released = false;
                        }
                    } else {
                        let mut sample =
                            oscillator_sample(tables, voice, osc2_on) * envelope * voice.gain;
                        // ⭐ `T-FIX-277`：振幅目标是逐样本乘数（上面每帧算好的 `lfo_amp`）。
                        if lfo_amp_active {
                            sample *= lfo_amp;
                        }
                        if !filter_bypass {
                            sample = voice.filter.process(sample);
                        }
                        accumulator += sample;
                        voice.advance(osc2_on);
                        if !voice.env.is_active() {
                            *voice = PolyVoice::IDLE;
                        }
                        continue;
                    }
                }
                // --- ⭐ 全局 LFO 的网格应用（`T-FIX-277`）：绝对位置 64 样本 ---
                //
                // 只在 `now % 64 == 0` 的帧应用 ⇒ 逐样本路径不加超越函数（与 §9
                // 的音高网格同一控制率 `0.75 kHz`）；淡出窗口内的声部在上面已经
                // `continue`，这里见不到它们（旧音符的最后 3 ms 保持窃取前的状态）。
                // 网格锚在**绝对位置**（不是音符局部时间）⇒ 与块切分无关（§10）。
                // ⭐ 滤波器包络（`T-FIX-276`）：**逐帧推进一步**（时间要连续），
                // 但它的**采样值**只在下面的绝对网格上落进系数 ⇒ 逐样本路径不加
                // 任何超越函数。`gate` 与振幅包络同一帧、同一判据（`end_sample`）。
                let gate = now < voice.end_sample;
                let filter_env_value = if filter_env_active {
                    voice.filter_env.process(gate)
                } else {
                    0.0
                };
                if (lfo_active || filter_env_active) && now.is_multiple_of(LFO_UPDATE_SAMPLES) {
                    // 截止目标的两路子（LFO 与滤波器包络）在**八度域相加**后
                    // 一次重配置（⛔ 不互相覆盖）：两路都不活跃时本块的
                    // `configure` 不存在 ⇒ 与接线前逐位相同。
                    let mut cutoff_octaves = 0.0f32;
                    let mut cutoff_touched = false;
                    if lfo_active && lfo_target == LfoTarget::Cutoff {
                        cutoff_octaves += lfo_depth.min(4.0) * lfo_value;
                        cutoff_touched = true;
                    }
                    if filter_env_active {
                        cutoff_octaves += filter_env_depth * filter_env_value;
                        cutoff_touched = true;
                    }
                    if cutoff_touched {
                        // 截止频率是声部滤波器的系数：重配置只写系数、不动状态
                        // （[`LadderFilter::configure`] 的语义）；共振/驱动取
                        // 当前参数（与"在响声部的滤波器系数用调用时刻的参数重算"
                        // 同一条纪律，见 [`Self::set_sample_rate`] 的文档第 2 条）。
                        let cutoff = lfo_cutoff_base * exp2(cutoff_octaves);
                        voice
                            .filter
                            .configure(sample_rate, cutoff, lfo_resonance, lfo_drive);
                    }
                    if lfo_active {
                        match lfo_target {
                            LfoTarget::Pitch => {
                                // 无形状的声部：LFO 音分直接弯；有形状的声部：LFO 音分
                                // 折进下面的探针应用（两路相加，⛔ 不互相覆盖）。
                                if voice.pitch_shape == NO_PITCH_SHAPE {
                                    voice.apply_pitch(lfo_depth * lfo_value, sample_rate);
                                }
                            }
                            LfoTarget::Cutoff | LfoTarget::Amplitude => {
                                // 截止在上面与滤波器包络合并落盘；振幅是逐样本乘数
                                //（上面 `lfo_amp`），不走网格。
                            }
                        }
                    }
                }
                // --- ⭐ 音高网格（`#311b`）：音符局部 64 样本，⛔ 不是调用块 ---
                //
                // 位置在淡出分支**之后**：淡出窗口内的旧音符不更新（保持窃取前的
                // `inc`）；刚提升的新音符此刻 `start_sample = pending.start_sample.max(now)`
                // ⇒ `local == 0` ⇒ 本帧就落进网格 ⇒ 用**新音符自己的**曲线起振。
                if let Some(probe) = pitch
                    && voice.pitch_shape != NO_PITCH_SHAPE
                {
                    let local = now - voice.start_sample;
                    if local.is_multiple_of(PITCH_UPDATE_SAMPLES) {
                        // ⭐ `T-FIX-277`：LFO 音分与弯音/滑音音分相加（同一口子，
                        // 不互相覆盖；LFO 不活跃时这里与接线前逐位相同）。
                        let mut cents = probe(voice.pitch_shape, local);
                        if lfo_active && lfo_target == LfoTarget::Pitch {
                            cents += lfo_depth * lfo_value;
                        }
                        voice.apply_pitch(cents, sample_rate);
                    }
                }
                let envelope = voice.env.process(gate);
                if !voice.env.is_active() {
                    *voice = PolyVoice::IDLE;
                    continue;
                }
                let mut sample = oscillator_sample(tables, voice, osc2_on) * envelope * voice.gain;
                // ⭐ `T-FIX-277`：振幅目标是逐样本乘数（上面每帧算好的 `lfo_amp`）。
                if lfo_amp_active {
                    sample *= lfo_amp;
                }
                // 声部级低通。**旁通时一次也不调用** ⇒ 逐位恒等
                //（不是"系数取成透明"，那样状态仍会吸收瞬态）。
                if !filter_bypass {
                    sample = voice.filter.process(sample);
                }
                accumulator += sample;
                voice.advance(osc2_on);
            }
            *output = accumulator;
        }
    }

    /// 单个声部的诊断快照：`(活跃, end_sample, 包络阶段, 淡出剩余)`。
    ///
    /// 它**不分配**、不改变任何状态，因此也可以在实时侧调用 —— 但产物路径并不需要它。
    /// 这里**不做** `cfg(debug_assertions)` 门控：判据要能在 release 档下编译
    /// （把方法 gated 掉会让 `cargo test --release` 编译不过，那是判据强度的损失）。
    /// 引擎侧的 `SynthEngine::debug_voice_state` 仍然按
    /// `debug_assertions` 门控（它要收集成 `Vec`）。
    #[must_use]
    pub fn debug_voice(&self, index: usize) -> Option<(bool, u64, AdsrStage, u32)> {
        self.voices.get(index).map(|voice| {
            (
                voice.active,
                voice.end_sample,
                voice.env.stage(),
                voice.fade_remaining,
            )
        })
    }

    /// ⭐ **只读取值器**（⛔ 不改行为、⛔ 不加字段）：当前活跃声部里
    /// **请求频率等于 `freq_hz`** 的那一只的**逐样本增益**（＝ [`PolyVoice::gain`]）。
    ///
    /// 它存在的唯一理由是**判据可读性**：引擎侧要能对同一个
    /// `(track, pitch, velocity)` 把"**环音符路径**真正写进声部的那一份增益"与
    /// "**已调度路径**投进器件的那一份增益"**逐位**比一次（判据
    /// `tests/two_path_gain.rs`）。两条路各自都调 `velocity_gain × track_gain_scale`，
    /// 但那只证明"构造上同源"；本取值器让判据能读**落地**的那一份。
    ///
    /// ⚠ 语义与 [`Self::debug_voice`] 同族：不分配、不改状态、不参与产物路径。
    /// ⚠ 淡出窗口里 `voice.freq_hz` **仍是被窃取者的频率**（见 [`PolyVoice::freq_hz`]）
    /// ⇒ 本取值器在那段时间里**按槽位宣称的频率**找，这是有意的。
    #[must_use]
    pub fn debug_gain_for_freq(&self, freq_hz: f32) -> Option<f32> {
        self.voices
            .iter()
            .find(|voice| voice.active && voice.freq_hz == freq_hz)
            .map(|voice| voice.gain)
    }

    /// ⭐ **只读取值器**（⛔ 不改行为、⛔ 不加字段）：LFO 目标为截止频率时的
    /// **当前有效截止频率**（Hz；`T-FIX-277`）。
    ///
    /// 读数 = `params.cutoff_hz × 2^(lfo_depth × LFO 当前值)`（深度按八度解释，
    /// 钳到 `0..=4`；再按 [`LadderFilter::configure`] 的口径钳到
    /// `20 ..= 0.45 × 采样率`）。`depth == 0` 或目标不是截止频率时返回
    /// `params.cutoff_hz` 本身（即"没有调制"时的读数）。
    ///
    /// 它存在的唯一理由是**判据可读性**：截止频率的调制不像音高/振幅那样能
    /// 直接从输出波形上量出来（要先过频谱），这个取值器让判据能读**落地**的
    /// 那个有效截止（判据 `tests/polysynth_lfo.rs` 的 L4）。语义与
    /// [`Self::debug_voice`] 同族：不分配、不改状态、不参与产物路径。
    ///
    /// ⚠ "当前值"是 LFO 上一次推进的那个值：渲染停在哪里，读数就停在那里；
    /// 没有发声帧推进时它就是上一次发声帧的值（`depth == 0` 时恒为基值）。
    #[must_use]
    pub fn debug_lfo_cutoff_hz(&self) -> f32 {
        let base = self.params.cutoff_hz;
        if self.params.lfo_depth <= 0.0 || self.params.lfo_target != LfoTarget::Cutoff {
            return base;
        }
        let octaves = self.params.lfo_depth.min(4.0) * self.lfo.value;
        let effective = base * exp2(octaves);
        if effective.is_finite() {
            effective.clamp(20.0, self.sample_rate * 0.45)
        } else {
            base
        }
    }

    /// 新建一个"刚起音"的声部（空槽路径与硬窃取路径用）。
    ///
    /// 包络取 [`PendingNote::env`] —— 它在 `note_on` 里由 [`Self::env_for`] 造好
    /// （含三段系数的 `exp`，每次触发一次）。**两条窃取路径与这条空槽路径因此装的
    /// 是同一份构造**：`pending.env` 在淡出走完的那一帧被原样搬进声部
    /// （见 [`Self::render`]），这里只是同一件事在"槽位本来就空"时的形态。
    ///
    /// ⭐ `pitch_shape` 由调用方给（`#311b`）：[`PendingNote`] **刻意不带**它
    /// （加上去会把 `Option<PendingNote>` 从 128 撑到 136 ⇒ `PolyVoice` 296→304），
    /// 因此形状从 [`NoteEvent`] 直接进声部 —— 见 [`PolyVoice::pitch_shape`]。
    #[must_use]
    fn fresh_voice(&self, pending: &PendingNote, pitch_shape: u16) -> PolyVoice {
        PolyVoice {
            active: true,
            osc1: pending.osc1,
            osc2: pending.osc2,
            gain: pending.gain,
            freq_hz: pending.freq_hz,
            start_sample: pending.start_sample,
            end_sample: pending.end_sample,
            env: pending.env,
            filter_env: pending.filter_env,
            filter: self.filter_template,
            fade_remaining: 0,
            pending: None,
            // ⭐ 空槽 / 硬窃取路径**没有**挂起音符 ⇒ ⭐ 频率哨兵取 `NaN`
            //（⭐ 与 `NaN` 的 `==` 恒为假 ⇒ `note_off` 的第二支路永不命中）。
            pending_freq_hz: f32::NAN,
            pending_released: false,
            pitch_shape,
        }
    }

    /// 按当前参数造一个"已 gate_on、电平 0"的包络。
    #[must_use]
    fn env_for(&self) -> Adsr {
        let mut env = Adsr::new();
        env.set_sample_rate(self.sample_rate);
        env.set_params(
            self.params.attack_s,
            self.params.decay_s,
            self.params.sustain,
            self.params.release_s,
        );
        env.reset();
        env.gate_on();
        env
    }

    /// 按当前参数造一个"已 `gate_on`、电平 0"的**滤波器包络**（`T-FIX-276`）。
    ///
    /// 与 [`Self::env_for`] 同一构造纪律：同一帧起振、同一份参数来源，因此
    /// 空槽 / 硬窃取 / 软窃取三条路径装的是同一个包络。
    #[must_use]
    fn filter_env_for(&self) -> Adsr {
        let mut env = Adsr::new();
        env.set_sample_rate(self.sample_rate);
        env.set_params(
            self.params.filter_env_attack_s,
            self.params.filter_env_decay_s,
            self.params.filter_env_sustain,
            self.params.filter_env_release_s,
        );
        env.reset();
        env.gate_on();
        env
    }
}

impl<const VOICES: usize> Default for PolySynth<VOICES> {
    fn default() -> Self {
        Self::new(48_000)
    }
}

/// 按参数在给定采样率下武装一个滤波器（含 `tan`，超越函数类）。
#[must_use]
fn configure_filter(params: &PolySynthParams, sample_rate: f32) -> LadderFilter {
    let mut filter = LadderFilter::new();
    filter.configure(
        sample_rate,
        params.cutoff_hz,
        params.resonance,
        params.drive,
    );
    filter
}

/// 把波表下标钳进库长度（`set_params` 时一次，之后触发不再需要库）。
#[must_use]
fn clamp_table(settings: OscSettings, tables: &PolySynthTables) -> OscSettings {
    OscSettings {
        table: settings.table.min(tables.len().saturating_sub(1)),
        ..settings
    }
}

/// 采样率下限钳制（与 `crate::MIN_SAMPLE_RATE` 同口径）。
#[must_use]
fn sanitise_sample_rate(sample_rate: u32) -> f32 {
    let value = sample_rate as f32;
    if value.is_finite() && value >= MIN_SAMPLE_RATE {
        value
    } else {
        MIN_SAMPLE_RATE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oscillator::{HOLLOW, ORGAN};

    /// **判据（新写，可红）**：`reset` 之后的复音合成器与**全新实例**在同样的触发
    /// 序列下逐位一致（全部声部槽位都归 `IDLE`）。
    ///
    /// 量什么：512 帧输出（`f32` 位型）。
    ///
    /// `reset` 只做一件事：把全部声部置为 `PolyVoice::IDLE`。注入实测：把它改成
    /// 只重置下标 0 的声部 ⇒ 其余槽位仍带旧状态，后续 `note_on` 会走窃取路径
    /// ⇒ 输出与全新实例不同，而**既有全量判据全绿** ⇒ 这条复位契约此前没有被守住。
    #[test]
    fn reset_reproduces_a_freshly_built_synth_bit_for_bit() {
        let tables = tables();
        let build = || {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth
        };
        let drive = |synth: &mut PolySynth<VOICES_PER_SLOT>| -> Vec<f32> {
            for (index, frequency) in [440.0f32, 554.37, 659.25].into_iter().enumerate() {
                let gain = 1.0 - 0.2 * index as f32;
                synth.note_on(NoteEvent::new(0, 96_000, frequency, gain), &tables);
            }
            let mut out = vec![0.0f32; 512];
            synth.render(&tables, 0, &mut out);
            out
        };
        let mut used = build();
        let _ = drive(&mut used);
        used.reset();
        let after = drive(&mut used);
        let fresh = drive(&mut build());
        assert_eq!(after, fresh, "reset 之后与全新实例不一致");
    }

    /// 单 bin DFT 的幅度（判据用；窗口为矩形，故读数含泄漏 —— 只用于"峰在不在"）。
    fn bin_magnitude(samples: &[f32], freq_hz: f32, sample_rate: f32) -> f64 {
        let mut re = 0.0f64;
        let mut im = 0.0f64;
        for (index, sample) in samples.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let phase =
                core::f64::consts::TAU * f64::from(freq_hz) * index as f64 / f64::from(sample_rate);
            re += f64::from(*sample) * phase.cos();
            im += f64::from(*sample) * phase.sin();
        }
        (re * re + im * im).sqrt() / samples.len() as f64 * 2.0
    }

    /// 判据（⭐ `note_off`）：⭐ **命中** ⇒ 返回 `1` 且声部进入 `Release`；⭐ **不命中** ⇒ 返回 `0`
    /// 且**不动**任何声部；⭐ 最后演示"⭐ **松键后声部真能被回收**"（⛔ 不是挂音）。
    ///
    /// ⚠ 本判据的 `end_sample` 取**有限值**：⭐ `retire_finished` 的谓词是
    /// `end_sample <= position && !env.is_active()` ⇒ ⭐ **活音符若用 `u64::MAX` 则永不回收**
    /// （⭐ 这一点已上报待裁，⛔ 本判据不冒充那条口径）。
    #[test]
    fn note_off_releases_only_the_matching_requested_frequency() {
        let tables = tables();
        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(PolySynthParams::new(), &tables);
        synth.note_on(NoteEvent::new(0, 96_000, 440.0, 1.0), &tables);
        assert_eq!(synth.active_voices(), 1, "前置：一个活跃声部");

        // ⭐ 不命中：⭐ 换一个频率 ⇒ 必须报 0，⛔ 且不许动声部。
        assert_eq!(synth.note_off(441.0), 0, "⭐ 频率不匹配 ⇒ 必须报 0");
        assert_eq!(synth.active_voices(), 1, "⭐ 不命中⛔ 不许动声部");

        // ⭐ 命中：⭐ 报 1，⭐ 且包络进 `Release`。
        assert_eq!(synth.note_off(440.0), 1, "⭐ 命中必须报 1");
        assert_eq!(
            synth.debug_voice(0).map(|voice| voice.2),
            Some(AdsrStage::Release),
            "⭐ 命中后声部必须在 release 段"
        );

        // ⭐ 松键有效：⭐ 默认 release 50 ms（48 kHz ⇒ 2400 帧）⇒ 给 3 倍余量再渲染 + 回收。
        let mut out = [0.0f32; 1];
        for frame in 0..7_200u64 {
            synth.render(&tables, frame, &mut out);
        }
        synth.retire_finished(7_200);
        assert_eq!(
            synth.active_voices(),
            0,
            "⭐ 松键后声部必须能被回收（⛔ 不是挂音）"
        );
    }

    /// 判据（T-FIX-275）：**同频重叠**时一次 `note_off` 只释放**一个**声部 ——
    /// 最早触发的那个（`start_sample` 最小，并列取下标最小），另一个仍按住的音符
    /// **不得**被送进释放段；重复松键才逐个放掉。
    ///
    /// 修前行为：`note_off` 遍历整个声部池，同频即 `gate_off` ⇒ 一次松键把两个
    /// 同音声部一起截短（实时试听/实时 MIDI 的同音重叠现场）。
    #[test]
    fn note_off_releases_one_of_two_overlapping_same_frequency_voices() {
        let tables = tables();
        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(PolySynthParams::new(), &tables);
        // 两个请求频率相同的声部，起点不同：0（早）与 96（晚）。
        synth.note_on(NoteEvent::new(0, u64::MAX, 440.0, 1.0), &tables);
        synth.note_on(NoteEvent::new(96, u64::MAX, 440.0, 0.8), &tables);
        assert_eq!(synth.active_voices(), 2, "前置：两个同频活跃声部");

        // 一次松键 ⇒ 只放掉最早触发的那个；另一个必须还在鸣（⛔ 不是 Release）。
        assert_eq!(synth.note_off(440.0), 1, "一次松键只能释放一个声部");
        let first = synth.debug_voice(0).expect("声部 0");
        let second = synth.debug_voice(1).expect("声部 1");
        assert_eq!(
            first.2,
            AdsrStage::Release,
            "最早触发的声部（start_sample=0，落在 0 号槽）必须进 Release：{first:?}"
        );
        assert!(
            matches!(
                second.2,
                AdsrStage::Attack | AdsrStage::Decay | AdsrStage::Sustain
            ),
            "另一个同频声部必须仍按住（⛔ 被一起截短）：{second:?}"
        );

        // 第二次松键才放掉第二个；第三次没有可放的了。
        assert_eq!(synth.note_off(440.0), 1, "第二次松键释放第二个声部");
        assert_eq!(
            synth.debug_voice(1).map(|voice| voice.2),
            Some(AdsrStage::Release),
            "第二个声部这次必须进 Release"
        );
        assert_eq!(
            synth.note_off(440.0),
            1,
            "两个同频声部全在 Release ⇒ 维持旧口径：重复松键仍命中最先那个（gate_off 幂等）"
        );
        assert_eq!(synth.active_voices(), 2, "释放 ≠ 回收：两个声部都还在池里");
    }

    /// 判据（T-FIX-275 配套）：选择键是 `start_sample` **而不是**池内下标 ——
    /// 后触发但先占用小下标的声部，⛔ 不许抢在更早触发的声部前面被放掉。
    #[test]
    fn note_off_picks_the_earliest_start_sample_not_the_lowest_slot() {
        let tables = tables();
        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(PolySynthParams::new(), &tables);
        // 先占池 0 号槽但起点晚；再占池 1 号槽但起点早。
        synth.note_on(NoteEvent::new(480, u64::MAX, 440.0, 1.0), &tables);
        synth.note_on(NoteEvent::new(0, u64::MAX, 440.0, 1.0), &tables);
        assert_eq!(synth.active_voices(), 2, "前置：两个同频活跃声部");

        assert_eq!(synth.note_off(440.0), 1, "一次松键只能释放一个");
        assert_eq!(
            synth.debug_voice(1).map(|voice| voice.2),
            Some(AdsrStage::Release),
            "start_sample 更小的 1 号槽必须被选中（⛔ 按下标挑 0 号槽）"
        );
        assert!(
            matches!(
                synth.debug_voice(0).map(|voice| voice.2),
                Some(AdsrStage::Attack | AdsrStage::Decay | AdsrStage::Sustain)
            ),
            "起点更晚的 0 号槽必须仍在按住"
        );
    }

    /// 判据（⭐ `size_of` **实测并钉死**，⛔ 不写在注释里）：⭐ `PolyVoice` 的字节数。
    ///
    /// ⚠ 口径：⭐ `note_off` 的配对字段 `freq_hz: f32`、⭐ 挂起音符两支路的新字段
    /// `pending_freq_hz: f32` ＋ `pending_released: bool`、⭐ `#311b` 的
    /// `pitch_shape: u16` 都长在 `PolyVoice` 上 ⇒ ⭐ 本判据把它们一起钉住；
    /// ⭐ 若未来有人再加字段，⭐ 这条会红并提示重新测量。
    ///
    /// ⚠ ⭐ **加字段不一定改 `size_of`**：⭐ `PolyVoice` 是默认 `repr(Rust)` ⇒ ⭐ 编译器
    /// **可以重排字段**填进对内部的填充字节 ⇒ ⭐ 加 `pending_freq_hz`（4 B）＋
    /// `pending_released`（1 B）之后实测**仍是 `296`**；⭐ `#311b` 再加
    /// `pitch_shape: u16` **也还是 `296`**（字段和 294 → 296，正好填进尾部 padding
    /// ⇒ ⭐ 每个声部 `0` 字节净增；⭐ 对内部字节布局的断言见本判据的实测值，⛔ 不是推算）。
    ///
    /// ⚠ **为什么不是加在 `PendingNote` 上**：那一只现在**恰好** 128 字节（没有可用的
    /// padding）⇒ 加 `u16` 会把 `Option<PendingNote>` 撑到 `136`、本结构撑到 `304`
    /// （本机临时探针实测 `PendingPlus=136 / VoicePlus=304 / VoiceBendOnly=296`）。
    /// 因此 `#311b` 选择把形状只放在声部上、被窃取时直接改写
    /// [`PolyVoice::pitch_shape`]（淡出窗口内不更新音高）。
    ///
    /// ⚠ **`T-FIX-276` 实测 `304 → 384`**：`PolyVoice` 新增 `filter_env: Adsr`
    /// （滤波器包络，与振幅包络同一帧 `gate_on/off`）。`Adsr` 内部存三段时间、三档电平
    /// 与采样率系数，实测 **+80 B/声部**；`PendingNote` 同样多带一只（`Option<PendingNote>`
    /// 随之上移，`fresh_voice` / 提升点原样搬运）。
    ///
    /// ⚠ **每槽成本（`T-FIX-276` 之后重算）**：⭐ `VOICES_PER_TRACK = 16` ⇒ ⭐ 一个
    /// 轨道槽的声部池 = `384 × 16` = **`6144`** 字节（⭐ 跨 16 个音轨 = `98304` 字节；
    /// ⭐ 本判据钉住单声部这一格）。与 `P5` 的 304 相比每轨 +1280 B、16 轨 +20480 B
    /// —— 这是"每声部一套滤波器包络"的代价，包络状态必须逐声部独立（共用一只就无法
    /// 各音符各自起落）。
    ///
    /// ⚠ **本轮改动（`P5`，驱动刻度重做）实测 `296 → 304`**：`LadderFilter` 新增
    /// `makeup: f32`（驱动级的输出补偿，见 `filter.rs` 的 `DRIVE_REFERENCE`）。
    /// `PolyVoice` 里塞进 4 B 之后越过 8 字节对齐 ⇒ 实测 `304`（+8 B/声部
    /// ⇒ 一个轨道槽 +128 B、16 轨 +2048 B）。**没有**把它做成 `process` 里现算：
    /// 那是每样本一次除法 + 一次有理式求值，乘 16 声部 × 48 kHz 是 2.3 M 次/秒，
    /// 而 `configure` 只在换音色时调用一次 ⇒ 存下来是划算的那一侧。
    #[test]
    fn the_voice_size_is_pinned_after_adding_the_requested_frequency() {
        let size = core::mem::size_of::<PolyVoice>();
        eprintln!("DIAGNOSTIC PolyVoice size_of = {size}");
        // ⭐ **实测值**（本机 48 kHz 构建，⭐ `T-FIX-276` 加第二只 `Adsr` 之后重取）：⭐ `384` 字节。
        // ⭐ 加 `freq_hz: f32` 之前是 `292`；⭐ `pending_freq_hz` ＋ `pending_released`
        // 两字段实测落进既有填充；⭐ `pitch_shape: u16` 填进尾部 2 B padding（仍 296）；
        // ⭐ `P5` 的 `makeup: f32` 越过 8 B 对齐 ⇒ `304`。
        assert_eq!(
            size, 384,
            "size_of::<PolyVoice>() = {size}（⭐ 实测 384；⭐ `T-FIX-276` 的 `filter_env: Adsr` +80，\
             上一票 304）⇒ 布局变了 ⇒ 重新测量并把新值钉在这里"
        );
    }

    /// ⭐ **判据（`#311b` 的正对照）**：没有音高形状 ⇒ `render_with_pitch(…, None)`
    /// 与 [`PolySynth::render`] **逐位相同**，且探针**一次都不被调用**。
    ///
    /// 两条腿都必要：
    /// - "逐位相同"证明加这条通道没有动默认音频（空曲线的工程因此逐字节不变）；
    /// - "零调用"证明它不是靠"乘 1.0"蒙对的 —— 有形状但探针给 `0.0` 的那一臂
    ///   **也**逐位相同（`exp2(0) == 1.0` 精确、`phase_increment(440×1.0)` 与触发路径
    ///   同一个算式），这一臂反过来钉住"网格重算本身不引入噪声"。
    #[test]
    fn an_empty_pitch_probe_is_bit_identical_to_plain_render() {
        let tables = tables();
        let build = || {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth.note_on(NoteEvent::new(0, 96_000, 440.0, 1.0), &tables);
            synth
        };
        let mut plain = build();
        let mut reference = vec![0.0f32; 512];
        plain.render(&tables, 0, &mut reference);

        // ① 无探针：与 `render` 逐位相同。
        let mut none_arm = build();
        let mut with_none = vec![0.0f32; 512];
        none_arm.render_with_pitch(&tables, 0, &mut with_none, None);
        assert_eq!(
            with_none.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            reference.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "render_with_pitch(None) 必须与 render 逐位相同"
        );

        // ② 有探针但声部**没有**形状 ⇒ 探针零调用，输出仍逐位相同。
        let mut shape_none = build();
        let calls = core::cell::Cell::new(0u32);
        let probe = |_shape: u16, _local: u64| -> f32 {
            calls.set(calls.get() + 1);
            0.0
        };
        let mut with_shape_none = vec![0.0f32; 512];
        shape_none.render_with_pitch(
            &tables,
            0,
            &mut with_shape_none,
            Some(&probe as &dyn Fn(u16, u64) -> f32),
        );
        assert_eq!(calls.get(), 0, "没有形状的声部⛔ 不许调用探针");
        assert_eq!(
            with_shape_none
                .iter()
                .map(|s| s.to_bits())
                .collect::<Vec<_>>(),
            reference.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "没有形状 ⇒ 逐位相同"
        );

        // ③ 有形状、探针恒返回 0 ⇒ 逐位相同（网格重算不引入数值差）。
        let mut zero_bend = {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth.note_on(
                NoteEvent::new(0, 96_000, 440.0, 1.0).with_pitch_shape(0),
                &tables,
            );
            synth
        };
        let zero = |_shape: u16, _local: u64| -> f32 { 0.0 };
        let mut with_zero = vec![0.0f32; 512];
        zero_bend.render_with_pitch(
            &tables,
            0,
            &mut with_zero,
            Some(&zero as &dyn Fn(u16, u64) -> f32),
        );
        assert_eq!(
            with_zero.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            reference.iter().map(|s| s.to_bits()).collect::<Vec<_>>(),
            "探针恒 0 的弯音声部必须与未弯逐位相同（exp2(0) 精确为 1）"
        );
    }

    /// ⭐ **判据（`#311b`）**：音高网格**按音符局部样本**走、且与块切分无关。
    ///
    /// 量什么：同一事件、同一探针（`cents = local × 0.01`），用 **1 次 1024 帧** 与
    /// **64 次 16 帧 / 4 次 256 帧** 渲染同一段，三种切法的样本位模式必须**逐位相同**。
    ///
    /// 这条正是离线导出侧已提交的不变量（`engine_source.rs`："64/128/256 帧三种切法
    /// ⇒ 三个位级摘要必须相同"）在器件这一层的对应物：把网格钉在**调用块**上会让它红。
    #[test]
    fn the_pitch_grid_is_anchored_to_the_note_and_not_to_the_caller_block() {
        let tables = tables();
        let frames_total = 1024usize;
        let probe = |_shape: u16, local: u64| -> f32 {
            #[allow(clippy::cast_precision_loss)]
            {
                (local as f32) * 0.01
            }
        };
        let render_with = |chunk: usize| -> Vec<u32> {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth.note_on(
                NoteEvent::new(0, 96_000, 440.0, 1.0).with_pitch_shape(0),
                &tables,
            );
            let mut bits = Vec::with_capacity(frames_total);
            let mut buffer = vec![0.0f32; chunk];
            let mut position = 0u64;
            while position < frames_total as u64 {
                synth.render_with_pitch(
                    &tables,
                    position,
                    &mut buffer,
                    Some(&probe as &dyn Fn(u16, u64) -> f32),
                );
                bits.extend(buffer.iter().map(|sample| sample.to_bits()));
                #[allow(clippy::cast_possible_truncation)]
                {
                    position += chunk as u64;
                }
            }
            bits
        };
        let whole = render_with(frames_total);
        let at_16 = render_with(16);
        let at_256 = render_with(256);
        assert_eq!(whole, at_16, "16 帧切法与整块必须逐位相同");
        assert_eq!(whole, at_256, "256 帧切法与整块必须逐位相同");
    }

    /// ⭐ **判据（`#311b` 的"弯音真的发声"器件级那一半）**：`+1200 cents` ⇒
    /// 谱峰从 **440 Hz** 移到 **880 Hz**（读数给数，⛔ 只说"变了"不算）。
    #[test]
    fn a_full_octave_bend_moves_the_spectral_peak_from_440_to_880() {
        let tables = tables();
        let render = |cents: f32| -> Vec<f32> {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth.note_on(
                NoteEvent::new(0, 96_000, 440.0, 1.0).with_pitch_shape(0),
                &tables,
            );
            let probe = move |_shape: u16, _local: u64| cents;
            let mut out = vec![0.0f32; 8_192];
            synth.render_with_pitch(
                &tables,
                0,
                &mut out,
                Some(&probe as &dyn Fn(u16, u64) -> f32),
            );
            out
        };
        let flat = render(0.0);
        let bent = render(1_200.0);
        // 跳过 5 ms attack 的前 256 帧，其余整段参与单 bin DFT。
        let flat = &flat[256..];
        let bent = &bent[256..];
        let flat_440 = bin_magnitude(flat, 440.0, 48_000.0);
        let flat_880 = bin_magnitude(flat, 880.0, 48_000.0);
        let bent_440 = bin_magnitude(bent, 440.0, 48_000.0);
        let bent_880 = bin_magnitude(bent, 880.0, 48_000.0);
        eprintln!(
            "### [bend] flat 440={flat_440:.9} 880={flat_880:.9} | bent 440={bent_440:.9} 880={bent_880:.9}"
        );
        assert!(
            flat_440 > 10.0 * flat_880,
            "未弯时谱峰在 440（440={flat_440}, 880={flat_880}）"
        );
        assert!(
            bent_880 > 10.0 * bent_440,
            "+1200 cents 之后谱峰必须在 880（440={bent_440}, 880={bent_880}）"
        );
    }

    /// ⭐ **判据（`#311b`）**：弯音进行中 `note_off` 的配对键**仍是 base 频率**。
    ///
    /// 逐字：`note_off(base)` ⇒ **1**；`note_off(880.0)`（弯后的频率）⇒ **0**，
    /// 且声部**不动**；命中后包络进 `Release`、松键能被回收（⛔ 不漏释放）。
    ///
    /// 这条钉的是"弯音⛔ 写 `voice.freq_hz`／`osc.level_freq`，只写 `inc`／`level`"。
    #[test]
    fn note_off_pairs_by_the_base_frequency_while_the_note_is_bent() {
        let tables = tables();
        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(PolySynthParams::new(), &tables);
        synth.note_on(
            NoteEvent::new(0, 96_000, 440.0, 1.0).with_pitch_shape(0),
            &tables,
        );
        let probe = |_shape: u16, _local: u64| -> f32 { 1_200.0 };
        let mut out = vec![0.0f32; 512];
        synth.render_with_pitch(
            &tables,
            0,
            &mut out,
            Some(&probe as &dyn Fn(u16, u64) -> f32),
        );
        assert!(out.iter().any(|sample| *sample != 0.0), "前置：真的在响");

        // 弯后的频率不是配对键 ⇒ 报 0，⛔ 不动声部。
        assert_eq!(synth.note_off(880.0), 0, "⛔ 880.0（弯后）不是配对键");
        assert_eq!(synth.active_voices(), 1, "不命中⛔ 不许动声部");
        assert!(
            matches!(
                synth.debug_voice(0).map(|voice| voice.2),
                Some(AdsrStage::Attack | AdsrStage::Decay)
            ),
            "不命中时声部必须仍在起振/衰减段（⛔ 没有被误释放）：{:?}",
            synth.debug_voice(0).map(|voice| voice.2)
        );

        // base 频率才是配对键 ⇒ 报 1，进 Release。
        assert_eq!(synth.note_off(440.0), 1, "base 频率必须配对成功");
        assert_eq!(
            synth.debug_voice(0).map(|voice| voice.2),
            Some(AdsrStage::Release),
            "命中后必须进 release 段"
        );

        // 松键有效：7 200 帧（50 ms 释放的 3 倍余量）之后声部可回收。
        let mut tiny = [0.0f32; 1];
        for frame in 0..7_200u64 {
            synth.render_with_pitch(
                &tables,
                frame,
                &mut tiny,
                Some(&probe as &dyn Fn(u16, u64) -> f32),
            );
        }
        synth.retire_finished(7_200);
        assert_eq!(
            synth.active_voices(),
            0,
            "弯音中的松键必须真能回收（⛔ 不是挂音）"
        );
    }

    fn tables() -> PolySynthTables {
        PolySynthTables::from_recipes(&[HOLLOW, ORGAN])
    }

    fn render_note(params: PolySynthParams, frames: usize) -> Vec<f32> {
        let tables = tables();
        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(params, &tables);
        synth.note_on(NoteEvent::new(0, 96_000, 440.0, 1.0), &tables);
        let mut out = vec![0.0f32; frames];
        synth.render(&tables, 0, &mut out);
        out
    }

    /// 默认参数：单振荡器、滤波器旁通、包络 5/80/0.7/50 ms。
    #[test]
    fn default_params_match_the_moved_engine_tone() {
        let params = PolySynthParams::new();
        assert_eq!(params.osc1(), OscSettings::new(0, 1.0, 0.0));
        assert_eq!(params.osc2(), OscSettings::off());
        assert!(!params.osc2().is_on());
        assert!(params.filter_bypass());
        assert_eq!(params.attack_s(), 0.005);
        assert_eq!(params.decay_s(), 0.08);
        assert_eq!(params.sustain(), 0.7);
        assert_eq!(params.release_s(), 0.05);
        assert_eq!(params, PolySynthParams::default());
    }

    /// 波表库：空切片退回**一张** `HOLLOW` 表（不静音、不 panic）。
    #[test]
    fn an_empty_recipe_list_still_yields_one_table() {
        let tables = PolySynthTables::from_recipes(&[]);
        assert_eq!(tables.len(), 1);
        assert!(!tables.is_empty());
        // 越界下标被钳到最后一张表（不 panic）。
        assert_eq!(
            tables.level_for(999, 440.0, 48_000.0),
            tables.level_for(0, 440.0, 48_000.0)
        );
    }

    /// A4 = 440 Hz 的基频落在 440 Hz 的 bin 上（单 bin DFT，单位 Hz 的判据见集成测试）。
    #[test]
    fn a4_puts_its_energy_in_the_440_hz_bin() {
        let out = render_note(PolySynthParams::new(), 4_800);
        let at_440 = bin_magnitude(&out, 440.0, 48_000.0);
        let at_200 = bin_magnitude(&out, 200.0, 48_000.0);
        let at_900 = bin_magnitude(&out, 900.0, 48_000.0);
        assert!(at_440 > 0.1, "440 Hz bin 太弱: {at_440:.6}");
        assert!(
            at_440 > 20.0 * at_200,
            "440 vs 200: {at_440:.6} / {at_200:.6}"
        );
        assert!(
            at_440 > 5.0 * at_900,
            "440 vs 900: {at_440:.6} / {at_900:.6}"
        );
    }

    /// 双振荡器：`osc2` 失谐 −1200 音分（低一个八度）⇒ 220 Hz 的 bin 显著抬高。
    #[test]
    fn the_second_oscillator_adds_its_own_fundamental() {
        let single = render_note(PolySynthParams::new(), 4_800);
        let dual = render_note(
            PolySynthParams::new().with_oscillators(
                OscSettings::new(0, 1.0, 0.0),
                OscSettings::new(1, 0.5, -1_200.0),
            ),
            4_800,
        );
        let single_220 = bin_magnitude(&single, 220.0, 48_000.0);
        let dual_220 = bin_magnitude(&dual, 220.0, 48_000.0);
        assert!(
            dual_220 > 20.0 * single_220,
            "第二条振荡器必须带来它自己的基频: 单 {single_220:.6} / 双 {dual_220:.6}"
        );
        // 两个声部的和必须仍然有限。
        assert!(
            !dual.is_empty(),
            "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
        );
        assert!(dual.iter().all(|sample| sample.is_finite()));
    }

    /// 关掉的 `osc2` 支路**不改变任何一个位**（引擎侧逐位不变的前提）。
    #[test]
    fn an_off_second_oscillator_is_bit_identical() {
        let a = render_note(PolySynthParams::new(), 2_048);
        let b = render_note(
            PolySynthParams::new().with_oscillators(
                OscSettings::new(0, 1.0, 0.0),
                OscSettings::new(1, 0.0, 700.0),
            ),
            2_048,
        );
        let a_bits: Vec<u32> = a.iter().map(|s| s.to_bits()).collect();
        let b_bits: Vec<u32> = b.iter().map(|s| s.to_bits()).collect();
        assert_eq!(a_bits, b_bits, "level = 0 的支路必须完全不参与");
    }

    /// 退化参数不产生 `NaN`/`inf`，也不静音。
    #[test]
    fn degenerate_params_stay_finite_and_audible() {
        let params = PolySynthParams::new()
            .with_filter(f32::NAN, f32::INFINITY, f32::NEG_INFINITY, false)
            .with_envelope(f32::NAN, -1.0, f32::NAN, f32::INFINITY)
            .with_oscillators(
                OscSettings::new(usize::MAX, f32::NAN, f32::NAN),
                OscSettings::new(usize::MAX, f32::INFINITY, f32::INFINITY),
            );
        let out = render_note(params, 2_048);
        assert!(
            !out.is_empty(),
            "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
        );
        assert!(
            out.iter().all(|sample| sample.is_finite()),
            "退化参数产生了非有限值"
        );
        assert!(
            out.iter().any(|sample| *sample != 0.0),
            "退化参数把链路弄成静音"
        );
    }

    /// 窃取是确定性的：同一夹具两次，逐位相同，且被窃取的声部数相同。
    #[test]
    fn stealing_is_deterministic() {
        let mut active = Vec::new();
        let mut bits = Vec::new();
        for _ in 0..2 {
            let tables = tables();
            let mut synth = PolySynth::<4>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            for index in 0..4u64 {
                synth.note_on(
                    NoteEvent::new(index * 128, 96_000, 100.0 + index as f32 * 10.0, 1.0),
                    &tables,
                );
            }
            // 先让包络真的在发声，再逼出窃取（见 `the_earliest_voice_is_stolen_first`
            // 的注释：在电平为 0 的声部上淡出会一帧就回收）。
            let mut warmup = vec![0.0f32; 500];
            synth.render(&tables, 0, &mut warmup);
            synth.note_on(NoteEvent::new(2_000, 96_000, 4_000.0, 1.0), &tables);
            assert_eq!(synth.voice_steals(), 1);
            let mut out = vec![0.0f32; 1_024];
            synth.render(&tables, 500, &mut out);
            bits.push(out.iter().map(|s| s.to_bits()).collect::<Vec<u32>>());
            active.push(synth.active_voices());
        }
        assert_eq!(bits[0], bits[1], "窃取必须逐位确定");
        assert_eq!(active[0], active[1]);
        assert_eq!(active[0], 4, "夹具必须始终是 4 个活跃声部");
    }

    /// 池满时被窃取的是"最早触发"的那个声部（优先级相同 ⇒ 取 `start_sample` 最小者）。
    ///
    /// 身份口径：每个初始音符给一个**互不相同的 `end_sample`**（都在很远的将来，
    /// 因此渲染窗口里不会有声部自然退役），两个新音符给另外两个值；
    /// `note_on` 在被窃取的槽位上**立刻**写入新音符的 `end_sample`
    ///（`victim.end_sample = pending.end_sample`）⇒ 读出那个槽位的下标，
    /// 就是"窃取的是哪一个"的机械读数。
    #[test]
    fn the_earliest_voice_is_stolen_first() {
        let tables = tables();
        let mut synth = PolySynth::<4>::new(48_000);
        synth.set_params(PolySynthParams::new(), &tables);
        for index in 0..4u64 {
            synth.note_on(
                NoteEvent::new(index * 128, 90_001 + index, 200.0, 1.0),
                &tables,
            );
        }
        let holder = |synth: &PolySynth<4>, tag: u64| -> Option<usize> {
            (0..4).find(|index| {
                synth
                    .debug_voice(*index)
                    .is_some_and(|state| state.1 == tag)
            })
        };

        // ⚠ 先渲染 500 帧：包络必须已经真的在发声（sustain）。若在"刚 gate_on、电平还是 0"
        // 的声部上开始淡出，`Adsr` 从 0 释放 ⇒ 一帧就判静音、声部被回收，
        // 窃取的淡出根本不会发生（本线实测踩到过：`voice_steals` 只有 1）。
        let mut warmup = vec![0.0f32; 500];
        synth.render(&tables, 0, &mut warmup);

        // 第 5 个音符：池满 ⇒ 恰好一次窃取；起点最小（0）的下标 0 被拿走。
        synth.note_on(NoteEvent::new(2_000, 99_999, 4_000.0, 1.0), &tables);
        assert_eq!(synth.voice_steals(), 1);
        assert_eq!(
            holder(&synth, 99_999),
            Some(0),
            "必须先窃取最早触发的下标 0"
        );

        // 走完 3 ms 淡出（144 帧）⇒ 挂起的新音符在下标 0 上换入。
        // 它的起点是 2000（`pending.start_sample.max(now)` 取大者），
        // 而其余声部的起点仍是 128 / 256 / 384 ⇒ 最早者变成下标 1。
        let mut fade = vec![0.0f32; 200];
        synth.render(&tables, 500, &mut fade);

        synth.note_on(NoteEvent::new(2_100, 88_888, 5_000.0, 1.0), &tables);
        assert_eq!(synth.voice_steals(), 2);
        assert_eq!(holder(&synth, 88_888), Some(1), "第二次必须窃取下标 1");
        assert_eq!(
            holder(&synth, 99_999),
            Some(0),
            "下标 0 此刻是新音符，不该再被窃取"
        );

        // 渲染不得 panic，输出必须有限。
        let mut out = [0.0f32; 8];
        synth.render(&tables, 2_100, &mut out);
        assert!(
            !out.is_empty(),
            "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
        );
        assert!(out.iter().all(|sample| sample.is_finite()));
    }

    /// 窃取的**第三级**口径：`start_sample` 并列时取**下标最小**者。
    ///
    /// ⚠ 这条判据是**注入 I3 逼出来的**：把三级比较的第三项从 `index` 改成
    /// `usize::MAX - index` 之后，`the_earliest_voice_is_stolen_first` 与集成的 P5
    /// **都没有变红** —— 因为那两个夹具的 4 个声部起点互不相同
    /// （0/128/256/384），比较在**第二项**就分出胜负，第三项从未被走到。
    /// 这里把 4 个声部的起点全部设成 0（和弦：同一时刻起音），逼出真正的并列。
    #[test]
    fn ties_on_start_sample_are_broken_by_the_smallest_index() {
        let tables = tables();
        let mut synth = PolySynth::<4>::new(48_000);
        synth.set_params(PolySynthParams::new(), &tables);
        for index in 0..4u64 {
            // 起点**全部为 0**、终点互不相同（身份标签）。
            synth.note_on(
                NoteEvent::new(0, 90_010 + index, 200.0 + index as f32, 1.0),
                &tables,
            );
        }
        let mut warmup = vec![0.0f32; 500];
        synth.render(&tables, 0, &mut warmup);
        let holder = |synth: &PolySynth<4>, tag: u64| -> Option<usize> {
            (0..4).find(|index| {
                synth
                    .debug_voice(*index)
                    .is_some_and(|state| state.1 == tag)
            })
        };

        // 第一次窃取：4 个声部起点并列 ⇒ 下标最小者（0）。
        synth.note_on(NoteEvent::new(900, 99_999, 1_500.0, 1.0), &tables);
        assert_eq!(synth.voice_steals(), 1);
        assert_eq!(
            holder(&synth, 99_999),
            Some(0),
            "起点并列时必须取下标最小者"
        );

        // 走完淡出 ⇒ 下标 0 换成新音符（起点 900）；下标 1/2/3 仍然并列在起点 0。
        let mut fade = vec![0.0f32; 200];
        synth.render(&tables, 500, &mut fade);

        synth.note_on(NoteEvent::new(901, 88_888, 1_700.0, 1.0), &tables);
        assert_eq!(synth.voice_steals(), 2);
        assert_eq!(
            holder(&synth, 88_888),
            Some(1),
            "并列集合缩小到 1/2/3 之后，必须取下标 1"
        );
    }

    /// 旁通**不是**"把系数取成透明"：旁通输出与"在旁通截止频率上真的开一个低通"
    /// 的输出必须**不同**。
    ///
    /// ⚠ 这条判据是**注入 I7 逼出来的**：把 `render` 里两处 `if !filter_bypass`
    /// 都改成恒真（"旁通时仍然 process"）之后，
    /// `crates/yeban-engine/tests/synth_filter.rs` 的 F1 **没有变红** ——
    /// F1 的两个臂是"旁通 vs 默认（也是旁通）"与"旁通 vs 300 Hz 低通"，
    /// 前者在注入下两边**同时**被滤波 ⇒ 仍然相等；后者仍然不等。
    /// 也就是说"旁通 = 20 kHz 透明滤波"这种错法在 F1 下是**不可见**的。
    ///
    /// 这里补上真正缺的那一个臂：把"旁通"与"显式在 20 kHz 上开低通"直接对比
    ///（`ToneParams::bypass` 用的就是这个 20 kHz 的占位截止频率）。
    #[test]
    fn bypass_is_not_a_transparent_filter() {
        let bypassed = render_note(PolySynthParams::new(), 2_048);
        let transparent = render_note(
            PolySynthParams::new().with_filter(TONE_BYPASS_CUTOFF_HZ, 0.0, 0.0, false),
            2_048,
        );
        assert!(
            bypassed.iter().any(|sample| *sample != 0.0),
            "夹具必须真的出声"
        );
        assert_ne!(
            bypassed.iter().map(|s| s.to_bits()).collect::<Vec<u32>>(),
            transparent
                .iter()
                .map(|s| s.to_bits())
                .collect::<Vec<u32>>(),
            "旁通路径与'20 kHz 透明低通'必须是不同的位模式（否则旁通等于没做）"
        );
    }

    /// 硬窃取（淡出 = 0）与软窃取的输出**不同**，且硬窃取的样本跳变更大。
    #[test]
    fn hard_stealing_jumps_more_than_soft_stealing() {
        let step = |fade: u32| -> f32 {
            let tables = tables();
            let mut synth = PolySynth::<2>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth.note_on(NoteEvent::new(0, 96_000, 110.0, 1.0), &tables);
            synth.note_on(NoteEvent::new(0, 96_000, 110.0, 1.0), &tables);
            synth.set_steal_fade_frames(fade);
            let mut out = vec![0.0f32; 1_024];
            synth.render(&tables, 0, &mut out);
            synth.note_on(NoteEvent::new(1_024, 96_000, 4_186.0, 1.0), &tables);
            let mut after = vec![0.0f32; 256];
            synth.render(&tables, 1_024, &mut after);
            after
                .windows(2)
                .fold(0.0f32, |worst, pair| worst.max((pair[1] - pair[0]).abs()))
        };
        let soft = step(steal_fade_frames_for(48_000.0));
        let hard = step(0);
        assert!(
            hard > soft,
            "硬窃取的样本跳变必须更大: 硬 {hard:.6} / 软 {soft:.6}"
        );
    }

    /// **判据（新写，可红）**：换采样率之后，在响声部的**系数**与"在新采样率下
    /// 同刻新触发的声部"逐位相同；而**状态**（相位、包络电平、起止、淡出）一个都不动。
    ///
    /// 量什么：① 每个在响声部的 `osc1`/`osc2` 的 `inc` 与 `level` 对
    /// `phase_increment` / `level_for_freq` 的**位型比较**（单位：`u32` 与级号）；
    /// ② 声部低通的 `coefficient()` / `feedback()` 的位型比较；③ 换采样率前后
    /// 相位与包络电平的**不变量**（单位：`u32` / `f32`）。
    ///
    /// 为什么两条一起断言：只断言 ① 的话，"重算时顺手把相位清零"（等于重触发，
    /// 会切断在鸣的音符）也会绿。③ 正是把那条错法变红的半边。
    ///
    /// 注入（本机实测过）：把 [`PolySynth::set_sample_rate`] 里的
    /// `retune_sounding_voices` 调用删掉 ⇒ ① 的 `inc` 分支变红（实得 48000 Hz 下的
    /// 增量，期望 96000 Hz 下的）；把 [`OscState::retune`] 里补一句 `self.phase = 0`
    /// ⇒ ③ 变红。
    #[test]
    fn a_sample_rate_change_retunes_the_sounding_voices() {
        let tables = tables();
        let params = PolySynthParams::new()
            .with_oscillators(OscSettings::new(0, 1.0, 0.0), OscSettings::new(1, 0.5, 7.0))
            .with_filter(1_200.0, 0.4, 0.3, false)
            .with_envelope(0.05, 0.2, 0.6, 0.2);

        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(params, &tables);
        // 三个音符：一个在鸣、一个短命（换采样率时已在释放段）、一个把池填满。
        synth.note_on(NoteEvent::new(0, 10_000_000, 220.0, 1.0), &tables);
        synth.note_on(NoteEvent::new(0, 10_000_000, 440.0, 1.0), &tables);
        synth.note_on(NoteEvent::new(0, 1_000, 880.0, 1.0), &tables);
        let mut warm = vec![0.0f32; 512];
        synth.render(&tables, 0, &mut warm);

        // 换采样率之前把"必须不动"的那几样抄下来。
        let before: Vec<(u32, f32)> = synth
            .voices
            .iter()
            .filter(|voice| voice.active)
            .map(|voice| (voice.osc1.phase, voice.env.value()))
            .collect();
        assert_eq!(before.len(), 3, "夹具必须真的有三个在响声部");

        synth.set_sample_rate(96_000);

        let mut checked = 0usize;
        for (index, voice) in synth.voices.iter().enumerate() {
            if !voice.active {
                continue;
            }
            // ① 两条支路的 inc 与 mip 级：必须等于"在 96 kHz 下重新解析同一个音符"。
            for osc in [voice.osc1, voice.osc2] {
                assert_eq!(
                    osc.inc,
                    phase_increment(osc.level_freq, 96_000.0),
                    "声部 {index}: osc.inc 没有重算到 96 kHz"
                );
                assert_eq!(
                    osc.level,
                    tables.level_for(osc.table, osc.level_freq, 96_000.0),
                    "声部 {index}: osc.level 没有重算到 96 kHz（换采样率后可能混叠）"
                );
            }
            // ② 声部低通：与 `configure_filter(.., 96000)` 的读数逐位相同。
            let reference = configure_filter(&params, 96_000.0);
            assert_eq!(
                voice.filter.coefficient().to_bits(),
                reference.coefficient().to_bits(),
                "声部 {index}: 滤波器系数没有重算到 96 kHz"
            );
            assert_eq!(
                voice.filter.feedback().to_bits(),
                reference.feedback().to_bits(),
                "声部 {index}: 滤波器反馈没有重算到 96 kHz"
            );
            checked += 1;
        }
        assert_eq!(checked, 3, "覆盖度不足：只有 {checked} 个在响声部被检查");

        // ③ 状态不变量：相位与包络电平一个比特都没动（换采样率不是重触发）。
        let after: Vec<(u32, f32)> = synth
            .voices
            .iter()
            .filter(|voice| voice.active)
            .map(|voice| (voice.osc1.phase, voice.env.value()))
            .collect();
        assert_eq!(
            before, after,
            "换采样率必须保留在响声部的相位与包络电平（不许重触发）"
        );

        // 对照：换回 48 kHz 之后，系数必须与"一开始就在 48 kHz"的那台逐位相同。
        synth.set_sample_rate(48_000);
        for voice in synth.voices.iter().filter(|voice| voice.active) {
            for osc in [voice.osc1, voice.osc2] {
                assert_eq!(osc.inc, phase_increment(osc.level_freq, 48_000.0));
                assert_eq!(
                    osc.level,
                    tables.level_for(osc.table, osc.level_freq, 48_000.0)
                );
            }
        }
    }

    /// **判据（新写，可红）**：一句话——换采样率之后，在响声部的**包络时标**跟着
    /// 新采样率走。
    ///
    /// 量什么：从起振到 `AdsrStage::Decay` 的**帧数**（单位：帧）。参照是
    /// `attack_s × 采样率`（`Adsr` 的线性起振恰好在 `value >= 1.0` 那一帧换段），
    /// 因此这条判据与"包络系数用了哪个采样率"一一对应。
    ///
    /// 夹具：48000 下 `note_on`（此时声部已 `active`、包络电平 0），**一帧都不渲染**
    /// 就换到 96000 —— 于是整个起振段都在新采样率下走。期望 `0.05 s × 96000` =
    /// **4800 帧**；不重算包络系数时它是 2400 帧（差整整一倍）。
    /// 容差 ±2 帧是为了容 `1/(a·fs)` 在 `f32` 上的累加舍入，不是为了放过错值。
    ///
    /// 注入（本机实测过）：把 [`PolySynth::set_sample_rate`] 里的
    /// `voice.env.set_sample_rate(sample_rate)` 删掉 ⇒ 实测 2400 帧 ⇒ 本判据变红。
    #[test]
    fn a_sample_rate_change_keeps_the_envelope_time_scale() {
        let tables = tables();
        let attack_s = 0.05f32;
        let params = PolySynthParams::new()
            .with_oscillators(OscSettings::new(0, 1.0, 0.0), OscSettings::off())
            .with_envelope(attack_s, 0.2, 0.6, 0.2);

        let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
        synth.set_params(params, &tables);
        synth.note_on(NoteEvent::new(0, 10_000_000, 440.0, 1.0), &tables);
        synth.set_sample_rate(96_000);

        /// `0.05 s × 96 kHz` 的**整数**形式（帧；不写成浮点再转换，避免判据里出现
        /// 与测量同源的舍入）。
        const EXPECTED_ATTACK_FRAMES: u64 = 4_800;
        let mut crossing = None;
        let mut out = [0.0f32; 1];
        for frame in 0..(EXPECTED_ATTACK_FRAMES * 2) {
            synth.render(&tables, frame, &mut out);
            if synth.debug_voice(0).map(|voice| voice.2) == Some(AdsrStage::Decay) {
                crossing = Some(frame + 1);
                break;
            }
        }
        let crossing = crossing.expect("起振没有在 2 × attack 帧内走完");
        assert!(
            crossing.abs_diff(EXPECTED_ATTACK_FRAMES) <= 2,
            "换采样率之后起振用了 {crossing} 帧，期望 {EXPECTED_ATTACK_FRAMES} 帧（±2）\
             —— 包络系数还停在旧采样率上"
        );
    }

    /// 判据夹具用的包络参数：`A 1 ms / D 10 ms / S 1.0 / R 500 ms`。
    ///
    /// `sustain = 1.0` 且 `decay = 10 ms` ⇒ 两支夹具在音符终点处的包络电平都
    /// **恰好**是 `1.0`（`Adsr` 的 Decay 段在 `|value − sustain| < 1e-4` 时把
    /// `value` 写成 `sustain` 并转入 Sustain），因此释放从同一个值出发，
    /// 尾巴长度可以**逐位相等**地比较，不需要容差。
    fn release_fixture_params() -> PolySynthParams {
        PolySynthParams::new()
            .with_oscillators(OscSettings::new(0, 1.0, 0.0), OscSettings::off())
            .with_filter(20_000.0, 0.0, 0.0, true)
            .with_envelope(0.001, 0.010, 1.0, 0.5)
    }

    /// 从 `from` 起到最后一个**非零**样本的帧数（单位：帧；`from` 是音符终点）。
    fn release_tail(out: &[f32], from: usize) -> usize {
        out[from..]
            .iter()
            .rposition(|sample| *sample != 0.0)
            .map_or(0, |index| index + 1)
    }

    /// 段内峰值（覆盖度自检用：证明夹具真的出声）。
    fn peak_before(out: &[f32], until: usize) -> f32 {
        out[..until]
            .iter()
            .fold(0.0f32, |worst, sample| worst.max(sample.abs()))
    }

    /// **判据（新写，可红）**：软窃取之后，新音符用的是**它自己那只**包络 ——
    /// 释放尾巴与"同一音符在一台全新实例上触发"**逐位同长**。
    ///
    /// 量什么：从音符终点（`end_sample`）到最后一个非零样本的帧数（单位：帧）。
    /// 两支夹具的参数、采样率、音符（起点/终点/频率/力度）完全相同，唯一差别是
    /// 甲臂先有一个音符占住声部池、乙臂直接把该音符触在空槽上。夹具的
    /// `sustain = 1.0` ⇒ 两支在终点处包络电平恰好 `1.0` ⇒ 尾巴长度**必须相等**。
    ///
    /// 为什么两支都要：只断言"窃取臂的尾巴 > N 帧"会被一条与 patch 无关的硬编码
    /// 释放蒙混；"与全新实例逐位同长"才钉住"新音符带的是按当前参数造的包络"。
    ///
    /// 注入（本机实测）：把淡出完成那一帧的 `voice.env = pending.env` 换回
    /// `voice.env.reset(); voice.env.gate_on();`（复用旧声部那只被
    /// `start_steal_fade` 覆盖成 3 ms 的包络）⇒ 本判据变红，实测
    /// **221** 帧（窃取臂）对 **36839** 帧（全新实例），比值 **166.69**。
    #[test]
    fn a_stolen_voice_starts_its_new_note_with_the_configured_release() {
        /// 预热帧数（`warm-up` 之后声部处于 sustain，才可能被选为被窃取者）。
        const WARM: usize = 2_048;
        /// 挂起新音符的终点（绝对样本位置）。
        const END: u64 = 4_048;
        /// 渲染窗口（帧）。`0.5 s` 的释放 @48 kHz 实测 36 839 帧 ⇒ 窗口留一倍余量。
        const WINDOW: usize = 80_000;

        let tables = tables();
        let params = release_fixture_params();

        // 甲臂：软窃取 —— 旧音符占住唯一的声部，新音符挂在它身上。
        let mut stolen_arm = PolySynth::<1>::new(48_000);
        stolen_arm.set_params(params, &tables);
        stolen_arm.note_on(NoteEvent::new(0, 10_000_000, 220.0, 1.0), &tables);
        let mut warm = vec![0.0f32; WARM];
        stolen_arm.render(&tables, 0, &mut warm);
        stolen_arm.note_on(NoteEvent::new(WARM as u64, END, 440.0, 1.0), &tables);
        assert_eq!(
            stolen_arm.voice_steals(),
            1,
            "夹具必须真的走软窃取：池只有 1 个声部，第二个音符必须窃取"
        );
        let mut stolen = vec![0.0f32; WINDOW];
        stolen_arm.render(&tables, WARM as u64, &mut stolen);

        // 乙臂：对照 —— 同一个音符直接触在空槽上（不经过窃取）。
        let mut fresh_arm = PolySynth::<1>::new(48_000);
        fresh_arm.set_params(params, &tables);
        fresh_arm.note_on(NoteEvent::new(WARM as u64, END, 440.0, 1.0), &tables);
        assert_eq!(fresh_arm.voice_steals(), 0, "对照臂不许窃取");
        let mut fresh = vec![0.0f32; WINDOW];
        fresh_arm.render(&tables, WARM as u64, &mut fresh);

        let from = (END - WARM as u64) as usize;
        let stolen_tail = release_tail(&stolen, from);
        let fresh_tail = release_tail(&fresh, from);
        let stolen_peak = peak_before(&stolen, from);
        let fresh_peak = peak_before(&fresh, from);
        println!(
            "[yeban-dsp/polysynth] 窃取后的常规释放: 窃取臂={stolen_tail} 帧 \
             (sustain 峰值={stolen_peak:.6}); 全新实例={fresh_tail} 帧 \
             (峰值={fresh_peak:.6}); 逐位同长={}",
            stolen_tail == fresh_tail
        );

        // 覆盖度自检：两支都必须真的出声，否则"尾巴长度"是在静音上读的。
        assert!(
            stolen_peak > 0.1 && fresh_peak > 0.1,
            "夹具必须出声: 窃取臂峰值 {stolen_peak:.6} / 对照臂峰值 {fresh_peak:.6}"
        );
        // 判别力自检：配置的释放是 0.5 s ⇒ 尾巴必须是上万帧；
        // 停在 3 ms 上时只有约 221 帧。
        assert!(
            fresh_tail > 10_000,
            "对照臂的释放尾巴只有 {fresh_tail} 帧 —— 夹具没有把 0.5 s 的释放测出来"
        );
        assert_eq!(
            stolen_tail, fresh_tail,
            "窃取后新音符的释放尾巴（{stolen_tail} 帧）必须与全新实例（{fresh_tail} 帧）同长 \
             —— 新音符带的是自己那只按 patch 造的包络，不是被窃取声部那只 3 ms 的"
        );
    }

    /// **判据（新写，可红）**：换采样率时**挂起**新音符（软窃取还没走完淡出）的
    /// 包络一起重算 ⇒ 新音符的释放时标按**新**采样率走。
    ///
    /// 量什么：从新音符终点到最后一个非零样本的帧数（单位：帧），与"在 96 kHz 上
    /// 全新触发的同一音符"**逐位同长**。
    /// `0.5 s` 的释放 @96 kHz 是 **73683** 帧；若包络系数停在 48 kHz 上则是
    /// **36839** 帧 —— 相差一倍，读数有判别力。
    ///
    /// 注入（本机实测）：注释掉 `retune_sounding_voices` 里的
    /// `pending.env.set_sample_rate(sample_rate);` ⇒ 本判据变红（窃取臂实得
    /// **36839** 帧，对照臂 **73683** 帧）。
    #[test]
    fn a_sample_rate_change_retunes_a_pending_note() {
        /// 预热帧数（同 [`a_stolen_voice_starts_its_new_note_with_the_configured_release`]）。
        const WARM: usize = 2_048;
        /// 挂起新音符的终点（绝对样本位置）。
        const END: u64 = 6_048;
        /// 渲染窗口（帧）。`0.5 s` 的释放 @96 kHz 是 73 728 帧 ⇒ 窗口留一倍余量。
        const WINDOW: usize = 160_000;

        let tables = tables();
        let params = release_fixture_params();

        // 甲臂：48 kHz 上软窃取 ⇒ **淡出还没走完**就换到 96 kHz。
        let mut stolen_arm = PolySynth::<1>::new(48_000);
        stolen_arm.set_params(params, &tables);
        stolen_arm.note_on(NoteEvent::new(0, 10_000_000, 220.0, 1.0), &tables);
        let mut warm = vec![0.0f32; WARM];
        stolen_arm.render(&tables, 0, &mut warm);
        stolen_arm.note_on(NoteEvent::new(WARM as u64, END, 440.0, 1.0), &tables);
        assert_eq!(stolen_arm.voice_steals(), 1, "夹具必须真的窃取");
        stolen_arm.set_sample_rate(96_000);
        let mut stolen = vec![0.0f32; WINDOW];
        stolen_arm.render(&tables, WARM as u64, &mut stolen);

        // 乙臂：对照 —— 从一开始就是 96 kHz，同一个音符触在空槽上。
        let mut fresh_arm = PolySynth::<1>::new(48_000);
        fresh_arm.set_params(params, &tables);
        fresh_arm.set_sample_rate(96_000);
        fresh_arm.note_on(NoteEvent::new(WARM as u64, END, 440.0, 1.0), &tables);
        let mut fresh = vec![0.0f32; WINDOW];
        fresh_arm.render(&tables, WARM as u64, &mut fresh);

        let from = (END - WARM as u64) as usize;
        let stolen_tail = release_tail(&stolen, from);
        let fresh_tail = release_tail(&fresh, from);
        println!(
            "[yeban-dsp/polysynth] 挂起包络换采样率: 窃取臂={stolen_tail} 帧; \
             96 kHz 全新实例={fresh_tail} 帧; 逐位同长={} (48 kHz 系数会是 36839 帧)",
            stolen_tail == fresh_tail
        );

        assert!(
            peak_before(&stolen, from) > 0.1 && peak_before(&fresh, from) > 0.1,
            "夹具必须出声"
        );
        assert!(
            fresh_tail > 60_000,
            "对照臂的释放尾巴只有 {fresh_tail} 帧 —— 96 kHz 的 0.5 s 释放没被测出来"
        );
        assert_eq!(
            stolen_tail, fresh_tail,
            "换采样率之后挂起新音符的释放尾巴（{stolen_tail} 帧）必须与 96 kHz 上全新触发的\
             音符（{fresh_tail} 帧）同长 —— 挂起那只包络的系数还停在 48 kHz 上"
        );
    }

    /// 量什么：同一串音符经**两种块切分**渲染后的输出是否**逐位相同**
    /// （单位：样本值的位模式，逐位比较）。切分取 1 / 3 / 7 / 100 / 128 / 129 帧。
    ///
    /// 判据：全部 0 处不同；正对照是整块渲染里真的有非零样本。
    ///
    /// 为什么这是块长极值面（类别⑦）：[`PolySynth::render`] 用**绝对位置**
    /// `position` 定位（声部只在 `now >= start_sample` 时发声、`gate` 由
    /// `now < end_sample` 决定），声部状态是逐样本推进的 ⇒ "把一段流切成任意块长"
    /// 必须与"一次渲染整段"逐位等价。1 帧（最短块）、129 帧（刚过一个量子）、
    /// 100 帧（非 2 的幂）都在这里。既有判据只喂固定块长。
    ///
    /// 怎么变红：把 `render` 的 `now` 改成块内计数器（即忽略 `position`）⇒
    /// 切成 1 帧后 `now` 永远小于 `start_sample`（或永远等于起点），逐位差异非 0。
    #[test]
    fn render_is_bit_identical_under_any_block_split() {
        /// 总帧数：质数，避开 128 的整数倍。
        const TOTAL: usize = 997;
        /// 切分块长（帧）。
        const SPLITS: [usize; 6] = [1, 3, 7, 100, 128, 129];

        let tables = tables();
        let fixture = || {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            synth.note_on(NoteEvent::new(0, 40_000, 220.0, 0.8), &tables);
            synth.note_on(NoteEvent::new(37, 40_000, 330.0, 0.6), &tables);
            synth
        };

        let mut whole = vec![0.0f32; TOTAL];
        fixture().render(&tables, 0, &mut whole);
        assert!(
            whole.iter().any(|sample| *sample != 0.0),
            "夹具必须出声（否则逐位相等是空转）"
        );

        for split in SPLITS {
            let mut synth = fixture();
            let mut chopped = vec![0.0f32; TOTAL];
            let mut at = 0usize;
            while at < TOTAL {
                let frames = split.min(TOTAL - at);
                synth.render(&tables, at as u64, &mut chopped[at..at + frames]);
                at += frames;
            }
            let mismatch =
                (0..TOTAL).find(|index| whole[*index].to_bits() != chopped[*index].to_bits());
            assert!(
                mismatch.is_none(),
                "块长 {split} 帧的切分在第 {} 个样本上与整块渲染不同：{} vs {}",
                mismatch.unwrap_or(0),
                whole[mismatch.unwrap_or(0)],
                chopped[mismatch.unwrap_or(0)]
            );
        }
    }

    /// 量什么：播放头落在 `u64` 时间轴**末端**时，两种切分的读数是否**逐位相同**
    /// （单位：样本值的位模式），以及输出是否有限。
    ///
    /// 判据：
    /// 1. "起点 `u64::MAX − 8` 上一次渲染 16 帧"与"先在起点上渲染 8 帧、再在
    ///    `u64::MAX` 上渲染 8 帧"逐位相同 —— 这条**证明**第 8 帧起的绝对位置真的
    ///    饱和成 `u64::MAX`：若它回绕成一个小位置，`now < end_sample` 的判定与
    ///    包络的 gate 都会翻面，逐位相等立刻破；
    /// 2. 输出有限，且夹具真的出声（正对照）。
    ///
    /// 缺口（修复前**实测变红**）：`now = position + frame as u64` 在
    /// `position > u64::MAX − out.len()` 时溢出 —— debug 档 panic
    /// （`attempt to add with overflow`，音频线程上的一次真实崩溃），release 档
    /// 回绕 ⇒ 已经释放掉的音符重新起振。
    ///
    /// 怎么变红：把 `saturating_add` 改回 `+` ⇒ debug 档直接 panic。
    #[test]
    fn the_playhead_saturates_at_the_end_of_the_timeline() {
        /// 饱和之前还有多少帧（帧）。
        const HEAD: usize = 8;
        /// 饱和之后还有多少帧（帧）。
        const TAIL: usize = 8;

        let tables = tables();
        let start = u64::MAX - HEAD as u64;
        let fixture = || {
            let mut synth = PolySynth::<VOICES_PER_SLOT>::new(48_000);
            synth.set_params(PolySynthParams::new(), &tables);
            // 终点取 `u64::MAX`：饱和帧上 `gate` 翻成 false，两条路径必须同样翻。
            synth.note_on(NoteEvent::new(start, u64::MAX, 440.0, 0.8), &tables);
            synth
        };

        // 路径 A：一次 16 帧。
        let mut one_shot_device = fixture();
        let mut one_shot = vec![0.0f32; HEAD + TAIL];
        one_shot_device.render(&tables, start, &mut one_shot);

        // 路径 B：8 帧 + 8 帧，第二次的起点是 `u64::MAX` 本身。
        let mut split_device = fixture();
        let mut head = vec![0.0f32; HEAD];
        let mut tail = vec![0.0f32; TAIL];
        split_device.render(&tables, start, &mut head);
        split_device.render(&tables, u64::MAX, &mut tail);

        assert!(
            one_shot.iter().any(|sample| *sample != 0.0),
            "夹具必须出声（否则逐位相等是空转）"
        );
        assert!(
            !one_shot.is_empty(),
            "夹具必须非空（否则下面那条 `.all(..)` 恒真）"
        );
        assert!(
            one_shot.iter().all(|sample| sample.is_finite()),
            "末端饱和路径必须产出有限样本"
        );
        for index in 0..HEAD {
            assert_eq!(
                one_shot[index].to_bits(),
                head[index].to_bits(),
                "饱和之前的第 {index} 帧不同"
            );
        }
        for index in 0..TAIL {
            assert_eq!(
                one_shot[HEAD + index].to_bits(),
                tail[index].to_bits(),
                "饱和之后的第 {index} 帧不同：一次渲染 {} vs 切分 {}",
                one_shot[HEAD + index],
                tail[index]
            );
        }
    }
}
