# 延音踏板（CC64）驱动 `trigger=release` 的时机 —— 落地台账

> 状态：**已落地**（2026-11-16 声部层；2026-11-25 引擎事件面；2026-12-07 台账按
> 活尖端复核刷新）。规范要求 `trigger=release` 在“note-off **或** 踏板松开”时发声
> （<https://sfzformat.com/opcodes/trigger/>）；`release_key` 不受踏板影响。
> 这条语义现在由两条链共同承担：主调度路径把 `MidiCc{64}` 泳道换算成发声终点，
> 实时 CC64 跃变经 `EngineEvent::ControlChange` 驱动声部层踏板状态。

---

## §1 规范事实（`yeban-sfz` 已建模）

`TriggerEvent::NoteOff { pedal_down: bool }` 的文档逐字（`crates/yeban-sfz/src/instrument.rs`）：

> 规范里 `trigger=release` 的 region "will play on note-off **or** sustain pedal off"，
> 因此踏板踩下时它**不**发声（等踏板松开再报一次本事件）；`release_key` 则完全忽略踏板。

`Trigger::responds_to`：`release` 只认 `NoteOff { pedal_down: false }`；`release_key`
认任意 `NoteOff`；`PedalUp` 只让 `Trigger::Release` 命中，避免踏板松开时重复播
`release_key` 采样。

## §2 现状（活尖端）

| 件 | 现状 |
| :--- | :--- |
| `yeban-sfz` | ✅ `TriggerEvent`（`NoteOff` / `PedalUp`）、`responds_to`、踏板语义有判据 |
| `SfzVoicePool` | ✅ `set_pedal` / `pedal_down` / `mark_sustained` / `sustained` / `clear_sustained`；`trigger_release` 按 `pedal_down` 选 `NoteOff` 事件，`trigger_pedal_up` 走 `PedalUp` |
| `SynthEngine::note_off_with_sources` | ✅ 踏板踩下时不停声部、只响 `release_key`、标记挂起；槽级 `pedal_pending[128]` |
| `SynthEngine::set_sustain_pedal` | ✅ 踏板松开时逐个 `release_note` ＋ `trigger_pedal_up`；纯复音轨同样生效（T-FIX-274） |
| `EngineEvent::ControlChange` → 声部层 | ✅ `rt.rs` 出队臂只记 CC64 的 `Option<bool>` 跃变，快照借出后逐轨应用 |
| 主调度路径 | ✅ `snapshot::project_schedules` 按 `MidiCc{64}` 泳道调用 `pedal_hold_end_tick`，延后 `ScheduledNote.end_sample`；实时走带与离线导出同源 |
| 离线导出 | ✅ `yeban-app::sfz_load::SfzTrackSource` 消费调度表的起点/终点；它不消费 CC64 事件流，也不建模“释放段拉长” |

池尺寸实测钉值为 **17176 B**（`crates/yeban-engine/tests/sfz_instrument.rs` 与
`bus_insert.rs` 的 `size_of::<SfzVoicePool>()` 断言）。

## §3 落地口径

1. **踏板状态是每轨（每槽）一位**：`SfzVoicePool::set_pedal(bool)` 记录状态并返回
   **down → up** 跃变；`SfzVoicePool::silence()` 清 `sustained[128]`，但**保留**
   `pedal_down`（它是设备/控制面状态，⛔ 不被一次 seek 改写）。
2. **键松开 + 踏板踩下**：`release_key` 区域立刻触发
   （`NoteOff { pedal_down: true }`）；`release` 区域不触发；不调 `release_note`
   （attack 声部继续响）。
3. **踏板松开**：`SynthEngine::set_sustain_pedal(track, false, Some(plan))` 对每个挂起音高
   先 `release_note`，再 `trigger_pedal_up`（只认 `release` 的区域），最后清挂起位；
   返回新建的释放声部数。纯复音轨 `sfz = None` 时只把挂起键送进 `release_all`。
4. **挂起表**：`SfzVoicePool::sustained[128]` ＋ 既有 `key_velocity` / `key_on_frame`；
   槽级 `SynthEngine` 另有 `pedal_pending[128]`，与池状态同源（只由 `set_sustain_pedal` 写）。
5. **重踩/重触发**：note-on 重触发清掉该键挂起位（`clear_sustained` / `pedal_pending = false`），
   新声部覆盖旧声部。

## §4 判据（与 `crates/yeban-engine/tests/sfz_sustain_pedal.rs` 对齐）

| # | 判据 | 判定量 / 测试名 |
| :--- | :--- | :--- |
| P1 | 踏板踩下时键松开：`release` 不响、`release_key` 响 | `p1_with_the_pedal_down_only_release_key_regions_fire_on_key_up`；`created == 1`、首帧 = release_key 样本值 |
| P2 | 踏板松开：`release` 响、`release_key` **不重复**响 | `p2_on_pedal_up_only_release_regions_fire`；`created == 1`、首帧 = release 样本值 |
| P3 | 重触发清掉挂起位 | `p3_retriggering_the_key_clears_the_sustained_flag`；`sustained(note) == false` |
| P4 | `release_note` 与释放声部都推迟到踏板松开 | `p4_the_synth_defers_both_the_release_voice_and_the_note_stop_until_pedal_up`；真 `SynthEngine` 的 attack 声部在 held 帧后仍非零，抬起时 `set_sustain_pedal` 返回 1 |

## §5 实现读数

- `TriggerEvent::PedalUp`：✅ 已加；`release` 认、`release_key` 不认。
- 池状态与挂起位：✅ `set_pedal` / `mark_sustained` / `sustained` / `clear_sustained`。
- `trigger_release` 按踏板选事件；`trigger_pedal_up` 复用 `trigger_event`。
- `SynthEngine::note_off_with_sources`：✅ 踩下不停声部、只响 `release_key`、标记挂起。
- `SynthEngine::set_sustain_pedal`：✅ 松开逐个释放、建 `PedalUp` 声部、清挂起位。
- `EngineEvent::ControlChange` → `set_sustain_pedal`：✅ 已接（见 §7）。
- 判据：✅ `tests/sfz_sustain_pedal.rs` P1～P4（本地 4/4）。

## §6 ADR-0071 边界（按主调度路径与 `SfzTrackSource` 现读）

- **主调度路径**：`snapshot::project_schedules` 在投影期读取每轨 `MidiCc{64}` 泳道
  （`read_enabled` 且有点才生效），用 `pedal_hold_end_tick` 把 `ScheduledNote.end_sample`
  延后；全踏板延到踏板抬起 tick，半踏板按 `v/64` 缩放保持区间。实时走带与离线导出
  读同一份调度表，因此**保持时长**在两条路上同源。
- **离线导出**：`SfzTrackSource::new` 接收 `(start_frame, duration, pitch, velocity)`，
  按调度终点渲染，并在 `out[held_frames]` 起写释放段；它**没有**逐 CC64 事件流，
  也**不**建模释放段拉长。这是 ADR-0071 D1 已登记的代价：投影只表达“终点延后”。
- **实时声部层**：`rt.rs` 只消费 `EngineEvent::ControlChange` 的 CC64 跃变；投影路径
  不调用 `set_sustain_pedal`。两者当前是“主调度延终点 + 实时事件改声部状态”并存，
  ⛔ 不互相冒充。
- **半踏板（CC64 0..127）**：调度路径按 `v/64` 缩放保持区间；声部层 `set_pedal` 只有
  通断两态（阈值 64）。半踏板的释放段拉长仍只在时长模型里，不在声部层。

## §7 CC64 跃变 → 逐轨应用（已落地）

`EngineRuntime::render_block` 的 1) 段（`rt.rs`）在批量出队时只把 CC64 值写进
`ControlChangeState`，并记一个定长 `Option<bool> pedal_transition`（⛔ 不分配、⛔ 不进
逐样本路径）。单量子内多次 CC64 跃变时**最后一个**生效，语义是“本量子末的踏板状态”。

快照经 `snapshot.begin_block()` 借出后（2) 段），在逐轨渲染之前应用：

1. 先遍历 `current.sfz()`，对每条有摊平表的轨调
   `synth.set_sustain_pedal(*track, down, Some(plan.prepared()))`；
2. 再遍历 `current.tracks().keys()`，对纯复音/鼓机轨调
   `set_sustain_pedal(*track, down, None)`（T-FIX-274：踏板是演奏状态，与音源无关）。

`set_sustain_pedal` 在状态未变时早退，因此第二趟对第一趟处理过的轨是空操作。
验收读数：实时 `CC64=127 → 键松开`（`release` 不响、`release_key` 响）→ `CC64=0`
（`release` 响）；判据见 §4 P1/P2/P4 与 `tests/sfz_sustain_pedal.rs`。

## §8 依赖与文件面

- 依赖：`line/sfz-release-samples` 的 `trigger_event` 与释放掩码（已落地）；本片在
  其上叠加踏板状态与挂起表，⛔ 不改释放族既有口径。
- 文件面：`crates/yeban-sfz/src/instrument.rs`（`PedalUp` 变体）、
  `crates/yeban-engine/src/sfz_instrument.rs`（池状态/挂起位/`trigger_pedal_up`）、
  `crates/yeban-engine/src/synth.rs`（`set_sustain_pedal` / `note_off_with_sources`）、
  `crates/yeban-engine/src/rt.rs`（CC64 出队臂与快照后逐轨应用）、
  `crates/yeban-engine/src/ring.rs`（`ControlChange` 承载）、
  `crates/yeban-engine/src/snapshot.rs`（`pedal_hold_end_tick` / `project_schedules`）、
  `crates/yeban-app/src/sfz_load.rs`（`SfzTrackSource` 离线消费调度终点）、
  `crates/yeban-app` 的实时 MIDI 输入映射、
  `crates/yeban-engine/tests/sfz_sustain_pedal.rs`（P1～P4）。
