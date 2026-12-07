# `BASELINE-003` 10 万音符场景 —— 实现简报

目标：把**真实钢琴卷帘视图**接进已存在的计时循环，得到绘制回调耗时（不含呈现）的 p50/p99 并与正式门限 **p99 ≤ 2 ms** 对比（2026-10-07 口径裁决 HD-59；帧率只作环境读数，不作判决）。门禁现状：**PENDING** —— 参考机实测绘制回调 p99 2.440–3.049 ms，未达标（HD-60；门限 2 ms 未改）。
规格见 `docs/DEVELOPMENT_LEDGER.md` 第 136 轮；计时路径与放置位置见第 145 / 148 / 149 轮。

## 已就位（无需重做）

- **计时循环**：`crates/yeban-ui-test-port/src/render.rs` 的测试 `frame_time_path_produces_a_real_distribution_and_non_trivial_frames`
  —— 一次 `LivePort::new(size, permission, registry, build)`，然后 600 次 `Instant::now()` + `window.request_redraw()` + `window.capture()`，
  打印 p50/p99/max 与 `golden_evidence(&image).summary()` 见证。夹具上实测 p50 0.912 ms / p99 1.111 ms（历史读数，仅作记录）。
- **真实视图与模型**在 `yeban-app`（`src/test_port_adapter.rs` 已经在驱动真实主窗口并写产物）。
- **约束**：`Tier1Window::install` 设的是进程/线程级 Slint platform ⇒ **每个测试线程只能装一次**。
- **判据口径**：夹具上的数字**不能**当门禁结论 —— 门禁要的是 10 万音符滚动。

## 需要写的两件

### 1. 10 万音符夹具（`yeban-model`）

已知锚点：

| 事实 | 位置 |
| :--- | :--- |
| 现成小工程 | `crates/yeban-model/src/samples.rs:200` `pub fn filled_project() -> YebanProjectV1` |
| 轨道构造助手 | `crates/yeban-model/src/samples.rs:150` `pub(crate) fn midi_track(id: EntityId) -> TrackV3`（`filled_project` 用它建 lead 轨）|
| 音符结构 | `crates/yeban-model/src/music.rs:230` `pub struct MidiNote { id, start_tick, duration_ticks, pitch, velocity, ... }` |
| 夹具 id 生成 | `crates/yeban-model/src/samples.rs:134` `pub(crate) fn fixture_id(index: u128) -> EntityId`（确定性 ULID；与 `EntityId::new()` 的随机生成相对）|

**已答的两点**（2026-12-07 核对活尖端后记）：

1. 如何**可变地**取到某个 clip 的音符集合：`project.clip_pool.values_mut()` 循环找到带音符的 clip，再调 `entry.content.notes_mut()`（`crates/yeban-model/src/project.rs:1388` `ClipContent::notes_mut() -> Option<&mut BTreeMap<EntityId, MidiNote>>`；非 MIDI 片段返回 `None`）。注意：不能用 `Iterator::find` 再借可变（实测 E0596），`project_with_notes`（`samples.rs:828`）用显式循环实现。
2. 生成**唯一** `EntityId` 的正式构造器就是 `EntityId::new()`（`crates/yeban-model/src/ids.rs:53`，`Ulid::generate()`：当前时间 + 随机低位；`commit.rs:41`："真实调用方用 `EntityId::new` 生成身份即可"）。`fixture_id`（`samples.rs:134`）是样本用的确定性 ULID 测试用具，不是正式路径。

生成器（已落地，`samples.rs:828`）与判据：

```rust
/// 造一个含 `note_count` 个音符的工程（已落地：`crates/yeban-model/src/samples.rs:828`）。
/// 确定性：同一 count 得到同一音符集合与同一音符数；id 走 `EntityId::new()`（随机 ULID），
/// 两次调用的规范化 JSON 不一定逐字节相同（见函数文档 `samples.rs:823-827`）。
pub fn project_with_notes(note_count: usize) -> YebanProjectV1;
```

- 判据 A：`project_with_notes(100_000)` 的音符总数**恰好** 100_000（不是"大约"）。
- 判据 B：**确定性** —— 调两次，两次的音符数一致（恰好 `note_count`）；**不**声称逐字节相同：id 由 `EntityId::new()` 本机生成，两次调用的规范化 JSON 不一定逐字节相同（`samples.rs:823-827` 函数文档；测试 `samples.rs:1692` 只断言音符数与铺展）。
- 判据 C：性能 —— **未执行**：生成耗时无计时断言、无实测记录（不得写成已通过）。

### 2. `yeban-app` 的计时用例

- 用真实主窗口 + `project_with_notes(100_000)`，循环 600 帧，每帧把滚动推进 `viewport_width/120` px（1/120 屏宽，1 屏/秒；`fps_gpu.rs:393`、`test_port_adapter.rs:1387`）。
- 打印 p50/p99/max + 见证（帧数、音符数、每帧非黑像素数）。
- **不要**在 `ci.yml` 断言：托管 runner 的帧率读数不算数（`spikes/README.md` 第 36 行）。
- 判决**不**走帧率：手动档 `fps` 的读数只作环境读数（2026-10-07 口径裁决 HD-59；墙钟帧周期不作判决）。正式判决只看绘制回调 p99 ≤ 2 ms。
- 牙测：旧门限 8.3 ms 已失效（正式门限为绘制回调 p99 ≤ 2 ms）；当前仓内无「关虚拟化视口再渲染同一视图」的对应判据。

## 纪律提醒

- 本机跑 `test` **与 clippy**（第 144 轮的教训：漏 clippy 曾让 CI 两条腿变红）；`light` 现在会自动 clippy 轻量改动 crate。
- 加依赖要重生成许可清单（`python3 scripts/gates/license_inventory.py`）。
- 读测试输出**看尾部**、数 `FAILED`，不要 `head`（第 165 轮的教训）。
- 提交信息用英文；未读回的判决不是通过。
