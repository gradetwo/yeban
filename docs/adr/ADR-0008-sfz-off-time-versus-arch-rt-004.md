# ADR-0008 — SFZ `off_time`（6 ms 淡出）与 `ARCH-RT-004`（3 ms 窃取淡出）的冲突

- **状态**: **后续状态已记录（2026-12-07，见「后续状态」）**：建议 C 已撤销；任务单 #331 已按 A+D 形状落地；`ARCH-RT-004` 的 3 ms（窃取路）与 `off_time`（`off_by` 独占组路／`off_mode=time` 路）两条路已澄清。本 ADR 其余裁决仍待人类裁决（⛔ 未虚构裁决记录）。
- **决定者**: 集成者（Agent）提出；口径归负责人
- **关联**: `ARCH-RT-004`（Normative —— 窃取淡出 3 ms）；SFZ v2 的 `off_mode=time` / `off_time` / `off_shape` / `off_curve`；
  `crates/yeban-sfz/src/instrument.rs`（`OFF_TIME_DEFAULT_SECONDS` `:567`、`:871-878` 的 `OffMode::Time` 契约、`:1174` `Region::off_time`、`:2434` `effective_off_time()`；`error.rs:308-320` 的 `InvalidDuration`）；
  `crates/yeban-engine/src/sfz_instrument.rs`（模块头 `#331` 修订段 `:278-294`、`PreparedRegion::off_time` `:5371`、摊平 `:8536`、`stop_off_by_victims` 的 `OffMode::Time` 分支 `:11615`）；
  `docs/ledger/sfz-core-notes.md:497`（`sfz-needs-6`，含 `#331` 修订段）与第 3 条 `:127-142`（含 T-FIX-2006385 修订段）
  （行号以开工活尖端 7068f180 实测为准；2026-10-16 成文时的旧行号已漂移，不再作现行锚点）
- **日期**: 2026-10-16

## 背景（这是一次规范与规范的冲突，不是实现缺口）

`ARCH-RT-004` 规定**窃取淡出 3 ms**；而 SFZ v2（ARIA 扩展）规定 `off_mode=time` 用一段
**长度 ＝ `off_time`** 的淡出来关断声部，`off_time` **缺省 6 ms**，曲线由 `off_shape` / `off_curve` 控制。
规范页逐字：

> `off_mode=time` … can be used to specify **a time independent of the sample release time** using
> `off_time`, and also `off_shape` and `off_curve` to control the **curve of the fadeout**. In ARIA,
> `time` is actually the default value with a default `off_time` of 6 ms. **6 ms is also the fadeout
> time for `off_mode=fast` so these are equivalent in end result**, but `time` is the true default
> value 'under the hood'.

⇒ ⚠ **两个「3 ms / 6 ms」不是同一件事的两种说法**：`ARCH-RT-004` 管的是**窃取路**（池满抢占），
SFZ 的 `off_time` 管的是**`off_by` 独占组路 / `off_mode=time` 路**（见 ADR-0008 的上下文：
`#94` 已把 `off_mode` 的作用面裁成「只管 `off_by` 关断」）。本 ADR 只问后者。

## 事实（本仓现状，逐条有据）

1. ⭐ **解析层早已完整**：`OFF_TIME_DEFAULT_SECONDS = 0.006`（`instrument.rs:215`）、字段 `off_time: Option<f32>`（`:498`）、
   生效值 `effective_off_time()`（`:784`）、解析 `:1402-1412`（负/NaN/inf ⇒ `Err`，见 `error.rs:279-289`）。
2. ⭐ **播放层一个字节都没带它**：`crates/yeban-engine/src/` 里 `off_time` **只出现在注释**（`:259-262`/`:391`/`:1046-1049`）。
   今天的实现是：**不读 per-region `off_time`**，`off_mode=time` **按 `normal` 处理**（`#94` 登记的书面偏离）。

   > ⚠ **本条事实已过期（2026-12-06，审计 T-AUDIT-20261206-044 F-01）。** per-region `off_time` 现已建模并被 `off_mode=time` 路消费，见「后续状态」。上面保留的是当时的现状（留痕用，⛔ 不是现行实现）。
3. ⭐ ⭐ **那条「按 `normal`」的偏离依赖一个**不合规范的措辞****：台账与模块头把 `off_time` 写成"`off_mode=time` 的**延迟**"
   （`sfz-core-notes.md:452`、`sfz_instrument.rs:260-261`/`:391`/`:1046-1049`），而规范说的是**一段淡出**。
   ⇒ 按规范实现等于**用一条新的、仍不合规范的偏离换掉旧的那条**。
4. ⭐ **`off_shape` / `off_curve` 本仓未建模** ⇒ 按规范做也只是**半条**（曲线部分要动 `yeban-sfz` 的解析面）。
5. ⭐ **本仓既有契约与规范冲突**：`instrument.rs:315-319`（`OffMode::Time` 逐字"用一段**与采样 release 无关**的时间关断声部"）
   ＋ `:331`（"**在 `off_time` 秒后结束声部**"）＋ `:485-497`（"它**不**改写 `ARCH-RT-004` 的 3 ms、也**不**是 `normal` 的包络 release"）。
6. ⭐ **语料有真实用法**：`off_time` 出现在 **15 个文件 / 16 次**；`off_mode=time` **4 个文件 / 4 次**
   （`off_mode` 取值分布 normal 818 / fast 87 / time 4）⇒ **不是无人使用的 opcode**（对照 `direction` = 0 次）。
7. ⭐ **尺寸代价实测**：`SfzVoice` ＝ **40 B 且零填充**（`align_of == 8` 由两个 `u64` 保证）
   ⇒ **任何 per-voice 新字段 ⇒ 48 B ＝ ＋8 B**（`#91`～`#97` 四单都做到了 ＋0）。

## 选项

| # | 方案 | 代价 | 后果 |
| :--- | :--- | :--- | :--- |
| **A** | **照规范**：`off_mode=time` ＝ **一段长度 `off_time` 的淡出**（与 `ampeg_release` **无关**） | 需 **per-voice 淡出状态 ⇒ ＋8 B**（`SfzVoice` 40 → 48），**或**改 `trigger_note` 签名引入绝对帧；且 `off_shape`/`off_curve` 仍缺 ⇒ **半条** | 与规范同向；但**要移动** `SfzVoice` 字面基线 ＋ 一个**新偏离**（`fast` 在本仓是硬停、缺省 6 ms 下与 `time` **不** "equivalent"） |
| **B** | **照"延迟 `off_time` 后进释放"**（＝我 `#99` 的裁决草稿） | 要把绝对帧引进 `trigger_note`（现签名无 `position`）⇒ 动 **25 个既有测试调用点** ＋ `synth.rs:1928`；并**改写**已登记的"延迟"契约 | ⛔ **仍不合规范**（规范说"independent of the sample release time"）⇒ **换一条偏离** |
| **C** | **维持现状**（不读 per-region `off_time`；`off_mode=time` ≡ `normal`）＋ **把措辞改成规范口径的偏离**（把"延迟"改成"未实现 per-region `off_time`，`time` 按 `normal`"） | **0 代码、0 尺寸、0 基线移动**；只改**文档**（`sfz-core-notes.md:452` ＋ 模块头三处） | 与 `ARCH-RT-004` **不冲突**（那条管窃取路）；per-region `off_time` **有意不读**并**说清**；**留下"曲线（`off_shape`/`off_curve`）也不做"的登记** |
| **D** | 为 SFZ 路径**接上** per-region `off_time`，**并**裁定它与 `ARCH-RT-004` 的关系（例如：窃取路仍 3 ms、独占组路用 `off_time`） | A 的全部代价 ＋ 一次 Normative 澄清 | 需要人类先回答"3 ms 与 6 ms 各管哪条路" |

## 建议

**C**（集成者建议，**不是裁决**）：① 现实现与 `ARCH-RT-004` **不冲突**（两条路不同路，见背景）；
② **A / B 都要动既有字面基线或既有测试调用点**，而**本片收益只是"4 个文件里的 `time` 语义"**；
③ **C 把"未实现"从"静默"变成"有文档 ＋ 有登记"**，⭐ 并且**修掉一句不合规范的措辞**（"延迟" ⇒ "未实现 per-region `off_time`"）——
⭐ 即 C **不是"什么都不做"**，而是**把现状说准 ＋ 把缺口登记清楚**。
⚠ 若负责人要**真支持** `off_mode=time` ⇒ 选 **A ＋ D**（并把 `off_shape`/`off_curve` 一并排期），
⚠ 且必须**同时**回答"缺省 6 ms 是否要 'equivalent to `fast` in end result'"（规范说等价、而本仓 `fast` 是硬停）。

> ⚠ **建议 C 的前提已变（2026-12-06）。** C 建立在"播放层一个字节都没带它"之上；现 `off_time` 已建模并被 `off_mode=time` 路消费，引擎侧模块头已明言"ADR-0008 裁决 C 就此撤销"（`crates/yeban-engine/src/sfz_instrument.rs` 模块头 `#331` 修订段），见「后续状态」。A/B 的代价分析仍作留痕。

## 不决定的后果

`off_mode=time` 继续按 `normal` 处理、per-region `off_time` 继续不被读取；**4 个文件的 `time` 语义与规范不同**，
但已**逐条登记**在 `sfz-core-notes.md` 与模块头（⛔ 不是静默偏离）。⇒ **不构成阻塞**：功能可继续推进，
本条只决定"要不要为 4 个文件引入 per-voice 淡出状态 ＋ 改测试签名"。

## 后续状态（2026-12-06，审计 T-AUDIT-20261206-044 F-01）

⚠ **本 ADR 的建议 C 已撤销（不是"暂缓"）。** 引擎侧模块头已明言（`crates/yeban-engine/src/sfz_instrument.rs` 模块头 `#331` 修订段）："`ADR-0008` **裁决 C 就此撤销**"。

现行状态（逐条有据）：

1. **per-region `off_time` 已建模**：`Region::off_time: Option<f32>`（`crates/yeban-sfz/src/instrument.rs:1174`），生效值 `effective_off_time()`（`:2434`，源文件给出则原样，否则规范缺省 0.006 s）。
2. **MCP 侧已消费**：`off_mode=time` 路按生效值算淡出帧数（`crates/yeban-mcp/src/domain/sfz.rs:5522`，`frames = effective_off_time() × engine_hz`）。
3. **引擎侧已落地**：`PreparedRegion::off_time: f32`（`crates/yeban-engine/src/sfz_instrument.rs:5371`，摊平期取 `Region::effective_off_time()`，`:8536`）→ `stop_off_by_victims` 的 `OffMode::Time` 分支 → `FadeRamp`；`off_time == 0` 显式硬停（判据 `sfz_off_time::a_zero_off_time_hard_stops`）。
4. **`off_mode=time` 不再按 `normal` 处理**：`time` 现在铺一段 `off_time` 长的独立淡出，不动 `end_sample`、不动 `AmpegRun` 的 release 段（规范"independent of the sample release time"）。
5. **与 `ARCH-RT-004` 仍不冲突**：3 ms 管窃取路（池满抢占），`off_time` 管 `off_by` 独占组路／`off_mode=time` 路，两条路不同（模块头同段已澄清）。
6. 另：`off_shape`／`off_curve` 在 stage 29 之后也已求值（五族进 `FadeRamp`，模块头同段）；本 ADR"事实 4"的"曲线部分要动解析面"已过期。

7. **事实 3 已过期**：`R843` 已修正"延迟"措辞（台账 `sfz-core-notes.md:497` ③㈡："旧措辞把 `off_time` 写成'延迟'"，现行表述为"一段长度 ＝ `off_time` 的淡出"）；活尖端 `sfz_instrument.rs` 的"延迟"共 31 处，只指 `delay`／`delay_ccN`（区域起播延迟）与 `ampeg_delay`（包络延迟段），无一处把 `off_time` 写成"延迟"；事实 3 引用的四处（台账字节数表、模块头 `off_mode` 作用面说明、表格行、pan 小节）在活尖端均已无"延迟"表述。事实 3 原文保留作留痕（⛔ 不是现行状态）。
8. **选项 A 的代价前提已证伪**：任务单 `#331` 用 `PreparedRegion::off_time`（摊平期，`f32`）＋ 池级 `FadeRamp` 落地，未动 `SfzVoice`（仍 40 B，判据 `tests/sfz_instrument.rs` 10 处 `assert_eq!(voice, 40, …)`）；`trigger_note` 未引入 `position` 参数（签名仍为 `plan`／`note`／`velocity`／`end_sample`／`track_gain`／`cc`）。选项 A"需 per-voice 淡出状态 ⇒ ＋8 B，或改 `trigger_note` 签名引入绝对帧"的代价前提已失效；选项表（A／B／C／D）保留为历史，代价分析不再作现行依据。
9. **事实 1 的 `error.rs` 旧锚点映射**：事实 1 写的 `error.rs:279-289`（`off_time` 负值 ⇒ `Err`）现行锚点为 `error.rs:308-320`（`InvalidDuration`："目前只有 `off_time`……只额外要求非负"）。事实 1 其余行号为 2026-10-16 成文时行号，已漂移；现行锚点见本 ADR 头部「关联」。

上面"事实 2"与"建议 C"的原文保留作留痕（⛔ 不是现行实现／现行建议）；台账 `docs/ledger/sfz-core-notes.md` 第 3 条的 `off_time` 表述已同步订正（T-FIX-2006385）。
