# SFZ 语料 opcode 普查快照

> 生成命令：`python3 tools/sfz_support_census.py --residual`
> 生成基线：`main` @ `905f79a3891bc3b8278b80f7d5af496988531041`；语料＝`git ls-files '*.sfz'` 共 **1398** 份。
> 口径（左值正则、注释、左边界、计数单位）见 `docs/sfz-support-matrix.md` §5.2。
> ⛔ 本表是**语料侧**计数，**不是**支持与否的判定；判定见矩阵 §3 的代码锚点。

| 族 | 不同名字 | 出现次数 | 语料里最常用的三个名字 |
| :--- | ---: | ---: | :--- |
| `loop` | 2 | 284 | `loop_mode`(267)、`loop_start`(17) |
| `count` | 2 | 31717 | `seq_position`(21586)、`seq_length`(10131) |
| `off` | 6 | 17509 | `group`(9147)、`off_by`(7401)、`off_mode`(879) |
| `trigger` | 5 | 7250 | `trigger`(4267)、`delay_cc1`(1720)、`delay`(1223) |
| `choke` | 6 | 10220 | `sw_last`(3453)、`sw_label`(1852)、`sw_hikey`(1672) |
| `sample` | 2 | 65016 | `sample`(64945)、`default_path`(71) |
| `key` | 12 | 143638 | `hikey`(32196)、`pitch_keycenter`(31735)、`lokey`(30444) |
| `cc-gate` | 83 | 10337 | `locc107`(2591)、`hicc107`(2015)、`xfin_hicc1`(1012) |
| `varN` | 12 | 30 | `var01_cutoff`(6)、`var01_mod`(6)、`var01_oncc131`(6) |
| `bend-smooth` | 1 | 2 | `bend_smooth`(2) |
| `egN` | 14 | 1730 | `eg06_time1_oncc109`(1174)、`eg06_time1_oncc120`(441)、`eg06_time1_oncc123`(30) |
| `ampeg` | 71 | 9173 | `ampeg_release`(2250)、`ampeg_attack_oncc100`(1433)、`ampeg_attack`(827) |
| `fileg` | 17 | 90 | `fileg_depth`(17)、`fileg_sustain`(17)、`fileg_decay`(15) |
| `pitcheg` | 2 | 10 | `pitcheg_delay_oncc116`(5)、`pitcheg_depth_oncc111`(5) |
| `velcurve` | 61 | 14503 | `amp_velcurve_100`(1424)、`amp_velcurve_40`(1234)、`amp_velcurve_25`(1077) |
| `lfoN` | 105 | 605 | `lfo01_pitch_oncc111`(34)、`lfo01_freq`(26)、`lfo01_freq_oncc112`(25) |
| `eqN` | 14 | 120 | `eq1_bw`(33)、`eq1_freq`(33)、`eq1_gain_oncc77`(23) |
| `filter` | 24 | 265 | `cutoff2`(47)、`fil2_type`(47)、`cutoff`(36) |
| `slice` | 3 | 7550 | `offset_random`(4901)、`offset`(2593)、`end`(56) |
| `rand` | 2 | 24686 | `hirand`(13097)、`lorand`(11589) |
| `mix` | 8 | 10565 | `volume`(8504)、`pan`(1221)、`amp_veltrack`(612) |
| `meta` | 221 | 3141 | `v000`(77)、`v127`(76)、`label_cc100`(62) |
| `mod` | 159 | 22108 | `pan_oncc122`(5318)、`tune_oncc123`(5318)、`pan_oncc95`(2164) |
| `residual` | 4 | 58 | `param_offset`(19)、`type`(19)、`note_selfmask`(12) |

合计：836 个不同名字，380607 处出现。

## residual（归不进任何已知族 ⇒ 最可能是真未知）

- `param_offset` × 19（库：karoryfer-big-rusty-drums(19)）
- `type` × 19（库：karoryfer-big-rusty-drums(19)）
- `note_selfmask` × 12（库：cithara-barbarica(12)）
- `pitchlfo_fade` × 8（库：mtg-solo-sax(8)）

## 说明

- `residual` 不是「一定不支持」：其中 `type` / `param_offset` / `note_selfmask` / `pitchlfo_fade`
  在 `crates/yeban-sfz` 里有字面量消费点，只是没归进 §3 的族；本快照里**没有**
  「既无族、又无字面量」的名字。
- `var01_cutoff` / `var01_mod` / `var02_cutoff` / `var02_mod` / `bend_smooth` / `pitch` 六个名字
  （17 处，分布在 karoryfer-string-cyborgs / karoryfer-bear-sax / karoryfer-black-and-blue-basses /
  aliexpress-erhu / cithara-barbarica 五个库）已在 `ISS-MX3GL1Y3-A72B2D` 中逐个查规范页并处置：
  `pitch` 是 `tune` 的 ARIA 别名，已接线（`read_i32_alias`）；`varNN_*` 与 `bend_smooth`
  明确不支持，解析期改为 `Warning::UnsupportedOpcode`（⛔ 不再落 generic `UnknownOpcode`，
  ⛔ 也不静默）。census 新增 `varN`（12 名 / 30 处）与 `bend-smooth`（1 名 / 2 处）两族。
- 「各库分布」按 `assets/samples/<库>/…` 取库名（其余按仓库内前两级目录）；
  每个名字最多列出现次数前三的库，超出用「等 N 个库」标注（issue `ISS-MX3EA1PM-61A006` 第 5 点）。
- 与仓库既有普查（`modulation.rs:680` 那类逐名表）**口径相同、粒度不同**：那些表按单个 opcode 给
  「次数 ／ 文件数」，本表按**族**给「名字数 ／ 出现次数」。两者可交叉复核（矩阵 §6 第 2 条）。
- ⚠ **题目里的「76 个未识别名字 / 5343 次」无法复现**：该读数未附脚本与口径；本仓按矩阵 §6
  第 1 条复算，在「字面量比对」口径下为 **726 个假未知**（矩阵 §2.2）；在「族语法 + 字面量」口径下，
  本快照的 `residual` 只剩 4 个**有代码字面量**的名字（58 处），**0 个**「既无族、又无字面量」的名字。
  三种口径的分母都是 1398 份 `*.sfz`，差异全部来自口径，⛔ 不是语料变了。
