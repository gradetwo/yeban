# 轨级调律偏移 `tune_offset_cents` 台账

> 来源：T-AUDIT-20261206-447 的 F2 落点（本文件即该落点；原审计注记 `docs/ledger/project-serialization-doc-audit-notes.md` §2 F2）。
> 时点：活尖端 `190ebe9c` 实测。锚点行号均为该尖端现读，行号会漂移，以符号为准。

## 1. 语义

- `TrackV3::tune_offset_cents: Option<f64>`（`project.rs:2056`）：**轨级**调律偏移，单位音分（cents），整条轨恒定。
- 作用在音高换算层：作为增量叠加在 SFZ `tune` / `note_to_hz` 换算之上（与 schema 描述同口径）。
- 只改轨的发声音高，**不改**音符 `pitch`；与工程 `rng_seed` 无关，不引 ADR-0045 的 `melodySeed`（生成旋律的取音种子，另一层）。
- 缺键语义：`None` = 0 音分（无偏移）；`Some(0.0)` 会被写通路归一化回 `None`（见 §3），故落盘文件里 0 偏移恒以"缺键"形态出现。

## 2. 范围与钳制

- `TRACK_TUNE_MAX_ABS_CENTS = 100.0`（`music.rs:64`）：绝对值上限 ±100 音分（一个半音）。
- 越界/非有限 ⇒ `ModelError::TrackTuneOutOfRange` / `NonFiniteValue`（`ops.rs:3291-3298` 校验；`TrackV3::validate` 同口径，`project.rs:2257-2267`）。
- schema 声明：`schemas/project.schema.json` `tracks.*.tune_offset_cents`，`type: ["number","null"]`，`minimum: -100.0`，`maximum: 100.0`，**不进** `required`（T-FIX-2004534 补声明）。

## 3. 写通路

- 唯一写通路：`Op::SetTrackTune`（`ops.rs:1591`），MCP `setTrackTune`（`op_schema.rs:921`）。
- `apply`（`ops.rs:5386-5396`）：先 `canonical_zero`（`ops.rs:1789`，-0.0 ⇒ +0.0），再 `0.0 ⇒ None`，其余存 `Some`；只写这一个字段，不碰 `volume_db`／`pan`／`mute`／`solo`／`delay_samples`／`invert_polarity`。
- 陈旧载荷必被拒：`ops.rs:3284-3298` 以 `None` 视作 0.0 的解出值逐位比较 `old_tune_cents`；逆操作 `ops.rs:4611-4618`。
- e2e：`crates/yeban-mcp/tests/track_tune_e2e.rs`。

## 4. 读回与快照投影

- 读回：MCP 查询面 `domain/notes.rs:15991/15999`（测试断言落进音轨、逆操作回 `None`）；编译期 `notes.rs:11708` 取 `current.tune_offset_cents.unwrap_or(0.0)` 作旧值。
- 引擎快照：`snapshot.rs:230`（`TrackSnapshot::tune_offset_cents: f32`）、`:257`（`track.tune_offset_cents.unwrap_or(0.0) as f32`）、`:330-331`（访问器）、`:2289`（使用点）。
- 混音台 UI：**无投影、无控件**（见 `docs/ledger/app-mixer-notes.md` §3）；调律偏移今天只有 MCP/Op 写面。

## 5. 与 ADR-0049 的关系

- ADR-0049 写面表已补 `setTrackTune` 行（轨道调律偏移族）。`tune_offset_cents` 是 `Option` 字段，缺键即无偏移，不存在"同族不可写"的缺口。
