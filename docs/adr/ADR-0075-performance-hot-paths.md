# ADR-0075 — 性能实测报告（a87a480）复核：热路径深拷贝与 UI 线程阻塞（Proposed）

- **状态**: **P2-A 已落地；P2-B 已落地；P1-A 已落地；P1-C 主路径已落地；
  P1-B 已立项（人类 2026-11-16 明确授权「要立项的你自己立项和推动」）；
  P3 登记暂缓**。
- **立项登记（2026-11-16）**：
  - **P1-A 导出 WAV 线程化** — 实现要点：UI 线程解析选项 → `std::thread::spawn`
    跑 `export_wav_with_sfz_file`（需先确认 `YebanProjectV1: Send`）→
    `weak.upgrade_in_event_loop` 回 UI 组装 receipt；取消语义先做「导出中禁用再次导出」。
  - **P1-B 保存资产异步** — 先写工程主干、资产增量写，UI 立刻返回；必须保持
    `ARCH-SEC-004` 原子落盘不退化。
  - **P1-C 打开工程异步** — 载入线程解析 + 「正在打开…」状态；失败回滚保持当前会话。
  - **P3 增量投影** — 暂缓（结构性最大面，先由 P2-A 的借用读路径铺路）。
- **决定者**: 待人类责任人裁定（P2-A 除外，属确定性局部优化）
- **关联**: `~/work/qoder/性能实测-a87a480.md`（2026-11-16，基线 `main a87a480`）；
  `AGENTS.md §5/§5.7`；代码事实源 `crates/yeban-app/src/host.rs`、`src/undo.rs`、
  `src/main.rs`
- **日期**: 2026-11-16

## 背景

性能实测报告给出 5 类问题（P1-A/B/C、P2-A、P2-B、P3）。本轮**逐条回到当前代码**
核验（⛔ 不拿报告行号当事实），并只落地**语义等价、可判据钉住**的局部优化；
涉及线程化/增量的架构改动登记待裁决。

## 逐条核验与处置

| 项 | 报告结论 | 当前代码核验 | 处置 |
|---|---|---|---|
| **P1-A** 导出 WAV 跑在 UI 线程 | 8s≈1.0s / 60s≈9.7s，3 分钟曲卡 25–30s | 工作线程导出：`wire_module_actions_with_shared` 内 `std::thread::spawn`（host.rs:35910）；句柄存 `PENDING_EXPORT_WORKER`（host.rs:27871）、取消标志 `WAV_EXPORT_CANCEL`（host.rs:27883）；每 2 秒进度 ticker + `module_receipt` 进度回执 | **✅ 已落地**（T-FIX-469 句柄登记、T-FIX-2004932 进度 ticker；导出期间禁再次导出） |
| **P1-B** 保存同步写资产 | 录过 3–5 分钟音频按保存卡数百 ms–数秒 | `live.try_project()`+`graph()`+`assets()` → `save_action::dispatch_save` 同步 | **待立项**：资产增量写/工作线程；需保证原子落盘不退化（`ARCH-SEC-004`） |
| **P1-C** 打开工程同步读解析 | 带资产工程白屏卡 | 主路径已线程化：`wire_open_project` → `begin_open_project` 内 `std::thread::spawn`（host.rs:21199）+ `open_project_document_file_stepwise`（host.rs:21209；启动打开同款 host.rs:20753/:20761）；`OpenProjectLoadProgress` 进度 + `OpenProjectLoadOutcome::Cancelled` 取消回滚。派生路径仍同步（`open_runtime` → `open_project_document_file`）：自动保存恢复（host.rs:4056）、新建工程（host.rs:21556）、模板（host.rs:21950） | **✅ 主路径已落地**；派生三路仍同步（未落地） |
| **P2-A** 拖动每帧深拷贝整工程 | 60–120 次/秒全克隆，「越拖越卡」 | `preview_clip_drag` → `try_project` → `session.project().clone()`（`UndoSession::project` 返回 `&`，clone 是为拿 owned） | **✅ 已修**（见 D1） |
| **P2-B** 60 Hz 心跳常驻 + 每帧字符串 | 空闲 0.6–3.5% 单核 | 停播 40 ms 门约 20 Hz（main.rs:899-904；播放时每跳 60 Hz）；`apply_meters` 15 处 `ui.set_*`（host.rs:11251-11341），14 处值变才写（`meter_stale` 直写）；BPM 投影时格式化（bridge.rs:7555 `bpm_display`），每跳在 `sync_aether_display`（host.rs:55787，由 main.rs:978 的 16 ms 定时器调用）解析回 f32 驱动 `bpm_val`——格式→解析往返仍在 | **✅ 已落地**（停播降频 + 值变写守卫）；BPM 往返解析可缓存，仍是可做的优化 |
| **P3** 编辑无增量 | 每次编辑全量克隆+全量投影 | `try_project()` + `apply_view` 全量 | **待立项**：增量投影是结构性改造（与 P2-A 同源，先把高频只读路径去 clone） |

## 决定 D1 — P2-A 已落地（确定性局部优化）

给 `UndoPort` 加**借用式读**：

```rust
pub fn with_project<R>(&self, f: impl FnOnce(&YebanProjectV1) -> R) -> Option<R> {
    match &*self.session.borrow() {
        UndoBackend::Local(session) => Some(f(session.project())),      // ⛔ 不 clone
        #[cfg(feature = "in-process-mcp")]
        UndoBackend::Authority(authority) => authority.project().map(|p| f(&p)),
    }
}
```

`preview_clip_drag` 改用 `with_project`，只取那一条 placement 的 `start_tick`
（原语义保持：无工程直接返回、摆放不存在则草稿归零）。

- **生产路径（Local）零深拷贝**：拖动 60–120 次/秒不再克隆整工程。
- **控制面路径（Authority）** 仍 clone 一次（控制面 API 只给快照），但那是
  非 UI 高频路径，如实登记。
- ⚠ 闭包在 `RefCell::borrow()` 期间执行：只做纯读/纯算，结果拿出去再写 UI
  （避免重入借 panic）—— 已写进方法文档与判据。

判据：`tests/perf_hot_path_no_full_clone.rs`（✅ 2026-12-11 审计 B5 已恢复至 `crates/yeban-app/tests/perf_hot_path_no_full_clone.rs`）钉住「拖动预览含 `with_project`、
不含 `try_project`」与「Local 分支是 `f(session.project())` 而非 `.clone()`」。

## 建议的人类裁决点

1. **P1-A 导出线程化**——**✅ 已落地**：工作线程导出（host.rs:35910），句柄
   `PENDING_EXPORT_WORKER`（host.rs:27871）、取消标志 `WAV_EXPORT_CANCEL`
   （host.rs:27883），每 2 秒进度 ticker + `module_receipt` 回执；导出期间禁
   再次导出。残留：导出期间是否禁编辑，仍待裁决。
2. **P1-B** 是否立项（保存异步）；**P1-C 主路径已落地**（host.rs:21199
   spawn + `open_project_document_file_stepwise` :21209，进度 + 取消回滚），
   自动保存恢复/新建工程/模板三条派生路径仍同步，待立项。
3. **P2-B 心跳降频**——**✅ 已落地**：停播 40 ms 门约 20 Hz（main.rs:899-904），
   电平 15 处 `ui.set_*` 值变才写；BPM 每跳往返解析（host.rs:55787）仍在，
   解析缓存是可做的后续优化，不再是立项前置。
4. **P3 增量投影**是否立项（最大面，需与 P2-A 之后的读写接口一起设计）。

## 后果

- 正向：拖动预览这条 60–120 次/秒的热路径不再深拷贝整工程，工程做大后
  「拖动掉帧/松手延迟」的结构性来源被移除，且有回归判据。
- 负向 / 限制：逐项状态——P1-A **已落地**、P1-C **主路径已落地**、P2-B
  **已落地**；P1-B **待立项**、P3 **未落地**（架构/线程模型需裁决）；
  报告的实测数字（8s≈1.0s、60s≈9.7s、空闲 0.6–3.5%）是**基线证据**，
  改动后的性能需在 CI 基准或真机上重测，⛔ 不以源码改动充当"已变快"。

## 2026-12-10 补充落地（三批架构提质）
- **P1-B 保存共享资产零深拷贝**：`SaveRequest::with_history_dag_and_shared_assets` 与 `save.rs` `AssetBytes` 直接借用 `Arc<Vec<u8>>` 写出，消除后台保存线程对多 MB 音频字节的二次深拷贝（保持 `ARCH-SEC-004` 原子落盘）。
- **P1-C 派生三路打开**：核验确认自动保存恢复（`host.rs` `PENDING_RECOVERY_OPEN`）与模板打开（`PENDING_TEMPLATE_OPEN`）均已线程化，零残留同步调用点。
- **P3 域级增量投影**：`host.rs` 新增 `ProjectionDirtyDomains` 位掩码与 `apply_view_domains`，将滚动与波形重投影（`reproject_with_scroll`）收敛为 `TIMELINE_AUTOMATION | SESSION_CLIPS` 局部刷新，跳过未变更域的 Slint 模型比对。
