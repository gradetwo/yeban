# ADR-0065 — 建 MIDI 轨即挂一台内置乐器（缺口 D-UI-4：只用鼠标/键盘的用户做不出能发声的工程）

> ⚠ **号位说明**（2026-11-01 rebase 到 main 时改号）：本票最初在工作线上登记为 `ADR-0062`。
> main 在那期间把 `0062` 给了磁带饱和 ⇒ 按 `docs/adr/README.md` 里既有的"后落地的一方改号"
> 惯例（`c5e83a46` / `f0499302` 两次同族改号），本票改记 **`ADR-0065`**（`0064` 已被同批的
> `D-UI-3` chord 注入面占走）。裁决内容一字未改；文件名同时从下划线改为连字符以对齐现有命名。

- **状态**: **Proposed（待人类批准；⛔ Agent 不代签）**
  —— 本票不是零代码票：实现**已在 `main` 落地**（2026-12-04 核对：`crates/yeban-app/src/bridge.rs`
  的 `track_create_plan` 对 MIDI 轨 `push(Op::InsertDevice { device: builtin_instrument_device(), .. })`；
  三符号现住 `crates/yeban-model/src/builtin_instrument.rs`（T-FIX-654 下移），`bridge.rs` 只剩再导出与薄转发；
  ⚠ 判据 ① 的设备段已随 UI 重构移除：`crates/yeban-app/tests/track_routing_crud.rs` 的 ①/①b 函数体
  现只断言 UI 回调接线，“链上恰 1 台 `InternalInstrument`”不再被任何判据钉死（见“判据”节）。
  原记录的工作线 `line/zimmer-ui-write-surface` **已合流**，不再是「未合流」。
  批准状态**未变**：本文仍是 `Proposed`，⛔ 不因代码落地而自动转为 `Accepted`。
  理由是「模拟人类 UI 模式创作一首 3 分钟作品」这一半目标在 A 之下**物理上听不见**
  （见"为什么现在必须定"）。
  若人类否决 B，撤回的仍是 `bridge.rs` 里那一条 `Op::InsertDevice` ＋三个新符号（现住 `yeban-model`，
  撤回应同时动 `crates/yeban-model/src/builtin_instrument.rs`）＋两条判据；模型层符号既已下移，
  撤回时须同步清理 `yeban-model` 一侧（旧措辞“模型侧未动”已过期）。
- **决定者**: 待人类裁决
- **关联**: 缺口 `D-UI-4`（本线创作验收实测登记，见 `docs/ledger/app-zimmer-ui-notes.md` §17）；
  `crates/yeban-app/src/bridge.rs`（`track_create_ops` / `builtin_instrument_device` 薄转发）、
  `crates/yeban-model/src/builtin_instrument.rs`（`BUILTIN_INSTRUMENT_NAME` /
  `BUILTIN_INSTRUMENT_PARAMS` / `builtin_instrument_device`）、
  `crates/yeban-app/tests/track_routing_crud.rs`（判据 ① 与新增 ①b，设备段已随 UI 重构移除，见“判据”节）、
  `crates/yeban-engine/src/synth.rs`（`CONSUMED_INSTRUMENT_PARAMS`、`is_consumed_instrument_param`、
  `DeviceTone::is_source`、`ToneParams` 文档里那份九键投影示例）、
  `crates/yeban-model/src/project.rs`（`DeviceKind::InternalInstrument`）、
  `crates/yeban-mcp/src/effect_params.rs`（`cutoff_hz` 的单位 `Hz`，自 `yeban-app` 以 `#[path]` 共享）
- **日期**: 2026-11-01

> ⚠ **工具名勘误（2026-12-05 补注；不改上文任何决策）**：本文正文里的 `yeban_apply_ops`
> **不是注册 MCP 工具**——`crates/` 内 `grep -rnw yeban_apply_ops` 零命中，注册表
> `crates/yeban-mcp/src/tools.rs` 的 55 个工具名里也没有它。现行落点：MCP 侧同管线出口为
> **`yeban_edit_notes`**（`crates/yeban-mcp/src/tools.rs:1492`）；app/CLI 侧为
> `crates/yeban-app/src/apply_ops.rs:306` 的 `pub fn apply_ops` 与 CLI 开关 `--apply-ops`
> （`crates/yeban-app/src/cli.rs:224`）。正文保留旧名以维持决策可追溯性；**请勿把
> `yeban_apply_ops` 当作可调用工具**。

## 背景（全部现读，⛔ 不采信报告措辞）

1. **建轨批次里没有音源**：UI 的"新建 MIDI 轨"落到 `bridge::track_create_ops`，
   此前返回 `[AddTrack, AddRoutingNode, ConnectRouting]`，而轨体是 `TrackV3::default()`
   ⇒ `devices` 是**空 `Vec`**。路由边是建好的（轨确实连到主总线），所以电平表、
   静音/独奏、推子全都"看起来在工作"。
2. **引擎对空设备链的处置是静音，不是报错**：`yeban-engine/src/synth.rs` 的
   `DeviceTone` 只在设备链里存在**音源**时才建合成器；`is_source()` 认定音源的条件是
   `cutoff_hz` 或六个振荡器键（`osc1_wave`/`osc2_wave`/`osc1_level`/`osc1_detune_cents`/
   `osc2_level`/`osc2_detune_cents`）**至少一个**。一台只有 `resonance`/`drive` 的设备
   ⇒ `Self::bypass()` ⇒ **工程改了、音符画满了，依然一点声音都没有**。
3. **界面里唯一的"装乐器"入口在仓内是空的**：控制台设备架的乐器按钮
   `instrument-install-{i}-button` 的清单来自 `library_instruments()` /
   `installable_builtin_instruments()`，两者按**样本字节是否存在**过滤
   （`BUILTIN_INSTRUMENTS` 是两条 SFZ 条目）⇒ 仓内不提交大样本 ⇒ 清单为空 ⇒
   **0 个按钮**，原因串是 `INSTRUMENT_INSTALL_NO_BUILTIN_REASON`。
   实测读数（活窗口，Tier-2 控制面）：按钮数 0。
4. **"装 EQ / 装混响"不解决**：`device-insert-eq-button` / `device-insert-reverb-button`
   只会插入 `DeviceKind::InternalEffect`。效果器不是音源 —— 在一台哑轨上装 EQ，
   听感从"静音"变成"被均衡过的静音"。
5. **领域面有这条路，UI 面没有**：MCP 模式的第一首作品（`yeban_apply_ops`（⚠ 非注册 MCP 工具名，见上方「工具名勘误」）直插
   `Op::InsertDevice{kind: InternalInstrument}` 一台带九键的音源）全程可听；
   演示工程 `demo_project()` 只有 slot 0（鼓）轨自带一台 `InternalInstrument`
   （`crates/yeban-model/src/samples.rs` 的 `demo_track_devices`，其余 slot 返回空链）。⇒ 差别不是"音色好不好"，而是
   **鼠标/键盘这条路根本没有装音源的入口**。
6. **这不是"缺一个音色库"**：本票不引入任何样本、不引入新 `DeviceKind`、不碰 DSP。
   它只回答一个问题：**新建的 MIDI 轨默认挂不挂一台能直接发声的内置乐器**。

## 为什么现在必须定（D-UI-4 是硬阻塞，不是体验优化）

目标之一是**只用模拟人类的 UI 手势**（点击 / 拖拽 / 组合键，⛔ 不调任何领域工具）
做出第二首 3 分钟作品，并**用测量证明它真的出声**。在 A 之下：

- 建轨 → 画片段 → 画音符 → 混音 → 导出，每一步的控制面回执都会是 `applied`、
  模型读数都会跟着变，**但导出 WAV 是静音**；
- 唯一绕过方式是中途改用领域工具装音源 —— 那就不再是"UI 模式"，这一半目标作废；
- 把轨道换成"打开演示工程再改"也不行：那首歌的轨不是用户建的，等于换了题目。

⇒ 要么定下默认音源，要么承认"UI 模式做不出能听的作品"这一条能力缺口写进报告。

## 三个选项（⛔ Agent 不代选）

- **A 维持现状**：新建 MIDI 轨设备链为空，装音源留给"将来的乐器库 / 将来的 SFZ 素材"。
  成本：UI 创作路径不通（见上）；优点：零行为变化，既有夹具工程一个字节都不动。
- **B 建轨即挂一台内置乐器（本票实现所采）**：`track_create_ops` 对 `NewTrackKind::Midi`
  在 `AddTrack` 之后**追加一条** `Op::InsertDevice{slot_index: 0, kind: InternalInstrument}`，
  参数取自引擎文档里那份九键投影示例、键名逐字对账 `is_consumed_instrument_param`。
  理由：① 这是**同一条 Op 批次**里的第 5 条 ⇒ 一次点击 = 一次 `commit_ops` ⇒ Undo/Redo
  仍是一步，撤销即"轨不存在"，⛔ 不会留下"删不掉的默认设备"；② 不新增任何控件；
  ③ 移除它用的是**既有**的"删设备"入口（`device-{i}-remove-button`）。
  代价：**改变了建轨这一既有操作的产物形状**（任何数设备数量的既有判据、
  以及"新建轨 = 3 条 Op"的假设都要跟着核对 —— 见"改动面"）。
- **C 让 SFZ 库按钮在仓内可用**（打包一份小样本、或放开按字节过滤）：能给出**可见**的
  乐器入口，但要动资产登记（`assets/manifest.json` ＋ SHA-256，AGENTS.md §2.9），
  且"没有素材就一个入口都没有"这个结构性问题仍在。本票否：它是**另一张票**的规模。

## 采纳 B 时的实现边界（已按此实现，供批准时核对）

1. **只加 MIDI 轨**：`if kind == NewTrackKind::Midi`。音频轨的音源是录进来的素材，
   给它挂合成器是错的（判据 ①b 钉"音频轨设备链仍为空"）。
2. **键名不许自造**：九个参数名必须逐字是 `CONSUMED_INSTRUMENT_PARAMS` 的成员。
   权威口径在引擎函数 `yeban_engine::synth::is_consumed_instrument_param`（其口径含鼓机键位并集，
   见 `crates/yeban-engine/src/synth.rs`）；九键表由模型层判据钉死
   （`crates/yeban-model/src/builtin_instrument.rs` 的 `source_param_names_cover_builtin_table`
   与 `builtin_instrument_device_is_a_soundable_instrument`）。⚠ 判据 ① 的设备段已随 UI 重构移除，
   九键不再由 `track_routing_crud.rs` 逐条断言（见“判据”节）。
   ⚠ 残留风险已变：参数表已随 T-FIX-654 下移至 `yeban-model` 单一来源（`BUILTIN_INSTRUMENT_PARAMS`），
   `bridge.rs` 只剩转发，不再另存一份值表；模型层另有 `SYNTH_SOURCE_PARAM_NAMES`
   （音源识别键，8 项）与 `CONSUMED_SYNTH_PARAM_NAMES`（24 项）两份名表，口径见
   `crates/yeban-model/src/builtin_instrument.rs`。
3. **单位不发明**：只在共享契约里已有该键时逐字照抄（`cutoff_hz` → `Hz`）；
   振荡器电平/失谐在契约里没有单位 ⇒ 写 `None`。
4. **`latency_samples` 写 0**：与既有 `builtin_effect_device` 同一条纪律 ——
   没有公布的延迟就报零，⛔ 不编数字（PDC 会把这台设备的延迟当真）。
5. **身份新分配、槽位 0**：`EntityId::new()`；`slot_index: 0` 对空链等价于追加。
6. **不动方法面**：`ui/*` 与 `yeban_*` 的方法签名一字未改 ⇒ `METHOD_COUNT`、
   `Operation::ALL`、dryRun 计数三处计数器判据不受影响。

## 改动面（B 会碰到的既有假设）

| 位置 | 原假设 | 现在 |
| --- | --- | --- |
| `bridge::track_create_ops` | 返回 3~4 条 `Op` | 返回 4~5 条（MIDI 轨 +1 条 `InsertDevice`），`Vec::with_capacity(5)` |
| 判据 ① `creating_a_midi_track_commits_once_and_wires_it_to_the_master` | 只断言轨＋路由 | 追加断言：链上恰 1 台设备、`kind == InternalInstrument`、`!bypassed`、`latency_samples == 0`、含 `cutoff_hz` 或振荡器键、每个键名被引擎认 |
| 判据 ①b `creating_an_audio_track_leaves_the_device_chain_empty` | — | 新增：音频轨仍 `devices.is_empty()` |
| 宿主 `host.rs` 的建轨回调 | 一次点击 = 一次 `commit_ops` | **不变**（同一批次多一条 Op，⛔ 不是第二次提交） |

> ⚠ **2026-12-07 复核**：上表判据 ①/①b 行是 B 落地时的原貌；UI 重构后两函数体只断言 UI 回调接线，
> 设备段断言已移除（见“判据”节），“链上恰 1 台”现无人钉死。

## 判据（怎么证明它真的做了事，⛔ 不靠"看起来接上了"）

`crates/yeban-app/tests/track_routing_crud.rs`：

> ⚠ **2026-12-07 复核**：下表是 B 落地时的原貌；UI 重构后 ①/①b 函数体**只断言 UI 回调接线**
> （`callback send-create(`/`send-remove(`/`track-create-audio(` 等在 `app.slint`/`host.rs`
> 的声明与注册），设备段断言已移除——“链上恰 1 台 `InternalInstrument`”现无人钉死，
> 本票不再声称 ① 断言该链。实现本身仍在（`track_create_ops` 对 MIDI 轨仍 push `InsertDevice`），
> 九键表由 `yeban-model` 层判据钉死（见“采纳 B 时的实现边界”第 2 条）。

| 判据 | 断言的是（B 落地时原貌；设备段已移除） |
| --- | --- |
| ① `creating_a_midi_track_commits_once_and_wires_it_to_the_master`（扩格） | 一次提交后：新轨存在、连到 master；原断言链上恰 1 台内置乐器、键名逐个过引擎判据，现只断言回调接线 |
| ①b `creating_an_audio_track_leaves_the_device_chain_empty` | 音频轨没被顺手挂上合成器；现只断言回调接线 |

⚠ 注入实测（B 落地时原貌，现已失效）：删掉 `InsertDevice` 那一条 ⇒ ① 红；把某个键名改成引擎不认的名字 ⇒ ① 红；
把 `kind` 改成 `InternalEffect` ⇒ ① 红。——以上三条现均不成立（函数体已改写），仅留作历史记录。

**可听性另有一测**：本线第二首作品的 `sound_probe` 阶段用 UI 建轨、UI 画音符后导出，
以 WAV 头与响度读数验收（⛔ 不以判据的"结构对了"替代"听得到"）。
⚠ **2026-12-07 复核**：`sound_probe` 在仓内**不存在**（全仓仅本文提及，无代码、无判据、无其他文档落点），
本测**待补**：待补齐 `sound_probe` 的落点（脚本或判据）与验收口径（WAV 头字段、响度阈值）后方可执行；
在补齐之前，⛔ 不得把“可听性已验收”写成已有结论。

## 若批准 A（否决 B），需要一并处理

撤回 `track_create_ops` 里的 `InsertDevice` 分支 ＋ `BUILTIN_INSTRUMENT_NAME` /
`BUILTIN_INSTRUMENT_PARAMS` / `builtin_instrument_device`（三符号现住 `yeban-model`，
撤回应同时清理 `crates/yeban-model/src/builtin_instrument.rs`）＋判据 ① 的设备段与 ①b
（设备段已随 UI 重构移除，见“判据”节），
并把「模拟人类 UI 模式创作一首能听的 3 分钟作品」改为登记为**能力缺口**
（口径：UI 只能建哑轨，音源需领域 Ops 面补齐），台账 D-UI-4 行随之关闭为"维持现状"。
