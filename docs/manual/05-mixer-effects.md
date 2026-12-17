# 混音台与效果

混音控制台（X / F8）给每条轨道一个通道条：条顶是轨名行（超长省略；主控条显示
Master），再往下是声像、静音 / 独奏、音量推子，以及这条轨的设备链入口。所有轨道
最终汇入主总线（Master）。

## 通道条

- 推子控制这条轨的音量；双击本条轨的推子面，会把**这一轨**回到 0 dB
  （双击声相面回到中央）。
- **推子读数的格式**：推子下方那行数字是「一位小数 + 单位」，形如 `-6.0 dB`、
  `0.0 dB`、`6.0 dB` —— 负值带负号，**正值不带 `+`**（`bridge.rs:9059` 的
  `format!("{:.1}", track.volume_db)`，界面只在其后拼 `" dB"`，
  `crates/yeban-app/ui/console/mixer_console.slint:483`）。推子拖到底不会显示 `-∞`：量程下界就是 −60 dB
  （`bridge.rs:9141` `FADER_MIN_DB = -60.0`）。
- **声相读数的格式**：声相不是百分比数字，而是带方向的档位文本 —— 居中 `C`、
  左 50% `L50`、右满 `R100`（`bridge.rs:9157` 的 `pan_display`，界面只画它，见
  `crates/yeban-app/ui/console/mixer_console.slint:368`）。分辨率是 **1%**：千分位
  整除 10 取整（`-505` ⇒ `L50`），而且**不设死区** —— 只偏 0.5% 也会显示成 `L0`
  （判据 `crates/yeban-app/tests/t2019734_pan_labels.rs`：`-5 ⇒ L0`、`-505 ⇒ L50`、
  `0 ⇒ C`、`1000 ⇒ R100`），读数与真实位置一致，不会四舍五入回 `C`。
- ⚠ 别把这里的声相文本与宏面板「级联去向」摘要里的小数混为一谈：摘要里的
  `声相 -0.5` 是模型里的归一化值（−1.0…+1.0 的 `-0.5`），不是通道条上的档位文本。
- 主控总线推子独立：双击主控推子，或用「混音 → 主控推子归 0 dB」归零；
  它只改主总线，不动任何一条轨道的推子。
  主控推子量程 −60…+6 dB；模型/自动化域 −60…+24 dB（双域：量程不是域，
  超出 +6 的值经自动化/MCP 仍可达，界面刻度只到 +6）。
- 静音（Mute）与独奏（Solo）是试听工具：排编曲时常用独奏单轨检查细节。
- 主控条上的 **M** 静音整条母线；**S** 按 Logic Pro 口径**不参与全工程独奏门**：
  它只切换按钮状态，不会把其它轨判成静默，也不会触发「其它轨道正在 Solo」提示。
  要只留某几条轨试听，请在这些轨上点 Solo，而不是点主控 S。
- 左侧检查器（I）里是同一条轨的通道条细节，与混音台是同一份状态。

## 设备链与效果

- 每条轨有一条设备链：乐器在前，效果器在后；实时执行按固定级顺序（采样延迟 → 通道条 → 磁带饱和 → 混响 → 卷积混响 → 乒乓延迟 → 外置插件），同族多台才按槽序串联，跨类重排不改变声音。
- 在底部「设备机架」页签里逐台开关旁通（Bypass）、删除、重排设备；
  旁通是逐台设备的开关，关掉一台不等于把它删掉。
- 机架内可直接添加的效果器只有「装 EQ」和「装混响」两台；乐器另有按乐器名展示的「装 <乐器名>」安装按钮。
  动态压缩 Compressor 用「轨道」菜单插入（见下）。
  其它设备种类由 MCP 的 `insertDevice` 写入工程，机架不提供全种类插入入口。
- 常用三台可以从「轨道」菜单直接插入当前轨：
  参量均衡 EQ（修频段）、空间混响 Reverb（加空间感）、
  动态压缩 Compressor（压动态、让声音更靠前）。
- 预设加载不在设备机架内：用「文件 → 原生预设库...」打开独立面板，
  可列出 / 应用 / 另存当前轨的预设，并对当前轨做旁通。TUI 也有入口：`:preset list|apply|save|bypass` 走同一份列出、应用、另存、旁通构造，TUI 另存作用域恒为 `track`（面板按轨内容定作用域、MCP 缺省 `instrument`）；重命名与删除只有面板有，TUI 与 MCP 均无对应入口。
  出厂自带工厂乐器预制，其中包括：Piano Warm Room、Cello Warm Hall、Guitar Warm Room、Flute Airy Hall、
  Sax Warm Room、Drums Punchy Room；采样库缺失时面板提示下载，下载后重开面板恢复可应用。
  另存的预设写进用户预设库，不进工程容器；本版本没有收藏夹。
- 内置设备的参数可以录自动化，但 GUI 里没有新建泳道的入口：展开自动化泳道
  （Cmd/Ctrl+Shift+A）只能编辑已有的泳道，展开本身不会产生可录的设备参数
  目标。首条泳道由 MCP、TUI、预置或 MIDI 导入产生（MCP 的 yeban_edit_automation 写入 Op::SetAutomationPoint，
  会在目标上自动建一条默认泳道）；已有泳道里的点改动后随工程保存。只有 EQ 低架增益能用拖动录制；其余设备参数的首条泳道与第一个点经 MCP（`yeban_edit_automation`）或 TUI（`:auto device <设备槽> <参数序>` 开目标后按 `a` 设点）生成，GUI 没有新建入口。外部 VST3/CLAP 插件参数只在类型层有自动化地址：模型按设备槽与参数序号寻址（`AutomationTarget::DeviceParam`），不按 `DeviceKind` 拒绝；但本版装载外部插件时参数表恒为空，`validate_against` 对参数序超出 `device.params.len()` 即拒，MCP（`resolve_device_param_address` 只在设备自身存储参数名里大小写不敏感匹配）与 TUI 开目标前先对账，所以经装载路径建首条外部插件泳道恒被拒（参数序越界或 `paramNameNotFound`），仅工程文件自带已填充参数表时地址可达；内置设备经 MCP/TUI 建泳道的可达口径不变。真边界在落点——实时 `realtime_device_param_slot` 只认内置效果器且对 `device.bypassed` 直接返回 `None`（内置设备旁通时同样不落地、角标同标未落地），导出只认落点表名，插件宿主没有自动化接线，所以外部插件参数的泳道不会驱动声音；宿主参数面也不对称：VST3 `set_parameter` 有真实实现但激活期以 `SetParameterWhileActive` 拒绝，CLAP `parameters()` 恒空、`set_parameter` 恒报错（参数扩展未接），`yeban-app`/`yeban-engine`/`yeban-render` 对 `set_parameter` 零调用点，「无自动化接线」结论不变。值域口径：设备参数泳道没有名义值域，点值是参数的原生绝对值，不是插件的 0..1 归一化值；泳道未声明显式值域时，MCP/TUI 写点只查有限数、不钳位。宿主 `ParamInfo` 的 `default_normalized` 与 `can_automate` 未接线，装载不把 `ParamInfo` 写进设备参数表；预填了参数表的工程里写点应按原生绝对值写，不要写归一化值。导出时只对在导出落点表里有落点的参数生效：落点表（`crates/yeban-render/src/automation.rs` 的 `APPLIED_DEVICE_PARAM_NAMES`，138 个拼写 = 82 个字段）覆盖通道条（含压缩）/ 磁带饱和 / Freeverb 标量 / 卷积标量 / 延迟 / 限制器 / 软削波 / 瞬态塑形 / 比特碾碎 / 噪声源 / 采样延迟共 11 类；未知参数名不生效。
- 主总线泳道：主总线的 `TrackVolume` 与 `TrackPan` 泳道可经 MCP `yeban_edit_automation` 或 TUI（`:auto volume` / `:auto pan` 选定主总线轨）创建与编辑，离线导出按 `TrackVolume`/`TrackPan` 正常驱动（`unsupported_lane_reason` 视主总线为有落点）；GUI 的泳道投影按 `master_bus_track_id` 过滤，因此主总线泳道在 GUI 不可见也不可改。
- TUI 自动化微调步长：音量与发送增益 0.5 dB、声相 0.05、宏 0.05、MIDI CC 1.0、设备参数取该泳道值域宽的 1%（无值域时 0.01，下限 0.001）。GUI 曲线的每段固定以 8 段采样折线近似（`AUTOMATION_EASE_SAMPLES_PER_SEGMENT` = 8，两端点之间补 7 个插值采样点）。

## 延迟补偿（PDC）

- 夜半有插件延迟补偿（PDC）：引擎按路由拓扑把通往主总线的并行通路补齐到最长路径
  （`crates/yeban-engine/src/graph.rs` 的 `PdcPlan::compute`）。补偿池 64 个槽位
  （`crates/yeban-engine/src/rt.rs` 的 `PDC_SLOTS`）、每条延迟线最多 8192 帧
  （`MAX_PDC_DELAY_FRAMES`）；逐件（lane）对齐另有池：64 槽（`LANE_PDC_SLOTS`）、
  单组最多 2048 帧（`LANE_PDC_MAX_FRAMES`）。完整口径见九语用户手册
  `docs/manual-latex/user-guide/` 的「混音概览」章（ch07-mixer-overview）PDC 一节。
- 旁通会改变补偿量：旁通设备不计入延迟表（`derived_devices_latency` 跳过
  `bypassed` 设备），开/关旁通后补偿按剩余设备重算。MCP 设备字段
  `latencySamples` 是外部/用户器件 PDC 的唯一来源；内置器件固定延迟由引擎推导，
  在这里声明会重复计入。
- 超限只计数不报错：超过 8192 帧的钳掉、槽位不够的节点或边未能武装，只累计计数
  （`pdcUnarmedNodes`、`pdcClampedFrames` 等，正常恒为 0），不报错、不停播；
  路由成环、主总线缺失或边端点缺失才整体失败（快照建不起来）。
- 逐件（lane）分支走自己的延迟补偿池，按推导延迟逐组补齐到本轨最慢一组；lane 链内
  设备声明的非零 `latencySamples` 被模型硬拒（`LaneChainDeviceLatency`）。
- 侧链边不参与实时 PDC 拓扑；离线渲染另有侧链键对齐延时线（`crates/yeban-render/src/render.rs`）。

## 侧链键源

- 底部「设备机架」页签里，展示轨的卡片上有一行「侧链键源」，显示当前键源（「无」表示未接）。点击该行循环切换键源：无 → 其他轨 → …… → 无；主总线与辅助返回不能当键源；主总线也不能当目的轨——模型按身份响亮拒绝（`SidechainDestinationIsMaster`），经 MCP `connectRouting` 同样建不出来；辅助返回轨可以当目的。没有选中轨时该行不可用。每点一次是一步可撤销的操作。界面循环换边时一并断开该目的全部节点级侧链边（旧工程多键不残留），lane 组边是独立目的组、不在清理范围，键源行也只显示节点级边。键增益 `gain_db` 可经 MCP `connectRouting` 的 `gainDb` 或 `setRoutingGain` 写入（离线节点级与 lane 级都施加，实时只有 lane 级施加）；带 `source_lane`/`dest_lane` 的 lane 键同轨组对组键控，`connectRouting` 无 lane 字段，lane 边只能鼓预置生成或工程文件手写。
- 侧链是一路键输入，不是音频连接：键源的信号不进目的轨的混音，只驱动目的轨压缩器的检波器——键信号大时压缩器压得更深，键信号本身在目的轨里听不到。
- 要让键真正生效，目的轨上必须有一台处于启用状态的压缩器；没有压缩器、或压缩器未启用时，侧链边只登记、不求值，渲染结果不变。同一目的组至多一条侧链边（节点级以目的节点为组、lane 以目的组为组，第二条响亮拒绝 `SidechainDestinationAlreadyKeyed`）；键的抽头点在键源轨的插入链之后、声相之前、推子之后（总线节点除外——其推子在抽头之后才是推子前）；键源只能是轨，总线不能当键源（即使经其他途径连上，v1 也不会求值）。

## 设备参数参考

下面只列混音时最常调的参数，不是完整设备注册表；其余参数请通过 MCP / 工程数据设置。
设备机架上的 EQ 可直接调低架增益滑块（`eq_low_gain`），频响曲线可三区拖动：左区写低架增益与频率，中区写中频增益与频率（中区手势频率限定 200…8000 Hz，不等于参数范围 20…16000 Hz），右区写高架增益与频率；Q、第二至第四中峰与各段声场路由不在拖动面。完整六段（含四个中峰与 `eq_*_ms`）在通道 EQ 面板或 MCP/自动化里调；压缩器比率也在机内可编辑。
通道条链首的输入增益（trim）另在混音台通道条上有数值入口（控制台最大化时展开），
不必再走 MCP / 工程数据写入。
参数名是引擎与自动化泳道认的规范名（大小写不敏感）；范围和缺省以
`crates/yeban-mcp/src/effect_params.rs` 的契约表为准（噪声门组另由
`yeban-model::effect_defaults::gate` 从 DSP 常量转发，是该组唯一的事实源；
其余分组在契约表里各自维护字面量），引擎越界时钳到同一对端点。
`schemas/mcp-tools.schema.json` **不逐条枚举参数、也不带任何数值**：`insertDevice`
的 `device.params` 只给 `{name, value, unit?}` 动态形状，参数名/单位/值域/缺省
经 `includeEffectParams:true` 以 `effectParams[]` 返回，所以 schema 不是第二份
数值源，不能拿它当范围校验依据；
契约条数与 schema 覆盖口径由 `scripts/gates/check_effect_param_coverage.py` 机检。设备参数越界值会被引擎钳到端点，不报错；推子（volume_db）与声相（pan）越界时 Op::SetParam 会拒绝并报错（GainOutOfRange/PanOutOfRange）。

- **通道条**
  - `input_gain_db`：输入增益（trim，链首第一级；GUI 可编辑），单位 dB，范围 −60…+24，缺省 0
  - `output_gain_db`：输出增益（通道条末级，非推子），单位 dB，范围 −60…+24，缺省 0
  - `hpf_hz`：低切转折频率，单位 Hz，范围 0…1000（0 = 旁通；1–19 钳到 20），缺省 0（0 = 旁通）
  - `strip_width`：立体声宽度，单位 —，范围 0…2，缺省 1
- **EQ（六段参量：低架 + 四个中频峰 + 高架）**
  - `eq_low_gain`：低架增益，单位 dB，范围 −18…+18，缺省 0；`eq_low_freq`：低架转折，单位 Hz，范围 20…1000，缺省 200
  - `eq_mid_gain` / `eq_mid_freq` / `eq_mid_q`：中频峰值增益 −18…+18 dB（缺省 0）、中心 20…16000 Hz（缺省 1000）、Q 0.3…6（缺省 0.9）
  - `eq_mid2_gain` / `eq_mid2_freq` / `eq_mid2_q`：第二中频峰值增益 −18…+18 dB（缺省 0）、中心 20…16000 Hz（缺省 3000）、Q 0.3…6（缺省 0.9）
  - `eq_mid3_gain` / `eq_mid3_freq` / `eq_mid3_q`：第三中频峰值增益 −18…+18 dB（缺省 0）、中心 20…16000 Hz（缺省 500）、Q 0.3…12（缺省 1.2）
  - `eq_mid4_gain` / `eq_mid4_freq` / `eq_mid4_q`：第四中频峰值增益 −18…+18 dB（缺省 0）、中心 20…16000 Hz（缺省 5000）、Q 0.3…12（缺省 1.2）
  - `eq_high_gain` / `eq_high_freq`：高架增益 −18…+18 dB（缺省 0）、转折 1000…16000 Hz（缺省 4000）
  - `eq_low_ms` / `eq_mid_ms` / `eq_mid2_ms` / `eq_mid3_ms` / `eq_mid4_ms` / `eq_high_ms`：每段声场路由，0 = Stereo（缺省）、1 = Mid、2 = Side，只作用于该段
  - `cutoff_hz`：低通转折频率，单位 Hz，范围 20…20000，缺省 20000
  - `resonance`：低通谐振，范围 0…1，缺省 0（仅 24 档生效）
  - `drive`：低通驱动（别名 `filter_drive`），范围 0…1，缺省 0（仅 24 档生效）
  - `filter_slope`：低通斜率（别名 `lp_slope`），范围 12…24，缺省 24；12 = 二阶 Butterworth，24 = 四阶 Ladder（缺省），≤18 归 12、>18 归 24；低切 `hpf_hz` 固定二阶 RBJ 12 dB/oct，没有斜率参数
- **压缩**
  - `threshold_db`：阈值，单位 dBFS，范围 −120…+24，缺省 −12
  - `ratio`：比率，单位 :1，范围 1…1000，缺省 4
  - `attack_s`：起振，单位 s，范围 0.0001…10，缺省 0.01
  - `release_s`：释放，单位 s，范围 0.0001…10，缺省 0.1
  - `makeup_db`：补偿增益，单位 dB，范围 −24…+24，缺省 0
- **混响**
  - `reverb_wet`：湿声，单位 —，范围 0…1，缺省 0.25
  - `reverb_size`：尺寸，单位 —，范围 0…1，缺省 0.45
  - `reverb_decay_s`：衰减时间 T60，单位 s，范围 0…10，缺省 0（0 = 按尺寸）
  - `reverb_damp`：高频阻尼，单位 —，范围 0…1，缺省 0.35
  - `reverb_predelay`：预延迟，单位 s，范围 0…0.1，缺省 0.012
  - `reverb_duck`：湿声瞬态自闪避量，单位 —，范围 0…1，缺省 0（0 = 关闭；主输入包络越大湿声压得越深，最多约 88%，干声不受影响）
  - `reverb_gate_s`：门限混响保持时间，单位 s，范围 0…2，缺省 0（0 = 关闭，别名 `reverb_gate`；干声峰值超过 0.055 时打开湿声门并保持设定时长，随后陡断）
  - `reverb_shimmer`：Shimmer 八度移调反馈注入量，单位 —，范围 0…1，缺省 0（仅 `reverb_kind` 的 Fdn/Shimmer 档生效，Shimmer 档至少取 max(shimmer, 0.35)，Room/Plate/Hall/Spring 档无效）

**输入增益（trim）怎么用**：在混音台通道条上把控制台最大化，展开的 `IN:` 数值框就是
`input_gain_db` 的入口（屏幕阅读器可按 `轨道 … 输入增益 (trim)` 定位并写值）。
它位于**插入链之前、链上第一级**（`crates/yeban-dsp/src/channel_strip.rs:647` 的 `input_gain`，先乘
trim 再进插序），先把进来的一路信号乘
`10^(dB/20)`，再进入插序效果与推子。值域 **−60…+24 dB**、默认 `0 dB`；键入时超出
该域会**钳到端点并给出告警**，非法文本（空 / 非数字 / `NaN`）会被**响亮拒绝且工程不变**。
写入走 `Op::SetParam` + `AutomationTarget::DeviceParam`，一次提交、可撤销；没有
`input_gain_db` 的轨显示 `—`，写入会被拒绝并说明原因（⛔ 不静默当成 0 dB）。
`—` 不是 0 dB，而是「这条轨没有这一级」。

⚠ **trim 与推子不是同一值域**：trim 是 `−60…+24 dB`，推子（`volume_db`）是
`−60…+12 dB`（GUI 刻度到 `−60…+6 dB`）；两者刻度外观相近但域不同，别把推子的
`+6` 当成 trim 的上限。`output_gain_db` 是叠加在末级的通道条输出增益，与链首 trim
是两级，需经自动化/MCP 写入。

EQ 的频率范围：低架 20…1000 Hz（缺省 200）、四个中频峰均为 20…16000 Hz（缺省依次 1000/3000/500/5000）、高架 1000…16000 Hz（缺省 4000）；中频与第二中频 Q 为 0.3…6.0（缺省 0.9），第三、第四中频 Q 为 0.3…12（缺省 1.2）；每段声场路由 `eq_*_ms` 为 0/1/2（缺省 0）。

混响湿声的规范名是 `reverb_wet`，不是 `reverb_mix`；
压缩阈值的规范名是 `threshold_db`，不是 `compressor_threshold`。
自动化或 MCP 里请用规范名；完整注册表包含每台设备的全部参数，
在 `crates/yeban-mcp/src/effect_params.rs` 内按需查阅，这里不逐项展开。

## 宏与级联映射

- 底部「宏 (N)」按钮打开右侧宏面板；N 是当前展示轨的宏数量。
- 每条宏一行：名称、滑块、百分比。拖动滑块改变宏位置，范围 0–100%；
  松手才提交一次 `Op::SetMacro`。拖动期间如果展示轨或工程值变了，这次手势会放弃，不写入。
- 滑块下方「级联去向」是只读摘要，例如「音量 +6 · 声相 -0.5」：
  它说明这个宏会推动哪些目标、推多少；没有映射时显示「无映射」。
- 当前面板只改宏位置：不新建 / 删除宏；映射可建立 / 改绑 / 删除（映射编辑器，T-FIX-257 已接线）。
  写路径是 `Op::SetMacroMappings`；「级联去向」摘要本身仍只读。

## 监听控制室

- 「混音 → 显隐 监听控制室（Control Room）」：独立的主控监听区，
  看主总线的电平与响度读数；调总音量用底部混音台的 master 推子（dock-master-fader）——控制室本身没有连续推子，只有一个归零按钮；归零把主控推子归 0 dB 并同步关闭 DIM/MONO/SIDE，界面开关与引擎监听状态一致。
- A / B 监听组：A 为近场主箱（`main`），B 为单声道参考（`alt`）。
  切换会改写引擎的监听总线，状态行同步显示监听名和引擎输出设备。
- DIM 把监听电平衰减 20 dB；MONO 做单声道求和；SIDE 只监听立体声差信号（S=L-R）。
  三个开关彼此独立，可以叠加使用。
- 响度表按 EBU R128 给出 INTEGRATED、SHORT-TERM、TRUE PEAK 三项读数：前两项单位是 LUFS，TRUE PEAK 是 dBTP；读数本身已带单位。未测出或数据过期时显示 `--`。
- 主总线电平柱过载后锁存顶格红：电平回落仍保持红色，点击主控电平条或停止走带才清零；清零同时重置积分与真峰值保持。

## 一个实用的混音顺序

- 先把每条轨的音量大致拉平，再上 EQ 修频段冲突；
- 混响这类空间效果优先放在辅助总线上多轨共用，省资源也统一空间感；
- 最后看控制室的响度读数，用主控推子收尾。

## 发送、辅助返回与路由矩阵

- 发送只允许从音频/MIDI 轨送往**辅助返回**（AuxReturn）轨；辅助返回的输出只能落到 **Master**，不支持总线再送总线。轨道与辅助返回之间的连接走唯一声学路由图 `RoutingGraph`（模型 `RoutingEdge`），不是独立发送表。
- 端点种类矩阵对 GUI 连线、MCP `connectRouting` 与工程导入一视同仁：`SendToAux` 只许音频/MIDI → 辅助返回，`TrackToBus` 只许音频/MIDI → 辅助返回|主总线，`BusToMaster` 只许辅助返回 → 主总线；`Sidechain` 源不能是总线、目的不能是主总线。违反矩阵报 `RoutingEdgeKindMismatch`，重复边报 `RoutingEdgeDuplicate`，成环报 `RoutingCycle`，均响亮拒绝、不静默丢边。
- **幻影端点负边界**：两端必须都是工程里的真实音轨。给不存在/未知节点连边（含 `addRoutingNode` 加进来的幻影节点）在 `Op::ConnectRouting` 与工程加载校验均以 `RoutingEdgePhantomEndpoint` 拒绝；实时编译的音频出边也要求目的为真实轨（`edge_carries_audio`），幻影目的边不会吞掉无出边轨默认直连 `Master` 的路由。只添加幻影节点但不连边本身不产生音频。
- 发送增益：界面发送推子与 MCP `setRoutingGain` 改的是静态边增益 `RoutingEdge.gain_db`（`Op::SetRoutingGain`）；`SendGain` 自动化泳道是控制量，冻结轨上自动化泳道可改，静态边增益在任一端点冻结时拒绝（`FrozenTrack`）。
- 侧链是键输入不是音频发送：只驱动目的轨压缩器检波器，不进入目的轨混音；同一目的组至多一条侧链边。
- **入口负边界**：GUI 在 Routing 页签与设备机架发送条/侧链键源行提供连边与增益控件；MCP 提供 `connectRouting` / `disconnectRouting` / `setRoutingGain`。**TUI 与 CLI 都没有路由/连线的写入面**（无路由视图、无连边/断边/改增益命令，CLI 也没有循环与打点写面），只能读取或经 GUI/MCP 写入；lane 侧链边只能由鼓预置生成或工程文件手写。完整口径见九语用户手册混音章（ch07）与总线母带章（ch09 混音卷）。

## 自动化曲线（四种形状、手势与只读名）

- 泳道曲线连接相邻顶点，五种目标含宏与 MIDI CC；每段形状存在起始点，新增点默认 `Linear`。四种规范曲线名：`Linear`（$t$）、`Exponential`（$t^2$）、`Logarithmic`（$t(2-t)$）、`SCurve`（smoothstep $t^2(3-2t)$），大小写敏感、别名拒绝。
- 切曲线手势：Cmd/Ctrl+单击顶点循环切换 线性→指数→对数→S 形→线性（只改曲线，不吸附）；拖动、删点、切曲线成功不写回执，仅失败提示。GUI 不回显当前段曲线名，只能按形状判断；TUI 点列表逐点显示曲线名但无改曲线入口（曲线名只读）。
- 首 tick 同 tick 多点：首点之前保持该 tick 上 id 最大胜者的值，与首 tick 当刻一致；求值/批量/预编译泳道/GUI 保持段同口径。
- 宏物化不对称：MCP `yeban_set_macro` 写两条 `SCurve` 确定性点（tick 0 与一小节）使级联物化、渲染跳过展开；GUI 推宏只提交 `Op::SetMacro` 不写点；删点后级联展开恢复。
- 帮助锚点 `automation-edit-curve` 注册为 `external` 的理由：应用内无独立主题页，权威口径在九语 user-guide ch06「自动化曲线与写入模式」章节，应用内只读手册打开；`manual.rs` 注册表保持不变。

## 延迟补偿（PDC）登记与负边界

- 节点/逐边/逐件三池各自 64 槽（逐边同样 `PDC_SLOTS`，逐件 `LANE_PDC_SLOTS=64`；逐件单组最多 2048 帧），超限只累计 `pdcUnarmedNodes`/`pdcClampedFrames`/`pdcEdgeUnarmedEdges`/`pdcEdgeClampedFrames`/`lanePdcUnarmedGroups`/`lanePdcClampedFrames`，正常恒为 0。零补偿量条目跳过，不占槽、不计未武装（65 条以上零延迟轨 unarmed 仍 0）。
- 实时 VST3 每台已武装外部效果器固定追加 `DEFAULT_BLOCK_FRAMES=128` 帧；插件上报延迟只缓存不参与这笔求和；CLAP 路径不加 128 帧；离线渲染不含这 128 帧。
- 推导延迟五族：限制器、磁带、软削波、人声骑乘、人声移调；移调不得再声明 `latency_samples`（会重复相加，lane 链硬拒声明）。
- 失败边界：主总线缺失、路由成环或非侧链边端点缺失才整体失败；侧链边在端点校验前跳过，悬空侧链端点不触发整体失败，侧链键声学对齐只在离线渲染另有延时线。
- 帮助锚点：`mixer-pdc`（本章唯一 PDC 登记）；MCP 引擎状态提供 `pdcSource`（`hostPerformanceLedger` / `unavailable`）及六个累计计数；CLI 无 PDC 查询/写入面，GUI 无独立 PDC 显示。
