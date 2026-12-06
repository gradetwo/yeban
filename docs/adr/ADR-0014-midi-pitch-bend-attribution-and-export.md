# ADR-0014 — MIDI 导入与导出弯音归属与线格式转换

- **状态**: **Approved** (经 2026-10-25 常设授权裁决并完全落地 D1/D2/D3)
- **决定者**: Agent (依据人类常设授权："遇到需要裁决的、参考 Logic Pro 自己裁决")
- **关联**: `MODEL-AST-005`（`MidiNote::pitch_bend_curve`）；`ADR-0012`（弯音曲线坐标、形状与校验）；
  `crates/yeban-midi/src/midi.rs`（`parse_smf`）；
  `crates/yeban-midi/src/import.rs`（`plan_midi_import`）；
  `crates/yeban-midi/src/export.rs`（`export_midi`）；
  `docs/ledger/handover-latest.md` §0.5.8 第 8 项「弯音归属」。
- **日期**: 2026-10-26

## 背景

夜半模型层已在 `MidiNote` 中支持 `pitch_bend_curve: Vec<(u64, i16)>`，并在 `ADR-0012` 中严格立法：
- `tick` 是**音符局部**坐标（`0` = 音符起点 `start_tick`）；
- `cents` 相对音高，闭区间 `[-1200, 1200]`；
- tick 严格升序，线性插值，末点之后保持末值。
且母带渲染与 DSP 实时引擎均已对其进行物理求值（`#311b`）。

然而在 MIDI 文件互操作层（`yeban-midi`）：
1. 导入解析侧（`parse_smf`）：收到 `MidiMessage::PitchBend` 仅记录 `aux_events.record(MidiAuxEventKind::PitchBend)` 并全量报丢，报文为「a channel pitch bend applies to every sounding note; there is no honest per-note attribution rule」；
2. 导出侧（`export_midi`）：注释显式声明 `pitch_bend_curve` 不导出。

由于现代数字音频工作站（如 Logic Pro）在单音旋律或独奏轨中大量使用弯音，全量丢失导致音乐表现力严重折损。

## 决定

### D1: 解析层读出 14-bit 弯音事件

在 `crates/yeban-midi/src/midi.rs` 中：
1. 新增 `ParsedPitchBend`：
   ```rust
   pub struct ParsedPitchBend {
       pub track: usize,
       pub channel: u8,
       pub tick: u64,
       pub cents: i16,
   }
   ```
2. 标准 MIDI 默认弯音范围为 ±2 半音（±200 cents），中点为 `8192`（0x2000）；实际换算按本通道当刻的 RPN 0 弯音灵敏度取范围（缺省 ±2 半音）：
   $$\text{cents} = \operatorname{round\_div}((v - 8192) \times \text{range\_cents}, 8192) \text{，钳到 } [-\text{range\_cents}, +\text{range\_cents}]$$
   其中 `v` 为 SMF 14-bit 值（`0..=16383`），`range_cents = range_semitones × 100`，`round_div` 为**对称舍入**（半值远离零）。原 2026-10-26 版公式用 `+4096` 偏置做截断，只对非负分子等价于四舍五入，对下弯（负分子）会把值向零拉半步（如满下弯给出 `-199` 而非 `-200`），故已由 T-FIX-925 替换（见「演进记录」）。模型层另按 ADR-0012 D7 校验 `cents ∈ [-1200, 1200]`。
3. 在 `ParsedMidi` 中新增 `pub pitch_bends: Vec<ParsedPitchBend>`。

### D2: 导入归属逻辑 —— 单发声「唯一才归属」

在 `crates/yeban-midi/src/import.rs` 的 `plan_midi_import` 中：
1. 遵循歌词归属（`attach_lyrics`）已确立的「唯一才归属」原则：
   对于轨 $T$、通道 $C$ 上的弯音事件 $(T, C, \text{tick}, \text{cents})$：
   查找在当前轨与通道上处于鸣响区间（`note.start_tick <= tick < note.end_tick`）的音符集合。
2. 若鸣响音符数**恰为 1**（单发声旋律线）：
   - 该弯音事件唯一归属于该音符；
   - 局部坐标计算：`rel_tick = scale_ticks(bend.tick, ppq) - scale_ticks(note.start_tick, ppq)`；
   - 插入该音符的 `pitch_bend_curve`，遵循 `ADR-0012`（保持 tick 严格升序；同 tick 覆盖更新）；
3. 若鸣响音符数为 0（空档期）或 >1（和弦复音复用单通道）：
   - 无法诚实判定归属，记入丢失（`dropped`）；
4. 统计与分桶：`read == attached + dropped` 守恒断言。

### D3: 导出层支持弯音序列写回

在 `crates/yeban-midi/src/export.rs` 的 `export_midi` 中：
1. 遍历音轨音符，当音符拥有非空 `pitch_bend_curve` 时：
   对每个 `(note_tick, cents)`：
   - 绝对 tick：`abs_tick = effective_start + note_tick`，其中 `effective_start = note.start_tick + micro_timing_ticks`（并入微时值偏移，钳到 ≥ 0），与 `NoteOn` 取同一生效起点；
   - 换算为 14-bit MIDI bend：
     $$v = 8192 + \operatorname{round\_div}(\text{cents} \times 8192, \text{range\_cents}) \text{ clamp 至 } [0, 16383]$$
     其中 `range_cents = range_semitones × 100`（轨内弯音范围，`2..=24` 半音，见「演进记录」T-FIX-926）；`round_div` 为对称舍入（半值远离零），导出与回读用同一规则，整数音分多轮往返不再逐轮向零漂移。
   - 插入 `MidiMessage::PitchBend` 事件；
2. 若曲线末点弯音不为 0 cents，在音符结束绝对时刻 `effective_start + note.duration_ticks` 插入一条中点（8192，即 0 cents）复位弯音事件，防止弯音泄漏到通道后续音符。

## 影响

- 兼容性：所有既有无弯音 MIDI 文件导入导出逐字节等价；
- 确定性：归属算法为纯函数，跨架构和操作系统保持一致；
- 往返保真度：带弯音的单音音符在夜半与标准 DAW 之间实现高保真互操作。

## 演进记录

本节记录 ADR 成文（2026-10-26）之后的实现演进；正文 D1/D3 的公式已按现行实现改写。「背景」一节描述的是落地前的状态（导入侧全量报丢、导出侧登记「不导出」），今天已是历史。

- **2026-10-26 — D1/D2/D3 同日落地**：提交 `f66232dd3`（`feat(midi): implement pitch bend attribution and export per ADR-0014 [ARCH-EXT-002]`）一次实现三条决定，与提案提交 `675e7da9d` 同日。本 ADR 状态据此由 `Proposed` 更新为 `Approved`（姊妹 ADR-0013 的先例：落地后经常设授权裁决更新状态，见 `docs/DEVELOPMENT_LEDGER.md`）。
- **2026-11-14 — C-2：`slide` 折进弯音曲线**（提交 `87e7636bc`）：`export_midi` 把音符级 `slide` 按引擎求值口径写成标准 pitch bend 事件（`slide_merged_bend_curve`）；SMF 没有滑音字段，弯音是唯一标准载体。折完之后编码器与普通弯音曲线走同一条路；SFZ `CC140` 标注不可移植。
- **2026-11-28 — T-FIX-925：对称舍入**（提交 `3867857bc`）：编码（`encode_pitch_bend_cents`）与回读（`decode_pitch_bend_cents`）统一走对称舍入（半值远离零），替代原公式的截断；整数音分多轮往返不再逐轮向零漂移（判据 `pitch_bend_curve_does_not_drift_toward_zero_across_three_rounds`）。
- **2026-11-28 — T-FIX-926：弯音范围参数化**（提交 `817ac8992`）：范围不再钉死 ±2 半音，改为按最终曲线最大 `|cents|` 抬高（`2..=24` 半音）；超 ±2 半音时在通道 tick 0 写 RPN（CC 101/100/6/38），≤ ±2 半音保持旧口径（不写 RPN）。此前普通曲线超 ±2 半音只钳位不抬高，会静默截断用户数据（如 1000c 回读成 199c 且不写 RPN）。
- **ADR-0012 D4 已撤销（2026-10-25）**：D4「非空 ⇒ 首点必须 `tick == 0`」已撤销，现行规则是「首点可以是任意 `tick ≥ 0`，首点之前 `cents` 一律取 `0`」（见 ADR-0012「裁决记录 → D4」）。实现与现行规则一致：`attach_pitch_bends` 可产出首点 > 0 的曲线；`bend_cents_at` 按「首点前 0、点间线性、末点后保持」求值。
