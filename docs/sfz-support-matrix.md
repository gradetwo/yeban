# SFZ 支持范围矩阵

> 适用版本：`main` @ `3639fa8dee6acc98dec492f40233b5a81a756e96`（下称 `3639fa8d`；
> 旧钉 `f6cc5399` 已作废——`EQ_FREQ_KEYS` / `read_eq_bands` / `delay_seconds_at` /
> `ThreeBandEq` 在该提交尚不存在，旧锚点不可能落在对应行，T-FIX-2019859 重签）。
> 本文锚点以 `file::symbol` 为主、行号为附注（按 `3639fa8d` 取）；行号会随提交
> 漂移，**按符号名机械复核**（`git grep -n '<symbol>' 3639fa8d -- crates/`）。
> 相关台账：`docs/ledger/sfz-core-notes.md`（解析层历史）、
> `docs/ledger/sfz-opcode-gaps-notes.md`（缺口收口轮）、
> `docs/ledger/sfz-support-census.md`（语料普查快照）。

## §1 一句话结论

本仓的 SFZ 支持范围**以代码里的「消费登记」为唯一判定**，没有、也不应该有静态 opcode 白名单；
语料里出现而未被消费的名字**只发 `Warning::UnknownOpcode`、装载与发声照常**（不是错误、不是拒绝装载）。

## §2 判定权在哪：三档状态，以及为什么没有「支持清单」

### §2.1 三档定义

| 档 | 含义 | 用户能观察到什么 |
| :--- | :--- | :--- |
| **A 已接线** | 解析进 `yeban_sfz::Region`，且渲染三路（离线 / 摊平 / 实时）至少一路真的读它 | 听到差别 / 行为差别 |
| **B 已解析未接线** | 字段在 `Region` 上、可读可测，但渲染路径不读（或只离线读） | **无差别**（仪表盘上看得见、声音里听不见） |
| **C 未识别 / 明确不支持** | 解析期没登记（`Warning::UnknownOpcode`），或已查规范页但明确不实现（`Warning::UnsupportedOpcode`） | **无差别**，但**有告警**；⛔ 不失败 |

### §2.2 为什么静态清单不可行

未知 opcode 的判定是**运行时消费登记**，不是查表：

- `crates/yeban-sfz/src/parser.rs::scan_unknown_opcodes`（:1677）：扫 `region/group/master/global(/control)`
  四（五）张作用域表，凡 `consumed_opcodes` 里没有、且本文件没报过的名字，逐名发
  `Warning::UnknownOpcode { line, name }`（按名去重）。
- 名字由**归约侧**登记（`parser.rs::note_consumed_opcode` → `instrument.rs::note_consumed_name`，:2669）。
  也就是说「认得」＝「归约时有人 `scopes.get()` 过它」。

更要紧的是 **opcode 名是索引族**，绝大多数名字是 `format!` 拼出来的，源码里根本没有字面量：

| 语料里的真名 | 源码里的构造点 | 「搜字面量」的后果 |
| :--- | :--- | :--- |
| `locc107` / `hicc107` | `crates/yeban-sfz/src/instrument.rs::CcGate`（`loccN`/`hiccN` 门控归约） | 判成未知 |
| `eg06_time1_oncc109` | `crates/yeban-sfz/src/pitch_eg.rs`（`format!("eg{index}_…")` 构造名） | 判成未知 |
| `lfo01_freq` | `crates/yeban-sfz/src/instrument.rs::read_generic_lfos`（`lfoN_*` 归约，:5611） | 判成未知 |
| `amp_velcurve_100` | `crates/yeban-sfz/src/instrument.rs::Region::velocity_curve`（`amp_velcurve_N` 点表） | 判成未知 |
| `effect1..4` | `instrument.rs::EFFECT_SEND_KEYS`（:3043） | 只看字面量会漏掉 `effect3` |

实测：语料 836 个不同名字里，**按本文件 §6 第 1 条的字面量比对会有 726 个「假未知」**
（占 **86.8%**），其中 496 个是 `*_ccN/_onccN/_curveccN/_smoothccN` 后缀族
（`_ccN` 262、`_onccN` 171、`_curveccN` 61、`_smoothccN` 2）。⇒ 本文的族表按**语法**归类，
计数由脚本复算（§5），支持与否按 §3 的代码锚点逐族落地。

### §2.3 三处权威入口

1. **消费登记**（真相）：`parser.rs::scan_unknown_opcodes` ＋ 各族的 `scopes.get(…)` 调用点（§3 的锚点）。
2. **既有巡检判据** `S118` 已随 2026-12-08 测试剪枝（`1453fc952`）删除：原「仍未做 / 另开单 /
   不识别」25 条清单与 `Recognized` / `NotRecognized` 两腿现无对应判据，落地某族不再有机械
   提醒改清单。本文族表是当前唯一登记，落地时须人工同步本文。
3. **语料普查** `tools/sfz_support_census.py`（§5）：回答「哪一族在 1398 份真库里真被用到」。

## §3 族级矩阵（A / B / C 三档）

语料列由 `python3 tools/sfz_support_census.py` 生成（口径见 §5.2），分母 **1398** 份 `*.sfz`。

| 族 | 档 | 代码锚点（`file::symbol`，行号附注按 `3639fa8d`） | 语料名数 / 出现次数 |
| :--- | :--- | :--- | ---: |
| `sample` / `default_path` | A | `instrument.rs::Region::sample`（:776）、`playback.rs::SampleSpan`（:86）＋ `sfz_instrument.rs::reduce_span`（:1200，步 3 闭合） | 2 / 65016 |
| `key`（`lokey/hikey/key/pitch_keycenter/pitch_keytrack/transpose/tune/pitch/…`） | A | `instrument.rs::Region` 键位字段群、`sfz_instrument.rs::PreparedRegion`（触发期键位/轮替）；`pitch` 是 `tune` 的 ARIA 别名（`instrument.rs::read_i32_alias`，:4639） | 12 / 143638 |
| `loop_*`（`loop_start/loop_end/loop_mode/loop_count/loop_crossfade`） | A | 任务 `#91`；`instrument.rs::Region::loop_crossfade`（:834）、`sfz_instrument.rs::PreparedRegion::loop_crossfade_frames`（帧换算） | 2 / 284 |
| `count` / `seq_position` / `seq_length` | A | `count`：T-FIX-645（`instrument.rs::Region::count`，:832）；`seq_*`：`instrument.rs::Region::seq_position`（:936）＋ `sfz_instrument.rs::PreparedRegion::seq_position`/`seq_length`（:2611/:2617，轮替互斥） | 2 / 31717 |
| `group` / `off_by` / `off_mode` / `off_time` / `off_shape` / `off_curve` | A | `#94`（独占组）＋ `ADR-0008` 裁决 C 撤销；stage 29：`sfz_instrument.rs::FADE_KNOTS`（:5113）＋ `::build_knots`（:5194，五族进 `FadeRamp`） | 6 / 17509 |
| `trigger` / `rt_decay` | A | `instrument.rs::Region::trigger_by_note`（:794）、`Region::rt_decay`（:806） | 5 / 7250 |
| `sw_*`（keyswitch） | A | 唯一判定实现 `crates/yeban-sfz/src/instrument.rs::KeyswitchGate::ok`（:1025；`sw_last` 无 `sw_default` ⇒ 严格策略）；引擎侧 `sfz_instrument.rs::PreparedRegion::keyswitch_ok`（:2563）仅转发，⛔ 不是第二份判定 | 6 / 10220 |
| `loccN` / `hiccN` / `xfin_*` / `xfout_*` | A | `instrument.rs::CcGate`（门控）、`crossfade.rs::XfCurve`/`XfAxis`（等功率交叉淡化） | 83 / 10337 |
| **`varNN_*`（ARIA 变量调制）** | **A（cutoff / pitch / volume）** | T-FIX-2012515：`instrument.rs` 的 `read_variable_mods` ＋ `modulation.rs` 的 `BakedVariableMod`／`variable_offset_with`；三个目标已接离线／摊平／实时三路，未实现目标仍走 `UnsupportedOpcode`（⛔ 不静默） | 12 / 30 |
| **`bend_smooth`（SFZ v2 弯音平滑）** | **C（明确不支持）** | 同上（逐声部弯音惯性状态未实现；⛔ 不静默） | 1 / 2 |
| `ampeg_*` | A | `instrument.rs::Region::ampeg_attack`（:836 起头一族）、`eg.rs::EgDef`；`#92`、`#104`、`#106` | 71 / 9173 |
| `ampeg_dynamic` | A | T-FIX-2012515：`instrument.rs` 的 `ampeg_dynamic` 归约 ＋ 引擎 `AmpegShape` 段级缓存（`0` 段中冻结、`1` 逐块按 CC 重算） | — |
| `fileg_*` / `pitcheg_*` | A | `instrument.rs::Region::fileg`（:858 全族）、`sfz_instrument.rs::eg_run_from_with_cc`；判据 `tests/sfz_eg.rs` E13-E15 | 17 / 90、2 / 10 |
| `egN_*`（`pitch_eg` 族） | A | `pitch_eg.rs::PitchEg`＋ `instrument.rs::Region::pitch_eg`（:966）；越界下标「按无该族退休」 | 14 / 1730 |
| `velcurve`（`amp_velcurve_N`） | A | `instrument.rs::Region::velocity_curve`（点表，缺省两端 `0` / `1`） | 61 / 14503 |
| `lfoN_*` ＋ v1 三族（`amplfo/fillfo/pitchlfo`） | **A（有上限）** | `sfz_instrument.rs::LFO_OSC_CAP`（:1871，`= 8`）：**每区域第 9 台起引擎不产出运行束、静默不生效且无告警**（定长运行束与 defs `zip` 截断；B 档退化，如实登记、不 panic；用户面登记见九语手册 ch03 SFZ 节） | 105 / 605 |
| `filter`（`cutoff` / `cutoff2` / `resonance` / `resonance2` / `fil_*` / `fil2_*` 及 `_ccN` / `_onccN` / `_curveccN` 调制） | A | `instrument.rs::Region::cutoff2`（:904 第二级）等滤波字段群、`playback.rs::filter_cutoff_hz`（:274）；`fil2_*` 族 T-FIX-279 | 24 / 265 |
| `offset` / `end` / `direction` / `offset_random` | A | `sfz_instrument.rs::reduce_span`（:1200，步 3：三条路共用）、`PreparedRegion::offset_random`（触发期随机位移） | 3 / 7550 |
| `hirand` / `lorand` | A | `instrument.rs::Region::lorand`/`hirand`（:940/:942）＋ `sfz_instrument.rs::PreparedRegion::lorand`/`hirand`（随机轮替） | 2 / 24686 |
| `effect1..4`（aux 发送） | A | `instrument.rs::EFFECT_SEND_KEYS`（:3043）；`sfz_instrument.rs::PreparedRegion::effect_sends`（`[f32; 4]`）、`::region_effect_sends`（:4413，逐声部发出） | — / — |
| 混音（`volume`/`gain`/`pan`/`width`/`position`/`note_polyphony`） | A | `volume`/`gain` 同键：`instrument.rs::build_region`（:3427 `scopes.get("volume").or_else(…"gain")`）；`pan`/`width`/`position`：`sfz_instrument.rs::PreparedRegion::pan`/`position`/`width`（分声道渲染 ＋ `mixer.rs::centered_pan_gains`，:81）；`note_polyphony`：`#100` | 8 / 10565 |
| 调制项 `*_ccN` / `*_onccN` / `*_curveccN` / `*_smoothccN` | A | `modulation.rs::parse_modulation_name`（:528）、`#104`、`#119`、`#121`、T-FIX-281A/B/C | 159 / 22108 |
| **`eqN_*`（EQ 段）** | **A（已接线）** | `instrument.rs::EQ_FREQ_KEYS`/`EQ_BW_KEYS`/`EQ_GAIN_KEYS`/`EQ_VEL2FREQ_KEYS`/`EQ_VEL2GAIN_KEYS`（:2888-2900 五组键常量）、`::read_eq_bands`（:2998，`build_region` :3545 调用）、`Region::eq`（:916）；`sfz_instrument.rs::PreparedRegion::eq`（:2455）＋ `::eq_dsp_bands`（:2751）、`voice_filter.rs::ThreeBandEq`（:619） | 14 / 120 |
| **region 级 `delay`** | **A（已接线）** | `instrument.rs::Region::delay_ccs`（:874）、`Region::delay_seconds_at`（:1584）；`sfz_instrument.rs::PreparedRegion::delay_seconds`（:2312，触发期换算 `delay_frames` 推迟发声 :938） | 5 / 7250 中的 `delay`、`delay_cc1` 两名字 2943 处 |
| `meta`（`label` / `set_*` / `v000` / `label_ccN`） | 非音频 opcode | `label.rs`（标签）、`control.rs`（`set_*`）；不影响发声 | 221 / 3141 |

> `effect1..4` 与 `meta` 两行的语料计数由 §5 的族划分归到别处（前者并入 `mod`/`meta` 边界），
> ⛔ 不要拿这两行当「零使用」的证据 —— 它们是**机制**行，不是高频 opcode。

### §3.1 族名对照（普查脚本 ↔ 本文 §3）

普查脚本 `tools/sfz_support_census.py` 的族名是**语法桶**（为计数服务），本文 §3 的行是
**产品族**（为判定服务）；两套名字的对应关系固定如下，原判据 `sfz_support_matrix_doc.rs` 的
`the_matrix_covers_every_family_that_the_census_measures` 已随测试剪枝删除，两边对应现无机械
守卫（谁加族不加行不再自动红，须人工核对）。

| 脚本族名 | 对应本文 §3 的行 |
| :--- | :--- |
| `loop` | `loop_*` |
| `count` | `count` / `seq_position` / `seq_length` |
| `off` | `group` / `off_by` / `off_mode` / `off_time` / `off_shape` / `off_curve` |
| `trigger` | `trigger` / `rt_decay`（⚠ `delay` / `delay_cc1` 也落这个桶，但 `delay` 的真档位见 §3 `delay` 一行 ＝ A） |
| `choke` | `sw_*`（keyswitch） |
| `sample` | `sample` / `default_path` |
| `key` | `key`（`lokey/hikey/key/pitch_keycenter/pitch_keytrack/transpose/tune/pitch/…`） |
| `cc-gate` | `loccN` / `hiccN` / `xfin_*` / `xfout_*` |
| `varN` | `varNN_*`（ARIA 变量调制；cutoff / pitch / volume 为 A 档，其余目标 `UnsupportedOpcode`） |
| `bend-smooth` | `bend_smooth`（SFZ v2 弯音平滑；C 档，`UnsupportedOpcode`） |
| `egN` | `egN_*`（`pitch_eg` 族） |
| `ampeg` | `ampeg_*` |
| `fileg` | `fileg_*` / `pitcheg_*` |
| `pitcheg` | `fileg_*` / `pitcheg_*` |
| `velcurve` | `velcurve`（`amp_velcurve_N`） |
| `lfoN` | `lfoN_*` ＋ v1 三族（`amplfo/fillfo/pitchlfo`） |
| `eqN` | **`eqN_*`（EQ 段）**（A 档） |
| `filter` | `cutoff` / `cutoff2` / `resonance` / `resonance2` / `fil_*` / `fil2_*` 及 `_ccN` / `_onccN` / `_curveccN` 调制 |
| `slice` | `offset` / `end` / `direction` / `offset_random` |
| `rand` | `hirand` / `lorand` |
| `effect` | `effect1..4`（aux 发送） |
| `mix` | 混音（`volume`/`gain`/`pan`/`width`/`position`/`note_polyphony`） |
| `mod` | 调制项 `*_ccN` / `*_onccN` / `*_curveccN` / `*_smoothccN` |
| `meta` | `meta`（`label` / `set_*` / `v000` / `label_ccN`） |
| `residual` | 见 §5.3 的四个「有代码字面量、只是族划分没覆盖到」名字 |

## §4 三档里最容易被误读的五条

1. **未知 opcode 不会让装载失败**：`Warning::UnknownOpcode` 走告警通道，`SfzFile` 照常返回 `Ok`。
   静默的是「名字被丢掉」这件事，**不是**整份音色被拒。⚠ 但对用户而言两者体感相同（声音没变化），
   所以 GUI 是否把告警显示出来才是关键 —— 见 `out2003045` 报告里登记的 `ISS-MX3G7IZ1-A53E3B`。
2. **`eqN_*` 已接线，不再是缺口**：14 个名字 / 120 处全部被消费；静态 freq/bw/gain/vel2freq/vel2gain
   五组键与 `_ccN` / `_onccN` 调制见 `instrument.rs::EQ_FREQ_KEYS` 等五组常量（:2888-2900）、
   `::read_eq_bands`（:2998），引擎侧由 `voice_filter.rs::ThreeBandEq`（:619）出声。
   `eq*_gain_onccN` 仍被明确排除在 `volume` 族之外 —— 那是调制族分类边界，不是“EQ 没做”。
3. **`lfoN` 的第 9 台起是 B 档**：解析照常、`lfo.rs::GenericLfo::value_at` 可求值，引擎只给
   `sfz_instrument.rs::LFO_OSC_CAP = 8`（:1871）个名额，超出静默不生效、无告警（九语手册
   ch03 SFZ 节已登记用户面口径）。语料里 `lfoN_*` 有 105 个名字，但**单区域超过 8 台**才退化 —— 未在语料里实测到，登记为风险而非事实。
4. **`off_shape` / `off_curve` 已不是缺口**：`sfz-opcode-gaps-notes.md` §5.3 与 §2 的「仍未做」是
   stage 29 之前的结论，现已求值（`-1/-2/0/1/2` 五族进 `FadeRamp`）。本文档与那份台账都已就地加指针。
5. **两套声部窃取键不是同一把**：轨内 SFZ 声部池用
   `sfz_instrument.rs::select_victim`（:7270，键 `(淡出中优先, 触发序最老, 下标最小)` 取最小）；
   MCP 流式路径用 `crates/yeban-sfz/src/voice_pool.rs::victim_key`（:639，键
   `(层级: 退役/释放 < 静默 < 其余, 电平低优先, 触发序, 下标)`，经
   `yeban-mcp/src/domain/sfz_stream.rs::StreamingVoicePool` 使用）。⛔ 不要拿一边的
   排序口径推另一边的窃取结果。

## §5 语料普查（可复算）

### §5.1 用法

```bash
python3 tools/sfz_support_census.py            # 族 × 名字数 × 出现次数（Markdown）
python3 tools/sfz_support_census.py --residual # 追加归不进任何族的名字
python3 tools/sfz_support_census.py --json     # 机器可读
```

只读 `git ls-files '*.sfz'`（**1398** 份，⛔ 不含工作区未跟踪文件）；stdlib，无依赖。

### §5.2 口径（与仓库既有普查对齐）

- 行内 `<name> = <value>` 的**左值**，`name` 必须满足 `^[a-z][a-z0-9_]*$`；
- **跳过**空行与 `//` 开头的整行注释；⛔ 不剥行尾注释（与 `#121` 的「三元组口径」一致，
  该口径已证 8 档同值）；
- 左边界＝**行首或空白**（⛔ 不用 `[^a-zA-Z]`，否则 `lfo02_eq1gain_oncc115` 里的
  `gain_oncc115` 会被数成裸用法 —— `#119` 的教训）；
- 计数单位＝**出现次数**（⛔ 不是文件数；文件数口径见 `modulation.rs::parse_modulation_name` 那类逐名表）。

### §5.3 结果摘要

- 836 个不同名字，380607 处出现，归入 23 个语法桶 ＋ `residual` 4 个名字（58 处）。
- 前四族占用量：`key` 143638、`sample` 65016、`count`（`seq_*`）31717、`rand` 24686。
- `residual` 4 个名字逐个核过源码字面量：`type`、`param_offset`、`note_selfmask`、`pitchlfo_fade`
  在 `yeban-sfz` 里有字面量（属族划分没覆盖到，⛔ 不是未知）。
- `var01_cutoff` / `var01_mod` / `var02_cutoff` / `var02_mod` / `bend_smooth` / `pitch` 六个名字
  （17 处，5 个库）已在 `ISS-MX3GL1Y3-A72B2D` 中逐个查规范页并处置：
  `pitch` 是 `tune` 的 ARIA 别名，已接线（`read_i32_alias`）；`varNN_*` 的
  cutoff / pitch / volume 三目标已由 T-FIX-2012515 接线，其余目标与 `bend_smooth`
  仍在解析期走 `Warning::UnsupportedOpcode`（⛔ 不再落 generic `UnknownOpcode`，
  ⛔ 也不静默）；census 相应新增 `varN` / `bend-smooth` 两族。
- **各库分布**：`--residual` 的每条都带「库（次数）」，最多三个库，超出标「等 N 个库」
  （库标签＝`assets/samples/<库>/…` 的第二级）。
- 完整表见 `docs/ledger/sfz-support-census.md`。

## §6 复核方式（三条命令）

```bash
# 1) 某个名字到底认不认（看有没有消费点；反例见 §2.2）
git grep -n "\"<name>\"" 3639fa8d -- crates/yeban-sfz/src crates/yeban-engine/src

# 2) 语料里它到底有多少（口径 §5.2）
git grep -h -E '^[ \t]*<name>[ \t]*=' 3639fa8d -- '*.sfz' | wc -l

# 3) 既有巡检是否已经登记过它（Recognized / NotRecognized 两腿）
git grep -n "<name>" 3639fa8d -- crates/yeban-engine/tests/sfz_instrument.rs
```

## §7 与两份台账的关系（⛔ 不删旧结论）

| 台账 | 过期结论 | 本文的处理 |
| :--- | :--- | :--- |
| `docs/ledger/sfz-opcode-gaps-notes.md` §2.3 / §5.3 | `off_shape` / `off_curve`「仍未做」 | 追加修订段点名 stage 29 已落地（原文保留） |
| `docs/ledger/sfz-core-notes.md` §5 第 2 条 | 「`ampeg_*`/`fileg_*`/`pitcheg_*`、滤波、LFO、`egN_*` 一律忽略」 | 追加修订段：该句是**解析层**的旧范围自述；产品范围以本文 §3 为准 |
| `docs/ledger/sfz-opcode-gaps-notes.md` §5.5「边界」段 | region 级 `effect1`/`effect2`「仍不读」 | 追加修订段：四个全读，给解析层＋引擎层＋`SfzAuxBank` 锚点（原文保留） |
| `docs/ledger/sfz-opcode-gaps-notes.md` §5.5「追加」段 | 引擎侧「仍没做的：读取与 DSP」（三个分句） | 追加修订段：D5/D6 已落地，三个分句逐句点名（原文保留） |
| `docs/ledger/sfz-core-notes.md` §5 第 1 条 | `<curve>`/`<effect>`/`<midi>`/`<sample>` 段头「未建模」 | 原文继续成立（本文未改动其结论） |

## §8 与 issue `ISS-MX3EA1PM-61A006` 的逐条对账

| issue 里的点 | 本单处置 |
| :--- | :--- |
| 1. `sfz-core-notes.md` §5 说 `ampeg_*`/`fileg_*`/`pitcheg_*`/滤波/LFO/`egN_*` 一律忽略，与现状不符 | ✅ 已追加修订段（§7 第 2 行）：点名该句是**解析层**历史自述，产品范围以本文 §3 为准 |
| 2. `sfz-opcode-gaps-notes.md:129` 说 `off_shape`/`off_curve` 仍未做 | ✅ 已追加修订段（§5.3 表后）：点名 stage 29 已落地＋五族进 `FadeRamp` |
| 3. 同文件说 region 级 `effect1`/`effect2` 仍不读 | ✅ **不成立**：`EFFECT_SEND_KEYS` 四个全读；已在 §5.5「边界」段后追加修订段并给解析层＋引擎层锚点 |
| 4. 同文件说引擎侧没有读取与 DSP | ✅ **不成立**：`PreparedRegion::effect_sends`／`region_effect_sends`／`SfzAuxBank::send_for` 全线在位；已在 §5.5「追加」段后追加修订段 |
| 5. 没有文档列出未识别名字、各库分布与次数，也没说明「未知只 warning」 | ✅ 本文 §1／§2.1 明写语义；§5 与 `docs/ledger/sfz-support-census.md` 给可复算的分族计数与 residual 的**各库分布** |
| 「76 个未识别名字 / 5,343 次」 | ⚠ **无法复现**：该读数未附脚本与口径。本文给出两种可复算口径：字面量比对 ⇒ 726 个假未知（§2.2）；族语法 ＋ 字面量 ⇒ **0 个真未知**；另有 6 个已逐个处置的名字 / 17 处（`varNN_*` 的 cutoff/pitch/volume 已接线、其余目标与 `bend_smooth` 明确不支持，`pitch` 为 `tune` 别名已接线）。分母同为 1398 份 `*.sfz` ⇒ 差异来自口径，⛔ 不是语料变了 |

> 一句总结：issue 的 5 个点分三类 ——
> ① **第 1、2 点**：台账确实还挂着过期结论，属实，已就地加指针；
> ② **第 3、4 点**：那两句**确实还写在台账里**（所以「台账过期」属实），但**句子描述的现状已不成立**
> （`effect1..4` 四个全读、引擎侧发送与 DSP 全线在位）⇒ 指针里同时写明反例与锚点；
> ③ **第 5 点**：属实，已由本文 §1／§2.1 与 §5 补齐。
> ⛔ 三种情况都必须区分开写 —— 只报「照做」会掩盖事实，只报「issue 错了」会掩盖台账仍在误导读者。
