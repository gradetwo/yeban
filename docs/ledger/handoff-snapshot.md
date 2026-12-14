# 交接快照（**由 `scripts/dev/render-handoff.py` 生成，请勿手改**）

数字与清单都直接取自 `gate-status.md` / `phase-status.md`；「已决状态」「读这份快照的纪律」两节是生成器模板文字，不取自两台账。

## 门禁（`docs/ledger/gate-status.md`）

- 已接线 **18** · 部分 **0** · PENDING **3**（共 21 条）

## 阶段项（`docs/ledger/phase-status.md`）

- 已完成 **19** · 部分 **22** · PENDING **6**（共 47 项 = 顶层阶段项；全表 162 行）

## 仍未闭环的门禁（逐条）

- `MUST-GATE-010` — **PENDING**。理由：**2026-12-15 订正（裁决 5078 / T-FIX-2019654）**：本行此前标为接线状态，引 `crates/yeban-model/src/ops.rs` 的 `state_tree_is_conserved_under_reverse_undo`（CI 上 `sequence_steps()` 取 `CI_SEQUENCE_STEPS = 10_000`，32 个 case，逐字节守恒断言；可复跑命令出处：`cargo test -p yeban-model --lib state_tree_is_conserved_under_reverse_undo`，`f719d3bc` 本机实跑 0 失败、1/1）—— 该判据与常量已随 `1453fc952`（2026-12-08 测试剪枝）删除（`docs/ledger/feature-alignment.md` 同题行 2026-12-08 已就地更正）。活尖端复核：`crates/`、`scripts/`、`.github/` 内 `YEBAN_PROPTEST_CASES`、`state_tree_is_conserved_under_reverse_undo`、`sequence_steps`、`CI_SEQUENCE_STEPS` 四串均零命中，`yeban-model` 的 `proptest` 仅剩 `[dev-dependencies]` 声明（`crates/yeban-model/Cargo.toml:43`）、无任何使用 ⇒ 10,000 步逆向守恒**当前无判据运行**，不得再声称接线。⚠ 上引复跑命令当前只会匹配到 0 条测试而空绿，**不构成证据**。`MUST-GATE-010` 的要求本身仍在路线图；恢复判据（重建 property 测试并接 CI 放大）须另立代码单，本行只订正文档真值
- `BASELINE-003` — **PENDING**。理由：**2026-10-07 口径裁决（负责人批准，`HD-59`；见 `docs/adr/ADR-0002-baseline-verdict-hardware.md` 的「裁决」一节）—— 正式口径 = 绘制回调耗时（不含呈现），门限 = 规格自己的 `[UI-NOTE-001]` 步骤 ④ 的 ≤ 2 ms；墙钟帧周期降级为环境读数、不作判决。** ⚠ 本行此前那句"**有意挂起**（**负责人裁决 = 选项 B**）"是**旧口径**的记录，按纪律保留在本行上面（只标注不改写）：其"无 GPU ⇒ 软件光栅化"的理由**说的是托管 runner**（对），而"需要固定刷新率硬件"的理由**在参考机（自适应刷新率面板）上并不成立**（见下的对照实验）。**仪器变更**：`crates/yeban-app/examples/fps_gpu.rs` 改用 `slint::Window::set_rendering_notifier`，取 `RenderingState::BeforeRendering` → `RenderingState::AfterRendering` 区间；上游把 `AfterRendering` 的语义逐字写为"后备缓冲**尚未**送显（例如 GL swap buffers）"（`i-slint-core-1.18.1/api.rs:346-348`），而 FemtoVG 的 `present_surface()`/`swap_buffers()` 在其**之后**才调用（`i-slint-renderer-femtovg-1.18.1/lib.rs:332-335`、`opengl.rs:275`，且该后端的 `submit_commands` 是**空实现**）⇒ 采样区间**不含**交换/垂直同步。**三道 GPU 闸全部保留**（显式 `BackendSelector` + `require_opengl()`、摘除 `SLINT_BACKEND`、平台槽位探针），并新增**运行期**见证 `GraphicsAPI::NativeOpenGL`（旧行"公开 API 查不到运行期 renderer 名字"那句保留因此可以撤掉）。**参考机实测（本机 = 负责人指定的参考机 MacBook Pro M2 Max / Mac14,5；命令 `cargo run --release -p yeban-app --locked --example fps_gpu`；6 次运行（末次在最终代码上，含 release 重编），load 4.25–9.42）**：绘制回调 **p99 = 2.440 / 2.441 / 2.504 / 2.551 / 2.956 / 3.049 ms**（p50 2.056–2.788 ms，max 2.538–3.929 ms，**573–598 / 598–599 次回调 > 2 ms**）⇒ **未达标** ⇒ 本行保持 **PENDING**，但性质已变：**不是"有意挂起/缺硬件"，而是"已量到读数、读数未达标"**（按纪律**不调参以求通过**）。**环境读数（同一次运行，非门限）**：墙钟帧间隔 p50 **8.326–8.332 ms**、p99 **9.633–10.381 ms**、max 259–313 ms（每次运行有 1 帧 > 33.3 ms 的离群）。……
- `BASELINE-006` — **PENDING**。理由：⚠️ **2026-10-18 就地更正（`HD-48` 裁决 = 选项 B）**：Token 那一半**不再是"待裁决 tokenizer"** —— 负责人裁决**不引入第三方分词器**，改报 **`bytes / 4` 的显式近似**（`payload.rs` 的 `TOKEN_ESTIMATOR = "按字节/4 估算、非真实分词"`，读数形如 `3012 B · token ≈ 753（按字节/4 估算、非真实分词）`）。⇒ **本行状态仍 PENDING**（因为近似值**不能**声称"Token 中位数 ≤600 已达标"，它只是量级）；若将来要真值 ⇒ 另开一单裁决 tokenizer（触及红线 2 与 `MUST-GATE-005` vendor）。

## 仍未闭环的阶段项（逐条）

- `ROAD-M-1-003` — **PENDING**
- `ROAD-M-1-005` — **部分**
- `ROAD-M-1-006` — **PENDING**
- `ROAD-M0-001` — **部分**
- `ROAD-M0-002` — **部分**
- `ROAD-M0-003` — **PENDING**
- `ROAD-M0-004` — **部分**
- `ROAD-M0-005` — **部分**
- `ROAD-M0-006` — **PENDING**
- `ROAD-M0-009` — **部分**
- `ROAD-M1-003` — **部分**
- `ROAD-M1-005` — **PENDING**
- `ROAD-M2-001` — **部分**
- `ROAD-M2-002` — **部分**
- `ROAD-M2-004` — **部分**
- `ROAD-M2-005` — **部分**
- `ROAD-M2-006` — **部分**
- `ROAD-M3-001` — **部分**
- `ROAD-M3-002` — **部分**
- `ROAD-M3-003` — **PENDING**
- `ROAD-M3-004` — **部分**
- `ROAD-M3-005` — **部分**
- `ROAD-M3-006` — **部分**
- `ROAD-M3-007` — **部分**
- `ROAD-M4-006` — **部分**
- `ROAD-M4-007` — **部分**
- `ROAD-M4-010` — **部分**
- `ROAD-M4-011` — **部分**

## 已决状态（未闭环门禁的处置现状；无待选项）

以下两条未闭环门禁的决策均已落定，无待选选项——

- `BASELINE-003`：口径已由 `HD-59`（2026-10-07）裁定，优化由 `HD-60` 延后——等优化排期；`ADR-0002:38` 明写这不是「待人类裁决」。
- `BASELINE-006`：`HD-48`（2026-10-18）已选选项 B（`bytes / 4` 显式近似）——近似值只是量级，若将来要真值另开一单裁决 tokenizer。

若将来新增未闭环门禁且需人类裁决，在此补一条。

## 读这份快照的纪律

- **判决只能来自 CI**（`ci.yml` 自动档 / `gates-manual.yml` 手动档），本页的数字**不是**判决。
- 逐腿要看 `conclusion` **与 `steps` 数**：`steps=0` 的 success 是空心绿。
- 每条「已完成/已接线」的背后应当有一条**可复跑**的命令或 run id；没有就回 `gate-status.md`（门禁）/ `phase-status.md`（阶段项）要。
