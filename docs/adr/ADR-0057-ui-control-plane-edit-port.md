# ADR-0057 — UI 控制面（`ui_mcp_serve` 装配）的编辑端口：先定会话生命周期，再接线

- **状态**: **已实现**（A 案 2026-11-01 落地；2026-12-07 审计 351 复原端到端判据并订正锚点，见末节）
- **决定者**: Wang（2026-10-31 授权择优决策后裁决选 A）
- **关联**: 审评 2026-10-31 P0-1（UI 控制面提交类控件全部静默无动作，零报错）；
  补丁 0001（`--ui-test-mode` + `YEBAN_ALLOW_UI_INJECT=1`，只分了执行面，**没有**修 P0-1）；
  `ui_mcp_serve::serve_wiring`（测试面传入会话端口，生产面 `undo: None`）；
  `live_surface::build_live_ui_with`（写表面接线门）；
  `live_surface::save_now`；
  `live_surface::open_project_now`（`undo.is_some()` 的拒绝）；
  `undo::UndoPort::try_project`；
  `undo::open_undo_session`（`main.rs` 只转交）；
  `host::wire_transport`（仅 GUI 装配调用）；
  `host::wire_mixer_edit`（写表面回调之一）；`commit_ops → refresh_undo_window`（权威链重投影）
- **日期**: 2026-10-31

## 背景（全部现读，⛔ 不采信报告的措辞）

审评的原话是「控制面提交类控件全灭」。仓库侧的真相分四层：

1. **写表面根本没接线**：`ui_mcp_serve::serve_wiring` 的 `LiveWiringOptions` 置
   `undo: None`（注释自称「本执行面只服务 `ui/*` 控制面」），而
   `live_surface::build_live_ui_with` 把**整个**写表面（`wire_mixer_edit` /
   `wire_device_rack` / `wire_send_strip` / `wire_macro_panel` /
   `wire_bpm_commit` / `wire_track_strip` / `wire_clip_create` /
   `wire_roll_edit` / `wire_clip_drag`）都 gate 在
   `if let Some(undo)` 之后。`None` ⇒ 这些 Slint 回调**从未被挂上** ⇒
   注入的点击落在没有回调的元素上，静默无事。只读回调（视图切换等）
   是接了线的 —— 所以审评「能切 Tab」与「提交类全灭」**同时成立**，
   不是报告自相矛盾。
2. **走带是另一回事**：`host::wire_transport` 只被 GUI 装配调用，
   服务端装配里**一次都没出现**；且服务端 `engine_quanta: 0`、
   `EngineHost::new()` 是空壳 —— 服务端即使接了走带回调也没有引擎可播。
   走带进服务端是**另一个 scope**（要引擎），不由本票带。
3. **补丁 0001 没有修它**：`--ui-test-mode` 只做了两件事——执行面分离
   （`into_control_plane` vs 生产面）与注入许可（env 缺省拒绝）。
   它**没有**给服务端装配一个撤销端口 ⇒ 测试模式下注入的编辑同样落到
   未接线的表面。以为「打了补丁就通了」是误读。
4. **P1-5（`dryRun` 的 `wouldChangeState: true`）不是独立 bug**：
   `dry_run.rs` 把它定义为「原则上会改状态」，指针派发的 `preview_effect`
   如实返回 `effect: null`（「指针事件的影响只有窗口自己知道」）。
   本票的接线落地后，强读法（`service` 里 `dryRun` 的既有判据）自然处处成立；
   在此之前改 `dryRun` 语义会破坏已文档化的契约。⇒ 本票不碰 `dryRun`。

## 为什么不能直接「加一个 UndoPort-lite」（⛔ 本票的否决项）

只把 `undo` 从 `None` 改成 `Some(port)`，会同时踩中三处连贯性：

1. **会话从哪来**：GUI 的会话由 `undo::open_undo_session`
   （含 `history.dag` 恢复）建。服务端手里已经有 `cli::load_project` 的
   `loaded` —— 正确做法是**同一条**
   `open_undo_session` 给服务端建会话，而不是现造一个轻量端口
   （轻量端口没有历史恢复，撤销/重做语义与 GUI 不一致）。
2. **保存会静默丢编辑（比现在更坏）**：`save_now`
   在无权威时存 `save_project_file(&self.project)`—— 而 `self.project`
   是 `LiveAdminSurface` 的 Rust 侧缓存，只由 `apply_project` 换；
   `wire_*` 的提交只走 `commit_ops → refresh_undo_window`，
   **只重投影窗口，不换 `self.project`**。⇒ 光加端口不改保存：
   注入的编辑在窗口上看得见，`ui/force_save` 一按就**按旧工程写盘**，
   编辑静默丢失 —— 比现在「什么都不发生」更坏。修法落点必须定：
   有端口时 `save_now` **优先 `UndoPort::try_project()`**，
   而不是事后在 `self.project` 上打补丁。
3. **`open_project_now` 会撒谎**：它今天 `undo.is_some()` 就拒绝，拒绝文案
   明写「请用**没有**撤销端口的装配（产品形态 `--enable-ui-mcp-http`
   就是这一种）」。给服务端加了端口却不改这条，测试装配就**换不了工程**，
   且文案变成假话。修法落点必须定：测试装配接受「不换工程」
   （启动时 `--open` 定死一个工程，文档写明），还是给测试装配一条
   「新会话」的换工程实现（`open_undo_session` 那一条，不是半吊子）。

好消息（接线后不需要 GUI 心跳）：`wire_mixer_edit` 的提交路径在内部
已经重投影（`commit_ops → refresh_undo_window`），视图刷新不依赖
GUI 进程的心跳；服务端自己的窗口就能看见提交结果。

## 决定（Proposed，请人类三选一或组合）

- **A（推荐）**：测试模式（`--ui-test-mode` + `YEBAN_ALLOW_UI_INJECT=1`）
  才建会话 —— 服务端用 `open_undo_session` 建与 GUI 同款会话；
  `save_now` 有端口时优先 `port.try_project()`；`open_project_now`
  在测试装配的行为与文案一并改（接受不换工程并写明，或实现新会话换工程）。
  生产面（`--enable-ui-mcp-http` 缺省）**保持只读**，且在方法规约里
  写明「无会话装配的提交类控件是惰性的」，不再让「静默无事」看起来像 bug。
- **B**：生产面也建会话（注入的编辑在生产面同样生效）。⛔ 本票不推荐：
  生产面无 env 门，等于把写入口默认暴露给任何持 Bearer 令牌者，
  安全模型要另议。
- **C**：维持现状（服务端永远只读），把「提交类控件在服务端装配上
  不可用」写进方法规约与审评回复，P0-1 以「设计如此」关闭。
  代价：UI 模式的端到端测试永远只能测视图切换，测不了编辑。

## 裁决（2026-10-31，Wang 授权择优决策后选 A）

选 A 的理由：B 把写入口默认暴露给持令牌者，安全模型要另议，不宜
在审评跟进支里顺手定；C 等于放弃 UI 模式的编辑测试面，P0-1 的实测
价值（注入编辑真的进工程）就永远立不住。A 的成本是测试面专属的
会话生命周期（三处连贯性），且与补丁 0001 的 env 门同向（测试才放行）。

**实现是下一阶段，不由本票带**：A 的三处连贯性（建会话、保存优先
`try_project()`、`open_project_now` 行为与文案）值得单独一支 + 单独 CI，
不塞进正在跑 CI 的修复支。补丁支与修复支合入后，再开新支实现 A；
实现时须带一条端到端判据：注入的编辑经 `ui/force_save` 落盘后重读一致
（今天论证过的「静默丢编辑」陷阱必须由判据钉死，不能只靠 code review）。

## 实现（2026-11-01，支 `line/adr-0057-a-test-session`，Wang 2026-11-01 ~06:12「那就A」后开工）

- **测试面建会话**（`crates/yeban-app/src/ui_mcp_serve.rs`）：两道门
  （`--ui-test-mode` + `YEBAN_ALLOW_UI_INJECT=1`）都过才建会话，缺一 ⇒
  `None` 走老路，后面那道 env 检查照旧报错（错误 precedence 不变）；
  生产面永远 `None`（只读）。会话构造与 GUI 共用同一条：
  `open_undo_session` 从 `main.rs` 的私有函数移进 `yeban_app::undo`
  （实现与报文逐字未变，`main.rs` 只转交），不再各自造会话。
- **保存优先 `try_project()`**（`live_surface.rs` 的 `save_now` 本地路径）：
  有端口时写端口的工程，不是界面缓存；端口无活跃工程时回落到缓存。
  回执新增 `writtenFromUndoPort`（可断言的证据）。
- **`open_project_now` 取「接受不换工程并写明」**（不实现新会话换工程）：
  换端口不只是换 `self.undo` —— 写表面回调在装配时就捕获了旧端口的 `Rc`，
  只换字段不重接线等于换一半；因此测试装配继续拒绝换工程，但文案改成
  真话（旧文案「请用没有撤销端口的装配」在测试面已是假话，改指
  `yeban_app::undo::open_undo_session`），并写明测试装配在
  启动时 `--open` 定死工程。真调用与 `dryRun` 预览两处文案保持同句（D48）。
- **端到端判据**（`crates/yeban-app/tests/ui_adr0057a_test_session.rs`，单 `#[test]`）：
  注入 BPM 编辑 ⇒ `ui/force_save` ⇒ `open_project_file` 重读，`bpm = 140.0`
  且回执 `writtenFromUndoPort = true`。修前必红（落盘读回 128：编辑被静默丢掉）。

## 本票不做的事（⛔ 不是遗漏）

- **不碰走带**：服务端走带需要引擎，是另一个 scope；走带按钮在服务端
  装配上继续不可用，与本票无关。
- **不碰 `dryRun` 语义**：见背景 §4。
- **不改补丁 0001 的行为**：`--ui-test-mode` 的平面分离与 env 门保持原样；
  本票只决定「测试面里有没有会话」。

## 审计 351 订正（2026-12-07）

审计 351 在活尖端复核出两项 FAIL：端到端判据被 `a8533bd05` 迁移成四条源码
字符串 `contains`，文件头却仍承诺端到端；ADR 头部行号锚点全部漂移、状态仍写
「待 CI 判决」。本次订正如下。

- **判据复原**：`ui_adr0057a_test_session.rs` 恢复 `a8533bd05^` 的真实测试体：
  `UndoPort::new(UndoSession::open(...))` → `build_live_ui_with`
  （`undo: Some(端口)` + `save_path`）→ `invoke_bpm_commit("140")` →
  `ui/force_save` → `open_project_file` 重读。三条读数：端口
  `commit_count + 1` 且 `bpm = 140.0`、回执 `writtenFromUndoPort = true`、
  读回 `bpm = 140.0`。因夹具 `filled_project()` 现引用一条音频片段，测试在
  建端口后补 `filled_project_assets()` 资产池（与真实打开容器同一状态，
  不是跳过保存门）。
- **红对照（实测，非推断）**：把 `save_now` 的端口来源临时改成
  `None::<YebanProjectV1>`（等价修前的「按界面缓存写盘」），判据在
  `writtenFromUndoPort` 处红（`left: Bool(false) / right: true`）；再临时略过
  该断言以读到旧症状，判据在重读处红，实测读回 `128`。两段日志在交付
  `logs/red-control.log`、`logs/red-control-readback.log`；还原源码后判据绿。
- **符号锚点**：头部与正文的 `.rs:<行号>` 引用改为符号：
  `ui_mcp_serve::serve_wiring`、`live_surface::build_live_ui_with`、
  `live_surface::save_now`、`live_surface::open_project_now`、
  `undo::UndoPort::try_project`、`undo::open_undo_session`、
  `host::wire_transport`、`host::wire_mixer_edit`；状态改为「已实现」。
  平台约束未变：`slint::platform::set_platform` 线程局部且每线程只装配一次，
  因此本文件仍只有一个 `#[test]`。
