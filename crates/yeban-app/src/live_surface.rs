//! **app 侧的接线点**：活的 `MainWindow` → `LivePort`（Tier-1 光栅化 + 运行时控件树）

/// `ElementRegistry` → `ControlTree` 的**唯一**实现（同一份文件被本机探针复用）。
#[path = "registry_tree.rs"]
mod registry_tree;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use registry_tree::control_tree_from_registry;

use slint::ComponentHandle as _;

use yeban_app::bridge::{BridgeError, ViewState};
use yeban_app::elements::ElementRegistry;
use yeban_app::engine_host::{
    EditMark, EngineHost, EngineHostError, HeartbeatReadings, PublishOutcome, SnapshotCounts,
};
use yeban_app::host;
use yeban_app::input::{Focus, InputContext, LogicalKey, Modifiers, PhysicalKey, Resolution};
#[cfg(feature = "in-process-mcp")]
use yeban_app::mcp_mount::ProjectAuthorityHandle;
use yeban_app::meters::MeterRuntime;
use yeban_app::save::{SaveError, save_archive_file, save_project_file};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::{ok_or_return, some_or_return};
use yeban_engine::meter::MeterCollector;
use yeban_model::{EntityId, YebanProjectV1};
use yeban_ui_mcp::ime::{ImeFocus, ImeState};
use yeban_ui_mcp::live::ControlPlane;
use yeban_ui_mcp::service::UiService;
use yeban_ui_mcp::surface::{
    AdminReport, PortAdapter, PreviewArguments, PreviewEffect, ReportValue, UiSurface,
};
use yeban_ui_test_port::port::{
    ChordKey, KeyChord, KeyChordModifiers, KeyCode, Permission, PointerButton, PortError,
    UiTestPort,
};
use yeban_ui_test_port::render::{LivePort, RenderError, Tier1Window};
use yeban_ui_test_port::tree::{ControlTree, TreeError};
use yeban_ui_test_port::{Rgb8Image, Size};

/// 真实执行面的类型：`LivePort<MainWindow>` + 「怎么拿像素」的**函数指针**。
pub type LiveSurface =
    PortAdapter<LivePort<MainWindow>, fn(&LivePort<MainWindow>) -> Result<Rgb8Image, PortError>>;

/// **唯一的**"从活窗口拿 Tier-1 像素"实现（`[MUST-GATE-015]`）。
fn capture_tier1(port: &LivePort<MainWindow>) -> Result<Rgb8Image, PortError> {
    port.window().capture().map_err(|error| PortError::Capture {
        message: error.to_string(),
    })
}

/// 装配一条真实执行面时的**可选项**。
#[derive(Debug, Clone)]
pub struct LiveWiringOptions {
    /// 端口三级权限（`[UI-MCP-001]`）。`into_control_plane` 的 `permission` 通常与它相同。
    pub permission: Permission,
    /// 底部控制台的初始 Tab（0 = 卷帘 / 1 = 调音台 / 2 = 设备链）。
    pub console_tab: i32,
    /// `ui/force_save` 的落点（`None` ⇒ 该动作如实报"未配置保存路径"）。
    pub save_path: Option<PathBuf>,
    /// `ui/reload_engine` 每次重建后推进的量子数。
    pub engine_quanta: u64,
    /// 键盘路径的撤销端口（`host::wire_keys` 的第三个参数）。
    pub undo: Option<Rc<yeban_app::undo::UndoPort>>,
    /// AI 提案抽屉的**来源**（[`host::wire_proposal_drawer`] 的第二个参数）。
    pub proposal_source: yeban_app::proposals::ProposalSource,
}

impl Default for LiveWiringOptions {
    fn default() -> Self {
        Self {
            permission: Permission::ReadOnly,
            console_tab: 0,
            save_path: None,
            engine_quanta: 8,
            undo: None,
            proposal_source: yeban_app::proposals::ProposalSource::none(),
        }
    }
}

/// **一次心跳的读数**（[`LiveUi::engine_heartbeat`] 的返回值）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineTick {
    /// 这一跳真的发布了新快照时是它的版本号；标记没变（或没有工程可投影）时是 `None`。
    pub published_revision: Option<u64>,
    /// ⭐ **这一跳发布失败**的错误原文（`#82` 修掉 `.ok()` 吞错）。
    pub publish_error: Option<String>,
    /// 回收读数（见 [`HeartbeatReadings`]）。
    pub readings: HeartbeatReadings,
}

/// 接线过程可能出的错（投影层 / 注册表适配 / Tier-1 渲染层 / 引擎宿主）。
#[derive(Debug)]
pub enum LiveWiringError {
    /// 工程投影失败（`[MODEL-AST-002]` 的投影层；溢出/非法拍号等）。
    Project(BridgeError),
    /// 语义注册表 → 控件树失败（角色取值或 ID 不在 `KNOWN_ROLES` / 格式非法）。
    Tree(TreeError),
    /// Tier-1 渲染 / 平台 / 组件构造失败。
    Render(RenderError),
    /// 直接抓帧失败（`[MUST-GATE-015]`：尺寸为零或全黑都算失败）。
    Capture(PortError),
    /// 引擎重建失败（`ui/reload_engine`；没有主总线 / 路由图成环 / 模型校验失败）。
    Engine(EngineHostError),
    /// 权威会话**没有活跃工程**（`yeban_close_project` 之后），因此没有可投影的东西。
    #[cfg(feature = "in-process-mcp")]
    NoActiveAuthorityProject,
}

impl core::fmt::Display for LiveWiringError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Project(error) => write!(f, "工程投影失败: {error}"),
            Self::Tree(error) => write!(f, "语义注册表适配失败: {error}"),
            Self::Render(error) => write!(f, "Tier-1 执行面装配失败: {error}"),
            Self::Capture(error) => write!(f, "Tier-1 抓帧失败: {error}"),
            Self::Engine(error) => write!(f, "引擎重建失败: {error}"),
            #[cfg(feature = "in-process-mcp")]
            Self::NoActiveAuthorityProject => {
                f.write_str("权威会话没有活跃工程（`yeban_close_project` 之后），没有可投影的东西")
            }
        }
    }
}

impl core::error::Error for LiveWiringError {}

impl From<BridgeError> for LiveWiringError {
    fn from(value: BridgeError) -> Self {
        Self::Project(value)
    }
}

impl From<TreeError> for LiveWiringError {
    fn from(value: TreeError) -> Self {
        Self::Tree(value)
    }
}

impl From<RenderError> for LiveWiringError {
    fn from(value: RenderError) -> Self {
        Self::Render(value)
    }
}

impl From<PortError> for LiveWiringError {
    fn from(value: PortError) -> Self {
        Self::Capture(value)
    }
}

impl From<EngineHostError> for LiveWiringError {
    fn from(value: EngineHostError) -> Self {
        Self::Engine(value)
    }
}

/// 一次**权威投影刷新**的读数（[`LiveUi::sync_authority`] 的返回值）。
#[cfg(feature = "in-process-mcp")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthoritySync {
    /// 权威的施加修订号没动 ⇒ 什么都没做（这是**常态**：只读调用不推进修订号）。
    Unchanged,
    /// 权威上有**新的**工程，已经重新投影并注入同一个活窗口。
    Reprojected {
        /// 刷新后权威的施加修订号。
        revision: u64,
    },
    /// 权威的会话**没有活跃工程** ⇒ 投影**不动**（界面保留最后一次投影）。
    NoActiveProject {
        /// 权威当前的施加修订号。
        revision: u64,
    },
}

/// **管理动作的真正落地 + 电平消费** —— 包住 `PortAdapter<LivePort<MainWindow>>`。
struct LiveAdminSurface {
    inner: LiveSurface,
    /// 活窗口的强引用（`clone_strong`）。改视图 / 注入电平 / 重抓树都走它。
    window: MainWindow,
    /// 静态语义注册表（动态区标记的来源，重抓树时要重新注入）。
    registry: ControlTree,
    /// 当前工程的**投影缓存**（与它的 `ViewState` 一起换）。
    project: YebanProjectV1,
    /// ⭐ `D-UI-31`：与 `D-UI-30` 对宿主做的那一跳**同款**形状 —— `Rc<RefCell<..>>`
    view: Rc<RefCell<ViewState>>,
    save_path: Option<PathBuf>,
    meters: MeterRuntime,
    /// ⭐ `D-UI-30`：与产品路径（[`host::ProductionLoop`]）与 `main.rs` 的走带**同款**形状
    engine: Rc<RefCell<EngineHost>>,
    engine_quanta: u64,
    save_epoch: u64,
    report: Option<AdminReport>,
    /// `[UI-A11Y-002]` 的 IME 状态机 —— **唯一**的一份（观测与按键预览共用它）。
    input: Rc<RefCell<InputContext>>,
    /// **唯一可变权威**的宿主句柄（`ROAD-M4-008` 选项 (a)）。
    #[cfg(feature = "in-process-mcp")]
    authority: Option<ProjectAuthorityHandle>,
    /// 已经把哪一版权威投影进来了（`sync_authority` 的比较基准）。
    #[cfg(feature = "in-process-mcp")]
    authority_revision: u64,
    /// 装配时交给键盘路径的撤销端口（[`LiveWiringOptions::undo`]）的**同一份** `Rc`。
    undo: Option<Rc<yeban_app::undo::UndoPort>>,
}

/// `yeban_app::input::Focus` → 线格式的 [`ImeFocus`]（**唯一**的映射点）。
const fn ime_focus_of(focus: Focus) -> ImeFocus {
    match focus {
        Focus::MainCanvas => ImeFocus::MainCanvas,
        Focus::TextInput => ImeFocus::TextInput,
        Focus::Other => ImeFocus::Other,
    }
}

/// `yeban_ui_test_port::port::KeyCode` → 状态机的物理键 + 修饰键。
fn physical_key_of(key: KeyCode) -> Option<(PhysicalKey, Modifiers)> {
    let bare = Modifiers::none();
    let mapped = match key {
        KeyCode::Tab => (PhysicalKey::Tab, bare),
        KeyCode::Escape => (PhysicalKey::Escape, bare),
        KeyCode::Return => (PhysicalKey::Enter, bare),
        KeyCode::Space => (PhysicalKey::Space, bare),
        KeyCode::Backspace => (PhysicalKey::Backspace, bare),
        KeyCode::ShiftEnter => (PhysicalKey::Enter, Modifiers::shift()),
        KeyCode::F2 => (PhysicalKey::F2, bare),
        KeyCode::F10 => (PhysicalKey::F10, bare),
        KeyCode::ShiftF10 => (PhysicalKey::F10, Modifiers::shift()),
        KeyCode::Delete => (PhysicalKey::Delete, bare),
        KeyCode::ArrowLeft => (PhysicalKey::LeftArrow, bare),
        KeyCode::ArrowRight => (PhysicalKey::RightArrow, bare),
        KeyCode::ArrowUp => (PhysicalKey::UpArrow, bare),
        KeyCode::ArrowDown => (PhysicalKey::DownArrow, bare),
        KeyCode::Character(ch) => match ch.to_ascii_lowercase() {
            'b' => (PhysicalKey::KeyB, bare),
            'z' => (PhysicalKey::KeyZ, bare),
            'h' => (PhysicalKey::KeyH, bare),
            'd' => (PhysicalKey::KeyD, bare),
            'm' => (PhysicalKey::KeyM, bare),
            's' => (PhysicalKey::KeyS, bare),
            '[' => (PhysicalKey::BracketLeft, bare),
            ']' => (PhysicalKey::BracketRight, bare),
            digit @ '1'..='5' => (PhysicalKey::Digit(digit as u8 - b'0'), bare),
            _ => return None,
        },
        KeyCode::Shift | KeyCode::Control | KeyCode::Alt | KeyCode::Meta => return None,
    };
    Some(mapped)
}

/// 一次注入按键的**只读处置结论**（`[UI-A11Y-002]`）。
fn key_resolution(state: &InputContext, key: KeyCode) -> &'static str {
    match physical_key_of(key) {
        Some((physical, modifiers)) => match state.resolve(physical, modifiers) {
            Resolution::ConsumedByIme => yeban_ui_mcp::ime::RESOLUTION_CONSUMED_BY_IME,
            Resolution::Action(_) => yeban_ui_mcp::ime::RESOLUTION_ACTION,
            Resolution::PassThrough => yeban_ui_mcp::ime::RESOLUTION_PASS_THROUGH,
        },
        None => yeban_ui_mcp::ime::RESOLUTION_PASS_THROUGH,
    }
}

/// 一次注入 chord 的**只读处置结论**（与 [`key_resolution`] 共用同一张策略表、
fn chord_resolution(state: &InputContext, chord: &KeyChord) -> &'static str {
    let Some(logical) = LogicalKey::from_text(&chord.text()) else {
        return yeban_ui_mcp::ime::RESOLUTION_PASS_THROUGH;
    };
    let flags = chord.modifiers;
    let modifiers = Modifiers {
        ctrl: flags.ctrl,
        shift: flags.shift,
        alt: flags.alt,
        meta: flags.meta,
    };
    match state.resolve_logical(logical, modifiers) {
        Resolution::ConsumedByIme => yeban_ui_mcp::ime::RESOLUTION_CONSUMED_BY_IME,
        Resolution::Action(_) => yeban_ui_mcp::ime::RESOLUTION_ACTION,
        Resolution::PassThrough => yeban_ui_mcp::ime::RESOLUTION_PASS_THROUGH,
    }
}

/// `track-{i}-header`（`[UI-TEST-001]` §12.2）→ 轨道身份（26 字符 `EntityId` 文本）。
fn track_id_of_header(element_id: &str, view: &ViewState) -> Option<String> {
    let index = element_id
        .strip_prefix("track-")?
        .strip_suffix("-header")?
        .parse::<usize>()
        .ok()?;
    view.tracks
        .get(index)
        .map(|track| track.id.clone())
        .filter(|id| !id.is_empty())
}

/// `ui/switch_main_view` 的视图名 → `arrangement-view` 布尔（**唯一**的映射点）。
fn arrangement_view_of(view: &str) -> Option<bool> {
    match view {
        "arrangement" => Some(true),
        "session" => Some(false),
        _ => None,
    }
}

impl LiveAdminSurface {
    /// 重抓运行时控件树（几何 / 可见性变了之后必须做，否则 `ui/tree` 还是旧的）。
    fn refresh_tree(&mut self) -> Result<usize, LiveWiringError> {
        Ok(self
            .inner
            .port_mut()
            .refresh_tree(Some(&self.registry))?
            .len())
    }

    /// 引擎重建（`ui/reload_engine`、`start_engine` 与 `apply_project` 共用同一条路径）。
    fn rebuild_engine(&mut self) -> Result<yeban_app::engine_host::EngineRebuild, LiveWiringError> {
        if let Some(undo) = self.undo.as_ref() {
            let port = Rc::clone(undo);
            self.engine
                .borrow_mut()
                .set_audio_asset_source(Box::new(move |hash| port.asset_bytes(hash)));
        }
        let rebuild = self
            .engine
            .borrow_mut()
            .reload(&self.project, self.engine_quanta)
            .map_err(LiveWiringError::from)?;
        let parked = self.engine.borrow_mut().stop_nonblocking();
        host::apply_transport(&self.window, parked);
        Ok(rebuild)
    }

    /// **编辑 ⇒ 发声**的一跳：按需增量发布快照 ＋ 回收（生产 60Hz 心跳的三步）。
    fn engine_tick(&mut self, mark: EditMark, project: Option<&YebanProjectV1>) -> EngineTick {
        let mut published_revision = None;
        let mut publish_error = None;
        let mut snapshot_metronome = None;
        let mut snapshot_metronome_volume = None;
        let readings = {
            let mut engine = self.engine.borrow_mut();
            if engine.has_engine()
                && engine.should_publish(mark)
                && let Some(project) = project
            {
                match engine.publish_project(project, mark) {
                    Ok(PublishOutcome::Published(revision)) => {
                        published_revision = Some(revision);
                        snapshot_metronome = Some(project.transport.metronome_enabled);
                        snapshot_metronome_volume = Some(project.transport.metronome_volume);
                    }
                    Ok(PublishOutcome::Deferred) => {}
                    Err(error) => {
                        eprintln!("[yeban-app] 快照发布失败（播放侧仍是上一版）: {error}");
                        publish_error = Some(error.to_string());
                    }
                }
            }
            engine.set_loop_plan(host::current_loop_plan(&self.window));
            engine.heartbeat()
        };
        host::apply_engine_error(
            &self.window,
            match (&publish_error, published_revision) {
                (Some(error), _) => host::EnginePublishOutcome::Failed(error),
                (None, Some(_)) => host::EnginePublishOutcome::Published,
                (None, None) => host::EnginePublishOutcome::Unchanged,
            },
        );
        host::apply_metronome_mirror(&self.window, snapshot_metronome, snapshot_metronome_volume);
        EngineTick {
            published_revision,
            publish_error,
            readings,
        }
    }

    /// 驱动音频侧 `quanta` 个量子（**不**排空退役队列）—— 设备回调那一侧的替身。
    fn drive_audio(&mut self, quanta: u64) -> u64 {
        self.engine.borrow_mut().drive_audio(quanta)
    }

    /// 一轮电平消费：**生产那一份**（[`host::pump_meters`]）＋ 重抓树。
    fn pump_meters(&mut self) -> host::MeterPump {
        let pump = {
            let view = self.view.borrow();
            host::pump_meters(&self.window, &mut self.meters, &view)
        };
        let _ = self.refresh_tree();
        pump
    }

    /// 换一个工程：投影 → 注入 → 换注册表 → 作废旧电平 → 重接走带 → （若引擎已起）换代 → 重抓树。
    fn apply_project(&mut self, project: &YebanProjectV1) -> Result<(), LiveWiringError> {
        let view = yeban_app::host::project_with_view_state(project, &self.window)?;
        let registry = control_tree_from_registry(&ElementRegistry::from_view(&view))?;
        host::apply_view(
            &self.window,
            &view,
            slint::ComponentHandle::window(&self.window).size().width as f32,
            0.0,
        );
        self.project = project.clone();
        *self.view.borrow_mut() = view;
        self.registry = registry;
        self.meters = MeterRuntime::empty();
        self.save_epoch = 0;
        self.report = None;
        host::wire_transport(
            &self.window,
            Rc::clone(&self.engine),
            Some(Rc::new(RefCell::new(project.clone()))),
            self.undo.clone(),
        );
        if self.engine.borrow().has_engine() {
            match self.rebuild_engine() {
                Ok(rebuild) => self.meters.adopt(rebuild.collector),
                Err(error) => {
                    let text = format!(
                        "界面已是新工程，但引擎换代失败（播放侧仍是上一版）：{error}。\
                         请打开「诊断」查看详情并重新打开工程；若仍失败，请换回上一个工程。"
                    );
                    host::apply_engine_error(
                        &self.window,
                        host::EnginePublishOutcome::Failed(&text),
                    );
                    self.window.set_toast_message(text.into());
                    self.window.set_toast_is_error(true);
                    self.window.set_show_floating_toast(true);
                    return Err(error);
                }
            }
        }
        self.pump_meters();
        Ok(())
    }

    /// 把这个执行面接到**唯一可变权威**上（`ROAD-M4-008` 选项 (a)）。
    #[cfg(feature = "in-process-mcp")]
    fn attach_authority(&mut self, authority: &ProjectAuthorityHandle) {
        self.authority = Some(authority.clone());
        self.authority_revision = authority.apply_revision();
    }

    /// 依**权威的施加修订号**刷新投影（`ROAD-M4-008` 选项 (a) 的刷新点）。
    #[cfg(feature = "in-process-mcp")]
    fn sync_authority(&mut self) -> Result<AuthoritySync, LiveWiringError> {
        let authority = some_or_return!(self.authority.clone(), Ok(AuthoritySync::Unchanged));
        let revision = authority.apply_revision();
        if revision == self.authority_revision {
            return Ok(AuthoritySync::Unchanged);
        }
        let project = some_or_return!(
            authority.project(),
            Ok(AuthoritySync::NoActiveProject { revision })
        );
        self.apply_project(&project)?;
        host::apply_proposal_drawer(
            &self.window,
            &yeban_app::proposals::ProposalSource::from_authority(&authority),
            host::DrawerIntent::default(),
        );
        self.authority_revision = revision;
        Ok(AuthoritySync::Reprojected { revision })
    }

    /// `ui/switch_main_view`：**真的**改 `MainWindow.arrangement-view` 并回读。
    fn apply_main_view(&mut self, view: &str) -> Result<(), PortError> {
        let Some(arrangement) = arrangement_view_of(view) else {
            return Err(PortError::Rejected {
                message: format!("未知主视图 `{view}`（合法值: arrangement, session）"),
            });
        };
        self.window.set_arrangement_view(arrangement);
        let nodes = self.refresh_tree().map_err(wiring_rejected)?;
        let read_back = self.window.get_arrangement_view();
        self.report = Some(AdminReport::new(
            "switch_main_view",
            vec![
                ("view", ReportValue::Text(view.to_owned())),
                ("arrangementView", ReportValue::Bool(read_back)),
                (
                    "consoleTab",
                    ReportValue::Int(i64::from(self.window.get_console_tab())),
                ),
                ("treeNodes", ReportValue::Uint(nodes as u64)),
            ],
        ));
        Ok(())
    }

    /// `ui/set_track_height`：**真的**改行高视图态并重新投影，回执里给出回读的几何。
    fn apply_track_height(&mut self, element_id: &str, height_px: u32) -> Result<(), PortError> {
        let track_id = {
            let view = self.view.borrow();
            track_id_of_header(element_id, &view)
        }
        .ok_or_else(|| PortError::UnknownElement {
            id: element_id.to_owned(),
        })?;
        let changed =
            yeban_app::host::set_track_height_override(&self.window, &track_id, height_px);
        let view = yeban_app::host::project_with_view_state(&self.project, &self.window).map_err(
            |error| PortError::Rejected {
                message: format!("轨道高度重投影失败: {error}"),
            },
        )?;
        let registry =
            control_tree_from_registry(&ElementRegistry::from_view(&view)).map_err(|error| {
                PortError::Rejected {
                    message: error.to_string(),
                }
            })?;
        let width = slint::ComponentHandle::window(&self.window).size().width as f32;
        let scroll_x = self.window.get_roll_scroll_x();
        host::apply_view(&self.window, &view, width, scroll_x);
        let drawn_px = view
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map_or(0.0_f32, |track| track.height);
        *self.view.borrow_mut() = view;
        self.registry = registry;
        self.pump_meters();
        self.report = Some(AdminReport::new(
            "set_track_height",
            vec![
                ("elementId", ReportValue::Text(element_id.to_owned())),
                ("trackId", ReportValue::Text(track_id)),
                ("heightPx", ReportValue::Uint(u64::from(height_px))),
                ("changed", ReportValue::Bool(changed)),
                ("drawnPx", ReportValue::Float(f64::from(drawn_px))),
            ],
        ));
        Ok(())
    }

    /// `ui/force_save`：**真的**写盘（临时文件 → `sync_all` → 原子重命名）。
    fn save_now(&mut self) -> Result<(), PortError> {
        let Some(path) = self.save_path.clone() else {
            return Err(PortError::Rejected {
                message: "未配置保存路径（`LiveWiringOptions::save_path`）；\
                          `ui/force_save` 不会假装写过一个不存在的文件"
                    .to_owned(),
            });
        };
        #[cfg(feature = "in-process-mcp")]
        if let Some(authority) = self.authority.as_ref() {
            let saved = authority.save_to(&path).map_err(|fault| PortError::Rejected {
                message: format!(
                    "权威会话拒绝保存（宿主保存动作与 `yeban_save_project` 同一个门）: {fault:?}"
                ),
            })?;
            self.save_epoch = self.save_epoch.saturating_add(1);
            let mut rows = vec![
                ("saveEpoch", ReportValue::Uint(self.save_epoch)),
                ("bytes", ReportValue::Uint(saved.bytes as u64)),
                ("writtenByAuthority", ReportValue::Bool(true)),
                ("assets", ReportValue::Uint(saved.assets as u64)),
                (
                    "historyCommits",
                    ReportValue::Uint(saved.history_commits as u64),
                ),
            ];
            if let Some(warning) = saved.durability_warning {
                rows.push(("durabilityWarning", ReportValue::Text(warning)));
            }
            self.report = Some(AdminReport::new("force_save", rows));
            return Ok(());
        }
        let from_port = self.undo.as_ref().and_then(|port| port.try_project());
        let (mut save_source, written_from_undo_port) = match from_port {
            Some(project) => {
                self.apply_project(&project).map_err(wiring_rejected)?;
                (project, true)
            }
            None => (self.project.clone(), false),
        };
        save_source.transport.playhead_ticks =
            Some(u64::try_from(self.window.get_playhead_ticks()).unwrap_or(0));
        let (saved, asset_count, embedded_count) = if let Some(port) = self.undo.as_ref() {
            let assets = port.assets();
            let asset_count = assets.len();
            let entries = port.embedded_presets();
            let embedded_table = if entries.is_empty() {
                std::collections::BTreeMap::new()
            } else {
                yeban_mcp::domain::preset::parse_embedded_presets(&entries).map_err(|fault| {
                    PortError::Rejected {
                        message: format!("保存被拒：解析工程内嵌预制失败: {fault:?}"),
                    }
                })?
            };
            let embedded_presets = yeban_mcp::domain::preset::collect_embedded_presets(
                &embedded_table,
                &save_source,
                true,
            )
            .map_err(|fault| PortError::Rejected {
                message: format!("保存被拒：收集内嵌用户预制失败: {fault:?}"),
            })?;
            let embedded_count = embedded_presets.len();
            let archive = yeban_model::container::ProjectArchive {
                project: save_source.clone(),
                history_dag: yeban_model::commit::encode_history_dag(&port.graph_arc()),
                proposals: port.proposals(),
                assets,
                embedded_presets,
                load_notes: Vec::new(),
            };
            (
                save_archive_file(&archive, &path),
                asset_count,
                embedded_count,
            )
        } else {
            (save_project_file(&save_source, &path), 0, 0)
        };
        let saved = saved.map_err(|error| match error {
            SaveError::Container(inner) => PortError::Rejected {
                message: format!("容器写出被拒绝: {inner}"),
            },
            other => PortError::Rejected {
                message: other.to_string(),
            },
        })?;
        self.save_epoch = self.save_epoch.saturating_add(1);
        self.report = Some(AdminReport::new(
            "force_save",
            vec![
                ("saveEpoch", ReportValue::Uint(self.save_epoch)),
                ("bytes", ReportValue::Uint(saved.bytes as u64)),
                ("writtenByAuthority", ReportValue::Bool(false)),
                (
                    "writtenFromUndoPort",
                    ReportValue::Bool(written_from_undo_port),
                ),
                ("assets", ReportValue::Uint(asset_count as u64)),
                ("embeddedPresets", ReportValue::Uint(embedded_count as u64)),
                (
                    "containerEntries",
                    ReportValue::Uint(2 + asset_count as u64),
                ),
            ],
        ));
        Ok(())
    }

    /// `saveFirst` 为真、而当前工程**没有落点**时的那一句话。
    fn no_save_target_for_open() -> PortError {
        PortError::Rejected {
            message: "`saveFirst` 为真但当前工程没有落点（`LiveWiringOptions::save_path`）\
                      ⇒ 拒绝静默丢弃；要丢弃就给 `saveFirst: false`"
                .to_owned(),
        }
    }

    /// `ui/open_project`：在**这个活窗口**上换一份当前工程（CLI `--open` 的控制面孪生）。
    fn open_project_now(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        #[cfg(feature = "in-process-mcp")]
        if self.authority.is_some() {
            return Err(PortError::Rejected {
                message: "本执行面的工程来自进程内控制面会话（唯一可变权威）⇒ `ui/open_project` \
                          不在这里换工程（宿主的写入口没有『打开工程』这一项）；\
                          请用领域 MCP 的 `yeban_close_project` / `yeban_open_project`"
                    .to_owned(),
            });
        }
        if self.undo.is_some() {
            return Err(PortError::Rejected {
                message: "本执行面挂着撤销端口（它自己持有一份工程）⇒ 在这里换工程会让它\
                          把旧工程写回引擎。「打开一个工程 = 新会话」只有启动装配那一条实现\
                          （`yeban_app::undo::open_undo_session`），本执行面换不了手里的端口 ⇒ \
                          如实拒绝，而不是换一半；测试装配请在启动时 `--open` 定死工程，\
                          没有撤销端口的装配（产品形态 `--enable-ui-mcp-http`）仍可在这里换工程"
                    .to_owned(),
            });
        }
        let project =
            yeban_app::open::open_project_file(path).map_err(|error| PortError::Rejected {
                message: format!("打开 `{path}` 失败（当前工程一位没动）: {error}"),
            })?;
        if save_first && self.save_path.is_none() {
            return Err(Self::no_save_target_for_open());
        }
        if save_first {
            self.save_now()?;
        }
        let project_dir = PathBuf::from(path)
            .parent()
            .map(std::path::Path::to_path_buf);
        self.engine
            .borrow_mut()
            .set_project_path(Some(PathBuf::from(path)));
        self.engine.borrow_mut().set_project_dir(project_dir);
        self.apply_project(&project).map_err(wiring_rejected)?;
        self.save_path = Some(PathBuf::from(path));
        let tracks = self.view.borrow().tracks.len() as u64;
        let rows = slint::Model::row_count(&self.window.get_track_names()) as u64;
        let meter_rows = slint::Model::row_count(&self.window.get_track_meter_levels()) as u64;
        self.report = Some(AdminReport::new(
            "open_project",
            vec![
                ("path", ReportValue::Text(path.to_owned())),
                ("savedFirst", ReportValue::Bool(save_first)),
                ("tracks", ReportValue::Uint(tracks)),
                ("rows", ReportValue::Uint(rows)),
                ("meterRows", ReportValue::Uint(meter_rows)),
                ("saveTarget", ReportValue::Text(path.to_owned())),
            ],
        ));
        Ok(())
    }

    /// `ui/reload_engine`：**真的**重建引擎（新快照 / 新队列 / 推 N 个量子）并交还消费端。
    fn reload_engine_now(&mut self) -> Result<(), PortError> {
        let rebuild = self.rebuild_engine().map_err(wiring_rejected)?;
        let yeban_app::engine_host::EngineRebuild {
            generation,
            revision,
            tracks,
            quanta,
            meter_bulk_publishes,
            meter_frames,
            collector,
            ..
        } = rebuild;
        self.meters.adopt(collector);
        let pump = self.pump_meters();
        let (visible_quantum, visible_nodes) = match &pump {
            host::MeterPump::Applied(snapshot) => {
                (snapshot.quantum.unwrap_or(0), snapshot.nodes_seen as u64)
            }
            host::MeterPump::NoEngine | host::MeterPump::LengthMismatch { .. } => (0, 0),
        };
        self.report = Some(AdminReport::new(
            "reload_engine",
            vec![
                ("generation", ReportValue::Uint(generation)),
                ("revision", ReportValue::Uint(revision)),
                ("tracks", ReportValue::Uint(tracks as u64)),
                ("quanta", ReportValue::Uint(quanta)),
                (
                    "meterBulkPublishes",
                    ReportValue::Uint(meter_bulk_publishes),
                ),
                ("meterFrames", ReportValue::Uint(meter_frames)),
                ("visibleQuantum", ReportValue::Uint(visible_quantum)),
                ("visibleNodes", ReportValue::Uint(visible_nodes)),
            ],
        ));
        Ok(())
    }
}

/// `LiveWiringError` → 端口错误（管理动作的失败路径）。
fn wiring_rejected(error: LiveWiringError) -> PortError {
    PortError::Rejected {
        message: error.to_string(),
    }
}

impl UiTestPort for LiveAdminSurface {
    fn permission(&self) -> Permission {
        self.inner.permission()
    }

    fn tree(&self) -> &ControlTree {
        self.inner.tree()
    }

    fn capture_png(&self) -> Result<Vec<u8>, PortError> {
        self.inner.capture_png()
    }

    fn read_property(&self, element_id: &str, name: &str) -> Result<String, PortError> {
        self.inner.read_property(element_id, name)
    }

    fn dispatch_pointer_down_impl(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
        button: PointerButton,
    ) -> Result<(), PortError> {
        self.inner
            .dispatch_pointer_down_impl(element_id, x_offset, y_offset, button)
    }

    fn dispatch_pointer_move_impl(&mut self, x: f64, y: f64) -> Result<(), PortError> {
        self.inner.dispatch_pointer_move_impl(x, y)
    }

    fn dispatch_pointer_up_impl(&mut self, button: PointerButton) -> Result<(), PortError> {
        self.inner.dispatch_pointer_up_impl(button)
    }

    fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError> {
        self.inner.dispatch_pointer_cancel_impl()
    }

    fn dispatch_wheel_impl(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), PortError> {
        self.inner.dispatch_wheel_impl(x, y, delta_x, delta_y)
    }

    fn dispatch_key_press_impl(
        &mut self,
        key: yeban_ui_test_port::port::KeyCode,
    ) -> Result<(), PortError> {
        self.inner.dispatch_key_press_impl(key)
    }

    fn dispatch_key_release_impl(
        &mut self,
        key: yeban_ui_test_port::port::KeyCode,
    ) -> Result<(), PortError> {
        self.inner.dispatch_key_release_impl(key)
    }

    fn type_char_impl(&mut self, text: &str) -> Result<(), PortError> {
        self.inner.type_char_impl(text)
    }

    /// `ui/dispatch_key_chord` 的**真实载体**（缺陷 `D-UI-3` 的修复落点）。
    fn dispatch_key_chord_impl(&mut self, chord: &KeyChord) -> Result<bool, PortError> {
        let modifiers = chord.modifiers;
        Ok(self.window.invoke_key_action(
            chord.text().into(),
            modifiers.shift,
            modifiers.ctrl,
            modifiers.alt,
            modifiers.meta,
        ))
    }

    fn switch_main_view_impl(&mut self, view: &str) -> Result<(), PortError> {
        self.apply_main_view(view)
    }

    fn force_save_impl(&mut self) -> Result<(), PortError> {
        self.save_now()
    }

    fn reload_engine_impl(&mut self) -> Result<(), PortError> {
        self.reload_engine_now()
    }

    /// `ui/set_track_height` 的**真实载体**（`ADR-0004` S1 的纵向入口）。
    fn set_track_height_impl(&mut self, element_id: &str, height_px: u32) -> Result<(), PortError> {
        self.apply_track_height(element_id, height_px)
    }

    /// `ui/open_project` 的**真实载体**（CLI `--open` 在控制面上的孪生）。
    fn open_project_impl(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        self.open_project_now(path, save_first)
    }
}

impl UiSurface for LiveAdminSurface {
    fn surface_name(&self) -> &'static str {
        self.inner.surface_name()
    }

    fn capture_image(&self) -> Result<Rgb8Image, PortError> {
        self.inner.capture_image()
    }

    /// 读方法在返回前调它：把控制面的运行时树**重抓到当下**（`ui/tree` / `ui/node` /
    fn refresh_runtime_tree(&mut self) -> Result<(), PortError> {
        self.refresh_tree().map(|_| ()).map_err(wiring_rejected)
    }

    fn take_admin_report(&mut self) -> Option<AdminReport> {
        self.report.take()
    }

    /// `[UI-A11Y-002]`：读的是 `LiveAdminSurface` 持有的**那一个** `InputContext`，
    fn ime_state(&self) -> Option<ImeState> {
        let input = self.input.borrow();
        Some(ImeState {
            composing: input.is_composing(),
            focus: ime_focus_of(input.focus()),
        })
    }

    /// `dryRun` 的只读影响预览（ADR-0001 **D48**）。
    fn preview_effect(
        &self,
        method: &str,
        arguments: &PreviewArguments,
    ) -> Result<Option<PreviewEffect>, PortError> {
        let effect = match method {
            yeban_ui_mcp::methods::METHOD_SWITCH_MAIN_VIEW => {
                let view = arguments.text("view").unwrap_or_default();
                let arrangement = some_or_return!(
                    arrangement_view_of(view),
                    Err(PortError::Rejected {
                        message: format!("未知主视图 `{view}`（合法值: arrangement, session）"),
                    })
                );
                PreviewEffect::new(vec![
                    ("view", ReportValue::Text(view.to_owned())),
                    ("arrangementView", ReportValue::Bool(arrangement)),
                    (
                        "currentArrangementView",
                        ReportValue::Bool(self.window.get_arrangement_view()),
                    ),
                ])
            }
            yeban_ui_mcp::methods::METHOD_FORCE_SAVE => {
                if self.save_path.is_none() {
                    return Err(PortError::Rejected {
                        message: "未配置保存路径（`LiveWiringOptions::save_path`）；\
                                  `ui/force_save` 不会假装写过一个不存在的文件"
                            .to_owned(),
                    });
                }
                PreviewEffect::new(vec![
                    (
                        "saveEpoch",
                        ReportValue::Uint(self.save_epoch.saturating_add(1)),
                    ),
                    ("containerEntries", ReportValue::Uint(2)),
                ])
            }
            yeban_ui_mcp::methods::METHOD_SET_TRACK_HEIGHT => {
                let element_id = arguments.text("elementId").unwrap_or_default();
                let (track_id, drawn_px) = {
                    let view = self.view.borrow();
                    let Some(track_id) = track_id_of_header(element_id, &view) else {
                        return Ok(None);
                    };
                    let drawn_px = view
                        .tracks
                        .iter()
                        .find(|track| track.id == track_id)
                        .map_or(0.0_f32, |track| track.height);
                    (track_id, drawn_px)
                };
                let layout = yeban_app::host::track_height_layout(&self.window);
                PreviewEffect::new(vec![
                    ("trackId", ReportValue::Text(track_id.clone())),
                    (
                        "currentBasePx",
                        ReportValue::Uint(u64::from(layout.base_px(&track_id))),
                    ),
                    ("currentDrawnPx", ReportValue::Float(f64::from(drawn_px))),
                    (
                        "requestedPx",
                        ReportValue::Uint(
                            arguments
                                .number("heightPx")
                                .and_then(|value| u64::try_from(value as i64).ok())
                                .unwrap_or(0),
                        ),
                    ),
                ])
            }
            yeban_ui_mcp::methods::METHOD_RELOAD_ENGINE => PreviewEffect::new(vec![
                (
                    "generation",
                    ReportValue::Uint(self.engine.borrow().generation().saturating_add(1)),
                ),
                ("quanta", ReportValue::Uint(self.engine_quanta)),
                (
                    "tracks",
                    ReportValue::Uint(self.view.borrow().tracks.len() as u64),
                ),
            ]),
            yeban_ui_mcp::methods::METHOD_OPEN_PROJECT => {
                let path = arguments.text("path").unwrap_or_default();
                let save_first = arguments.is_true("saveFirst").unwrap_or(true);
                if self.undo.is_some() {
                    return Err(PortError::Rejected {
                        message:
                            "本执行面挂着撤销端口（它自己持有一份工程）⇒ 在这里换工程会让它\
                                  把旧工程写回引擎。「打开一个工程 = 新会话」只有启动装配那一条实现\
                                  （`yeban_app::undo::open_undo_session`），本执行面换不了手里的端口 ⇒ \
                                  如实拒绝，而不是换一半；测试装配请在启动时 `--open` 定死工程，\
                                  没有撤销端口的装配（产品形态 `--enable-ui-mcp-http`）仍可在这里换工程"
                                .to_owned(),
                    });
                }
                #[cfg(feature = "in-process-mcp")]
                if self.authority.is_some() {
                    return Err(PortError::Rejected {
                        message:
                            "本执行面的工程来自进程内控制面会话（唯一可变权威）⇒ `ui/open_project` \
                                  不在这里换工程（宿主的写入口没有『打开工程』这一项）；\
                                  请用领域 MCP 的 `yeban_close_project` / `yeban_open_project`"
                                .to_owned(),
                    });
                }
                let opened = yeban_app::open::open_project_file(path).map_err(|error| {
                    PortError::Rejected {
                        message: format!("打开 `{path}` 失败（当前工程一位没动）: {error}"),
                    }
                })?;
                let opened_tracks = ViewState::from_project(&opened)
                    .map(|view| view.tracks.len() as u64)
                    .map_err(|error| PortError::Rejected {
                        message: format!("`{path}` 投影失败: {error}"),
                    })?;
                if save_first && self.save_path.is_none() {
                    return Err(Self::no_save_target_for_open());
                }
                PreviewEffect::new(vec![
                    ("path", ReportValue::Text(path.to_owned())),
                    ("saveFirst", ReportValue::Bool(save_first)),
                    (
                        "currentTracks",
                        ReportValue::Uint(self.view.borrow().tracks.len() as u64),
                    ),
                    ("openedTracks", ReportValue::Uint(opened_tracks)),
                    (
                        "currentSaveTarget",
                        ReportValue::Text(
                            self.save_path
                                .as_ref()
                                .map_or_else(String::new, |target| target.display().to_string()),
                        ),
                    ),
                ])
            }
            yeban_ui_mcp::methods::METHOD_DISPATCH_KEY_PRESS => {
                let raw = arguments.text("keyCode").unwrap_or_default();
                let key = ok_or_return!(KeyCode::parse(raw), Ok(None));
                let input = self.input.borrow();
                PreviewEffect::new(vec![
                    ("keyCode", ReportValue::Text(key.as_str())),
                    ("isComposing", ReportValue::Bool(input.is_composing())),
                    (
                        "focus",
                        ReportValue::Text(ime_focus_of(input.focus()).as_str().to_owned()),
                    ),
                    (
                        "resolution",
                        ReportValue::Text(key_resolution(&input, key).to_owned()),
                    ),
                ])
            }
            yeban_ui_mcp::methods::METHOD_DISPATCH_KEY_CHORD => {
                let raw = arguments.text("keyName").unwrap_or_default();
                let key = ok_or_return!(ChordKey::parse(raw), Ok(None));
                let chord = KeyChord::new(
                    key,
                    KeyChordModifiers {
                        shift: arguments.is_true("shift").unwrap_or(false),
                        ctrl: arguments.is_true("ctrl").unwrap_or(false),
                        alt: arguments.is_true("alt").unwrap_or(false),
                        meta: arguments.is_true("meta").unwrap_or(false),
                    },
                );
                let input = self.input.borrow();
                PreviewEffect::new(vec![
                    ("chord", ReportValue::Text(chord.name())),
                    ("isComposing", ReportValue::Bool(input.is_composing())),
                    (
                        "focus",
                        ReportValue::Text(ime_focus_of(input.focus()).as_str().to_owned()),
                    ),
                    (
                        "resolution",
                        ReportValue::Text(chord_resolution(&input, &chord).to_owned()),
                    ),
                ])
            }
            _ => return Ok(None),
        };
        Ok(Some(effect))
    }
}

/// 装配好的**真实界面 + 真实执行面**。
pub struct LiveUi {
    /// 装配时**直接**从活窗口抓的一帧。
    pub reference: Rgb8Image,
    /// 真实执行面（活窗口 + Tier-1 抓帧 + 三个管理动作），已经过 `PortAdapter` 与
    surface: LiveAdminSurface,
    /// 外壳场景（会话运行态占位 + 视口尺寸），构造窗口时用过的那一份。
    pub scene: DemoScene,
}

impl LiveUi {
    /// 把执行面装成控制面（`ui/*` 方法）。`permission` 同时决定
    #[must_use]
    pub fn into_control_plane(self, permission: Permission) -> LiveControlPlane {
        let view = self.surface.view.borrow().clone();
        let registry = self.surface.registry.clone();
        let window = self.surface.inner.port().window().clone();
        let plane = match permission {
            Permission::ReadOnly => ControlPlane::read_only(Box::new(self.surface)),
            Permission::Interactive => ControlPlane::interactive_for_tests(Box::new(self.surface)),
            Permission::Administrative => {
                ControlPlane::administrative_for_tests(Box::new(self.surface))
            }
        };
        LiveControlPlane {
            plane,
            view,
            registry,
            scene: self.scene,
            reference: self.reference,
            window,
        }
    }

    /// **生产模式**的控制面（`--enable-ui-mcp-http` 的**产品形态**）。
    #[must_use]
    pub fn into_production_control_plane(self, permission: Permission) -> LiveControlPlane {
        let view = self.surface.view.borrow().clone();
        let registry = self.surface.registry.clone();
        let window = self.surface.inner.port().window().clone();
        let plane = ControlPlane::production(permission, Box::new(self.surface));
        LiveControlPlane {
            plane,
            view,
            registry,
            scene: self.scene,
            reference: self.reference,
            window,
        }
    }

    /// 当前运行时控件树的一份快照（**就是** `ui/tree` 会服务的那棵树，同一对象克隆）。
    #[must_use]
    pub fn tree_snapshot(&self) -> ControlTree {
        self.surface.inner.tree().clone()
    }

    /// 把指针移到某个运行时控件的包围盒中心（真实命中测试，不是直接改属性）。
    pub fn hover_element(&mut self, element_id: &str) -> Result<(), PortError> {
        self.surface.refresh_tree().map_err(wiring_rejected)?;
        let bounds = self
            .surface
            .inner
            .tree()
            .find_by_id(element_id)
            .ok_or_else(|| PortError::UnknownElement {
                id: element_id.to_owned(),
            })?
            .bounds
            .ok_or_else(|| PortError::MissingGeometry {
                id: element_id.to_owned(),
            })?;
        let x = f64::from(bounds.x) + f64::from(bounds.width) / 2.0;
        let y = f64::from(bounds.y) + f64::from(bounds.height) / 2.0;
        self.surface.inner.dispatch_pointer_move(x, y)
    }

    /// 直接从活窗口抓一帧（`[MUST-GATE-015]` 的 Tier-1 路径）。
    pub fn capture(&self) -> Result<Rgb8Image, PortError> {
        self.surface.capture_image()
    }

    /// 这个活窗口**已经真的光栅化过**的帧数（**探针**，见 [`Tier1Window::rendered_frames`]）。
    #[must_use]
    pub fn rendered_frames(&self) -> usize {
        self.surface.inner.port().window().rendered_frames()
    }

    /// 采纳一条新的电平队列（测试注入 / 引擎换代）。
    pub fn adopt_meter_collector(&mut self, collector: MeterCollector) {
        self.surface.meters.adopt(collector);
    }

    /// 一轮电平消费（60Hz 定时器腿）：**生产那一份**（`host::pump_meters`）＋ 重抓树。
    pub fn pump_meters(&mut self) -> host::MeterPump {
        self.surface.pump_meters()
    }

    /// **起一代引擎**：与 `ui/reload_engine` **同一条路径**（`EngineHost::reload`），
    pub fn start_engine(&mut self) -> Result<(), LiveWiringError> {
        let rebuild = self.surface.rebuild_engine()?;
        self.surface.meters.adopt(rebuild.collector);
        Ok(())
    }

    /// **生产心跳的一跳**（`src/main.rs` 的 60Hz 定时器调用序列的逐字复制）：
    pub fn engine_heartbeat(
        &mut self,
        mark: EditMark,
        project: Option<&YebanProjectV1>,
    ) -> EngineTick {
        self.surface.engine_tick(mark, project)
    }

    /// 驱动音频侧 `quanta` 个量子（**不**排空退役队列）—— 设备回调那一侧的替身。
    pub fn drive_audio(&mut self, quanta: u64) -> u64 {
        self.surface.drive_audio(quanta)
    }

    /// 当前快照槽的计数（判据读 `published` / `pending_len` / `pruned`；没有引擎时 `None`）。
    #[must_use]
    pub fn engine_snapshot_counts(&self) -> Option<SnapshotCounts> {
        self.surface.engine.borrow().snapshot_counts()
    }

    /// 当前引擎快照里某轨的音量（**dB**，f32）—— 判据读回的"那一个字面字段"。
    #[must_use]
    pub fn engine_track_volume_db(&self, track_id: &EntityId) -> Option<f32> {
        self.surface
            .engine
            .borrow()
            .current_snapshot()?
            .track(track_id)
            .map(|params| params.volume_db())
    }

    /// ⭐ 当前引擎快照里的**节拍器开关** —— `transport.metronome_enabled` 在**投影期**写进
    #[allow(dead_code)]
    #[must_use]
    pub fn engine_metronome_enabled(&self) -> Option<bool> {
        Some(
            self.surface
                .engine
                .borrow()
                .current_snapshot()?
                .metronome_enabled(),
        )
    }

    /// ⭐ 音频读路径累计发出的**节拍器咔哒**数（`EngineStats::metronome_clicks`）。
    #[allow(dead_code)]
    #[must_use]
    pub fn engine_metronome_clicks(&self) -> Option<u64> {
        self.surface
            .engine
            .borrow()
            .engine_stats()
            .map(|stats| stats.metronome_clicks)
    }

    /// ⭐ 装配**这一条走带**是否在跑 —— 读的是 `EngineHost::transport()`（RT→控制侧的
    #[allow(dead_code)]
    #[must_use]
    pub fn engine_transport_running(&self) -> bool {
        self.surface.engine.borrow().transport().state.is_running()
    }

    /// ⭐ **T-FIX-2005315**：宿主当前循环计划（`enabled` / `start_tick` / `end_tick`）。
    #[allow(dead_code)]
    #[must_use]
    pub fn engine_loop_plan(&self) -> yeban_app::engine_host::LoopPlan {
        self.surface.engine.borrow().loop_plan()
    }

    /// ⭐ 装配这一条走带**累计被应用**的命令条数（`TransportReading::commands_applied`）。
    #[allow(dead_code)]
    #[must_use]
    pub fn engine_transport_commands_applied(&self) -> u64 {
        self.surface.engine.borrow().transport().commands_applied
    }

    /// ⭐ 装配这一条走带的**绝对位置**（单位：tick，960 PPQ；读 `TransportReading`）。
    #[allow(dead_code)]
    #[must_use]
    pub fn engine_transport_position_ticks(&self) -> u64 {
        self.surface.engine.borrow().transport().position_ticks
    }

    /// ⭐ 装配**那一格活投影**里的「当前场景」名（没有启动过场景 ⇒ `None`）。
    #[allow(dead_code)]
    #[must_use]
    pub fn view_current_scene_name(&self) -> Option<String> {
        self.surface
            .view
            .borrow()
            .current_scene
            .as_ref()
            .map(|scene| scene.name.clone())
    }

    /// ⭐ 活投影里第 `index` 个**段落**的起点 tick（下标越界 ⇒ `None`，不猜）。
    #[allow(dead_code)]
    #[must_use]
    pub fn view_section_start_tick(&self, index: usize) -> Option<u64> {
        self.surface
            .view
            .borrow()
            .sections
            .get(index)
            .map(|section| section.start_tick)
    }

    /// ⭐ 活投影里第 `index` 个**场景**的名字（下标越界 ⇒ `None`）。
    #[allow(dead_code)]
    #[must_use]
    pub fn view_scene_name(&self, index: usize) -> Option<String> {
        self.surface
            .view
            .borrow()
            .scenes
            .get(index)
            .map(|scene| scene.name.clone())
    }

    /// 音频读路径累计换过多少次快照（`SnapshotReader::begin_block` 里的计数）。
    #[must_use]
    pub fn engine_snapshot_switches(&self) -> Option<u64> {
        self.surface
            .engine
            .borrow()
            .engine_stats()
            .map(|stats| stats.snapshot_switches)
    }

    /// ⭐ 当前引擎快照里某轨的**摊平 SFZ 读数**：`(区域数, 内存字节数, 缺样本路径)`。
    #[must_use]
    pub fn engine_sfz_plan_readings(
        &self,
        track_id: &EntityId,
    ) -> Option<(usize, usize, Vec<String>)> {
        let snapshot = self.surface.engine.borrow().current_snapshot()?;
        let prepared = snapshot.sfz_plan(track_id)?.prepared();
        Some((
            prepared.region_count(),
            prepared.memory_bytes(),
            prepared.missing_sample_paths().to_vec(),
        ))
    }

    /// ⭐ 当前引擎快照里**待摊平**（只带路径、还没读盘）的条数。
    #[must_use]
    pub fn engine_sfz_pending_len(&self) -> Option<usize> {
        Some(
            self.surface
                .engine
                .borrow()
                .current_snapshot()?
                .sfz_pending()
                .len(),
        )
    }

    /// 换一个工程（同一个活窗口上的重新投影 + 重新注入）。
    pub fn apply_project(&mut self, project: &YebanProjectV1) -> Result<(), LiveWiringError> {
        self.surface.apply_project(project)
    }

    /// **依唯一可变权威刷新投影**（`ROAD-M4-008` 选项 (a)）。
    #[cfg(feature = "in-process-mcp")]
    pub fn sync_authority(&mut self) -> Result<AuthoritySync, LiveWiringError> {
        self.surface.sync_authority()
    }

    /// `[UI-A11Y-002]` 的 IME 状态机句柄 —— **唯一**的那一份（与执行面的观测位、
    #[must_use]
    pub fn input_context(&self) -> Rc<RefCell<InputContext>> {
        Rc::clone(&self.surface.input)
    }

    /// 活窗口句柄（共享，不是复制：`LiveAdminSurface.window` 是 `clone_strong` 的同一份）。
    #[must_use]
    pub fn ui(&self) -> &MainWindow {
        &self.surface.window
    }

    /// 在真实执行面上注入一次按键（`[UI-TEST-002]` §12.4 的 `ui/dispatch_key_press` **本体**）。
    pub fn dispatch_key_press(
        &mut self,
        key: yeban_ui_test_port::port::KeyCode,
    ) -> Result<(), PortError> {
        self.surface.inner.dispatch_key_press(key)
    }

    /// 在**这个活窗口**上按一次控件（重抓树 → 指针按下 → 松开）。
    pub fn click_element(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
    ) -> Result<(), PortError> {
        self.surface.refresh_tree().map_err(wiring_rejected)?;
        self.surface.inner.dispatch_pointer_down(
            element_id,
            x_offset,
            y_offset,
            PointerButton::Left,
        )?;
        self.surface.inner.dispatch_pointer_up(PointerButton::Left)
    }

    /// 在这个活窗口上注入一次组合键（`ui/dispatch_key_chord` 的**本体**，缺陷 `D-UI-3`）。
    #[allow(dead_code)]
    pub fn dispatch_key_chord(
        &mut self,
        chord: &yeban_ui_test_port::port::KeyChord,
    ) -> Result<bool, PortError> {
        self.surface.dispatch_key_chord(chord)
    }

    /// 在**这个活窗口**上换一份当前工程（`ui/open_project` 的**本体**，CLI `--open` 的孪生）。
    pub fn open_project(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        UiTestPort::open_project(&mut self.surface, path, save_first)
    }

    /// ⭐ **① 打开工程 —— 原生对话框那一条入口**（任务单 `#86` 乙）。
    #[allow(dead_code)]
    pub fn open_project_via_picker(
        &mut self,
        picker: &dyn yeban_app::file_picker::FilePicker,
        save_first: bool,
    ) -> Result<OpenViaPicker, PortError> {
        let request = yeban_app::file_picker::PickerRequest::open(
            yeban_app::file_picker::PickerTitle::OpenProject.text(),
        )
        .with_extensions(["yeban"]);
        let path = some_or_return!(picker.choose_open(&request), Ok(OpenViaPicker::Cancelled));
        let text = path.to_string_lossy().into_owned();
        self.open_project(&text, save_first)?;
        Ok(OpenViaPicker::Opened { path })
    }
}

/// [`LiveUi::open_project_via_picker`] 的**两种成功结局**（取消不是错误）。
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenViaPicker {
    /// 用户取消（或没有对话框可用）⇒ 调用方**什么都不做**。
    Cancelled,
    /// 对话框给了路径，且工程已经真的换过了。
    Opened {
        /// 对话框给出的那个路径（**未**做任何改写 —— 本层不加后缀、不规范化）。
        path: std::path::PathBuf,
    },
}

/// 控制面 + 装配时留下的证据（判据用）。
pub struct LiveControlPlane {
    plane: ControlPlane,
    view: ViewState,
    registry: ControlTree,
    scene: DemoScene,
    reference: Rgb8Image,
    /// 活窗口的句柄（`Rc` **共享**，不是第二份窗口状态）。
    window: Tier1Window,
}

impl LiveControlPlane {
    /// 借出控制面（发 `ui/*` 调用）。
    pub fn plane(&mut self) -> &mut ControlPlane {
        &mut self.plane
    }

    /// 从**同一个**活窗口抓一帧（`Tier1Window` 是共享句柄，不会造出第二份窗口状态）。
    #[allow(dead_code)] // `#[path]` 装进多个测试目标：不是每个目标都用它（模块头同款）。
    pub fn capture(&self) -> Result<Rgb8Image, PortError> {
        self.window.capture().map_err(|err| PortError::Capture {
            message: err.to_string(),
        })
    }

    /// 这个活窗口**已经真的光栅化过**的帧数（**探针**，见 [`Tier1Window::rendered_frames`]）。
    #[must_use]
    pub fn rendered_frames(&self) -> usize {
        self.window.rendered_frames()
    }

    /// **取走服务本体**（`--enable-ui-mcp-http` 的环回传输按值持有它：
    #[must_use]
    pub fn into_service(self) -> UiService {
        self.plane.into_service()
    }

    /// 投影出来的视图状态。
    #[must_use]
    pub fn view(&self) -> &ViewState {
        &self.view
    }

    /// 静态注册表。
    #[must_use]
    pub fn registry(&self) -> &ControlTree {
        &self.registry
    }

    /// 装配时直接抓的那一帧。
    #[must_use]
    pub fn reference(&self) -> &Rgb8Image {
        &self.reference
    }

    /// 视口尺寸（`[MUST-GATE-015]` 的"尺寸正确"要对的数）。
    #[must_use]
    pub fn viewport(&self) -> Size {
        Size::new(self.scene.viewport_width, self.scene.viewport_height)
    }
}

/// 以 `project` 为唯一数据源，在**真实界面**上装配一条控制面（默认形态）。
pub fn build_live_ui(
    project: &YebanProjectV1,
    permission: Permission,
) -> Result<LiveUi, LiveWiringError> {
    build_live_ui_with(
        project,
        &LiveWiringOptions {
            permission,
            ..LiveWiringOptions::default()
        },
    )
}

/// **以进程内控制面会话为唯一可变权威**装配真实界面（`ROAD-M4-008` 选项 (a)）。
#[cfg(feature = "in-process-mcp")]
pub fn build_live_ui_from_authority(
    authority: &ProjectAuthorityHandle,
    permission: Permission,
) -> Result<LiveUi, LiveWiringError> {
    build_live_ui_from_authority_with(
        authority,
        &LiveWiringOptions {
            permission,
            ..LiveWiringOptions::default()
        },
    )
}

/// 同 [`build_live_ui_from_authority`]，但显式给出全部装配选项（控制台 Tab / 保存路径 /
#[cfg(feature = "in-process-mcp")]
pub fn build_live_ui_from_authority_with(
    authority: &ProjectAuthorityHandle,
    options: &LiveWiringOptions,
) -> Result<LiveUi, LiveWiringError> {
    let project = authority
        .project()
        .ok_or(LiveWiringError::NoActiveAuthorityProject)?;
    let options = LiveWiringOptions {
        proposal_source: yeban_app::proposals::ProposalSource::from_authority(authority),
        ..options.clone()
    };
    let mut ui = build_live_ui_with(&project, &options)?;
    ui.surface.attach_authority(authority);
    Ok(ui)
}

/// 同 [`build_live_ui`]，但显式给出全部装配选项（控制台 Tab / 保存路径 / 量子数）。
pub fn build_live_ui_with(
    project: &YebanProjectV1,
    options: &LiveWiringOptions,
) -> Result<LiveUi, LiveWiringError> {
    let view = ViewState::from_project(project)?;
    let live_view = Rc::new(RefCell::new(view.clone()));
    let branch_label = options
        .undo
        .as_ref()
        .map(|port| port.display().branch_label().to_owned())
        .unwrap_or_else(|| yeban_app::undo::undo_session::NO_BRANCH_LABEL.to_owned());
    let scene = DemoScene::from_view_with_session(&view, 0, &branch_label);
    let size = Size::new(scene.viewport_width, scene.viewport_height);
    let registry = control_tree_from_registry(&ElementRegistry::from_view(&view))?;
    let console_tab = options.console_tab;
    let port = LivePort::new(size, options.permission, Some(&registry), || {
        host::build_main_window_with_console_tab(&view, &scene, console_tab)
    })?;
    let _ = capture_tier1(&port)?;
    host::apply_view(
        port.ui(),
        &view,
        f32::from(u16::try_from(size.width).unwrap_or(u16::MAX)),
        0.0,
    );
    let reference = capture_tier1(&port)?;
    let window = port.ui().clone_strong();
    let capture: fn(&LivePort<MainWindow>) -> Result<Rgb8Image, PortError> = capture_tier1;
    let surface: LiveSurface = PortAdapter::new(port, "tier1-live-port", capture);
    let input = Rc::new(RefCell::new(InputContext::new()));
    host::wire_input(&window, Rc::clone(&input));
    host::wire_keys(&window, Rc::clone(&input), options.undo.clone(), None, None);
    host::wire_tool_select(&window, options.undo.clone());
    host::wire_roll_grid(&window);
    host::wire_view_callbacks(&window);
    host::wire_sidebar_contents(&window, Rc::clone(&live_view));
    host::wire_proposal_drawer(&window, options.proposal_source.clone());
    host::wire_clip_scope(&window, Rc::clone(&live_view), options.undo.clone());
    if let Some(undo) = options.undo.as_ref() {
        host::wire_mixer_edit(&window, undo);
        host::wire_meter_over_clear(&window);
        host::wire_device_rack(&window, undo);
        host::wire_send_strip(&window, undo);
        host::wire_macro_panel(&window, undo);
        host::wire_bpm_commit(&window, undo);
        host::wire_track_strip(&window, undo);
        host::wire_asset_pool_placement(&window, Rc::clone(undo));
        host::wire_clip_create(&window, undo);
        host::wire_roll_edit(&window, undo);
        host::wire_clip_drag(&window, undo);
        host::wire_clip_fade(&window, undo);
        host::wire_clip_audio_transform(&window, undo);
        host::wire_clip_loop(&window, undo);
        host::wire_automation_lane_add_point(&window, undo);
        host::wire_track_select(&window, undo);
        host::wire_track_rename(&window, undo);
        host::wire_clip_rename(&window, undo);
        host::wire_track_arm(&window);
        host::wire_automation_lane_click(&window, undo);
        host::wire_automation_lane_delete(&window, undo);
        host::wire_zoom_controls(&window, undo);
        host::wire_track_reorder(&window, undo);
        host::wire_arrangement_wheel(&window, undo);
        host::wire_arrangement_scroll_y(&window, undo);
        host::wire_arrangement_hscroll(&window, undo);
        host::wire_track_height_drag(&window, undo);
        host::wire_undo(&window, undo);
    }
    host::wire_module_actions_for_project(
        &window,
        options.undo.clone(),
        options.save_path.as_deref().and_then(|path| path.parent()),
        Rc::new(yeban_app::file_picker::NoPicker),
    );
    host::wire_humanize_dialog(&window, options.undo.clone());
    host::wire_drum_gen_dialog(&window, options.undo.clone());
    host::wire_sound_library_dialog(&window);
    host::wire_export_wav_browse(&window, std::rc::Rc::new(yeban_app::file_picker::NoPicker));
    let project_rc = Rc::new(RefCell::new(project.clone()));
    host::wire_save(
        &window,
        host::SaveStatus {
            target: options.save_path.clone(),
            project: Rc::clone(&project_rc),
        },
        options.undo.clone(),
        std::rc::Rc::new(yeban_app::file_picker::NoPicker),
        None,
    );
    let engine: Rc<RefCell<EngineHost>> = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_transport(
        &window,
        Rc::clone(&engine),
        Some(Rc::clone(&project_rc)),
        options.undo.clone(),
    );
    host::wire_audition_toggle(&window, Rc::clone(&engine), options.proposal_source.clone());
    host::wire_ruler_seek(&window, Rc::clone(&engine), Rc::clone(&live_view));
    host::wire_section_seek(&window, Rc::clone(&engine), Rc::clone(&live_view));
    host::wire_scene_launch(&window, Rc::clone(&engine), Rc::clone(&live_view));
    host::wire_clip_launch(&window, Rc::clone(&engine), Rc::clone(&live_view));
    if let Some(undo) = options.undo.clone() {
        host::wire_aether_actions(
            &window,
            undo,
            Rc::clone(&engine),
            Rc::clone(&live_view),
            Rc::new(yeban_app::file_picker::NoPicker),
        );
    }
    let admin = LiveAdminSurface {
        inner: surface,
        window,
        registry,
        project: project.clone(),
        view: live_view,
        save_path: options.save_path.clone(),
        meters: MeterRuntime::empty(),
        engine,
        engine_quanta: options.engine_quanta,
        save_epoch: 0,
        report: None,
        input,
        #[cfg(feature = "in-process-mcp")]
        authority: None,
        #[cfg(feature = "in-process-mcp")]
        authority_revision: 0,
        undo: options.undo.clone(),
    };
    let project_dir = admin
        .save_path
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_path_buf);
    admin
        .engine
        .borrow_mut()
        .set_project_path(admin.save_path.clone());
    admin.engine.borrow_mut().set_project_dir(project_dir);
    Ok(LiveUi {
        reference,
        surface: admin,
        scene,
    })
}
