# ADR-0066 — 铅笔左键拖拽的时值语义（混合形态已落地）

- **状态**: **Accepted** —— 集成者依 2026-10-25 人类常设授权裁定；混合形态已落地
  （2026-12-06 于活尖端 `b14d4435` pack68 核对，审计 T-AUDIT-20261206-360）。
- **决定者**: 已裁决（集成者依 2026-10-25 人类常设授权裁定）
- **关联**: 缺口 `D-UI-12`（已关闭，随本票落地）；姊妹缺口 `D-UI-13`（命中不分作用域，
  已修 `8ca460ba4`，带五条判据 `crates/yeban-app/tests/d_ui_13_roll_hit_scope.rs`；
  随后两枚 clippy 热修 `6809d13e4`、`a95851e2b`）；
  `crates/yeban-app/src/input.rs:588-637`（`ToolDrag` 五格）、`input.rs:663`
  （`Self::Pencil => ToolDrag::ResizeDuration`）、
  `crates/yeban-app/src/host.rs:42646`（`begin_note_drag` 的工具门）、
  `host.rs:42152-42166`（拖拽臂表）、
  `host.rs:38509`（键盘臂 `Action::ResizeSelectionDuration`）、
  `host.rs:41140`（`resize_duration_delta_for` = 一个吸附网格 `ROLL_SNAP_GRID_TICKS` = 240 tick，
  `host.rs:40401`）
- **日期**: 2026-11-02（初稿）；2026-12-06（改写为已落地记录）

## 现行语义（2026-12-06 活尖端核对，基线 `b14d4435`）

1. **五个 `ToolDrag` 变体均有生产消费者**。`input.rs:580-586` 的工具矩阵表与
   `host.rs:42152-42166` 的拖拽臂表都是这个口径：
   `MoveNote`（选择工具）与 `AdjustVelocity`（力度工具）经 `begin_note_drag` /
   `begin_velocity_drag` 接线；`ResizeDuration`（铅笔）经 `begin_note_drag` 的工具门 +
   `commit_note_drag` 的 `is_resize` 分支（`host.rs:42813-42871`）；`SliceAcross` /
   `EraseSweep`（剪刀／橡皮擦）经 `begin_sweep_drag`（`host.rs:43274`）/
   `commit_sweep_drag`（`host.rs:43324`）。`input.rs` 全文"裁决未定"命中为 0。
2. **铅笔 `ResizeDuration`：在命中音符后整块改时值**。`host.rs:42694` 注释"铅笔工具本来就
   整块改时值"；松手经 `note_drag_resize_ops_for`（`host.rs:42436`）提交
   `Op::SetNoteTiming`，拉长越界同批扩展摆放；活窗口判据
   `tests/aether_real_project_live.rs` [N9]（`:879-950`）实测"抓起音符 → 拖动 →
   `duration_ticks` 增加"。三条拖拽臂共用同一条手势通道
   （`host.rs:43460-43464`：`begin_note_drag || begin_velocity_drag || begin_sweep_drag`）。
3. **选择工具：落在尾端 6 px 热区时改时值，落在主体时移动**。
   `NOTE_TAIL_RESIZE_GRAB_PX = 6.0`（`host.rs:48782`）。
4. **键盘 `Shift+←/→`** → `Action::ResizeSelectionDuration`（`input.rs:1676-1679`；
   `cli.rs:6342-6349`）。`host.rs:38509` 臂：选区非空时改选区音符时值，幅度为一个吸附网格
   （`resize_duration_delta_for` = ±`ROLL_SNAP_GRID_TICKS` = ±240 tick）；选区为空时落到
   选中的剪辑摆放上改时值（`D-UI-17`，`resize_selected_clip_duration`，`host.rs:46817`）；
   选区非空但全部已在最小时值下限时返回 `false`（不吞键），⛔ 不跨界去改片段
   （`host.rs:38536-38538`）。
5. **一次手势只做一次 `commit_ops`**。`commit_note_drag` 内单次提交（数撤销栈步数，⛔ 不数
   `move` 事件数）；键盘臂同形，一次按键 = 一次 `commit_ops` = 一步撤销。
6. **成组改时值可在一个批内含多个 `Op::SetNoteTiming`**。`note_drag_resize_ops_for` 按
   "拖动那颗在选区里且选区多于一颗 ⇒ 整组"的规则，每颗各产一个 op、一次 `commit_ops`
   批提交（`host.rs:42444-42456`）。
7. **逐音符夹紧到最小时值**：`minimum = min_duration_ticks.max(1)`（`host.rs:42473`）。
8. **取消手势丢弃草稿**：`cancel_note_drag`（`host.rs:42927`）清草稿、工程逐字节不变。
9. **模型拒绝与非零位移空批写 `roll-edit-status`**：`report_roll_edit_rejected`
   （`host.rs:54191`）→ `set_roll_edit_status`；`commit_note_drag` 的空批
   （`host.rs:42833-42852`，仅位移非零时）与模型拒绝（`host.rs:42858-42862`）均出声，
   拒绝文案逐字写清原因（"已到最小时值下限"／"音符身份已失效"／"模型拒绝了这一次提交"）。
   零位移（未跨过吸附网格）是良性微手势，仍静默——与移动臂同形。
10. **`#166`（铅笔拒绝可见性）可解析**：`docs/ledger/phase-status.md` 的 R868
    （`:12956`，"#166（铅笔对准展示轨）落地"）；`host.rs:39660` 铅笔拒绝逐字原因注释。
    "不静默丢弃"纪律另见 `ADR-0067:65` 与 `docs/asset-resolution.md:106`。

## 裁决

原 A/B/C 三选一已在代码里**以混合形态落地**：铅笔整块改时值 = 选项 B 的语义；选择工具
尾端 6 px 热区改时值 = 选项 A 的边缘规则。A 原文"铅笔非边缘仍新建"一条**未实现**——
铅笔任意位置拖动都改时值；如仍希望保留该语义，需另立任务。C（维持现状 + 文档收口）
已无适用对象——已无未消费的 `ToolDrag` 变体，选项 C 建议的"未消费分支必须报逐字原因"
亦无适用对象。

`D-UI-12` 随本票**关闭**。`D-UI-13` 已修（`8ca460ba4`，带五条判据；随后两枚 clippy
热修 `6809d13e4`、`a95851e2b`）。无论如何，`D-UI-13` 的修复独立成立（它改的是命中
作用域，与本票的拖拽语义无耦合）。

## 历史现场记录（2026-11-02 初稿时的观察，仅作历史，⛔ 不得读成现行行为）

1. 初稿时文档称铅笔拖拽是死代码：`ToolDrag::ResizeDuration` 无生产消费者，
   `begin_note_drag` 在工具门返回 `false`，拖动被滚动区吃掉，工程零变化、界面零反馈；
   唯一的时值手势是键盘 `Shift+←/→`，空选区 ⇒ 0 提交。以上口径在 2026-12-06 的活尖端
   核对中已全部不成立，见"现行语义"一节。
2. 第二首作品（模拟人类手势面）计划 316 次落笔，按手势分三档：单击默认时长 **136/136 成**、
   单击后走"预设 960 tick"的 **36/36 成**、拖拽改时值那一档 **0/144 成**（占计划落笔的
   **45.6%**）。⚠ 读数口径留痕：口径来源 `/tmp/zimmer_creative/probe_dur.py` **不在仓库内**，
   亦不在本机，读数无法复核；此处只作历史现场记录，不得写成现行行为。当时那句"拒绝原因
   为空"不成立——控制面对 `role=text` 单元格回 `value: null`，正文在 `label` 键里。
3. 当时归因于"拖不出时值"，复核后的准确归因是两件事叠加：`D-UI-13`（命中测试不分作用域
   ⇒ 选区为空 ⇒ 键盘 `Shift+→` 0 提交；已修 `8ca460ba4`）与 `D-UI-12`（鼠标这条路上
   没有任何时值手势；已随混合形态落地而关闭）。
4. `docs/YEBAN_DESKTOP_UI_UX_AND_INTERACTION_REDESIGN.md` 已于 2026-10-06 经负责人裁决
   **降级为 Advisory**（仓库 `AGENTS.md` §1 第 3 条），不能作为绑定实现规范。

## 判据落点（现行）

- [N9] 铅笔拖拽松手增加 `duration_ticks`（`tests/aether_real_project_live.rs:879-950`）；
- 一次拖动 = **一次** `commit_ops`（数撤销栈步数，⛔ 不数 `move` 事件数）；成组时一批内
  多个 `Op::SetNoteTiming`；
- `cancel`（`PointerExited`）⇒ 丢弃草稿、工程逐字节不变（`cancel_note_drag`，
  `host.rs:42927`）；
- 边缘命中区：选择工具落在**非**右边缘 ⇒ 走原有语义（平移）；铅笔任意位置 ⇒ 改时值；
- 未选片时（作用域为空）⇒ 命中的仍是可见择优的那颗（`d_ui_13` 判据 ⑤ 的控制臂口径，
  `tests/d_ui_13_roll_hit_scope.rs:455`）；
- 拖动前后 `duration_ticks` 的**增量**等于按网格换算的值（⛔ 不断言浮点像素相等，
  与 `roll_edit_tools.rs` 里 `DRAG_HOST_DY = −28px ⇒ +2 音高` 同一手法）；
- `move_arm_d_*` 判据守住"一次拖动 = 一步撤销"的形状
  （`tests/roll_edit_tools.rs:1143`）。
