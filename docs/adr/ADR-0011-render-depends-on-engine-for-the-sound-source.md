# ADR-0011 — 让 `yeban-render` 依赖 `yeban-engine`（`default-features = false`），把引擎音源接进 MCP 导出

- **状态**: **Accepted（负责人 2026-10-21 逐字裁决「统一」）**
- **决定者**: 负责人（Agent 提出并实施）
- **关联**: `docs/adr/ADR-0001` **D19**（本次裁决**扩展**它，见下）；
  `scripts/gates/check_mcp_dependency_direction.py` 的 `(yeban-mcp, yeban-render)` 例外（本 ADR **不新增**例外）；
  勘察报告 ＝ 任务单 `#250`（事实源）；差量读数 ＝ `#253` 的 `C1` 判据；
  人类裁决登记 ＝ `docs/ledger/human-decisions.md` 的 `HD-74`（2026-10-21「统一」的**后补登记**，
  原因与边界见下节 `## D5 记录（逐条三件套）` 末段）
- **日期**: 2026-10-21

## 背景

同一份工程有两条导出路径，而 MIDI 音源不同：

- CLI 与界面走 `EngineTrackSource` → `SynthEngine`（加法波表 `HOLLOW` ＋ ADSR ＋ 双振荡器）；
- MCP（agent 用）走自己的 `MidiSynthSource`（**纯正弦** ＋ 线性 5 ms/10 ms 包络）。

`#253` 用 `C1` 判据量出了差量，并且量出了**其余一切逐位相同**：

| 夹具 | 结果 |
| :--- | :--- |
| 纯音频（float32） | ⭐ `masterDigest` **逐位相同**（`0/64` 差异） |
| 纯音频（16-bit，`#254` 修完归一化后） | ⭐ 同样**逐位相同** |
| 纯 MIDI | ⚠ 差 `63/64` 字符；**峰值只差 `0.1512%`**、max `0.59` 满幅、RMS `−16.79 dBFS` |
| 混合 | 差 `58/64`，且与纯 MIDI 只差 `0.83%`（音频部分逐位抵消） |

⇒ 差量**只是一个变量**：MIDI 音源。

`MidiSynthSource` 自己的注释把理由写成"与块边界/线程数构造性无关"。那是真的，但**不是它存在的理由** ——
`SynthEngine` 自己就有逐位确定性判据（`synth_render.rs` 的两次独立装配、`block_length_extremes.rs` 的九种块长）。
真正的理由是**依赖方向**：`yeban-mcp` 不能依赖 `yeban-engine`。

## 决定

### D1 负责人的裁决

负责人 2026-10-21 对"要不要把两条音源统一"逐字回答 **「统一」** ⇒ 让 MCP 也用引擎音色。

### D2 路线：`yeban-render` 长出音源

给 `yeban-render` 加一条 `yeban-engine = { workspace = true, default-features = false }` 依赖，
把引擎音源适配器放进 `yeban-render`，`yeban-mcp` 经**已登记**的 `(yeban-mcp, yeban-render)` 例外使用它。

**不新增任何依赖例外。** `yeban-mcp` 仍然不直接依赖 `yeban-engine`。

### D3 这条边**超出 `ADR-0001` D19 的原意**

`D19` 逐字授权的是"`yeban-render` 以 `yeban-engine = { …, default-features = false }` 依赖它，
**于是离线渲染拿到同一份算法**而不编译 `cpal`"，上下文是**PDC 算法**。

本 ADR 用同一条边**装音源**，那是 `D19` 没有讨论过的用途。**记录在案，不追认 `D19`**。

### D4 实测代价（`#250` 的读数，非估算）

| 项 | 实测 |
| :--- | :--- |
| 依赖闭包差 | ⭐ **只有 `yeban-engine v0.0.1` 一行** |
| 新增第三方包 | ⭐ **0** |
| `cpal`（单编 `-p yeban-mcp`） | ⭐ **不编**（`default-features = false`） |
| `cpal`（`--workspace` 全量） | ⚠ **照编**（`resolver = "3"` 会统一特性；今天也为 `yeban-app` 编） |

⚠ **最后一行是条件，不是细节**：本 ADR **不**声称"整仓不编 `cpal`"。

### D5 后果

- ✅ MCP 导出的 MIDI 音色与界面/CLI **一致** ⇒ `C1` 的 B/C 夹具应从"已知不同"变成"相同"。
- ⚠ **MCP 的既有钉死常量会变**：`masterDigest`、文件 `sha256`、`clippedSamples`、`sources[].kind` 的取值。
  三件套（旧值 → 新值 → 原因）必须逐条写。
  ✅ **已写**，见下节 `## D5 记录（逐条三件套）`。其中文件 `sha256` 与 `clippedSamples` 经复核
  **本来就不是钉死常量** ⇒ 该节按事实把它们登记为**前提订正**，⛔ 不补数字。
- ⚠ **`unsupported` 的 `sfz*` 家族要重算**：引擎自带 SFZ 支路 ⇒ 现有 16 项里若干要退出。
  ⛔ 不得为了"清单变短"而删掉仍然为真的键（第 324 条）。
- ⚠ **`MidiSynthSource` 退役**：它是本 ADR 要取代的东西，留着就是第二份音源。
- ⚠ **导出会变慢**：引擎音色比纯正弦重。这是负责人已知并接受的代价。

### D6 不在本 ADR 范围

- **实时侧**：`yeban-engine` 的实时路径**不动**（它本来就用引擎音色）。
- **`--sfz` 旁路与最小音源**（`track_notes_in_frames`）：它们**已经**吃 `ratchet`/`micro_timing`/`probability`/循环，
  且**不走** `MidiSynthSource` ⇒ 不在本 ADR 的替换面里。
- **容器／抖动／采样率**的差异：那是 `#250` 列的另外几条，**刻意不合并**（判据只比 `masterDigest`）。

## D5 记录（逐条三件套：旧值 → 新值 → 原因）

落地记录 ＝ `#268`（合并提交 `2893b4dc`；实测见 `docs/ledger/phase-status.md` 的 `R1005` 实测追加，2026-10-21）。
⚠ 本表**只写有出处的读数**：拿不到实测值的一项如实写"无钉死常量"，⛔ 不补数字（`AGENTS.md` §6 测量纪律）。

| 项 | 旧值 | 新值 | 原因 |
| :--- | :--- | :--- | :--- |
| `masterDigest` | `C1` 夹具 A（纯音频 float32）本来就 `0/64`、A2（纯音频 16-bit）同理；B（纯 MIDI）**差 `63/64`**、C（混合）**差 `58/64`** —— 旧侧只登记了**差异计数**，**完整的旧摘要未登记** ⇒ 不补 | A `c7f59b82…`、A2 `896faecb…`、B `a0adca6f…`、C `264e4d68…`，且**四个夹具 MCP ＝ CLI、`0/64`**（出处：`phase-status.md` `R1005` 表一） | MIDI 音源由 `MidiSynthSource`（纯正弦 ＋ 线性 5/10 ms 包络）换成 `SynthEngine`（`HOLLOW` 加法波表 ＋ ADSR ＋ 双振荡器）⇒ 纯 MIDI 与混合两个夹具的波形**整段改变**；纯音频夹具不经过 MIDI 音源，故不变 |
| 文件 `sha256` | **无钉死常量**（从来不是） | **无钉死常量**（同样不是） | ⚠ **前提订正**：`D5` 原句把文件 `sha256` 列进"会变的钉死常量"，这个**分类本身不成立**。整份 WAV 的 `sha256` ⛔ 不能当验收判据：MCP 写 BWF（`bext`）＋ dither 种子 `dither_rng_for(project.rng_seed, master)`，CLI 写 plain WAV ＋ `options.seed` ⇒ 同一个 f32 母带、整文件 sha **本来就不等**（baseline：MCP `c75b09f3…` vs CLI `8b8bea9a…`；出处 `docs/ledger/phase-status.md:15995`）。`E1` 之后**依旧不等**，原因仍只是容器（`docs/ledger/handover-latest.md` 的 `R1008` 读数：MCP 侧多 `bext 642 B`）⇒ 判据只钉 `masterDigest`（可选再加"同种子 PCM 负载 sha"）。本项**不登记旧值/新值**：没有可钉的常量 |
| `clippedSamples` | **无钉死常量**（阈值断言） | **无钉死常量**（同） | 它是 `render_master` 回执里的**读数**，判据是**阈值/关系断言**（普通工程 `== 0`、过载夹具 `> 0`、并与 `warnings[].clippedSamples` 一致），⛔ 不是逐位钉死的常量；换音源改波形 ⇒ 同一夹具的数会变（仓内既有例：`91808 → 95164`，见 `crates/yeban-mcp/tests/render_master.rs:5322` 的模块文档）。`#268` 的落地记录（`R1005`／`R1008`）里**没有这一项的读数** ⇒ 统一前后**都没有实测值可写**，本项只登记"无钉死常量"这一事实 |
| `sources[].kind` | `midi-synth-osc` | `engine-instrument` | 音源换了，`kind` 必须说实话（第 324 条：⛔ 不为"清单变短"删仍然为真的键）；同一处 `data.midiSource` 的 `engineTimbre` 由 `false` 改 `true`，并加 `adr: "ADR-0011"`（出处：`phase-status.md` `R1005` 第四节）。`sfz*` 六个键**全部保留** —— 采样器旁路属 `D6`，不在替换面 |

⇒ **四项里只有两项有可钉的常量**（`masterDigest`、`sources[].kind`）；另两项（文件 `sha256`、`clippedSamples`）
本来就是**非常量判据**，把它们写成"旧值 → 新值"只会凭空造数 ⇒ 按事实登记为"无钉死常量"。

⇒ **人类裁决登记**：D1 的「统一」裁决原只落在本 ADR，`docs/ledger/human-decisions.md` 里 0 处提到
`ADR-0011`（审计 `T-AUDIT-20261206-307` 的 `O-01`）⇒ 本单在该清单**后补**一行 `HD-74`
（日期 2026-10-21、裁决原文「统一」、指向本 ADR）。⛔ 本单**不改**本 ADR 的任何决定内容（D1–D6 一字未动）。

## 未决 → 已决（**2026-12-07 回写：三条已全部回答**）

三条问题的**原文保留**在引用块里（带日期的记录只标注不改写），答案逐条附后。
实现侧的逐条裁决 ＝ `crates/yeban-render/src/engine_source.rs:12` 起；落地记录 ＝ `#268`
（合并提交 `2893b4dc`；`docs/ledger/phase-status.md` 的 `R1005` 实测追加第三节）。

> 1. 引擎音源适配器落在 `yeban-render` 的**哪一层**（新模块 vs `render.rs` 内）。

**✅ 已决：新模块** `crates/yeban-render/src/engine_source.rs`（⛔ 不是 `render.rs` 内）。
这条依赖边在本 crate 内**只有一个引用点** ⇒ 将来若本 ADR 被推翻，删除面是**一个文件**，而不是散落在
2300 行的调度器里；`render.rs` 的判据也不必为"离线导出要引擎音色"把 `yeban-engine` 的构造拖进每个测试二进制。
`AudioSource` / `BlockContext` / `RenderError` 全部从 `crate::render` 导入，⛔ 不复制任何调度/归约逻辑。

> 2. `SnapshotSlot` / `arm_from_snapshot` 的**推进契约**：`EngineTrackSource` 是**有状态**的（`advance(frames)`），
>    而今天的 `MidiSynthSource` 是"绝对帧的纯函数"⇒ 这把"块无关"从**构造性**降级为**契约性**（靠调用顺序保证）。
>    `yeban-render` 的 `render_node` 每节点按块顺序推进，CLI 已如此 ⇒ 语义成立，但必须写进判据。

**✅ 已决：写成"可失败前置条件 ＋ 判据"，⛔ 不靠"调用顺序默认成立"。** 调用方必须从第 0 帧起**连续升序、不重不漏**；
`context.first_frame != engine.position()` ⇒ 返回 `RenderError::Source`（报文点名轨道与**两个帧号**），
⛔ 不静默从错误位置继续渲染（那会产出"听起来对、位级不可复现"的母带）。
判据 ＝ `engine_source.rs` 的 `tests::the_advance_contract_is_enforced`。

> 3. 块长：`yeban-render` 的 `L1_BLOCK_SIZE = 128`、引擎的 `DEFAULT_BLOCK_FRAMES = 128`，今天一致 ⇒ 需要一条判据钉住它。

**✅ 已决：用"64 / 128 / 256 三种切法摘要相同"钉住**，比"两个 128 碰巧相等"更强。本模块**不读**任何块长常量，
只按调用方给的 `context.frames` 渲染并推进同样多帧；引擎按**绝对样本位置**定位声部 ⇒ 换块长不改样本。
判据 ＝ `engine_source.rs` 的 `tests::the_block_split_does_not_change_a_single_sample`
（`R1005` 第三节登记的三切法摘要 `a54dab5d…`）。

⇒ **本节已无未决项。** 本 ADR 的 D1–D6 决定内容**一字未改**：本节只把"未决"改成"已决"并补上出处。
