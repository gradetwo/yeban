//! **每轨插入器件**的引擎侧接线：把 `TrackV3.devices` 里的内置效果器投影成
//! 音频线程可执行的**通道条**（`yeban_dsp::channel_strip`，内含 EQ ＋ 滤波 ＋ 压缩）。
//! [ARCH-RT-001, ARCH-DET-001]
//!
//! ## 1. 规范出处（原文引用）
//!
//! | 出处 | 原文 |
//! | :--- | :--- |
//! | `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md:411` | `\| **内部 DSP 拓扑调度** \| - \| **1.00 ms** \| 声部合成、通道条 EQ/压缩与 PDC 延迟线插入计算 \|` |
//! | `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:109` | `- 通道条算法 ➔ crates/yeban-dsp/src/channel_strip.rs（EQ、滤波、动态旁通链）` |
//! | `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:108` | 压缩器算法的目的地 `crates/yeban-dsp/src/compressor.rs`（通道条的动态级复用同一份实现） |
//!
//! 器件**早就实现并自带判据**，缺的只有一件事：**引擎侧没有任何调用点**
//! （核实方式：`grep -rn 'use yeban_dsp' crates/yeban-engine/src` 在接线前只命中
//! `envelope` / `filter` / `math` / `oscillator` / `polysynth` / `limiter` / `meter`）。
//! 本模块补的就是那条调用点。
//!
//! ## 2. 与上一轮（`c792fdc`，每轨压缩器）的关系：**本文件是同一个模块的第二件器件**
//!
//! `c792fdc` 把**压缩器**接成每轨插入（一件器件、一条链、一个定长槽位表）。
//! 本票把**通道条**接进**同一条链**，做法是同一套形状的**扩展**（不是第二套接线）：
//!
//! 1. [`InsertParams`] 里原来只有 `compressor`；本票把它改成
//!    **一个** `Option<ChannelStripParams>`（`ChannelStrip` 内部**本来就含**动态级，
//!    见 `crates/yeban-dsp/src/channel_strip.rs` 的模块注释 §2 第 ④ 级）。
//!    ⇒ 一条轨**至多一件**插入器件，实时侧的"逐轨查找 + 整段跳过"骨架与
//!    槽位表形状**一个字没改**。
//! 2. 只有压缩器参数的设备仍然**只有动态级工作**：投影把它折成
//!    `eq_enabled = false` / `filter_enabled = false` 的通道条，其余字段取
//!    [`ChannelStripParams::DEFAULT`] ⇒ 输入/输出增益 `0 dB`、链路其余部分是旁通。
//!    ⇒ 这条路径的输出与 `c792fdc` 的裸压缩器**逐位相同**（判据
//!    `tests/compressor_insert.rs` 的 C1/C4/C5 原样保留并继续钉住它）。
//! 3. 出现 EQ / 滤波旋钮名的设备 ⇒ 那些级**才**被启用。
//!
//! ## 3. 为什么不是"器件一存在就生效"
//!
//! 模型层的 `DeviceDefinition` 只有 `kind`（`InternalEffect`）说明"这是一个内置效果器"，
//! **没有**"这是通道条"的类型级信息（该缺口是 `docs/ledger/engine-mix-notes.md` §8.2 的
//! **N5**：`DeviceDefinition::params` 没有参数名规范）。
//! 因此"有 `InternalEffect` ⇒ 挂通道条"会让**任何**内置效果器（例如只为上报延迟而存在的
//! 那一台）突然开始 EQ 与压限 —— 那是把未知器件猜成通道条。
//!
//! 本模块沿用**同一仓库已有的**投影规则（[`crate::synth::ToneParams::from_devices`] 的
//! 形状：只认 `InternalInstrument` 设备的 `cutoff_hz`/`resonance`/`drive` 三个约定名）：
//! **只有当设备的 `params` 里真的出现通道条参数名时，它才是通道条来源**。
//! 于是"没有参数的效果器"与"没有效果器"在音频上同解 ⇒ 既有工程逐位不变。
//!
//! ## 4. 投影规则（完全确定、无猜测）
//!
//! 1. 只看 [`DeviceKind::InternalEffect`] 的设备（外部效果器由插件宿主负责，
//!    `External*` 一律忽略；内置乐器是**音源**，由 [`crate::synth`] 处理）；
//! 2. `bypassed` 的设备整体忽略（旁通就是旁通，不"取默认参数偷偷接回来"）；
//! 3. 在**第一个**含**至少一个**已识别参数名的设备上取值；更早的、一个已识别参数都没有的
//!    效果器不是来源 ⇒ 继续往下找；
//! 4. 未出现的字段保持 `yeban_dsp` 的默认值：
//!    - 增益类（`input_gain_db` / `output_gain_db`）⇒ `0 dB`（数学恒等 `x · 1.0`）；
//!    - EQ 字段 ⇒ `EqParams::default()`（**平坦**，三个增益 `0 dB`）；
//!    - 滤波字段 ⇒ [`FilterParams::DEFAULT`]（截止 `20 kHz`、无谐振、无驱动）；
//!    - 动态字段 ⇒ [`CompressorParams::DEFAULT`]（与 `c792fdc` 的裸压缩器**同一个常数**）；
//! 5. 同一设备内同名参数**后者胜**（与 `ToneParams::from_devices` 同口径）；
//! 6. 参数名大小写不敏感（`to_ascii_lowercase` 后比较）；
//! 7. 全部取值经 [`ChannelStripParams::sanitised`] 钳到合法域
//!    ⇒ 快照里存的就是音频线程将要用的那一份数（`NaN` 也有定义）；
//! 8. **一个已识别参数都没有 ⇒ [`InsertParams::is_empty`]**，实时侧整段跳过。
//!
//! ### 4.1 三级的启用开关（默认口径 = "没写的级不执行"）
//!
//! 通道条的 EQ 与滤波级**不是逐位恒等**变换：
//! `crates/yeban-dsp/src/channel_strip.rs` 的模块注释 §3 实测"平坦 EQ 仍有
//! `4.566e-5` 的末位舍入"，§6 也说明 `20 kHz` 低通仍有增益。因此
//! **"沉默地启用一条平坦 EQ"会改变输出**（这是听得见与逐位的双重改变）。
//!
//! 本模块的口径是：**只有写出了该级旋钮的设备才启用该级**。
//!
//! | 设备写了什么 | `eq_enabled` | `filter_enabled` | `compressor_enabled` |
//! | :--- | :--- | :--- | :--- |
//! | 一个通道条参数都没有 | ——（整轨不武装，判据见规则 8） | | |
//! | 只有 EQ 旋钮或无（见下） | `true` | `false` | `false` |
//! | 只有滤波旋钮 | `false` | `true` | `false` |
//! | 只有动态旋钮（`c792fdc` 的既有形状） | `false` | `false` | `true` |
//! | EQ ／ 滤波 ＋ 动态 | `true` | `true` | `true` |
//! | `eq_enabled = true` 写死（无 EQ 增益旋钮） | `true` | —— | —— |
//!
//! ⚠ 由此得到一个**明说的**取舍：一条只写 `eq_low_gain` 的设备会让**平坦**的中/高频
//! 双二阶也开起来（滤波器是三级串联的，`ShapingEq` 只有整级开关）。这与
//! `yeban_dsp::channel_strip` 的 `eq_enabled` 语义一致（该级**整级**执行或整级跳过）。
//!
//! ### 4.2 已识别的名字（每项列出全部别名）
//!
//! | 目标字段 | 名字（全部别名） |
//! | :--- | :--- |
//! | `input_gain_db` | `input_gain_db`、`input_gain`、`trim_db` |
//! | `eq_enabled` | `eq_enabled` |
//! | `eq.low_gain` | `eq_low_gain`、`low_gain` |
//! | `eq.low_freq` | `eq_low_freq`、`low_freq` |
//! | `eq.mid_gain` | `eq_mid_gain`、`mid_gain` |
//! | `eq.mid_freq` | `eq_mid_freq`、`mid_freq` |
//! | `eq.mid_q` | `eq_mid_q`、`mid_q` |
//! | `eq.mid2_gain` | `eq_mid2_gain`、`mid2_gain` |
//! | `eq.mid2_freq` | `eq_mid2_freq`、`mid2_freq` |
//! | `eq.mid2_q` | `eq_mid2_q`、`mid2_q` |
//! | `eq.high_gain` | `eq_high_gain`、`high_gain` |
//! | `eq.high_freq` | `eq_high_freq`、`high_freq` |
//! | `filter_enabled` | `filter_enabled` |
//! | `filter.cutoff_hz` | `cutoff_hz`（⚠ **没有** `filter_cutoff_hz` 这个别名，理由见 §4.3） |
//! | `filter.resonance` | `resonance`、`filter_resonance` |
//! | `filter.drive` | `drive`、`filter_drive` |
//! | `compressor_enabled` | `compressor_enabled` |
//! | `compressor.*` | `c792fdc` 已登记的七个名字及其别名（`threshold_db`/`threshold`、`ratio`、`knee_db`/`knee`、`detector_s`/`detector`、`attack_s`/`attack`、`release_s`/`release`、`makeup_db`/`makeup`） |
//! | `output_gain_db` | `output_gain_db`、`output_gain`、`fader_db` |
//!
//! ### 4.3 为什么**不**认 `filter_cutoff_hz`
//!
//! `tests/compressor_insert.rs` 的 C0 用两台效果器表达"**弄不懂的**效果器"：
//! 一台 `params` 为空，另一台带 `("reverb_mix", 0.3)` 与 `("filter_cutoff_hz", 800.0)`
//! （`crates/yeban-engine/tests/compressor_insert.rs:122`）。C0 断言这类工程与
//! "根本没有设备链"的工程**逐字节相同** —— 它是 `c792fdc` 的**字面判据**，
//! 本票不修改它的期望值。
//!
//! **实测**：把 `filter_cutoff_hz` 收作 `filter.cutoff_hz` 的别名之后，
//! `cargo test -p yeban-engine --no-default-features --test compressor_insert` 的 C0
//! **变红**（`参数不认识的的效果器: 输出必须与没有设备链时逐位相同`，
//! 指纹 `11503627533076961125` ≠ `7952998718812303221`）—— 因为那台设备从"不认识"
//! 变成了"一条 800 Hz 低通的通道条"。
//!
//! 本票的裁决：**不收这个名字**。它换来的是"接线不改变既有听感"这条更高的约束
//! （brief 的 ⚠ 项），代价是"想用 `filter_cutoff_hz` 表达通道条低通"的调用方
//! 必须改写 `cutoff_hz`。⚠ 这条取舍**是明说的**，不是遗漏。
//!
//! ## 5. 这是**临时形状**，不是模型层的第二份定义
//!
//! 与 [`crate::synth::ToneParams`] 一样：`yeban-model` 补齐"效果器参数 → 音频线程"的
//! 投影（N5 的裁决）之后，本模块的投影部分应当**整体删除**，只保留 `pub use` 与
//! 参数类型的再导出。删除前它必须保持**唯一实现**：
//! 本文件不定义通道条算法、不定义压缩器算法、不定义混响算法、不定义卷积混响算法，
//! 也不定义第二份参数类型 —— 判据
//! `engine_insert_module_has_no_second_compressor_implementation`、
//! `engine_insert_module_has_no_second_channel_strip_implementation`、
//! `engine_insert_module_has_no_second_reverb_implementation`（三条既有）与
//! `engine_insert_module_has_no_second_convolution_reverb_implementation`（本票新增）
//! 用源码级检查钉住它。
//!
//! ## 6. 实时分类（[ADR-0001 D32]）
//!
//! - **构造期**（控制线程，[`InsertParams::from_devices`]）：字符串比较、`Vec` 扫描、
//!   `sanitised` 的钳制 —— 允许分配，允许超越函数。
//! - **快照边界**（音频线程，每个修订一次）：[`ChannelStrip::new`] /
//!   [`ChannelStrip::set_params`] / [`ChannelStrip::set_sample_rate`] 会重算 EQ 与
//!   滤波系数、以及压缩器的三个一阶低通系数（含 `exp`）⇒ **超越函数类**。
//!   它与引擎里既有的"武装"步骤同一条口径（`crate::rt` 在同一个分支里调
//!   [`crate::mixer::pan_gains`] 的 `cos`/`sin`）。**不在逐样本路径上**。
//! - **逐样本**（[`ChannelStrip::process_mono`]）：乘加、一阶递归、除法；
//!   `exp`/`cos`/`sin` 不在路径上 ⇒ IEEE 精确类；**零分配、零锁、零 I/O**。
//!   EQ 的中间缓冲是**栈数组** `[f32; 64]`（`crates/yeban-dsp/src/channel_strip.rs` §3）。
//!
//! ## 7. 与"接线会改变渲染输出"的关系（本模块的边界）
//!
//! 接线的**默认口径**是"没有已识别的效果器设备 ⇒ 不挂通道条"：
//! 实时侧对此**整段跳过**（不是"参数取成透明"）⇒ 这类工程的输出与接线前**逐位相同**。
//! 只有**显式**携带通道条或压缩器参数的工程会改变输出 —— 那正是本模块的目的。
//! 逐位一致的**实测**证据（原始样本落盘 + `shasum -a 256`）见
//! `crates/yeban-engine/tests/compressor_insert.rs` 的 C0（未武装）与
//! `crates/yeban-engine/tests/channel_strip_insert.rs` 的 C8（未武装的四条口径）。
//!
//! ## 8. 第二件器件（本票）：每轨**插入混响**（`yeban_dsp::reverb`）
//!
//! `crates/yeban-dsp/src/reverb.rs` 是 Freeverb 拓扑的立体声混响，**早已实现并自带判据**
//! （`docs/ledger/dsp-core-provenance.md:216` 列出其中 6 条）。接线前它在 `crates/yeban-engine`
//! 里**只作为参数字符串**出现（`crates/yeban-engine/tests/compressor_insert.rs:121` 的
//! `("reverb_mix", 0.3)`）—— 没有任何调用点。本模块补的就是那条调用点。
//!
//! ### 8.1 已识别的名字与**两个刻意的拒绝**
//!
//! | 目标字段 | 名字（全部别名） |
//! | :--- | :--- |
//! | `size` | `reverb_size` |
//! | `damp` | `reverb_damp` |
//! | `mix` | `reverb_wet`、`reverb_wet_mix` |
//! | `predelay`（秒） | `reverb_predelay`、`reverb_predelay_s` |
//!
//! ⛔ **不认** `reverb_mix`：`crates/yeban-engine/tests/compressor_insert.rs:121` 与
//! `crates/yeban-engine/tests/channel_strip_insert.rs:126` 用 `("reverb_mix", 0.3)` 表达
//! "**弄不懂的**效果器"，而它们各自带着一条"逐字节相同"的既有判据（C0 / C8）。
//! 把那台设备从"不认识"变成"一台 25 % 湿声的混响"会让那两条判据变红 ⇒ 那是接线在
//! 改变既有输出。本票的裁决与 `db1850f` 对 `filter_cutoff_hz` 的裁决（模块文档 §4.3）
//! **同款**：**不收这个名字**；湿/干旋钮叫 `reverb_wet`。
//!
//! ⛔ **不认** `reverb_width`：本模块的插入点是**单声道**（见 §8.3）⇒ 立体声展宽在那里
//! **没有作用面**。收下一个不能生效的旋钮 = 界面上有、音频上没有 —— 本仓库把那种形状
//! 叫"说假话"。宽度参数因此登记为**未接线缺口**（是明说的取舍，不是遗漏）。
//!
//! ### 8.2 基值与"装置即生效"
//!
//! 与通道条不同，混响**没有**逐级开关（`ReverbParams` 的五个字段都参与每次处理）。
//! 因此口径是：**出现任何一个已识别名字 ⇒ 这台设备就是一台混响**，未出现的字段取
//! `ReverbParams::default()`（`crates/yeban-dsp/src/reverb.rs:155`）：
//! `size = 0.45` / `damp = 0.35` / `mix = 0.25` / `width = 0.8` / `predelay = 0.012` 秒。
//! 一个已识别名字都没有 ⇒ [`InsertParams::reverb`] 为 `None` ⇒ 实时侧**整段跳过**
//! （不是"参数取成透明"）⇒ 那类工程与接线前**逐位相同**。
//!
//! 钳制由器件自己做：`Reverb::set_params`（`crates/yeban-dsp/src/reverb.rs:279`）把非有限值
//! 换成默认值、把每个字段钳进合法域 ⇒ 快照里存的数与音频线程将要用的数之间有定义
//! （与 `ChannelStripParams::sanitised` 同目的，只是这里由器件自己负责）。
//!
//! ### 8.3 插入点与单声道口径（`width` 为什么拒收）
//!
//! `Reverb::process` 是**立体声块**接口（`&mut [f32], &mut [f32]`），而引擎的逐轨信号在
//! 插入点是**单声道**（`crate::rt` 的 `track_scratch`；逐轨电平、PDC 与声相都在它之后）。
//! 本模块的处理：把该单声道信号**同时喂给左右两路**，取两路输出的**中值**
//! `(out_l + out_r) · 0.5`。
//!
//! 这不是近似，是恒等式：器件湿路径的输入是 `(dl + dr) · 0.5 · 0.015`
//! （`crates/yeban-dsp/src/reverb.rs:364`）——`dl = dr = m` 时它等于 `m · 0.015`，与单声道
//! 输入同解；宽度只进 `side` 项（`crates/yeban-dsp/src/reverb.rs:382`），而
//! `out_l + out_r = 2 · mid` ⇒ 中值恰好等于 `mid`，`width` 在其中**代数抵消**。
//! 这就是 §8.1 拒收 `reverb_width` 的全部理由。
//!
//! ### 8.4 实时分类（[ADR-0001 D32]）
//!
//! - **构造期**（控制线程，[`InsertParams::from_devices`]）：字符串比较、`Vec` 扫描。
//! - **构造期**（控制线程，`crate::rt::EngineRuntime::new`）：延迟线的**唯一**分配点
//!   （`Reverb::set_sample_rate`，`crates/yeban-dsp/src/reverb.rs:242`）。它**必须**在音频
//!   回调之外调用 —— 这是本器件与通道条最大的结构差别（通道条没有堆）。
//! - **快照边界**（音频线程，每个修订一次）：只调 `Reverb::set_params`（标量赋值，
//!   **零分配**）。快照的采样率若与武装时不同：**不**调 `set_sample_rate`，而是整段不武装
//!   并累加一个读数（`EngineStats::insert_reverb_rate_rejects`）。理由见 §8.5。
//! - **逐样本**（`Reverb::process`）：乘加与环形缓冲读写；零分配、零锁、零 I/O、零日志。
//!
//! ### 8.5 为什么"采样率变了就不武装"（明说的取舍）
//!
//! `Reverb::set_sample_rate` 按 `sr_scale` **重建**每条延迟线：缓冲区长度
//! `buf.len() != self.len` 时它做 `Vec` 重分配（`crates/yeban-dsp/src/reverb.rs:73`、
//! `:115`）。音频线程不允许分配/释放 [MUST-GATE-001] ⇒ 那个方法只能在
//! `EngineRuntime::new`（回调之前）调用一次，用**初始快照**的采样率。
//!
//! 引擎的其余部分**支持**运行期换采样率（`crates/yeban-engine/tests/rt_zero_alloc.rs`
//! 的场景⑭把 5 个采样率逐个发布到同一个运行时，断言四元组全 0）。混响是唯一一个
//! "换采样率就要重新分配"的器件 ⇒ 本票的裁决：**换采样率 ⇒ 这一份快照不武装混响**，
//! 并累加 `insert_reverb_rate_rejects`。宁可少一个器件，也不在回调里分配、也不拿旧采样率
//! 的延迟线去处理新采样率的信号（后者是听不出来的错，本仓库不收）。
//!
//! 可达性（**实测**）：`EngineHost::reload`（`crates/yeban-app/src/engine_host.rs:496`）
//! **重建**运行时并把新采样率带进构造期；运行期换采样率只有
//! `EngineHost::publish_project`（`:716`）一条路径。
//! `grep -rn 'audio_config' crates/yeban-app/src crates/yeban-mcp/src` 命中 **4** 行
//! （`crates/yeban-mcp/src/domain/engine_state.rs:10,146,335` 与
//! `crates/yeban-mcp/src/domain/view.rs:42`），**全部是只读**（JSON 字段名 / 视图白名单），
//! **没有**任何一行给 `audio_config.sample_rate` 赋值
//! （`grep -rn 'audio_config\.sample_rate\s*=' crates/*/src` 在非 model 侧零命中）
//! ⇒ 今天没有任何界面/工具写入者能改它。这条守卫因此是**安全网**，不是日常路径。
//!
//! ## 9. 第三件器件（本票）：每轨**卷积混响**（`yeban_dsp::convolution_reverb`）
//!
//! `crates/yeban-dsp/src/convolution.rs`（单声道核）、`convolution_stereo.rs`（四通路装配）、
//! `convolution_reverb.rs`（预延迟 ＋ 湿干混合 ＋ IR 增益的外壳）三层**早已实现并自带判据**，
//! 但接线前 `crates/yeban-engine` 里**一个调用点都没有**（核实方式：
//! `grep -rn 'convolution' crates/yeban-engine/src` 在接线前**零命中**）。本模块补的就是那条调用点。
//!
//! 本件器件与前两件的**结构差别只有一条**，但它决定了全部接线形状：它要吃**一份数据**（IR），
//! 不是只吃几个标量。
//!
//! ### 9.1 模型层没有放 IR 的地方 —— 这是**实测**，不是推测
//!
//! | 事实 | 出处 |
//! | :--- | :--- |
//! | 器件的 IR 入口收的是**已经就绪的 `&[f32]`** | `crates/yeban-dsp/src/convolution_reverb.rs` 的 `set_impulse_response`（现位于第 281 行） |
//! | 它**不是** IR 载入器（文件 I/O、采样率换算、首波对齐、淡出都不在 `yeban-dsp` 的边界内） | 同文件模块文档 §0 第 1 条 |
//! | 模型层的参数**唯一**载体只有三个字段：`name: String` / `value: f32` / `unit: Option<String>` | `crates/yeban-model/src/project.rs` 的 `ParameterValue`（现位于第 417 行） |
//!
//! ⇒ **没有任何字段能承载一段样本数组**。给 `ParameterValue` 加一个样本数组、或给
//! `DeviceDefinition` 加一个 `ir` 字段都能解决它，但那**越出本票的改动范围**
//! （本票只许改 `crates/yeban-engine`），而且会把"参数"与"数据"两种东西塞进同一个类型。
//!
//! ### 9.2 本票的裁决：**不扩模型形状**，改为在构造期**合成** IR
//!
//! 投影因此走一条与前两件器件不同的路：**标量旋钮 → 确定的合成 IR**。旋钮是
//! [`ConvProjection`] 认下的 `conv_ir_decay_s` 与 `conv_ir_seed`（外加"这台设备算不算一台
//! 卷积混响"的 `seen` 口径），以及立体声开关 `conv_ir_stereo`（关 = 左右同 IR，
//! 开 = 左 IR 不变、右 IR 用偏移种子另合成一条），合成发生在 [`InsertParams::from_devices`]
//! 里 —— 那是**控制线程的构造期**，允许分配、允许任何运算。合成结果与四个标量器件参数一起进快照
//! （[`ConvolutionPlan`]）。
//!
//! ⚠ **这是一条合成的 IR，不是一段测量到的 IR**。它由 `yeban_dsp::noise::Rng`（xorshift32，
//! 显式播种、跨运行同序）取白噪声、乘一条指数衰减包络、再做峰值归一化得到。本票**不做**
//! 任何"对标 ReaVerb"的主张：真实空间的 IR 需要载入器（文件 I/O），而本 crate 与
//! `yeban-dsp` 都不做 I/O；模型层补齐"设备数据"的形状之前，合成是唯一能在**不扩模型**的
//! 前提下把这条链路接通的路。这条取舍**是明说的**，不是遗漏。
//!
//! **IR 的时长是引擎常量，不是旋钮**（[`convolution_ir_frames`]：帧数 = 采样率 ÷ 10 = 0.1 s）。
//! 两条理由：
//!
//! 1. **分配纪律**：器件的 `set_impulse_response` 只在 IR **长度改变**时重建缓冲
//!    （`crates/yeban-dsp/src/convolution.rs` 的 `set_impulse_response` 文档，
//!    现位于第 271 行）⇒ 固定长度之后，快照边界上的换 IR **零分配**。长度若做成旋钮，
//!    "换长度"就会在音频线程上分配 [MUST-GATE-001]。
//! 2. **池的形状**：引擎在构造期把**每一个**轨道槽位按这个固定长度建好（见 [`crate::rt`]），
//!    因此**任何**轨道在**任何**快照里出现卷积混响设备都能武装 —— 与混响延迟线
//!    "按上限预分配"是同一个手法（模块文档 §8.4）。
//!
//! ### 9.3 已识别的名字（每项列出全部别名）
//!
//! | 目标字段 | 名字（全部别名） |
//! | :--- | :--- |
//! | `pre_delay_s`（秒） | `conv_predelay_s`、`conv_pre_delay_s`、`conv_predelay` |
//! | `dry`（线性） | `conv_dry` |
//! | `wet`（线性） | `conv_wet`、`conv_wet_mix` |
//! | `ir_gain_db`（dB） | `conv_ir_gain_db`、`conv_ir_gain` |
//! | IR 的衰减时间常数（秒） | `conv_ir_decay_s`、`conv_ir_decay` |
//! | IR 的随机种子（`f32` → `u32`） | `conv_ir_seed` |
//!
//! 前缀 `conv_` 是**刻意**的：它与前两件器件认的名字**无一重合**，因此一份既有工程
//! （一个 `conv_` 名字都没写）投影出来的链与接线前**逐位相同** —— 实时侧对
//! [`InsertParams::convolution`] 为 `None` 的轨整段跳过（判据
//! `devices_without_recognised_convolution_params_do_not_arm_a_convolution_reverb`）。
//! ⚠ 本模块**不认** `reverb_*` 系列名字（那些属于 §8 的 Freeverb 器件），也不认任何
//! 不带 `conv_` 前缀的通用名（`irdata` 之类）：认下一个既有的、别处用来表达别的东西的名字，
//! 正是 §4.3 与 §8.1 两次实测变红的那类缺陷。
//!
//! ### 9.4 放置与单声道口径
//!
//! 位置：`crate::rt` 的插入链里**通道条之后、Freeverb 混响之后**的第三级。链的形状没变
//! （仍是"逐轨查找 ＋ 整段跳过"的定长槽位表），只是多了一级。
//!
//! 器件的 `process` 收的是**交错立体声**块（`[L, R, …]`），而引擎的插入点是**单声道**。
//! 本模块的口径与 §8.3 同款：把该单声道样本同时写进左右两路，取两路输出的**中值**
//! `(out_l + out_r) · 0.5`。这里它同样是恒等式：四条通路是线性的，中值等于
//! `conv((h_LL + h_LR + h_RL + h_RR) / 2, m)`，而本模块交进去的 IR 是
//! `h_LL = h_RR = ir`、`h_LR = h_RL = 0` ⇒ 中值恰好是 `conv(ir, m)`，正是"单声道 IR 居中"。
//!
//! ⚠ **代价是四条核全跑**（两条对角有效、两条乘的是一片零谱）—— 这是器件自己
//! 登记过的取舍（`crates/yeban-dsp/src/convolution_reverb.rs` 的
//! `set_stereo_impulse_response` 文档）：本模块**不**为了省那一半而自己写一份
//! "单声道 ＋ 湿干混合"的第二实现（那是把 §5 的"唯一实现"承诺打破）。
//!
//! ### 9.5 实时分类（[ADR-0001 D32]）
//!
//! - **构造期**（控制线程，[`InsertParams::from_devices`]）：字符串比较、IR 合成
//!   （每个样本一次 `libm::expf`）⇒ 超越函数类，**不在**音频路径上。
//! - **构造期**（控制线程，`crate::rt::EngineRuntime::new`）：IR **缓冲**的**唯一**分配点
//!   （每个槽位一次"占位 IR"），以及预延迟线（`ConvolutionReverb::set_sample_rate`）。
//! - **快照边界**（音频线程，每个修订一次）：只做**长度不变**的
//!   `set_impulse_response`（原地复用缓冲：零分配）与 `set_params`（标量 ＋ 一次
//!   `libm::expf` 折算 IR 增益）⇒ 与通道条同一条纪律。
//! - **逐样本**（`ConvolutionReverb::process`）：频域分块乘加与 256 点变换；
//!   **零分配、零锁、零 I/O、零日志** [MUST-GATE-001]。⚠ 它是**超越函数类**而不是
//!   IEEE 精确类：旋转因子表在构造期由宿主 libm 的 `f32::cos`/`f32::sin` 算出
//!   （`crates/yeban-dsp/src/convolution.rs`，现位于第 309 行）⇒ 跨架构只承诺
//!   [ADR-0001 D32] 第 2 条的 4096 ulp 预算，**不**承诺逐位相同。本票的判据因此
//!   凡涉及卷积**输出**都只在冻结架构（aarch64）上逐位断言。
//! - **快照边界**（第二个入口）：IR 长度由采样率决定 ⇒ 与混响同一条"换采样率就整段
//!   不武装并计数"的守卫（§8.5）。否则那条边界上会出现一次 `Vec` 重建。
//!
//! ### 9.6 与"接线会改变渲染输出"的关系
//!
//! 与前两件器件同款：**没有任何已识别的 `conv_` 参数 ⇒ 不武装 ⇒ 实时侧整段跳过**
//! （不是"参数取成透明"）⇒ 那类工程的输出与接线前**逐位相同**。只有**显式**写了
//! `conv_*` 参数的工程才会改变输出 —— 那正是本模块的目的。
//!
//! ## 10. 第四处调用点（任务单 `#158`）：**总线（aux 返回）上的插入链**
//!
//! 前九节的调用点都是"一条**音轨**自己的声源"。`#154` 之后实时引擎会消费
//! `SendToAux`，但送进总线暂存池的**累积信号**只乘边增益、不经过那条总线自己的
//! 器件 ⇒ aux 上挂的混响在监听里**听不到**（导出里听得到，因为离线渲染在
//! **求和之后**对每个非 master 节点跑一次 `InsertChain` —— 见 `yeban-render` 的
//! `inserts` 模块与它的 `RenderPlan`）。
//!
//! ⭐ **修订（任务单 `#173`）**：上一句里的"非 master"是 `#158` 当时的离线口径。
//! `#173` 起**主总线也挂链**：离线 `render_node` 对 master 同样在求和之后跑链，
//! 实时则由 `rt.rs` 的 3a⁗⁗ 在汇流之后跑**同一条**链（下混 → EQ → 混响 → 卷积 →
//! 复制两路）。本模块的投影规则（`from_devices` ＋ 四个白名单）**一个字未改** ——
//! 变的是"谁消费它"。
//!
//! 本票把同一个 [`InsertParams`] 投影出来的三件器件接到**总线转发之前**：
//!
//! ```text
//! 实时：… → 声相 → 总线暂存池（累积）→ [总线插入：下混 → 链 → 复制两路] → 按边转发
//! ```
//!
//! **裁决 (甲)**：总线累积信号是立体声，而本模块的三件器件都是**单声道**插入点
//! （§8.3／§9.4 的"单声道喂两路取中值"）。因此总线插入取"**下混成单声道 → 插入 →
//! 复制到两路**"，⛔ **不是**左右各跑一套。四条理由与代价（尺寸/CPU/与导出的差异）
//! 逐条登记在 [`crate::rt`] 模块头的"总线（aux 返回）上的插入链"一节，⛔ 不在这里重复。
//!
//! ⚠ **每量子每节点恰好一次**：总线的链在逐轨循环里**跳过**、只在转发阶段跑一次
//! （否则混响延迟线/压缩器弹道会以两倍速推进）。判据
//! `tests/bus_insert.rs` 的 B1 用 `insert_reverb_frames == 渲染帧数` 钉住。
//!
//! ⚠ **默认口径不变**：没有已武装器件的总线（无设备／全旁通／参数名都不认识）**不**
//! 进这条路径；默认工程（所有节点直连 master）连总线转发段都不进 ⇒ 输出与 `#154`
//! **逐位相同**（快路见 [`crate::rt`] 模块头）。

use yeban_model::DeviceDefinition;

// 通道条的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/channel_strip.rs`，
// 规范出处见 `docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md:109`）。本模块只做转发：
// 类型 + 参数类型。⚠ 引擎侧的既有命名先例是 `mixer.rs` 的 `Limiter as BusLimiter`
// —— 那是为了不改动既有调用点而保留旧名；本模块是**新**调用点，故直接用 dsp 的名字。
pub use yeban_dsp::channel_strip::{
    ChannelStrip, ChannelStripParams, FilterParams, MAX_CUTOFF_HZ, MAX_GAIN_DB, MIN_CUTOFF_HZ,
    MIN_GAIN_DB,
};
// 通道条的动态级复用 `yeban_dsp::compressor`（本模块**不**定义第二份）。
//
// ⚠ `Compressor` 与 `CompressorParams` **必须继续再导出**：`c792fdc` 的判据
// （`tests/compressor_insert.rs` 的 C6）按这两个名字断言"引擎的压缩器**就是** dsp 的
// 压缩器"（类型同一性 + `process_mono` / `new` / `set_params` 的函数地址同一性）。
// 本票把槽位里的器件换成通道条，但**没有**让那条判据失去对象：通道条的动态级仍是
// 同一个类型。删除这两个再导出会让 C6 编译失败（那是判据被削弱，不是被满足）。
pub use yeban_dsp::compressor::{Compressor, CompressorParams};
// EQ 参数类型同样转发（`ChannelStripParams::eq` 的字段类型）。
pub use yeban_dsp::shaping::EqParams;
// 判据要断言"引擎的通道条**就是** dsp 的通道条"（类型同一性 + 函数地址同一性）。
// `ChannelStrip` 这个名字已经被本模块上面的再导出占用，故再给一个**别名**让判据能写出
// "dsp 类型 ← engine 路径构造"的赋值（与 `mixer.rs` 的 `Limiter as BusLimiter` 同款）。
pub use yeban_dsp::channel_strip::ChannelStrip as DspChannelStrip;
// 混响的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/reverb.rs`）。本模块只转发：
// 类型 + 参数类型。判据（`tests/reverb_insert.rs` 的 R7）按这两个名字断言
// "引擎的混响**就是** dsp 的混响"（类型同一性 + `process`/`set_params` 的函数地址同一性）。
pub use yeban_dsp::reverb::{Reverb, ReverbParams};
// 与 `DspChannelStrip` 同一个理由：让判据能写出"dsp 类型 ← engine 路径"的赋值。
pub use yeban_dsp::reverb::Reverb as DspReverb;
// 卷积混响的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/convolution_reverb.rs`，
// 它下面还有 `convolution` 与 `convolution_stereo` 两层）。本模块只转发：类型 + 参数类型。
// 判据（`tests/convolution_insert.rs` 的 V7）按这两个名字断言"引擎的卷积混响**就是**
// dsp 的卷积混响"（类型同一性 + `process`/`set_params`/`set_impulse_response` 的函数地址同一性）。
pub use yeban_dsp::convolution_reverb::{ConvolutionReverb, ConvolutionReverbParams};
// 与 `DspChannelStrip` 同一个理由：让判据能写出"dsp 类型 ← engine 路径"的赋值。
pub use yeban_dsp::convolution_reverb::ConvolutionReverb as DspConvolutionReverb;
// 乒乓延迟的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/delay.rs`）。本模块只转发：
// 类型 + 参数类型。判据按这两个名字断言"引擎的延迟**就是** dsp 的延迟"（类型同一性 +
// `process`/`configure`/`reset` 的函数地址同一性，与混响/卷积同款）。
pub use yeban_dsp::delay::{Delay, DelayParams};
// 与 `DspChannelStrip` 同一个理由：让判据能写出"dsp 类型 ← engine 路径"的赋值。
pub use yeban_dsp::delay::Delay as DspDelay;
// 延迟的投影期参数表（舞台参数 + 音符同步换算）住在 `yeban-dsp` 的 `device_param`。
// 本模块只读它，不复制第二份拼写表与钳制（与 render 的 `inserts` 同一张表）。
// [T-FIX-1546] 投影规则下移到 yeban-mix：延迟/采样延迟字段表由它独占读取。
// 采样延迟的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/sample_delay.rs`）。
// 本模块只转发：类型 + 参数类型（手动相位对齐第一层；与乒乓延迟同款）。
pub use yeban_dsp::sample_delay::{SampleDelay, SampleDelayParams};
// 与 `DspDelay` 同一个理由：让判据能写出"dsp 类型 ← engine 路径"的赋值。
pub use yeban_dsp::sample_delay::SampleDelay as DspSampleDelay;
// 采样延迟的字段表住在 `yeban-dsp` 的 `device_param`（与 `DelayField` 同一张拆分）。
// [T-FIX-1546] SampleDelayField 同上，⛔ 本模块不再读第二份字段表。
// 磁带饱和的**唯一实现**住在 `yeban-dsp`（`crates/yeban-dsp/src/tape.rs`）。
// 本模块只转发：类型 + 参数类型（`ADR-0062`）。
pub use yeban_dsp::tape::{TapeParams, TapeSaturation};
// 调制效果（合唱 / 镶边 / 颤音）的唯一实现住在 `yeban-dsp::modulation`。
pub use yeban_dsp::modulation::{Modulation, ModulationKind, ModulationParams};
// IR 合成本身**不是**本模块的发明：白噪声源是 `yeban_dsp::noise::Rng`（xorshift32，
// 显式播种、跨运行同序），本模块**不**定义第二份 PRNG。
// IR 合成/白名单/来源选择已下移 yeban_mix；这里只 re-export 类型与 getter 供既有调用点。
pub use yeban_mix::ConvolutionPlan;
pub use yeban_mix::convolution_ir_frames;
#[doc(hidden)]
pub use yeban_mix::synthesise_impulse_response;
// [T-FIX-1546] from_devices / strip_source_index 委托 yeban_mix 的唯一投影。
use yeban_mix as projection;

/// 一条轨的**插入链**投影（六件器件：通道条、磁带饱和、混响、卷积混响、乒乓延迟与采样延迟）。
///
/// 结构体保留一个"链"的形状而不是裸 `Option<ChannelStripParams>`：后续器件接线时
/// 在这里**加字段**即可，实时侧的"逐轨查找 + 整段跳过"骨架不必改。
///
/// 本票按这个形状加了第三个字段 [`Self::convolution`]（`yeban_dsp::convolution_reverb`，
/// 见模块文档 §9）。⚠ 它同时是**本类型失去 `Copy` 的原因**：那一件器件必须携带一份 IR
/// （`Vec<f32>`），见 [`ConvolutionPlan`]。
///
/// ⚠ **本链的第四个器件是磁带饱和**（`ADR-0062`）：链级饱和器，位置在通道条之后、
/// Freeverb 之前（离线链已接线；实时 `rt.rs` 的池接线是后续项，见 ADR-0062）。
/// `drums` 仍然**不是**插入器件：它是**音源**（触发式）⇒ 住在 [`crate::synth`] 里，
/// 位置在本链**之前**。理由（插入链没有事件输入、`DrumMachine` 没有 `process_*`）
/// 见 [`crate::drums`] 模块文档 §2。
/// `grep -rn 'use yeban_dsp' crates/yeban-engine/src` 现在有真实引用分布在
/// `synth` / `insert` / `mixer` / `drums` 等模块（判据见
/// `crates/yeban-engine/tests/drums_instrument.rs` 的 D2）。
#[derive(Clone, Debug, PartialEq)]
pub struct InsertParams {
    /// 本轨的通道条参数（按设备链顺序；空 = 本轨**没有**通道条，实时侧那段跳过）。
    /// 多台同族设备逐台串联执行（T-FIX-2006378；旧口径"只取第一台"已废止）。
    strip: Vec<ChannelStripParams>,
    /// 本轨的磁带饱和参数（按设备链顺序；空 = 本轨**没有**磁带饱和，离线链那段跳过；
    /// 实时池接线见 ADR-0062 后续项）。
    saturation: Vec<TapeParams>,
    /// 本轨的混响参数（按设备链顺序；空 = 本轨**没有**混响，实时侧那段跳过）。
    ///
    /// ⚠ 与通道条不同，这里**没有**"级开关"：`ReverbParams` 的五个字段全参与处理，
    /// 未出现的字段取 `ReverbParams::default()`（模块文档 §8.2）。
    reverb: Vec<ReverbParams>,
    /// 本轨的**卷积混响计划**（按设备链顺序；空 = 本轨**没有**卷积混响，实时侧那段跳过）。
    ///
    /// ⚠ 与前两件不同，这里装的**不只是参数**：它带着一份**已经在构造期合成好**的 IR
    /// （见 [`ConvolutionPlan`] 与模块文档 §9.1／§9.2）。这是模型层放不下 IR 的直接后果。
    convolution: Vec<ConvolutionPlan>,
    /// 本轨的**乒乓延迟参数**（按设备链顺序；空 = 本轨**没有**延迟，实时侧那段跳过）。
    ///
    /// ⚠ 与卷积不同，这里装的是**已经换算好**的器件参数（音符同步在构造期按工程
    /// `bpm` 换算成秒数并钳到器件上限，见 [`delay_params_from_stage`]）：快照里存的
    /// 就是音频线程将要用的那一份数。`mix = 0` 的链仍投影为一台（与 render 同口径），
    /// 运行态按钳制后 mix 门决定建不建器件。
    delay: Vec<DelayParams>,
    /// 本轨的**采样延迟参数**（按设备链顺序；空 = 本轨**没有**采样延迟，实时侧那段跳过）。
    ///
    /// 手动相位对齐第一层。位置是链的**最前**（通道条之前）：它只是把整段信号在时间上
    /// 平移，放在任何音色处理之前才与\"对齐波峰波谷\"的语义相符。`delay_samples = 0`
    /// 且 `invert = false` 的链仍投影为一台（与乒乓延迟同口径），运行态按恒等门
    /// 决定建不建器件。
    sample_delay: Vec<SampleDelayParams>,
    /// 本轨的**调制效果参数**（合唱 / 镶边 / 颤音；按设备链顺序）。
    /// 空 = 本轨没有调制效果，实时侧那段跳过。
    modulation: Vec<ModulationParams>,
}

// [T-FIX-1546] ConvolutionPlan / IR 合成 / 卷积白名单已下移 yeban_mix。
// 本模块通过顶部的 `pub use yeban_mix::{ConvolutionPlan, convolution_ir_frames, …}` 转发。

/// 设备链里**通道条来源**的下标（`None` = 整条链没有通道条来源）。
///
/// 这就是 [`InsertParams::from_devices`] 的规则 1＋3：只看**非旁通**的
/// `InternalEffect`，第一个"至少含一个已识别通道条参数名"的设备胜。
///
/// 把它单独公开出来的原因不是复用代码，是**防止规则漂到第二处**：实时侧
/// `output_gain_db` 自动化的落点谓词（`yeban_app` 的采样）必须回答"这条泳道指的
/// 那台设备，是不是**这台通道条**的来源" —— 那与武装用的是同一个问题。抄一份
/// 判断就必有第二份答案（本仓库的"说假话"这一类缺陷）。
///
/// ⚠ 与 [`InsertParams::from_devices`] 一样，本函数是**构造期／控制侧**的纯函数：
/// 它逐台设备扫 `params` 的名字（`to_ascii_lowercase` 分配临时 `String`），
/// ⛔ 不在音频线程上调。
#[must_use]
pub fn strip_source_index(devices: &[DeviceDefinition]) -> Option<usize> {
    // [T-FIX-1546] 唯一来源规则在 yeban_mix；本函数只做转发（签名/语义不变）。
    projection::strip_source_index(devices)
}

impl InsertParams {
    /// **空链**：实时侧对这条轨整段跳过 ⇒ 输出逐位不变。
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
        }
    }
    /// 从模型层的设备链投影（**构造期**；见模块文档 §4、§8 与 §9 的规则表）。
    ///
    /// 六件器件**各自独立**取来源：通道条取全部含通道条参数名的设备，磁带饱和取全部含
    /// 饱和参数名的设备，混响取全部含混响参数名的设备，卷积混响取全部含 `conv_` 参数名的设备，延迟取全部含
    /// `delay_` 参数名的设备，采样延迟取全部含 `sample_delay_` 参数名的设备（同一台设备可以同时是六者的来源）。
    /// 每件的参数按设备链顺序串联执行（T-FIX-2006378：旧口径"每件只取第一个"已废止——它会让后一台
    /// 同族设备静默零贡献，见 WIN-VAL-128）。旁路的设备不进入投影；删除中间设备后前后级仍按顺序串联。
    ///
    /// `sample_rate` 只在卷积混响那一支用到（IR 的帧数 = 采样率 ÷ 10，
    /// 见 [`convolution_ir_frames`]）：**构造期**把 IR 合成出来，是模型层放不下样本数组
    /// 的直接后果（模块文档 §9.1／§9.2）。`bpm` 只在延迟那一支用到（音符同步换算；
    /// 同步关或 `bpm` 非法时保留写值，不编造速度）。
    #[must_use]
    pub fn from_devices(devices: &[DeviceDefinition], sample_rate: u32, bpm: f64) -> Self {
        // [T-FIX-1546] 唯一投影在 yeban_mix::InsertProjection::from_devices。
        // 本方法只取引擎需要的六件器件，签名/字段/语义完全不变。
        let p = projection::InsertProjection::from_devices(devices, sample_rate, bpm);
        Self {
            strip: p.strip,
            saturation: p.saturation,
            reverb: p.reverb,
            convolution: p.convolution,
            delay: p.delay,
            sample_delay: p.sample_delay,
            modulation: p.modulation,
        }
    }

    /// 本轨的**通道条参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn strip(&self) -> &[ChannelStripParams] {
        &self.strip
    }

    /// 本轨的**混响参数**（按设备链顺序；空 = 整段跳过）。
    ///
    /// 存在的理由与 [`Self::strip`] 相同：把"投影出来的那个数"变成可读的，
    /// 判据就不必从音频输出反推。**只**被音频线程用来调 `Reverb::set_params`。
    #[must_use]
    pub fn reverb(&self) -> &[ReverbParams] {
        &self.reverb
    }

    /// 本轨的**磁带饱和参数**（按设备链顺序；空 = 整段跳过）。
    ///
    /// 存在的理由与 [`Self::strip`] 相同：把"投影出来的那个数"变成可读的，
    /// 判据就不必从音频输出反推。离线链用它调 `TapeSaturation::set_params`；
    /// 实时池接线见 ADR-0062 后续项（T-FIX-2005298 已落地：`rt.rs` 的磁带饱和池
    /// 与武装表；实时侧不补偿 31 帧过采样延迟，见 `crate::rt` 模块文档）。
    #[must_use]
    pub fn saturation(&self) -> &[TapeParams] {
        &self.saturation
    }

    /// 本轨的**卷积混响计划**（按设备链顺序；空 = 整段跳过）。
    ///
    /// ⚠ 与前几件一样，这里返回的是**借用**（计划里有 `Vec<f32>`，不是 `Copy`）。
    /// 理由与 [`ConvolutionPlan`] 的文档同一句：器件的 IR 入口收的是**已经就绪的 `&[f32]`**。
    ///
    /// **只**被音频线程用来做两件事：长度不变的 `ConvolutionReverb::set_impulse_response`
    /// 与 `ConvolutionReverb::set_params`。
    #[must_use]
    pub fn convolution(&self) -> &[ConvolutionPlan] {
        &self.convolution
    }

    /// 本轨的**乒乓延迟参数**（按设备链顺序；空 = 整段跳过）。
    ///
    /// 存在的理由与 [`Self::strip`] 相同：把"投影出来的那个数"变成可读的，
    /// 判据就不必从音频输出反推。离线链用它调 `Delay::configure` 后的每块
    /// `process` 参数；实时运行态接线见 ADR-0061 的已知缺口（T-FIX-2005298
    /// 已落地：`rt.rs` 的延迟池与武装表，采样率守卫与混响 §8.5 同款）。
    #[must_use]
    pub fn delay(&self) -> &[DelayParams] {
        &self.delay
    }

    /// 本轨的**采样延迟参数**（按设备链顺序；空 = 整段跳过）。
    ///
    /// 存在的理由与 [`Self::strip`] 相同：把"投影出来的那个数"变成可读的，
    /// 判据就不必从音频输出反推。**只**被音频线程（武装期 `set_params`）与离线链
    /// 用来调 `SampleDelay`。
    #[must_use]
    pub fn sample_delay(&self) -> &[SampleDelayParams] {
        &self.sample_delay
    }

    /// 本轨的**调制效果参数**（按设备链顺序；空 = 整段跳过）。
    #[must_use]
    pub fn modulation(&self) -> &[ModulationParams] {
        &self.modulation
    }

    /// 本轨通道条的**动态级**参数（`ChannelStripParams::compressor` 的直读）。
    ///
    /// 存在的理由与 `c792fdc` 的同类读数一样：把"投影出来的那个数"变成可读的，
    /// 判据就不必从音频输出反推。**只**压缩器参数的设备经模块文档 §2 第 2 条折成
    /// 只开动态级的通道条 ⇒ 这里的读数是那条既有路径的**权威**参数。
    #[must_use]
    pub fn compressor(&self) -> Option<CompressorParams> {
        self.strip.first().map(|strip| strip.compressor)
    }

    /// 本链是否为空（没有任何激活的器件）。
    ///
    /// 快照只收录**非空**的链 ⇒ "不在表里"与"表里是空链"在实时侧同解。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strip.is_empty()
            && self.saturation.is_empty()
            && self.reverb.is_empty()
            && self.convolution.is_empty()
            && self.delay.is_empty()
            && self.sample_delay.is_empty()
            && self.modulation.is_empty()
    }
}

impl Default for InsertParams {
    fn default() -> Self {
        Self::empty()
    }
}
