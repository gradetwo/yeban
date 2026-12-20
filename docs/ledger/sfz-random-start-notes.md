# SFZ 触发期随机族（`offset_random` / `amp_random`）与缺口审计——工作线台账

> 基线 `9b4240aa`（`main`）。本文件两件事：**①** 把这一片真正做掉的
> `offset_random` / `amp_random` 的口径、出处、落地与判据写下来；**②** 记下
> 2026-11-16 那次**可复算的语料普查**与**仍未实现**的族（供下一片排序用）。
> 纪律照旧：数字必须给出**口径与命令**，⛔ 不抄旧台账的手抄值。

---

## §1 语料普查（2026-11-16 实测；2026-12-07 分母复算）

**指标**：`git ls-files -z` 里 `.sfz` 结尾的文件。⚠ 分母有两档：**1 398** 是仓库内
全部追踪的 `.sfz`，其中 **1 397** 份在 `assets/samples/**`（`find` 读数），另 **1** 份是
测试夹具 `crates/yeban-app/tests/fixtures/sampler_c1.sfz`（本文件的下表都用 1 397 的语料面
口径，夹具不含本表任何 opcode；`tests/corpus_random_families.rs::c1_…` 已断言 1_397）。
逐文件剥 `//` 行注释与 `/* */` 块后，用
`(?:^|[\s])([A-Za-z_][A-Za-z_0-9]*)\s*=` 取 opcode 名；命令是**一次性探针**
（`python3 -B`，未入库）。单位：**文件数**（至少出现一次）与**出现次数**。

| opcode | 文件数 | 出现次数 | 本仓状态（2026-11-16 现读） |
| :--- | ---: | ---: | :--- |
| `offset_random` | **79** | **4 901** | ⭐ **本片落地**（解析 → 摊平 → 两条有触发身份的路） |
| `amp_random` | **2** | **19** | ⭐ **本片落地**（同上） |
| `rt_decay` | 5 | 22 | ⭐ **已实现**（释放路径按按住时长乘 `rt_decay_gain`；`rt_decay_held_frames` 记 note-on 帧） |
| `eq1_freq` / `eq1_bw` | 33 / 33 | 33 / 33 | ⭐ **已实现**（三段 `ThreeBandEq`，静态 ＋ `_onccN` / `_curveccN` / `vel2`） |
| `eq1_gain` | 11 | 11 | ⭐ **已实现**（同上，增益调制进同一份 `EqBand::reading`） |
| `fil2_type` | 24 | 47 | ⭐ **已实现**（`PreparedRegion::voice_filter2` ＋ 逐声部第二只 `VoiceFilter`） |
| `eg06_*`（`eg06_time1_oncc109` 为首） | **46** | **1 726** | ◐ **部分实现**（`pitch_eg::PitchEg` 读 `level0`/`level1`/`time1`/`pitch_onccY`；`time0`/`level2`/`time2`/`sustain`/`curvecc` 仍忽略） |
| `var01_*` | 6 | — | ⛔ 未实现（ARIA 变量） |
| `width` | 11 | 26 | ⭐ **已实现**（仅分声道 `render_into_stereo_with_probes` 源侧；单声道路逐位不变，见 §6） |
| `set_hdcc10` | 10 | 10 | ◐ **解析已实现**（`<control>` 的 ARIA 浮点→7 位初值；运行期 CC 域仍 `u8`，无 14 位 CC） |
| `off_shape` | 8 | 8 | ⭐ **已实现**（`off_curve` `-1`/`-2`/`0`/`1`/`2` 五族进 `FadeRamp`，见 §6） |
| `bend_smooth` | 2 | 2 | ⛔ 未实现 |

> ⚠ 这张表**只列本片实测过的名字**。`lfo0N_*` / `fil_type` / `ampeg_*` /
> `fileg_*` / `pitcheg_*` 等族**不在**表里：它们在 `yeban-sfz` + 引擎里已有实现
> （各自有判据），⛔ 不要因为本表没写就当成缺口。

---

## §2 规范逐字（2026-11-16 现读 sfzformat.com）

`offset_random`（<https://sfzformat.com/opcodes/offset_random/>）：

> Random offset added to the region offset.

> Computed when the note is triggered. **Unipolar in ARIA, Cakewalk and rcg sfz.**

表行：Type = integer、**Default = 0**、Range = `0 to 4294967296`、Unit = **sample units**。

`amp_random`（<https://sfzformat.com/opcodes/amp_random/>）：

> Random volume for the region, in decibels.

> Computed when the note is triggered, remains the same for that region for as long as
> the region plays.

> In ARIA and Cakewalk, `amp_random` is **unipolar**. To create variation which can be
> either negative or positive, this needs to be combined with a fixed `volume` offset …

表行：Type = float、**Default = 0**、Range = `0 to 24`、Unit = **dB**。

⚠ **语料反例（实测）**：`assets/samples/freepats-button-accordion-hn/PRESET Button
Accordion HN tuned.sfz:51` 的 `<group>` 段写 `amp_random=-6`（1 处 / 1 文件）。

---

## §3 工程裁决（⛔ 规范没说死的地方）

| # | 裁决 | 依据 |
| :--- | :--- | :--- |
| D1 | 位移取 **`floor(rand × N)` ∈ `[0, N)`** | 页面的 "Unipolar" 只给方向；闭开区间让 `N = 0` 与"不写"**逐位等价**。算术用 `f64`（`N` 可到 `u32::MAX`，`f32` 24 位尾数会丢低位）。 |
| D2 | `amp_random` 取 **单极衰减**：`10 ^ (−(rand × dB) / 20)` | 页面明写 ARIA / Cakewalk 单极；双极是 rgc 的口径，本仓不取。 |
| D2b | `amp_random` 的取值域放宽为 **−24 ..= 24**（表格是 `0 to 24`） | 语料里真有 `amp_random=-6`；拒收会让整份 34 区域乐器不可加载（与 `#206` 容忍 `-1.6.` 同一条"保可加载"纪律）。负值走**同一条公式** ⇒ 提升 `[0, +|v|]` dB，⛔ 不新造语义、⛔ 不当 0。 |
| D3 | 两族与 `lorand` / `hirand` **共用同一个** `trigger_rand(occurrence, note, 1)` | 规范对三者都写 "Computed when the note is triggered"；同次触发一个值让"同一次触发的多个 region"仍然相关（与随机轮替的分段区间语义同源）。 |
| D4 | `offset_random` 只动**起点**，`end` 不动；位移把起点推过终点 ⇒ 该 region **不发声** | 与 `end <= offset` 那条既有归约**同一条**（⛔ 不夹回起点、⛔ 不发明反向区间）。 |
| D5 | 取值域按 **`u32` 全域**（`0 ..= 4294967295`），越界响亮 `IntegerOutOfRange` | 表行上界 `4294967296` 比 `u32::MAX` 大 1，装不进 `u32`；⛔ 不静默钳位。 |
| D6 | **哪些路应用**：有触发身份的两条（实时声部触发、离线 `occurrence` 入口）。一次性回调口 `PreparedSfz::render_block_into_with_cc` **没有** occurrence 概念 ⇒ 按 `rand = 0` 渲染 | 该路**本来就**不做 `seq_*` 轮替与 `lorand` 随机门选择（现读 `sfz_instrument.rs` 的循环体：只有 `accepts` ＋ CC 门控）⇒ 随机族与它们**同一条**边界，⛔ 不是本片新造的例外。 |

---

## §4 落地（四处，各一处实现）

| 件 | 位置 | 说明 |
| :--- | :--- | :--- |
| 解析字段 | `yeban-sfz/src/instrument.rs` 的 `Region::offset_random` / `Region::amp_random` | 缺省 0；越界 `IntegerOutOfRange` / `FloatOutOfRange` |
| 唯一算术 | `yeban_sfz::instrument::offset_random_shift` / `amp_random_gain` | 纯函数、零分配；引擎⛔ 不另抄 |
| 区间 | `Region::playback_span_with_rand`（`playback_span` ＝ `rand = 0` 的同一条实现） | 位移 → 既有 `end` 归约 |
| 摊平表 | `PreparedRegion::offset_random` / `amp_random_db` ＋ `span_bounds_with_rand` / `amp_random_gain` | 触发期求值；实时路径把随机音量**折进** `SfzVoice::track_gain`（⛔ 不新增逐声部字段，`SfzVoice` 仍 **40 B**） |

**尺寸**：`PreparedRegion` `6248 → 6256`（＋8 ＝ `offset_random: u32` ＋ `amp_random: f32`，
摊平期、⛔ 不进实时对象）。`SfzVoice` 40 / `SfzVoicePool` 4800 / `EngineRuntime` 45888
**三条全部 ＋0**（判据 `sfz_instrument::s*_sizes` 的绝对值与 `bus_routing::r6` /
`bus_insert::b5` 的绝对值已按新基线更新）。

**`has_rand` 的语义扩写**：从"有随机门"扩到"**本次触发需要一个随机数**"
（三族任一在场）⇒ 触发期照旧推进每键触发计数并派生 `rand`；三族都不在的库仍为
`false`（分支整段跳过，逐位不变）。

---

## §5 判据

`crates/yeban-engine/tests/sfz_random_start.rs`：

| # | 判据 | 判定量 |
| :--- | :--- | :--- |
| R1 | 摊平表真的带上两族读数 | `offset_random()` / `amp_random_db()`（含缺省） |
| R2 | 实时起点按 `trigger_rand` 位移 | 首帧 == `pcm[100 + floor(rand × 800)] × 同一增益链` |
| R3 | 离线 `occurrence = Some(0)` 与实时同一身份 ⇒ 同起点 | 首帧逐位相同；16 个身份至少两种起点；`None` ⇒ 与不写逐位相同 |
| R4 | `amp_random` 单极衰减、两条路同一乘子 | 比值 == `10 ^ (−(rand × 24) / 20)` 且 ∈ (0, 1] |
| R5 | 两族都不写 ⇒ 逐位不变 | 首帧 == `pcm[0]`；实时 == 离线；显式写 0 也逐位相同 |
| R6 | `has_rand` 三族各自为真、都没有为假 | `has_rand()` |
| R7 | 位移进循环窗口后**回绕**（规范页把"loop 样本从随机起点起播"列为用途） | 首帧 == 回绕点的采样值，离线同身份逐位相同 |

`yeban-sfz` 侧另有**常驻语料判据** `tests/corpus_random_families.rs`（C1：1 397 份语料里
**没有任何**文件因为这两个 opcode 解析失败；C2：accordion 文件的组级 `amp_random=-6`
与 `offset_random=10` 真的继承到末区域），以及四条单元判据（`playback.rs`）：单极区间与 `rand < 1` 的边界
（`0.999999 × 1000 ⇒ 999`）、`NaN` 退化为 0、位移越界 ⇒ `None`、`amp_random` 的
`0 dB ⇒ 恰 1.0` 与越界响亮报错。

---

## §6 各族状态（2026-12-07 复核；剩余缺口按语料面排序）

1. `rt_decay`（5 文件 / 22 处）：⭐ **已实现**。`PreparedRegion::rt_decay` ＋
   唯一算术 `rt_decay_gain`（`sfz_instrument.rs（旧记 :5670）`）；声部在 note-on 记
   `rt_decay_held_frames`（`sfz_instrument.rs:2553`），释放触发时按
   `10 ^ (−(dB × 按住秒数) / 20)` 乘进释放声部（`sfz_instrument.rs:3122-3137`）。
   `rt_decayN` / “对应 attack region”仍未做（模块头 `sfz_instrument.rs:893-913` 登记）。
2. `eq1_*` / `eq2_*` / `eq3_*`（33 / 2 / 2 文件）：⭐ **已实现**。解析层
   `EQ_FREQ_KEYS` / `EQ_BW_KEYS` / `EQ_GAIN_KEYS`（`yeban-sfz/src/instrument.rs:3799-3803`）
   与 `EqBand::reading`（静态 ＋ `_onccN` / `_curveccN` / `vel2`）；引擎侧
   `eq_dsp_bands_from`（`sfz_instrument.rs:9597`）配 `ThreeBandEq`，逐样本
   `filter2.process(filter.process(...))` 之后 `eq.process(...)`（`:10365`）。
3. `fil2_*`（24 文件 / 47 处）：⭐ **已实现**。`PreparedRegion::voice_filter2`
   （`sfz_instrument.rs（旧记 :5947）`）＋ 逐声部 `filters2`；离线/实时两条路都按
   `filter2.process(filter.process(...))` 串联（`:10365` / `:12804-12839`）。
4. `eg06_*`（46 文件 / 1 726 处）：◐ **部分实现**。`yeban-sfz/src/pitch_eg.rs` 的
   `PitchEg` 已消费 `eg06_level0` / `level1` / `time1` / `pitch_onccY`（两位编号
   `eg6_*` 与 `eg06_*` 同一编号），并接进 `pitcheg` 支路；⛔ `time0` / `level2` /
   `time2` / `sustain` / `curvecc` 仍被**逐名忽略**（`pitch_eg.rs:47-58` 的已知偏差表）。
5. `width` / `width_onccN`（11 / **10** 文件；`width_oncc` 18 处）：⭐ **已实现**，
   但**只在分声道路径**。`PreparedRegion::width_with_cc`（`sfz_instrument.rs（旧记 :6847）`）
   在 `render_into_stereo_with_probes` 里与 `apply_stereo_width_position` 一次算完
   （`:12602`）；`SynthEngine::render_track` 的单声道旧入口 ⛔ **不施加**，保持逐位不变
   （`:1022-1023`）。要全轨都用宽度，需走 `render_track_stereo`。
6. `set_hdccN`（10 文件）：◐ **解析已实现，运行期仍缺 14 位域**。`<control>` 段的
   `set_hdccN` / `set_realccN` 已按 ARIA 浮点 `0..=1` 四舍五入进 7 位初值
   （`yeban-sfz/src/control.rs:142-150`、`parse_set_hdcc_name` `:292`、`set_hdcc_declaration` `:322`）；
   但引擎 CC 探针仍是 `Fn(u8) -> u8`，⛔ 没有 `0..=16383` 的 14 位 CC 域。属架构单。
7. `off_shape`（8 文件）：⭐ **已实现**（stage 29）。`off_curve` `-1`/`-2`/`0`（`x^n`，
   `n` ＝ `off_shape`）/`1`（`n^x`）/`2`（对数）五族全部进 `FadeRamp`
   （`sfz_instrument.rs:289-291`）；曲线在触发期折成 `FADE_KNOTS` 段折线，逐帧只剩一次乘加。
8. `var01_*`（6 文件）/ `bend_smooth`（2 文件）：面小、语义跨播放器不一致，先登记。
   ⭐ **2026-12-01 追加（T-FIX-2003212）**：已改为**明确不支持**的响亮登记
   （`Warning::UnsupportedOpcode`），⛔ 不再落 generic `UnknownOpcode`；
   `pitch` 另行接成 `tune` 的 ARIA 别名。规范页与裁决见
   `docs/ledger/sfz-unsupported-aria-notes.md`。
