//! `--enable-ui-mcp-http`：把 **UI 控制面**（`ui/*`，`[ARCH-UI-004]`）挂成一个

use std::cell::RefCell;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use yeban_ui_mcp::transport::mount::UiHttpMount;
use yeban_ui_mcp::transport::{HttpStartup, plan_http_startup};
use yeban_ui_test_port::port::Permission;

use crate::cli::{self, CliError, Options};
use crate::live_surface::{LiveWiringOptions, build_live_ui_with};
use crate::undo::{UndoPort, open_undo_session};

/// 本档的握手行（与 `headless ok` / `headless-idle ok` **刻意不同**）。
pub const HANDSHAKE: &str = "ui-mcp-http ok";

/// 本档的边界声明行（说清它**做**了什么、**没做**什么）。
pub const BOUNDARY: &str = "ui-mcp-http: 已构造真 MainWindow (平台 = MinimalSoftwareWindow/SoftwareRenderer) \
并挂上生产模式 UI 控制面 (只绑环回 + Bearer 令牌 + ui:inject 硬禁); 未创建 OS 窗口、未进阻塞事件循环、\
未连声卡/未建引擎、未跑领域 MCP (两条控制面互斥, 见 src/ui_mcp_serve.rs 的模块文档)";

/// 空闲轮询的间隔（毫秒）。
const POLL_IDLE: Duration = Duration::from_millis(5);

/// `accept` / 连接级失败后的退避（与 `crate::mcp_mount` 的工作线程同款）。
const ACCEPT_RETRY_BACKOFF: Duration = Duration::from_millis(10);

/// 本档执行面的**装配选项**（从 [`run`] 抽出，让"写入面有没有接线"成为可判据的东西）。
#[must_use]
pub fn serve_wiring(
    loaded: &cli::Loaded,
    permission: Permission,
    undo: Option<std::rc::Rc<crate::undo::UndoPort>>,
) -> LiveWiringOptions {
    LiveWiringOptions {
        permission,
        console_tab: 0,
        save_path: loaded.source.save_target(),
        engine_quanta: 0,
        undo,
        proposal_source: crate::proposals::ProposalSource::none(),
    }
}

/// 跑一次 `--enable-ui-mcp-http`：装配 → 绑定 → 落令牌 → 服务 → 停机并释放。
pub fn run(options: &Options) -> Result<Vec<String>, CliError> {
    match plan_http_startup(options.ui_mcp_http) {
        Ok(HttpStartup::Enabled) => {}
        Ok(HttpStartup::Disabled) => {
            return Err(CliError::Ui {
                detail: format!(
                    "内部错误: `{}` 没被置位却走到了 UI 控制面入口 (parse 已保证不会发生)",
                    cli::UI_MCP_HTTP_SWITCH
                ),
            });
        }
        Err(error) => {
            return Err(CliError::Ui {
                detail: format!("{}", error),
            });
        }
    }

    let mut loaded = cli::load_project(options)?;
    let view = cli::project_view(&loaded.archive.project)?;

    let undo_source = loaded.undo_source();
    let test_undo = if options.ui_test_mode
        && std::env::var("YEBAN_ALLOW_UI_INJECT").ok().as_deref() == Some("1")
    {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
            });
        let port = Rc::new(UndoPort::new(open_undo_session(
            &undo_source,
            &mut loaded,
            now_ms,
        )?));
        port.replace_assets(loaded.archive.assets.clone());
        Some(port)
    } else {
        None
    };

    let project_rc = match test_undo.as_ref().and_then(|port| port.project_shared()) {
        Some(shared) => shared,
        None => crate::undo::SharedProject::new(loaded.archive.project.clone()),
    };

    let permission = Permission::Administrative;
    let wiring = serve_wiring(&loaded, permission, test_undo);
    let live = build_live_ui_with(&project_rc.borrow(), &wiring).map_err(|error| CliError::Ui {
        detail: format!(
            "[ARCH-UI-004] UI 控制面执行面装配失败: {error} \
             (本档需要能装上 Tier-1 软件光栅化平台: `slint::platform::set_platform` \
             每线程只能装一次, 且必须先于任何 Slint 组件构造)"
        ),
    })?;

    let mut plane = if options.ui_test_mode {
        if std::env::var("YEBAN_ALLOW_UI_INJECT").ok().as_deref() != Some("1") {
            return Err(CliError::Ui {
                detail: "`--ui-test-mode` 需要环境变量 `YEBAN_ALLOW_UI_INJECT=1` 才能生效 \
                         (两把锁: 注入会打开 ui/dispatch_* 族, 不允许一次 Ctrl-R 就把它带上)"
                    .to_owned(),
            });
        }
        cli::emit(&[
            "ui-mcp-http: ⚠ 测试模式 (--ui-test-mode) ⇒ ui:inject 族已开放; 仅限本机自动化, \
             不要在生产/共享机器上使用"
                .to_owned(),
        ]);
        live.into_control_plane(permission)
    } else {
        live.into_production_control_plane(permission)
    };
    let viewport = plane.viewport();
    let reference = plane.reference().clone();
    let (tree, _) = plane.plane().tree().map_err(|error| CliError::Ui {
        detail: format!("[ARCH-UI-004] 绑定之前的进程内 `ui/tree` 探针失败: {error}"),
    })?;
    let tree_nodes = tree.count;

    let mount = UiHttpMount::bind_loopback(plane.into_service()).map_err(|error| CliError::Ui {
        detail: format!("[ARCH-SEC-002] UI 控制面环回绑定失败: {error}"),
    })?;
    let endpoint = mount.endpoint();

    let token_path = match mount.publish_token() {
        Ok(path) => path,
        Err(error) => {
            mount.stop();
            cli::emit(&[format!(
                "ui-mcp-http: 会话令牌落盘失败 ({error}) ⇒ 监听口已停止并释放 {endpoint}"
            )]);
            return Err(CliError::Ui {
                detail: format!(
                    "会话令牌无法写到 `~/.yeban/session.token` (0600): {error} —— \
                     fail closed: 没有令牌的监听口只是多出来的攻击面, 已释放 {endpoint}"
                ),
            });
        }
    };

    let mut lines = vec![HANDSHAKE.to_owned()];
    lines.extend(cli::project_report(&loaded));
    lines.extend(cli::view_report(&view));
    lines.push(format!(
        "ui-mcp-http-surface: tier1 {}x{} non-black-pixels={} distinct-colors={} tree-nodes={}",
        viewport.width,
        viewport.height,
        reference.non_black_pixels(),
        reference.distinct_color_count(),
        tree_nodes,
    ));
    let inject_note = if options.ui_test_mode {
        "测试模式 ⇒ ui:inject 族已开放 (仅限本机自动化)"
    } else {
        "生产模式 ⇒ ui:inject 族硬禁 403 forbidden-in-production"
    };
    lines.push(format!(
        "ui-mcp-http: UI 控制面已监听 {endpoint} \
         (只绑环回; {inject_note}; \
          权限 = administrative; 端点路径与领域 MCP 的 /mcp 刻意不同; 令牌 = 256-bit)"
    ));
    lines.push(format!(
        "ui-mcp-http: 会话令牌已写 {} (权限 0600, 内容不打印)",
        token_path.display()
    ));
    match options.idle_seconds {
        Some(seconds) => lines.push(format!(
            "ui-mcp-http: 服务中 ({seconds} 秒后自动停机并释放; Ctrl-C 也可以)"
        )),
        None => lines.push(
            "ui-mcp-http: 服务中 (直到进程被终止: Ctrl-C / kill; 加 --idle-seconds <N> 可自动停机)"
                .to_owned(),
        ),
    }
    cli::emit(&lines);

    let deadline = options
        .idle_seconds
        .map(|seconds| Instant::now() + Duration::from_secs(u64::from(seconds)));
    let served = serve_until(&mount, deadline);
    mount.stop();

    Ok(vec![
        format!(
            "ui-mcp-http: 已停机并释放 {endpoint} \
             (监听 socket 已 close; 本进程一共服务 {served} 个连接)"
        ),
        BOUNDARY.to_owned(),
        format!(
            "ui-mcp-http: 本次运行模式 = {} (ui:inject {})",
            if options.ui_test_mode {
                "test"
            } else {
                "production"
            },
            if options.ui_test_mode {
                "允许"
            } else {
                "禁止"
            }
        ),
    ])
}

/// 泵到时限为止，返回服务过的连接数。
fn serve_until(mount: &UiHttpMount, deadline: Option<Instant>) -> u64 {
    let mut served = 0_u64;
    loop {
        if let Some(deadline) = deadline
            && Instant::now() >= deadline
        {
            return served;
        }
        match mount.pump() {
            Ok(true) => served = served.saturating_add(1),
            Ok(false) => thread::sleep(POLL_IDLE),
            Err(_) => thread::sleep(ACCEPT_RETRY_BACKOFF),
        }
    }
}
