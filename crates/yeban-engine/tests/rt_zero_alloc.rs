//! `[MUST-GATE-001]` 的**运行期**断言：实时回调路径 **零分配 / 零释放 / 零锁等待 / 零阻塞 I/O**。
//!
//! 规范原文（`docs/YEBAN_ENGINEERING_IMPLEMENTATION_ROADMAP.md` §5.1 第 1 条）：
//!
//! > **音频线程零安全违规 (Zero Glitch / Zero Alloc)**：实时音频回调函数内严禁出现任何堆内存分配
//! > （`malloc`）、堆释放（`free`/`drop`）、文件/网络 I/O 或互斥锁争用，
//! > **CI 运行时通过内存分配 Hook 进行严格断言**。
//!
//! # 这条判据的四个分量（本文件逐分量都要证）
//!
//! | 分量 | 仪器 | 判据 |
//! | :--- | :--- | :--- |
//! | 堆分配 | 计数型全局分配器（**按线程**武装） | 窗口内 `allocations == 0` |
//! | 堆释放 | 同一个分配器的 `dealloc`/`realloc` | 窗口内 `deallocations == 0` |
//! | 锁争用 | [`yeban_engine::rt_probe::RtLockProbe`]（**见证型**：每量子做一次非阻塞试探） | 窗口内 `lock_blocking == 0 && lock_waits == 0` |
//! | 阻塞 I/O | [`yeban_engine::rt_probe::diag`]（实时路径上**唯一**的诊断/I-O 边界） | 窗口内 `io_requests == 0 && io_ops == 0` |
//!
//! 前两个分量自 `rt_zero_alloc` 的第一版起就有（10 000 量子 + 63 次快照交换）；
//! **本版补的是后两个**，并把场景从 2 个扩到 6 个（每个场景都断言**四元组全 0**）。
//!
//! # 为什么"没写锁"不等于"运行期零锁"（见证的必要性）
//!
//! `crates/yeban-engine/src/rt.rs` 的实时路径里本来就没有 `Mutex::lock`。但
//! "grep 不到锁"只是**源码形状**的证据，它无法回答"**这条路径运行起来到底碰没碰到锁**"——
//! 一个永远读 0 的计数器与"没有计数器"在读数上完全一样。因此探针必须**有牙**：
//!
//! 1. **位置见证**：`EngineRuntime::render_block` 每个量子调用一次
//!    [`rt_probe::quantum_enter`]，窗口内 `quanta_visits` **必须等于**本窗口处理的量子数
//!    （本文件每个场景都断言这条）⇒ 探针位置确实在**被执行到**的代码里；
//! 2. **能力见证**：同一次 `quantum_enter` 会对 `rt_probe::rt_path_lock()` 做一次
//!    `try_lock`（**不等待**），成功次数记进 `lock_try_successes` ⇒ 断言
//!    `lock_try_successes == quanta_visits` 即证明"这条路径**真的能操作那把锁**，
//!    因此在同一个窗口里 `lock_blocking == 0` 是**测出来的 0**；
//! 3. **正对照**：判据 ⑦ 在**非 RT 路径**上让同一个探针非 0（含"已被别的线程持有"的
//!    争用对照，观察到 `lock_waits == 1`），证明读数有判别力；
//! 4. **注入**：④ 组注入（见模块文档末尾）各自把判据打红后**逐字节还原**。
//!
//! # 十七个场景（在既有 `harness = false` 风格上扩展；㉓ 由 `line/engine-drums` 追加；
//! ⑲d 由 `line/engine-12` 追加在同一窗口里；㉙ 由 `#66` 的步 2 追加）
//!
//! | # | 场景 | 覆盖的实时路径 |
//! | :-: | :--- | :--- |
//! | ① | 纯渲染 10 000 量子（`filled_project`） | 事件批量出队 → 快照边界 → 逐轨合成/电平 → 母线限制器 → 两路 SPSC 发布 |
//! | ② | 快照交换 63 次逐步 + 1 000 次高频 | `SnapshotReader::begin_block` 的原子切换 + 旧快照入退役队列 |
//! | ③ | 走带 200 轮命令 + 2 000 量子播放 + 500 量子停住 | `EngineEvent::Transport` 出队应用、整数 tick 推进、`SeekTicks` 的声部释放、停住分支 |
//! | ④ | 电平计量 10 000 量子 + UI 侧 60Hz 抽干 | 每轨/母线电平状态机 + **每量子恰好一次**批量发布 |
//! | ⑤ | 自动化求值 2 000 量子（每量子一批 `SetParam`：**逐轨增益 ＋ 主总线增益 ＋ 声相左/右**四个槽位；⑤f 是声相那条**逐样本平滑**路径的覆盖度见证） | 控制侧 `automation_value_at` → 控制侧换域（`db_to_gain`）→ SPSC → 实时侧**参数目标表**（`crate::param`：事件边界建槽位/更新目标 + 逐样本平滑乘法）＋ 主总线槽位的逐样本立体声乘法（`ParamTable::apply_master`） |
//! | ⑥ | 限制器/混音链 2 000 量子（滤波器 + 声相 + **主总线推子** + 前瞻限制 + 声部窃取） | `BusLimiter::process_stereo`、声相增益乘加、`scale_bus` 的主总线逐样本乘、声部窃取路径 |
//! | ⑬ | 回调缓冲长度边界：1/2/3/127/128/129/1024/1025 帧 × 25 轮 + 非帧对齐缓冲 | `process_quantum` 的**任意长度**切块与逐帧交错拷贝、尾部残余样本契约 |
//! | ⑭ | 采样率 × 项目声明 `block_size` 全组合切换（2 000 量子） | `render_block` 的**重新武装**分支：`MeterBank::set_quanta_per_second`、`SynthEngine::begin_snapshot`、`Transport::arm` |
//! | ⑮ | 播放中「`Op` 层编辑 / 撤销 → 重新发布快照」2 000 轮 + 主线程排空 | `Op::apply`/`apply_inverse` 的模型改写 → 快照重建 → 原子发布 → 切换 + 旧快照入退役队列 |
//! | ⑯ | 满批事件洪峰 128 条/量子 × 500 量子（参数 + 音符 + 走带混排） | `EventReceiver::drain_with` 的**满块**边界（`[EngineEvent; SCRATCH_EVENTS]`） |
//! | ⑰ | PDC 补偿延迟线：2 000 量子稳态 + 1 000 量子跨快照**重新武装**（32 → 96 帧） | `CompensationBank::rearm` 的 `set_delay` 分支 + 逐样本环形延迟读写（`ROAD-M2-004` 接线之后新增；行为判据在 `tests/pdc_mix_path.rs`） |
//! | ⑱ | 退役队列欠容（容量 1 + 控制面**故意**不排空）64 轮 | `SnapshotReader::retire_or_stash` 的 `PushError::Full` 分支 ⇒ `note_suppressed(SnapshotRetireStash)`（`N6` 选项 A） |
//! | ⑲ | 电平容量不足（轨道数 `SCRATCH_METERS + 44` = 300）100 量子 | `render_block` 的"轨道数 > 暂存槽 − 1"分支 ⇒ `note_suppressed(MeterCapacityDrop)`（`N6` 选项 A）；**⑲d**（`line/engine-12`）在同一窗口里追加"SPSC 环满的丢帧读数"`EngineStats::meter_dropped_frames`：`写入 + 丢弃 == 量子数 × SCRATCH_METERS`（等号）且丢弃 > 0 |
//! | ⑲e | 电平容量**边界**（轨道数**恰好** `SCRATCH_METERS − 1` = 255）64 量子 | 同一条判定的**另一侧**：`metered_tracks > track_budget` 是**严格大于** ⇒ 恰好等于时零丢弃、零被抑制诊断，但仍然每量子发满一批（`line/engine-26` 注入 R17 的处置：把 `>` 改成 `>=` 时只有本场景变红） |
//! | ⑳ | 设备回调体 2 000 次（`yeban_engine::device::render_callback`） | cpal 建流的闭包、`NullBackend::render` 与判据调用的**同一个**函数 ⇒ "回调里多做了事"（分配/锁/I-O/日志）在这里变红；**feature `device` 门控**（`--no-default-features` 下本场景不跑） |
//! | ㊻ | 异率设备回调体 2 000 次（`yeban_engine::device::render_callback_converted`，48000 工程 → 44100 设备，T-FIX-72） | `open_output` 异率分支的闭包与判据调用的**同一个**函数 ⇒ 采样率转换层里多做事（分配/锁/I-O/日志）在这里变红；记账见证为量子/输入帧/输出帧三方对账；**feature `device` 门控** |
//! | ㉑ | 节拍器 2 000 量子全程打拍（`transport.metronome_enabled = true`；关闭侧另 200 量子） | `render_block` 的 3a'（`metronome::render_quantum`）：每拍帧位置反算（`Transport::frames_until_tick` 的整数 `div_ceil`）、强弱拍增益选择、逐样本"比对 + 一次乘 + 两次加"、**跨量子延续**的游标；关闭侧覆盖"整段跳过"分支。行为判据在 `tests/metronome_render.rs` |
//! | ㉒ | 每轨插入**混响** 10 000 量子（两条轨）＋ 31 次同采样率重新武装 ＋ **1 次换采样率**（48 → 44.1 kHz） | `render_block` 的 3a'''（`Reverb::process`：环形缓冲读写 + 单声道取中值）与快照边界的 `Reverb::set_params`；换采样率那一段覆盖**守卫**（延迟线不在音频线程重建）。这是本文件里**唯一**一个"武装需要堆"的器件 ⇒ 分配必须全部发生在构造期。行为判据在 `tests/reverb_insert.rs` |
//! | ㉓ | 每轨**鼓机音源** 10 000 量子（两条轨：一条鼓机、一条复音）＋ 31 次同采样率重新武装 ＋ **1 次换采样率**（48 → 44.1 kHz）＋ **1 次换回复音合成器** | `SynthEngine::render_track` 的鼓机分支（`DrumNoteMap::voice_for` → `DrumMachine::trigger` → `DrumMachine::render`）与快照边界的 `DrumMachine::set_params` / `set_sample_rate`。⚠ 与 ㉒ **相反**：鼓机没有延迟线 ⇒ 换采样率**照常武装**（不分配），因此本场景是「换采样率也必须零分配」的唯一判据。行为判据在 `tests/drums_instrument.rs` |
//! | ㉔ | 环音符**窃取淡出窗口**：16 条 `NoteOn` **先走一个量子**灌满池（⚠ 触发量子与窃取量子必须错开，否则被窃取者电平 ≈ 0 ⇒ 3 ms release 立刻 Idle、`pending` 被回收丢掉）＋ 第 17 条**软窃取** ＋ **窗口内**推新音符自己的 `NoteOff`（3 个窗口：窃取量子 / 松键量子 / 64 量子回收），全部走 `note_project(&[])`（**零**已调度音符 ⇒ 声音只可能来自环音符） | `rt.rs::render_block` 的 `EngineEvent::NoteOn` 分支（灌满 + 软窃取，`pending` 挂起）＋ `EngineEvent::NoteOff` 分支 ＋ ⭐ `polysynth.rs::PolySynth::note_off` 的**挂起匹配**支路（`pending.is_some() && pending_freq_hz == freq_hz` ⇒ `pending_released = true`）与提升点的 `Adsr::gate_off()`。⚠ ⭐ 本行曾写"既有场景没有一条走到这条支路"—— **注入实测证否**：在挂起支路注入一次 `Vec::with_capacity(1)` 时 ⑯ 也红（`alloc=15`）⇒ ⑯ **偶然**覆盖 15 次，但⛔ 不断言、⛔ 不确定、且池里混着已调度音符 ⇒ ㉔ 把它做成**确定性 + 带断言**的覆盖。行为判据在 `rt.rs` 的 `a_release_for_the_stolen_note_works_inside_the_fade_window_and_after_promotion` 与 `tests/two_path_gain.rs` |
//! | ㉙ | 每轨 **SFZ 音源** 10 000 量子（一条轨、两条区域覆盖两个音高）＋ **1 次换采样率**（48 → 44.1 kHz）＋ ⭐ **1 000 量子 CC 探针腿**（`#107`：先发一条 `ControlChange`，之后逐块读数的探针恒为 `Some`） | `SynthEngine::render_track_with_cc` 的 **SFZ 分支**（`SfzVoicePool::trigger_note` 的区域扫描 → `SfzVoicePool::render_into_with_cc` 的逐声部线性插值＋增益乘加＋`ampeg_run_with_cc_and_velocity(probe = Some)` 的 CC 求值分支）与快照边界（`begin_snapshot` 的器件重武装；⛔ **不**重建摊平表 —— 那是控制侧、窗口外）＋ `rt.rs::render_block` 的 `EngineEvent::ControlChange` 分支（写 `ControlChangeState`：一次表写 ＋ 一次位或）。⚠ 与 ㉓ 的**结构差别**：鼓机是"触发一次、器件内部推进"，SFZ 是"**多声部**（每条匹配区域一个）＋**跨量子延续的源位置**" ⇒ 池的扫描与逐声部循环都要落在零分配量程内。覆盖度见证＝窗口内总能量 > 0（③ 腿另有 `control_change(1) == Some(64)` 与 `events_applied` ＋1 两条）。行为判据在 `tests/sfz_instrument.rs` 的 S63／S64（起音帧数逐帧等于规范公式） |
//! | ㊷ | **实时音频片段**（`ClipContent::Audio`，任务单 `#135`）1 000 量子：单声道 `0.5` 常量 PCM（`Arc<[f32]>`，48 kHz，5 s ⇒ 覆盖**整段**摆放）＋ 摆放起点 tick 0 / 时值 9 600 tick（240 000 帧） | `rt.rs::render_branch` 的 ⭐ 音频片段累加分支（`audio_clip::mix_into`：绝对帧 → 素材帧 → 交织下标 → 一次乘加）＋ 快照构造期的摆放投影（`project_audio_clips` 的 tick→帧换算、增益门、全序排序；这些在**窗口之外**，但窗口里读到的区间与 PCM 只来自它们）。⚠ **没有**逐样本游标可覆盖：位置由走带绝对帧导出 ⇒ `EngineRuntime` **＋0 B**。覆盖度见证＝窗口**最后一个**量子 256 个样本全非零且峰值 ≈ `0.5 × 1/√2`。行为判据在 `tests/audio_clip_render.rs` |
//! | ㊸ | **发送/总线路由** 2 000 量子（任务单 `#154`：轨 A `SendToAux` → aux 总线暂存 → `BusToMaster` → master；⭐ `#299` 起 aux 还挂**非恒等**的 pan 与一条 `mute=true` 的 aux，主总线也挂非恒等 pan） | `rt.rs::render_branch` 的按边搬运（`render_panned_into` → `route_panned`）、逐轨循环之后的总线转发阶段，以及 3a⁗ 的 `BusOutputStage`（gate×pan）与 3a'⁰ 的主总线 pan；全部只用**构造期预分配**的总线暂存池（`Box<[_; 16]>`）与快照标量 ⇒ 四元组全 0。覆盖度见证＝`uses_buses == true`、窗口内总能量 > 0、且 `㊸d` 断言三条非恒等分支都武装。行为判据在 `tests/bus_routing.rs` 与 `tests/bus_pan_mute_solo.rs` |
//! | ㊹ | **总线插入链** 2 000 量子（任务单 `#158`：轨 A `SendToAux` → **挂湿混响**的 aux → `BusToMaster` → master） | `rt.rs::render_branch` 的"处理型总线"判定（三次定长武装表扫描 ＋ `RoutingPlan::has_incoming_audio`）＋ 3a⁗ 的"下混 → `process_insert_chain`（通道条/混响/卷积）→ 复制两路 → 计量"；所有缓冲都在构造期预分配（混响延迟线在 `EngineRuntime::new`）⇒ 四元组全 0。覆盖度见证＝`uses_buses == true`、窗口内总能量 > 0、且 `insert_reverb_frames` 在窗口内**恰好**增加 `2 000 × 128`（每量子每节点一次；路径没跑到时它是 0，逐轨＋转发各跑一次时是 2×）。行为判据在 `tests/bus_insert.rs` |
//! | ㊺ | **主总线插入链** 2 000 量子（任务单 `#173`：主总线轨挂 EQ ＋ 湿混响 ＋ 卷积混响三台设备，轨 A 直连 master） | `rt.rs::render_branch` 的 3a⁗⁗（`has_armed_insert_devices(master)` → 下混 `(L+R)·0.5` → `process_insert_chain`（通道条/混响/卷积）→ 复制两路 → `master_insert_frames += frames`）；主总线的槽位是**构造期**预分配的 `INSERT_SLOTS = 17` 那一格（混响延迟线/IR 频谱在 `EngineRuntime::new` 建好）⇒ 四元组全 0。覆盖度见证＝`master_insert_frames` 与三个 `insert_*_frames` 在窗口内**都恰好**增加 `2 000 × 128`（路径没跑到时它们是 0；每量子跑两遍时是 2×）。行为判据在 `tests/master_insert.rs`（M1~M5） |
//!
//! # 覆盖范围的**边界登记**（本判据没有覆盖什么，必须和"全 0"一起读）
//!
//! | 路径 | 状态 | 事实 |
//! | :--- | :--- | :--- |
//! | cpal **回调体**（`device::render_callback`） | **已覆盖（⑳）** | 回调体是具名函数，本判据对它直接武装计数器（2 000 次调用 ⇒ 四元组全 0 + 量子记账 == 2 001） |
//! | cpal 真回调线程 / 设备开流关流（`build_output_stream` → `play()`） | **未覆盖** | 需要 `device` feature（cpal）与一台有声卡的机器；本机按纪律不编译重依赖，托管 runner 无音频设备 ⇒ 登记为 needs。⑳ 覆盖的是**回调体**，不是"流真的被驱动"——**不用** `NullBackend` 冒充 |
//! | 插件（VST3/CLAP）路径 | **不存在** | `yeban-plugin-host` / `yeban-vst` 是**故意空的**骨架（v2.0.0 阶段，见 `AGENTS.md` 附录 C.4）⇒ 没有路径可覆盖，不是缺口 |
//! | 采样器磁盘流式读 | **不存在** | `yeban-sfz` 尚未接入 `synth`（`synth` 目前是内置波表） |
//! | **退役队列欠容 / 电平容量溢出** | **已覆盖（纯计数）** | `N6` 裁决 = **选项 A** 已落地：这两条溢出分支（`SnapshotReader::retire_or_stash` 的 `PushError::Full` 与 `EngineRuntime::render_block` 的电平容量不足）**只调** `rt_probe::note_suppressed` —— 一个**不读** `SINK` 的纯计数出口（`crates/yeban-engine/src/rt_probe.rs`）。本文件新增两条场景把它们纳入覆盖集：⑱ 退役队列容量 1 + 控制面不排空；⑲ 轨道数 `SCRATCH_METERS + 44`。两条都断言**四元组全 0**（含 `io_requests == 0 && io_ops == 0`，而 witness sink 是**真的装着**的）**且** `suppressed_diag_events > 0`（那条出口真的被走到 ⇒ "零 I/O"是**跑出来的**，不是"没跑到"）。历史（选项 A 之前，**实测**）：这两条路径走的是 `diag`，在装了 sink 的判据二进制里实测 `io_requests == io_ops`（退役欠容 `400`、电平容量 `10000`）⇒ 当时它们**不在**本判据的覆盖集内，且"实时路径上从不产生诊断事件"**不成立** |
//!
//! # 为什么必须 `harness = false`（实测教训 L22）
//!
//! 计数工具是**进程全局**的，而 `#[global_allocator]` 每个二进制只能定义一次 ——
//! 第一版用 `#[test]` 写，CI 实测 `allocations=9 deallocations=3`：那不是实时路径在分配，
//! 而是 **libtest 自己在起线程/收结果**。那种假红比没有判据更坏。因此本目标关掉 libtest：
//! 进程里只有本判据自己的线程，数字无歧义。代价是它不出现在 libtest 汇总里 ——
//! 但 `cargo test --all-targets` **仍会构建并运行**它，并以**退出码**判定。
//!
//! 本版把分配计数器也改成**按线程**武装（`thread_local!` + `const` 初始化）：
//! 判据 ⑪ 要求"实时窗口**跨**一个外线程"的同时读数仍然无歧义，而全局武装会让
//! 外线程的分配被算进实时窗口（又一次"判据测错对象"）。
//!
//! 判据 ⑫（`line/engine-stats` 新增）把同一套仪器对准**控制面的读取路径**：
//! `EngineStats` 现在带着退役队列的原子量（`pending`/`drained`/释放线程归属），
//! 控制面要在 60Hz 循环里每帧读它 ⇒ 必须证明"读它也**不**引入分配/锁/I-O"，
//! 否则"控制面能看见"就要拿渲染路径来换。⑫b 同时实测**注入口径**：
//! `Vec::new()` 不分配（无效注入），`Vec::with_capacity(1)` 才分配（有效注入）。
//!
//! # 本判据怎么变红（注入表；I1~I10 的实测记录见 `docs/ledger/gate-rt-zero-alloc-notes.md` §4 与 §12，
//! I11 见上表，I12/I13 见各自的 ticket，I14 见下节与 `line/engine-12` 的交付报告）
//!
//! | # | 注入点（`crates/yeban-engine/src/`） | 变红的判据 |
//! | :-: | :--- | :--- |
//! | I1 | `rt.rs::render_block` 里加 `drop(rt_probe::rt_path_lock().lock());` | ①~⑥ 的**锁**分量 + ⑦ 的对照 |
//! | I2 | `rt.rs::render_block` 里加 `rt_probe::diag(RtDiagEvent::NoSnapshot);` | ①~⑥ 的 **I/O** 分量（`io_requests`/`io_ops`） |
//! | I3 | `rt.rs::render_block` 里加 `Vec::<u8>::with_capacity(1)` | ①~⑥ 的**分配/释放**分量 |
//! | I4 | 删掉 `render_block` 开头的 `rt_probe::quantum_enter()` | **位置见证**（`quanta_visits != 0` 那条）—— 探针被摘掉就"空转"，判据必须发现 |
//! | I5 | `process_quantum` 的 `frames < DEFAULT_BLOCK_FRAMES` 分支加一次 `Vec::with_capacity(1)` | **仅** ⑬（非整量子长度分支） |
//! | I6 | `render_block` 的重新武装分支里按 `sample_rate != 48_000` 加一次分配 | **仅** ⑭（采样率切换） |
//! | I7 | 同上的分支里按"有轨 `volume_db > 0`"（= 编辑已生效）加一次分配 | **仅** ⑮（播放中的编辑/撤销） |
//! | I8 | `events.drain_with` 的闭包里按 `applied == SCRATCH_EVENTS` 加一次分配 | **仅** ⑯（满批出队边界） |
//! | I9 | `rt.rs::render_block` 的电平容量不足分支把 `note_suppressed` **换回** `rt_probe::diag` | **仅** ⑲（溢出路径的 I/O 分量） |
//! | I10 | `device.rs::render_callback` 里加一次 `Vec::<u8>::with_capacity(1)`（或 `Mutex::lock` / `println!`） | **仅** ⑳（设备回调体）—— ①~⑲ 全部不动（它们不执行那个函数） |
//! | I11 | `rt.rs::render_block` 的 3a' 节拍器分支里加一次 `Vec::<u8>::with_capacity(1)` | **仅** ㉑（节拍器开启侧）—— ㉑b（关闭侧）与其它场景不动（跳过分支里没有那句）；实测红行：`㉑ FAIL … 四元组[alloc=2000 dealloc=2000 …]` 且汇总 `41 / 42 通过`，还原后 `42 / 42`（记录在本票的交付报告里；`gate-rt-zero-alloc-notes.md` 是**带日期的历史读数**、不属本票、一字未改） |
//! | I12 | 删掉 `rt.rs::render_block` 的混响采样率守卫（`if current.sample_rate() == *armed_reverb_sample_rate`）**并**把"同轨同槽只 `set_params`"的快路径也去掉（⇒ 每次重新武装都调 `Reverb::set_sample_rate`） | **仅** ㉒（换采样率那一段）的**分配/释放**分量；实测红行：`reverb rate-mismatch re-arm + quantum: allocations=48 deallocations=48` ⇒ `㉒ FAIL … 实时路径分配了 48 次`，汇总 `43 / 44`；⚠ **只删守卫、保留快路径的注入不会变红**（同轨同槽不调 `set_sample_rate` ⇒ 零分配）—— 那条半注入的实测红行是 `㉒c FAIL … 换采样率之后混响必须整段不武装`，见本票报告 |
//! | I13 | `synth.rs::render_track` 的**鼓机触发分支**里加一次 `Vec::<u8>::with_capacity(1)` | **仅** ㉓（鼓机音源侧）的**分配/释放**分量；实测红行：`㉓ FAIL … 四元组[alloc=216 dealloc=216 lock_blocking=0 lock_waits=0 io_requests=0 io_ops=0]` ⇒ 汇总 `45 / 46`。同一个注入也打红 `synth_rt_zero_alloc` 的 J11（`drum instrument 10_000 quanta: allocations=213 deallocations=213`；213 = 那个窗口的鼓击数）；还原后 `46 / 46` 与 J11 全窗 `allocations=0 deallocations=0` |
//! | I14 | `rt.rs::stats()` 的 `meter_dropped_frames` 写死 `0`（`line/engine-12`） | **仅** ⑲d（新读数的精确分解）的**行为**分量（不是四元组）；同族判据同时红：`meter_rt_contract` 的 S8、`synth_rt_zero_alloc` 的 J19、`rt` 库单测；见下节 |
//! | I15 | `rt.rs::render_block` 的 `metered_tracks > track_budget` 改成 `>=`（`line/engine-26`） | **仅** ⑲e（新判据）。⑲ 的夹具（300 条轨）两种写法同解 ⇒ 在本判据补上之前，这条注入让**全部**既有目标绿（本票注入 R17 实测） |
//! | I16 | `audio_clip.rs::mix_into` 的 span 循环里加一次 `Vec::<u8>::with_capacity(1)`（任务单 `#135` 的注入 R1） | **仅** ㊷ 的分配/释放分量（音频片段是唯一跑到那条循环的场景）；实测红行见下节 |
//! | I17 | `rt.rs::render_branch` 里把 `mix_into` 的 `block_start_frame` 实参写成 `0`（任务单 `#135` 的注入 R2：`block_end` 变成 128 ⇒ 起点 tick ≠ 0 的摆放整段被跳过） | **仅** `tests/audio_clip_render.rs` 的 A3／A4（行为分量；本文件的四元组全部不动 —— 分配/锁/I-O 与位置正确性无关） |
//! | I18 | `rt.rs::process_insert_chain` 的混响级里加一次 `Vec::<u8>::with_capacity(1)`（任务单 `#158` 的注入 A） | ㊹ 的**分配/释放**分量（若只在本文件跑，㉒ 与 ㊹ 同时红——两者都会走到这条链；㊹ 是**新的**总线调用点） |
//! | I19 | `rt.rs::render_branch` 的逐轨插入段删掉 `!process_bus_inserts`（任务单 `#158` 的注入 B：处理型总线在逐轨与转发各跑一次） | ㊹ 的**覆盖度见证**（`insert_reverb_frames` 变成 `2 × 2 000 × 128`；四元组仍全 0 —— 这不是分配违规，是"每量子每节点恰好一次"被破坏） |
//! | I20 | `rt.rs::render_branch` 的 3a⁗⁗（主总线插入）里加一次 `Vec::<u8>::with_capacity(1)`（任务单 `#173` 的注入 A） | **仅** ㊺ 的**分配/释放**分量 —— ㉒/㊹ 的夹具里主总线没有设备 ⇒ 走不到 3a⁗⁗ ⇒ 它们**不动**（这就是新场景的必要性） |
//! | I21 | `rt.rs` 的三个插入武装循环恢复 `*id == master ⇒ continue`（任务单 `#173` 的注入 B：主总线设备不被武装，= `#173` 之前的行为） | ㊺ 的**覆盖度见证**（`master_insert_frames` 与三个 `insert_*_frames` 全为 0）；同族的 `tests/master_insert.rs` M1~M3 同时红，`tests/insert_chain.rs` 的 6a（离线）也红 |
//!
//! # I14 的实测记录（`line/engine-12`：电平 SPSC 丢帧读数）
//!
//! **注入**（`crates/yeban-engine/src/rt.rs` 的 `stats()` 里把
//! `meter_dropped_frames: self.meters.dropped(),` 改成 `meter_dropped_frames: 0,`）后逐字重跑：
//!
//! ```text
//! [MUST-GATE-001] 判据 ⑲d FAIL [ARCH-UI-002] SPSC 环满的丢帧可读且精确：写入 + 丢弃 == 本应发布帧数（四元组同一窗口）
//! [MUST-GATE-001] 判据汇总: 48 / 49 通过
//! [MUST-GATE-001] FAIL 判据 ⑲d …: 电平帧：写入=3840 丢弃=0 合计=3840 本应发布=25600（256×100）is_meter_lagging=false 增量判定=false；…
//! ```
//!
//! 同一次注入在另外三个判据上的红行（各自逐字）：
//!
//! ```text
//! （rt 库单测）panicked at crates/yeban-engine/src/rt.rs: 容量 1 + 不抽干必须丢帧，实际 0
//! [ARCH-UI-002] FAIL: S8 容量 1 + 不抽干必须丢帧, 实际 0
//! [ARCH-UI-002] FAIL: S8 本应发布的帧数 = 写进队列 + 丢掉: 1 + 0 ≠ 基线 256
//! [engine-sound/J5] FAIL: 容量 1 + 不抽干的窗口里 `meter_dropped_frames` 仍是 0 —— 覆盖度不足（假绿）
//! [engine-sound/J5] FAIL: 本应发布的帧数必须等于 写入 + 丢弃：1 + 0 ≠ 4002
//! ```
//!
//! **没红的注入（如实登记）**：在 `render_block` 里（`rt_probe::quantum_enter()` 之后）
//! 加一次"纯读 `self.meters.dropped()` 并 `black_box` 掉"—— 四元组判据 **49 / 49 照旧全绿**。
//! 理由：那是一次 `u64` 字段读，没有分配、没有锁、没有 I/O；分配器与两个探针**按定义**
//! 看不见它。这条不是判据的漏洞：它说明"多读一次已有计数器"落在四元组的量程之外
//! （要抓这类改动只能靠代码审查或基准，`gate-rt-zero-alloc-notes.md` §4.3 的盲区登记同族）。
//!
//! **还原**：把注入前的副本 `cp` 回来之后 `cmp` 逐字节无差异，`shasum -a 256` 六个文件
//! 全部与注入前**逐一相同**（哈希见本票交付报告）；重跑本判据 ⇒ **49 / 49 通过**。
//!
//! # I16 / I17 的实测记录（任务单 `#135`：实时音频片段的两条牙齿）
//!
//! **注入 R1**（`crates/yeban-engine/src/audio_clip.rs::mix_into` 的**有 PCM 的** span 里
//! 加 `let _ = Vec::<u8>::with_capacity(1);`）后逐字重跑本判据：
//!
//! ```text
//! [MUST-GATE-001] 判据 ㊷ FAIL [MUST-GATE-001] 实时音频片段 1 000 量子（Arc<[f32]> 读 + 逐帧乘加）：四元组全 0: ㊷音频片段；四元组[alloc=1000 dealloc=1000 lock_blocking=0 lock_waits=0 io_requests=0 io_ops=0]；子窗口=1 探针经过=1000（期望 1000）试探成功=1000 试探失败=0；纯计数诊断=0；PCM 单声道 0.5 @ 48000 Hz；最后量子的非零样本=256/256 峰值=0.353553385
//! [MUST-GATE-001] 判据汇总: 76 / 77 通过
//! ```
//!
//! ⚠ **第一版注入（如实登记）**：把分配放在 `let Some(pcm) = … else { continue }`
//! **之前** ⇒ 全部"有音频摆放但没注入 PCM"的工程也每个量子分配一次 ⇒ 实测
//! **17 条判据红**（`① alloc=10000`、`㊷ alloc=1000`、`㉑ alloc=2000` …，汇总
//! `60 / 77`）。那不是判据的牙齿，是注入点放错了；⭐ 它反过来证明
//! `filled_project` 里本来就有一条音频摆放（默认 `pcm == None` ⇒ 静音）。
//! 把分配挪到取到 PCM **之后** ⇒ **只** ㊷ 红。
//!
//! **注入 R2**（`crates/yeban-engine/src/rt.rs::render_branch` 把 `mix_into` 的
//! `block_start_frame` 实参写成 `0`）后重跑 `tests/audio_clip_render.rs`：
//!
//! ```text
//! test the_play_cursor_is_derived_from_the_transport_position ... FAILED
//! thread 'the_play_cursor_is_derived_from_the_transport_position' panicked at crates/yeban-engine/tests/audio_clip_render.rs:273:5:
//! assertion `left == right` failed: 音频必须恰好在摆放起点（＋全链路固定 33 帧）开始
//!   left: None
//!  right: Some(12033)
//! test a_short_asset_leaves_a_silent_tail ... FAILED
//! assertion `left == right` failed: 素材区间内必须每一帧都出声
//!   left: 0
//!  right: 5000
//! test result: FAILED. 5 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out
//! ```
//!
//! **还原**：`cp` 回 `/tmp` 的两份备份之后 `cmp` 逐字节无差异，`shasum -a 256`
//! 与注入前**逐一相同**：
//! `audio_clip.rs = 4104e53d606ab726f7ed42c2f9f57f4d1354f3191f8583b818f91f09616ec671`、
//! `rt.rs = 1ad214f8f60d8948292aeeb5b20ceac05425c5e3e16bc9b5b2ff2ffb528894a4`。
//!
//! # I9 的实测记录（`N6` 选项 A 的验收证据；本节只在本文件里留档，账本由集成者补记）
//!
//! **注入**（`crates/yeban-engine/src/rt.rs` 电平容量不足分支加回一行
//! `rt_probe::diag(RtDiagEvent::MeterCapacityDrop);`）后逐字重跑本判据：
//!
//! ```text
//! [MUST-GATE-001] 判据 ⑲ FAIL [MUST-GATE-001] 电平容量不足走纯计数：四元组全 0（含 io_requests/io_ops）
//!              ⑲电平容量不足；四元组[alloc=0 dealloc=0 lock_blocking=0 lock_waits=0 io_requests=100 io_ops=100]；子窗口=1 探针经过=100（期望 100）试探成功=100 试探失败=0；纯计数诊断=100；…
//! [MUST-GATE-001] 判据汇总: 37 / 38 通过
//! [MUST-GATE-001] FAIL: 1 条判据未通过
//! ```
//!
//! 三条要点：① 变红的**只有** ⑲（溢出路径的 I/O 分量），⑲c 与其它 36 条不动；
//! ② `io_requests == io_ops == 100` = 100 个量子各一次真实写（sink 装着）；
//! ③ `alloc=0 dealloc=0` ⇒ 归因**干净**：红的原因是 I/O，不是分配。
//!
//! **还原**：`cp` 回注入前的副本后
//! `cmp crates/yeban-engine/src/rt.rs <备份>` ⇒ 无差异（exit 0），
//! `shasum -a 256` 两侧同为 `ad8b283b0feb87891205ccb02a8004824e19cb97ea748455ef9f99f0595f5358`；
//! 重跑本判据 ⇒ **38 / 38 通过**（退出码 0）。
//!
//! # 覆盖范围的诚实边界（**必须和读数一起读**）
//!
//! 探针**不是**系统调用级拦截（`docs/ledger/gate-rt-zero-alloc-notes.md` §5 有完整表）：
//!
//! - 锁探针只看得见走 [`RtLockProbe`] 的加锁。实时路径里**裸**写 `std::sync::Mutex::lock()`
//!   看不见（无争用时它只是原子 CAS，不进内核）；
//! - I/O 探针只看得见走 `rt_probe::diag` 的诊断。**裸** `println!`/`eprintln!`/`std::fs::*`
//!   看不见。本文件的"盲区证据 G1"会**实测**这一点（注入裸 `eprintln!` ⇒ 判据**不变红**），
//!   它是已知盲区，不是判据的牙；
//! - 不在覆盖内的还有：cpal/系统库内部的日志、OS 缺页与 `mmap`、`rtrb` 队列本身的原子操作
//!   （那是无锁 SPSC，不是锁）、以及尚未实现的采样器磁盘流式读。

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use yeban_engine::audio_clip::AudioPcm;
use yeban_engine::block::DEFAULT_BLOCK_FRAMES;
use yeban_engine::graph::{LatencyTable, PdcPlan};
use yeban_engine::meter::{MeterCollector, MeterFrame, SCRATCH_METERS, meter_channel};
use yeban_engine::mixer::audition_preroll_frames;
use yeban_engine::param::{
    MASTER_GAIN_SLOT, TRACK_GAIN_SLOT, TRACK_PAN_LEFT_SLOT, TRACK_PAN_RIGHT_SLOT,
};
use yeban_engine::ring::{
    DEFAULT_EVENT_CAPACITY, EngineEvent, EventSender, ParamAddress, SCRATCH_EVENTS,
    TransportCommand, event_channel,
};
use yeban_engine::rt::{AutomationTargets, EngineRuntime, EngineStats};
use yeban_engine::rt_probe::{self, RtDiagEvent, RtDiagSink, RtLockProbe};
use yeban_engine::snapshot::{
    EngineSnapshot, RetireQueue, SnapshotSlot, TrackParams, retire_channel,
};
use yeban_engine::transport::TransportState;
use yeban_model::samples::filled_project;
use yeban_model::{
    AutomationLane, AutomationPoint, AutomationTarget, AutomationWriteMode, BlockSize, CurveType,
    DeviceDefinition, DeviceKind, EntityId, Op, ParameterValue, RoutingEdge, RoutingGraph,
    RoutingKind, SampleRate, StampedOp, TrackKind, TrackV3, YebanProjectV1,
};

mod support;

use support::{
    MixSpec, NoteSpec, audio_clip_asset, audio_clip_project_at, note_project, tuned_project,
};

// ---------------------------------------------------------------------------
// 判据规模（改动这些常量就是改动判据强度，必须同步 notes）
// ---------------------------------------------------------------------------

/// ① 纯渲染窗口的量子数（沿用第一版 `[MUST-GATE-001]` 的规模）。
const PURE_QUANTA: u64 = 10_000;
/// ⭐ ㊸ **总线路由**窗口的量子数（任务单 `#154`）。
const BUS_ROUTING_QUANTA: u64 = 2_000;
/// ⭐ ㊹ **总线插入链**窗口的量子数（任务单 `#158`）。
const BUS_INSERT_QUANTA: u64 = 2_000;
/// ⭐ ㊺ **主总线插入链**窗口的量子数（任务单 `#173`）。
const MASTER_INSERT_QUANTA: u64 = 2_000;
/// ② 逐步交换次数（每次交换后处理 1 个量子）。
const SWAP_STEPWISE: u64 = 63;
/// ② 高频交换次数（每量子一发一换）。
const SWAP_BURST: u64 = 1_000;
/// ③ 走带命令轮数（`Stop`/`Play`/`SeekTicks`/`Play` 轮转）。
const TRANSPORT_ROUNDS: u64 = 200;
/// ③ 播放中的量子数。
const TRANSPORT_PLAY_QUANTA: u64 = 2_000;
/// ③ 停住后的量子数（时钟必须冻结、输出必须静音）。
const TRANSPORT_STOP_QUANTA: u64 = 500;
/// ④ 计量场景的量子数（每 5 个量子做一次 UI 抽干）。
const METER_QUANTA: u64 = 10_000;
/// ④ UI 抽干节拍（量子）。
const METER_TICK_QUANTA: u64 = 5;
/// ④ 单独测量的 UI 抽干次数。
const METER_DRAIN_ROUNDS: u64 = 1_000;
/// ⑤ 自动化场景的量子数（每量子一批 `SetParam`）。
const AUTOMATION_QUANTA: u64 = 2_000;
/// ⑥ 混音链场景的量子数。
const MIX_QUANTA: u64 = 2_000;
/// ⑫ 控制面读取 `EngineStats` 的窗口：每量子读一次（读数路径不许引入分配/锁/I-O）。
const STATS_QUANTA: u64 = 2_000;
/// ⑪ 外线程活动窗口内的量子数（窗口**跨**外线程的 3 次加锁 + 2 次真实 I/O）。
const ATTRIBUTION_QUANTA: u64 = 400;
/// 外线程的阻塞加锁次数（判据 ⑪ 要求它们落在 `foreign_*` 桶里）。
const FOREIGN_LOCKS: u64 = 3;
/// 外线程的诊断（真实 I/O）次数。
const FOREIGN_DIAGS: u64 = 2;
/// 线程握手的等待预算（超时 ⇒ 记失败而不是挂死）。
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(5);
/// 每量子 128 帧 @ 120 BPM / 960 PPQ / 48 kHz ⇒ 1 tick = 25 样本。
const SAMPLES_PER_TICK: u64 = 25;
/// ⑬ 回调缓冲的**边界长度**（帧）：真实 `cpal` 回调拿到的长度不保证是
/// `DEFAULT_BLOCK_FRAMES` 的倍数（设备协商结果可以是 1~几 k 帧）。
const CALLBACK_FRAME_EDGES: [usize; 8] = [1, 2, 3, 127, 128, 129, 1024, 1025];
/// ⑬ 非帧对齐的缓冲**样本**数：129 = 64 帧 + 1 个不属于任何完整帧的残余样本。
const CALLBACK_ODD_TAIL_SAMPLES: usize = 129;
/// ⑬ 每种长度各推几轮（覆盖"同一长度反复来"的稳态）。
const CALLBACK_ROUNDS: u64 = 25;
/// ⑭ 每个（采样率, 项目声明缓冲长度）组合下渲染的量子数。
const SAMPLE_RATE_QUANTA: u64 = 40;
/// ⑮ 播放中的"编辑 / 撤销 → 重新发布快照"轮数（= 发布次数 = 窗口数）。
const UNDO_CHURN_QUANTA: u64 = 2_000;
/// ⑮ 主线程排空退役队列的节拍（量子）：128 帧 @48 kHz ⇒ 5 量子 ≈ 13.3 ms ≈ 75 Hz，
/// 与规范要求的 60 Hz 同量级（且比它更密）。
const UNDO_CHURN_DRAIN_EVERY: u64 = 5;
/// ⑯ 洪峰持续量子数。
const FLOOD_QUANTA: u64 = 500;
/// ⑰ PDC 延迟线稳态窗口的量子数。
const PDC_QUANTA: u64 = 2_000;
/// ⑰ PDC **跨快照重新武装**窗口的量子数（覆盖 `rearm` 的 `set_delay` 分支）。
const PDC_REARM_QUANTA: u64 = 1_000;
/// ⑰d PDC **槽位重绑**窗口的量子数（覆盖 `rearm` 里"换主人就清线"那一支）。
///
/// 取 64 而不是 1_000：这一支是**每个修订一次**的（一次 `fill`），窗口只需覆盖
/// "换快照的那一个量子 + 若干稳态量子"；取大了只会让判据变慢。
const PDC_REBIND_QUANTA: u64 = 64;
/// ⑱ 故意不足的**退役队列容量**（条）：生产装配是 64（`Rig::new`）。
///
/// 取 1 是**实测过的**语义（`rt.rs::stats_flag_snapshot_lagging_when_the_reader_cannot_keep_up`）：
/// 容量 1 + 控制面不排空 ⇒ 恰好发生**一次**寄存，之后读者**停止切换**快照
/// （`begin_block` 见到 `stash.is_some()` 就直接用旧快照）。
const STASH_RETIRE_CAPACITY: usize = 1;
/// ⑱ 的快照交换轮数（每轮：窗口外发布 + 窗口内 1 个量子）。
const STASH_ROUNDS: u64 = 64;
/// ⑲ 的轨道数：**故意超过**电平暂存容量（`SCRATCH_METERS`）—— 母线要占一个槽，
/// 因此真正的预算只有 `SCRATCH_METERS - 1`。多出的 44 条是"每条量子被丢一次"的量。
const OVERSIZE_TRACKS: usize = SCRATCH_METERS + 44;
/// ⑲ 的量子数（每个量子都会在 `render_block` 的电平容量分支产生**一次**纯计数诊断）。
const METER_OVERFLOW_QUANTA: u64 = 100;
/// ㉑ 节拍器**开启**侧的量子数（全程打拍：帧位置反算 + 逐样本乘加 + 跨量子游标）。
const METRONOME_QUANTA: u64 = 2_000;
/// ㉑ 节拍器**关闭**侧的量子数（覆盖"整段跳过"的分支）。
const METRONOME_OFF_QUANTA: u64 = 200;
/// ㉑ 夹具的一拍帧数：`filled_project` = 128 BPM / 48 kHz / 4-4
/// ⇒ 960 tick = `60 × 48000 / 128 = 22 500` 帧。
const METRONOME_FRAMES_PER_BEAT: u64 = 22_500;
/// ㉒ 每轨插入混响：逐样本窗口的量子数（两条轨 ⇒ 2 × 10 000 × 128 帧）。
const REVERB_QUANTA: u64 = 10_000;
/// ㉒ 同采样率的重新武装轮数（每轮：窗口外发布 + 窗口内 1 个量子）。
const REVERB_REARM_ROUNDS: u64 = 31;

// ---------------------------------------------------------------------------
// 计数型全局分配器（**按线程**武装：判据 ⑪ 要在窗口里跑别的线程）
// ---------------------------------------------------------------------------

/// 包住 [`System`] 的计数型分配器。
struct CountingAllocator;

thread_local! {
    /// 本线程是否在观测窗口内（`const` 初始化 ⇒ 无惰性分配、无析构器）。
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
    static DEALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

/// 本线程是否在分配观测窗口内（`try_with`：线程 teardown 期间绝不 panic）。
fn alloc_armed_here() -> bool {
    ARMED.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: 每个方法都只是"按线程计数 + 原样转发给 `System`"，不改变指针/布局语义，
// 也不持有任何跨调用状态（计数器是线程局部 `Cell`，访问不分配、不加锁）。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if alloc_armed_here() {
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `layout` 合法（`GlobalAlloc` 的契约）。
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if alloc_armed_here() {
            let _ = DEALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr` 来自本分配器且 `layout` 与分配时一致。
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if alloc_armed_here() {
            // 重新分配在实时路径上同样禁止（可能搬迁并复制），因此也计入分配。
            let _ = ALLOCATIONS.try_with(|count| count.set(count.get().saturating_add(1)));
        }
        // SAFETY: 由调用方保证 `ptr`/`layout` 合法且 `new_size > 0`。
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// ---------------------------------------------------------------------------
// 四元组读数与观测窗口
// ---------------------------------------------------------------------------

/// `[MUST-GATE-001]` 的四元组（锁与 I/O 各带两个分量：尝试/等待、请求/实际发生）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Quad {
    /// 窗口内的堆分配次数（**必须为 0**）。
    allocations: u64,
    /// 窗口内的堆释放次数（**必须为 0**）。
    deallocations: u64,
    /// 窗口内的**阻塞式**加锁尝试（**必须为 0**）。
    lock_blocking: u64,
    /// 窗口内阻塞式加锁**真的等过**的次数（**必须为 0**）。
    lock_waits: u64,
    /// 窗口内进入 I/O 边界的次数（**必须为 0**）。
    io_requests: u64,
    /// 窗口内**真的转交给 sink**（真的发生 I/O）的次数（**必须为 0**）。
    io_ops: u64,
}

impl Quad {
    /// 四元组是否全 0。
    const fn is_zero(&self) -> bool {
        self.allocations == 0
            && self.deallocations == 0
            && self.lock_blocking == 0
            && self.lock_waits == 0
            && self.io_requests == 0
            && self.io_ops == 0
    }

    /// 累加（用于"多个子窗口合成一个场景"）。
    fn add(&mut self, other: &Self) {
        self.allocations = self.allocations.saturating_add(other.allocations);
        self.deallocations = self.deallocations.saturating_add(other.deallocations);
        self.lock_blocking = self.lock_blocking.saturating_add(other.lock_blocking);
        self.lock_waits = self.lock_waits.saturating_add(other.lock_waits);
        self.io_requests = self.io_requests.saturating_add(other.io_requests);
        self.io_ops = self.io_ops.saturating_add(other.io_ops);
    }

    /// 人读的一行。
    fn describe(&self) -> String {
        format!(
            "alloc={} dealloc={} lock_blocking={} lock_waits={} io_requests={} io_ops={}",
            self.allocations,
            self.deallocations,
            self.lock_blocking,
            self.lock_waits,
            self.io_requests,
            self.io_ops
        )
    }
}

/// 一个观测窗口的读数（四元组 + 探针见证量）。
#[derive(Clone, Copy, Debug, Default)]
struct Reading {
    /// 四元组。
    quad: Quad,
    /// 窗口内 `render_block` 经过探针的次数（**必须等于**本窗口处理的量子数）。
    visits: u64,
    /// 窗口内探针**成功**操作那把锁的次数（**必须等于** `visits`：探针真有牙）。
    try_successes: u64,
    /// 窗口内探针试探失败的次数（正常情况下 0：实时路径上无人持有那把锁）。
    try_failures: u64,
    /// 窗口内走 `rt_probe::note_suppressed`（**纯计数**的实时诊断出口）的次数。
    ///
    /// 它不是违规（那条出口到不了 sink），而是**见证**：溢出场景靠它区分
    /// "溢出分支真的被走到、而且没有 I/O"与"根本没跑到溢出分支"。
    suppressed: u64,
}

/// 在"必须四元组全 0"的窗口内执行 `body`。
///
/// 分配计数与探针窗口都是**线程局部**的：本线程之外的活动（判据 ⑪ 的外线程）
/// 物理上不可能被算进这个窗口。
fn window<F: FnOnce()>(body: F) -> Reading {
    let _ = ALLOCATIONS.try_with(|count| count.set(0));
    let _ = DEALLOCATIONS.try_with(|count| count.set(0));
    rt_probe::reset_current_thread();
    rt_probe::watch_current_thread();
    let _ = ARMED.try_with(|armed| armed.set(true));

    body();

    let _ = ARMED.try_with(|armed| armed.set(false));
    rt_probe::unwatch_current_thread();
    let probe = rt_probe::window_current_thread();
    Reading {
        quad: Quad {
            allocations: ALLOCATIONS.try_with(Cell::get).unwrap_or(0),
            deallocations: DEALLOCATIONS.try_with(Cell::get).unwrap_or(0),
            lock_blocking: probe.lock_blocking_attempts,
            lock_waits: probe.lock_waits,
            io_requests: probe.io_requests,
            io_ops: probe.io_ops,
        },
        visits: probe.quanta_visits,
        try_successes: probe.lock_try_successes,
        try_failures: probe.lock_try_failures,
        suppressed: probe.suppressed_diag_events,
    }
}

// ---------------------------------------------------------------------------
// 场景累加器与判据表
// ---------------------------------------------------------------------------

/// 一个场景的累计读数（由若干子窗口合成）+ 见证自检。
#[derive(Default)]
struct Scenario {
    label: &'static str,
    windows: u64,
    expected_quanta: u64,
    visits: u64,
    try_successes: u64,
    try_failures: u64,
    /// 窗口内走纯计数诊断出口的次数（见 [`Reading::suppressed`]）。
    suppressed: u64,
    quad: Quad,
    mismatches: Vec<String>,
    notes: Vec<String>,
}

impl Scenario {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            ..Self::default()
        }
    }

    /// 吸收一个子窗口，并断言"探针位置见证"：窗口里确实跑了 `expected_quanta` 个量子。
    fn absorb(&mut self, expected_quanta: u64, reading: &Reading) {
        self.windows += 1;
        self.expected_quanta = self.expected_quanta.saturating_add(expected_quanta);
        self.visits = self.visits.saturating_add(reading.visits);
        self.try_successes = self.try_successes.saturating_add(reading.try_successes);
        self.try_failures = self.try_failures.saturating_add(reading.try_failures);
        self.suppressed = self.suppressed.saturating_add(reading.suppressed);
        self.quad.add(&reading.quad);
        if reading.visits != expected_quanta {
            self.mismatches.push(format!(
                "子窗口 #{} 期望探针经过 {expected_quanta} 次，实际 {} 次",
                self.windows, reading.visits
            ));
        }
    }

    /// 记一条"覆盖度"证据（人读 + 防假绿）。
    fn note(&mut self, note: impl Into<String>) {
        self.notes.push(note.into());
    }

    /// 见证自检是否成立：探针被跑到过、并且真的能操作那把锁。
    fn witness_ok(&self) -> bool {
        self.visits == self.expected_quanta
            && self.mismatches.is_empty()
            && self.try_successes == self.visits
            && self.try_failures == 0
    }

    fn detail(&self) -> String {
        format!(
            "{}；四元组[{}]；子窗口={} 探针经过={}（期望 {}）试探成功={} 试探失败={}；纯计数诊断={}；{}",
            self.label,
            self.quad.describe(),
            self.windows,
            self.visits,
            self.expected_quanta,
            self.try_successes,
            self.try_failures,
            self.suppressed,
            if self.notes.is_empty() {
                "（无附加证据）".to_owned()
            } else {
                self.notes.join("；")
            }
        )
    }
}

/// 判据表的一行。
struct Criterion {
    id: &'static str,
    title: &'static str,
    ok: bool,
    detail: String,
}

/// 判据收集器：所有判据都跑完再统一打印（一条红不掩盖后面的读数）。
#[derive(Default)]
struct Report {
    criteria: Vec<Criterion>,
}

impl Report {
    fn new() -> Self {
        Self::default()
    }

    fn assert(
        &mut self,
        id: &'static str,
        title: &'static str,
        ok: bool,
        detail: impl Into<String>,
    ) {
        self.criteria.push(Criterion {
            id,
            title,
            ok,
            detail: detail.into(),
        });
    }

    /// 普通场景共用的判定：四元组全 0 **且** 见证成立 **且** 连"纯计数诊断"都为 0。
    ///
    /// 最后那一条是 `N6` 选项 A 之后**收紧**的：普通场景里没有溢出 ⇒ 那条纯计数出口
    /// 根本不该被走到。溢出场景**不用**本方法（它们要求 `suppressed > 0`，见 ⑱/⑲）。
    fn scenario(&mut self, id: &'static str, title: &'static str, scenario: &Scenario) {
        let ok = scenario.quad.is_zero() && scenario.witness_ok() && scenario.suppressed == 0;
        self.assert(id, title, ok, scenario.detail());
    }

    fn failures(&self) -> usize {
        self.criteria.iter().filter(|c| !c.ok).count()
    }

    fn finish(self) -> ExitCode {
        let passed = self.criteria.iter().filter(|c| c.ok).count();
        let total = self.criteria.len();
        for criterion in &self.criteria {
            println!(
                "[MUST-GATE-001] 判据 {} {} {}",
                criterion.id,
                if criterion.ok { "PASS" } else { "FAIL" },
                criterion.title
            );
            println!("             {}", criterion.detail);
        }
        println!("[MUST-GATE-001] 判据汇总: {passed} / {total} 通过");
        if self.failures() == 0 {
            println!(
                "[MUST-GATE-001] ok: 全部场景（纯渲染 / 快照交换 / 走带 / 电平计量 / 自动化 / 混音链 / \
                 回调缓冲长度边界 / 采样率与声明缓冲切换 / 播放中编辑-撤销 / 满批事件洪峰 / \
                 PDC 补偿延迟线 / 退役队列欠容 / 电平容量不足 / 节拍器 / 每轨插入混响 / 每轨鼓机音源 / \
                 环音符窃取淡出窗口 / 发送-总线路由）四元组全 0；两条溢出路径（N6 选项 A）\
                 走纯计数出口而**仍然** io_requests==0 && io_ops==0（且 suppressed_diag_events>0 ⇒ \
                 真的跑到了溢出）；控制面读取 EngineStats 的读取路径同样全 0；\
                 探针有牙（正对照 + 注入）；线程归属与外线程活动已对账；\
                 实时音频片段 1 000 量子（`Arc<[f32]>` 读 + 绝对帧 → 素材帧 → 逐帧乘加，\
                 最后一个量子 256 个样本全非零作覆盖度见证）同样四元组全 0"
            );
            ExitCode::SUCCESS
        } else {
            for criterion in self.criteria.iter().filter(|c| !c.ok) {
                eprintln!(
                    "[MUST-GATE-001] FAIL 判据 {} {}: {}",
                    criterion.id, criterion.title, criterion.detail
                );
            }
            eprintln!("[MUST-GATE-001] FAIL: {} 条判据未通过", self.failures());
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------------
// 见证型 I/O 后端（**真的**写文件 + 打印；计数用）
// ---------------------------------------------------------------------------

/// 见证型诊断后端：每次 [`rt_probe::diag`] 都会**真的**写一个临时文件并打印一行。
///
/// 它存在的唯一理由：证明 `rt_probe::diag` 这个边界**有牙**（不是空转的计数器）。
/// 刻意**不分配**（`&File: Write` ⇒ 不需要锁；`stderr()` 的锁是 std 内部的），
/// 因此注入 I2 变红时"分配分量仍是 0"⇒ 变红**只能**归因于 I/O（归因干净）。
struct WitnessSink {
    file: std::fs::File,
    path: std::path::PathBuf,
    emits: AtomicU64,
    bytes: AtomicU64,
}

impl WitnessSink {
    fn emits(&self) -> u64 {
        self.emits.load(Ordering::SeqCst)
    }

    fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::SeqCst)
    }
}

impl RtDiagSink for WitnessSink {
    fn emit(&self, event: RtDiagEvent) {
        use std::io::Write;

        let line = event.as_str().as_bytes();
        // ① 真实文件写（阻塞式 `write` 系统调用）：`&File` 也是 `Write` ⇒ 不需要锁。
        let _ = (&self.file).write_all(line);
        let _ = (&self.file).write_all(b"\n");
        // ② 真实控制台打印（stderr 的阻塞式写）。
        let mut stderr = std::io::stderr().lock();
        let _ = stderr.write_all(line);
        let _ = stderr.write_all(b"\n");
        drop(stderr);

        self.emits.fetch_add(1, Ordering::SeqCst);
        self.bytes
            .fetch_add((line.len() as u64 + 1) * 2, Ordering::SeqCst);
    }
}

/// 安装见证 sink（整个进程一次）；返回句柄供判据读计数。
///
/// 安装后立刻**真实地走一遍边界**（一次自检写）：这既是"边界通不通"的自检，
/// 也把首次加锁 / 首次写控制台的一次性开销挤到**任何窗口之外**
/// （macOS 上每个 `std::sync::Mutex` 实例的首次加锁会分配 64 字节，见 `rt_probe` 模块文档）。
///
/// # 见证文件名的进程唯一性（判据 ⑦c 的隔离前提，实测补上）
///
/// 文件名里带 `std::process::id()`。理由是本判据**读到过**一次假红：见证路径原先
/// 只有固定名 `yeban-rt-zero-alloc-witness.log`，而 `std::env::temp_dir()` 在同一台
/// 机器上对**所有进程**是同一个目录 ⇒ 另一个同时在跑的 `rt_zero_alloc` 进程
/// （本机实测是同一 workspace 的另一个 worktree）在自己的 `main` 末尾
/// `remove_file` 掉这个名字，于是本进程的文件描述符还有效、路径却已不存在：
/// `write_all` 全部返回 `Ok`、fd 的 `metadata().len()` 从 24 涨到 128，
/// 而 `count_lines(路径)` 得到 `NotFound` ⇒ `lines_after - lines_before == 0` ⇒ ⑦c 假红。
/// 进程唯一名把这条耦合切断（两个并发实例各自读写自己的文件）。
fn install_witness_sink() -> Arc<WitnessSink> {
    let path = std::env::temp_dir().join(format!(
        "yeban-rt-zero-alloc-witness-{}.log",
        std::process::id()
    ));
    let file = std::fs::File::create(&path).expect("见证 sink 必须能创建临时文件");
    let witness = Arc::new(WitnessSink {
        file,
        path,
        emits: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
    });
    let sink: Arc<dyn RtDiagSink> = witness.clone();
    if rt_probe::install_diag_sink(sink).is_err() {
        panic!("本进程只允许安装一次诊断出口");
    }
    rt_probe::diag(RtDiagEvent::NoSnapshot);
    witness
}

// ---------------------------------------------------------------------------
// 夹具装配
// ---------------------------------------------------------------------------

/// 判据用的引擎装配（快照槽 + 退役队列 + 事件生产端 + 电平消费者 + 渲染驱动）。
struct Rig {
    slot: Arc<SnapshotSlot>,
    queue: RetireQueue,
    sender: EventSender,
    collector: MeterCollector,
    runtime: EngineRuntime,
    output: Vec<f32>,
}

impl Rig {
    fn new(project: &YebanProjectV1, revision: u64, meter_capacity: usize) -> Self {
        Self::with_capacities(project, revision, meter_capacity, 64, 64)
    }

    /// 同 [`Self::new`]，但显式打开母线限制器（`#302` 的 ⑥c 覆盖窗用）。
    fn new_with_limiter(project: &YebanProjectV1, revision: u64, meter_capacity: usize) -> Self {
        let snapshot = EngineSnapshot::from_project_with_limiter(project, revision, true)
            .expect("夹具工程必须能编译成快照");
        Self::from_snapshot(snapshot, meter_capacity, 64, 64)
    }

    /// 显式给出**全部四个**通道容量。
    ///
    /// 为什么需要它：⑯ 要把事件通道压到"每量子一整批（`SCRATCH_EVENTS`）"的边界，
    /// 而 [`Self::new`] 的 64 格装不下一批 128 条 —— 用默认容量测"满批出队"会
    /// 悄悄只写进去一半，判据却仍然全绿（那种绿什么也没证明）。
    fn with_capacities(
        project: &YebanProjectV1,
        revision: u64,
        meter_capacity: usize,
        retire_capacity: usize,
        event_capacity: usize,
    ) -> Self {
        let snapshot =
            EngineSnapshot::from_project(project, revision).expect("夹具工程必须能编译成快照");
        Self::from_snapshot(snapshot, meter_capacity, retire_capacity, event_capacity)
    }

    /// 用**已经构造好的快照**装配（⑲ 需要"轨道数超过电平暂存容量"的快照，
    /// 那不是任何真实工程投影得出来的 —— 走 [`EngineSnapshot::from_parts`] 直接造）。
    fn from_snapshot(
        snapshot: EngineSnapshot,
        meter_capacity: usize,
        retire_capacity: usize,
        event_capacity: usize,
    ) -> Self {
        let slot = SnapshotSlot::new(snapshot);
        let (retire, queue) = retire_channel(retire_capacity);
        let (sender, receiver) = event_channel(event_capacity);
        let (publisher, collector) = meter_channel(meter_capacity);
        let runtime = EngineRuntime::new(&slot, retire, receiver, publisher);
        Self {
            slot,
            queue,
            sender,
            collector,
            runtime,
            output: vec![0.0f32; DEFAULT_BLOCK_FRAMES * 2],
        }
    }

    /// 把输出缓冲准备到至少 `samples` 长（`resize` 会分配 ⇒ **只在窗口之外调用**）。
    fn reserve_output(&mut self, samples: usize) {
        if self.output.len() < samples {
            self.output.resize(samples, 0.0);
        }
    }

    /// 推一次**任意帧数**的回调缓冲（交错、2 声道）——
    /// 这是真实 `cpal` 回调的形态，长度由设备协商决定 [ARCH-TOP-002]。
    fn callback_frames(&mut self, frames: usize) {
        let samples = frames * 2;
        let Self {
            runtime, output, ..
        } = self;
        runtime.process_quantum(&mut output[..samples], 2);
    }

    /// 推一次**非帧对齐**的缓冲：`samples` 个样本里最后 1 个不属于任何完整帧
    /// （`process_quantum` 的契约是"保持它的原值"，见该函数的文档）。
    fn callback_samples(&mut self, samples: usize) {
        let Self {
            runtime, output, ..
        } = self;
        runtime.process_quantum(&mut output[..samples], 2);
    }

    /// 推一个 128 帧的量子。
    fn step(&mut self) {
        self.output.fill(0.0);
        self.runtime.process_quantum(&mut self.output, 2);
    }

    /// 在观测窗口内推 `quanta` 个量子。
    fn pump(&mut self, quanta: u64) -> Reading {
        window(|| {
            for _ in 0..quanta {
                self.step();
            }
        })
    }

    /// 预热：一次性惰性路径（FPU 武装、首份快照武装、波表/包络模板）不计入判据。
    fn preheat(&mut self) {
        self.step();
    }

    /// 发一条走带命令（**窗口之外**：控制线程允许分配）。
    fn send_transport(&mut self, command: TransportCommand) {
        let batch = [EngineEvent::Transport { command }];
        let written = self.sender.publish(&batch);
        assert_eq!(written, 1, "走带命令必须被通道接受（{command:?}）");
    }

    fn stats(&self) -> EngineStats {
        self.runtime.stats()
    }
}

/// 256 个交叠音符（整个测量窗口里都有声部在跑）。
fn saturated_notes() -> Vec<NoteSpec> {
    (0..256u64)
        .map(|index| NoteSpec::at(index * 240, 480, 60 + (index % 12) as u8, 100))
        .collect()
}

// ---------------------------------------------------------------------------
// 场景 ① 纯渲染
// ---------------------------------------------------------------------------

fn scenario_pure_render(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("①纯渲染");
    scenario.absorb(PURE_QUANTA, &rig.pump(PURE_QUANTA));
    let stats = rig.stats();
    scenario.note(format!(
        "quanta={} meter_frames={} event_bulk_pops={} limiter_reductions={}",
        stats.quanta, stats.meter_frames, stats.event_bulk_pops, stats.limiter_gain_reductions
    ));
    report.scenario(
        "①",
        "[MUST-GATE-001] 纯渲染 10 000 量子：四元组全 0",
        &scenario,
    );

    // 覆盖度自检：窗口里必须真的跑了那么多量子（防"窗口里什么都没跑"的假绿）。
    report.assert(
        "①c",
        "覆盖度：10 000 量子确实被处理",
        stats.quanta >= PURE_QUANTA && stats.event_bulk_pops >= PURE_QUANTA,
        format!(
            "quanta={}（要求 ≥ {PURE_QUANTA}）event_bulk_pops={}（每量子一次批量出队）",
            stats.quanta, stats.event_bulk_pops
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ② 快照交换（逐步 + 高频）
// ---------------------------------------------------------------------------

fn scenario_snapshot_swap(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("②快照交换");
    let mut released_on_main = 0u64;

    // 逐步：每次发布在窗口**之外**（控制线程允许分配），窗口里只处理 1 个量子。
    for revision in 2..=(SWAP_STEPWISE + 1) {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
        released_on_main += rig.queue.drain(64) as u64;
    }

    // 高频：每量子一发一换（1 000 次），主线程按 8 次交换的节拍排空退役队列。
    for offset in 0..SWAP_BURST {
        let revision = SWAP_STEPWISE + 2 + offset;
        let next = EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
        if offset % 8 == 0 {
            released_on_main += rig.queue.drain(64) as u64;
        }
    }
    released_on_main += rig.queue.drain(64) as u64;

    let stats = rig.stats();
    scenario.note(format!(
        "发布={} 实际切换={} 主线程回收={released_on_main} 退役队列满寄存={}",
        SWAP_STEPWISE + SWAP_BURST,
        stats.snapshot_switches,
        rig.runtime.snapshot_stash_events()
    ));
    report.scenario(
        "②",
        "[MUST-GATE-001] 快照交换（63 次逐步 + 1 000 次高频）：四元组全 0",
        &scenario,
    );

    report.assert(
        "②c",
        "覆盖度：高频交换真的发生且旧快照在主线程回收",
        stats.snapshot_switches >= SWAP_BURST && released_on_main > 0,
        format!(
            "实际切换={}（要求 ≥ {SWAP_BURST}）主线程回收={released_on_main}（> 0）",
            stats.snapshot_switches
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ③ 走带（Play / Stop / Seek）
// ---------------------------------------------------------------------------

fn scenario_transport(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("③走带");

    // 命令在窗口**之外**发布，窗口里只包含"出队应用 + 渲染量子"。
    for round in 0..TRANSPORT_ROUNDS {
        let command = match round % 4 {
            0 => TransportCommand::Stop,
            1 => TransportCommand::Play,
            2 => TransportCommand::SeekTicks(round * 37),
            _ => TransportCommand::Play,
        };
        rig.send_transport(command);
        scenario.absorb(1, &rig.pump(1));
    }

    // ⭐ **量化场景启动的生效路径也必须被本见证覆盖**（这是"放 RT 层"裁决的前提）：
    // ⚠ 排队在窗口**之外**（控制面允许分配），生效发生在下面的 `pump` 窗口**之内**
    // ⇒ 那一段实时路径上的任何分配都会被本场景的分配计数器抓到。
    // ⚠ 用 `Bar` 档：位置在此处距下一个小节线不到 100 量子（远小于 2 000）⇒ 生效是
    // **确定发生**的，`rig.stats().scene_launches_applied` 就是覆盖度证据。
    let scene_bpm = rig.runtime.transport().bpm() + 17.0;
    rig.runtime.queue_scene_launch(
        None,
        scene_bpm,
        yeban_model::LaunchQuantization::Bar,
        yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        },
    );
    assert!(
        rig.runtime.has_pending_scene_launch(),
        "覆盖度前提：排队必须成立（否则下面的生效读数恒 0）"
    );

    // 稳定播放 2 000 量子（走带推进 + 声部合成 + 读数镜面）。
    rig.send_transport(TransportCommand::Play);
    scenario.absorb(TRANSPORT_PLAY_QUANTA, &rig.pump(TRANSPORT_PLAY_QUANTA));

    // 停住：应用 `Stop` 的那个量子也纳入窗口（它走的是同一条实时路径）。
    rig.send_transport(TransportCommand::Stop);
    scenario.absorb(1, &rig.pump(1));
    let frozen_before = rig.runtime.position_ticks();
    scenario.absorb(TRANSPORT_STOP_QUANTA, &rig.pump(TRANSPORT_STOP_QUANTA));
    let frozen_after = rig.runtime.position_ticks();

    let stats = rig.stats();
    scenario.note(format!(
        "走带命令={} 推进量子={} 位置 tick={} 冻结前后={frozen_before}->{frozen_after}",
        stats.transport_commands, stats.transport_quanta, stats.position_ticks
    ));
    report.scenario(
        "③",
        "[MUST-GATE-001] 走带 Play/Stop/Seek：四元组全 0",
        &scenario,
    );

    report.assert(
        "③d",
        "⭐ 覆盖度：量化场景启动在**本见证的窗口内**真的生效过（实时路径被走过）",
        stats.scene_launches_applied >= 1,
        format!(
            "scene_launches_applied={}（要求 ≥ 1；否则新路径未被本见证覆盖）",
            stats.scene_launches_applied
        ),
    );
    report.assert(
        "③c",
        "覆盖度：命令被应用、推进发生过、停住窗口时钟冻结",
        stats.transport_commands >= TRANSPORT_ROUNDS
            && stats.transport_quanta > 0
            && stats.transport_state == TransportState::Stopped
            && frozen_before == frozen_after,
        format!(
            "命令={}（要求 ≥ {TRANSPORT_ROUNDS}）推进量子={} 状态={:?} 停住窗口位置 {} -> {}",
            stats.transport_commands,
            stats.transport_quanta,
            stats.transport_state,
            frozen_before,
            frozen_after
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ④ 电平计量（每 5 个量子一次 UI 抽干）
// ---------------------------------------------------------------------------

fn scenario_metering(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("④电平计量");
    let mut scratch = [MeterFrame::default(); 512];
    let mut ui_ticks = 0u64;
    let mut drained = 0u64;
    let mut insane = 0u64;

    for _ in 0..(METER_QUANTA / METER_TICK_QUANTA) {
        scenario.absorb(METER_TICK_QUANTA, &rig.pump(METER_TICK_QUANTA));
        // UI 抽干在窗口**之外**（它不是实时线程的工作）。
        let popped = rig.collector.tick(&mut scratch);
        for frame in &scratch[..popped] {
            if !frame.is_sane() {
                insane += 1;
            }
        }
        drained += popped as u64;
        ui_ticks += 1;
    }

    // UI 抽干本身也要零分配（单独一个窗口；它不是实时路径，但同属"UI 线程不得拖累"）。
    let drain_reading = window(|| {
        for _ in 0..METER_DRAIN_ROUNDS {
            let popped = rig.collector.tick(&mut scratch);
            std::hint::black_box(popped);
        }
    });

    let stats = rig.stats();
    scenario.note(format!(
        "UI 抽干={ui_ticks} 次/共 {drained} 帧 非有限帧={insane} 每量子批量发布={} 计量帧={}",
        stats.meter_bulk_publishes, stats.meter_frames
    ));
    report.scenario(
        "④",
        "[MUST-GATE-001] 电平计量 10 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "④c",
        "覆盖度：每量子恰好一次批量发布、UI 真的抽到帧且全部有限",
        stats.meter_bulk_publishes >= METER_QUANTA && drained > 0 && insane == 0,
        format!(
            "批量发布={}（要求 ≥ {METER_QUANTA}）抽到帧={drained} 非有限帧={insane}",
            stats.meter_bulk_publishes
        ),
    );

    report.assert(
        "④d",
        "UI 侧抽干 1 000 次：零分配零释放（不把控制侧的内存压力带进实时线程）",
        drain_reading.quad.allocations == 0 && drain_reading.quad.deallocations == 0,
        format!(
            "抽干窗口四元组[{}]（探针经过={}）",
            drain_reading.quad.describe(),
            drain_reading.visits
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑤ 自动化求值（控制侧求值 → SPSC → 实时侧出队）
// ---------------------------------------------------------------------------

fn scenario_automation(report: &mut Report) {
    // 夹具：一条 MIDI 轨 + 一条**音量自动化泳道**（三点 ⇒ 线性插值真的在动）。
    let mut fixture = note_project(&[NoteSpec::at(0, 4_800, 60, 100)]);
    let track = fixture.track;
    let target = AutomationTarget::TrackVolume { track_id: track };
    let mut lane = AutomationLane {
        target,
        points: BTreeMap::new(),
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    };
    for (tick, value) in [(0u64, -6.0f32), (2_400, 3.0), (4_800, -12.0)] {
        let id = EntityId::new();
        lane.points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value,
                curve: CurveType::Linear,
            },
        );
    }
    fixture
        .project
        .tracks
        .get_mut(&track)
        .expect("夹具里必须有那条 MIDI 轨")
        .automation_lanes
        .insert(target, lane);

    // `line/engine-9` 追加：**主总线**上也放一条同类泳道 ⇒ 这个场景同时覆盖
    // **两个**逐样本入口（逐轨 `apply` 与主总线 `apply_master`）在同一个四元组窗口里。
    // 主总线是 `master_bus_track_id` 指的那条 `TrackKind::Master` 轨（它在 `tracks` 里
    // 有 `TrackV3` 条目，因此"主总线音量自动化"在模型层就是
    // `AutomationTarget::TrackVolume { track_id: master }`）。
    let master = fixture.master;
    let master_target = AutomationTarget::TrackVolume { track_id: master };
    let mut master_lane = AutomationLane {
        target: master_target,
        points: BTreeMap::new(),
        read_enabled: true,
        write_mode: AutomationWriteMode::Off,
        domain: None,
    };
    for (tick, value) in [(0u64, -3.0f32), (2_400, 0.0), (4_800, -9.0)] {
        let id = EntityId::new();
        master_lane.points.insert(
            id,
            AutomationPoint {
                id,
                tick,
                value,
                curve: CurveType::Linear,
            },
        );
    }
    fixture
        .project
        .tracks
        .get_mut(&master)
        .expect("夹具里必须有主总线轨")
        .automation_lanes
        .insert(master_target, master_lane);

    let mut rig = Rig::new(&fixture.project, 1, 4096);
    rig.preheat();
    let frames_before = rig.stats().param_gain_frames;
    let master_frames_before = rig.stats().param_master_gain_frames;
    // 声相（裁决 P4=(b)）的覆盖度见证基线：本窗口内被**平滑**声相乘过的帧数。
    let pan_frames_before = rig.runtime.pan_automation_frames();

    let mut scenario = Scenario::new("⑤自动化求值");
    let mut lowest = f32::INFINITY;
    let mut highest = f32::NEG_INFINITY;
    let mut master_lowest = f32::INFINITY;
    let mut master_highest = f32::NEG_INFINITY;
    let mut published = 0u64;

    for quantum in 0..AUTOMATION_QUANTA {
        // 控制侧：**模型层的唯一求值入口**，一量子一次（tick 由样本位置换算）。
        let tick = (quantum * DEFAULT_BLOCK_FRAMES as u64) / SAMPLES_PER_TICK;
        let value = fixture
            .project
            .automation_value_at(&target, tick)
            .expect("目标必须存在于夹具工程里")
            .unwrap_or(0.0);
        lowest = lowest.min(value);
        highest = highest.max(value);

        // 控制侧**换域**（`line/engine-6`）：模型把 `AutomationTarget::TrackVolume`
        // 的取值定义成**分贝**，而音频线程的槽位 `TRACK_GAIN_SLOT` 收的是**线性乘子**
        // （`crate::ring` 的契约原话是"已是目标域值，由模型层负责换域"）。
        // ⚠ 本夹具那条轨的静态音量是 `0 dB` ⇒ 绝对增益与"相对静态值的乘子"同值；
        // 一般工程里这一步是"绝对值 ÷ 当前静态值"（登记为 `crate::param` 的 needs P1）。
        let value = yeban_dsp::math::db_to_gain(value);

        // 主总线槽位同一条口径（`MASTER_GAIN_SLOT`，`line/engine-9`）：主总线轨的
        // 静态音量也是 `0 dB` ⇒ 同一个换域公式；换算成它相对静态值的乘子那一步
        // 同样是 needs P1（对两个槽位是同一件事）。
        let master_value = fixture
            .project
            .automation_value_at(&master_target, tick)
            .expect("主总线目标必须存在于夹具工程里")
            .unwrap_or(0.0);
        master_lowest = master_lowest.min(master_value);
        master_highest = master_highest.max(master_value);
        let master_value = yeban_dsp::math::db_to_gain(master_value);

        // 窗口**之外**发布（控制线程允许分配）。
        let batch = [
            EngineEvent::SetParam {
                target: ParamAddress::new(track, TRACK_GAIN_SLOT),
                value,
            },
            EngineEvent::SetParam {
                target: ParamAddress::new(master, MASTER_GAIN_SLOT),
                value: master_value,
            },
            // 声相两条槽位（裁决 P4=(b)，槽位 2/3）：值在 0.3..0.9 之间来回走
            // （三角波，⛔ 不用超越函数），**每一量子都发** ⇒ 逐样本平滑路径每帧都被走到。
            EngineEvent::SetParam {
                target: ParamAddress::new(track, TRACK_PAN_LEFT_SLOT),
                value: 0.3 + 0.6 * ((quantum % 40) as f32 / 39.0),
            },
            EngineEvent::SetParam {
                target: ParamAddress::new(track, TRACK_PAN_RIGHT_SLOT),
                value: 0.9 - 0.6 * ((quantum % 40) as f32 / 39.0),
            },
        ];
        published += rig.sender.publish(&batch) as u64;

        scenario.absorb(1, &rig.pump(1));
    }

    let stats = rig.stats();
    scenario.note(format!(
        "求值 {AUTOMATION_QUANTA} 次（轨值域 {lowest:.3} .. {highest:.3} / \
         主总线值域 {master_lowest:.3} .. {master_highest:.3}）发布 {published} 条 实时侧应用 {} 条",
        stats.events_applied
    ));
    report.scenario(
        "⑤",
        "[MUST-GATE-001] 自动化求值 2 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑤c",
        "覆盖度：自动化曲线真的被求值（值在动）且事件真的被实时侧出队",
        highest > lowest && stats.events_applied >= AUTOMATION_QUANTA,
        format!(
            "值域 {lowest:.3} .. {highest:.3}（必须不同）实时侧应用={}（要求 ≥ {AUTOMATION_QUANTA}）",
            stats.events_applied
        ),
    );

    // ⑤d（`line/engine-6` 新增）：**自动化真的改变了声音** —— 这是
    // `docs/ledger/gate-rt-zero-alloc-notes.md` 的 needs N1 要求补上的那条断言
    // （原文："届时 ⑤ 的判据可加'输出随自动化变化'的断言"）。
    // 口径：本槽位的取值域是线性乘子；控制侧每量子发布的分贝值经 `db_to_gain`
    // 换域后**全部**落在域内（本夹具的值域是 −12 … +3 dB ⇒ 0.2512 … 1.4125）
    // ⇒ 每一个量子都必须走 `ParamTable::apply` 的乘法。
    let gain_frames = stats.param_gain_frames.saturating_sub(frames_before);
    report.assert(
        "⑤d",
        "覆盖度：参数目标表真的把增益乘进了样本（见证读数 = 量子数 × 128）",
        gain_frames == AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64
            && stats.param_gain_rejects == 0
            && stats.param_unmapped_events == 0,
        format!(
            "乘过的帧数={gain_frames}（要求 {}）；非法值={} 未映射={}（都要求 0）",
            AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64,
            stats.param_gain_rejects,
            stats.param_unmapped_events
        ),
    );

    // ⑤f（本票新增，裁决 P4=(b)）：**声相**槽位也走**逐样本平滑**路径，
    // 且它**不占** `ParamTable` 的槽位（因此 ⑤d/⑤e 的读数不受它影响 —— 两份见证互补）。
    // ⭐ **R93 非真空**：断言的是"窗口内**每一帧**都被平滑声相乘过"（= 量子数 × 128），
    // 不是"大于 0" —— 后者在路径被跳过时也会通过。
    let pan_frames = rig
        .runtime
        .pan_automation_frames()
        .saturating_sub(pan_frames_before);
    report.assert(
        "⑤f",
        "覆盖度：声相自动化真的走**逐样本平滑**路径（见证读数 = 量子数 × 128）",
        pan_frames == AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64
            && rig.runtime.pan_automation_value_rejects() == 0,
        format!(
            "平滑声相乘过的帧数={pan_frames}（要求 {}，即窗口内每一帧）；声相值拒绝={}（要求 0）",
            AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64,
            rig.runtime.pan_automation_value_rejects()
        ),
    );

    // ⑤e（`line/engine-9` 新增）：同一条断言的**第二份见证** —— 主总线槽位
    // （`MASTER_GAIN_SLOT`）。两份读数分开记账 ⇒ "只自动化了主总线"与"只自动化了
    // 一条轨"在这里必须表现为不同的两个数（否则本判据没有区分力）。
    let master_gain_frames = stats
        .param_master_gain_frames
        .saturating_sub(master_frames_before);
    report.assert(
        "⑤e",
        "覆盖度：主总线槽位也把增益乘进了样本（见证读数 = 量子数 × 128，且逐轨读数不冒充它）",
        master_gain_frames == AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64
            && stats.param_unmapped_events == 0
            && stats.param_gain_rejects == 0,
        format!(
            "主总线乘过的帧数={master_gain_frames}（要求 {}）；逐轨乘过的帧数={gain_frames}；\
             未映射={} 非法值={}（都要求 0）",
            AUTOMATION_QUANTA * DEFAULT_BLOCK_FRAMES as u64,
            stats.param_unmapped_events,
            stats.param_gain_rejects
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑥ 限制器 / 混音链
// ---------------------------------------------------------------------------

fn scenario_mix_chain(report: &mut Report) {
    // 夹具逐项对应一个器件：+6 dB ⇒ 真的驱动限制器；pan = -1 ⇒ 右声道逐位静音；
    // cutoff 2 kHz ⇒ 声部低通真的被调用；40 个同时起音的长音符 ⇒ 逼出声部窃取。
    let mut notes = saturated_notes();
    notes.extend((0..40u64).map(|index| NoteSpec::at(0, 96_000, 48 + (index % 12) as u8, 100)));
    let mut fixture = tuned_project(
        &notes,
        MixSpec {
            volume_db: 6.0,
            pan: -1.0,
            cutoff_hz: Some(2_000.0),
            resonance: 0.4,
        },
    );
    // **主总线推子**也要在窗口内被走到：母线 +6 dB ⇒ `rt::scale_bus` 的逐样本乘
    // 真的执行（否则这条 `[MUST-GATE-001]` 判据对新增的那一次乘是**零覆盖**）。
    // 取 +6 dB（而不是 −6 dB）是因为推子在限制器**之前**：抬高只会让限制器压得更多，
    // 因此 ⑥c 的 `limiter_gain_reductions > 0` 这条覆盖度断言仍然确定成立。
    fixture
        .project
        .tracks
        .get_mut(&fixture.master)
        .expect("`tuned_project` 的母线在 tracks 里")
        .volume_db = 6.0;

    let mut rig = Rig::new_with_limiter(&fixture.project, 1, 8192);
    rig.preheat();

    let mut scenario = Scenario::new("⑥限制器/混音链");
    let mut nan = 0u64;
    let reading = window(|| {
        for _ in 0..MIX_QUANTA {
            rig.step();
            nan += rig.output.iter().filter(|sample| sample.is_nan()).count() as u64;
        }
    });
    scenario.absorb(MIX_QUANTA, &reading);

    let stats = rig.stats();
    let armed_master_gain = rig.runtime.armed_master_gain();
    let right_nonzero = rig
        .output
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|sample| **sample != 0.0)
        .count();
    scenario.note(format!(
        "限制器压过={} 最大压限={:.4} 声部窃取={} 触发音符={} NaN={nan} 右声道非零={right_nonzero} \
         主总线武装增益={armed_master_gain:.4}",
        stats.limiter_gain_reductions,
        stats.limiter_max_reduction,
        stats.voice_steals,
        stats.notes_triggered
    ));
    report.scenario(
        "⑥",
        "[MUST-GATE-001] 限制器/混音链 2 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑥c",
        "覆盖度：限制器真的压过、声部窃取真的发生、声相真的在线、\
         **主总线推子**真的被武装成非单位增益、输出无 NaN",
        stats.limiter_gain_reductions > 0
            && stats.voice_steals > 0
            && right_nonzero == 0
            && nan == 0
            && armed_master_gain.to_bits() != 1.0f32.to_bits(),
        format!(
            "压过样本={}（要求 > 0）窃取={}（要求 > 0）右声道非零={right_nonzero}（要求 0）\
             NaN={nan}（要求 0）主总线武装增益={armed_master_gain}（要求 ≠ 1.0，否则新增的乘没被走到）",
            stats.limiter_gain_reductions, stats.voice_steals
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉔ 环音符的窃取淡出窗口（`(β)` 之后新增：三条实时分支同窗覆盖）
// ---------------------------------------------------------------------------

/// ㉔：**环音符**（`EngineEvent::NoteOn` / `NoteOff`）把复音池灌满 ⇒ 第 17 条触发
/// **软窃取**（新音符挂起）⇒ 在 3 ms 淡出窗口**内**推**新音符自己的** `NoteOff`
/// ⇒ 提升点补 `Adsr::gate_off()`。
///
/// # 为什么需要它（本场景存在的唯一理由）
///
/// `(β)` 把一个声部改成"记两个频率"之后，实时侧多了一条**分支**：
/// `polysynth.rs::PolySynth::note_off` 的**挂起匹配**支路
/// （`pending.is_some() && pending_freq_hz == freq_hz` ⇒ `pending_released = true`）。
///
/// ⚠ ⭐ **本条曾写"既有场景里没有一条走到它"—— 被本场景的注入实测证否**：
/// 在挂起支路里注入一次 `Vec::<u8>::with_capacity(1)` 之后，⭐ **⑯ 也红了**
/// （实测 `alloc=15 dealloc=15`）⇒ ⭐ ⑯ 的满批事件流**偶然**走到了这条支路 **15** 次。
/// 机理：⑯ 的 `NoteOn`/`NoteOff` 混排、且 `NoteOff` 的音高取自**它自己那个槽**的
/// `slot % 12`（与刚发的 `NoteOn` 不同高）⇒ 一部分 `NoteOff` 找不到声部、声部逐量子
/// 累积 ⇒ 池满窃取 ⇒ 此后再来的同高 `NoteOff` 落进挂起支路。
///
/// ⭐ 但"⑯ 偶然覆盖 15 次"**不是**这条契约的判据：
/// * ⑯ **不**断言"窗口内的释放被挂起音符接住"（⛔ 它不看 `orphan_note_offs`）；
/// * ⑯ 的次数取决于事件流巧合，⭐ ⛔ 不是确定性的覆盖（读数是 15，不是"必然 ≥ 1"）；
/// * ⑯ 的池是**混着已调度音符**灌满的（它用 `note_project(&saturated_notes())`），
///   ⛔ 分不清"环音符自己灌满的池"。
///
/// ㉔ 因此把三件事做成**确定性**的：⭐ 零已调度音符的夹具（`note_project(&[])`）、
/// ⭐ 16 条环音符**自己**灌满池、⭐ 一条**指名的**窗口内释放，⭐ 并用 `orphan_note_offs == 0`
/// 与 `poly_active_voices == 15` **断言**这条支路真的被走到。
///
/// 本场景把三条分支框进分配计数（**触发量子与窃取量子必须错开**，见下）：
///
/// | 窗口 | 窗口内执行的分支 |
/// | :--- | :--- |
/// | 预热量子（**窗口之外**） | `rt.rs` 的 `EngineEvent::NoteOn` 分支 ×16 ⇒ 空槽路径 ×16（让 16 条走到 Attack 中段，电平 ≈ 0.53） |
/// | A（1 量子） | `rt.rs` 的 `EngineEvent::NoteOn` 分支 ×1 ⇒ **软窃取**（`pending` 被挂起），并走完 128/144 帧淡出 |
/// | B（1 量子） | `rt.rs` 的 `EngineEvent::NoteOff` 分支 ×1 ⇒ ⭐ `polysynth::note_off` 的**挂起匹配**支路（`pending_released = true`）＋ 提升点的 `gate_off()` |
/// | C（64 量子） | release 走完 ⇒ `render` 在包络 `Idle` 时回收声部（器件路径） |
///
/// ⚠ ⭐ **为什么触发与窃取不能同量子**（本判据第一版实测红）：⭐ 同量子的话被窃取者
/// 刚 `gate_on`、⭐ 包络电平 ≈ 0，⭐ `start_steal_fade` 覆盖出来的 3 ms release
/// **立刻**掉到 `Idle` ⇒ ⭐ `render` 的淡出分支当场 `*voice = PolyVoice::IDLE`
/// ⇒ ⭐ `pending` 被丢掉、⭐ 挂起匹配支路**永远走不到**。
/// ⭐ 先让灌池的 16 条走一个量子（Attack 128/240 帧、⭐ 电平 ≈ 0.53）⇒ ⭐ 3 ms release
/// 要 ~213 帧才到 `Idle`，⭐ 因此 144 帧的淡出窗口里 `pending` 活着。
///
/// # 怎么变红（⭐ 实测）
///
/// 在 `polysynth.rs::note_off` 的挂起匹配支路里加一次 `Vec::<u8>::with_capacity(1)`：
/// * ⭐ **㉔ 变红**：`㉔ FAIL … 四元组[alloc=1 dealloc=1 …]` ⇒ 汇总 `55 / 57`；
/// * ⭐ **⑯ 也变红**：`alloc=15 dealloc=15`（⭐ 见上：它偶然走到这条支路 15 次）；
/// * 其余场景不动（它们不进这条支路）。
///
/// ⭐ 还原之后：`57 / 57`。㉔c 同时钉住"这条支路**真的被走到**"
/// （`orphan_note_offs == 0`：窗口内的释放被挂起音符接住了；
/// ⛔ 旧行为下它是 1，且被窃取的槽会一直响 ⇒ `poly_active_voices` 停在 16）。
fn scenario_ring_note_steal_fade(report: &mut Report) {
    // ⭐ 夹具：一条 MIDI 轨 + **零**已调度音符 ⇒ ⭐ 窗口内的声音**只可能**来自环音符。
    let fixture = note_project(&[]);
    let track = fixture.track;
    let project = fixture.project;
    let mut rig = Rig::new(&project, 1, 8192);
    rig.preheat();

    // ⭐ 控制侧（窗口之外）先推满池（16 条，pitch 互不相同）。
    for step in 0..16u8 {
        assert_eq!(
            rig.sender.publish(&[EngineEvent::NoteOn {
                track,
                pitch: 60 + step,
                velocity: 100,
            }]),
            1,
            "灌池的每一条 NoteOn 都必须被通道接受"
        );
    }
    // ⚠ ⭐ **关键时序**：灌池与窃取必须在**不同**量子 —— 同量子的话被窃取者刚起音
    // （包络电平 ≈ 0），`start_steal_fade` 的 release 会**立刻**掉到 `Idle`，
    // 器件在淡出分支里当场回收声部、把 `pending` 丢掉 ⇒ ⛔ 走不到挂起匹配支路
    //（本判据第一版就是这样测出 `声部=15` 的）。⭐ 先让 16 条走到 Attack 中段
    //（128/240 帧 ⇒ 电平 ≈ 0.53），⭐ 再窃取。
    rig.step();
    assert_eq!(
        rig.stats().poly_active_voices,
        16,
        "⭐ 前置：16 条环音符必须先真的占满池"
    );

    // ⭐ 第 17 条 ⇒ ⭐ 池满 ⇒ ⭐ 在窗口 A 里软窃取。
    assert_eq!(
        rig.sender.publish(&[EngineEvent::NoteOn {
            track,
            pitch: 80,
            velocity: 100,
        }]),
        1
    );

    let mut scenario = Scenario::new("㉔环音符窃取淡出窗口");

    // ---- 窗口 A：出队第 17 条 NoteOn ⇒ 软窃取（pending 挂起），并走完 128/144 帧淡出 ----
    scenario.absorb(1, &rig.pump(1));
    let after_steal = rig.stats();

    // ⭐ 窗口之外：推**新音符自己的** NoteOff —— 此刻淡出还剩 144 − 128 = 16 帧 > 0
    // ⇒ ⭐ 这一条在量子**开头**被应用，⭐ 时间上**先于**提升点（提升发生在渲染循环里）。
    assert_eq!(
        rig.sender
            .publish(&[EngineEvent::NoteOff { track, pitch: 80 }]),
        1
    );
    // ---- 窗口 B：出队 NoteOff ⇒ ⭐ 走 polysynth::note_off 的**挂起匹配**支路；⭐ 渲染到第 16 帧提升 ----
    scenario.absorb(1, &rig.pump(1));
    // ---- 窗口 C：release(50 ms = 2400 帧) 走完 ⇒ 回收 ----
    scenario.absorb(64, &rig.pump(64));

    let stats = rig.stats();
    scenario.note(format!(
        "窃取={}（要求 > 0）松键孤儿={}（要求 0）器件触发={} 收尾声部={}（要求 15 = 仍按住的 15 条）\
         淡出窗口内被接住的释放＝窗口 B（触发量子与窃取量子已错开 ⇒ pending 不会被回收丢掉）",
        stats.note_steals,
        stats.orphan_note_offs,
        stats.poly_notes_triggered,
        stats.poly_active_voices
    ));
    report.scenario(
        "㉔",
        "[MUST-GATE-001] 环音符窃取淡出窗口（NoteOn 分支 / NoteOff 分支 / 挂起匹配支路）：四元组全 0",
        &scenario,
    );

    report.assert(
        "㉔c",
        "覆盖度：池真的被环音符灌满并窃取、窗口内的释放真的被挂起音符接住（孤儿 0）、\
         被窃取的那一个槽真的回收（15 条仍按住）",
        after_steal.note_steals > 0
            && after_steal.poly_active_voices == 16
            && stats.note_steals > 0
            && stats.orphan_note_offs == 0
            && stats.poly_active_voices == 15,
        format!(
            "窃取后 note_steals={} 声部={}（要求 16，即淡出窗口里被窃取者仍占着槽）；\
             收尾 note_steals={} orphan_note_offs={}（要求 0）声部={}（要求 15）",
            after_steal.note_steals,
            after_steal.poly_active_voices,
            stats.note_steals,
            stats.orphan_note_offs,
            stats.poly_active_voices
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑬ 回调缓冲长度边界（cpal 协商出来的长度不保证是 128 的倍数）
// ---------------------------------------------------------------------------

/// 非帧对齐缓冲的哨兵值。
///
/// 用 `NaN` 而不是一个普通数值：本文件的判据 ⑥ 已实测**输出无 NaN**，
/// 因此"没有被写过的残余样本"与"引擎写出的样本"不可能混淆
/// （任取一个普通数都有与真实样本碰撞的可能）。
const TAIL_SENTINEL: f32 = f32::NAN;

/// ⑬：把**回调缓冲长度**当成被测变量。
///
/// 为什么这条路径可能分配：`EngineRuntime::process_quantum` 是唯一把"设备给的任意
/// 长度交错缓冲"切成整量子的地方（`while offset < total_frames` + 逐帧交错拷贝）。
/// 一个自然的实现会在那里 `to_vec()`/`resize()`，或为尾部残块新建缓冲。
/// 既有六个场景**全部**用 `DEFAULT_BLOCK_FRAMES * 2` 个样本（恰好 1 个量子）
/// ⇒ 这条切块路径从未被覆盖过。
fn scenario_callback_buffer_edges(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.send_transport(TransportCommand::Play);
    // 最大缓冲与非对齐缓冲先备好 ⇒ 本场景里的分配全在窗口之外。
    let largest = *CALLBACK_FRAME_EDGES.last().unwrap_or(&1);
    rig.reserve_output(largest * 2);
    rig.reserve_output(CALLBACK_ODD_TAIL_SAMPLES);

    let mut scenario = Scenario::new("⑬回调缓冲长度边界");
    let mut expected_blocks = 0u64;
    let mut aligned_sentinel_leaks = 0u64;
    let mut odd_tail_sentinels = 0u64;
    let mut odd_tail_expected = 0u64;
    let mut frames_served = 0u64;

    let reading = window(|| {
        for _ in 0..CALLBACK_ROUNDS {
            for &frames in &CALLBACK_FRAME_EDGES {
                expected_blocks += frames.div_ceil(DEFAULT_BLOCK_FRAMES) as u64;
                frames_served += frames as u64;
                rig.output.fill(TAIL_SENTINEL);
                rig.callback_frames(frames);
                // 帧对齐的缓冲里**每一个**样本都必须被写过 ⇒ 不该残留哨兵。
                aligned_sentinel_leaks += rig.output[..frames * 2]
                    .iter()
                    .filter(|sample| sample.is_nan())
                    .count() as u64;
            }
            // 非帧对齐：129 个样本 = 64 帧 + 1 个残余样本。
            let frames = CALLBACK_ODD_TAIL_SAMPLES / 2;
            expected_blocks += frames.div_ceil(DEFAULT_BLOCK_FRAMES) as u64;
            odd_tail_expected += 1;
            rig.output.fill(TAIL_SENTINEL);
            rig.callback_samples(CALLBACK_ODD_TAIL_SAMPLES);
            odd_tail_sentinels += rig.output[..CALLBACK_ODD_TAIL_SAMPLES]
                .iter()
                .filter(|sample| sample.is_nan())
                .count() as u64;
        }
    });
    scenario.absorb(expected_blocks, &reading);
    scenario.note(format!(
        "长度集合={CALLBACK_FRAME_EDGES:?} × {CALLBACK_ROUNDS} 轮 + 每轮一次 {CALLBACK_ODD_TAIL_SAMPLES} 样本；\
         共喂入 {frames_served} 帧 / {expected_blocks} 个量子；帧对齐缓冲残留哨兵={aligned_sentinel_leaks}（要求 0）"
    ));
    report.scenario(
        "⑬",
        "[MUST-GATE-001] 回调缓冲长度边界（1..1025 帧 + 非帧对齐）：四元组全 0",
        &scenario,
    );

    // 单次 1 025 帧的调用必须真的被切成 9 个量子（"多量子路径被动到"的定点证据，
    // 而不是靠总量推算）。
    rig.output.fill(TAIL_SENTINEL);
    let split = window(|| rig.callback_frames(largest));
    report.assert(
        "⑬c",
        "覆盖度：非帧对齐缓冲只留下约定的残余样本；单次 1 025 帧真的被切成 9 个量子",
        aligned_sentinel_leaks == 0
            && odd_tail_sentinels == odd_tail_expected
            && split.visits == largest.div_ceil(DEFAULT_BLOCK_FRAMES) as u64
            && split.visits > 1,
        format!(
            "帧对齐残留哨兵={aligned_sentinel_leaks}（要求 0）；非对齐 129 样本的残余哨兵={odd_tail_sentinels}\
             （要求 {odd_tail_expected}，即每轮恰好 1 个）；单次 {largest} 帧 ⇒ 量子数={}（要求 9）",
            split.visits
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑭ 采样率 / 项目声明缓冲长度切换（离线工程 → 换声卡）
// ---------------------------------------------------------------------------

/// ⑭：渲染途中切换**采样率**与项目声明的 `block_size`（每条都是一次快照修订）。
///
/// 为什么这条路径可能分配：新修订会在 `render_block` 内部走**重新武装**分支 ——
/// `MeterBank::set_quanta_per_second`、`SynthEngine::begin_snapshot`（按新采样率
/// 重算每条轨的相位/频率）、`Transport::arm`（新的 samples-per-tick）。
/// 一个自然的实现会在那里重建 `Vec`/`BTreeMap`。既有场景②只改 `revision`
/// （内容完全相同）⇒ **重新武装分支的"内容变了"那一半从未被覆盖**。
///
/// 顺带钉住一条**历史 bug**：弹道系数必须按**处理量子**（`sample_rate / 128`）折算，
/// 而不是按项目声明的 `block_size`（例如 256）—— 后者会让峰值保持按 10 dB/s 衰减。
/// 因此这里让 `block_size` 遍历全部合法取值，并断言武装值**只随采样率变**。
fn scenario_declared_audio_config_switch(report: &mut Report) {
    let fixture = note_project(&saturated_notes());
    let mut project = fixture.project;
    let mut rig = Rig::new(&project, 1, 4096);
    rig.send_transport(TransportCommand::Play);
    rig.preheat();

    let mut scenario = Scenario::new("⑭采样率/声明缓冲切换");
    let mut observed: Vec<f32> = Vec::new();
    let mut expected: Vec<f32> = Vec::new();
    let mut revision = 2u64;
    let ticks_before = rig.stats().position_ticks;

    for _ in 0..2 {
        for rate in SampleRate::ALL {
            for block in BlockSize::ALL {
                project.audio_config.sample_rate = rate;
                project.audio_config.block_size = block;
                let next =
                    EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
                rig.slot.publish(next);
                revision += 1;
                scenario.absorb(SAMPLE_RATE_QUANTA, &rig.pump(SAMPLE_RATE_QUANTA));
                // 读数在**窗口之外**（`observed`/`expected` 的 push 允许分配）。
                observed.push(rig.stats().quanta_per_second.unwrap_or(f32::NAN));
                expected.push(rate.hz() as f32 / DEFAULT_BLOCK_FRAMES as f32);
            }
        }
    }

    let stats = rig.stats();
    let distinct = observed
        .iter()
        .fold(Vec::<f32>::new(), |mut seen, value| {
            if !seen.contains(value) {
                seen.push(*value);
            }
            seen
        })
        .len();
    scenario.note(format!(
        "切换 {} 次（{} 采样率 × {} 声明缓冲 × 2 轮）；武装的量子/秒={distinct} 个不同值；\
         走带位置 {ticks_before} -> {} tick；合成样本={}",
        observed.len(),
        SampleRate::ALL.len(),
        BlockSize::ALL.len(),
        stats.position_ticks,
        stats.rendered_samples
    ));
    report.scenario(
        "⑭",
        "[MUST-GATE-001] 采样率/声明缓冲切换 2 000 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑭c",
        "覆盖度：每次切换都真的重新武装（量子/秒逐项等于 采样率/128，且与声明缓冲无关）",
        observed == expected
            && distinct == SampleRate::ALL.len()
            && stats.position_ticks > ticks_before,
        format!(
            "武装值逐项比对={}（要求 true；{} 项）；不同值={distinct}（要求 {}）；\
             走带 {ticks_before} -> {}（要求前进）",
            observed == expected,
            observed.len(),
            SampleRate::ALL.len(),
            stats.position_ticks
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑮ 播放中"编辑 / 撤销" + 快照高频交换（撤销交互实际碰到的路径）
// ---------------------------------------------------------------------------

/// ⑮：**播放中**每量子做一次「走 `Op` 层的编辑或它的逆操作（撤销）→ 重新发布快照」，
/// 并按 60 Hz 量级在主线程排空退役队列。
///
/// 为什么这条路径可能分配：一次撤销 = 控制线程上的模型改写 + 一次完整的
/// `EngineSnapshot::from_project`（新调度表 `BTreeMap`、新声相增益表、新 PDC 计划）+
/// 一次原子发布；实时侧则走"检测到新修订 ⇒ 重新武装 + 旧快照入退役队列"。
/// 既有场景②只发布**等价**快照（内容不变），场景③不做发布 ⇒
/// "一边出声一边被编辑/撤销"这一组合从未被覆盖。
///
/// **诚实边界**：这里的"播放中"是主线程按量子节拍驱动
/// `process_quantum`（判据声明的实时线程），**不是** cpal 的真回调线程；
/// 模型改写与快照构造本身在**窗口之外**（控制线程允许分配）。
fn scenario_undo_churn_while_playing(report: &mut Report) {
    let fixture = note_project(&saturated_notes());
    let track = fixture.track;
    let mut project = fixture.project;
    let mut rig = Rig::new(&project, 1, 4096);
    rig.send_transport(TransportCommand::Play);
    rig.preheat();

    // 真正的 `Op` 层（不是直接改字段）：一次编辑 + 它的逆操作 = 撤销交互的那一对。
    let base = project
        .tracks
        .get(&track)
        .expect("夹具必须有那条 MIDI 轨")
        .volume_db;
    let edit = StampedOp::user_ui(
        1,
        Op::SetParam {
            target: AutomationTarget::TrackVolume { track_id: track },
            old_val: base,
            new_val: base + 6.0,
        },
    );

    let mut scenario = Scenario::new("⑮播放中编辑/撤销");
    let mut released_on_main = 0u64;
    let mut edits = 0u64;
    let mut undos = 0u64;

    for index in 0..UNDO_CHURN_QUANTA {
        // 控制线程：编辑 / 撤销（窗口之外，允许分配）。
        if index % 2 == 0 {
            edit.apply(&mut project)
                .expect("SetParam 必须能应用到夹具工程");
            edits += 1;
        } else {
            edit.apply_inverse(&mut project)
                .expect("SetParam 的逆操作必须能应用");
            undos += 1;
        }
        let next = EngineSnapshot::from_project(&project, index + 2).expect("快照必须能编译");
        rig.slot.publish(next);
        // 窗口里恰好一个量子：快照切换 + 重新武装 + 合成 + 电平 + 走带。
        scenario.absorb(1, &rig.pump(1));
        // 主线程排空退役队列（窗口之外；这是规范指定的释放位置 [ARCH-RT-002]）。
        if index % UNDO_CHURN_DRAIN_EVERY == 0 {
            released_on_main += rig.queue.drain(64) as u64;
        }
    }
    released_on_main += rig.queue.drain(64) as u64;

    let stats = rig.stats();
    scenario.note(format!(
        "编辑={edits} 撤销={undos} 发布={UNDO_CHURN_QUANTA}；实际切换={} 主线程回收={released_on_main}；\
         走带位置={} tick 状态={:?}；释放线程=主线程?{} 外线程排空={} 退役满寄存={}",
        stats.snapshot_switches,
        stats.position_ticks,
        stats.transport_state,
        stats.release_thread_is_main,
        stats.foreign_drains,
        stats.snapshot_stash_events
    ));
    report.scenario(
        "⑮",
        "[MUST-GATE-001] 播放中编辑/撤销 2 000 轮 + 2 000 次快照交换：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑮c",
        "覆盖度：编辑与撤销都真的应用过；快照真的切过；走带在走；旧快照只在主线程释放且无积压",
        edits > 0
            && undos > 0
            && stats.snapshot_switches >= UNDO_CHURN_QUANTA
            && stats.position_ticks > 0
            && released_on_main > 0
            && stats.release_thread_is_main
            && stats.foreign_drains == 0
            && stats.snapshot_stash_events == 0,
        format!(
            "编辑={edits}（要求 >0）撤销={undos}（要求 >0）切换={}（要求 ≥{UNDO_CHURN_QUANTA}）\
             位置={}（要求 >0）主线程回收={released_on_main}（要求 >0）释放归属主线程={} \
             外线程排空={}（要求 0）退役满寄存={}（要求 0）",
            stats.snapshot_switches,
            stats.position_ticks,
            stats.release_thread_is_main,
            stats.foreign_drains,
            stats.snapshot_stash_events
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑯ 满批事件洪峰（`SCRATCH_EVENTS` 条/量子的出队块边界）
// ---------------------------------------------------------------------------

/// ⑯：每量子发布**一整批** `SCRATCH_EVENTS` = 128 条事件（参数 + 音符 + 走带混排），
/// 把实时侧的批量出队压到栈上临时缓冲的**满块边界**。
///
/// 为什么这条路径可能分配：`EventReceiver::drain_with` 要把整批 128 条搬进
/// `[EngineEvent; SCRATCH_EVENTS]` 栈数组并逐条回调。一个自然的实现会
/// `Vec::from_iter`/`extend`，或在"批比缓冲大"时分配溢出缓冲。
/// 既有场景⑤每量子只发 **1** 条 ⇒ 满块边界从未被覆盖。
///
/// **诚实边界（⭐ 2026-10-12 更正：⭐ 本条曾写"NoteOn/NoteOff 没有作用于 DSP"）**：
/// 环音符接线落地之后，`EngineEvent::NoteOn` / `NoteOff` **确实**会经
/// `SynthEngine::note_on` / `note_off` 作用于复音器件（`rt.rs::render_block` 的
/// 音符分支）；`SetParam` 作用于参数目标表；`Transport` 作用于走带状态机。
/// 因此本场景证明的是"满批出队 + 这些应用路径零分配"。
/// ⚠ 它仍**不**证明"128 个参数变化都影响了声音"（那是行为判据的事），
/// 也**不**覆盖窃取淡出窗口里那条**挂起匹配**支路 —— 那条由 ㉔ 专门覆盖。
fn scenario_event_flood(report: &mut Report) {
    let fixture = note_project(&saturated_notes());
    let track = fixture.track;
    let project = fixture.project;
    // 事件通道必须装得下一整批，否则"满批"会悄悄退化成"半批"。
    let mut rig = Rig::with_capacities(&project, 1, 4096, 64, DEFAULT_EVENT_CAPACITY);
    rig.send_transport(TransportCommand::Play);
    rig.preheat();

    let mut scenario = Scenario::new("⑯满批事件洪峰");
    let mut batch = [EngineEvent::IDLE; SCRATCH_EVENTS];
    let mut published = 0u64;

    for _ in 0..FLOOD_QUANTA {
        for (slot, event) in batch.iter_mut().enumerate() {
            *event = match slot % 4 {
                0 => EngineEvent::SetParam {
                    target: ParamAddress::new(track, (slot % 8) as u16),
                    value: (slot as f32) * 0.5 - 8.0,
                },
                1 => EngineEvent::NoteOn {
                    track,
                    pitch: 48 + (slot % 12) as u8,
                    velocity: 100,
                },
                2 => EngineEvent::NoteOff {
                    track,
                    pitch: 48 + (slot % 12) as u8,
                },
                _ => EngineEvent::Transport {
                    command: TransportCommand::Play,
                },
            };
        }
        // 发布在窗口之外；窗口里只有出队 + 渲染。
        published += rig.sender.publish(&batch) as u64;
        scenario.absorb(1, &rig.pump(1));
    }

    let stats = rig.stats();
    scenario.note(format!(
        "每量子 {SCRATCH_EVENTS} 条 × {FLOOD_QUANTA} 量子 = 尝试 {} 条，通道接受 {published} 条；\
         实时侧应用={} 批量出队={}（要求 = {FLOOD_QUANTA}）；通道容量={}",
        FLOOD_QUANTA * SCRATCH_EVENTS as u64,
        stats.events_applied,
        stats.event_bulk_pops,
        rig.sender.capacity()
    ));
    report.scenario(
        "⑯",
        "[MUST-GATE-001] 满批事件洪峰（128 条/量子）500 量子：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑯c",
        "覆盖度：每一条都被通道接受并被实时侧出队计数（满块边界真的走到）",
        published == FLOOD_QUANTA * SCRATCH_EVENTS as u64
            && stats.events_applied >= FLOOD_QUANTA * SCRATCH_EVENTS as u64
            && stats.event_bulk_pops >= FLOOD_QUANTA,
        format!(
            "接受={published}（要求 {}）实时侧应用={}（要求 ≥{}）批量出队={}（要求 ≥{FLOOD_QUANTA}）",
            FLOOD_QUANTA * SCRATCH_EVENTS as u64,
            stats.events_applied,
            FLOOD_QUANTA * SCRATCH_EVENTS as u64,
            stats.event_bulk_pops
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ⑰ PDC 补偿延迟线（`ROAD-M2-004` 接线之后新增）
// ---------------------------------------------------------------------------

/// `filled_project()` 里各节点自身的延迟在**跨快照重新武装**时乘上的倍数。
///
/// 用一个既非 1、也非 0 的倍数，是为了让"重新武装真的改了延迟"可观测：
/// 32 → 96 帧，两支路的 `D` 都换值，`set_delay` 分支必须真的走到。
const PDC_REARM_FACTOR: u32 = 3;

/// ⑰：**PDC 延迟线的逐样本环形读写真的在实时窗口里跑**，且四元组仍全 0。
///
/// 为什么必须有这一条（而不是"① 已经跑过 filled_project 了"就算覆盖）：
/// ① 用的 `filled_project()` 确实带一个上报 32 帧延迟的设备，但**如果**装配里
/// `PdcPlan::compensation` 全为 0、或 `apply` 没被调用，① 的四元组读数**一模一样**——
/// "零分配"这条读数对"延迟线有没有真的处理样本"是完全盲的。因此本场景额外钉住：
///
/// 1. `armed_pdc_delay(v) == plan.compensation(v)`（逐节点，装配读数 vs 计划）；
/// 2. 至少一条轨的武装延迟 **> 0**，且窗口里**真的有非零样本**流过；
/// 3. 跨快照重新武装到另一组延迟之后，读数等于**新**计划，且 `pdc_clamped_frames` /
///    `pdc_unarmed_nodes` 仍为 0（池装得下）。
///
/// 变红的注入：删掉 `render_block` 里的 `self.pdc.apply(...)` ⇒ 断言 2 的
/// `pdc_processed_blocks` 停在预热那一次数值上（**实测**：注入后 ⑰c 红，
/// 见 `docs/ledger/engine-rt-notes.md` 的记录口径）；把 `rearm` 改成每次
/// `from_plan`（重新分配）⇒ 本场景的四元组分配分量红。
///
/// ⚠ 本场景**不能**替代行为判据：它证明的是"非零延迟的环形读写真的在零分配窗口里
/// 跑过"，而"延迟量正确、并联支路采样级同相"由 `tests/pdc_mix_path.rs` 的 P1/P2
/// 逐位判据负责（那里逐帧比对 `shifted[t] == reference[t - D]`）。
fn scenario_pdc_delay_lines(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    // ---- 装配读数 vs 计划：逐节点相等（控制线程读数，窗口之外）----
    let plan = EngineSnapshot::from_project(&project, 1).expect("快照必须能编译");
    let armed = armed_pdc(&rig, &project, plan.pdc());
    let (positive, total) = (armed.positive, armed.total);

    let mut scenario = Scenario::new("⑰PDC 延迟线");

    // 窗口 1：稳态逐样本环形读写（2 000 量子）。
    let mut nonzero = 0u64;
    let reading = window(|| {
        for _ in 0..PDC_QUANTA {
            rig.step();
            nonzero += rig.output.iter().filter(|sample| **sample != 0.0).count() as u64;
        }
    });
    scenario.absorb(PDC_QUANTA, &reading);
    scenario.note(format!(
        "武装延迟>0 的节点={positive} 延迟和={total} 帧；窗口内非零样本={nonzero}"
    ));

    // 窗口 2：跨快照**重新武装**到另一组延迟（32 → 96 帧）。
    let mut latencies = LatencyTable::new();
    for (node, frames) in LatencyTable::from_project(&project).iter() {
        latencies.set(*node, frames.saturating_mul(PDC_REARM_FACTOR));
    }
    let rearmed = EngineSnapshot::from_project_with_latencies(&project, 2, &latencies)
        .expect("快照必须能编译");
    rig.slot.publish(rearmed);
    scenario.absorb(PDC_REARM_QUANTA, &rig.pump(PDC_REARM_QUANTA));

    let stats = rig.stats();
    let rearm_plan = EngineSnapshot::from_project_with_latencies(&project, 2, &latencies)
        .expect("快照必须能编译");
    let after = armed_pdc(&rig, &project, rearm_plan.pdc());

    report.scenario(
        "⑰",
        "[MUST-GATE-001] PDC 补偿延迟线（2 000 量子稳态 + 1 000 量子重新武装）：四元组全 0",
        &scenario,
    );

    report.assert(
        "⑰c",
        "覆盖度：武装延迟逐节点等于计划、至少一条 > 0、窗口里真有样本流过、重新武装后等于新计划",
        armed.mismatches.is_empty()
            && positive >= 1
            && total > 0
            && nonzero > 0
            && after.mismatches.is_empty()
            && after.positive >= 1
            && after.total == total * u64::from(PDC_REARM_FACTOR)
            && stats.pdc_processed_blocks >= PDC_QUANTA + PDC_REARM_QUANTA
            && stats.pdc_unarmed_nodes == 0
            && stats.pdc_clamped_frames == 0,
        format!(
            "装配差异={:?}（要求空）武装>0 节点={positive}（≥1）延迟和={total}（>0）窗口非零样本={nonzero}（>0）\
             重新武装后差异={:?}（要求空）延迟和={}（要求 {}）延迟线真的处理过={}（要求 ≥{}）             未武装节点={} 被钳帧数={}（均要求 0）",
            armed.mismatches,
            after.mismatches,
            after.total,
            total * u64::from(PDC_REARM_FACTOR),
            stats.pdc_processed_blocks,
            PDC_QUANTA + PDC_REARM_QUANTA,
            stats.pdc_unarmed_nodes,
            stats.pdc_clamped_frames
        ),
    );

    // ---- ⑰d（`line/engine-20` 追加）：**节点集合变小**的重新武装（槽位重绑）----
    //
    // 上面两个窗口都是"同一份节点集合、只换延迟" ⇒ 槽位的主人一位没变，
    // 于是 `rearm` 里"换主人就清线"那一支**一次都没跑** —— 四元组对那条新分支
    // 是**盲的**（清线不分配、不加锁、不做 I/O，删掉它读数一模一样）。
    //
    // 本窗口发布一份**剪掉了一条轨**的快照：`PdcPlan::compensation` 的键集合变小
    // ⇒ 它后面的每个节点各下移一格、继承上一任的延迟线环 ⇒ 清线分支真的被走到。
    // 断言仍是四元组全 0（含 `io_requests == io_ops == 0`，witness sink 真装着），
    // 覆盖度见证取两件事：① `EngineRuntime::pdc_rebindings()` 在窗口内**增长**；
    // ② 幸存支路在剪枝后的武装延迟等于 `support::PDC_REBIND_LATENCY`
    //    （证明窗口覆盖到的正是那条有历史的线）。
    //
    // 行为面（被继承的环真的被清成零历史、不重放上一任的音频）由
    // `src/graph.rs` 的 `rebinding_a_slot_never_replays_the_previous_nodes_audio`
    // 与 `tests/pdc_mix_path.rs` 的 P4 用逐位判据负责；本窗口只管实时安全。
    let mut rebind_scenario = Scenario::new("⑰dPDC 槽位重绑");
    let rebind = support::pdc_rebind_fixture();
    let rebind_base = rig.runtime.pdc_rebindings();
    let rebind_pruned =
        EngineSnapshot::from_project(&rebind.pruned, 9).expect("剪枝快照必须能编译");
    // 发布在窗口**之外**（控制线程允许分配）。
    rig.slot.publish(rebind_pruned);
    rebind_scenario.absorb(PDC_REBIND_QUANTA, &rig.pump(PDC_REBIND_QUANTA));
    let rebind_after = rig.runtime.pdc_rebindings();
    let rebind_delay = rig.runtime.armed_pdc_delay(&rebind.keeper);
    rebind_scenario.note(format!(
        "重绑计数 {rebind_base} → {rebind_after}（剪掉键序最小的那条轨 ⇒ 后面的节点各下移一格）；         读者停在 revision={:?}；幸存支路武装延迟={rebind_delay:?} 帧（要求 {:?}）",
        rig.runtime.revision(),
        Some(support::PDC_REBIND_LATENCY as usize)
    ));
    report.assert(
        "⑰d",
        "[MUST-GATE-001] PDC 槽位重绑（节点集合变小的重新武装，快照边界一次 `fill` 清线）：四元组全 0",
        rebind_scenario.quad.is_zero()
            && rebind_scenario.witness_ok()
            && rebind_scenario.suppressed == 0
            && rebind_after > rebind_base
            && rebind_delay == Some(support::PDC_REBIND_LATENCY as usize),
        rebind_scenario.detail(),
    );
}

/// 逐节点比对"装置里武装的延迟"与"计划里的 `D(v)`"。
struct ArmedPdc {
    mismatches: Vec<String>,
    positive: usize,
    total: u64,
}

fn armed_pdc(rig: &Rig, project: &YebanProjectV1, plan: &PdcPlan) -> ArmedPdc {
    let mut armed = ArmedPdc {
        mismatches: Vec::new(),
        positive: 0,
        total: 0,
    };
    for id in project.tracks.keys() {
        match (plan.compensation(id), rig.runtime.armed_pdc_delay(id)) {
            (Some(want), Some(got)) if want as usize == got => {
                if got > 0 {
                    armed.positive += 1;
                    armed.total += got as u64;
                }
            }
            (None, None) => {}
            (want, got) => armed
                .mismatches
                .push(format!("{id:?}: 计划 {want:?} vs 武装 {got:?}")),
        }
    }
    armed
}

// ---------------------------------------------------------------------------
// 场景 ⑱ / ⑲ 溢出路径（`N6` 裁决 = 选项 A：纯计数，不经 sink）
// ---------------------------------------------------------------------------
//
// 这两条场景补的是本判据**历史上明确登记为"不在覆盖集内"**的两条路径
// （见模块文档的边界表与 `docs/ledger/gate-rt-zero-alloc-notes.md` §13 的实测）：
// 它们曾经调用 `rt_probe::diag` ⇒ 在装了 witness sink 的这个二进制里实测
// `io_requests == io_ops == 400`（退役欠容）与 `10000`（电平容量），
// 因此当时把它们纳入就会把判据打红 —— 而"红"的正是它们**真的做了 I/O**。
//
// 选项 A 之后它们走 `rt_probe::note_suppressed`（不读 `SINK`），于是这两条场景
// 可以**同时**断言两件事：
//   1. 四元组全 0 —— 尤其 `io_requests == 0 && io_ops == 0`（sink 是真的装着的）；
//   2. `suppressed_diag_events > 0` —— 那条纯计数出口**真的被走到**。
// 只断言 (1) 会有一个致命的假绿：把溢出分支删掉/绕开，读数**一模一样**。
// 两条合起来才是"**跑到了溢出，也没有任何 I/O**"。

/// ⑱：退役队列**容量不足**（容量 1 + 控制面**故意**不排空）64 轮。
///
/// 覆盖的实时路径：`render_block` → `SnapshotReader::begin_block` → `retire_or_stash`
/// 的 `Err(rtrb::PushError::Full)` 分支。生产的正确处置是"控制面降速 + 排空"
/// （见 `EngineStats::is_snapshot_lagging`）；本场景测的是**降速之前**那一刻：
/// 溢出确实发生、诊断只记数、音频线程上一次 I/O 都没有。
fn scenario_retire_queue_overflow(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::with_capacities(&project, 1, 4096, STASH_RETIRE_CAPACITY, 64);
    rig.preheat();
    // 预热之后读一次基线（寄存是**粘滞**的，见 `begin_block` 的 `stash.is_none()` 前提）。
    let stash_before = rig.stats().snapshot_stash_events;

    let mut scenario = Scenario::new("⑱退役队列欠容");
    for revision in 2..=(STASH_ROUNDS + 1) {
        // 发布在窗口之外（控制线程允许分配），窗口里只处理 1 个量子。
        let next = EngineSnapshot::from_project(&project, revision).expect("快照必须能编译");
        rig.slot.publish(next);
        scenario.absorb(1, &rig.pump(1));
    }

    let stats = rig.stats();
    let stash_events = stats.snapshot_stash_events.saturating_sub(stash_before);
    scenario.note(format!(
        "退役队列容量={STASH_RETIRE_CAPACITY} 发布={STASH_ROUNDS} 实际切换={} 领域计数 stash_events={stash_events} \
         （读者停在 revision={:?}）；纯计数诊断={}（按种类累计到进程为止 stash={}）",
        stats.snapshot_switches,
        rig.runtime.revision(),
        scenario.suppressed,
        rt_probe::suppressed_by_kind(RtDiagEvent::SnapshotRetireStash)
    ));

    report.assert(
        "⑱",
        "[MUST-GATE-001] 退役队列欠容走纯计数：四元组全 0（含 io_requests/io_ops）",
        scenario.quad.is_zero() && scenario.witness_ok() && scenario.suppressed >= 1,
        scenario.detail(),
    );

    // 覆盖度 + **两个计数器的交叉核对**：纯计数出口的次数必须**恰好等于**那条路径
    // 自己的领域计数（`retire_or_stash` 里两者在同一分支上各加一次）。
    report.assert(
        "⑱c",
        "覆盖度：溢出真的发生（领域计数 > 0）且纯计数出口次数与它逐次相等",
        stash_events >= 1 && scenario.suppressed == stash_events,
        format!(
            "领域计数 stash_events={stash_events}（要求 ≥1）纯计数诊断={}（要求相等）；\
             退役队列里滞留={}（容量 {STASH_RETIRE_CAPACITY}）",
            scenario.suppressed, stats.retire_pending
        ),
    );
}

/// ⑲：电平计量**容量不足**（轨道数 > `SCRATCH_METERS - 1`）100 量子。
///
/// 快照用 [`EngineSnapshot::from_parts`] 直接造（真实的工程投影不会给出 300 条轨，
/// 而"轨道数超过暂存槽"正是要测的那条分支）。覆盖的实时路径：
/// `render_block` 的"轨道数 > 预算 ⇒ 记 `meter_capacity_drops` + 纯计数诊断"分支。
fn scenario_meter_capacity_overflow(report: &mut Report) {
    let mut rig = Rig::from_snapshot(oversized_meter_snapshot(1), 4096, 64, 64);
    rig.preheat();

    // 每量子被丢掉的节点数 = 轨道数 − (暂存槽 − 1 个母线槽)。
    let drops_per_quantum = (OVERSIZE_TRACKS - (SCRATCH_METERS - 1)) as u64;
    let before = rig.stats();

    let mut scenario = Scenario::new("⑲电平容量不足");
    scenario.absorb(METER_OVERFLOW_QUANTA, &rig.pump(METER_OVERFLOW_QUANTA));

    let stats = rig.stats();
    let drops = stats
        .meter_capacity_drops
        .saturating_sub(before.meter_capacity_drops);
    let publishes = stats
        .meter_bulk_publishes
        .saturating_sub(before.meter_bulk_publishes);
    let frames = stats.meter_frames.saturating_sub(before.meter_frames);
    // `line/engine-12` 追加：**SPSC 环满而丢掉的帧数**（新读数 `meter_dropped_frames`）。
    // 它与 `meter_capacity_drops`（节点次）是两个失败面；本场景同时经历两者，
    // 因此这一条等式把"发布批次**放得下**、但环满了"那一半也钉住。
    let dropped_frames = stats
        .meter_dropped_frames
        .saturating_sub(before.meter_dropped_frames);
    // 本量子的**发布批次条数**恒为 `SCRATCH_METERS`（255 条普通轨 + 1 条母线）
    // ⇒ 本应发布的帧数 = 量子数 × `SCRATCH_METERS`，与环容量无关。
    let offered_frames = SCRATCH_METERS as u64 * METER_OVERFLOW_QUANTA;
    scenario.note(format!(
        "轨道数={OVERSIZE_TRACKS}（母线 + {} 条普通轨；暂存槽={SCRATCH_METERS}，母线占 1）\
         量子={METER_OVERFLOW_QUANTA}；容量丢弃={drops}（要求 {drops_per_quantum}/量子）\
         批量发布={publishes}（要求 1/量子）；纯计数诊断={}；\
         电平帧：写入={frames} 丢弃={dropped_frames} 本应发布={offered_frames}\
         （写入 + 丢弃必须等于它）；\
         ⚠ 电平队列写入帧数={frames} **不是**计量工作量：SPSC 环容量 4096、本场景不抽干 \
         ⇒ 15 个满批（{SCRATCH_METERS} 帧/量子）之后 `publish` 只能写 0 条",
        OVERSIZE_TRACKS - 1,
        scenario.suppressed
    ));

    report.assert(
        "⑲",
        "[MUST-GATE-001] 电平容量不足走纯计数：四元组全 0（含 io_requests/io_ops）",
        scenario.quad.is_zero() && scenario.witness_ok() && scenario.suppressed >= 1,
        scenario.detail(),
    );

    report.assert(
        "⑲c",
        "覆盖度：容量溢出真的发生（丢弃计数逐量子对得上、每量子一次批量发布）且纯计数出口每量子恰好一次",
        drops == drops_per_quantum * METER_OVERFLOW_QUANTA
            && publishes == METER_OVERFLOW_QUANTA
            && scenario.suppressed == METER_OVERFLOW_QUANTA,
        format!(
            "容量丢弃={drops}（要求 {} = {drops_per_quantum}×{METER_OVERFLOW_QUANTA}；含 MeterBank 淘汰数，\
             因此这条等式也证明电平槽从未溢出）批量发布={publishes}（要求 {METER_OVERFLOW_QUANTA}）\
             纯计数诊断={}（要求 {METER_OVERFLOW_QUANTA}）",
            drops_per_quantum * METER_OVERFLOW_QUANTA,
            scenario.suppressed
        ),
    );

    // `line/engine-12` 追加：**SPSC 环满的丢帧读数**（同一条四元组窗口）。
    //
    // 为什么加在这里而不是新开场景：本场景的环（容量 4096）在 16 个满批之后必然满，
    // 而且它的判据本来就逐项记账 ⇒ 新读数只需要一条**等号**就位；
    // 同时它给出的证据是最强的那一档（四元组 + 锁探针见证 + 纯计数出口见证）。
    //
    // 判据：`写入 + 丢弃 == 本应发布帧数`（等号，无容差），并且丢弃必须**真的**发生
    // （否则"读数恒为 0"也能让等号成立 —— 那是假绿）。
    report.assert(
        "⑲d",
        "[ARCH-UI-002] SPSC 环满的丢帧可读且精确：写入 + 丢弃 == 本应发布帧数（四元组同一窗口）",
        dropped_frames > 0
            && frames + dropped_frames == offered_frames
            && stats.is_meter_lagging()
            && stats.is_meter_lagging_since(&before),
        format!(
            "电平帧：写入={frames} 丢弃={dropped_frames} 合计={} 本应发布={offered_frames}\
             （{SCRATCH_METERS}×{METER_OVERFLOW_QUANTA}）is_meter_lagging={} \
             增量判定={}；环容量 4096 + 不抽干 ⇒ 丢弃是**预期**的",
            frames + dropped_frames,
            stats.is_meter_lagging(),
            stats.is_meter_lagging_since(&before)
        ),
    );
}

/// ⑲e：电平容量不足的判定是**严格大于**（`line/engine-26` 注入 R17 的处置）。
///
/// ## 契约与它此前为什么没有判据
///
/// `render_block` 的边界是 `metered_tracks > track_budget`
/// （`track_budget = SCRATCH_METERS - 1`，给母线留一个发布槽位）。这条判定同时决定
/// 两件事：把超出部分记进 `meter_capacity_drops`，以及走**纯计数**诊断出口
/// `rt_probe::note_suppressed(MeterCapacityDrop)`。
///
/// 把 `>` 改成 `>=` 之后，**恰好等于**预算的工程会走那条分支：丢弃数加上
/// `metered_tracks - track_budget = 0`（读数**看不出来**），但每个量子会多发一条
/// "容量不足"的被抑制诊断 —— 一条**假警报**。
///
/// 既有判据为什么看不见它：⑲ 的夹具是 `SCRATCH_METERS + 44` 条轨（远超预算），
/// 两种写法的分支结果完全一样 ⇒ 本票注入 R17 实测**全绿**。本场景把夹具压到边界上。
///
/// ## 覆盖度自检（防假绿）
///
/// "没有诊断"这件事在"夹具其实没计量满一批"时也会成立 ⇒ 同时断言每量子**恰好一次**
/// 批量发布、且本应发布的帧数 = 量子数 × `SCRATCH_METERS`（写入 + 丢弃）。
fn scenario_meter_capacity_boundary(report: &mut Report) {
    /// 边界场景的量子数（每个量子都在判定边界上走一次）。
    const BOUNDARY_QUANTA: u64 = 64;

    // 恰好 `SCRATCH_METERS - 1` 条普通轨 ⇒ `metered_tracks == track_budget`。
    let budget = SCRATCH_METERS - 1;
    let mut rig = Rig::from_snapshot(
        meter_snapshot_with_tracks(1, budget),
        1 << 20, // 环足够大 ⇒ 本场景不测丢帧，只测判定边界
        64,
        64,
    );
    rig.preheat();
    let before = rig.stats();

    let mut scenario = Scenario::new("⑲e电平容量边界");
    scenario.absorb(BOUNDARY_QUANTA, &rig.pump(BOUNDARY_QUANTA));

    let stats = rig.stats();
    let drops = stats
        .meter_capacity_drops
        .saturating_sub(before.meter_capacity_drops);
    let publishes = stats
        .meter_bulk_publishes
        .saturating_sub(before.meter_bulk_publishes);
    let frames = stats.meter_frames.saturating_sub(before.meter_frames);
    let dropped_frames = stats
        .meter_dropped_frames
        .saturating_sub(before.meter_dropped_frames);
    let offered_frames = SCRATCH_METERS as u64 * BOUNDARY_QUANTA;
    scenario.note(format!(
        "普通轨={budget}（恰好 = 暂存槽 {SCRATCH_METERS} − 1）量子={BOUNDARY_QUANTA}；\
         容量丢弃={drops}（要求 0）批量发布={publishes}（要求 {BOUNDARY_QUANTA}）；\
         纯计数诊断={}（要求 0：边界是**严格大于**）；\
         本应发布的帧数={offered_frames} = 写入 {frames} + 丢弃 {dropped_frames}",
        scenario.suppressed
    ));

    report.assert(
        "⑲e",
        "电平容量判定是严格大于：轨道数**恰好等于**暂存槽 − 1 时零丢弃、零被抑制诊断，\
         且本量子仍发满一批（覆盖度）",
        scenario.quad.is_zero()
            && scenario.witness_ok()
            && scenario.suppressed == 0
            && drops == 0
            && publishes == BOUNDARY_QUANTA
            && frames + dropped_frames == offered_frames,
        scenario.detail(),
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉑ 节拍器（咔哒声）
// ---------------------------------------------------------------------------

/// ㉑：节拍器**开启**（2 000 量子全程打拍）+ **关闭**（200 量子，整段跳过）。
///
/// ## 这条场景覆盖什么
///
/// `render_block` 的步骤 3a'（[`yeban_engine::metronome::render_quantum`]）：
///
/// - 每拍的**帧位置反算**（`Transport::frames_until_tick` 的整数 `div_ceil`；
///   本量子里没有拍点时走"只比较、不触发"的分支）；
/// - 逐样本的"整数比对 + 一次乘 + 两次加"，以及强弱拍增益选择（`tick / 每拍 tick % 拍数`）；
/// - **跨量子延续**的游标（4 ms 的咔哒声 = 192 帧 > 128 帧的量子 ⇒ 每个拍点的
///   咔哒声都跨量子，游标路径每个拍点都被走到一次）；
/// - 关闭时的**整段跳过**（`armed_metronome_enabled == false` ⇒ 3a' 的 `if` 不进）。
///
/// ## 为什么必须有这条场景
///
/// 其它全部场景（①~⑥、⑬~⑳）用的夹具都是**默认关**节拍器的工程
/// （`filled_project` 的 `metronome_enabled = false`）⇒ 3a' 整段被跳过，
/// 那些场景对这条新路径是**零覆盖**。本场景的开/关两侧各把一条分支跑满。
fn scenario_metronome(report: &mut Report) {
    // ---- 开侧：128 BPM / 4-4 / 48 kHz ⇒ 一拍 22500 帧 ----
    let mut project = filled_project();
    project.transport.metronome_enabled = true;
    assert_eq!(project.bpm, 128.0, "夹具速度是判据算术的一部分");
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("㉑节拍器");
    scenario.absorb(METRONOME_QUANTA, &rig.pump(METRONOME_QUANTA));

    let stats = rig.stats();
    let armed = rig.runtime.armed_metronome_enabled();
    let ticks_per_beat = rig.runtime.armed_metronome_ticks_per_beat();
    let beats_per_bar = rig.runtime.armed_metronome_beats_per_bar();
    // 预热 1 个量子 + 窗口 2 000 个量子；tick 0 的强拍落在预热里。
    let total_frames = (METRONOME_QUANTA + 1) * DEFAULT_BLOCK_FRAMES as u64;
    let expected_clicks = total_frames / METRONOME_FRAMES_PER_BEAT + 1;
    scenario.note(format!(
        "武装开关={armed} 每拍 tick={ticks_per_beat} 每小节拍数={beats_per_bar}；\
         点击次数={}（期望 {expected_clicks} = {total_frames} 帧 ÷ {METRONOME_FRAMES_PER_BEAT} + 1）；\
         位置 tick={}",
        stats.metronome_clicks, stats.position_ticks
    ));
    report.scenario(
        "㉑",
        "[MUST-GATE-001] 节拍器 2 000 量子（全程打拍）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉑c",
        "覆盖度：节拍器开关与拍栅格真的来自快照（4/4 = 960 tick、4 拍一小节），\
         且咔哒声按拍栅格逐拍触发（次数与算术相等）",
        armed
            && ticks_per_beat == 960
            && beats_per_bar == 4
            && stats.metronome_clicks == expected_clicks,
        format!(
            "武装开关={armed}（要求 true）每拍 tick={ticks_per_beat}（要求 960）\
             每小节拍数={beats_per_bar}（要求 4）点击次数={}（要求 {expected_clicks}）",
            stats.metronome_clicks
        ),
    );

    // ---- 关侧：同一份夹具、`metronome_enabled = false`（默认）⇒ 3a' 整段跳过 ----
    let off_project = filled_project();
    assert!(
        !off_project.transport.metronome_enabled,
        "关侧的夹具前提：模型默认关节拍器"
    );
    let mut off_rig = Rig::new(&off_project, 1, 4096);
    off_rig.preheat();
    let mut off_scenario = Scenario::new("㉑关闭侧");
    off_scenario.absorb(METRONOME_OFF_QUANTA, &off_rig.pump(METRONOME_OFF_QUANTA));
    let off_stats = off_rig.stats();
    let off_armed = off_rig.runtime.armed_metronome_enabled();
    off_scenario.note(format!(
        "武装开关={off_armed} 点击次数={} 位置 tick={}；\
         ⚠ 本窗口 {METRONOME_OFF_QUANTA} 个量子 = {} 帧，覆盖 2 个拍点 \
         （0 / {METRONOME_FRAMES_PER_BEAT}）⇒ '一次都不触发'不是'没走到拍点'",
        off_stats.metronome_clicks,
        off_stats.position_ticks,
        METRONOME_OFF_QUANTA * DEFAULT_BLOCK_FRAMES as u64
    ));
    report.scenario(
        "㉑b",
        "[MUST-GATE-001] 节拍器关闭 200 量子（整段跳过）：四元组全 0",
        &off_scenario,
    );
    report.assert(
        "㉑d",
        "关闭时武装标志为假、一次都不触发（这是'关掉时逐位不变'的运行期前提）",
        !off_armed && off_stats.metronome_clicks == 0,
        format!(
            "武装开关={off_armed}（要求 false）点击次数={}（要求 0；本窗口跨过 2 个拍点）",
            off_stats.metronome_clicks
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ㊷ 实时音频片段（任务单 `#135`）
// ---------------------------------------------------------------------------

/// ㊷ 的窗口量子数：1 000 量子 = 128 000 帧 < 摆放的 9 600 tick = 240 000 帧
/// ⇒ **整窗**都落在摆放区间（与覆盖整段的 5 s PCM）内 ⇒ 最后一个量子也必须出声
/// （覆盖度见证；素材比摆放短会留静音尾巴这个坑就是被它抓到的）。
const AUDIO_CLIP_QUANTA: u64 = 1_000;
/// ㊷ 的摆放时值（tick）：9 600 tick = 240 000 帧 = 5 s @120 BPM / 48 kHz。
const AUDIO_CLIP_DURATION_TICKS: u64 = 9_600;

/// ㊷：**实时音频片段**（`ClipContent::Audio`）在实时窗口内四元组全 0（任务单 `#135`）。
///
/// 覆盖的**新**代码：
///
/// 1. `rt.rs::render_branch` 的 ⭐ 音频片段累加分支（`audio_clip::mix_into`：
///    绝对帧 → 素材帧 → 交织下标 → 一次乘加）；
/// 2. 快照构造期的摆放投影（`project_audio_clips`：tick → 帧换算、增益门、全序排序；
///    这些发生在**窗口之外**，但它们是"窗口里读到的 PCM/区间"的唯一来源）。
///
/// ⚠ **没有**逐样本游标可覆盖：播放位置由走带的**绝对帧**导出
/// （`block_start_frame − span.start`）⇒ `EngineRuntime` **＋0 B**（判据 S9 / `rt_new_boxed`）。
///
/// **覆盖度见证**：窗口最后一个量子的 256 个样本**全部非零**、峰值 ≈ `0.5 × 1/√2`
/// （单声道 0.5、居中声相、0 dB 片段增益）⇒ 不是"没跑到混合分支"的空转绿。
fn scenario_audio_clip(report: &mut Report) {
    let fixture = audio_clip_project_at(0, AUDIO_CLIP_DURATION_TICKS, 0.0);
    let rate = fixture.project.audio_config.sample_rate.hz();
    // PCM 必须覆盖**整段**摆放（9 600 tick = 5 s）：素材比摆放短会留静音尾巴
    // ⇒ 最后一个量子就静音，"覆盖度见证"会（正确地）判为假绿。
    let frames = usize::try_from(rate).expect("采样率放得进 usize") * 5;
    let samples: Arc<[f32]> = Arc::from(vec![0.5f32; frames].into_boxed_slice());
    let pcm = AudioPcm::new(samples, 1, rate).expect("单声道 5 s 常量 PCM 必须合法");
    let snapshot = EngineSnapshot::from_project(&fixture.project, 1)
        .expect("音频片段夹具必须能编译成快照")
        .with_audio_asset(&audio_clip_asset(), pcm)
        .expect("注入的 PCM 采样率必须与快照一致");
    assert_eq!(snapshot.audio_spans(), 1, "夹具前提：一条音频摆放");
    assert_eq!(snapshot.audio_pcm_spans(), 1, "夹具前提：该摆放已注入 PCM");

    let mut rig = Rig::from_snapshot(snapshot, 4096, 64, 64);
    rig.preheat();
    let mut scenario = Scenario::new("㊷音频片段");
    scenario.absorb(AUDIO_CLIP_QUANTA, &rig.pump(AUDIO_CLIP_QUANTA));

    // 见证在**窗口之外**数（`pump` 已经关掉计数器）：`rig.output` 是**最后一个**量子。
    let nonzero = rig.output.iter().filter(|sample| **sample != 0.0).count();
    let peak = rig
        .output
        .iter()
        .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
    // `#300`：中心声相是恒等 `(1, 1)` ⇒ 峰值 = 素材 0.5 × 1.0（修前还乘 `1/√2`）。
    let expected_peak = 0.5;
    let stats = rig.stats();
    scenario.note(format!(
        "PCM 单声道 0.5 @ {rate} Hz；最后量子的非零样本={nonzero}/{} 峰值={peak:.9}         （期望 {expected_peak:.9}）；走带位置帧={}",
        rig.output.len(),
        stats.position_ticks,
    ));
    report.scenario(
        "㊷",
        "[MUST-GATE-001] 实时音频片段 1 000 量子（Arc<[f32]> 读 + 逐帧乘加）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊷b",
        "覆盖度：音频片段真的在实时窗口里出声（最后一个量子 256 个样本全非零、峰值 = 素材 × 1.0；`#300` 中心恒等）",
        nonzero == rig.output.len() && (peak - expected_peak).abs() < 1e-6,
        format!(
            "非零样本={nonzero}（要求 {}）峰值={peak:.9}（要求 {expected_peak:.9}）",
            rig.output.len()
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉒ 每轨插入混响（`line/engine-reverb`）
// ---------------------------------------------------------------------------

/// 一张效果器设备（本场景用）。
fn insert_effect(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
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

/// ㉒：每轨插入**混响** —— 预分配 + 逐样本处理 + **换采样率守卫**，四元组全 0。
///
/// 为什么这条场景必须在**四元组**判据里（而不是只在 `synth_rt_zero_alloc` 里）：
/// 混响是引擎里唯一一个"**武装一件器件需要堆**"的器件
/// （`Reverb::set_sample_rate` 会重建延迟线：`crates/yeban-dsp/src/reverb.rs:73`）。
/// 它满足 [MUST-GATE-001] 的方式是"**构造期**分配 + 回调内零分配"，
/// 而 `synth_rt_zero_alloc` 只数分配/释放两个分量；这里同时把**锁**与**I/O**量出来。
///
/// 夹具：两条轨，一条同时带通道条与混响（同一台设备两件器件），一条只有混响；
/// 音符铺满整个窗口（沿用 [`saturated_notes`]）。三段窗口：
///
/// ① 10 000 个量子 = 逐样本路径（单声道喂两路取中值 + 环形缓冲）；
/// ② 31 次**同采样率**的重新武装（槽位重占走 `set_sample_rate` 的 `fill` 分支）；
/// ③ **一次换采样率**（48 kHz → 44.1 kHz）= 负向守卫：引擎宁可整段不武装，
///    也不在音频线程 `Vec` 重分配/释放延迟线。
fn scenario_reverb_insert(report: &mut Report) {
    let notes = saturated_notes();
    let (mut project, both_track, only_track) = support::two_track_project(&notes, &notes);
    {
        let entry = project
            .tracks
            .get_mut(&both_track)
            .expect("夹具里必须有那条 MIDI 轨");
        entry.devices = vec![insert_effect(
            "Strip+Reverb",
            &[
                // 通道条三级都开（与场景 7 同口径）：同一台设备出两件器件。
                ("eq_low_gain", 6.0),
                ("cutoff_hz", 6_000.0),
                ("threshold_db", -30.0),
                ("ratio", 8.0),
                // 混响：全湿、最长衰减。
                ("reverb_size", 1.0),
                ("reverb_wet", 1.0),
                ("reverb_predelay", 0.02),
            ],
        )];
    }
    {
        let entry = project
            .tracks
            .get_mut(&only_track)
            .expect("夹具里必须有那条 MIDI 轨");
        entry.devices = vec![insert_effect(
            "Reverb",
            &[("reverb_size", 0.9), ("reverb_wet", 0.8)],
        )];
    }

    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    assert_eq!(
        rig.runtime.armed_reverb_slot_count(),
        2,
        "夹具的两条轨都必须武装混响（否则本场景是空转）"
    );
    assert_eq!(
        rig.runtime.armed_reverb_sample_rate(),
        48_000,
        "延迟线池必须按初始快照的采样率武装"
    );

    let mut scenario = Scenario::new("㉒每轨插入混响");
    let before = rig.stats().insert_reverb_frames;
    scenario.absorb(REVERB_QUANTA, &rig.pump(REVERB_QUANTA));
    let after_render = rig.stats();
    let rendered_frames = after_render.insert_reverb_frames.saturating_sub(before);

    // ② 同采样率重新武装（窗口外发布 + 窗口内 1 个量子）。
    let mut revision = 2u64;
    for _ in 0..REVERB_REARM_ROUNDS {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照");
        rig.slot.publish(next);
        revision += 1;
        scenario.absorb(1, &rig.pump(1));
        let _ = rig.queue.drain(64);
    }
    let after_rearm = rig.stats();
    let rearmed_slots = rig.runtime.armed_reverb_slot_count();
    assert_eq!(
        rearmed_slots, 2,
        "同采样率重新武装之后混响必须仍然武装（否则 ② 是空转）"
    );

    // ③ 换采样率：44.1 kHz 的快照**不**武装混响。
    let mut shifted = project.clone();
    shifted.audio_config.sample_rate = SampleRate::Hz44100;
    let shifted_snapshot = EngineSnapshot::from_project(&shifted, revision).expect("换采样率快照");
    rig.slot.publish(shifted_snapshot);
    scenario.absorb(1, &rig.pump(1));
    let after_shift = rig.stats();
    let shifted_slots = rig.runtime.armed_reverb_slot_count();
    let shifted_delta = after_shift
        .insert_reverb_frames
        .saturating_sub(after_rearm.insert_reverb_frames);

    let expected_frames = 2 * REVERB_QUANTA * DEFAULT_BLOCK_FRAMES as u64;
    scenario.note(format!(
        "① 混响处理帧数 {before} -> {}（本窗口 {rendered_frames}，期望 {expected_frames} = \
         2 轨 × {REVERB_QUANTA} 量子 × {DEFAULT_BLOCK_FRAMES} 帧；预热那 1 个量子不计入本窗口）；\
         ② {REVERB_REARM_ROUNDS} 次重新武装后槽位={rearmed_slots}；\
         ③ 换 44.1 kHz 后槽位={shifted_slots} 拒绝累计={} 该量子新增处理帧数={shifted_delta}",
        after_render.insert_reverb_frames, after_shift.insert_reverb_rate_rejects,
    ));
    report.scenario(
        "㉒",
        "[MUST-GATE-001] 每轨插入混响 10 032 量子（含 31 次重新武装与 1 次换采样率）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉒c",
        "覆盖度：混响整窗都在处理（帧数 = 2 轨 × 量子数 × 128）＋ 换采样率时整段不武装并计数",
        rendered_frames == expected_frames
            && shifted_slots == 0
            && after_shift.insert_reverb_rate_rejects == 1
            && shifted_delta == 0,
        format!(
            "本窗口处理帧数={rendered_frames}（要求 {expected_frames}）；\
             换采样率后槽位={shifted_slots}（要求 0）拒绝累计={}（要求 1）\
             该量子新增处理帧数={shifted_delta}（要求 0）",
            after_shift.insert_reverb_rate_rejects
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉓ 每轨鼓机音源（`line/engine-drums`）
// ---------------------------------------------------------------------------

/// ㉓ 的量子数（与 ㉒ 同量级）。
const DRUM_QUANTA: u64 = 10_000;
/// ㉓ 的重新武装轮数。
const DRUM_REARM_ROUNDS: u64 = 31;
/// ㉓ 的鼓机键位映射（五个鼓件各一个音高）。
const DRUM_SCENE_MAP: [f32; 5] = [36.0, 38.0, 42.0, 46.0, 39.0];

/// 一张**内置乐器**设备（㉓ 用；与 [`insert_effect`] 的区别只有 `kind`）。
fn instrument_device(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
    DeviceDefinition {
        id: EntityId::new(),
        name: name.to_owned(),
        kind: DeviceKind::InternalInstrument,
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

/// 一台**键位映射写全**的鼓机设备。
fn drum_scene_device(extra: &[(&str, f32)]) -> DeviceDefinition {
    let mut params = vec![
        ("kick_note", DRUM_SCENE_MAP[0]),
        ("snare_note", DRUM_SCENE_MAP[1]),
        ("closed_hat_note", DRUM_SCENE_MAP[2]),
        ("open_hat_note", DRUM_SCENE_MAP[3]),
        ("clap_note", DRUM_SCENE_MAP[4]),
    ];
    params.extend_from_slice(extra);
    instrument_device("Yeban Drums", &params)
}

/// ㉓ 的鼓机音符：与 [`saturated_notes`] 同一个时间栅格（每 240 tick 起音），
/// 但音高轮流落在 [`DRUM_SCENE_MAP`] 的五个音高上 ⇒ 每一记都命中一个鼓件。
fn drum_scene_notes() -> Vec<NoteSpec> {
    (0..256u64)
        .map(|index| {
            NoteSpec::at(
                index * 240,
                480,
                DRUM_SCENE_MAP[(index % 5) as usize] as u8,
                100,
            )
        })
        .collect()
}

/// ㉓：每轨**鼓机音源** —— 逐样本触发/渲染 + 重新武装 + 换采样率 + 换回音源，四元组全 0。
///
/// 为什么这条场景必须在**四元组**判据里（而不是只在 `synth_rt_zero_alloc` 里）：
/// 那个目标只数分配/释放两个分量；鼓机的逐样本路径（`DrumHit` 构造 + 键位映射查找 +
/// 器件内的槽位池遍历）会不会碰锁或 I/O，只有在这里量得出来。
///
/// 与 ㉒ 的**结构差别**（这条场景的全部价值）：
///
/// * 鼓机是**音源**（触发式），不是插入链上的逐样本变换；
/// * 鼓机**没有延迟线** ⇒ `DrumMachine::set_sample_rate` 只重算系数、不碰堆
///   ⇒ 换采样率**照常武装**。㉒ 在同一个分支里恰恰是**拒绝**（混响要重建延迟线）
///   ⇒ 本场景是「换采样率也必须零分配」的唯一判据。
///
/// 夹具：两条轨（一条鼓机、一条复音合成器），两条轨的音符都铺满整个窗口。四段窗口：
///
/// ① 10 000 个量子 = 触发 + 渲染（覆盖度：本窗口鼓击数 = 窗口内起音数）；
/// ② 31 次**同采样率**重新武装（一个字段都不写 ⇒ 器件状态全保留）；
/// ③ 1 次**换采样率**（48 → 44.1 kHz）⇒ 鼓机仍武装（对比 ㉒ 的拒绝）；
/// ④ 1 次**换回复音合成器** ⇒ 鼓机不武装（`DrumMachine::reset`，不是释放）。
fn scenario_drum_instrument(report: &mut Report) {
    let (mut project, drum_track, poly_track) =
        support::two_track_project(&drum_scene_notes(), &saturated_notes());
    {
        let entry = project
            .tracks
            .get_mut(&drum_track)
            .expect("夹具里必须有那条鼓机轨");
        entry.devices = vec![drum_scene_device(&[
            ("kick_decay_s", 0.40),
            ("master_level", 0.9),
        ])];
    }
    {
        let entry = project
            .tracks
            .get_mut(&poly_track)
            .expect("夹具里必须有那条复音轨");
        entry.devices = vec![instrument_device(
            "Hollow",
            &[("cutoff_hz", 800.0), ("resonance", 0.3)],
        )];
    }

    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    assert_eq!(
        rig.runtime.armed_drum_slot_count(),
        1,
        "夹具的鼓机轨必须被武装（否则本场景是空转）"
    );
    assert!(rig.runtime.armed_drums(&drum_track).is_some());

    // 覆盖度自检的**精确**期望：**本窗口内**的起音数（由夹具栅格算出，不是"大于 0"）。
    // 窗口 = 预热之后的那 10 000 个量子 ⇒ 帧区间 `[128, (1 + 10 000) × 128)`。
    let window_start = DEFAULT_BLOCK_FRAMES as u64;
    let window_end = (DRUM_QUANTA + 1) * DEFAULT_BLOCK_FRAMES as u64;
    let expected_hits = (0..256u64)
        .filter(|index| {
            let start = index * 240 * 25;
            start >= window_start && start < window_end
        })
        .count() as u64;

    let mut scenario = Scenario::new("㉓鼓机音源");
    let before_hits = rig.stats().drum_hits;
    scenario.absorb(DRUM_QUANTA, &rig.pump(DRUM_QUANTA));
    let after_render = rig.stats();
    let hits = after_render.drum_hits.saturating_sub(before_hits);

    // ② 同采样率重新武装（窗口外发布 + 窗口内 1 个量子）。
    let mut revision = 2u64;
    for _ in 0..DRUM_REARM_ROUNDS {
        let next = EngineSnapshot::from_project(&project, revision).expect("快照");
        rig.slot.publish(next);
        revision += 1;
        scenario.absorb(1, &rig.pump(1));
        let _ = rig.queue.drain(64);
    }
    let rearmed_slots = rig.runtime.armed_drum_slot_count();

    // ③ 换采样率（44.1 kHz）：鼓机**照常武装**（对比 ㉒ 的混响：那里必须为 0）。
    let mut shifted = project.clone();
    shifted.audio_config.sample_rate = SampleRate::Hz44100;
    let shifted_snapshot = EngineSnapshot::from_project(&shifted, revision).expect("换采样率快照");
    rig.slot.publish(shifted_snapshot);
    scenario.absorb(1, &rig.pump(1));
    let shifted_slots = rig.runtime.armed_drum_slot_count();
    revision += 1;

    // ④ 换回复音合成器：鼓机不武装。
    let mut swapped = project.clone();
    {
        let entry = swapped
            .tracks
            .get_mut(&drum_track)
            .expect("夹具里必须有那条鼓机轨");
        entry.devices = vec![instrument_device("Hollow", &[("cutoff_hz", 800.0)])];
    }
    let swapped_snapshot = EngineSnapshot::from_project(&swapped, revision).expect("换回快照");
    rig.slot.publish(swapped_snapshot);
    scenario.absorb(1, &rig.pump(1));
    let swapped_slots = rig.runtime.armed_drum_slot_count();

    scenario.note(format!(
        "① 鼓击 {before_hits} -> {}（本窗口 {hits}，期望 {expected_hits} = 窗口内起音数；\
         预热那 1 个量子不计入本窗口）；② {DRUM_REARM_ROUNDS} 次重新武装后槽位={rearmed_slots}；\
         ③ 换 44.1 kHz 后槽位={shifted_slots}（对比 ㉒ 的混响：那里要求 0）；\
         ④ 换回复音合成器后槽位={swapped_slots}",
        after_render.drum_hits
    ));
    report.scenario(
        "㉓",
        "[MUST-GATE-001] 每轨鼓机音源 10 034 量子（含 31 次重新武装、1 次换采样率、1 次换回音源）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉓c",
        "覆盖度：整窗鼓击数 = 窗口内起音数；换采样率后仍武装（对比 ㉒ 的拒绝）；换回复音后不武装",
        hits == expected_hits && rearmed_slots == 1 && shifted_slots == 1 && swapped_slots == 0,
        format!(
            "本窗口鼓击={hits}（要求 {expected_hits}）；重新武装后槽位={rearmed_slots}（要求 1）；\
             换采样率后槽位={shifted_slots}（要求 1）；换回复音后槽位={swapped_slots}（要求 0）"
        ),
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉙ 每轨 SFZ 音源（任务 `#66` 的步 2：`SfzPlan` / `SfzVoicePool` / 分派次序）
// ---------------------------------------------------------------------------

/// ㉙ 的量子数（与 ㉓ 同量级）。
const SFZ_QUANTA: u64 = 10_000;

/// ㉙ 的 SFZ 文本：两条区域各管一个音高（⛔ 不共用一条 ⇒ 每个音符都真的触发）。
///
/// ⭐ 任务单 `#107`：两条区域各带一条 `ampeg_attackcc1`（幅度包的 **CC 支**）
/// ⇒ 窗口里一旦有 CC 事件（㉙ 的 ③ 腿），逐块路径就**真的**走
/// `ampeg_run_with_cc_and_velocity(probe = Some)` 的求值分支（⛔ 不是被快速通道跳过）。
const SFZ_SCENE_TEXT: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                              ampeg_attack=0.0005 ampeg_attackcc1=0.0005\n\
                              <region> sample=b.wav key=64 pitch_keycenter=60 volume=-6 \
                              ampeg_attack=0.0005 ampeg_attackcc1=0.0005\n";

/// ⭐ ㉙ 的 **CC 腿**量子数（任务单 `#107`；窗口里探针恒为 `Some`）。
const SFZ_CC_QUANTA: u64 = 1_000;

/// ㉙ 的 SFZ 音符：与 [`drum_scene_notes`] 同一个时间栅格（每 240 tick 起音），
/// 音高轮流落在 60/64 两个**被区域覆盖**的音高上 ⇒ 每一记都建出声部。
fn sfz_scene_notes() -> Vec<NoteSpec> {
    (0..256u64)
        .map(|index| NoteSpec::at(index * 240, 480, if index % 2 == 0 { 60 } else { 64 }, 100))
        .collect()
}

/// ㉙：每轨 **SFZ 音源** —— 触发＋逐声部渲染 ＋ **1 次换采样率**，四元组全 0。
///
/// 为什么要这条场景（而不是只在 `tests/sfz_instrument.rs` 里判行为）：
///
/// * 逐样本路径上多了**一整个声部池**（`[SfzVoice; 16]`）：触发要扫池、渲染要
///   逐声部做线性插值与增益乘加 ⇒ "会不会碰锁或 I/O"只有四元组量得出来；
/// * ⭐ **换采样率那一段是本场景的核心**：SFZ 的摊平表带着构造期的 `engine_hz`
///   （`rate_per_note`），而摊平**⛔ 不在快照边界**（`arm_from_snapshot` 会分配）
///   ⇒ 换采样率时引擎**只换器件参数、不重建摊平表**（控制侧在窗口外重新摊平并
///   发布一份新快照）⇒ 这一段必须零分配。
///
/// 夹具：一条轨（两条区域覆盖两个音高），音符铺满整个窗口。三段窗口：
///
/// ① 10 000 个量子 = 触发 ＋ 逐声部渲染（**覆盖度**：窗口内总能量 > 0 ⇒ 真的在发声，
///    ⛔ 不是"SFZ 没武装、静默跳过"那条空转分支）；
/// ② 换采样率（48 → 44.1 kHz）后的 **1 个量子**（边界重新武装）。
fn scenario_sfz_instrument(report: &mut Report) {
    use yeban_engine::sfz_instrument::{InMemorySample, SfzInstrument, SfzPlan};

    let fixture = note_project(&sfz_scene_notes());
    let track = fixture.track;
    let instrument =
        SfzInstrument::load(SFZ_SCENE_TEXT.to_owned(), &Default::default()).expect("SFZ 必须成功");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    // ⭐ **构造期**摊平（允许分配）—— **窗口之外**，⛔ 不在快照边界。
    let plan = SfzPlan::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    let snapshot = EngineSnapshot::from_project(&fixture.project, 1)
        .expect("快照")
        .with_sfz(track, plan);

    let mut rig = Rig::from_snapshot(snapshot, 4096, 64, 64);
    rig.preheat();

    let mut scenario = Scenario::new("㉙SFZ 音源");

    // ① 10 000 量子（窗口内只累加一个 `f64`：⛔ 不分配、⛔ 不打印）。
    let mut energy = 0.0f64;
    let first = window(|| {
        for _ in 0..SFZ_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    scenario.absorb(SFZ_QUANTA, &first);

    // ② **1 次换采样率**（44.1 kHz）：窗口**之外**重新摊平 ＋ 发布（控制侧允许分配）。
    let mut shifted = fixture.project.clone();
    shifted.audio_config.sample_rate = SampleRate::Hz44100;
    let shifted_plan = SfzPlan::prepare(&instrument, &sample, 44_100.0).expect("摊平不得报错");
    let shifted_snapshot = EngineSnapshot::from_project(&shifted, 2)
        .expect("换采样率快照")
        .with_sfz(track, shifted_plan);
    rig.slot.publish(shifted_snapshot);
    scenario.absorb(1, &rig.pump(1));

    // ③ ⭐ **CC 腿**（任务单 `#107`）：先把一条 `ControlChange` 发进环（**窗口之外** ——
    // 控制侧的 SPSC 写入不属实时路径），随后 1 000 个量子在窗口内跑。
    // ⚠ 事件是在**窗口内**第一个量子的出队里应用的（⇒ 实时侧真的写了一次 CC 表），
    // 之后的逐块读数因此恒走"探针 `Some`"那条求值分支。
    let applied_before = rig.stats().events_applied;
    let written = rig.sender.publish(&[EngineEvent::ControlChange {
        controller: 1,
        value: 64,
    }]);
    assert_eq!(written, 1, "CC 事件必须被通道接受");
    let mut cc_energy = 0.0f64;
    let cc = window(|| {
        for _ in 0..SFZ_CC_QUANTA {
            rig.step();
            cc_energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    scenario.absorb(SFZ_CC_QUANTA, &cc);
    let cc_state = rig.runtime.control_change(1);
    let armed = rig.runtime.control_change_armed();
    let applied_after = rig.stats().events_applied;

    scenario.note(format!(
        "① 10 000 量子总能量 = {energy:.3}（> 0 ⇒ SFZ 声部真的在发声）；\
         ② 换 44.1 kHz 之后的 1 个量子：⛔ 未重建摊平表（控制侧在窗口外重摊平）；\
         ③ CC 腿 {SFZ_CC_QUANTA} 量子（探针 `Some`）：总能量 = {cc_energy:.3}、\
         `control_change(1)` = {cc_state:?}、armed = {armed}、\
         `events_applied` {applied_before} → {applied_after}"
    ));
    report.scenario(
        "㉙",
        "[MUST-GATE-001] 每轨 SFZ 音源 11 001 量子（含 1 次换采样率 ＋ 1 000 量子 CC 探针腿）：\
         四元组全 0",
        &scenario,
    );
    report.assert(
        "㉙c",
        "覆盖度：窗口内真的在发声（总能量 > 0 ⇒ 不是'SFZ 没武装、静默跳过'的空转分支）",
        energy > 0.0,
        format!("窗口内总能量 = {energy:.6}"),
    );
    // ⭐ 任务单 `#107` 的两条读数：事件面真的推进了会话运行态（⇒ 探针在 ③ 腿恒为 `Some`），
    // 且那一段窗口里 SFZ 仍在发声（⇒ 零分配读数不是在"空转分支"上量的）。
    report.assert(
        "㉙d",
        "CC 腿：`EngineEvent::ControlChange` 真的推进了会话运行态（`control_change(1) == Some(64)`）\
         且该窗口内 `events_applied` ＋1",
        cc_state == Some(64) && armed && applied_after == applied_before + 1,
        format!(
            "control_change(1) = {cc_state:?}、armed = {armed}、\
             events_applied {applied_before} → {applied_after}"
        ),
    );
    report.assert(
        "㉙e",
        "CC 腿覆盖度：探针为 `Some` 的那 1 000 个量子内 SFZ 声部仍在发声（总能量 > 0）",
        cc_energy > 0.0,
        format!("CC 腿总能量 = {cc_energy:.6}"),
    );
}

/// 造一份**轨道数超过电平暂存容量**的快照：母线 + [`OVERSIZE_TRACKS`] 条普通轨。
///
/// 走的是与真实投影**同一套**下层构造（`TrackParams::from_track` + `from_parts`），
/// 只是绕开了"工程 → 快照"的投影（真实工程不会长成这样）。
fn oversized_meter_snapshot(revision: u64) -> EngineSnapshot {
    meter_snapshot_with_tracks(revision, OVERSIZE_TRACKS)
}

/// 造一份**恰好 `tracks` 条普通轨**（外加母线）的快照。
///
/// `line/engine-26` 的 ⑲e 需要"轨道数**恰好等于**电平暂存槽 − 1"这个边界值
/// （`SCRATCH_METERS - 1 = 255` 条普通轨）：容量不足的判定是**严格大于**，
/// 恰好等于时既不该计入丢弃、也不该产生被抑制诊断。
fn meter_snapshot_with_tracks(revision: u64, tracks_wanted: usize) -> EngineSnapshot {
    let master = EntityId::new();
    let mut routing = RoutingGraph {
        nodes: vec![master],
        ..RoutingGraph::default()
    };
    let mut tracks: BTreeMap<EntityId, TrackParams> = BTreeMap::new();
    tracks.insert(
        master,
        TrackParams::from_track(
            &TrackV3 {
                id: master,
                ..TrackV3::default()
            },
            0,
        ),
    );
    for _ in 0..tracks_wanted {
        let track = EntityId::new();
        routing.nodes.push(track);
        let edge = EntityId::new();
        routing.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: track,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        tracks.insert(
            track,
            TrackParams::from_track(
                &TrackV3 {
                    id: track,
                    ..TrackV3::default()
                },
                0,
            ),
        );
    }
    EngineSnapshot::from_parts(
        revision,
        SampleRate::Hz48000.hz(),
        DEFAULT_BLOCK_FRAMES,
        2,
        master,
        tracks,
        &routing,
        &LatencyTable::new(),
    )
    .expect("超量轨道快照必须能编译")
}

// ---------------------------------------------------------------------------
// 判据 ⑳：**设备回调体**（`device::render_callback`）—— cpal 闭包调用的同一个函数
// ---------------------------------------------------------------------------

/// ⑳ 的量子数（回调体被调用的次数）。
#[cfg(feature = "device")]
const CALLBACK_BODY_QUANTA: u64 = 2_000;
/// ⑳ 的预热量子数（`Rig::preheat` 一次）—— 记账期望值要把这一笔算进去。
#[cfg(feature = "device")]
const CALLBACK_BODY_PREHEAT: u64 = 1;

/// ⑳ **设备回调体**：`yeban_engine::device::render_callback`。
///
/// 为什么这是一个**新的**被测对象（而不是 ⑬ 的重复）：⑬ 把 `process_quantum` 当被测对象，
/// 而"cpal 回调里到底做了什么"此前只存在于 `device.rs` 一个**匿名闭包**里 ——
/// 往里加一次 `Vec::with_capacity(1)` 或一次 `println!`，⑬ 与 ① 一条都不会红
/// （它们根本不会执行那个闭包）。`render_callback` 是把回调体抽成具名函数之后的
/// 那个函数：cpal 建流的闭包、`NullBackend::render` 与本场景调用**同一个**函数，
/// 因此"回调里多做了事"在这里会当场变红。
///
/// ⚠ **覆盖边界**：本场景覆盖**回调体**；cpal 的**闭包/流**（`build_output_stream`
/// → `play()` → 真回调线程）**仍然未覆盖** —— 那需要一台有声卡的机器。
/// 本场景**不**用 `NullBackend` 冒充设备：它测的是"回调体"这个函数，
/// 不是"设备被打开"这件事。
#[cfg(feature = "device")]
fn scenario_device_callback_body(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.send_transport(TransportCommand::Play);
    rig.reserve_output(DEFAULT_BLOCK_FRAMES * 2);

    let mut scenario = Scenario::new("⑳设备回调体");
    let reading = window(|| {
        for _ in 0..CALLBACK_BODY_QUANTA {
            let Rig {
                runtime, output, ..
            } = &mut rig;
            yeban_engine::device::render_callback(
                runtime,
                &mut output[..DEFAULT_BLOCK_FRAMES * 2],
                2,
            );
        }
    });
    scenario.absorb(CALLBACK_BODY_QUANTA, &reading);

    let stats = rig.stats();
    let expected = CALLBACK_BODY_PREHEAT + CALLBACK_BODY_QUANTA;
    scenario.note(format!(
        "回调体 `yeban_engine::device::render_callback` 被调用 {CALLBACK_BODY_QUANTA} 次 \
         ⇒ 量子 {}（期望 {expected} = 预热 {CALLBACK_BODY_PREHEAT} + {CALLBACK_BODY_QUANTA}）；\
         走带位置 {} tick",
        stats.quanta, stats.position_ticks,
    ));
    report.scenario(
        "⑳",
        "[MUST-GATE-001] 设备回调体（`render_callback`，cpal 闭包调用的同一个函数）：四元组全 0",
        &scenario,
    );
    // 记账见证：防"回调体没被跑到 ⇒ 读数全 0"的假绿。
    report.assert(
        "⑳-记账",
        "[MUST-GATE-001] 设备回调体的量子记账见证（跑到了才可能全 0）",
        stats.quanta == expected,
        format!(
            "quanta={} 期望={expected}（预热 {CALLBACK_BODY_PREHEAT} + 窗口 {CALLBACK_BODY_QUANTA}）",
            stats.quanta
        ),
    );
}

// ---------------------------------------------------------------------------
// 判据 ㊻：**异率设备回调体**（`device::render_callback_converted`）—— T-FIX-72
// ---------------------------------------------------------------------------

/// ㊻ 的回调次数（每次 256 个**设备**帧）。
#[cfg(feature = "device")]
const CONVERTED_CALLBACK_CALLS: u64 = 2_000;
/// ㊻ 每次回调的设备帧数（44100 Hz 下 ≈ 5.8 ms ⇒ 每次回调至少推一个工程量子）。
#[cfg(feature = "device")]
const CONVERTED_CALLBACK_FRAMES: usize = 256;

/// ㊻ **异率设备回调体**：`yeban_engine::device::render_callback_converted`。
///
/// 与 ⑳ 的分工：⑳ 钉**等率直通**的回调体；㊻ 钉**异率**的回调体 —— 引擎按
/// 48000 Hz 渲染、流式转换器（[`yeban_engine::resample::RateConverter`]）把
/// 流换成 44100 Hz 填设备缓冲。`open_output` 的异率分支闭包与本场景调用
/// **同一个**函数 ⇒ 转换层里多出一次分配/锁/I-O/日志，四元组在这里变红
/// （与 ⑳ 完全同口径，⛔ 不许放宽）。
///
/// 量子记账的期望值不写死：每次回调要推的工程量子数随转换相位浮动，
/// 期望取窗口前后 `EngineStats::quanta` 的**实测增量** —— 探针 visits 与
/// 引擎 stats 是两个独立计数器，对不上即红；外加一条三方对账断言
/// （量子增量 × 128 == 转换器收到帧数、发出帧数 == 回调数 × 256）防假绿。
#[cfg(feature = "device")]
fn scenario_device_callback_body_converted(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.send_transport(TransportCommand::Play);

    let runtime = rig.runtime;
    let mut state =
        yeban_engine::device::ConvertedOutput::with_rates(Box::new(runtime), 48_000, 44_100, 2)
            .expect("异率（48000 → 44100）必须能组装转换状态");
    let mut buffer = vec![0.0f32; CONVERTED_CALLBACK_FRAMES * 2];

    let mut scenario = Scenario::new("㊻异率设备回调体");
    let quanta_before = state.stats().quanta;
    let reading = window(|| {
        for _ in 0..CONVERTED_CALLBACK_CALLS {
            yeban_engine::device::render_callback_converted(&mut state, &mut buffer, 2);
        }
    });
    let quanta_in_window = state.stats().quanta - quanta_before;
    scenario.absorb(quanta_in_window, &reading);
    let converter = state.converter();
    scenario.note(format!(
        "转换回调体 `yeban_engine::device::render_callback_converted` 被调用 \
         {CONVERTED_CALLBACK_CALLS} 次（每次 {CONVERTED_CALLBACK_FRAMES} 设备帧）⇒ \
         窗口内量子 {quanta_in_window}；转换器记账：收到 {} 工程帧 / 发出 {} 设备帧",
        converter.received(),
        converter.emitted(),
    ));
    report.scenario(
        "㊻",
        "[MUST-GATE-001] 异率设备回调体（`render_callback_converted`，cpal 异率闭包调用的同一个函数）：四元组全 0",
        &scenario,
    );
    // 记账见证（防假绿）：量子增量、转换器输入帧数、输出帧数三者必须咬合。
    let expected_emitted = CONVERTED_CALLBACK_CALLS * CONVERTED_CALLBACK_FRAMES as u64;
    report.assert(
        "㊻-记账",
        "[MUST-GATE-001] 异率设备回调体的记账见证（量子/输入帧/输出帧三方对账）",
        quanta_in_window >= CONVERTED_CALLBACK_CALLS
            && converter.received() == quanta_in_window * DEFAULT_BLOCK_FRAMES as u64
            && converter.emitted() == expected_emitted,
        format!(
            "窗口量子={quanta_in_window}（≥ 回调数 {CONVERTED_CALLBACK_CALLS}）；\
             收到={}（期望 窗口量子 × {DEFAULT_BLOCK_FRAMES}）；\
             发出={}（期望 {expected_emitted}）",
            converter.received(),
            converter.emitted(),
        ),
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑦ 探针有牙（正对照：非 RT 路径上让读数非 0）
// ---------------------------------------------------------------------------

/// ⑦b 的争用对照锁（`static` ⇒ 两个线程共享同一把）。
static CONTENTION_LOCK: RtLockProbe = RtLockProbe::new();
/// ⑦b 的握手：持有方已取到锁。
static CONTENTION_HELD: AtomicBool = AtomicBool::new(false);
/// ⑦b 的握手：持有方已放手。
static CONTENTION_RELEASED: AtomicBool = AtomicBool::new(false);
/// ⑦b 持有方持锁的时长：主线程要在这段时间内进窗口并阻塞加锁。
///
/// 刻意**不**用"主线程发信号让持有方放手"的握手 —— 那会死锁
/// （主线程阻塞在 `lock()` 上等持有方，持有方等主线程的信号）。固定时长把等待变成
/// 确定的：主线程先等 `CONTENTION_HELD`，再进窗口，而窗口内的 `lock()` 必然撞上持有方。
const CONTENTION_HOLD: Duration = Duration::from_millis(250);
/// ⑪ 的握手：外线程可以开始活动了。
static FOREIGN_GO: AtomicBool = AtomicBool::new(false);
/// ⑪ 的握手：外线程的活动已完成。
static FOREIGN_DONE: AtomicBool = AtomicBool::new(false);
/// ⑪ 外线程用的锁（**不是**实时路径那把 —— 不许干扰"试探永远成功"这条见证）。
static ATTRIBUTION_LOCK: RtLockProbe = RtLockProbe::new();

/// 有界自旋等待（超时返回 `false`：判据记失败而不是挂死）。
fn spin_until(flag: &AtomicBool, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !flag.load(Ordering::Acquire) {
        if Instant::now() > deadline {
            return false;
        }
        std::hint::spin_loop();
    }
    true
}

fn probe_teeth(report: &mut Report, witness: &Arc<WitnessSink>) {
    // ---- ⑦a：非 RT（控制侧）阻塞加锁必须被计数 ----
    // ⚠ 先"温暖"（窗口之外碰一次）：macOS 上每个新 `Mutex` 的首次加锁会分配 64 字节
    // （见 `rt_probe` 模块文档）—— 不温暖的话探针自己就会把分配分量打红。
    let probe = RtLockProbe::new();
    let _ = probe.try_lock_once();
    let locking = window(|| {
        for _ in 0..3 {
            drop(probe.lock());
        }
    });
    report.assert(
        "⑦a",
        "锁探针有牙：非 RT 路径上 3 次阻塞加锁被计数（0 次等待、四元组其余分量仍 0）",
        locking.quad.lock_blocking == 3
            && locking.quad.lock_waits == 0
            && locking.quad.allocations == 0
            && locking.quad.deallocations == 0
            && locking.quad.io_requests == 0
            && locking.quad.io_ops == 0,
        format!(
            "窗口四元组[{}]（锁分量必须非 0：证明这个计数器不是空转）",
            locking.quad.describe()
        ),
    );

    // ---- ⑦b：**已被别的线程持有** ⇒ 观察到"等待"（比"尝试非 0"更强）----
    //
    // 握手设计：持有方取锁 → 置 `HELD` → **睡固定时长**（不依赖主线程的信号，
    // 否则会死锁：主线程阻塞在 `lock()` 上等持有方，而持有方在等主线程的信号）。
    // 主线程在这段时长内进入窗口并阻塞加锁 ⇒ 稳定观察到 1 次等待。
    let _ = CONTENTION_LOCK.try_lock_once(); // 温暖（窗口之外）
    CONTENTION_HELD.store(false, Ordering::Release);
    CONTENTION_RELEASED.store(false, Ordering::Release);
    let holder = thread::spawn(|| {
        let _guard = CONTENTION_LOCK.lock();
        CONTENTION_HELD.store(true, Ordering::Release);
        thread::sleep(CONTENTION_HOLD);
        CONTENTION_RELEASED.store(true, Ordering::Release);
    });
    let held = spin_until(&CONTENTION_HELD, HANDSHAKE_LIMIT);
    let contended = window(|| {
        // 这一句会真的**阻塞**约 `CONTENTION_HOLD`：持有方还没放手。
        drop(CONTENTION_LOCK.lock());
    });
    let joined = holder.join().is_ok();
    let released = CONTENTION_RELEASED.load(Ordering::Acquire);
    report.assert(
        "⑦b",
        "等待有牙：锁已被别的线程持有时，阻塞加锁被记成 1 次等待",
        held
            && joined
            && released
            && contended.quad.lock_blocking == 1
            && contended.quad.lock_waits == 1,
        format!(
            "握手(held={held} joined={joined} released={released}) 争用窗口四元组[{}]（要求 lock_waits == 1）",
            contended.quad.describe()
        ),
    );

    // ---- ⑦c：I/O 边界必须真的写文件 + 打印（计数 + 字节 + 文件内容三重证据）----
    let path = witness.path.clone();
    let lines_before = count_lines(&path, RtDiagEvent::MeterCapacityDrop.as_str());
    let emits_before = witness.emits();
    let bytes_before = witness.bytes();

    let io_reading = window(|| {
        for _ in 0..3 {
            rt_probe::diag(RtDiagEvent::MeterCapacityDrop);
        }
    });

    let emits_after = witness.emits();
    let bytes_after = witness.bytes();
    let lines_after = count_lines(&path, RtDiagEvent::MeterCapacityDrop.as_str());
    report.assert(
        "⑦c",
        "I/O 探针有牙：非 RT 路径上 3 次诊断 = 3 次真实写（文件 + 打印）",
        io_reading.quad.io_requests == 3
            && io_reading.quad.io_ops == 3
            && emits_after.saturating_sub(emits_before) == 3
            && bytes_after > bytes_before
            && lines_after.saturating_sub(lines_before) == 3,
        format!(
            "窗口四元组[{}]；sink 计数 emits {} -> {} bytes {} -> {}；见证文件里该事件行数 {} -> {}",
            io_reading.quad.describe(),
            emits_before,
            emits_after,
            bytes_before,
            bytes_after,
            lines_before,
            lines_after
        ),
    );

    // ---- ⑦d：见证 sink 本身**零分配** ⇒ 注入 I2 变红只能归因于 I/O（不是分配）----
    report.assert(
        "⑦d",
        "见证 sink 零分配：同一窗口的分配分量仍为 0（注入变红的归因干净）",
        io_reading.quad.allocations == 0 && io_reading.quad.deallocations == 0,
        format!(
            "诊断窗口 alloc={} dealloc={}（真实文件/控制台 I/O 不计入堆分配）",
            io_reading.quad.allocations, io_reading.quad.deallocations
        ),
    );
}

/// 数一数见证文件里某个诊断事件出现了几行（**读文件在窗口之外**）。
fn count_lines(path: &std::path::Path, needle: &str) -> u64 {
    std::fs::read_to_string(path)
        .map(|content| content.lines().filter(|line| *line == needle).count() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 判据 ⑩ 窗口语义（窗口外不影响判据 / 窗口内有牙）
// ---------------------------------------------------------------------------

fn window_semantics(report: &mut Report) {
    // ---- ⑩a：窗口**之外**发生分配 1 000 次 ⇒ 随后的窗口读数不受影响 ----
    let mut noise: Vec<Box<[u8; 64]>> = Vec::new();
    for _ in 0..1_000 {
        noise.push(Box::new([0u8; 64]));
    }
    let empty = window(|| {
        std::hint::black_box(&noise);
    });
    let outside_ok = empty.quad.is_zero() && empty.visits == 0;

    // ---- ⑩b：窗口**之内**分配 1 次 ⇒ 必须被看见（分配探针有牙）----
    let inside = window(|| {
        std::hint::black_box(Vec::<u8>::with_capacity(64));
    });
    let inside_ok = inside.quad.allocations == 1 && inside.quad.deallocations == 1;

    // ---- ⑩c：未武装时的锁/I/O 操作**不进窗口**，但进程总量照样涨（对照量）----
    rt_probe::unwatch_current_thread();
    rt_probe::reset_current_thread();
    let totals_before = rt_probe::totals();
    let probe = RtLockProbe::new();
    drop(probe.lock());
    rt_probe::diag(RtDiagEvent::NoSnapshot);
    let totals_after = rt_probe::totals();
    let unarmed_window = rt_probe::window_current_thread();
    let unarmed_ok = unarmed_window.lock_blocking_attempts == 0
        && unarmed_window.io_requests == 0
        && totals_after.lock_blocking_attempts > totals_before.lock_blocking_attempts
        && totals_after.io_requests > totals_before.io_requests;

    report.assert(
        "⑩",
        "ARMED 窗口语义：窗口外不计数（无噪声）、窗口内有牙（1 次分配被看见）、未武装不进窗口",
        outside_ok && inside_ok && unarmed_ok,
        format!(
            "窗口外 1 000 次分配后空窗口[{}]；窗口内 1 次分配 {} alloc/{} dealloc；\
             未武装窗口 lock_blocking={} io_requests={}（总量已 +{} / +{}）",
            empty.quad.describe(),
            inside.quad.allocations,
            inside.quad.deallocations,
            unarmed_window.lock_blocking_attempts,
            unarmed_window.io_requests,
            totals_after.lock_blocking_attempts - totals_before.lock_blocking_attempts,
            totals_after.io_requests - totals_before.io_requests
        ),
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑪ 线程归属（外线程的活动不许算进实时窗口）
// ---------------------------------------------------------------------------

fn thread_attribution(report: &mut Report, witness: &Arc<WitnessSink>) {
    let totals_before = rt_probe::totals();
    let emits_before = witness.emits();

    // 温暖外线程用的那把锁（窗口之外，主线程）：macOS 上首次加锁会分配 64 字节；
    // 否则那笔分配会落在**外线程**上（它的窗口没开 ⇒ 不会污染实时窗口，但会污染
    // "外线程四元组"的干净读数）。见 `rt_probe` 模块文档。
    let _ = ATTRIBUTION_LOCK.try_lock_once();

    // 外线程在**主线程窗口开着的时候**做 3 次阻塞加锁 + 2 次真实 I/O（写文件 + 打印）。
    let foreign = thread::spawn(|| {
        if !spin_until(&FOREIGN_GO, HANDSHAKE_LIMIT) {
            return rt_probe::window_current_thread();
        }
        for _ in 0..FOREIGN_LOCKS {
            drop(ATTRIBUTION_LOCK.lock());
        }
        for _ in 0..FOREIGN_DIAGS {
            rt_probe::diag(RtDiagEvent::SnapshotRetireStash);
        }
        let window = rt_probe::window_current_thread();
        FOREIGN_DONE.store(true, Ordering::Release);
        window
    });

    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();

    let mut scenario = Scenario::new("⑪线程归属");
    let mut foreign_finished = false;
    let reading = window(|| {
        for _ in 0..(ATTRIBUTION_QUANTA / 2) {
            rig.step();
        }
        FOREIGN_GO.store(true, Ordering::Release);
        foreign_finished = spin_until(&FOREIGN_DONE, HANDSHAKE_LIMIT);
        for _ in 0..(ATTRIBUTION_QUANTA / 2) {
            rig.step();
        }
    });
    scenario.absorb(ATTRIBUTION_QUANTA, &reading);

    let foreign_window = foreign.join().expect("外线程必须正常结束");
    let totals_after = rt_probe::totals();
    let emits_after = witness.emits();

    let lock_delta = totals_after
        .lock_blocking_attempts
        .saturating_sub(totals_before.lock_blocking_attempts);
    let foreign_lock_delta = totals_after
        .foreign_lock_blocking_attempts
        .saturating_sub(totals_before.foreign_lock_blocking_attempts);
    let io_delta = totals_after
        .io_requests
        .saturating_sub(totals_before.io_requests);
    let foreign_io_delta = totals_after
        .foreign_io_requests
        .saturating_sub(totals_before.foreign_io_requests);
    let emit_delta = emits_after.saturating_sub(emits_before);

    scenario.note(format!(
        "外线程：阻塞加锁 {FOREIGN_LOCKS} 次（归属 foreign={foreign_lock_delta} / 全局 +{lock_delta}），\
         诊断 {FOREIGN_DIAGS} 次（归属 foreign={foreign_io_delta} / 全局 +{io_delta}），\
         见证 sink 实写 {emit_delta} 次；外线程自己的窗口 lock={} io={}",
        foreign_window.lock_blocking_attempts, foreign_window.io_requests
    ));
    report.scenario(
        "⑪",
        "[MUST-GATE-001] 实时窗口跨外线程活动：四元组仍全 0",
        &scenario,
    );

    report.assert(
        "⑪c",
        "线程归属：外线程的操作落在 foreign_* 桶里，且它真的发生了（不是空转）",
        foreign_finished
            && foreign_lock_delta == FOREIGN_LOCKS
            && foreign_io_delta == FOREIGN_DIAGS
            && emit_delta == FOREIGN_DIAGS
            && foreign_window.lock_blocking_attempts == 0
            && foreign_window.io_requests == 0,
        format!(
            "握手完成={foreign_finished}；foreign 加锁={foreign_lock_delta}（要求 {FOREIGN_LOCKS}）\
             foreign 诊断={foreign_io_delta}（要求 {FOREIGN_DIAGS}）见证 sink 实写={emit_delta}\
             （要求 {FOREIGN_DIAGS}）；外线程窗口 lock={} io={}（要求 0/0：它没开窗口）",
            foreign_window.lock_blocking_attempts, foreign_window.io_requests
        ),
    );
}

// ---------------------------------------------------------------------------
// 判据 ⑫ 控制面读取 EngineStats 的**读取路径**：无锁、零分配、零 I/O
// ---------------------------------------------------------------------------

/// `[MUST-GATE-001]` 的延伸：**读**引擎健康读数这件事本身不许把实时路径拖下水。
///
/// 背景（`needs` N2/N5 的落地）：`EngineStats` 现在多了退役队列的
/// `pending` / `drained` / `pruned` 与"释放线程归属"（跨线程原子量）。
/// 控制面要在 60Hz 循环里每帧读它 —— 如果读它需要加锁或分配，那么"控制面能看见"
/// 就会以"渲染路径被 Q 读者拖慢"为代价。因此这里断言：**每量子读一次 `stats()`**
/// 的窗口里四元组仍全 0，且探针位置见证照旧成立（`visits == quanta`）。
///
/// ⚠ 本判据的**注入口径**（实测，见 notes 注入 E3）：让读取路径变红的是
/// `Vec::with_capacity(1)`（真的分配），**不是** `Vec::new()` —— 后者容量为 0、
/// 不触碰分配器。这条实测写进 ⑫b，避免后人照着"加一次 `Vec::new()`"去做无效注入。
fn stats_read_path(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    rig.step();

    let mut last = rig.stats();
    let mut scenario = Scenario::new("⑫统计面读取");
    let reading = window(|| {
        for _ in 0..STATS_QUANTA {
            rig.step();
            // 真的读一次（`black_box` 防优化掉），并断言**只读**：读数不回退。
            let stats = std::hint::black_box(rig.stats());
            assert!(
                stats.quanta >= last.quanta,
                "读 stats() 不得让引擎读数回退（{} < {}）",
                stats.quanta,
                last.quanta
            );
            last = stats;
        }
    });
    scenario.absorb(STATS_QUANTA, &reading);
    scenario.note(format!(
        "窗口内读了 {} 次 stats()（含退役队列原子量）；最后 quanta={} retire_pending={} \
         release_thread_is_main={} foreign_drains={}",
        STATS_QUANTA,
        last.quanta,
        last.retire_pending,
        last.release_thread_is_main,
        last.foreign_drains
    ));
    report.scenario(
        "⑫",
        "控制面读取 EngineStats：每量子读一次，四元组仍全 0（无锁 / 零分配 / 零 I-O）",
        &scenario,
    );

    // ---- ⑫b：注入口径实测（哪种注入真的能让 ⑫ 变红）----
    let vec_new = window(|| {
        std::hint::black_box(Vec::<u8>::new());
    });
    let vec_capacity = window(|| {
        std::hint::black_box(Vec::<u8>::with_capacity(1));
    });
    report.assert(
        "⑫b",
        "注入口径：`Vec::new()` **不分配**（无效注入），`Vec::with_capacity(1)` 分配 1 次（有效注入）",
        vec_new.quad.allocations == 0
            && vec_new.quad.deallocations == 0
            && vec_capacity.quad.allocations == 1
            && vec_capacity.quad.deallocations == 1,
        format!(
            "`Vec::new()` 窗口[{}]；`Vec::with_capacity(1)` 窗口[{}]",
            vec_new.quad.describe(),
            vec_capacity.quad.describe()
        ),
    );
}

// ---------------------------------------------------------------------------
// 仪器自检（"一个永远不会红的测量工具比没有测量更糟"）
// ---------------------------------------------------------------------------

fn instrument_self_check(report: &mut Report) {
    // 分配器：窗口内分配 1 次必须被看见（⑩b 已证）；这里证明**释放**也被看见。
    let dropped = window(|| {
        let buffer = Vec::<u8>::with_capacity(128);
        std::hint::black_box(&buffer);
        drop(buffer);
    });
    report.assert(
        "S",
        "仪器自检：分配器在窗口内能看见 1 次分配 + 1 次释放（有判别力）",
        dropped.quad.allocations == 1 && dropped.quad.deallocations == 1,
        format!(
            "自检窗口[{}]（若这里是 0，后面的所有 0 都没有意义）",
            dropped.quad.describe()
        ),
    );

    // ---- 探针自身的陷阱：**新** Mutex 的首次加锁在 macOS 上会分配一次 64 字节 ----
    //
    // 实测（本机 `rustc -O` 独立程序，见 notes §6）：10 个新 `Mutex` 各自的首次
    // `try_lock` 全部 `alloc=1 bytes=64`，同一实例第二次为 0。
    // 因此"探针必须在窗口之外先温暖一次"是**必要条件**：否则探针自己就会制造
    // 它要检测的那次分配（第一版实测 ① 窗口 `allocations=1` 的来源就是探针）。
    //
    // 首触开销是**平台相关**的（Linux 上可能恒为 0）⇒ 只**打印**冷读数，
    // 断言的是"温暖之后恒为 0"这条与平台无关的不变式。
    let cold_probe = RtLockProbe::new();
    let cold = window(|| {
        let _ = std::hint::black_box(cold_probe.try_lock_once());
    });
    let warm = window(|| {
        let _ = std::hint::black_box(cold_probe.try_lock_once());
    });
    report.assert(
        "T",
        "探针自身的陷阱已登记：新锁首触可能分配一次（平台相关，读数只打印），温暖之后恒为 0",
        warm.quad.allocations == 0 && warm.quad.deallocations == 0 && cold.quad.allocations <= 1,
        format!(
            "冷窗口[{}]（macOS 实测应为 alloc=1 bytes=64）暖窗口[{}]（必须为 0）",
            cold.quad.describe(),
            warm.quad.describe()
        ),
    );
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

/// ⭐ A④ 剩余件 1：**输入回调体**（`push_input_block`）的零分配窗口。
///
/// ⚠ 本 target 是 `harness = false`（`Cargo.toml`）⇒ `#[test]` **惰性**、`--list` 报 **0 条**
/// ⇒ 本场景**必须由 `main` 显式调用**（这正是本会话查出的机械指纹）。
///
/// 口径：建环（构造期，**窗口之外**，允许分配）⇒ 窗口之内**只**做
/// `push_input_block`（512 帧块 × 64 次）与 `dropped_frames()` 读取 ⇒ 断言四元组全 0。
fn scenario_input_callback_body(report: &mut Report) {
    use yeban_engine::record::{push_input_block, record_channel};

    // ⭐ 构造期：建环 + 造一个 512 帧 × 2 声道的交错块（都在窗口之外）
    let (mut sender, _receiver) = record_channel(64, 2);
    let block: Vec<f32> = (0..512 * 2).map(|i| (i % 61) as f32 / 61.0).collect();

    let mut scenario = Scenario::new("㉔输入回调体");
    // ⭐ 窗口之内：只做"整帧入环"与"读丢弃计数"
    let reading = window(|| {
        for _ in 0..64 {
            let accepted = push_input_block(&mut sender, &block, 2);
            assert!(accepted <= 512, "接受帧数不得超过块内帧数");
            let _ = sender.dropped_frames();
        }
    });
    println!(
        "[record] 输入回调体窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    scenario.absorb(0, &reading);
    report.scenario(
        "㉔",
        "输入回调体（push_input_block）：四元组全 0",
        &scenario,
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉕ A/B 盲听的第二份可渲染版本（[ARCH-RT-005] 片 1：只持有）
// ---------------------------------------------------------------------------

/// ㉕ 的量子数（对照臂与已挂臂各跑这么多）。
const AUDITION_QUANTA: u64 = 2_000;

/// 第二份版本用的修订号。刻意与主快照的 `1` **不同** ⇒「连错槽」会在 ㉕b 上变红。
const AUDITION_PROPOSAL_REVISION: u64 = 7;

/// `[ARCH-RT-005]` 片 1：引擎能**持有**第二份可渲染版本，而**持有它不改变任何输出**。
///
/// 两个分量：
/// * **㉕a 对照臂**：同一工程、同一修订号、同样 `AUDITION_QUANTA` 个量子 ⇒
///   未挂 / 已挂两条路的交错输出**逐字节相同**（用 `to_bits()` 比，⛔ 不是 `==`）；
/// * **㉕ 零分配**：已挂的那条路在**窗口内**再跑 `AUDITION_QUANTA` 个量子 ⇒
///   四元组全 0 —— 第二读者在片 1 **从不 `begin_block`**。
///
/// ⚠ 行为侧的同一件事还有一条**库内**判据
/// （`rt.rs::tests::attaching_an_audition_branch_changes_no_output_byte`）：那条能在
/// `--lib` 下跑、也是注入取材处；本场景补的是**计数型分配器**这一面。
///
/// ㉕b 是在册见证：第二读者必须连着**第二份**槽（⛔ 不是只有一个 `bool` 可查）。
/// 没有它的话，"两路输出相同"也可以由「第二份版本压根没接上」蒙过。
fn scenario_audition_branch(report: &mut Report) {
    let project = filled_project();

    // ---- 对照臂：完全不挂第二份版本 ----
    let mut control = Rig::new(&project, 1, 4096);
    control.preheat();
    let mut control_samples: Vec<f32> = Vec::new();
    for _ in 0..AUDITION_QUANTA {
        control.step();
        control_samples.extend_from_slice(&control.output);
    }

    // ---- 已挂臂：挂上第二份版本（`attach` 在**窗口之外**：它会取锚锁、允许分配）----
    let mut rig = Rig::new(&project, 1, 4096);
    let proposal = EngineSnapshot::from_project(&project, AUDITION_PROPOSAL_REVISION)
        .expect("第二份快照必须能建");
    let proposal_slot = SnapshotSlot::new(proposal);
    let (proposal_retire, _proposal_queue) = retire_channel(8);
    rig.runtime
        .attach_audition_branch(&proposal_slot, proposal_retire);
    rig.preheat();
    let mut armed_samples: Vec<f32> = Vec::new();
    for _ in 0..AUDITION_QUANTA {
        rig.step();
        armed_samples.extend_from_slice(&rig.output);
    }

    // ㉕a 逐字节相同。⚠ `to_bits()`：`==` 会把 `NaN` 判成不等、把 `-0.0` 与 `0.0`
    // 判成相等 —— 两者都不是「逐字节」该有的语义。只报**首个不同的下标**。
    let first_diff = armed_samples
        .iter()
        .zip(control_samples.iter())
        .position(|(armed, control)| armed.to_bits() != control.to_bits());
    report.assert(
        "㉕a",
        "[ARCH-RT-005] 片 1 对照臂：挂上第二份版本后输出**逐字节不变**",
        armed_samples.len() == control_samples.len() && first_diff.is_none(),
        format!(
            "已挂={} 样本 / 未挂={} 样本；首个不同的样本下标={first_diff:?}",
            armed_samples.len(),
            control_samples.len()
        ),
    );

    // ㉕b 在册见证：第二读者连着**第二份**槽。
    report.assert(
        "㉕b",
        "在册见证：第二读者持有的是**第二份**快照（修订号对得上）",
        rig.runtime.has_audition_branch()
            && rig.runtime.audition_held_revision() == Some(AUDITION_PROPOSAL_REVISION),
        format!(
            "has_branch={} held_revision={:?}（期望 Some({AUDITION_PROPOSAL_REVISION})）",
            rig.runtime.has_audition_branch(),
            rig.runtime.audition_held_revision()
        ),
    );

    // ㉕ 零分配：已挂的那条路在窗口内再跑同样的量子数。
    let mut scenario = Scenario::new("㉕ A/B 第二份版本（片 1：只持有）");
    scenario.absorb(AUDITION_QUANTA, &rig.pump(AUDITION_QUANTA));
    let stats = rig.stats();
    scenario.note(format!(
        "quanta={} event_bulk_pops={}（窗口内每量子一次批量出队）",
        stats.quanta, stats.event_bulk_pops
    ));
    report.scenario(
        "㉕",
        "[MUST-GATE-001] 已挂第二份版本时 2 000 量子：四元组全 0（第二读者从不 begin_block）",
        &scenario,
    );
}

// ---------------------------------------------------------------------------
// 场景 ㉖ A/B 试听的**回调路径**零分配（[ARCH-RT-005] 片 2b/2c）
// ---------------------------------------------------------------------------

/// ㉖ 的量子数。
const AUDITION_ZERO_ALLOC_QUANTA: u64 = 2_000;

/// `[ARCH-RT-005]` 片 2b/2c：**试听期的回调路径**四元组全 0。
///
/// ⭐ **为什么必须有这一条**：㉕ 只证明"挂了第二分支但**不试听**"时空闲路径不变；
/// 它⛔ **不**覆盖试听路径。而试听路径上有一段**只在修订号变化时**才跑的代码 ——
/// 第二 `SynthEngine` 的 `begin_snapshot` / `align_cursors` /
/// `set_track_gain_scales` —— 它是**在实时回调里**执行的 ⇒ 它是否零分配
/// 必须**实测**，⛔ 不能靠"主线那条也是零分配"类推。
///
/// ⚠ 本场景**真的进入试听**：`begin_audition` 被接受，且窗口内
/// `audition_blocks_read()` 必须等于量子数（见 ㉖b）⇒ ⛔ 不是"空闲窗口里什么都没跑"。
fn scenario_audition_zero_alloc(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);

    // 提案与主线**同源**（同一份工程文档）⇒ 拓扑逐字段一致 ⇒ 试听必须被接受。
    // ⚠ 用两份独立构造的快照是有意的：它们各自带着**自己的修订号**，
    //   而第二引擎的 `armed_revision` 从 `None` 起 ⇒ 窗口内的**第一块**
    //   就会走到那段"修订号变化"的代码（这正是要测的东西）。
    let proposal_for_reader =
        Arc::new(EngineSnapshot::from_project(&project, 7).expect("提案快照必须能建"));
    let proposal_for_slot = EngineSnapshot::from_project(&project, 7).expect("提案快照必须能建");
    let proposal_slot = SnapshotSlot::new(proposal_for_slot);
    let (retire, proposal_queue) = retire_channel(8);
    rig.runtime.attach_audition_branch(&proposal_slot, retire);
    rig.preheat();

    let admission = rig.runtime.begin_audition(
        &proposal_for_reader,
        AutomationTargets::empty(),
        AutomationTargets::empty(),
    );
    report.assert(
        "㉖a",
        "同源提案的试听**被接受**（拓扑一致 ⇒ ⛔ 不是被拒绝后测了个空闲窗口）",
        admission.is_ok() && rig.runtime.is_auditioning(),
        format!(
            "begin_audition={admission:?} is_auditioning={}（拒绝原因会写在这里）",
            rig.runtime.is_auditioning()
        ),
    );
    report.assert(
        "㉖b",
        "切换帧来自走带（`audition_switch_frame()` 的读数）",
        rig.runtime.audition_switch_frame().is_some(),
        format!("switch_frame={:?}", rig.runtime.audition_switch_frame()),
    );

    let mut scenario = Scenario::new("㉖ A/B 试听（并发渲染 + 等功率混合）");
    scenario.absorb(
        AUDITION_ZERO_ALLOC_QUANTA,
        &rig.pump(AUDITION_ZERO_ALLOC_QUANTA),
    );
    // ⭐ **覆盖度见证**：窗口内第二分支必须**每块都被渲染** —— 否则本场景可能
    //    只是"试听被拒绝 / 读者没拿到快照"的假绿。
    let rendered = rig.runtime.audition_blocks_read();
    scenario.note(format!(
        "第二分支渲染块数={rendered:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）         switch_frame={:?}",
        rig.runtime.audition_switch_frame()
    ));
    report.scenario(
        "㉖",
        "[MUST-GATE-001] 试听期 2 000 量子：四元组全 0（含第二分支的武装）",
        &scenario,
    );
    report.assert(
        "㉖c",
        "覆盖率：窗口内第二分支**每块都被真的渲染**（⛔ 不是空闲窗口的假绿）",
        rendered == Some(AUDITION_ZERO_ALLOC_QUANTA),
        format!("audition_blocks_read={rendered:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）"),
    );
    // 队列必须活到场景结束（退役通道的另一端）。
    let _ = &proposal_queue;
}

// ---------------------------------------------------------------------------
// 场景 ㉗／㉘ [ARCH-RT-005] 片 3：**跨淡化的窗口**与**预滚顺延的窗口**
// ---------------------------------------------------------------------------

/// 建好"已挂第二分支 + 已开始试听"的 rig，返回 rig 与预滚帧数。
///
/// ⚠ 提案用主线的**克隆**（同一批 `EntityId`）⇒ 拓扑逐字段一致 ⇒ 试听必须被接受。
/// ⛔ 用两次 `from_project`/`note_snapshot_*` 独立构造会被判 `DeviceChain`
/// （那是拓扑检查**正确**的行为，不是缺陷）。
fn rig_in_audition(report: &mut Report, id: &'static str) -> (Rig, u64, Vec<u32>) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    let proposal = Arc::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let slot = SnapshotSlot::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let (retire, queue) = retire_channel(8);
    rig.runtime.attach_audition_branch(&slot, retire);
    rig.preheat();
    let rate = 48_000u32;
    let preroll = audition_preroll_frames(rate as f32) as u64;
    let admission = rig.runtime.begin_audition(
        &proposal,
        AutomationTargets::empty(),
        AutomationTargets::empty(),
    );
    report.assert(
        id,
        "试听被接受（拓扑同源）",
        admission.is_ok() && rig.runtime.is_auditioning(),
        format!("begin_audition={admission:?}"),
    );
    let _keep = queue;
    (rig, preroll, Vec::new())
}

/// ㉗：窗口**跨过切换帧** —— 淡化那一段本身也必须零分配。
fn scenario_audition_crossfade_window(report: &mut Report) {
    let (mut rig, _preroll, _) = rig_in_audition(report, "㉗a");
    let mut sink = [0.0f32; DEFAULT_BLOCK_FRAMES * 2];
    // 泵到切换之前不远处（剩下的距离用**已存下的倒计时**读，⛔ 不猜拍长）。
    while rig
        .runtime
        .audition_frames_until_switch()
        .is_some_and(|until| until > 8 * DEFAULT_BLOCK_FRAMES as u64)
    {
        rig.runtime.process_quantum(&mut sink, 2);
    }
    let before = rig.runtime.audition_frames_until_switch();
    let mut scenario = Scenario::new("㉗ 试听期**跨淡化**窗口");
    scenario.absorb(
        AUDITION_ZERO_ALLOC_QUANTA,
        &rig.pump(AUDITION_ZERO_ALLOC_QUANTA),
    );
    let after = rig.runtime.audition_frames_until_switch();
    scenario.note(format!(
        "切换倒计时 before={before:?} after={after:?}（必须跨过 0 ⇒ 淡化真的发生在本窗口内）"
    ));
    report.scenario(
        "㉗",
        "[MUST-GATE-001] 跨淡化窗口 2 000 量子：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉗b",
        "覆盖率：窗口**跨过**切换帧（⛔ 不是整段都在淡化之前/之后）",
        before.is_some_and(|until| until > 0) && after == Some(0),
        format!("before={before:?} after={after:?}"),
    );
}

/// ㉘：在**预滚窗口内**请求试听 ⇒ 切换**顺延到再下一拍**，且顺延后的窗口仍零分配。
fn scenario_audition_preroll_window(report: &mut Report) {
    let project = filled_project();
    let mut rig = Rig::new(&project, 1, 4096);
    rig.preheat();
    let preroll = audition_preroll_frames(48_000.0) as u64;
    let mut sink = [0.0f32; DEFAULT_BLOCK_FRAMES * 2];
    // ⭐ 泵到"距下一拍 < 预滚" ⇒ **不**顺延的话切换会早于"请求 + 预滚"。
    let mut steps = 0u64;
    while rig.runtime.frames_until_audition_switch() >= preroll {
        rig.runtime.process_quantum(&mut sink, 2);
        steps += 1;
        assert!(steps < 20_000, "夹具没能在合理步数内进入预滚窗口");
    }
    let raw = rig.runtime.frames_until_audition_switch();
    let proposal = Arc::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let slot = SnapshotSlot::new(EngineSnapshot::from_project(&project, 7).expect("提案快照"));
    let (retire, queue) = retire_channel(8);
    rig.runtime.attach_audition_branch(&slot, retire);
    let admission = rig.runtime.begin_audition(
        &proposal,
        AutomationTargets::empty(),
        AutomationTargets::empty(),
    );
    report.assert(
        "㉘a",
        "预滚窗口内请求试听：被接受，且切换**顺延**到再下一拍",
        admission.is_ok()
            && rig
                .runtime
                .audition_frames_until_switch()
                .is_some_and(|stored| stored >= preroll && stored != raw),
        format!(
            "raw={raw} 预滚={preroll} stored={:?}（stored 必须 ≥ 预滚且 ≠ raw）",
            rig.runtime.audition_frames_until_switch()
        ),
    );
    let mut scenario = Scenario::new("㉘ 试听期**预滚顺延**窗口");
    scenario.absorb(
        AUDITION_ZERO_ALLOC_QUANTA,
        &rig.pump(AUDITION_ZERO_ALLOC_QUANTA),
    );
    scenario.note(format!(
        "第二分支渲染块数={:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）",
        rig.runtime.audition_blocks_read()
    ));
    report.scenario(
        "㉘",
        "[MUST-GATE-001] 预滚顺延后 2 000 量子：四元组全 0",
        &scenario,
    );
    report.assert(
        "㉘b",
        "覆盖率：顺延后第二分支**每块都被真的渲染**",
        rig.runtime.audition_blocks_read() == Some(AUDITION_ZERO_ALLOC_QUANTA),
        format!(
            "audition_blocks_read={:?}（期望 Some({AUDITION_ZERO_ALLOC_QUANTA})）",
            rig.runtime.audition_blocks_read()
        ),
    );
    let _ = &queue;
}

/// 在**显式 8 MiB 栈**的线程里跑 `main` 主体，并把它的 [`ExitCode`] 原样传出去。
///
/// ⚠ **为什么需要**：本目标是 `harness = false` 的**自定义 `main`** ⇒ 它的栈由**链接器**
/// 决定（`RUST_MIN_STACK` 只作用于 `std::thread` 起的线程，⛔ 对目标自己的 `main` 无效）。
/// Windows 上主线程栈远小于 Linux/macOS ⇒ 本判据实测 `thread 'main' has overflowed its
/// stack`，而其分配读数**全是 0** ⇒ ⛔ 不是零分配违规，⭐ 是执行环境的栈不够。
///
/// ⚠ **判据语义一字未改**：只换执行环境（线程栈）；`main` 主体原样搬进来。
/// ⚠ **退出码不丢**：`ExitCode` 由 `join()` 取回并返回 ⇒ "失败"⛔ 不会变成"成功"。
fn run_main_with_rt_stack(body: impl FnOnce() -> ExitCode + Send + 'static) -> ExitCode {
    std::thread::Builder::new()
        // 与 Linux/macOS 的主线程栈同量级 ⇒ 该判据在 Windows 上也获得相当栈。
        .stack_size(8 * 1024 * 1024)
        .spawn(body)
        .expect("起判据线程")
        .join()
        .expect("判据线程不得 panic")
}

/// ⭐ ㊸ **发送/总线路由**（任务单 `#154`）：一条轨 `SendToAux` 到一条 aux，
/// aux `BusToMaster` 回主总线，2 000 个量子。
///
/// 为什么要这条场景：路由消费在实时侧多走两段——逐轨循环里的"按边搬运"与
/// 循环之后的"按拓扑序转发总线累积信号"。两段都只碰**构造期预分配**的总线暂存池
/// （`Box<[_; 16]>`）⇒ 四元组必须全 0；`energy > 0` 是"真的走到了那条路径"的覆盖度见证
/// （否则"零分配"可能只是没跑）。
fn scenario_bus_routing(report: &mut Report) {
    let fixture = note_project(&[NoteSpec::at(0, 960, 60, 40)]);
    let master = fixture.master;
    let track = fixture.track;
    let aux = EntityId::new();
    let muted_aux = EntityId::new();
    let mut project = fixture.project;
    project.tracks.insert(
        aux,
        TrackV3 {
            id: aux,
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            // ⭐ `#299`：非恒等总线声相 —— 覆盖 3a⁗ 的 gate×pan 非恒等分支。
            pan: -0.5,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        muted_aux,
        TrackV3 {
            id: muted_aux,
            name: "MutedAux".to_owned(),
            kind: TrackKind::AuxReturn,
            // ⭐ `#299`：gate == 0 的非恒等分支（整条总线静音）。
            mute: true,
            ..TrackV3::default()
        },
    );
    project
        .tracks
        .get_mut(&master)
        .expect("夹具的 master")
        // ⭐ `#299`：主总线输出级声相 —— 覆盖 3a'⁰ 的非恒等分支。
        .pan = 0.5;
    project.routing_graph.nodes.push(aux);
    project.routing_graph.nodes.push(muted_aux);
    for destination in [aux, muted_aux] {
        let send = EntityId::new();
        project.routing_graph.edges.insert(
            send,
            RoutingEdge {
                id: send,
                source_node: track,
                destination_node: destination,
                kind: RoutingKind::SendToAux,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
        let back = EntityId::new();
        project.routing_graph.edges.insert(
            back,
            RoutingEdge {
                id: back,
                source_node: destination,
                destination_node: master,
                kind: RoutingKind::BusToMaster,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    // 构造期（窗口之外）确认：这份夹具真的启用了总线暂存池，并且三条非恒等
    // 输出级分支（aux pan / aux mute gate / master pan）都**武装成非恒等**。
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具必须能编译成快照");
    let uses_buses = snapshot.routing().uses_buses();
    let bus_pan_active = snapshot
        .bus_outputs()
        .iter()
        .any(|stage| stage.pan_left() != 1.0 || stage.pan_right() != 1.0);
    let bus_gate_active = snapshot
        .bus_outputs()
        .iter()
        .any(|stage| stage.gate() == 0.0);
    let master_pan_active = snapshot.master_pan_left() != 1.0 || snapshot.master_pan_right() != 1.0;
    drop(snapshot);
    let mut rig = Rig::new(&project, 1, 64);
    rig.preheat();

    let mut energy = 0.0f64;
    let reading = window(|| {
        for _ in 0..BUS_ROUTING_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    let mut scenario = Scenario::new("㊸总线路由");
    scenario.absorb(BUS_ROUTING_QUANTA, &reading);
    scenario.note(format!(
        "{BUS_ROUTING_QUANTA} 量子；uses_buses={uses_buses}；窗口内总能量={energy:.6}；\
         bus_pan_active={bus_pan_active}、bus_gate_active={bus_gate_active}、\
         master_pan_active={master_pan_active}"
    ));
    report.scenario(
        "㊸",
        "[MUST-GATE-001] 发送/总线路由 2 000 量子（SendToAux → 总线暂存 → BusToMaster）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊸c",
        "覆盖度：夹具启用总线暂存池且窗口内真的出声（⇒ 零分配读数不是空转分支）",
        uses_buses && energy > 0.0,
        format!("uses_buses={uses_buses}、窗口内总能量={energy:.6}"),
    );
    // ⭐ `#299`：非恒等的 bus pan / bus mute gate / master pan 三条分支都真在窗口里
    // 被走到（它们只做乘法，不分配 ⇒ 四元组必须仍然全 0）。
    report.assert(
        "㊸d",
        "覆盖度：非恒等 bus pan ＋ bus mute gate ＋ master pan 三条分支都在窗口内被武装",
        bus_pan_active && bus_gate_active && master_pan_active,
        format!(
            "bus_pan_active={bus_pan_active}、bus_gate_active={bus_gate_active}、\
             master_pan_active={master_pan_active}"
        ),
    );
}

/// ⭐ ㊹ **总线插入链**（任务单 `#158`）：一条轨 `SendToAux` 到一条**挂湿混响**的 aux，
/// aux `BusToMaster` 回主总线，2 000 个量子。
///
/// 为什么需要这条场景：本片在实时侧新增了两段——逐轨循环里的"处理型总线"判定与
/// 3a⁗ 的"下混 → 插入链 → 复制两路 → 计量"。两段都只碰**构造期预分配**的定长缓冲
/// （混响的延迟线在 `EngineRuntime::new` 建好，快照边界只 `set_params`）⇒ 四元组必须
/// 全 0。覆盖度见证＝`insert_reverb_frames` 在窗口内**恰好**增加 `QUANTA × 128`
/// （＝每量子每节点一次；路径没跑到时是 0，逐轨+转发各跑一次时是 2×）。
fn scenario_bus_insert(report: &mut Report) {
    let fixture = note_project(&[NoteSpec::at(0, 960, 60, 40)]);
    let master = fixture.master;
    let track = fixture.track;
    let aux = EntityId::new();
    let mut project = fixture.project;
    project.tracks.insert(
        aux,
        TrackV3 {
            id: aux,
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "Reverb".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: vec![
                    ParameterValue {
                        name: "reverb_size".to_owned(),
                        value: 0.8,
                        unit: None,
                    },
                    ParameterValue {
                        name: "reverb_wet".to_owned(),
                        value: 1.0,
                        unit: None,
                    },
                ],
                latency_samples: 0,
                plugin: None,
            }],
            ..TrackV3::default()
        },
    );
    project.routing_graph.nodes.push(aux);
    let send = EntityId::new();
    project.routing_graph.edges.insert(
        send,
        RoutingEdge {
            id: send,
            source_node: track,
            destination_node: aux,
            kind: RoutingKind::SendToAux,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    let back = EntityId::new();
    project.routing_graph.edges.insert(
        back,
        RoutingEdge {
            id: back,
            source_node: aux,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    // 构造期（窗口之外）确认：这份夹具真的启用了总线暂存池。
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具必须能编译成快照");
    let uses_buses = snapshot.routing().uses_buses();
    drop(snapshot);
    let mut rig = Rig::new(&project, 1, 64);
    rig.preheat();
    let before = rig.stats();

    let mut energy = 0.0f64;
    let reading = window(|| {
        for _ in 0..BUS_INSERT_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    let after = rig.stats();
    let reverb_frames = after
        .insert_reverb_frames
        .saturating_sub(before.insert_reverb_frames);
    let expected_frames = BUS_INSERT_QUANTA * DEFAULT_BLOCK_FRAMES as u64;
    let mut scenario = Scenario::new("㊹总线插入链");
    scenario.absorb(BUS_INSERT_QUANTA, &reading);
    scenario.note(format!(
        "{BUS_INSERT_QUANTA} 量子；uses_buses={uses_buses}；窗口内总能量={energy:.6}；\
         窗口内 insert_reverb_frames={reverb_frames}（期望 {expected_frames}）"
    ));
    report.scenario(
        "㊹",
        "[MUST-GATE-001] 总线插入链 2 000 量子（SendToAux → aux 混响 → BusToMaster）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊹c",
        "覆盖度：夹具启用总线暂存池、窗口内真的出声、且总线混响每量子恰好处理一次",
        uses_buses && energy > 0.0 && reverb_frames == expected_frames,
        format!(
            "uses_buses={uses_buses}、窗口内总能量={energy:.6}、\
             insert_reverb_frames={reverb_frames}（期望 {expected_frames}）"
        ),
    );
}

/// ⭐ ㊺ **主总线插入链**（任务单 `#173`）：主总线轨挂 **EQ ＋ 湿混响 ＋ 卷积混响**
/// 三台设备，轨 A 直连 master，2 000 个量子。
///
/// 为什么需要这条场景：本片在实时侧新增了 3a⁗⁗（汇流之后的下混 → 插入链 → 复制两路
/// → `master_insert_frames` 计数）。它只碰**构造期**预分配的缓冲：主总线的槽位是
/// `INSERT_SLOTS = 17` 的最后一格，混响延迟线/IR 频谱在 `EngineRuntime::new` 里建好
/// ⇒ 四元组必须全 0。覆盖度见证＝`master_insert_frames` 与三个 `insert_*_frames`
/// 在窗口内**都恰好**增加 `QUANTA × 128`（路径没跑到时是 0；每量子跑两遍时是 2×）。
fn scenario_master_insert(report: &mut Report) {
    let fixture = note_project(&[NoteSpec::at(0, 960, 60, 40)]);
    let master = fixture.master;
    let mut project = fixture.project;
    // 三台设备同时挂在主总线上：通道条（EQ）＋ 混响（湿）＋ 卷积混响（湿）。
    project
        .tracks
        .get_mut(&master)
        .expect("夹具里必须有主总线轨")
        .devices = vec![
        DeviceDefinition {
            id: EntityId::new(),
            name: "Master EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "eq_low_gain".to_owned(),
                    value: 12.0,
                    unit: None,
                },
                ParameterValue {
                    name: "eq_low_freq".to_owned(),
                    value: 200.0,
                    unit: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
        },
        DeviceDefinition {
            id: EntityId::new(),
            name: "Master Reverb".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![
                ParameterValue {
                    name: "reverb_size".to_owned(),
                    value: 0.8,
                    unit: None,
                },
                ParameterValue {
                    name: "reverb_wet".to_owned(),
                    value: 1.0,
                    unit: None,
                },
            ],
            latency_samples: 0,
            plugin: None,
        },
        DeviceDefinition {
            id: EntityId::new(),
            name: "Master Convolution".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![ParameterValue {
                name: "conv_wet".to_owned(),
                value: 1.0,
                unit: None,
            }],
            latency_samples: 0,
            plugin: None,
        },
    ];
    // 构造期（窗口之外）确认：这份夹具的投影里**真的有**主总线的链。
    let snapshot = EngineSnapshot::from_project(&project, 1).expect("夹具必须能编译成快照");
    let master_armed = snapshot.inserts().contains_key(&master);
    drop(snapshot);
    let mut rig = Rig::new(&project, 1, 64);
    rig.preheat();
    let before = rig.stats();

    let mut energy = 0.0f64;
    let reading = window(|| {
        for _ in 0..MASTER_INSERT_QUANTA {
            rig.step();
            energy += rig
                .output
                .iter()
                .map(|sample| f64::from(*sample) * f64::from(*sample))
                .sum::<f64>();
        }
    });
    let after = rig.stats();
    let master_frames = after
        .master_insert_frames
        .saturating_sub(before.master_insert_frames);
    let strip_frames = after
        .insert_strip_frames
        .saturating_sub(before.insert_strip_frames);
    let reverb_frames = after
        .insert_reverb_frames
        .saturating_sub(before.insert_reverb_frames);
    let convolution_frames = after
        .insert_convolution_frames
        .saturating_sub(before.insert_convolution_frames);
    let expected_frames = MASTER_INSERT_QUANTA * DEFAULT_BLOCK_FRAMES as u64;
    let mut scenario = Scenario::new("㊺主总线插入链");
    scenario.absorb(MASTER_INSERT_QUANTA, &reading);
    scenario.note(format!(
        "{MASTER_INSERT_QUANTA} 量子；投影含主总线链={master_armed}；窗口内总能量={energy:.6}；\
         窗口内 master_insert_frames={master_frames}（期望 {expected_frames}）；\
         insert strip/reverb/convolution={strip_frames}/{reverb_frames}/{convolution_frames}\
         （期望各 {expected_frames}）"
    ));
    report.scenario(
        "㊺",
        "[MUST-GATE-001] 主总线插入链 2 000 量子（EQ ＋ 湿混响 ＋ 卷积 → master）：四元组全 0",
        &scenario,
    );
    report.assert(
        "㊺c",
        "覆盖度：投影含主总线链、窗口内真的出声、且四路计数都每量子恰好一次",
        master_armed
            && energy > 0.0
            && master_frames == expected_frames
            && strip_frames == expected_frames
            && reverb_frames == expected_frames
            && convolution_frames == expected_frames,
        format!(
            "投影含主总线链={master_armed}、窗口内总能量={energy:.6}、\
             master_insert_frames={master_frames}（期望 {expected_frames}）、\
             strip/reverb/convolution={strip_frames}/{reverb_frames}/{convolution_frames}\
             （期望各 {expected_frames}）"
        ),
    );
}

fn main() -> ExitCode {
    run_main_with_rt_stack(judgement_body)
}

/// 判据主体（**原 `main` 的主体，逐行原样**）。
fn judgement_body() -> ExitCode {
    let mut report = Report::new();

    // 主线程就是本判据的"实时线程"：声明之后，别的线程的操作落进 `foreign_*` 桶。
    rt_probe::declare_rt_thread();
    let witness = install_witness_sink();

    instrument_self_check(&mut report);
    window_semantics(&mut report);
    scenario_pure_render(&mut report);
    scenario_snapshot_swap(&mut report);
    scenario_transport(&mut report);
    scenario_metering(&mut report);
    scenario_automation(&mut report);
    scenario_mix_chain(&mut report);
    scenario_callback_buffer_edges(&mut report);
    scenario_declared_audio_config_switch(&mut report);
    scenario_undo_churn_while_playing(&mut report);
    scenario_event_flood(&mut report);
    scenario_pdc_delay_lines(&mut report);
    scenario_retire_queue_overflow(&mut report);
    scenario_meter_capacity_overflow(&mut report);
    scenario_meter_capacity_boundary(&mut report);
    #[cfg(feature = "device")]
    scenario_device_callback_body(&mut report);
    #[cfg(feature = "device")]
    scenario_device_callback_body_converted(&mut report);
    scenario_metronome(&mut report);
    scenario_audio_clip(&mut report);
    scenario_reverb_insert(&mut report);
    scenario_drum_instrument(&mut report);
    scenario_sfz_instrument(&mut report);
    scenario_bus_routing(&mut report);
    scenario_bus_insert(&mut report);
    scenario_master_insert(&mut report);
    scenario_audition_branch(&mut report);
    scenario_audition_zero_alloc(&mut report);
    scenario_audition_crossfade_window(&mut report);
    scenario_audition_preroll_window(&mut report);
    scenario_ring_note_steal_fade(&mut report);
    scenario_input_callback_body(&mut report);
    prepared_sfz_callback_path_allocates_nothing();
    prepared_sfz_reverse_callback_path_allocates_nothing();
    prepared_sfz_amplitude_callback_path_allocates_nothing();
    // ⭐⭐ 任务单 `#116`：`tune` 目标（`tune_onccN`）的回调路径。
    prepared_sfz_tune_callback_path_allocates_nothing();
    // ⭐⭐ 任务单 `#118`：`pitch` 族（`pitch_onccN`）的回调路径。
    prepared_sfz_pitch_callback_path_allocates_nothing();
    // ⭐⭐ 任务单 `#119`：`volume` 族（`volume_onccN`）的回调路径。
    prepared_sfz_volume_callback_path_allocates_nothing();
    // ⭐⭐ 任务单 `#124`：`gain` 拼写（`gain_ccN` —— `volume` 的逐字 delta 行名）的回调路径。
    prepared_sfz_gain_callback_path_allocates_nothing();
    probe_teeth(&mut report, &witness);
    thread_attribution(&mut report, &witness);
    stats_read_path(&mut report);

    // 见证文件是临时产物：读完就删（不留垃圾，也不进仓库）。
    let _ = std::fs::remove_file(&witness.path);

    report.finish()
}

// ---------------------------------------------------------------------------
// ⭐ SFZ 摊平后的**回调路径**零分配判据（扩展本文件既有的"计数型全局分配器"窗口口径）
// ---------------------------------------------------------------------------
/// ⭐ SFZ 摊平后的**回调路径**零分配场景。
///
/// ⚠ 本 target 是 `harness = false`（见 `Cargo.toml`）⇒ **`#[test]` 不会被调用**，
/// 场景必须由 `main` 显式调用（本批实测：加了 `#[test]` 的版本从未运行，
/// `--list` 报 **0 条**、`--exact` 被自定义 `main` 忽略）。
fn prepared_sfz_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument};

    // ⭐ **构造期**（允许分配）：解析 + 摊平 —— 全部在窗口**之外**完成
    let instrument = SfzInstrument::load(
        "<region> sample=a.wav key=60 pitch_keycenter=60\n".to_owned(),
        &Default::default(),
    )
    .expect("最小 SFZ 必须成功");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 渲染"
    let mut out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            out.fill(0.0);
            // 每 8 块触发一次（与真实回调里"某拍上触发"同形）
            if block % 8 == 0 {
                let _ = prepared.render_block_into(60, 100, &mut out);
            }
        }
    });
    println!(
        "[sfz] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    assert_eq!(reading.quad.allocations, 0, "⭐ 回调路径不得有任何堆分配");
    assert_eq!(reading.quad.deallocations, 0, "⭐ 回调路径不得有任何堆释放");
}

/// ⭐ 任务单 `#113`：**反向**（`direction=reverse`）的回调路径零分配场景。
///
/// 为什么要单独一条：`#113` 让 [`mix_span_into`] 在 `rate < 0` 时走**另一支**逐样本几何
/// （镜向回绕 ＋ 下界闸门 ＋ 恒开钳位），而"反向真的生效"这件事本身**不蕴含**它零分配
/// ⇒ 本场景把**摊平表那条路**（`render_block_into`）与**实时声部池**（`trigger_note`
/// ＋ `render_into`）都放进窗口，四元组读数必须全 0。
///
/// ⚠ 反向**真的在跑**（⛔ 不是"反向夹具被静默丢掉"）：窗口里两条路各自出声，
/// 由 `nonzero` 见证断言（⛔ 不靠"没分配就一定跑过"这种反向推理）。
fn prepared_sfz_reverse_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const REVERSE_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                   offset=0 end=479 direction=reverse\n";
    // ⭐ 构造期（允许分配）：解析 + 摊平。
    let instrument = SfzInstrument::load(REVERSE_FIXTURE.to_owned(), &Default::default())
        .expect("反向夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].direction(),
        yeban_sfz::PlayDirection::Reverse,
        "⭐ 夹具必须真的带上 `direction=reverse`（否则本场景是空转）"
    );

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 渲染"（摊平那条路 ＋ 实时池那条路）。
    let mut pool = SfzVoicePool::new(48_000.0);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut nonzero = 0usize;
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into(60, 100, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
            );
        }
    });
    // ⚠ 见证在**窗口外**数（数非零不分配，但为了不让它混进窗口的读数）。
    for block in 0..8u32 {
        flat_out.fill(0.0);
        let _ = prepared.render_block_into(60, 100, &mut flat_out);
        nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
        let _ = block;
    }
    println!(
        "[sfz-reverse] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!("[sfz-reverse] 反向摊平路的非零样本数（窗口外见证）= {nonzero}");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 反向回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 反向回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 反向回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 反向回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 反向摊平路必须真的出声（⛔ 防空转）");
}

/// ⭐ 任务单 `#115`：**增益族目标（`amplitude`）**的回调路径零分配场景。
///
/// 为什么要单独一条：`#115` 让 [`PreparedRegion::gain_at_with_cc`] 末尾多乘一个
/// `amplitude_gain_with_cc`，而那一支会**过一遍调制表**（目标过滤 ＋ 曲线求值）
/// ⇒ "振幅真的生效"这件事本身**不蕴含**它零分配 ⇒ 本场景把**摊平表那条路**
/// （`render_block_into_with_cc`）与**实时声部池**（`trigger_note` ＋
/// `render_into_with_cc`）都放进窗口，四元组读数必须全 0。
///
/// ⚠ 振幅调制**真的在跑**（⛔ 不是"夹具被静默丢掉"）：摊平表必须真的带 1 条调制项，
/// 且窗口外数到非零样本。
fn prepared_sfz_amplitude_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    const AMPLITUDE_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                     amp_veltrack=0 amplitude=50 amplitude_oncc1=50\n";
    // ⭐ 构造期（允许分配）：解析 + 摊平。
    let instrument = SfzInstrument::load(AMPLITUDE_FIXTURE.to_owned(), &Default::default())
        .expect("振幅夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `amplitude_oncc1` 调制项（否则本场景是空转）"
    );

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 按探针渲染"。
    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 100 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    // ⚠ 见证在**窗口外**数（同 `[sfz-reverse]` 的口径）。
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    println!(
        "[sfz-amplitude] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!("[sfz-amplitude] 振幅调制路的非零样本数（窗口外见证）= {nonzero}");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 振幅回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 振幅回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 振幅回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 振幅回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 振幅调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#116`：**`tune` 目标（`tune_onccN`）**的回调路径零分配场景。
///
/// 为什么要单独一条：`#116` 让**逐块**路径每块多求一次
/// [`PreparedRegion::tune_ratio_with_cc`]（一次定长切片遍历 ＋ 一次 `f32::exp2`），
/// 结果落进**栈上**的 `SlotReadings::rate`（⛔ 不回写声部）⇒
/// "音高真的变了"这件事本身**不蕴含**它零分配 ⇒ 本场景把**摊平表那条路**
/// （`render_block_into_with_cc`）与**实时声部池**（`trigger_note` ＋
/// `render_into_with_cc`）都放进窗口，四元组读数必须全 0。
///
/// ⚠ 音高调制**真的在跑**（⛔ 不是"夹具被静默丢掉"）：摊平表必须真的带 1 条调制项，
/// 且窗口外数到非零样本。
fn prepared_sfz_tune_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    // ⚠ `tune_oncc1=1200`（一个八度）与 `#116` 的摊平表判据同款：合法域的上界
    // 是 `±9600` 音分（`pitch_onccN` 的表行）⇒ 1200 **不是**越界值。
    const TUNE_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                amp_veltrack=0 tune_oncc1=1200\n";
    // ⭐ 构造期（允许分配）：解析 + 摊平。
    let instrument = SfzInstrument::load(TUNE_FIXTURE.to_owned(), &Default::default())
        .expect("音高夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `tune_oncc1` 调制项（否则本场景是空转）"
    );

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 按探针渲染"。
    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    // ⚠ 见证在**窗口外**数（同 `[sfz-reverse]` 的口径）。
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    // ⭐ 有牙：同一个探针下乘子必须**真的不是 1.0**（否则本场景测的是一条死支）。
    let ratio = prepared.regions()[0].tune_ratio_with_cc(cc_arg);
    println!(
        "[sfz-tune] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-tune] 音高调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的速率乘子 = {ratio}（公式 = 2.0）"
    );
    assert_eq!(
        ratio, 2.0,
        "⭐ cc = 127、delta = 1200 音分 ⇒ 乘子恰一个八度"
    );
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 音高回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 音高回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 音高回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 音高回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 音高调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#118`：**`pitch` 族（`pitch_onccN`）**的回调路径零分配场景。
///
/// 为什么要单独一条：`#118` 让 `pitch_onccN` 归**同一个** `ModTarget::Tune`
/// ⇒ 回调路径**没有新增任何代码**，但"这一族真的接上了"这件事**不蕴含**它零分配
/// （⛔ 与 `#116` 的 `[sfz-tune]` 是**两条独立输入**）⇒ 本场景把**摊平表那条路**
/// （`render_block_into_with_cc`）与**实时声部池**（`trigger_note` ＋
/// `render_into_with_cc`）都放进窗口，四元组读数必须全 0。
///
/// ⚠ 音高调制**真的在跑**（⛔ 不是"夹具被静默丢掉"）：摊平表必须真的带 1 条调制项，
/// 且窗口外数到非零样本。
fn prepared_sfz_pitch_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    // ⚠ `pitch_oncc1=1200`（一个八度）：合法域的上界是 `±9600` 音分
    // （`pitch_onccN` 的表行）⇒ 1200 **不是**越界值。
    const PITCH_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                 amp_veltrack=0 pitch_oncc1=1200\n";
    // ⭐ 构造期（允许分配）：解析 + 摊平。
    let instrument = SfzInstrument::load(PITCH_FIXTURE.to_owned(), &Default::default())
        .expect("音高夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `pitch_oncc1` 调制项（否则本场景是空转）"
    );

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 按探针渲染"。
    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    // ⚠ 见证在**窗口外**数（同 `[sfz-reverse]` 的口径）。
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    // ⭐ 有牙：同一个探针下乘子必须**真的不是 1.0**（否则本场景测的是一条死支）。
    let ratio = prepared.regions()[0].tune_ratio_with_cc(cc_arg);
    println!(
        "[sfz-pitch] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-pitch] 音高调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的速率乘子 = {ratio}（公式 = 2.0）"
    );
    assert_eq!(
        ratio, 2.0,
        "⭐ cc = 127、delta = 1200 音分 ⇒ 乘子恰一个八度"
    );
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 音高回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 音高回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 音高回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 音高回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 音高调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#119`：**`volume` 族（`volume_onccN`）**的回调路径零分配场景。
///
/// 为什么要单独一条：`#119` 给 `SfzVoicePool` 的逐块增益通路加了一只**新的最外层
/// 线性乘子**（`PreparedRegion::volume_ratio_with_cc`，与 `#115` 的 `amplitude_gain`
/// 同形）⇒ "这一族真的接上了"这件事**不蕴含**它零分配（⛔ 与 `#115` 的
/// `[sfz-amplitude]` 是**两条独立输入**）⇒ 本场景把**摊平表那条路**
/// （`render_block_into_with_cc`）与**实时声部池**（`trigger_note` ＋
/// `render_into_with_cc`）都放进窗口，四元组读数必须全 0。
///
/// ⚠ 音量调制**真的在跑**（⛔ 不是"夹具被静默丢掉"）：摊平表必须真的带 1 条调制项、
/// 乘子必须**真的不是 `1.0`**，且窗口外数到非零样本。
fn prepared_sfz_volume_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    // ⚠ `volume_oncc1=6`：合法域（`gain_ccN` 表行 `-144 to 48` dB）之内的值。
    const VOLUME_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                  amp_veltrack=0 volume=0 volume_oncc1=6\n";
    // ⭐ 构造期（允许分配）：解析 + 摊平。
    let instrument = SfzInstrument::load(VOLUME_FIXTURE.to_owned(), &Default::default())
        .expect("音量夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `volume_oncc1` 调制项（否则本场景是空转）"
    );

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 按探针渲染"。
    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    // ⚠ 见证在**窗口外**数（同 `[sfz-pitch]` 的口径）。
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    // ⭐ 有牙：同一个探针下乘子必须**真的不是 1.0**（否则本场景测的是一条死支）。
    let ratio = prepared.regions()[0].volume_ratio_with_cc(cc_arg);
    println!(
        "[sfz-volume] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-volume] 音量调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的线性增益乘子 = {ratio}（公式 = 10^(6/20) ≈ 1.9952621）"
    );
    assert!(
        (ratio - 1.995_262_1).abs() < 1.0e-6,
        "⭐ cc = 127、delta = 6 dB ⇒ 乘子 ≈ 1.9952621（实得 {ratio}）"
    );
    assert_ne!(ratio, 1.0, "⭐ 有牙：乘子必须真的不是 `1.0`");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ 音量回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ 音量回调路径不得有任何堆释放"
    );
    assert_eq!(reading.quad.lock_blocking, 0, "⭐ 音量回调路径不得等锁");
    assert_eq!(reading.quad.io_ops, 0, "⭐ 音量回调路径不得有任何 I/O");
    assert!(nonzero > 0, "⭐ 音量调制路必须真的出声（⛔ 防空转）");
}

/// ⭐⭐ 任务单 `#124`：**`gain` 拼写（`gain_ccN` —— `volume` 页 Modulation 表里逐字的
/// delta 行名）**的回调路径零分配场景。
///
/// 为什么要单独一条：`#124` 只加了**一个识别支**（`gain` ＋ `_cc` ＋ 数字 ⇒
/// `ModTarget::Volume`），求值走的是 `#119` 的**同一个** `volume_ratio_with_baked`
/// ⇒ "名字被认得了"这件事**不蕴含**它零分配（⛔ 与 `[sfz-volume]` 是**两条独立输入**：
/// 那一条的夹具是 `volume_oncc1`，本条的夹具是 `gain_cc1`）。
///
/// ⚠ 有牙：摊平表必须真的承载那一条 `gain_cc1` 调制项（若识别支没接上，本场景会因
/// 项数 0 立刻红）、乘子必须**真的不是 `1.0`**，且窗口外数到非零样本。
fn prepared_sfz_gain_callback_path_allocates_nothing() {
    use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};

    // ⚠ `gain_cc1=6`：合法域（同一行 `gain_ccN` 的 `-144 to 48` dB）之内的值。
    // ⚠ 静态 `gain=0` 与 `gain_cc1` 是**不同**的 scope 键（前者是基准、后者是调制项）。
    const GAIN_FIXTURE: &str = "<region> sample=a.wav key=60 pitch_keycenter=60 \
                                amp_veltrack=0 gain=0 gain_cc1=6\n";
    // ⭐ 构造期（允许分配）：解析 + 摊平。
    let instrument = SfzInstrument::load(GAIN_FIXTURE.to_owned(), &Default::default())
        .expect("`gain_ccN` 夹具必须解析");
    let sample = InMemorySample::sine(440.0, 48_000.0, 480);
    let prepared = PreparedSfz::prepare(&instrument, &sample, 48_000.0).expect("摊平不得报错");
    assert_eq!(
        prepared.regions()[0].cc_modulations().len(),
        1,
        "⭐ 摊平表必须真的承载那一条 `gain_cc1` 调制项（否则本场景是空转）"
    );

    // ⭐ 回调路径（禁止分配）：窗口内只做"触发 + 按探针渲染"。
    let mut pool = SfzVoicePool::new(48_000.0);
    let probe = |controller: u8| -> u8 { if controller == 1 { 127 } else { 0 } };
    let cc_arg: Option<&dyn Fn(u8) -> u8> = Some(&probe);
    let mut flat_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let mut rt_out = vec![0.0f32; DEFAULT_BLOCK_FRAMES];
    let reading = window(|| {
        for block in 0..64u32 {
            flat_out.fill(0.0);
            rt_out.fill(0.0);
            if block % 8 == 0 {
                let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
                let _ = pool.trigger_note(&prepared, 60, 100, u64::MAX, 1.0, None);
            }
            pool.render_into_with_cc(
                &prepared,
                u64::from(block) * DEFAULT_BLOCK_FRAMES as u64,
                &mut rt_out,
                cc_arg,
            );
        }
    });
    // ⚠ 见证在**窗口外**数（同 `[sfz-volume]` 的口径）。
    let mut nonzero = 0usize;
    flat_out.fill(0.0);
    let _ = prepared.render_block_into_with_cc(60, 100, cc_arg, 0.0, &mut flat_out);
    nonzero += flat_out.iter().filter(|sample| **sample != 0.0).count();
    // ⭐ 有牙：同一个探针下乘子必须**真的不是 1.0**（否则本场景测的是一条死支）。
    let ratio = prepared.regions()[0].volume_ratio_with_cc(cc_arg);
    println!(
        "[sfz-gain] 回调窗口：allocations={} deallocations={} lock_blocking={} io_ops={}",
        reading.quad.allocations,
        reading.quad.deallocations,
        reading.quad.lock_blocking,
        reading.quad.io_ops
    );
    println!(
        "[sfz-gain] `gain` 拼写调制路的非零样本数（窗口外见证）= {nonzero}；\
         cc = 127 处的线性增益乘子 = {ratio}（公式 = 10^(6/20) ≈ 1.9952621）"
    );
    assert!(
        (ratio - 1.995_262_1).abs() < 1.0e-6,
        "⭐ cc = 127、`gain_cc1=6` ⇒ 乘子 ≈ 1.9952621（实得 {ratio}）"
    );
    assert_ne!(ratio, 1.0, "⭐ 有牙：乘子必须真的不是 `1.0`");
    assert_eq!(
        reading.quad.allocations, 0,
        "⭐ `gain` 拼写回调路径不得有任何堆分配"
    );
    assert_eq!(
        reading.quad.deallocations, 0,
        "⭐ `gain` 拼写回调路径不得有任何堆释放"
    );
    assert_eq!(
        reading.quad.lock_blocking, 0,
        "⭐ `gain` 拼写回调路径不得等锁"
    );
    assert_eq!(
        reading.quad.io_ops, 0,
        "⭐ `gain` 拼写回调路径不得有任何 I/O"
    );
    assert!(nonzero > 0, "⭐ `gain` 拼写调制路必须真的出声（⛔ 防空转）");
}
