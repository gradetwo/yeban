# SFZ ARIA 扩展 opcode 处置（`varNN_*` / `bend_smooth` / `pitch`）

> 任务：`T-FIX-2003212`，Issue `ISS-MX3GL1Y3-A72B2D`。
> 基线：`main` @ `905f79a3891bc3b8278b80f7d5af496988531041`（下称 `905f79a`）。
> 语料：1398 份 `git ls-files '*.sfz'`；计数口径见 `tools/sfz_support_census.py`。

## §1 问题

Issue 基线 `f6cc5399` 的 residual 桶里有六个名字既无族归属、也无代码字面量：

| 名字 | 出现次数 | 语料库 |
| :--- | ---: | :--- |
| `var01_cutoff` | 6 | karoryfer-string-cyborgs(3)、karoryfer-bear-sax(1)、karoryfer-black-and-blue-basses(1) 等 4 库 |
| `var01_mod` | 6 | 同上 |
| `bend_smooth` | 2 | aliexpress-erhu(1)、cithara-barbarica(1) |
| `var02_cutoff` | 1 | karoryfer-black-and-blue-basses(1) |
| `var02_mod` | 1 | karoryfer-black-and-blue-basses(1) |
| `pitch` | 1 | karoryfer-bear-sax(1) |

合计 17 处。旧行为全部落 `Warning::UnknownOpcode`，用户看得到“unknown”，但看不出
“这是规范里的东西、只是本仓没做”还是“作者拼错了”。

## §2 规范页逐个核对

### §2.1 `varNN_*`

- <https://sfzlab.github.io/sfz-website/documentation/syntax/opcodes/varNN_/>
  正文把 `varNN_*` 定义为**变量调制**：`var01_cutoff=4800` 把变量 1 指向 cutoff，
  `varNN_onccX` 给变量取值；目标列表“基本等同 LFO/包络的调制目标”，变量不能调制
  另一个调制器。
- <https://sfzlab.github.io/sfz-website/documentation/syntax/opcodes/varNN_mod/>
  `varNN_mod` 只接受 `mult` / `add`：`mult` 以 1 为满量程、CC=0 时 0、CC=127 时 1；
  `add` 是默认的加法调制。
- <https://sfzformat.com/tutorials/subtractive_synths/> 给出真实用法：
  `var01_cutoff=6000`、`var01_mod=mult`、`var01_oncc131=1`，用变量把“力度跟踪”
  加到滤波 cutoff 上。

**结论**：这是完整的变量 ＋ 扩展 CC 子系统，不是单个静态参数。当前仓没有变量表、
没有 `varNN_onccX` 的求值通道；正确处置是**明确不支持**，⛔ 不能假装它是静态
`cutoff` 或静默丢掉。

### §2.2 `bend_smooth`

- <https://sfzformat.com/opcodes/bend_smooth/>：SFZ v2，float，Default 0，
  Range `0 to ?`，Unit **ms**；正文“Pitch bend smoothness. Adds ‘inertia’ to pitch
  bends, so fast movements of the pitch bend wheel will have a delayed effect”。
- <https://sfzlab.github.io/sfz-website/documentation/syntax/opcodes/bend_smooth/>
  同义：给弯音加惯性，行为类似 `smoothccN`。

**结论**：需要逐声部的弯音平滑状态（当前弯音在块内直接按 `bend_ratio` 探针求值，
没有“上一时刻弯音值”的状态）。本仓明确不支持，⛔ 不静默。

### §2.3 `pitch`

- <https://sfzformat.com/opcodes/pitch/>：标题即 “tune / pitch”，正文
  “The fine tuning for the sample, in cents.”；表里 `tune` 是 SFZ v1，`pitch_*ccN`
  是 SFZ v2 调制；ARIA 允许更宽的 `-2400..2400`，语料里 `pitch=-1200` 就是证据。
- 同一页明确 `pitch` 是 `tune` 的别名（ARIA 里 `tune_*ccN` 也可作 `pitch_*ccN`
  的别名）。

**结论**：**支持**。`pitch` 不是新参数，读进同一个 `Region::tune`；主名 `tune`
保持 SFZ v1 的 `-100..=100`，别名 `pitch` 按 ARIA 的 `-2400..=2400`。

## §3 落地

### §3.1 `pitch` 别名

- `crates/yeban-sfz/src/instrument.rs` 新增 `read_i32_alias`（主名优先、别名拼写仍
  登记为已消费，避免“主名在场时别名被报未知”）。
- `Region::tune` 的读取改为：
  `read_i32_alias(&scopes, "tune", I32Range::new(-100, 100), "pitch", I32Range::new(-2400, 2400), 0)`。
- 判据 `bare_pitch_is_a_tune_alias_and_is_consumed`：
  - `pitch=-1200` ⇒ `Region::tune == -1200`、零告警；
  - `tune=50 pitch=-1200` ⇒ 主名胜（`tune == 50`）、别名不报未知。

### §3.2 明确不支持：`varNN_*` / `bend_smooth`

- `crates/yeban-sfz/src/parser.rs` 新增 `Warning::UnsupportedOpcode { line, name, feature }`。
  Display：
  `line N: opcode `var01_cutoff` is recognized but not implemented (ARIA varNN_* variable modulation); ignored`
- `unsupported_opcode_reason` 登记表：
  - `varNN_*` → `ARIA varNN_* variable modulation`；
  - `bend_smooth` → `ARIA pitch-bend smoothing`。
- 三条“被忽略 opcode”路径（作用域扫尾、`<curve>`、`<effect>`）统一走
  `warn_ignored_opcode`：登记表命中 ⇒ `UnsupportedOpcode`，否则仍 `UnknownOpcode`。
  ⛔ 两条都照常告警，⛔ 不静默。
- 判据 `aria_var_and_bend_smooth_are_explicitly_unsupported`：
  五个拼写（`var01_cutoff` / `var01_mod` / `var02_cutoff` / `var02_mod` / `bend_smooth`）
  逐一得到 `UnsupportedOpcode`，且没有一条落 `UnknownOpcode`。

### §3.3 census

`tools/sfz_support_census.py` 新增两族：

- `varN`：`^var\d{2}_\w+$`（12 名 / 30 处；含 `var01_oncc131` 等输入形）；
- `bend-smooth`：`^bend_smooth$`（1 名 / 2 处）。

`pitch` 归入 `key` 族（12 名 / 143638 处）。处置后 `--residual` 只剩四个
**有代码字面量**的名字：`param_offset` / `type` / `note_selfmask` / `pitchlfo_fade`
（合计 58 处），**0 个**“既无族、又无字面量”的名字。

## §4 复核命令

```bash
python3 tools/sfz_support_census.py --residual
cargo test -p yeban-sfz --lib
cargo clippy -p yeban-sfz --all-targets -- -D warnings
cargo fmt --all -- --check
```

## §5 后续（若要把 C 档翻 A）

- `varNN_*`：需要变量表（每文件若干个 f32 变量）＋ `varNN_onccX` 的 CC 探针 ＋
  目标调制求值（cutoff/pitch/volume 等）。这是一套新子系统，不是本单的补丁面。
- `bend_smooth`：需要每声部保存上一时刻弯音值，按 `bend_smooth` 毫秒做一阶低通；
  会动 `SfzVoice` 尺寸基线，需单独裁决。
- 两族当前都**不是静默**：`UnsupportedOpcode` 会逐名出现在装载告警里，直到实现为止。
