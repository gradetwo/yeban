//! 撤销的**界面侧**入口 —— ADR-0001 **D45** 的"人按 `Cmd+Z` 真的能撤销"这一半。
//!
//! ## 三条边界（本模块的设计就是这三条）
//!
//! 1. **同一份实现**：本模块用 `#[path]` 引入 `crates/yeban-mcp/src/undo_session.rs`
//!    —— 与 MCP 侧**字面上同一份源码**（`yeban-mcp` 的 `lib.rs` 也 `pub mod undo_session;`）。
//!    判据 `undo_session::tests::no_second_undo_implementation_exists_in_the_workspace`
//!    扫描两个 crate 的生产源码，任何自写的反向应用循环都变红。
//! 2. **零 Slint 依赖**：本模块只依赖 `std` + `yeban-model`（+ 共享实现）。
//!    理由不是洁癖：`yeban-app` 一旦编译就要拖 Slint/femtovg/winit 的重依赖，
//!    而"哪个动作改了工程、改了几步、前后指纹是多少"是**最值得在本机真跑**的东西。
//!    薄薄一层 Slint 接线因此全部留在 [`crate::host`] 的 `wire_undo` / `apply_undo`。
//! 3. **每个界面动作都进日志**：所有撤销类 UI 事件都只能走 [`UndoPort::perform`]，
//!    它把"动作 + 后果 + 游标前后 + 工程指纹前后"记成 [`UiActionRecord`]。
//!    判据因此可以断言"**点了它 ⇒ 工程真的回退了一版**"，而不是
//!    "控件树里有这个元素"（三方表的错位 5 明确警告过那种假证据）。
//!
//! ## 谁是权威：两个后端（`ROAD-M4-008` 选项 (a) 第二片）
//!
//! [`UndoPort`] 内部是一个 [`UndoBackend`]：
//!
//! - **挂载了进程内控制面** ⇒ [`UndoPort::from_authority`]：端口只握
//!   `ProjectAuthorityHandle`，读（投影 / 显示态 / 图谱 / 指纹）与写（撤销 / 重做 / 提交）
//!   全部落到控制面正在服务的**那一个** `Domain`（唯一可变权威）。这是**生产 GUI 的常态**
//!   （`src/main.rs` 的 `run_gui` 先挂控制面再建端口）。
//! - **没有控制面**（默认构建 / 运行期开关关着 / `.yeban.lock` 被别的形态持有）⇒
//!   [`UndoPort::new`]：端口持有自己的一份 `UndoSession`。那时进程里**不存在**第二个写者，
//!   因此它仍是唯一权威。
//!
//! 两个后端的**模型语义完全一致**（同一份 `undo_session.rs`）；差别只在"权威住在哪"。
//! 注意 `#[path]` 引入的是**另一个 crate 里的另一个类型**：`yeban_app::undo::UndoSession`
//! 与 `yeban_mcp::undo_session::UndoSession` 在类型系统里无法互换，所以权威后端不能
//! "共享同一个实例"，只能**委派**（这也是 [`HostAction`] 存在的原因）。
//!
//! ## 显示态来自模型读数
//!
//! 能不能撤销、还能撤几步、已撤几步、提交多少条 —— 全部由
//! [`undo_session::UndoDisplay`] 从 `CommitGraph` + `UndoCursor` 读出，
//! 界面**不自己算**（`views` 只是把读数写进 Slint 属性，见 `host::apply_undo`）。
//!
//! ## 会话运行态 [MODEL-ISO-001]
//!
//! [`UndoPort`] 里的"时光机弹窗是否打开"是**界面运行态**；游标是**会话运行态**。
//! 两者都不进 `.yeban`：判据
//! `crates/yeban-mcp/tests/undo_wiring.rs::the_cursor_never_reaches_the_project_container`
//! 用容器字节级证据钉住这一点。

#![allow(clippy::module_inception)]

#[path = "../../yeban-mcp/src/undo_session.rs"]
pub mod undo_session;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use yeban_model::{AssetHash, CommitGraph, EntityId, Op, OpOrigin, YebanProjectV1};

// `ROAD-M4-008` 选项 (a) 第二片：挂载了控制面时，GUI 的写入口落到**那一个** `Domain` 上。
// 这两个类型只存在于非默认 feature `in-process-mcp` 下（默认构建里没有 `yeban-mcp`）。
#[cfg(feature = "in-process-mcp")]
use yeban_mcp::domain::error::Fault;
#[cfg(feature = "in-process-mcp")]
use yeban_mcp::domain::{HostAction, HostOutcome};

#[cfg(feature = "in-process-mcp")]
use crate::mcp_mount::ProjectAuthorityHandle;

pub use undo_session::{
    CommitRequest, UndoDisplay, UndoRefusal, UndoSession, UndoState, project_fingerprint,
};

/// 打开一个撤销会话（GUI 装配与服务端测试装配共用这一条，`ADR-0057` A）。
///
/// 与 `main.rs` 的旧私有函数同一份实现、同一报文：`history.dag` 恢复口径、
/// 空图谱 ⇒ 新会话、非法图谱 ⇒ 如实报错不降级。两处装配调这里，不再各自造
/// 会话（轻量端口没有历史恢复，撤销语义与 GUI 不一致）。
///
/// 配方**只有一份**，住在 [`session_from_archive`]（取已搬出的共享工程句柄与
/// `history.dag`、返回逐字原因）；本函数只是把它与 `CliError` 的包装口接起来。`D-UI-1` 曾各自写过一份，
/// rebase 到 `ADR-0057` A 时按"后落地的一方适配已落地的一方"合并成一条。
///
/// # Errors
///
/// 根提交被模型拒绝（容器版本门 / 结构校验不通过），或 `history.dag` 不是合法的
/// `CommitGraph`（`ARCH-OPS-002`）。
pub fn open_undo_session(
    source: &str,
    loaded: &mut cli::Loaded,
    now_ms: u64,
) -> Result<UndoSession, cli::CliError> {
    // ⭐ T-ISS-MWW4H8J6：工程从 `loaded` 里**搬**进来（`std::mem::take`），⛔ 不再
    // `archive.project.clone()`。搬走之后 `loaded.archive.project` 是默认的空工程 ——
    // ⚠ 调用方在**这之后**不许再读它：要读工程就从返回的会话
    // （`session.project_shared()`）借。编译器拦不住这条（默认值本身合法），
    // 所以它是**纪律**：`grep "loaded.archive.project"` 在这条调用之后必须为零。
    let project = Rc::new(RefCell::new(std::mem::take(&mut loaded.archive.project)));
    session_from_archive(source, project, &loaded.archive.history_dag, now_ms)
        .map_err(|detail| cli::CliError::Ui { detail })
}

use crate::cli;
use crate::input::{Action, InputContext, LogicalKey, Modifiers, PhysicalKey, Resolution};

/// 界面上的撤销类动作（**全部**撤销入口都归到这里）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAction {
    /// `[D56]` 人工导出诊断包（把调试信息与相关文件打包, 供复现排查）。
    /// `include_project` = 用户显式选择把工程文档 JSON 放进 `project/`；默认 `false`。
    ExportDiagnostics {
        /// 用户显式选择是否把工程文档 JSON 放进 `project/`（默认 `false`）。
        include_project: bool,
    },
    /// `[UI-NOTE-003]` 切到某个卷帘工具（**视图状态**；由键盘路径派发，界面侧应用）。
    /// `N2` 裁决 (1) 之后：GUI 的逻辑键路径（`host::wire_keys`）经这里下发，
    /// 宿主随即把 `active-tool` 写到界面上（本端口碰不到 Slint）。
    SelectTool(crate::input::Tool),
    /// `Cmd+Z` / 时光机里的"撤销一步"按钮。
    Undo,
    /// `Cmd+Shift+Z`。
    Redo,
    /// 多步撤销（时光机点击某个节点：回到那个版本）。
    ///
    /// `UndoMany(0)` 是**空操作**（`ActionOutcome::DisplayOnly`）：工程与撤销游标
    /// 一位不动，模型侧 `plan_undo` 的 `clamp(1, MAX_STEPS)` 不会被执行到。
    /// 调用方仍可直接跳过"已经在目标版本上"的情形以省一次端口调用。
    UndoMany(usize),
    /// 多步重做（时光机点击**比当前撤销位置更新**的节点时走到这里）。
    RedoMany(usize),
    /// 打开 / 关闭 / 切换时光机弹窗（只改界面运行态，不动工程）。
    OpenUndoTree,
    /// 关闭时光机弹窗。
    CloseUndoTree,
    /// 切换时光机弹窗。
    ToggleUndoTree,
}

impl UiAction {
    /// 动作名（进动作日志；判据据它断言"点了哪一个"）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::UndoMany(_) => "undo-many",
            Self::RedoMany(_) => "redo-many",
            Self::OpenUndoTree => "open-undo-tree",
            Self::CloseUndoTree => "close-undo-tree",
            Self::ToggleUndoTree => "toggle-undo-tree",
            Self::ExportDiagnostics { .. } => "export-diagnostics",
            Self::SelectTool(_) => "select-tool",
        }
    }
}

/// 键盘策略表 → 界面动作的**唯一**映射。
///
/// `[UI-A11Y-001]` §7.1 的物理扫描码解析住在 [`crate::input`]（纯 Rust、22 条判据），
/// 这里只把解析结果接到撤销入口上。`main.rs` 的按键分发与它**共用**这一个函数，
/// 因此"`Cmd+Z` 解析对了但没人接"这类错位不可能再出现。
#[must_use]
pub const fn dispatch_key(action: Action) -> Option<UiAction> {
    match action {
        Action::Undo => Some(UiAction::Undo),
        Action::Redo => Some(UiAction::Redo),
        Action::OpenTimeMachine => Some(UiAction::OpenUndoTree),
        // `[UI-NOTE-003]` 工具选择走**同一**唯一下发点；它不改工程, 由宿主的界面侧应用。
        Action::SelectTool(tool) => Some(UiAction::SelectTool(tool)),
        _ => None,
    }
}

/// 键盘事件（**物理码入口**）→ 会话动作：**整条链的唯一落点**。
///
/// `context` 就是 `crate::input` 的策略表（物理扫描码绑定 + IME 合成态拦截 +
/// 焦点规则 `[UI-A11Y-001/002]`），因此本函数**不复制**任何键盘策略：
/// 它只把策略表判定出的 [`Action`] 交给 [`dispatch_key`]，再落到 [`UndoPort::perform`]。
///
/// 返回 `None` = 这个键与撤销无关（调用方应当放行给别的处理器）。
/// 注意"文本输入框聚焦 + `Cmd+Z`"按规范是 `PassThrough`（给文本框做文本撤销），
/// 因此那时这里同样返回 `None` —— 那是策略表说的，不是本函数猜的。
pub fn perform_key(
    port: &UndoPort,
    context: &InputContext,
    key: PhysicalKey,
    modifiers: Modifiers,
) -> Option<ActionOutcome> {
    perform_logical_key(port, context, key.logical(), modifiers)
}

/// 同 [`perform_key`]，但收的是 **GUI 路径的逻辑键**（`N2` 裁决 (1)）。
///
/// 两条入口共用同一张策略表（`InputContext::resolve` 就是
/// `resolve_logical(key.logical(), ..)`），因此这里再写一遍 `match` 只会制造第二个真相源。
/// 存在的理由：Slint 的 `KeyEvent` 没有物理码，GUI **只能**给出逻辑键 ——
/// 而"人按 `Cmd+Z` 真的能撤销"（ADR-0001 **D45**）必须落在**同一个** `UndoPort` 上。
pub fn perform_logical_key(
    port: &UndoPort,
    context: &InputContext,
    key: LogicalKey,
    modifiers: Modifiers,
) -> Option<ActionOutcome> {
    match context.resolve_logical(key, modifiers) {
        Resolution::Action(action) => dispatch_key(action).map(|ui_action| port.perform(ui_action)),
        Resolution::PassThrough | Resolution::ConsumedByIme => None,
    }
}

/// 一次动作的后果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionOutcome {
    /// 工程**真的**改动了若干步。
    Changed {
        /// 实际步数。
        steps: usize,
        /// 执行后已撤销的总步数。
        undone_total: usize,
        /// 被处理的 op 变体名。
        op_kinds: Vec<String>,
    },
    /// 被拒绝（工程与游标一位不动）。
    Refused {
        /// 人话原因（来自 [`UndoRefusal`]）。
        detail: String,
    },
    /// 只改了界面运行态（工程与游标都没动）。
    DisplayOnly,
}

/// 最近一次 UI 诊断包导出的**可见回执**（宿主用它上屏，测试用它断言路径与选择一致）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticsExport {
    /// `true` = zip 真的落盘。
    pub ok: bool,
    /// 成功时的完整路径（失败时 `None`）。
    pub path: Option<std::path::PathBuf>,
    /// 人话回执：成功含完整路径、字节数与“含/不含工程”，失败含原因。
    pub detail: String,
    /// 用户显式选择是否带工程。
    pub include_project: bool,
    /// 包内是否**真的**出现了 `project/` 条目（由导出结果读回，不信口开河）。
    pub project_included: bool,
}

/// 诊断包导出完成时把终态回执送回 UI 的接收器（LAT-U16）。
///
/// 由宿主在 `wire_undo` 里安装一次；工作线程完成导出后调它，宿主再经
/// `upgrade_in_event_loop` 把回执写进活窗口。没有宿主时（无头判据直接调端口）
/// 回执只进 [`UndoPort::last_diagnostics_export`] 的槽，判据读槽断言。
///
/// 为什么是 `Arc<dyn Fn>` 而不是直接存 `Weak<MainWindow>`：端口住在 `undo.rs`，
/// 宿主的窗口句柄只在接线点才有；回调的形状与 `reproject.rs` 的
/// `ProjectRevisionSink` 同款（`Arc<dyn Fn… + Send + Sync>`）。包一层结构体是为
/// 了 `Debug`（`dyn Fn` 本身没有 `Debug`，而 [`UndoPort`] 派生 `Debug`）。
#[derive(Clone)]
pub struct DiagnosticsExportSink(Arc<dyn Fn(DiagnosticsExport) + Send + Sync>);

impl DiagnosticsExportSink {
    /// 用一个回调构造接收器（宿主接线用）。
    #[must_use]
    pub fn new(sink: Arc<dyn Fn(DiagnosticsExport) + Send + Sync>) -> Self {
        Self(sink)
    }

    /// 把一条终态回执交给宿主。
    fn call(&self, export: DiagnosticsExport) {
        (self.0)(export);
    }
}

impl std::fmt::Debug for DiagnosticsExportSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DiagnosticsExportSink")
            .finish_non_exhaustive()
    }
}

impl ActionOutcome {
    /// `true` = 工程真的被改动了（判据的"真的回退了一版"就是这一条）。
    #[must_use]
    pub const fn changed(&self) -> bool {
        matches!(self, Self::Changed { .. })
    }
}

/// 一次界面动作的**记录**（动作日志的一行）。
///
/// 这是"接线"的可机械验证证据：判据不需要看控件树，只需要看这一行里
/// 提交身份与修订号前后是否真的变了、游标是否真的前移了。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiActionRecord {
    /// 动作名（[`UiAction::name`]）。
    pub action: &'static str,
    /// 后果。
    pub outcome: ActionOutcome,
    /// 动作前的提交身份（活跃分支头；T-FIX-2014084：指纹改提交 id + 修订号判定，
    /// perform 不再每动作算两次整工程指纹）。
    pub head_before: Option<EntityId>,
    /// 动作后的提交身份。
    pub head_after: Option<EntityId>,
    /// 动作前已撤销步数。
    pub undone_before: usize,
    /// 动作后已撤销步数。
    pub undone_after: usize,
    /// 动作后还能撤销几步（模型读数）。
    pub undoable_after: usize,
    /// 动作前提交数。
    pub commits_before: usize,
    /// 动作后提交数。
    pub commits_after: usize,
    /// 动作后时光机弹窗是否打开。
    pub undo_tree_open: bool,
}

impl UiActionRecord {
    /// `true` = 这一次动作**真的**改了工程（逐字节可验证）。
    #[must_use]
    pub fn changed_project(&self) -> bool {
        self.outcome.changed()
            && (self.head_before, self.commits_before, self.undone_before)
                != (self.head_after, self.commits_after, self.undone_after)
    }
}

/// 从**已读出的归档**开一份撤销会话（`src/main.rs` 的 `run_gui` 与 `src/ui_mcp_serve.rs`
/// 的装配**共用这一份配方**）。
///
/// 它此前只住在 `main.rs` 里，于是"以别的路径装配界面"的调用方拿不到端口 —— 而端口的
/// 缺席会让 [`crate::live_surface`] 整段跳过写入面接线（九个 `host::wire_*`）。这条函数
/// 就是为了让那条装配**不需要第二次发明配方**而存在。
///
/// 从归档恢复一个撤销会话：`project` 是调用方已经搬进共享句柄的那一份工程
/// （⛔ 不再 `archive.project.clone()`，T-ISS-MWW4H8J6），`history_dag` 是
/// 归档里的提交图谱字节。判定口径与 `yeban-mcp` 一致
/// （[`yeban_model::decode_history_dag`]）：空条目 ⇒ 新会话
/// （一条根提交）；合法图谱 ⇒ `open_with_graph`（它自己再拒"没有 `main` 分支"的半个历史）；
/// 非法 JSON / 不自洽的图谱 ⇒ **如实报错**，⛔ 不降级成空历史（降级等于把用户的历史
/// 悄悄丢掉 —— 与 `store.rs` 的拒绝口径一致）。
///
/// # Errors
///
/// 根提交被模型拒绝（容器版本门 / 结构校验不通过），或 `history.dag` 不是合法的
/// `CommitGraph`（`ARCH-OPS-002`）。返回的是**逐字**原因，由调用方决定包装成哪种错误。
pub fn session_from_archive(
    source: &str,
    project: Rc<RefCell<YebanProjectV1>>,
    history_dag: &[u8],
    now_ms: u64,
) -> Result<UndoSession, String> {
    let graph = yeban_model::decode_history_dag(history_dag).map_err(|error| {
        format!("`{source}` 的 `history.dag` 无法恢复（{error}）—— 拒绝猜一个空历史")
    })?;
    match graph {
        Some(graph) => {
            UndoSession::open_with_graph_from_shared(source, "yeban-app", project, graph, now_ms)
        }
        None => UndoSession::open_from_shared(source, "yeban-app", project, now_ms),
    }
    .map_err(|error| format!("撤销会话无法初始化: {error}"))
}

/// 撤销端口的**后端** —— 决定"这一份工程 / 图谱 / 游标的权威是谁"。
///
/// | 变体 | 什么时候 | 权威是谁 |
/// | :--- | :--- | :--- |
/// | [`Self::Local`] | 没挂载控制面（默认构建，或 `--features in-process-mcp` 但运行期开关关着 / 拿不到 `.yeban.lock`） | 本端口持有的那一个 `UndoSession` |
/// | [`Self::Authority`] | 挂载了进程内控制面（`src/main.rs` 的 `mount_in_process_mcp` 成功） | 控制面正在服务的那一个 `Domain`（`ROAD-M4-008` 选项 (a)） |
///
/// 为什么是枚举而不是 trait 对象：两个后端的操作集合完全一样，枚举让"此刻谁是权威"
/// 在装配点一眼可见，也不会为 `dyn` 引入额外的对象安全约束。
///
/// 注意 [`Self::Local`] 里的 `Box`：`UndoSession` 比句柄大得多，
/// 不装箱会撞上 `clippy::large_enum_variant`（`-D warnings` 下是硬错误）。
#[derive(Debug)]
enum UndoBackend {
    /// GUI 自己打开的会话（**没有**控制面时的唯一一份）。
    Local(Box<UndoSession>),
    /// 控制面正在服务的那一个 `Domain`（挂载了控制面时的**唯一可变权威**）。
    #[cfg(feature = "in-process-mcp")]
    Authority(ProjectAuthorityHandle),
}

/// 界面动作日志的固定容量。
///
/// 动作日志是**诊断遥测**，不是撤销历史：撤销历史由 `UndoSession` 的图谱承载。
/// 这里只保留最近 [`ACTION_LOG_CAPACITY`] 条，超出后从队首丢弃最旧的记录，
/// 使长会话（反复开关时光机、切工具等 DisplayOnly 动作）不会无限吃内存。
pub const ACTION_LOG_CAPACITY: usize = 512;

/// 界面 → 会话的**唯一**入口。
///
/// 为什么用 `RefCell` / `Cell` 而不是 `&mut self`：Slint 的回调是 `Fn`
/// （`on_toggle_undo_tree(move || …)`），闭包里只能拿到 `Rc<UndoPort>`。
/// 内部可变性让"回调里调 `perform`"这一件事在类型上成立，而不必把整个端口
/// 变成 `Rc<RefCell<UndoPort>>`（那会让每次调用都可能撞上借用冲突）。
#[derive(Debug)]
pub struct UndoPort {
    session: RefCell<UndoBackend>,
    /// 最近 [`ACTION_LOG_CAPACITY`] 条界面动作（`VecDeque` 充当环形缓冲）。
    actions: RefCell<VecDeque<UiActionRecord>>,
    open: Cell<bool>,
    /// **最近一次提交的来源标记**（`OpOrigin`）。
    ///
    /// 为什么需要它：`OpOrigin` 是编辑的**一等公民元数据**（例如 `OpOrigin::MidiInput` 表示
    /// "这段编辑来自 MIDI 文件导入"），但 `Commit`（模型层）**不持久化**它 —— 提交请求带过去后
    /// 就没有读数了。导入这类"非界面来源"的判据必须能**读回**这个标记 ⇒ 端口把它记在最近一次提交上。
    last_origin: RefCell<Option<OpOrigin>>,
    /// ⭐ **会话的 CAS 资产池**（容器里 `assets/{sha256}` 的字节；任务单 `#132`）。
    ///
    /// ## 为什么资产池住在端口上
    ///
    /// 资产字节**不是** `Op` 的载荷（`yeban-model` 的 `Op` 全集没有资产变体 ——
    /// 见 `crate::import_audio` 模块文档第 3 条），而 `.yeban` 容器的第三层偏偏就是它。
    /// 端口是**活会话的唯一持有者**（工程 / 图谱 / 游标都在它手里），因此"这一段录音的
    /// 字节现在归谁"必须由同一个人回答：否则保存时只能写 `assets: Vec::new()`
    /// ⇒ ⭐ 容器**结构性**丢掉全部资产字节（`#132` 之前 GUI 正是这个形态）。
    ///
    /// ## 不变式（与 [`yeban_model::container::ProjectArchive::assets`] 逐字相同）
    ///
    /// 按哈希升序；同键**不重复**（内容寻址 ⇒ 同键必同值）。两个写入口
    /// （[`UndoPort::replace_assets`] / [`UndoPort::insert_asset`]）都守住它。
    ///
    /// ## 边界（如实登记）
    ///
    /// 控制面权威形态（非默认 feature `in-process-mcp`）下，**落盘字节由权威自己产出**
    /// （`ProjectAuthorityHandle::save_to`，见 `crate::save_action` 的情形表）——
    /// 那份字节里有没有资产池，不属于本端口能决定的事。本池只服务**本地活会话**的保存
    /// （`crate::host::wire_save` 的 `live_port` 那条腿）。
    assets: RefCell<Vec<(AssetHash, Vec<u8>)>>,
    /// ⭐ 工程包内嵌用户预制（T-FIX-806）：打开工程时随归档一起换入，供运行期
    /// 面板解析 / 保存回写使用；`Vec<(条目名, 原始字节)>` 保留容器原样
    /// （`presets/user/<id>.json`），⛔ 不在这里重新序列化。
    ///
    /// 空 `Vec` 是**一等状态**（新工程 / 内置样本没有内嵌副本）—— 打开时
    /// **替换**整表，⛔ 不合并到上一个工程的预制，避免跨工程串包。
    embedded_presets: RefCell<Vec<(String, Vec<u8>)>>,
    /// ⭐ 工程容器里的未合并提案段（`proposals.json` 原始字节，T-FIX-2004527）：
    /// 打开工程时随归档换入，供无控制面本地保存与另存原样写回，避免 GUI 打开再保存
    /// 把未合并提案段静默抹掉。打开新工程时**替换**（`None` = 新工程没有提案段）。
    proposals: RefCell<Option<Vec<u8>>>,
    /// 最近一次诊断包导出的可见回执（LAT-U16：工作线程完成时写，UI 线程与判据读）。
    ///
    /// `Arc<Mutex<…>>` 而不是 `RefCell`：导出工作线程要往里写回执，`RefCell`
    /// 不是 `Sync`。读口仍是 [`Self::last_diagnostics_export`]，签名一位不动。
    last_diagnostics_export: Arc<Mutex<Option<DiagnosticsExport>>>,
    /// 诊断包导出完成时把终态回执送回 UI 的接收器（LAT-U16；宿主在 `wire_undo`
    /// 里装一次；`None` = 没有宿主，回执只进上面的槽）。
    diagnostics_export_sink: Mutex<Option<DiagnosticsExportSink>>,
    /// 最近一次诊断包导出工作线程的句柄（LAT-U16；判据用
    /// [`Self::wait_for_pending_diagnostics_export`] 做确定性等待，与
    /// `host::wait_for_pending_export` 同一手法）。
    diagnostics_export_worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// ⭐ 判据注入开关（T-FIX-303）：非零 ⇒ 下一次 `commit_ops*` 无条件返回
    /// [`UndoRefusal::Model`]。
    ///
    /// 只由 `test-support` feature 编译（`yeban-app` 的自引用 dev-dependency 打开），
    /// ⛔ 不进任何生产构建：`UndoPort` 是具体类型而不是 trait，测试无法替换实现，
    /// 而"模型拒绝 ⇒ 可见回执"这条出口必须被**真的走一遍**。
    #[cfg(feature = "test-support")]
    refuse_next_commit: Cell<bool>,
}

impl UndoPort {
    /// 从一个已打开的会话构造端口（**没有**控制面时的形态）。
    #[must_use]
    pub fn new(session: UndoSession) -> Self {
        Self {
            session: RefCell::new(UndoBackend::Local(Box::new(session))),
            actions: RefCell::new(VecDeque::with_capacity(ACTION_LOG_CAPACITY)),
            open: Cell::new(false),
            last_origin: RefCell::new(None),
            assets: RefCell::new(Vec::new()),
            embedded_presets: RefCell::new(Vec::new()),
            proposals: RefCell::new(None),
            last_diagnostics_export: Arc::new(Mutex::new(None)),
            diagnostics_export_sink: Mutex::new(None),
            diagnostics_export_worker: Mutex::new(None),
            #[cfg(feature = "test-support")]
            refuse_next_commit: Cell::new(false),
        }
    }

    /// 以**控制面正在服务的那一个 `Domain`** 为唯一可变权威构造端口
    /// （`ROAD-M4-008` 选项 (a) 第二片）。
    ///
    /// 这样构造出来的端口**不持有任何工程 / 图谱 / 游标副本**：`display` / `project` /
    /// `graph` / `fingerprint` 与三个写入口（`Undo` / `Redo` / `commit_ops`）全部委派给
    /// 同一个句柄，因此"人在界面上按 `Cmd+Z`"与"AI 发 `yeban_undo`"改的是**同一串字节**。
    /// 这也正是"GUI 不再持有唯一可变副本"的可机械验证形态：把句柄拿走，端口什么都读不到。
    #[cfg(feature = "in-process-mcp")]
    #[must_use]
    pub fn from_authority(authority: ProjectAuthorityHandle) -> Self {
        Self {
            session: RefCell::new(UndoBackend::Authority(authority)),
            actions: RefCell::new(VecDeque::with_capacity(ACTION_LOG_CAPACITY)),
            open: Cell::new(false),
            last_origin: RefCell::new(None),
            assets: RefCell::new(Vec::new()),
            embedded_presets: RefCell::new(Vec::new()),
            proposals: RefCell::new(None),
            last_diagnostics_export: Arc::new(Mutex::new(None)),
            diagnostics_export_sink: Mutex::new(None),
            diagnostics_export_worker: Mutex::new(None),
            #[cfg(feature = "test-support")]
            refuse_next_commit: Cell::new(false),
        }
    }

    /// ⭐ **判据注入**（T-FIX-303）：让**下一次** `commit_ops` / `commit_ops_with_origin`
    /// 无条件返回 [`UndoRefusal::Model`]（工程一位不改）。
    ///
    /// 只服务 `tests/rejection_feedback.rs`：它要证"模型拒绝 ⇒ 提示条 ＋ 模块回执"这条
    /// 出口，而 `UndoPort` 是具体类型 ⇒ 只能用这个开关做替身。⛔ 生产构建没有它
    /// （`test-support` feature 只由本 crate 的 dev-dependency 打开）。
    #[cfg(feature = "test-support")]
    pub fn refuse_next_commit_for_test(&self) {
        self.refuse_next_commit.set(true);
    }

    /// 用一份归档资产池**替换**会话的池（打开工程 = 新会话 ⇒ 换一池）。
    ///
    /// 方向是**替换**而不是合并：打开 B 之后保存，容器里不该出现 A 的资产 ——
    /// 那是"跨工程的字节泄漏"，且会让 `assets/{sha256}` 与工程文档的引用面对不上。
    ///
    /// 输入可以无序、可以带重复键；本方法按 [`AssetHash`] 升序排列并保留同键的**第一份**
    /// （内容寻址 ⇒ 同键必同值，保留哪一份字节都相同）。
    pub fn replace_assets(&self, assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>) {
        let mut pool: Vec<(AssetHash, Vec<u8>)> = assets.into_iter().collect();
        pool.sort_by(|left, right| left.0.cmp(&right.0));
        pool.dedup_by(|left, right| left.0 == right.0);
        *self.assets.borrow_mut() = pool;
    }

    /// 内容寻址登记一份资产字节：同哈希已在池里 ⇒ ⛔ 不重复登记，返回 `false`。
    ///
    /// 用二分插入而不是 `push`：归档声明的不变式是"按哈希升序"
    /// （与 `crate::cli::register_audio_asset` 同一手法）⇒ 保存时不必再排一次。
    pub fn insert_asset(&self, asset: AssetHash, bytes: Vec<u8>) -> bool {
        let mut pool = self.assets.borrow_mut();
        match pool.binary_search_by(|(hash, _)| hash.cmp(&asset)) {
            Ok(_) => false,
            Err(index) => {
                pool.insert(index, (asset, bytes));
                true
            }
        }
    }

    /// 池的一份拷贝（保存时交给 [`yeban_model::container::ProjectArchive::assets`]）。
    ///
    /// 为什么给拷贝而不是借用：端口内部是 `RefCell`，借出去的切片会与
    /// `commit_ops` 的借用撞车（与 [`Self::graph`] 同一条理由）。
    #[must_use]
    pub fn assets(&self) -> Vec<(AssetHash, Vec<u8>)> {
        self.assets.borrow().clone()
    }

    /// 用一份归档的**内嵌用户预制**替换运行期副本（打开工程 = 新会话 ⇒ 换一表）。
    ///
    /// 输入是容器里的原始 `(条目名, 字节)`；本方法按条目名升序并保留同名的
    /// **第一份**。空输入 = 新工程没有内嵌预制（⛔ 不是保留上一份）。
    pub fn replace_embedded_presets(&self, entries: impl IntoIterator<Item = (String, Vec<u8>)>) {
        let mut presets: Vec<(String, Vec<u8>)> = entries.into_iter().collect();
        presets.sort_by(|left, right| left.0.cmp(&right.0));
        presets.dedup_by(|left, right| left.0 == right.0);
        *self.embedded_presets.borrow_mut() = presets;
    }

    /// 运行期内嵌用户预制的一份拷贝（面板解析 / 保存打包用）。
    ///
    /// 与 [`Self::assets`] 同样给拷贝而不是借用：端口内部是 `RefCell`，
    /// 借出去的切片会与后续换工程 / 保存路径的借用撞车。
    #[must_use]
    pub fn embedded_presets(&self) -> Vec<(String, Vec<u8>)> {
        self.embedded_presets.borrow().clone()
    }

    /// 用一份归档的提案段（`proposals.json` 原始字节）替换运行期副本（T-FIX-2004527）。
    ///
    /// `None` = 新工程没有提案段（⛔ 不是保留上一份工程的提案）。
    pub fn replace_proposals(&self, proposals: Option<Vec<u8>>) {
        *self.proposals.borrow_mut() = proposals;
    }

    /// 当前端口持有的未合并提案段原始字节（保存 / 另存回写用）。
    #[must_use]
    pub fn proposals(&self) -> Option<Vec<u8>> {
        self.proposals.borrow().clone()
    }

    /// 池里某个哈希的字节（判据 / 渲染读回用；不在池里 ⇒ `None`）。
    #[must_use]
    pub fn asset_bytes(&self, asset: &AssetHash) -> Option<Vec<u8>> {
        self.assets
            .borrow()
            .iter()
            .find(|(hash, _)| hash == asset)
            .map(|(_, bytes)| bytes.clone())
    }

    /// ⭐ **保存用的资产池**（T-FIX-1135）：只带回**当前工程文档仍引用**的那些字节，
    /// ⛔ 不把「已撤销导入/录音留下的孤儿字节」写进容器。
    ///
    /// ## 为什么需要它
    ///
    /// [`Self::insert_asset`] 把资产字节写进会话池，但字节**不是** `Op` 的载荷
    /// （`yeban-model` 的 `Op` 全集没有资产变体）⇒ 字节**不进撤销历史**。导入/录音的
    /// 一次落地同时做两件事：`Op::SetAsset` 写 `project.assets` 索引（进撤销历史）、
    /// `insert_asset` 写会话池字节。撤销时 `SetAsset` 的逆 `RemoveAsset` 回退索引、
    /// `AddClip` 的逆回退片段，但池字节原地不动 ⇒ 会话池里留下一个**没有索引、没有片段
    /// 引用**的孤儿字节。保存侧此前取 [`Self::assets`] 整包写盘 ⇒ 孤儿字节进了
    /// `assets/{sha256}`，且没有回收通道（审计里记作 `unindexed_pool`）。
    ///
    /// ## 取舍（回执如实登记）
    ///
    /// 这里选择「**保存前按当前引用过滤 + 保重做**」：
    ///
    /// - ⛔ **不从会话池删字节**：池是活会话的唯一资产真相源，渲染 / 判据读回都靠它；
    ///   删了会让「撤销 → 重做」再也恢复不了字节。字节只**在写盘的那一刻**被过滤。
    /// - 引用口径取**当前工程文档**的三处硬引用之并集，与 `open.rs` 的
    ///   `collect_asset_references` 对「当前态」的口径一致：
    ///   ① `project.assets` 索引键；② `clip_pool` 里 `ClipContent::Audio { asset }`；
    ///   ③ `embedded_samples`（内嵌采样映射的哈希）。
    /// - 用 `try_project()`（返回**当前撤销位置**的工程快照），因此撤销后索引/片段回退，
    ///   过滤自动把孤儿挡在容器外；重做后引用恢复，同一份字节又写回容器。
    ///
    /// # Errors / 边界
    ///
    /// 没有活跃工程时返回**空池**（与保存的 `None` 分支同口径：没有活会话就不写资产）。
    #[must_use]
    pub fn assets_for_save(&self) -> Vec<(AssetHash, Vec<u8>)> {
        let Some(project) = self.try_project() else {
            return Vec::new();
        };
        let mut referenced: std::collections::BTreeSet<AssetHash> =
            project.assets.keys().cloned().collect();
        for entry in project.clip_pool.values() {
            if let yeban_model::project::ClipContent::Audio { asset, .. } = &entry.content {
                referenced.insert(asset.clone());
            }
        }
        for hash in project.embedded_samples.values() {
            if let Ok(parsed) = AssetHash::parse(hash.clone()) {
                referenced.insert(parsed);
            }
        }
        self.assets
            .borrow()
            .iter()
            .filter(|(hash, _)| referenced.contains(hash))
            .cloned()
            .collect()
    }

    /// ⭐ **打开一个工程 = 新会话**（任务单 `#93`）—— 把端口里的**本地**会话整体换掉。
    ///
    /// ## 它存在的理由（这是本单补的那一格）
    ///
    /// 在此之前，"打开一个工程 = 新会话"只有**装配期**一条实现
    /// （`crates/yeban-app/src/main.rs` 的 `open_undo_session`）：`--open` 只在启动时读一次，
    /// 而运行期换工程**没有落点** —— 端口一旦建好，手里那份 `UndoSession` 就换不掉
    /// （`session` 是私有 `RefCell<UndoBackend>`），于是产品 `run_gui` 里那个入口接不上。
    ///
    /// ## 语义与装配期那一条**逐字相同**
    ///
    /// 新会话由 [`session_from_archive`] 建 —— 与 `--open` 启动装配
    /// （[`open_undo_session`]）同一条配方：归档带合法 `history.dag` ⇒
    /// 恢复图谱，游标按 `open_with_graph` 内部的 `align_with` 从（文档，图谱）
    /// 推导 ⇒ **撤销可以跨越同一份工程保存 → 重开的边界**（T-FIX-735；
    /// `ADR-0001` D45 的"撤销不可能跨越打开边界"说的是**会话**的边界 ——
    /// 恢复的是这份工程自己的历史，不是上一份工程的）；空 `history.dag` ⇒
    /// 图谱从**一条根提交**开始，游标与活跃分支都从头（新建 / 样本 / 旧容器，
    /// 与修前逐位一致）；非法 `history.dag` ⇒ 如实报错，⛔ 不降级成空历史
    /// （启动路径同口径）。动作日志与"最近一次提交来源"一并清空（它们是
    /// **会话**运行态，`MODEL-ISO-001` 的三层里不是工程内容）；时光机弹窗的
    /// 开关也回到关闭（装配期的初值）。
    ///
    /// ## 为什么**就地换**（而不是让调用方换一个新的 `Rc<UndoPort>`）
    ///
    /// 产品 `run_gui` 里有**十来处**接线持有同一个 `Rc<UndoPort>`（保存 / 键盘 / 撤销 /
    /// 工具 / 卷帘 / 行高 / 混音台 / 模块入口），它们都在**每一次点击时**现读
    /// [`Self::project`] / [`Self::try_project`] ⇒ 换掉会话，这一批接线**自动**跟着换，
    /// ⛔ 不需要换窗口、⛔ 不需要重新装配（这是"运行期换工程"能落在同一个窗口上的原因）。
    ///
    /// ## 权威后端**如实拒绝**
    ///
    /// 挂了进程内控制面（[`UndoBackend::Authority`]）时，工程的唯一可变权威是那个
    /// `Domain`（`ADR-0005`）：在这里换一份会让"界面画的是哪一份"与"会话读写的是哪一份"
    /// 立刻分叉，而本端口**不持有**任何可用于换工程的权威入口（宿主的 `HostAction` 只有
    /// `Undo` / `Redo` / `Commit`，没有"打开工程"）⇒ 拒绝，与
    /// `live_surface::LiveAdminSurface::open_project_now` 的既有一句**同一个理由**。
    /// 那时正确的出口是领域 MCP 的 `yeban_close_project` / `yeban_open_project`。
    ///
    /// ## `assets`：新归档的 CAS 资产池（任务单 `#132`）
    ///
    /// 来自 `crate::open::open_project_document_file` 的 `archive.assets`（`assets/{sha256}`）。
    /// 语义是**替换**（[`Self::replace_assets`]）：打开 B 之后保存，容器里不许出现 A 的字节。
    /// 传空 `Vec` = 新工程没有资产（⛔ 不是"保留上一池"）。
    ///
    /// # Errors
    ///
    /// 权威后端在场（原因原文）；新会话的根提交被模型拒绝，或 `history.dag`
    /// 不是合法的 `CommitGraph`（启动路径同口径：「拒绝猜一个空历史」，见
    /// [`session_from_archive`]）。
    pub fn open_project_session(
        &self,
        label: impl Into<String>,
        project: YebanProjectV1,
        assets: Vec<(AssetHash, Vec<u8>)>,
        history_dag: &[u8],
        now_ms: u64,
    ) -> Result<(), String> {
        // ⭐ T-FIX-735：与 `--open` 启动装配同一条配方（[`session_from_archive`]）：
        // 合法 `history.dag` ⇒ 恢复图谱 + `align_with` 推导游标；空 ⇒ 根提交；
        // 非法 ⇒ 如实报错（启动路径同口径），⛔ 不降级成空历史。
        // 工程按值搬进共享句柄（`UndoSession::open` 同款：不复制文档）。
        let label = label.into();
        let shared = Rc::new(RefCell::new(project));
        let session = session_from_archive(&label, shared, history_dag, now_ms)?;
        let mut backend = self.session.borrow_mut();
        #[cfg(feature = "in-process-mcp")]
        if matches!(&*backend, UndoBackend::Authority(_)) {
            return Err(
                "本端口的工程来自进程内控制面会话（唯一可变权威）⇒ 不在这里换工程\
                 （宿主的写入口没有『打开工程』这一项）；\
                 请用领域 MCP 的 `yeban_close_project` / `yeban_open_project`"
                    .to_owned(),
            );
        }
        *backend = UndoBackend::Local(Box::new(session));
        drop(backend);
        // 会话运行态（**不是**工程内容）：新会话 = 空日志、无来源标记、时光机回到关闭。
        self.clear_actions();
        *self.last_origin.borrow_mut() = None;
        self.open.set(false);
        // ⭐ 资产池跟着**新工程**走（任务单 `#132`）：`assets` 来自新打开的那份归档
        // （`crate::open::open_project_document_file` 的 `archive.assets`）。
        // ⛔ 不合并到旧池：那会让保存把上一个工程的字节写进新容器。
        self.replace_assets(assets);
        Ok(())
    }

    /// 显示态（**模型读数**：能不能撤 / 还能撤几步 / 已撤几步 / 提交数 / 分支）。
    #[must_use]
    pub fn display(&self) -> UndoDisplay {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => session.display(),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => display_from_authority(authority.undo_display()),
        }
    }

    /// 权威工程的**一份快照**（界面重投影用）。
    ///
    /// 权威会话此刻没有活跃工程时返回 `None`（控制面可以关掉工程）。
    #[must_use]
    pub fn try_project(&self) -> Option<YebanProjectV1> {
        match &*self.session.borrow() {
            // ⚠ `session.project()` 返回的是 `Ref`（借用）—— 克隆工程文档必须
            // 先解引用（`(*…).clone()`）；直接 `.clone()` 只会克隆那份借用。
            UndoBackend::Local(session) => Some((*session.project()).clone()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.project(),
        }
    }

    /// 与会话共享的那一份工程句柄（`Rc` 计数 +1，⛔ 不复制文档）。
    ///
    /// `Local` 后端 ⇒ 会话里的那一份；`Authority` 后端 ⇒ `None`
    /// （工程住在控制面的 `Domain` 里，不在本端口 —— 调用方在那一支
    /// 仍需从 `loaded.archive.project` 另起一份句柄，见 `main.rs` 的装配）。
    #[must_use]
    pub fn project_shared(&self) -> Option<Rc<RefCell<YebanProjectV1>>> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some(session.project_shared()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(_) => None,
        }
    }

    /// **借用式读**：`Local` 后端下直接借用工程（⛔ 不 clone），供高频只读路径
    /// （如拖动预览每帧只取一条 placement 的 `start_tick`）使用。
    ///
    /// 返回 `None` = 权威会话此刻没有活跃工程（与 [`Self::try_project`] 同口径）。
    /// `Authority` 后端只能给一份快照（控制面 API）⇒ 那时仍 clone 一次 ——
    /// 那是控制面路径，不是 UI 高频路径。
    ///
    /// ⚠ 闭包在 `RefCell::borrow()` 期间执行：**⛔ 不得**在闭包里再借本端口
    /// （会 panic），也 ⛔ 不要调可能重入本端口的 UI 回调；只做纯读/纯算，
    /// 结果拿出去之后再写 UI。
    pub fn with_project<R>(&self, f: impl FnOnce(&YebanProjectV1) -> R) -> Option<R> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => Some(f(&session.project())),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.with_project(f),
        }
    }

    /// 当前会话是否存在活跃工程（`Local` 与 `Authority` 后端均零克隆）。
    #[must_use]
    pub fn has_project(&self) -> bool {
        match &*self.session.borrow() {
            UndoBackend::Local(_) => true,
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.has_project(),
        }
    }

    /// 权威工程的一份拷贝（界面重投影用）。
    ///
    /// # Panics
    ///
    /// 权威会话没有活跃工程时 panic。需要容忍"工程被控制面关掉"的调用方用
    /// [`Self::try_project`]；`main.rs` 的装配路径保证端口存在时工程一定在。
    #[must_use]
    pub fn project(&self) -> YebanProjectV1 {
        self.try_project()
            .expect("撤销端口必须有一份工程（权威会话此刻没有活跃工程）")
    }

    /// 单调**修订键**（L-02 / T-FIX-2012209）：`<保存代际>:<头节点身份>`。
    ///
    /// 自动保存的"变了没有"判据用它取代 [`project_fingerprint`]（后者每次都要把
    /// 整份工程序列化再 SHA-256，20 MB 工程上就是每 60 s 一次的固定卡顿）。
    ///
    /// 为什么**头节点**够用：界面来的编辑一律走 [`Self::commit_ops`]（一次编辑一条
    /// 提交，头随之变）；撤销/重做改的是游标与头；保存成功会抬保存代际。三者任一
    /// 变化都会让键变化，因此"键相同 ⇒ 磁盘上的草稿就是当前内容"仍成立。
    ///
    /// `None` = 没有活跃工程 / 图谱读不到（调用方跳过这一跳，⛔ 不猜）。
    #[must_use]
    pub fn revision_key(&self) -> Option<String> {
        let graph = self.graph_arc();
        let branch = graph.active_branch.clone()?;
        let head = graph.branch_head(&branch).ok()?.head;
        Some(format!(
            "{}:{}",
            crate::autosave::save_generation(),
            head.to_canonical_string()
        ))
    }

    /// Shared history snapshot for read-only consumers such as save and recovery.
    #[must_use]
    pub fn graph_arc(&self) -> Arc<CommitGraph> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => session.graph_arc(),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority.graph_arc(),
        }
    }

    /// Owned history for callers that need an independent copy.
    #[must_use]
    pub fn graph(&self) -> CommitGraph {
        (*self.graph_arc()).clone()
    }

    /// Reads the cursor and its graph version together.
    pub(crate) fn display_and_graph(&self) -> (UndoDisplay, Arc<CommitGraph>) {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => (session.display(), session.graph_arc()),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => {
                let (display, graph) = authority.undo_display_and_graph();
                (display_from_authority(display), graph)
            }
        }
    }

    /// 当前工程指纹（模型容器字节的 SHA-256）。
    #[must_use]
    pub fn fingerprint(&self) -> Option<String> {
        match &*self.session.borrow() {
            UndoBackend::Local(session) => session.fingerprint().ok(),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority
                .project()
                .as_ref()
                .and_then(|project| project_fingerprint(project).ok()),
        }
    }

    /// 时光机弹窗是否打开（**界面运行态**，不是模型读数）。
    #[must_use]
    pub const fn undo_tree_open(&self) -> bool {
        self.open.get()
    }

    /// 最近一次诊断包导出的可见回执（`None` = 本次进程还没导出过）。
    #[must_use]
    pub fn last_diagnostics_export(&self) -> Option<DiagnosticsExport> {
        self.last_diagnostics_export
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// 安装诊断包导出的终态回执接收器（LAT-U16；宿主在 `wire_undo` 里装一次）。
    ///
    /// 工作线程完成导出后调它；宿主再经事件循环把回执写进活窗口。`None` = 拆掉
    /// 接收器（回执只进 [`Self::last_diagnostics_export`] 的槽）。
    pub fn set_diagnostics_export_sink(&self, sink: Option<DiagnosticsExportSink>) {
        if let Ok(mut slot) = self.diagnostics_export_sink.lock() {
            *slot = sink;
        }
    }

    /// join 最近一次诊断包导出工作线程；返回 `true` = 这一次确实等到一个刚结束的导出。
    ///
    /// 判据用它在排空事件循环之前建立"回写闭包已入队"的 happens-before（与
    /// `host::wait_for_pending_export` 同一手法，⛔ 无 sleep / 无轮询 / 无超时）。
    /// 工作线程在写回执前必然先把回写闭包入队 ⇒ join 返回后闭包一定已在事件循环队列。
    pub fn wait_for_pending_diagnostics_export(&self) -> bool {
        let Some(handle) = self
            .diagnostics_export_worker
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        else {
            return false;
        };
        handle.join().is_ok()
    }

    /// 把一次诊断包导出派到工作线程（LAT-U16）。
    ///
    /// UI 线程上唯一剩下的重活是 `project` 这一份工程快照（调用方在
    /// [`Self::perform`] 里已经克隆好）；采集、序列化与写包都在工作线程上，
    /// `perform` 立即返回。终态回执进 [`Self::last_diagnostics_export`] 的槽，
    /// 并经接收器（若已安装）回事件循环上屏。
    ///
    /// 工作线程起不来 ⇒ 本线程内联执行（`autosave_worker` 的兜底口径），回执
    /// 落槽不变，只是这一次仍占 UI 线程 —— 正确性一位不动。
    fn spawn_diagnostics_export(&self, project: Option<YebanProjectV1>, include_project: bool) {
        // 快照进 `Arc`：工作线程与内联兜底各拿一份句柄，⛔ 不为兜底再克隆一次工程。
        let project = project.map(Arc::new);
        let slot = Arc::clone(&self.last_diagnostics_export);
        let sink = self
            .diagnostics_export_sink
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        // 先把"完成时做什么"钉成一个闭包：工作线程与内联兜底走同一条落槽 + 投递，
        // ⛔ 不写第二份回执拼装。
        let finish = Arc::new(move |export: DiagnosticsExport| {
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(export.clone());
            }
            if let Some(sink) = &sink {
                sink.call(export);
            }
        });
        let finish_for_worker = Arc::clone(&finish);
        let project_for_worker = project.clone();
        let spawn = std::thread::Builder::new()
            .name("diagnostics-export".to_owned())
            .spawn(move || {
                let export =
                    run_diagnostics_export_guarded(project_for_worker.as_deref(), include_project);
                finish_for_worker(export);
            });
        match spawn {
            Ok(handle) => {
                if let Ok(mut worker) = self.diagnostics_export_worker.lock() {
                    *worker = Some(handle);
                }
            }
            Err(error) => {
                eprintln!("[yeban-app] 诊断包导出工作线程启动失败（{error}），本线程内联执行");
                let export = run_diagnostics_export_guarded(project.as_deref(), include_project);
                finish(export);
            }
        }
    }

    /// 动作日志（按发生顺序，最多 [`ACTION_LOG_CAPACITY`] 条）。
    ///
    /// # 复杂度
    ///
    /// O(n) 拷贝：`RefCell` 不能把内部借用交给调用方，因此这里显式复制整份
    /// 有界日志（上限见 [`ACTION_LOG_CAPACITY`]）。调用方必须接受这次拷贝；
    /// 诊断/测试读取不应假定它是零成本。
    #[must_use]
    pub fn records(&self) -> Vec<UiActionRecord> {
        self.actions.borrow().iter().cloned().collect()
    }

    /// 显式清空动作日志（会话运行态；不影响撤销历史/工程）。
    pub fn clear_actions(&self) {
        self.actions.borrow_mut().clear();
    }

    /// 最近一次动作。
    #[must_use]
    pub fn last_record(&self) -> Option<UiActionRecord> {
        self.actions.borrow().back().cloned()
    }

    /// 未来的**编辑入口**（本线只接线撤销；编辑侧见台账的未实现项）。
    ///
    /// # Errors
    ///
    /// 见 [`undo_session::commit`]；权威路径下权威的拒绝原因原文照传
    /// （[`yeban_mcp::domain::error::Fault`] → [`UndoRefusal::Model`]）。
    pub fn commit_ops(
        &self,
        now_ms: u64,
        message: &str,
        ops: Vec<Op>,
    ) -> Result<EntityId, UndoRefusal> {
        // 界面来的编辑一律 `UserUi`；带其它来源的调用走 [`Self::commit_ops_with_origin`]。
        self.commit_ops_with_origin(now_ms, OpOrigin::UserUi, message, ops)
    }

    /// **最近一次提交的来源标记**（`None` = 本端口还没提交过）。
    #[must_use]
    pub fn last_commit_origin(&self) -> Option<OpOrigin> {
        self.last_origin.borrow().clone()
    }

    /// 与 [`Self::commit_ops`] 相同, 但**显式指定来源标记**（`OpOrigin`）。
    ///
    /// 为什么需要它：来源标记是**一等公民**（`OpOrigin::MidiInput` 等），而 `commit_ops`
    /// 把来源写死成 `UserUi`。导入这类"非界面"编辑必须如实标自己的来源,
    /// ⛔ 不能借用 `UserUi`（那会让"这段编辑从哪来"不可追溯）。
    ///
    /// # Errors
    ///
    /// 与 [`Self::commit_ops`] 相同（会话拒绝 / 权威拒绝）。
    pub fn commit_ops_with_origin(
        &self,
        now_ms: u64,
        origin: OpOrigin,
        message: &str,
        ops: Vec<Op>,
    ) -> Result<EntityId, UndoRefusal> {
        // ⭐ T-FIX-303 判据注入：一次性开关，拒绝发生在**任何状态改动之前**
        // （origin / 会话 / 工程都不动），与真实模型拒绝的可观测形状一致。
        #[cfg(feature = "test-support")]
        if self.refuse_next_commit.replace(false) {
            return Err(UndoRefusal::Model {
                detail: "injected refusal for criteria (test-support)".to_owned(),
            });
        }
        // `OpOrigin` 不是 `Copy`（它还带载荷）⇒ 记一份克隆，原值继续交给提交请求。
        *self.last_origin.borrow_mut() = Some(origin.clone());
        // 先绑定再 match：`match &mut *self.session.borrow_mut() { .. }` 的 `RefMut`
        // 临时量会活过整个 `match`，分支内若再借同一份 `RefCell` 就当场 panic
        // （判据见 `tests/no_borrow_mut_in_judgement_head.rs`）。
        let mut backend = self.session.borrow_mut();
        match &mut *backend {
            UndoBackend::Local(session) => session.commit(CommitRequest {
                now_ms,
                origin,
                message: message.to_owned(),
                ops,
            }),
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => authority
                .apply_host(HostAction::Commit {
                    now_ms,
                    origin,
                    message: message.to_owned(),
                    ops,
                })
                .map_err(refusal_from_fault)
                .and_then(|outcome| {
                    outcome.commit.ok_or_else(|| UndoRefusal::Model {
                        detail: "权威提交成功但没有返回提交身份".to_owned(),
                    })
                }),
        }
    }

    /// 执行一个界面动作，并把结果记进动作日志。
    ///
    /// **这是所有撤销类 UI 事件的唯一落点**（`main.rs` 的 `Cmd+Z` 与时光机按钮、
    /// `input.rs` 的策略表都汇到这里）。
    pub fn perform(&self, action: UiAction) -> ActionOutcome {
        let display_before = self.display();
        let head_before = display_before.head;
        let undone_before = display_before.undone;
        let commits_before = display_before.commit_count;

        let outcome = match action {
            // `[UI-NOTE-003]` 工具选择是**视图状态**：端口碰不到 Slint, 因此这里只报告结果,
            // 设置 `active-tool` 属性由宿主的界面侧完成（N2 接线后即可）。
            UiAction::SelectTool(_) => ActionOutcome::DisplayOnly,
            // [D56] 人工导出诊断包。**不**改工程状态 ⇒ `DisplayOnly`。
            // 调的是与 MCP 工具**同一个** `yeban_diagnostics::export_diagnostics`（判据 4）。
            // LAT-U16：采集、序列化与写包都在工作线程上（见 [`Self::spawn_diagnostics_export`]）；
            // UI 线程只克隆一份工程快照就立即返回，大工程也不冻界面。终态回执经接收器
            // 回事件循环上屏，宿主不再在 `perform` 之后同步读槽（那会读到上一次导出的回执）。
            UiAction::ExportDiagnostics { include_project } => {
                let project = if include_project {
                    Some(self.project())
                } else {
                    None
                };
                self.spawn_diagnostics_export(project, include_project);
                ActionOutcome::DisplayOnly
            }
            UiAction::Undo => self.undo_steps(1),
            UiAction::UndoMany(steps) => self.undo_steps(steps),
            UiAction::RedoMany(steps) => self.redo_steps(steps),
            UiAction::Redo => self.redo_steps(1),
            UiAction::OpenUndoTree => {
                self.open.set(true);
                ActionOutcome::DisplayOnly
            }
            UiAction::CloseUndoTree => {
                self.open.set(false);
                ActionOutcome::DisplayOnly
            }
            UiAction::ToggleUndoTree => {
                self.open.set(!self.open.get());
                ActionOutcome::DisplayOnly
            }
        };

        let display_after =
            if !outcome.changed() && matches!(&*self.session.borrow(), UndoBackend::Local(_)) {
                display_before
            } else {
                // The mounted authority can receive changes independently of this action.
                self.display()
            };
        let head_after = display_after.head;
        let mut actions = self.actions.borrow_mut();
        if actions.len() == ACTION_LOG_CAPACITY {
            actions.pop_front();
        }
        actions.push_back(UiActionRecord {
            action: action.name(),
            outcome: outcome.clone(),
            head_before,
            head_after,
            undone_before,
            undone_after: display_after.undone,
            undoable_after: display_after.undoable,
            commits_before,
            commits_after: display_after.commit_count,
            undo_tree_open: self.open.get(),
        });
        drop(actions);
        outcome
    }

    fn undo_steps(&self, steps: usize) -> ActionOutcome {
        // 0 步是显式 no-op（边界语义）：绝不落到模型侧的 clamp(1, ..) 上。
        if steps == 0 {
            return ActionOutcome::DisplayOnly;
        }
        let mut backend = self.session.borrow_mut();
        match &mut *backend {
            UndoBackend::Local(session) => match session.undo_steps(steps) {
                Ok(outcome) => local_outcome(&outcome),
                Err(refusal) => ActionOutcome::Refused {
                    detail: refusal.to_string(),
                },
            },
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => {
                match authority.apply_host(HostAction::Undo { steps }) {
                    Ok(outcome) => host_outcome(outcome),
                    Err(fault) => ActionOutcome::Refused {
                        detail: refusal_from_fault(fault).to_string(),
                    },
                }
            }
        }
    }

    fn redo_steps(&self, steps: usize) -> ActionOutcome {
        // 与 undo_steps(0) 对称：0 步不碰工程与游标。
        if steps == 0 {
            return ActionOutcome::DisplayOnly;
        }
        let mut backend = self.session.borrow_mut();
        match &mut *backend {
            UndoBackend::Local(session) => match session.redo_steps(steps) {
                Ok(outcome) => local_outcome(&outcome),
                Err(refusal) => ActionOutcome::Refused {
                    detail: refusal.to_string(),
                },
            },
            #[cfg(feature = "in-process-mcp")]
            UndoBackend::Authority(authority) => {
                match authority.apply_host(HostAction::Redo { steps }) {
                    Ok(outcome) => host_outcome(outcome),
                    Err(fault) => ActionOutcome::Refused {
                        detail: refusal_from_fault(fault).to_string(),
                    },
                }
            }
        }
    }
}

/// 一次诊断包导出的全部重活（LAT-U16：只在工作线程上跑，⛔ 不在 UI 线程上调）。
///
/// 与 `perform` 之前内联的那一段**同一份步骤**（采集 → 序列化 → 写包 → 拼回执），
/// 只是从调用线程搬到了工作线程；回执文案与字段口径一位不动（T-FIX-1929 的
/// 可见回执仍是这同一串字节）。
///
/// `project` = 调用方在 UI 线程上克隆好的工程快照（`None` = 默认不含工程）。
/// 序列化用**紧凑** JSON：全部消费者都解析 JSON（应用判据 `from_slice`、MCP
/// 判据子串标记），没有任何一处逐字节比对 `project.json`；紧凑比 pretty 少约
/// 三成字节，序列化、哈希与写包三段都省 —— 这正是本单（LAT）要省的量。
/// 调用方负责把返回的回执落槽并投递。
fn run_diagnostics_export(
    project: Option<&YebanProjectV1>,
    include_project: bool,
) -> DiagnosticsExport {
    let dir = std::env::temp_dir();
    // T-FIX-2004543：真实采集本进程近期调试日志、磁盘日志/崩溃标记与脱敏配置；
    // 某来源不可用时由 `collect_local_bundle` 写入显式 unavailable 条目。
    let collected =
        yeban_diagnostics::collect_local_bundle(crate::debug_out::recent_log_entries(), Vec::new());
    let project_files: Vec<(String, Vec<u8>)> = match project {
        Some(project) => match serde_json::to_vec(project) {
            Ok(bytes) => vec![("project.json".to_owned(), bytes)],
            Err(error) => {
                let detail =
                    format!("诊断包导出失败：工程文档序列化失败（{error}）；未写出任何文件");
                eprintln!("{detail}");
                return DiagnosticsExport {
                    ok: false,
                    path: None,
                    detail,
                    include_project,
                    project_included: false,
                };
            }
        },
        None => Vec::new(),
    };
    let inputs = yeban_diagnostics::BundleInputs {
        config_json: Some(&collected.config_json),
        logs: &collected.logs,
        crashes: &collected.crashes,
        project: &project_files,
        ..Default::default()
    };
    match yeban_diagnostics::export_diagnostics(&dir, inputs) {
        Ok(report) => {
            let project_included = report
                .entries
                .iter()
                .any(|entry| entry.name.starts_with("project/"));
            let detail = format!(
                "诊断包已写出：{}（{} 字节；{}）",
                report.path.display(),
                report.bytes,
                if project_included {
                    "包含工程文档 JSON"
                } else {
                    "不含工程文件（默认隐私口径）"
                }
            );
            eprintln!("{detail}");
            DiagnosticsExport {
                ok: true,
                path: Some(report.path),
                detail,
                include_project,
                project_included,
            }
        }
        Err(error) => {
            let detail = format!("诊断包导出失败：{error}");
            eprintln!("{detail}");
            DiagnosticsExport {
                ok: false,
                path: None,
                detail,
                include_project,
                project_included: false,
            }
        }
    }
}

/// [`run_diagnostics_export`] 的防 panic 外壳：工作线程里 panic 也要变成一条
/// 可见的失败回执，⛔ 不留"正在导出…"悬在那里（也没有任何文件落盘）。
fn run_diagnostics_export_guarded(
    project: Option<&YebanProjectV1>,
    include_project: bool,
) -> DiagnosticsExport {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_diagnostics_export(project, include_project)
    }))
    .unwrap_or_else(|_| DiagnosticsExport {
        ok: false,
        path: None,
        detail: "诊断包导出失败：导出工作线程异常中止；未写出任何文件".to_owned(),
        include_project,
        project_included: false,
    })
}

/// 本地会话的一次撤销 / 重做结果 → 界面动作后果。
fn local_outcome(outcome: &undo_session::UndoOutcome) -> ActionOutcome {
    ActionOutcome::Changed {
        steps: outcome.steps,
        undone_total: outcome.undone_total,
        op_kinds: outcome
            .op_kinds
            .iter()
            .map(|kind| (*kind).to_owned())
            .collect(),
    }
}

/// 权威会话的一次撤销 / 重做 / 提交结果 → 界面动作后果。
#[cfg(feature = "in-process-mcp")]
fn host_outcome(outcome: HostOutcome) -> ActionOutcome {
    ActionOutcome::Changed {
        steps: outcome.steps,
        undone_total: outcome.undone_total,
        op_kinds: outcome.op_kinds,
    }
}

/// 权威的显示态（`yeban_mcp` 侧类型）→ 界面侧的同名字段。
///
/// 两个 `UndoDisplay` 是**同一份源码**（`undo_session.rs`）在两个 crate 里各自实例化的
/// 类型（见本模块文档第 1 条），因此只能逐字段搬运 —— 这也正是"把同一个实例交给两边"
/// 在类型系统里不成立的那件事的可见代价。
#[cfg(feature = "in-process-mcp")]
fn display_from_authority(display: yeban_mcp::undo_session::UndoDisplay) -> UndoDisplay {
    UndoDisplay {
        branch: display.branch,
        branch_present: display.branch_present,
        head: display.head,
        commit_count: display.commit_count,
        first_parent_commits: display.first_parent_commits,
        branch_count: display.branch_count,
        undone: display.undone,
        undoable: display.undoable,
        can_undo: display.can_undo,
        can_redo: display.can_redo,
        history_ops: display.history_ops,
        history_estimated_bytes: display.history_estimated_bytes,
        history_max_commits: display.history_max_commits,
        history_pruned_total: display.history_pruned_total,
    }
}

/// 权威的拒绝（`Fault`）→ 界面侧的 [`UndoRefusal`]（一句人话，原文照传）。
#[cfg(feature = "in-process-mcp")]
fn refusal_from_fault(fault: Fault) -> UndoRefusal {
    match fault {
        Fault::Domain { message, .. } => UndoRefusal::Model { detail: message },
        Fault::Impl { error } => UndoRefusal::Model {
            detail: format!("{error:?}"),
        },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_graph_read_snapshot_is_shared_until_the_next_write() {
        let project = filled_project();
        let old_title = project.title.clone();
        let port = UndoPort::new(UndoSession::open("<history>", "fixture", project, 0).unwrap());
        let (display, graph) = port.display_and_graph();
        assert!(Arc::ptr_eq(&graph, &port.graph_arc()));
        assert_eq!(display.commit_count, graph.commit_count());

        let commit = port
            .commit_ops(
                1,
                "rename",
                vec![Op::SetTitle {
                    old_title,
                    new_title: "New title".to_owned(),
                }],
            )
            .unwrap();
        let (current_display, current_graph) = port.display_and_graph();
        assert_eq!(current_display.head, Some(commit));
        assert!(current_graph.commit(&commit).is_ok());
        assert!(
            graph.commit(&commit).is_err(),
            "the earlier snapshot remains immutable"
        );
        assert!(Arc::ptr_eq(&current_graph, &port.graph_arc()));
    }

    #[test]
    fn a_planned_note_commits_through_the_port_and_undo_returns_it() {
        // `[UI-NOTE-003]` 第 259 轮第 4 步的两半: **恰 +1** 与**撤销可反转**。
        // 直接构造端口（与 main.rs / 本文件既有判据同一手法）, 不需要窗口 —— 判的是**模型侧的提交与逆操作**。
        let mut project = filled_project();
        let view = crate::bridge::ViewState::from_project(&project).expect("投影");
        // 实测教训: `filled_project()` 的**第一条轨道可能没有片段** ⇒ 必须找**第一条有片段的**轨道
        // （第一版写 `iter().next()` 于是 panic "轨道必须有片段" —— 判据的失败信息是我自己的夹具备注）。
        let (track_id, clip_id, start_tick) = project
            .tracks
            .iter()
            .find_map(|(track_id, track)| {
                track
                    .clips
                    .values()
                    .next()
                    .map(|placement| (*track_id, placement.clip_id, placement.start_tick))
            })
            .expect("夹具里至少要有一条带片段的轨道");
        let count = |project: &yeban_model::YebanProjectV1| {
            project
                .clip_pool
                .get(&clip_id)
                .and_then(|entry| entry.content.notes())
                .map_or(0, std::collections::BTreeMap::len)
        };
        let before = count(&project);
        let plan = crate::bridge::NotePlan {
            start_tick: start_tick + 240,
            pitch: 64,
            duration_ticks: view.ppq,
        };
        let port = UndoPort::new(
            UndoSession::open("<判据>", "yeban-app", project.clone(), NOW).expect("打开"),
        );
        let op = crate::bridge::plan_to_add_note(plan, track_id, clip_id, EntityId::new());
        port.commit_ops(NOW, "pencil: add note", vec![op])
            .expect("提交必须成功");
        assert_eq!(count(&port.project()), before + 1, "提交后必须**恰 +1**");
        // 撤销必须回到原值 —— 这是"可撤销是构造上的"这句话的判据。
        port.perform(UiAction::Undo);
        assert_eq!(count(&port.project()), before, "撤销后必须回到原值");
        let _ = &mut project;
    }

    #[test]
    fn deleting_a_selection_commits_as_one_atomic_undoable_step() {
        // 判据：一次按键 = **一次** `commit_ops` 删 k 个音符 ⇒ 撤销**一步**必须 k 个全回来。
        //
        // 怎么变红：把整批拆成 k 次 `commit_ops`（非原子）⇒ `undoable` 前进 k，
        // 而下面那次单步 `Undo` 只回 1 个 ⇒ 两处断言同时红。
        let port = port();
        let project = port.project();
        let ids: Vec<String> = project
            .clip_pool
            .values()
            .filter_map(|entry| entry.content.notes())
            .flat_map(|notes| notes.keys().map(ToString::to_string))
            .collect();
        assert!(ids.len() >= 3, "夹具至少要有 3 个音符, 实际 {}", ids.len());
        let chosen = &ids[..3];
        let ops = crate::host::delete_ops_for(&project, chosen);
        assert_eq!(ops.len(), 3, "三个选中身份 ⇒ 三条 `DeleteNote`");

        let count = |project: &yeban_model::YebanProjectV1| -> usize {
            project
                .clip_pool
                .values()
                .filter_map(|entry| entry.content.notes())
                .map(std::collections::BTreeMap::len)
                .sum()
        };
        let before = count(&port.project());
        let undoable_before = port.display().undoable;

        port.commit_ops(NOW + 1, "delete selection", ops)
            .expect("整批提交必须成功");
        assert_eq!(count(&port.project()), before - 3, "三个音符必须都离开工程");
        assert_eq!(
            port.display().undoable,
            undoable_before + 1,
            "一次按键必须只推进一步（原子）—— 非原子实现这里是 +3"
        );

        let outcome = port.perform(UiAction::Undo);
        assert!(
            matches!(outcome, ActionOutcome::Changed { steps: 1, .. }),
            "必须是一步撤销: {outcome:?}"
        );
        assert_eq!(
            count(&port.project()),
            before,
            "撤销**一次**必须三个音符全回来"
        );
    }

    #[test]
    fn select_tool_is_dispatched_and_named_but_carries_no_model_action() {
        // 判据: 工具选择经**唯一下发点** `dispatch_key` 得到 `UiAction::SelectTool`, 名字固定,
        // 且端口侧只报显示态（视图状态不进提交图, 也不改工程）。
        for digit in 1_u8..=5 {
            let tool = crate::input::Tool::from_digit(digit).expect("1..5 都是工具");
            let action = crate::input::Action::SelectTool(tool);
            assert_eq!(
                dispatch_key(action),
                Some(UiAction::SelectTool(tool)),
                "数字键 {digit} 的工具选择必须被下发（N2 接好键盘源后即生效）"
            );
            assert_eq!(UiAction::SelectTool(tool).name(), "select-tool");
        }
    }

    use super::*;
    use yeban_model::samples::filled_project;
    use yeban_model::{OpOrigin, UndoCursor};

    const NOW: u64 = 1_760_000_000_000;

    fn port() -> UndoPort {
        let session =
            UndoSession::open("<判据>", "yeban-app", filled_project(), NOW).expect("打开");
        UndoPort::new(session)
    }

    /// 夹具 op（与 MCP 侧同一个 `wiring_fixture`）。
    fn fixture_op(port: &UndoPort) -> Op {
        let fixture = undo_session::wiring_fixture(&port.project()).expect("夹具");
        fixture.op()
    }

    /// 判据 ⑨（界面侧）：**点了它 ⇒ 工程真的回退了一版**（动作日志断言）。
    #[test]
    fn a_ui_action_really_rolls_the_project_back_one_version() {
        let port = port();
        let pristine = port.fingerprint().expect("指纹");
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "判据夹具", vec![op])
            .expect("提交");
        let edited = port.fingerprint().expect("指纹");
        let edited_head = port.display().head;
        assert_ne!(pristine, edited, "夹具必须真的改了工程");
        assert_eq!(port.display().undoable, 1, "提交之后可撤 1 步");

        // —— 这就是"点击"：界面动作走的是唯一入口 ——
        let outcome = port.perform(UiAction::Undo);
        assert_eq!(
            outcome,
            ActionOutcome::Changed {
                steps: 1,
                undone_total: 1,
                op_kinds: vec!["Batch".to_owned()],
            }
        );
        assert_eq!(
            port.fingerprint().expect("指纹"),
            pristine,
            "工程真的回退了一版"
        );

        let record = port.last_record().expect("动作日志");
        assert_eq!(record.action, "undo");
        assert!(record.changed_project(), "动作日志必须证明工程真的变了");
        assert_eq!(record.head_before, edited_head, "撤销不换分支头");
        assert_eq!(record.head_after, edited_head, "撤销不换分支头");
        assert_eq!(record.undone_before, 0);
        assert_eq!(record.undone_after, 1);
        assert_eq!(record.undoable_after, 0);
        assert_eq!(record.commits_before, record.commits_after, "撤销不动图谱");
        assert_eq!(port.records().len(), 1);
    }

    /// 判据 ⑨（界面侧）：重做同样真的改工程。
    #[test]
    fn a_redo_action_really_restores_the_edited_bytes() {
        let port = port();
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "判据夹具", vec![op])
            .expect("提交");
        let edited = port.fingerprint().expect("指纹");
        port.perform(UiAction::Undo);
        let outcome = port.perform(UiAction::Redo);
        assert_eq!(
            outcome,
            ActionOutcome::Changed {
                steps: 1,
                undone_total: 0,
                op_kinds: vec!["Batch".to_owned()],
            }
        );
        assert_eq!(port.fingerprint().expect("指纹"), edited);
        assert!(port.last_record().expect("日志").changed_project());
    }

    /// 判据 ⑨：没有历史时**拒绝**，且动作日志如实记录"工程没变"。
    #[test]
    fn a_refused_ui_action_is_recorded_as_not_changing_the_project() {
        let port = port();
        let before = port.fingerprint().expect("指纹");
        let outcome = port.perform(UiAction::Undo);
        assert!(
            matches!(outcome, ActionOutcome::Refused { .. }),
            "{outcome:?}"
        );
        let record = port.last_record().expect("日志");
        assert!(!record.changed_project(), "拒绝路径不得声称改了工程");
        assert_eq!(record.head_before, record.head_after);
        assert_eq!(port.fingerprint().expect("指纹"), before);
        assert_eq!(record.undone_after, 0);
    }

    /// 判据 ⑨：时光机开关**只**改界面运行态（不碰工程、不碰游标）。
    #[test]
    fn the_undo_tree_toggle_only_touches_ui_runtime_state() {
        let port = port();
        let before = port.fingerprint().expect("指纹");
        assert!(!port.undo_tree_open());
        assert_eq!(
            port.perform(UiAction::ToggleUndoTree),
            ActionOutcome::DisplayOnly
        );
        assert!(port.undo_tree_open());
        assert_eq!(
            port.perform(UiAction::ToggleUndoTree),
            ActionOutcome::DisplayOnly
        );
        assert!(!port.undo_tree_open());
        assert_eq!(
            port.perform(UiAction::OpenUndoTree),
            ActionOutcome::DisplayOnly
        );
        assert!(port.undo_tree_open());
        assert_eq!(
            port.perform(UiAction::CloseUndoTree),
            ActionOutcome::DisplayOnly
        );
        assert!(!port.undo_tree_open());
        assert_eq!(port.fingerprint().expect("指纹"), before, "工程一位不动");
        assert!(!port.last_record().expect("日志").changed_project());
        assert_eq!(port.records().len(), 4, "四次动作四条记录");
    }

    /// 动作日志必须是固定容量：长会话的 DisplayOnly 动作不会无限增长，
    /// 且裁剪不碰撤销历史。
    #[test]
    fn the_ui_action_log_is_a_bounded_ring() {
        let port = port();
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "动作日志容量夹具", vec![op])
            .expect("提交");

        for _ in 0..(ACTION_LOG_CAPACITY + 64) {
            assert_eq!(
                port.perform(UiAction::ToggleUndoTree),
                ActionOutcome::DisplayOnly
            );
        }
        let records = port.records();
        assert_eq!(
            records.len(),
            ACTION_LOG_CAPACITY,
            "动作日志不得超过固定容量"
        );
        assert!(
            records
                .iter()
                .all(|record| record.action == "toggle-undo-tree"),
            "裁剪必须从最旧一端丢，保留下来的应是最近的动作"
        );
        assert_eq!(
            port.last_record().expect("最近动作").action,
            "toggle-undo-tree"
        );

        // 日志裁剪不得动撤销历史：撤销仍然真的回退那次提交。
        let outcome = port.perform(UiAction::Undo);
        assert!(
            matches!(outcome, ActionOutcome::Changed { steps: 1, .. }),
            "动作日志裁剪后撤销语义必须不变: {outcome:?}"
        );
        assert_eq!(port.display().undoable, 0);
        assert_eq!(
            port.records().len(),
            ACTION_LOG_CAPACITY,
            "撤销只追加一条，仍在上限内"
        );

        port.clear_actions();
        assert!(port.records().is_empty(), "显式清空入口必须可用");
    }

    /// 判据 ⑨：多步撤销（时光机节点）一次真的回退多步。
    #[test]
    fn undo_many_steps_back_in_one_action() {
        let port = port();
        let pristine = port.fingerprint().expect("指纹");
        for step in 0..3_u8 {
            let op = {
                let fixture = undo_session::wiring_fixture(&port.project()).expect("夹具");
                let current = port
                    .project()
                    .clip_pool
                    .get(&fixture.clip_id)
                    .and_then(|entry| entry.content.notes())
                    .and_then(|notes| notes.get(&fixture.note_id))
                    .expect("音符")
                    .velocity;
                Op::ModifyNoteVelocity {
                    track_id: fixture.track_id,
                    clip_id: fixture.clip_id,
                    note_id: fixture.note_id,
                    old_vel: current,
                    new_vel: 30 + step,
                }
            };
            port.commit_ops(NOW + u64::from(step) + 1, "判据夹具", vec![op])
                .expect("提交");
        }
        assert_eq!(port.display().undoable, 3);
        let outcome = port.perform(UiAction::UndoMany(3));
        assert_eq!(
            outcome,
            ActionOutcome::Changed {
                steps: 3,
                undone_total: 3,
                op_kinds: vec!["Batch".to_owned(); 3],
            }
        );
        assert_eq!(port.fingerprint().expect("指纹"), pristine);
        let record = port.last_record().expect("日志");
        assert_eq!(record.undone_before, 0);
        assert_eq!(record.undone_after, 3);
        assert_eq!(record.undoable_after, 0);
    }

    /// 判据：键盘策略表 → 界面动作的映射（`Cmd+Z` / `Cmd+Shift+Z` / `Cmd+Shift+H`）。
    #[test]
    fn key_actions_map_to_the_undo_entry_points() {
        assert_eq!(dispatch_key(Action::Undo), Some(UiAction::Undo));
        assert_eq!(dispatch_key(Action::Redo), Some(UiAction::Redo));
        assert_eq!(
            dispatch_key(Action::OpenTimeMachine),
            Some(UiAction::OpenUndoTree)
        );
        for other in [Action::PlayPause, Action::Duplicate, Action::Cancel] {
            assert_eq!(dispatch_key(other), None, "{other:?} 与撤销无关");
        }
        // 映射出来的动作真的有效：`Cmd+Z` 的落点能改工程。
        let port = port();
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "判据夹具", vec![op])
            .expect("提交");
        let pristine = port.fingerprint().expect("指纹");
        port.perform(UiAction::Undo);
        assert_eq!(port.display().undone, 1);
        assert!(port.last_record().expect("日志").changed_project());
        let _ = pristine;
    }

    /// 判据 ⑬：动作日志是顺序累积的（同一端口上连按 `Cmd+Z` 逐步回退）。
    #[test]
    fn repeated_undo_actions_accumulate_in_the_log() {
        let port = port();
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "判据夹具", vec![op])
            .expect("提交");
        assert!(port.perform(UiAction::Undo).changed());
        assert!(matches!(
            port.perform(UiAction::Undo),
            ActionOutcome::Refused { .. }
        ));
        let records = port.records();
        assert_eq!(records.len(), 2);
        assert!(records[0].changed_project());
        assert!(!records[1].changed_project());
        assert_eq!(records[1].undone_before, 1, "第二次动作前已经撤了 1 步");
        assert_eq!(records[1].undone_after, 1);
    }

    /// 判据 ⑨：键盘那一跳接上策略表之后**真的**回退工程（`Cmd+Z` 整条链）。
    #[test]
    fn the_keyboard_chain_really_rolls_the_project_back() {
        let port = port();
        let pristine = port.fingerprint().expect("指纹");
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "判据夹具", vec![op])
            .expect("提交");
        assert_ne!(port.fingerprint().expect("指纹"), pristine);

        // 画布聚焦 + `Cmd+Z` ⇒ 真的撤一步。
        let canvas = InputContext::new(); // 启动态 = 画布聚焦、非合成态
        let outcome = perform_key(&port, &canvas, PhysicalKey::KeyZ, Modifiers::meta());
        assert_eq!(
            outcome,
            Some(ActionOutcome::Changed {
                steps: 1,
                undone_total: 1,
                op_kinds: vec!["Batch".to_owned()],
            })
        );
        assert_eq!(
            port.fingerprint().expect("指纹"),
            pristine,
            "工程真的回退了"
        );
        assert_eq!(port.last_record().expect("日志").action, "undo");

        // `Cmd+Shift+Z` ⇒ 重做回到编辑过的那一版。
        let outcome = perform_key(&port, &canvas, PhysicalKey::KeyZ, Modifiers::ctrl_shift());
        assert!(matches!(
            outcome,
            Some(ActionOutcome::Changed { steps: 1, .. })
        ));
        assert_ne!(
            port.fingerprint().expect("指纹"),
            pristine,
            "重做真的改回来了"
        );

        // `Cmd+Shift+H` ⇒ 打开时光机（只改界面运行态）。
        assert_eq!(
            perform_key(&port, &canvas, PhysicalKey::KeyH, Modifiers::ctrl_shift()),
            Some(ActionOutcome::DisplayOnly)
        );
        assert!(port.undo_tree_open());

        // 与撤销无关的单键 ⇒ 放行。
        assert_eq!(
            perform_key(&port, &canvas, PhysicalKey::Space, Modifiers::none()),
            None
        );
        // 文本输入框聚焦 + `Cmd+Z` ⇒ 策略表说 `PassThrough`（给文本框），因此这里放行。
        let mut composing = InputContext::new();
        composing.set_focus(crate::input::Focus::TextInput);
        assert_eq!(
            perform_key(&port, &composing, PhysicalKey::KeyZ, Modifiers::meta()),
            None,
            "文本框里的 Cmd+Z 必须留给文本框（[UI-A11Y-002]）"
        );
    }

    /// 判据（`N2` 裁决 (1)）：**逻辑键**那一跳也真的回退工程 —— 也就是 GUI 上的 `Cmd+Z`。
    ///
    /// 与上一条判据的关系：上一条证明物理码入口（无头端口）的整条链，这一条证明
    /// GUI 唯一拿得到的那套输入（逻辑键名 + 修饰位）落到**同一个** `UndoPort`。
    /// 两条都过 ⇒ "人按 `Cmd+Z` 与 AI 发工具调用改同一串字节"（D45）在两条入口上都成立。
    #[test]
    fn the_logical_key_chain_really_rolls_the_project_back() {
        let port = port();
        let pristine = port.fingerprint().expect("指纹");
        let op = fixture_op(&port);
        port.commit_ops(NOW + 1, "判据夹具", vec![op])
            .expect("提交");
        let edited = port.fingerprint().expect("指纹");
        assert_ne!(edited, pristine, "夹具必须真的改了工程");

        let canvas = InputContext::new(); // 启动态 = 画布聚焦、非合成态
        // GUI 上 `Cmd+Z` 的 `event.text` 是 `"z"`；macOS 上 Slint 把 `Cmd` 映射到
        // `KeyboardModifiers::control`，两条都由 `Modifiers::command()` 覆盖。
        let outcome = perform_logical_key(
            &port,
            &canvas,
            LogicalKey::Character('z'),
            Modifiers::meta(),
        );
        assert!(
            matches!(outcome, Some(ActionOutcome::Changed { steps: 1, .. })),
            "逻辑键 `Ctrl/Cmd+z` 必须真的撤销一步: {outcome:?}"
        );
        assert_eq!(
            port.fingerprint().expect("指纹"),
            pristine,
            "逻辑键路径必须真的把工程回退一版"
        );
        assert_eq!(port.last_record().expect("日志").action, "undo");

        // `Cmd+Shift+Z` ⇒ 重做（逻辑键 + `shift` 位）。
        let outcome = perform_logical_key(
            &port,
            &canvas,
            LogicalKey::Character('z'),
            Modifiers::ctrl_shift(),
        );
        assert!(matches!(
            outcome,
            Some(ActionOutcome::Changed { steps: 1, .. })
        ));
        assert_eq!(port.fingerprint().expect("指纹"), edited);

        // 与撤销无关的逻辑键仍走**同一**下发点（`SelectTool` 只报显示态，不改工程）。
        assert_eq!(
            perform_logical_key(
                &port,
                &canvas,
                LogicalKey::Character('3'),
                Modifiers::none()
            ),
            Some(ActionOutcome::DisplayOnly),
            "工具选择的逻辑键必须经唯一下发点落到端口（界面属性由宿主写）"
        );
        // 未绑定的逻辑键放行（不消费）。
        assert_eq!(
            perform_logical_key(
                &port,
                &canvas,
                LogicalKey::Character('q'),
                Modifiers::none()
            ),
            None
        );
        // 文本输入框聚焦 + `Cmd+Z` ⇒ 策略表说 `PassThrough`（留给文本框做文本撤销）。
        let mut text = InputContext::new();
        text.set_focus(crate::input::Focus::TextInput);
        assert_eq!(
            perform_logical_key(&port, &text, LogicalKey::Character('z'), Modifiers::meta()),
            None,
            "文本框里的 Cmd+Z 必须留给文本框（[UI-A11Y-002]）"
        );
    }

    /// 判据：会话态是从一份**全新的**会话开始的（打开边界在端口这一层也成立）。
    #[test]
    fn a_fresh_port_has_no_history() {
        let port = port();
        assert_eq!(port.display().undoable, 0);
        assert_eq!(port.display().undone, 0);
        assert!(!port.display().can_undo);
        assert_eq!(port.display().commit_count, 1, "只有一条根提交");
        // `UndoCursor` 的存在本身证明"游标是类型上不可序列化的会话态"。
        let cursor = UndoCursor::new();
        assert_eq!(cursor.undone(), 0);
        let _ = OpOrigin::UserUi;
    }
    /// T-FIX-2002226：`UndoMany(0)` 必须是空操作，不能撤掉一步。
    #[test]
    fn undo_many_zero_steps_is_a_noop() {
        let port = port();
        for step in 0..3_u8 {
            let op = {
                let fixture = undo_session::wiring_fixture(&port.project()).expect("夹具");
                let current = port
                    .project()
                    .clip_pool
                    .get(&fixture.clip_id)
                    .and_then(|entry| entry.content.notes())
                    .and_then(|notes| notes.get(&fixture.note_id))
                    .expect("音符")
                    .velocity;
                Op::ModifyNoteVelocity {
                    track_id: fixture.track_id,
                    clip_id: fixture.clip_id,
                    note_id: fixture.note_id,
                    old_vel: current,
                    new_vel: 30 + step,
                }
            };
            port.commit_ops(NOW + u64::from(step) + 1, "判据夹具", vec![op])
                .expect("提交");
        }
        let before = port.display();
        let before_fingerprint = port.fingerprint().expect("指纹");
        assert_eq!(before.undoable, 3);
        let outcome = port.perform(UiAction::UndoMany(0));
        assert_eq!(outcome, ActionOutcome::DisplayOnly, "0 步不得撤销");
        let after = port.display();
        assert_eq!(after.undone, before.undone, "撤销游标不动");
        assert_eq!(after.undoable, before.undoable, "可撤销步数不变");
        assert_eq!(
            port.fingerprint().expect("指纹"),
            before_fingerprint,
            "工程逐字不变"
        );
        assert_eq!(
            port.perform(UiAction::RedoMany(0)),
            ActionOutcome::DisplayOnly
        );
        assert_eq!(port.display().undone, before.undone);
    }
}
