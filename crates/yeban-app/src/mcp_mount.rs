//! **形态 A 的运行态挂载**（`[ROAD-M4-001]`）：`yeban-app` 进程内托管领域 MCP

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write as _;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use yeban_mcp::Dispatcher;
use yeban_mcp::domain::engine_state::{EngineReadings, PdcReadings};
use yeban_mcp::domain::error::Fault;
use yeban_mcp::domain::scene_launch::SceneLaunchRequest as McpSceneLaunchRequest;
use yeban_mcp::domain::store::{self, AcquiredLock, LockMode};
use yeban_mcp::domain::{Domain, HostAction, HostOutcome, HostSaveOutcome};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet, TokenFile};
use yeban_mcp::transport::http::{HttpError, HttpServer, MCP_PATH, ProjectRevisionSink};
use yeban_mcp::transport::{HttpStartup, TransportError, plan_http_startup};
use yeban_mcp::undo_session::UndoDisplay;
use yeban_model::{AssetHash, CommitGraph, YebanProjectV1};

use crate::engine_host::{EngineHost, SceneLaunchRequest as EngineSceneLaunchRequest};
use yeban_engine::transport::{TransportReading, TransportState};
use yeban_mcp::phase_align_auto_provider::RealPhaseAlignAutoProvider;
use yeban_mcp::song_overview_provider::{ProviderContext, RealSongOverviewProvider};

/// 运行期开关的**命令行**形态。
pub const CLI_SWITCH: &str = crate::cli::MCP_HTTP_SWITCH;

/// 运行期开关的**环境变量**形态；取 `1` / `true` / `yes` / `on`（大小写不敏感、两侧空白忽略）。
pub const ENV_SWITCH: &str = crate::cli::MCP_HTTP_ENV;

/// 唤醒阻塞中的 `accept` 用的报文体：一次合法的 `POST /mcp`（**不带**令牌）。
const WAKE_REQUEST: &str =
    "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// 唤醒连接的连接超时。
const WAKE_TIMEOUT: Duration = Duration::from_secs(1);

/// `accept` 出错后的退避：避免"accept 坏掉"变成把机器一个核打满的忙等。
const ACCEPT_RETRY_BACKOFF: Duration = Duration::from_millis(10);

/// 停机的上限：超过它 [`InProcessMcp::stop`] **响亮地失败**，而不是让调用方永远等下去。
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// **纯函数**：命令行开关与环境变量合成一个布尔判定。
#[must_use]
pub fn switch_requested(cli_flag: bool, env_value: Option<&str>) -> bool {
    if cli_flag {
        return true;
    }
    env_value.is_some_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// 从**真实环境**读第二道开关（`main.rs` 用；判据用 [`switch_requested`] 直接喂表）。
#[must_use]
pub fn switch_from_env() -> bool {
    switch_requested(false, std::env::var(ENV_SWITCH).ok().as_deref())
}

/// 运行期启动决策：**复用** `yeban-mcp` 的 `transport::plan_http_startup`。
pub fn plan(requested: bool) -> Result<HttpStartup, MountError> {
    plan_http_startup(requested).map_err(MountError::Transport)
}

/// 控制面会话所服务的工程**来源**。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionSource {
    /// 磁盘上的真实工程文件，**只读**形态（`cli::ProjectSource::File` 的只读用法）。
    File(PathBuf),
    /// 磁盘上的真实工程文件，**单一写者**形态（`ROAD-M4-008` 选项 (a) 的交付形态）。
    WritableFile(PathBuf),
    /// 没有磁盘对应物的内存工程（规范样本 / 未落盘会话）。
    InMemory(PathBuf),
}

impl SessionSource {
    /// 控制面会话的工程路径（真文件路径或标签）。
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::File(path) | Self::WritableFile(path) | Self::InMemory(path) => path.as_path(),
        }
    }

    /// 该会话要取的锁模式（`None` = 没有可取的锁）。
    #[must_use]
    pub const fn lock_mode(&self) -> Option<LockMode> {
        match self {
            Self::File(_) => Some(LockMode::SharedRead),
            Self::WritableFile(_) => Some(LockMode::ExclusiveWrite),
            Self::InMemory(_) => None,
        }
    }

    /// 控制面会话内的 `Domain` 是否以**只读**打开（= 它的 `read_only` 位）。
    ///
    /// 内置内存样本（`InMemory`）与正常启动一样可写，仅磁盘只读文件（`File`）禁止原地覆写。
    #[must_use]
    pub const fn session_read_only(&self) -> bool {
        matches!(self, Self::File(_))
    }
}

/// 挂载过程中的失败（刻意手写，不引 `thiserror` —— app 的默认依赖图不因本帖变大）。
#[derive(Debug)]
pub enum MountError {
    /// 传输层的启动决策失败（见 [`plan`]）。
    Transport(TransportError),
    /// 绑定 / 取址失败（含"回读地址不是环回"这一条红线断言）。
    Http(HttpError),
    /// 工程无法注入控制面会话（版本门 / 结构校验不通过）。
    Domain(String),
    /// `.yeban.lock` 已被**别的形态**（另一个 app 实例 / stdio `yeban-mcp`）
    Locked {
        /// 目标工程文件。
        path: PathBuf,
        /// 领域层的锁失败：`PROJECT_LOCKED`（载荷含锁文件路径与持有者元数据）。
        fault: Fault,
    },
    /// 工作线程创建失败。
    Thread(std::io::Error),
    /// 停机超时：工作线程在 [`STOP_TIMEOUT`] 内没有退出。
    StopTimeout(Duration),
    /// 工作线程 panic。
    WorkerPanicked,
}

impl fmt::Display for MountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "传输层启动决策失败: {error}"),
            Self::Http(error) => write!(formatter, "环回绑定失败: {error}"),
            Self::Domain(detail) => {
                write!(formatter, "工程无法注入控制面会话: {detail}")
            }
            Self::Locked { path, fault } => {
                write!(
                    formatter,
                    "工程 {} 已被别的形态排他持有, 拒绝挂载控制面",
                    path.display()
                )?;
                if let Fault::Domain { code, message, .. } = fault {
                    write!(formatter, " ({}: {message})", code.as_str())?;
                }
                Ok(())
            }
            Self::Thread(error) => write!(formatter, "控制面工作线程创建失败: {error}"),
            Self::StopTimeout(limit) => {
                write!(formatter, "控制面在 {limit:?} 内没有停机")
            }
            Self::WorkerPanicked => formatter.write_str("控制面工作线程 panic"),
        }
    }
}

impl std::error::Error for MountError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            Self::Http(error) => Some(error),
            Self::Thread(error) => Some(error),
            Self::Domain(_) | Self::Locked { .. } | Self::StopTimeout(_) | Self::WorkerPanicked => {
                None
            }
        }
    }
}

impl From<HttpError> for MountError {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

/// 一个**正在跑**的进程内控制面。
#[derive(Debug)]
pub struct InProcessMcp {
    /// 监听 socket（`None` = 已经停机、socket 已关闭）。
    server: Option<Arc<HttpServer>>,
    /// 停机标志（工作线程每轮 accept 前后各看一次）。
    stop: Arc<AtomicBool>,
    /// 工作线程句柄（`None` = 已经回收）。
    worker: Option<JoinHandle<()>>,
    /// 绑定后**回读**到的环回地址（启动时确定，停机后仍可读，便于报错时点名）。
    address: SocketAddr,
    /// 期望的会话令牌（启动时从分发器取出；`Debug` 是脱敏的）。
    token: BearerToken,
    /// 会话持有的 `.yeban.lock` 守卫（`None` = 内存会话 / 没有磁盘对应物）。
    /// 与 [`ProjectAuthorityHandle`] 共享，当 MCP `yeban_open_project` 切换到其它工程时释放旧锁。
    lock: Arc<std::sync::Mutex<Option<(PathBuf, AcquiredLock)>>>,
    /// 启动锁路径缓存（供 `lock_path()` 返回 `&Path`）。
    lock_path_cached: Option<PathBuf>,
    /// 启动锁模式缓存（供 `lock_mode()` 返回 `Option<LockMode>`）。
    lock_mode_cached: Option<LockMode>,
}

/// **宿主侧的引擎读数注入口**（`[ARCH-UI-002]` 的交付侧；账本问题 2 选 (a)）。
#[derive(Clone, Debug)]
pub struct EngineReadingsHandle {
    /// 与工作线程**共享**的那一个服务（内部的 `Mutex<Dispatcher>` 是唯一的会话）。
    server: Arc<HttpServer>,
}

impl EngineReadingsHandle {
    /// 注入 / 清除引擎读数镜像（`None` = 如实回到"未测量"）。
    pub fn set_engine_readings(&self, readings: Option<EngineReadings>) {
        self.server.set_engine_readings(readings);
    }
    /// ⭐ `#290`：注入 / 清除引擎累计生效的**量化场景启动次数**。
    pub fn set_scene_launches_applied(&self, applied: Option<u64>) {
        self.server.set_scene_launches_applied(applied);
    }

    /// ⭐ **stage 29**：注入 / 清除引擎的 **PDC 三读数**（`None` = 不知道）。
    pub fn set_pdc_readings(&self, readings: Option<PdcReadings>) {
        self.server.set_pdc_readings(readings);
    }

    /// **宿主侧会话走带注入口**：把 `TransportReading` 的两格实时读数
    pub fn set_session_transport(&self, is_playing: bool, playhead_ticks: u64) {
        self.server
            .set_session_transport(is_playing, playhead_ticks);
    }
}

/// **宿主侧连接读数句柄**：只读"此刻有几个 MCP 请求在处理中"。
#[derive(Clone, Debug)]
pub struct McpActivityHandle {
    /// 与工作线程共享的那一个服务。
    server: Arc<HttpServer>,
}

impl McpActivityHandle {
    /// 当前在途连接数（连接结束即减回）。
    #[must_use]
    pub fn active_requests(&self) -> usize {
        self.server.active_connections()
    }
}

/// **宿主侧场景启动句柄**（`#290`）。
#[derive(Clone, Debug)]
pub struct SceneLaunchHandle {
    /// 与工作线程共享的那一个服务。
    server: Arc<HttpServer>,
}

impl SceneLaunchHandle {
    /// 声明本进程有引擎：之后的 `yeban_launch_scene` 才会入队（否则响亮报
    pub fn attach(&self) {
        self.server.attach_scene_launch_host();
    }

    /// 断开（幂等；清掉尚未取走的请求）。
    pub fn detach(&self) {
        self.server.detach_scene_launch_host();
    }

    /// 取走全部待启动请求（取走即清空；顺序 = 入队顺序）。
    #[must_use]
    pub fn take_requests(&self) -> Vec<McpSceneLaunchRequest> {
        self.server.take_scene_launch_requests()
    }
}

/// 一次宿主的场景启动搬运读数（`delivered` / `refused` 分开，⛔ 不压成一个 bool）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneLaunchDrain {
    /// 真的送到引擎（`Direct` 或 `QueuedToDevice`）的条数。
    pub delivered: usize,
    /// 没有送到引擎（`NoEngine` / `EventQueueFull`）的条数。
    pub refused: usize,
}

/// 把工具面排队的场景启动请求搬进**真正的**引擎（`EngineHost::queue_scene_launch`）。
#[must_use]
pub fn apply_scene_launch_requests(
    handle: &SceneLaunchHandle,
    engine: &mut EngineHost,
) -> SceneLaunchDrain {
    let mut drain = SceneLaunchDrain::default();
    for request in handle.take_requests() {
        let disposition = engine.queue_scene_launch(EngineSceneLaunchRequest {
            scene_id: Some(request.scene_id),
            tempo_bpm: request.tempo_bpm,
            quantization: request.quantization,
            time_signature: request.time_signature,
        });
        if disposition.is_delivered() {
            drain.delivered += 1;
        } else {
            drain.refused += 1;
            eprintln!(
                "[yeban-app] 场景启动没有送到引擎（{:?}）：scene={} tempo={}",
                disposition,
                request.scene_id.to_canonical_string(),
                request.tempo_bpm
            );
        }
    }
    drain
}

/// 把引擎的 `scene_launches_applied` 读数注入控制面（`None` = 这一代引擎拿不到）。
pub fn publish_scene_launches_applied(handle: &EngineReadingsHandle, engine: &EngineHost) {
    handle.set_scene_launches_applied(engine.scene_launches_applied());
}

/// ⭐ **stage 29**：把引擎的 PDC 读数注入控制面（`None` = 这一代引擎拿不到）。
pub fn publish_performance_ledger(handle: &EngineReadingsHandle, engine: &EngineHost) {
    let readings = engine.performance_ledger().map(|ledger| PdcReadings {
        chain_compensation_max: Some(ledger.pdc_chain_compensation_max),
        compensated_nodes: Some(ledger.pdc_compensated_nodes),
        edge_compensation_max: Some(ledger.pdc_edge_compensation_max),
        unarmed_nodes: Some(ledger.pdc_unarmed_nodes),
        clamped_frames: Some(ledger.pdc_clamped_frames),
        edge_unarmed_edges: Some(ledger.pdc_edge_unarmed_edges),
        edge_clamped_frames: Some(ledger.pdc_edge_clamped_frames),
        lane_unarmed_groups: Some(ledger.lane_pdc_unarmed_groups),
        lane_clamped_frames: Some(ledger.lane_pdc_clamped_frames),
    });
    handle.set_pdc_readings(readings);
}

/// 把引擎的**实时**走带读数注入控制面会话（`T-FIX-2013524`）。
pub fn publish_session_transport(handle: &EngineReadingsHandle, reading: TransportReading) {
    handle.set_session_transport(
        reading.state == TransportState::Playing,
        reading.position_ticks,
    );
}

/// 权威会话的**载体**（T-FIX-2021319）：同一个 `Dispatcher` 会话的两种宿主形态。
///
/// - `Http`：用户显式 `--enable-mcp-http` / 环境开关后挂载的环回控制面
///   （`HttpServer` 内部 `Mutex<Dispatcher>` 就是唯一会话）；
/// - `Local`：**没有**请求监听时的本地权威 —— 只构造分发器会话本身，
///   不绑 socket、不发布令牌、不取工程锁（MUST-GATE-009 第二道开关不变：
///   不显式开就不监听）。它让普通 GUI 打开含落盘 pending 提案的工程时，
///   提案抽屉仍有真实来源可审阅/采纳/放弃，而不是恒显示 0/无来源。
#[derive(Clone, Debug)]
enum AuthorityBackend {
    Http(Arc<HttpServer>),
    Local(Arc<std::sync::Mutex<Dispatcher>>),
}

impl AuthorityBackend {
    fn host_domain<R>(&self, read: impl FnOnce(&Domain) -> R) -> R {
        match self {
            Self::Http(server) => server.host_domain(read),
            Self::Local(dispatcher) => {
                let guard = dispatcher
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                read(guard.domain())
            }
        }
    }

    fn host_domain_mut<R>(&self, mutate: impl FnOnce(&mut Domain) -> R) -> R {
        match self {
            Self::Http(server) => server.host_domain_mut(mutate),
            Self::Local(dispatcher) => {
                let mut guard = dispatcher
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                mutate(guard.domain_mut())
            }
        }
    }

    fn try_host_domain<R>(&self, read: impl FnOnce(&Domain) -> R) -> Option<R> {
        match self {
            Self::Http(server) => server.try_host_domain(read),
            Self::Local(dispatcher) => {
                let guard = match dispatcher.try_lock() {
                    Ok(guard) => guard,
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => return None,
                };
                Some(read(guard.domain()))
            }
        }
    }

    fn apply_host_action(&self, action: HostAction) -> Result<HostOutcome, Fault> {
        match self {
            Self::Http(server) => server.apply_host_action(action),
            Self::Local(dispatcher) => {
                let mut guard = dispatcher
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                yeban_mcp::domain::apply_host_action(guard.domain_mut(), action)
            }
        }
    }

    fn host_tool_call(
        &self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match self {
            Self::Http(server) => server.host_tool_call(name, arguments),
            Self::Local(dispatcher) => {
                // 与 `HttpServer::host_tool_call` 同一条宿主工具调用口径：
                // 本地形态没有监听面，令牌只在本进程内自证，不落盘不发布。
                let mut guard = dispatcher
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let authorization = format!("Bearer {}", guard.expected_token().expose());
                let line = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {"name": name, "arguments": arguments},
                })
                .to_string();
                let outcome = guard.handle_line(Channel::Http, Some(authorization.as_str()), &line);
                if let Some(code) = outcome.error_code() {
                    return Err(format!(
                        "宿主工具调用 `{name}` 在 JSON-RPC 层失败（code {code}）"
                    ));
                }
                outcome
                    .response
                    .and_then(|response| response.result)
                    .ok_or_else(|| format!("host tool call `{name}` returned no result"))
            }
        }
    }

    fn host_save_project(&self, target: &Path, force: bool) -> Result<HostSaveOutcome, Fault> {
        match self {
            Self::Http(server) => server.host_save_project(target, force),
            Self::Local(dispatcher) => {
                let mut guard = dispatcher
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                yeban_mcp::domain::host_save_project(guard.domain_mut(), target, force)
            }
        }
    }

    fn downgrade(&self) -> WeakAuthorityBackend {
        match self {
            Self::Http(server) => WeakAuthorityBackend::Http(Arc::downgrade(server)),
            Self::Local(dispatcher) => WeakAuthorityBackend::Local(Arc::downgrade(dispatcher)),
        }
    }
}

/// [`AuthorityBackend`] 的弱形态（不延长会话寿命）。
#[derive(Clone, Debug)]
enum WeakAuthorityBackend {
    Http(Weak<HttpServer>),
    Local(Weak<std::sync::Mutex<Dispatcher>>),
}

impl WeakAuthorityBackend {
    fn upgrade(&self) -> Option<AuthorityBackend> {
        match self {
            Self::Http(server) => server.upgrade().map(AuthorityBackend::Http),
            Self::Local(dispatcher) => dispatcher.upgrade().map(AuthorityBackend::Local),
        }
    }
}

/// 构造**本地权威**（T-FIX-2021319）：不监听、不发布令牌、不取工程锁，
/// 只把打开的工程（含落盘提案段）注入一个进程内分发器会话，供 GUI 的
/// 撤销/保存/提案抽屉共用同一唯一可变权威。用户显式请求 MCP HTTP 时
/// 仍走 [`InProcessMcp::start_for_project_with_proposals`] 的监听挂载，
/// 两条路径同一会话语义、同一提案段口径。
pub fn local_project_authority(
    project: &YebanProjectV1,
    source: &SessionSource,
    assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
    proposals: Option<&[u8]>,
) -> Result<ProjectAuthorityHandle, MountError> {
    let dispatcher = session_dispatcher_with_proposals_local(
        project,
        source.path(),
        source.session_read_only(),
        assets,
        proposals,
    )?;
    Ok(ProjectAuthorityHandle {
        server: AuthorityBackend::Local(Arc::new(std::sync::Mutex::new(dispatcher))),
        startup_lock: Arc::new(std::sync::Mutex::new(None)),
    })
}

/// **宿主侧工程权威句柄**（`ROAD-M4-008` 选项 (a) 的交付侧，2026-10-06；第二片 2026-10-06）。
#[derive(Clone, Debug)]
pub struct ProjectAuthorityHandle {
    /// 会话载体（监听形态或本地形态，内部 `Mutex<Dispatcher>` 都是唯一会话）。
    server: AuthorityBackend,
    /// 与 [`InProcessMcp`] 共享的启动锁槽位。
    startup_lock: Arc<std::sync::Mutex<Option<(PathBuf, AcquiredLock)>>>,
}

fn same_project_path(left: &Path, right: &Path) -> bool {
    left == right
        || matches!(
            (std::fs::canonicalize(left), std::fs::canonicalize(right)),
            (Ok(a), Ok(b)) if a == b
        )
}

impl ProjectAuthorityHandle {
    /// 保存到当前活跃落点前确保本会话确实持有该路径的排他写锁。
    /// 启动时取到的锁直接复用；切换/恢复后的落点若尚未持锁则现取，
    /// 被其它进程占用时响亮返回 ProjectLocked（绝不无锁覆盖）。
    fn ensure_held_lock_for_active_target(&self, target: &Path) -> Result<(), Fault> {
        let mut slot = self
            .startup_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, held)) = slot.as_ref()
            && held.guard.mode().is_exclusive()
            && same_project_path(held.guard.project_path(), target)
        {
            return Ok(());
        }
        let domain_holds = self.server.host_domain(|domain| {
            domain.lock_mode() == Some(LockMode::ExclusiveWrite)
                && domain
                    .active_path()
                    .is_some_and(|active| same_project_path(active, target))
        });
        if domain_holds {
            return Ok(());
        }
        // 权威会话接管落点后 GUI 侧的冗余本地会话锁必须让位，否则同进程另一 fd
        // 会把自己挡在 ProjectLocked 之外。
        crate::project_lock::release_session_lock();
        let acquired = store::lock(target, LockMode::ExclusiveWrite)?;
        *slot = Some((target.to_path_buf(), acquired));
        Ok(())
    }

    /// 权威工程的一份快照（`None` = 这个会话没有活跃工程）。
    #[must_use]
    pub fn project(&self) -> Option<YebanProjectV1> {
        self.server
            .host_domain(|domain| domain.active_project().cloned())
    }

    /// 借用式读权威工程（零深拷贝）：在宿主域锁内运行纯读闭包。
    pub fn with_project<R>(&self, f: impl FnOnce(&YebanProjectV1) -> R) -> Option<R> {
        self.server
            .host_domain(|domain| domain.active_project().map(f))
    }

    /// 非阻塞拷贝权威工程快照（P0-2）：若 MCP 正在持锁跑长任务返回 `None`，
    /// 避免阻塞 UI 心跳；成功时立刻释放全局锁，让视图重建与快照发布在锁外执行。
    #[must_use]
    pub fn try_project_nonblocking(&self) -> Option<Option<YebanProjectV1>> {
        self.server
            .try_host_domain(|domain| domain.active_project().cloned())
    }

    /// 权威会话此刻是否存在活跃工程（零克隆）。
    #[must_use]
    pub fn has_project(&self) -> bool {
        self.server
            .host_domain(|domain| domain.active_project().is_some())
    }

    /// 权威的**施加修订号**：每施加一个可能改工程的计划 +1（只读调用不推进）。
    #[must_use]
    pub fn apply_revision(&self) -> u64 {
        self.server.host_domain(Domain::apply_revision)
    }

    /// 权威的**会话状态修订号**：工程/提案/历史/保存每次变更都 +1。
    #[must_use]
    pub fn state_revision(&self) -> u64 {
        self.server.host_domain(Domain::state_revision)
    }

    /// 权威的**MCP 保存修订号**：每次 `yeban_save_project` 真正写盘 +1。
    #[must_use]
    pub fn save_revision(&self) -> u64 {
        self.server.host_domain(Domain::save_revision)
    }

    /// 最近一次落盘写出的容器字节数。
    #[must_use]
    pub fn last_saved_bytes(&self) -> Option<usize> {
        self.server.host_domain(Domain::last_saved_bytes)
    }

    /// 权威会话当前是否有未保存改动（含未合并 pending 提案段）。
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.server.host_domain(Domain::is_dirty)
    }

    /// 权威**资产池代数**：只在 CAS/资产池内容变化时递增（工程编辑不推进）。
    #[must_use]
    pub fn asset_generation(&self) -> u64 {
        self.server.host_domain(Domain::asset_generation)
    }

    /// 权威的**撤销显示态**（`CommitGraph` + `UndoCursor` 的模型读数）。
    #[must_use]
    pub fn undo_display(&self) -> UndoDisplay {
        self.server.host_domain(Domain::undo_display)
    }

    /// Shared snapshot of the authoritative commit graph.
    #[must_use]
    pub fn graph_arc(&self) -> Arc<CommitGraph> {
        self.server.host_domain(Domain::graph_arc)
    }

    /// Owned history for callers that need an independent copy.
    #[must_use]
    pub fn graph(&self) -> CommitGraph {
        (*self.graph_arc()).clone()
    }

    pub(crate) fn undo_display_and_graph(&self) -> (UndoDisplay, Arc<CommitGraph>) {
        self.server
            .host_domain(|domain| (domain.undo_display(), domain.graph_arc()))
    }

    /// 权威的**未合并提案清单**（一份拷贝；只读用途：AI 提案抽屉的数据面）。
    #[must_use]
    pub fn open_proposal_rows(&self) -> Vec<yeban_mcp::domain::proposal::ProposalRow> {
        self.server.host_domain(Domain::open_proposal_rows)
    }

    /// 权威当前未合并提案集的**容器提案段**字节（T-FIX-2020616：GUI 未保存
    /// 保护与保存回写都必须读活段，不能用打开时捕获的旧段）。
    pub fn proposals_segment(&self) -> Result<Option<Vec<u8>>, serde_json::Error> {
        self.server.host_domain(Domain::proposals_segment)
    }

    /// **提案分支的干跑形态**（T-FIX-259 盲听接线的提案来源）：
    pub fn proposal_project_after(
        &self,
        proposal_id: &str,
    ) -> Result<Option<YebanProjectV1>, Fault> {
        self.server
            .host_domain(|domain| yeban_mcp::domain::proposal_project_after(domain, proposal_id))
    }

    /// **宿主侧的 beat 文件导入**（T-FIX-2019680）：直接复用工具面 `yeban_import_beats`
    /// 的规划与提案机制（`BeatImportProposal::plan_file` 在工具面那一侧），
    /// ⛔ 不在 GUI 另开 tempo-map 写路径、也不在 GUI 重写坏文件的判据。
    ///
    /// 成功 ⇒ 返回工具面的 `result`（提案已进 `open_proposal_rows`，等用户采纳/放弃）；
    /// 坏文件 ⇒ `Err(一句话 + 可执行 hint)`，此时**工程一位不动**（规划阶段零写入）。
    pub fn import_beats(&self, path: &Path) -> Result<serde_json::Value, String> {
        let result = self.server.host_tool_call(
            "yeban_import_beats",
            serde_json::json!({ "path": path.to_string_lossy() }),
        )?;
        if result.get("status").and_then(serde_json::Value::as_str) != Some("error") {
            return Ok(result);
        }
        let error = result.get("error");
        let message = error
            .and_then(|error| error.get("message"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("beat 文件导入失败");
        let hint = error
            .and_then(|error| error.get("data"))
            .and_then(|data| data.get("hint"))
            .and_then(serde_json::Value::as_str);
        Err(match hint {
            Some(hint) => format!("{message}（{hint}）"),
            None => message.to_owned(),
        })
    }

    /// **宿主写入口**：把一次 GUI 动作施加到这一个会话上。
    pub fn apply_host(&self, action: HostAction) -> Result<HostOutcome, Fault> {
        self.server.apply_host_action(action)
    }

    /// **宿主的保存动作**（`ROAD-M4-008` 选项 (a)：单一写者会话）。
    pub fn save_to(&self, target: impl AsRef<Path>) -> Result<HostSaveOutcome, Fault> {
        let target = target.as_ref();
        // T-FIX-2021001：恢复会话/切换后 active_path 可能尚未持有锁；
        // 保存原路径前必须确认排他写锁在手（或被其它进程占用则响亮拒绝）。
        if self
            .active_path()
            .as_deref()
            .is_some_and(|active| same_project_path(active, target))
        {
            self.ensure_held_lock_for_active_target(target)?;
        }
        self.server.host_save_project(target, true)
    }

    /// 这个会话**是不是**一个可写的单一写者会话（= 宿主保存动作是否会成功）。
    #[must_use]
    pub fn is_writable(&self) -> bool {
        self.server.host_domain(|domain| !domain.is_read_only())
    }

    /// 一个**不延长服务寿命**的弱句柄（`ROAD-M4-008` 选项 (a) 第 (b) 项）。
    #[must_use]
    pub fn downgrade(&self) -> WeakProjectAuthorityHandle {
        WeakProjectAuthorityHandle {
            server: self.server.downgrade(),
            startup_lock: Arc::clone(&self.startup_lock),
        }
    }

    /// 权威会话当前**可写保存落点**（`None` = 无活跃工程，或模板/演示新建的未命名副本）。
    ///
    /// 未命名副本的来源路径只用于相对资源解析与只读保护，绝不返回给 GUI 当作保存目标。
    #[must_use]
    pub fn active_path(&self) -> Option<PathBuf> {
        self.server
            .host_domain(|domain| domain.save_target_path().map(Path::to_path_buf))
    }

    /// 将新资产字节写入权威会话 CAS 池（修复 GUI 导入在 `Authority` 模式下漏同步）。
    pub fn put_asset(&self, bytes: Vec<u8>) -> Result<AssetHash, Fault> {
        self.server
            .host_domain_mut(|domain| domain.put_asset(bytes))
    }

    /// 权威会话 CAS 池的一份拷贝（含 MCP `yeban_import_audio` 等刚写入的素材字节）。
    ///
    /// 宿主 UI 线程用它把权威侧导入的字节同步回 `UndoPort` 的会话池，避免「MCP 导入成功、
    /// 界面却拿不到波形字节/保存时资产池缺件」。
    #[must_use]
    pub fn asset_pool_snapshot(&self) -> Vec<(AssetHash, Vec<u8>)> {
        self.server.host_domain(|domain| {
            domain
                .asset_hashes()
                .into_iter()
                .filter_map(|hash| {
                    let bytes = domain.asset(&hash)?.to_vec();
                    Some((hash, bytes))
                })
                .collect()
        })
    }

    /// 若 MCP 已经将活跃工程切换到与启动锁不同的路径，则释放旧的启动 `.yeban.lock`。
    pub fn release_startup_lock_if_path_changed(&self, current_path: Option<&Path>) {
        let mut guard = self
            .startup_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let should_release = match (guard.as_ref(), current_path) {
            (Some((startup_path, _)), Some(current)) => startup_path != current,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if should_release {
            *guard = None;
        }
    }

    /// 替换权威会话工程（修复 `--enable-mcp-http` 后 `--open` / 最近打开被 `Authority` 拒绝回落演示）。
    ///
    /// `save_target = Some(path)` 表示命名工程，`path` 是可写保存落点；
    /// `None` 表示模板/演示等未命名副本，`label` 仅作来源路径（相对资源解析 +
    /// 只读保护），`save_target_path()` 必须为空，首次保存只能另存到新文件。
    pub fn replace_session(
        &self,
        label: &str,
        save_target: Option<&Path>,
        project: YebanProjectV1,
        assets: Vec<(AssetHash, Vec<u8>)>,
        proposals: Option<&[u8]>,
    ) -> Result<(), String> {
        let source = save_target
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(label));
        let opened = match save_target {
            Some(target) => self.server.host_domain_mut(|domain| {
                domain.open_in_memory_with_assets_and_proposals(
                    target.to_path_buf(),
                    project,
                    false,
                    assets,
                    proposals,
                )
            }),
            None => self.server.host_domain_mut(|domain| {
                domain.open_untitled_copy_in_memory_with_assets_and_proposals(
                    source.clone(),
                    project,
                    assets,
                    proposals,
                )
            }),
        };
        opened.map_err(|fault| match fault {
            Fault::Domain { message, .. } => message,
            Fault::Impl { error } => error.message,
        })?;
        self.release_startup_lock_if_path_changed(Some(&source));
        Ok(())
    }
}

/// [`ProjectAuthorityHandle`] 的**弱**形态（见 [`ProjectAuthorityHandle::downgrade`]）。
#[derive(Clone, Debug)]
pub struct WeakProjectAuthorityHandle {
    /// 会话载体的**弱**引用。
    server: WeakAuthorityBackend,
    /// 与启动锁共享的槽位。
    startup_lock: Arc<std::sync::Mutex<Option<(PathBuf, AcquiredLock)>>>,
}

impl WeakProjectAuthorityHandle {
    /// 服务还活着就升级成完整句柄；已经停机 ⇒ `None`。
    #[must_use]
    pub fn upgrade(&self) -> Option<ProjectAuthorityHandle> {
        self.server.upgrade().map(|server| ProjectAuthorityHandle {
            server,
            startup_lock: Arc::clone(&self.startup_lock),
        })
    }
}

impl InProcessMcp {
    /// 真的绑环回、建线程、开始服务。
    fn start(
        dispatcher: Dispatcher,
        lock: Option<AcquiredLock>,
        source_path: Option<PathBuf>,
    ) -> Result<Self, MountError> {
        let server = Arc::new(HttpServer::bind_loopback(dispatcher)?);
        let address = server.local_addr()?;
        let token = server.token();
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let server = Arc::clone(&server);
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("yeban-mcp-http".to_owned())
                .spawn(move || serve_loop(&server, &stop))
                .map_err(MountError::Thread)?
        };
        let lock_path_cached = lock.as_ref().map(|l| l.guard.path().to_path_buf());
        let lock_mode_cached = lock.as_ref().map(|l| l.guard.mode());
        let lock = Arc::new(std::sync::Mutex::new(lock.map(|l| {
            let key = source_path.unwrap_or_else(|| l.guard.path().to_path_buf());
            (key, l)
        })));
        Ok(Self {
            server: Some(server),
            stop,
            worker: Some(worker),
            address,
            token,
            lock,
            lock_path_cached,
            lock_mode_cached,
        })
    }

    /// **开关关着就什么都不建**：返回 `Ok(None)`，连分发器都不构造
    pub fn start_for_project(
        requested: bool,
        project: YebanProjectV1,
        source: SessionSource,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
    ) -> Result<Option<Self>, MountError> {
        Self::start_for_project_with_proposals(requested, project, source, assets, None)
    }

    /// 与 [`Self::start_for_project`] 同一条挂载路径，但把容器里的 `proposals.json`
    pub fn start_for_project_with_proposals(
        requested: bool,
        project: YebanProjectV1,
        source: SessionSource,
        assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
        proposals: Option<&[u8]>,
    ) -> Result<Option<Self>, MountError> {
        match plan(requested)? {
            HttpStartup::Disabled => Ok(None),
            HttpStartup::Enabled => {
                let lock = acquire_session_lock(&source)?;
                let read_only = source.session_read_only();
                let dispatcher = session_dispatcher_with_proposals(
                    &project,
                    source.path(),
                    read_only,
                    assets,
                    proposals,
                )?;
                let source_path = Some(source.path().to_path_buf());
                Self::start(dispatcher, lock, source_path).map(Some)
            }
        }
    }

    /// 实际监听地址（**环回** + 系统动态分配的端口）。
    #[must_use]
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// 外部 Agent 要用的端点 URL（`http://127.0.0.1:<port>/mcp`）。
    #[must_use]
    pub fn endpoint(&self) -> String {
        format!("http://{}{MCP_PATH}", self.address)
    }

    /// 期望的会话令牌。**不要**把它写进日志（`Debug` 已脱敏，`expose()` 不会）。
    #[must_use]
    pub fn token(&self) -> &BearerToken {
        &self.token
    }

    /// 当前在途 MCP 连接数（真实传输层读数；空闲为 0）。
    #[must_use]
    pub fn active_requests(&self) -> usize {
        self.server
            .as_ref()
            .expect("挂载存活期间监听 socket 一定在（stop 消费 self）")
            .active_connections()
    }

    /// 把连接读数交给宿主心跳（与 [`Self::engine_readings_handle`] 同款；
    #[must_use]
    pub fn activity_handle(&self) -> McpActivityHandle {
        McpActivityHandle {
            server: Arc::clone(
                self.server
                    .as_ref()
                    .expect("挂载存活期间监听 socket 一定在（stop 消费 self）"),
            ),
        }
    }

    /// **宿主侧读数注入口**：挂载之后再把引擎读数交给这一个控制面会话。
    #[must_use]
    pub fn engine_readings_handle(&self) -> EngineReadingsHandle {
        EngineReadingsHandle {
            server: Arc::clone(
                self.server
                    .as_ref()
                    .expect("挂载存活期间监听 socket 一定在（stop 消费 self）"),
            ),
        }
    }

    /// ⭐ `#290`：**宿主侧场景启动句柄**（与 [`Self::engine_readings_handle`] 的动作对偶）。
    #[must_use]
    pub fn scene_launch_handle(&self) -> SceneLaunchHandle {
        SceneLaunchHandle {
            server: Arc::clone(
                self.server
                    .as_ref()
                    .expect("挂载存活期间监听 socket 一定在（stop 消费 self）"),
            ),
        }
    }

    /// **宿主侧工程权威句柄**：把控制面**正在服务的那一个** `Domain` 的工程 /
    #[must_use]
    pub fn project_authority(&self) -> ProjectAuthorityHandle {
        ProjectAuthorityHandle {
            server: AuthorityBackend::Http(Arc::clone(
                self.server
                    .as_ref()
                    .expect("挂载存活期间监听 socket 一定在（stop 消费 self）"),
            )),
            startup_lock: Arc::clone(&self.lock),
        }
    }

    /// 会话实际持有的 `.yeban.lock` 路径（内存会话 / 未取锁时为 `None`）。
    #[must_use]
    pub fn lock_path(&self) -> Option<&Path> {
        self.lock_path_cached.as_deref()
    }

    /// 会话持有的 `.yeban.lock` 模式（由 [`SessionSource::lock_mode`] 决定：
    #[must_use]
    pub fn lock_mode(&self) -> Option<LockMode> {
        self.lock_mode_cached
    }

    /// 停机：置标志 → 唤醒阻塞中的 `accept` → **有界地**等工作线程退出 → 关掉监听 socket。
    pub fn stop(mut self) -> Result<(), MountError> {
        self.shutdown()
    }

    /// 停机的唯一实现（`stop` 与 `Drop` 共用；幂等）。
    fn shutdown(&mut self) -> Result<(), MountError> {
        self.stop.store(true, Ordering::SeqCst);
        self.wake();
        if let Some(worker) = self.worker.take() {
            let deadline = Instant::now() + STOP_TIMEOUT;
            while !worker.is_finished() {
                if Instant::now() >= deadline {
                    self.worker = Some(worker);
                    return Err(MountError::StopTimeout(STOP_TIMEOUT));
                }
                thread::sleep(ACCEPT_RETRY_BACKOFF);
            }
            worker.join().map_err(|_| MountError::WorkerPanicked)?;
        }
        if let Some(server) = self.server.take() {
            drop(server);
        }
        Ok(())
    }

    /// **宿主侧的工程修订号观察者的安装口**（`ROAD-M4-008` 选项 (a) 第 (b) 项）。
    pub fn set_project_revision_sink(&self, sink: Option<ProjectRevisionSink>) -> bool {
        match self.server.as_ref() {
            Some(server) => {
                server.set_project_revision_sink(sink);
                true
            }
            None => false,
        }
    }

    /// 用一次**环回连接**把阻塞在 `accept` 里的那一次 `serve_once` 叫回来。
    fn wake(&self) {
        let server = some_or_return!(self.server.as_ref());
        let address = ok_or_return!(server.local_addr());
        let mut stream = ok_or_return!(TcpStream::connect_timeout(&address, WAKE_TIMEOUT));
        let _ = stream.write_all(WAKE_REQUEST.as_bytes());
        let _ = stream.flush();
        let _ = stream.shutdown(Shutdown::Both);
    }
}

impl Drop for InProcessMcp {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// 工作线程：一次一个连接地服务，直到 stop 标志被看见。
fn serve_loop(server: &Arc<HttpServer>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        if server.serve_once().is_err() {
            thread::sleep(ACCEPT_RETRY_BACKOFF);
        }
    }
}

/// 让挂载的会话**参与 `.yeban.lock` 跨形态互斥**（`ROAD-M0-007` / `MUST-GATE-008`）。
fn acquire_session_lock(source: &SessionSource) -> Result<Option<AcquiredLock>, MountError> {
    let mode = some_or_return!(source.lock_mode(), Ok(None));
    let read_only = source.session_read_only();
    debug_assert_eq!(
        mode,
        if read_only {
            LockMode::SharedRead
        } else {
            LockMode::ExclusiveWrite
        }
    );
    store::acquire_lock(source.path(), read_only)
        .map(Some)
        .map_err(|fault| MountError::Locked {
            path: source.path().to_path_buf(),
            fault,
        })
}

/// 构造一个**生产模式**的分发器，并把工程**与会话 CAS 池**注入它的会话。
#[cfg(test)]
pub(crate) fn session_dispatcher(
    project: &YebanProjectV1,
    path: &Path,
    read_only: bool,
    assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
) -> Result<Dispatcher, MountError> {
    session_dispatcher_with_proposals(project, path, read_only, assets, None)
}

pub(crate) fn session_dispatcher_with_proposals(
    project: &YebanProjectV1,
    path: &Path,
    read_only: bool,
    assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
    proposals: Option<&[u8]>,
) -> Result<Dispatcher, MountError> {
    session_dispatcher_inner(project, path, read_only, assets, proposals, true)
}

/// 本地权威形态（T-FIX-2021319）：不挂 song-overview / phase-align 工具
/// provider（没有监听面就没有外部工具调用方；少一份资产池拷贝）。
fn session_dispatcher_with_proposals_local(
    project: &YebanProjectV1,
    path: &Path,
    read_only: bool,
    assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
    proposals: Option<&[u8]>,
) -> Result<Dispatcher, MountError> {
    session_dispatcher_inner(project, path, read_only, assets, proposals, false)
}

fn session_dispatcher_inner(
    project: &YebanProjectV1,
    path: &Path,
    read_only: bool,
    assets: impl IntoIterator<Item = (AssetHash, Vec<u8>)>,
    proposals: Option<&[u8]>,
    with_tool_providers: bool,
) -> Result<Dispatcher, MountError> {
    // 熵源失败走 MountError 回报，不 panic（T-FIX-2019682 F5；generate 的
    // fail-closed expect 只留给无错误通道的构造器）。
    let token = BearerToken::try_generate()
        .map_err(|error| MountError::Domain(format!("会话令牌生成失败: {error}")))?
        .token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let asset_map: BTreeMap<AssetHash, Vec<u8>> = assets.into_iter().collect();
    let provider_assets = Arc::new(asset_map.clone());
    dispatcher
        .domain_mut()
        .open_in_memory_with_assets_and_proposals(
            path.to_path_buf(),
            project.clone(),
            read_only,
            asset_map,
            proposals,
        )
        .map_err(|fault| MountError::Domain(format!("{fault:?}")))?;
    if with_tool_providers {
        let project_dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
        dispatcher.domain_mut().set_song_overview_provider(Arc::new(
            RealSongOverviewProvider::new(ProviderContext::shared(
                project_dir.clone(),
                provider_assets.clone(),
            )),
        ));
        dispatcher
            .domain_mut()
            .set_phase_align_auto_provider(Arc::new(RealPhaseAlignAutoProvider::new(
                ProviderContext::shared(project_dir, provider_assets),
            )));
    }
    Ok(dispatcher)
}

/// 把会话令牌以 `0600` 落到 `~/.yeban/session.token`（`[ARCH-SEC-002]` 的既有落点），
pub fn publish_token(token: &BearerToken) -> Result<PathBuf, MountError> {
    let file =
        TokenFile::at_default_path().map_err(|error| MountError::Domain(error.to_string()))?;
    file.save(token)
        .map_err(|error| MountError::Domain(error.to_string()))?;
    Ok(file.path().to_path_buf())
}

#[cfg(test)]
mod embedded_audio_pool;
#[cfg(test)]
mod embedded_digest;
#[cfg(test)]
mod embedded_sampler;
#[cfg(test)]
mod embedded_sfz_tools;
#[cfg(test)]
mod embedded_song_overview;
