//! ⭐ T-FIX-1926：真实 MCP 提案 → 打开抽屉 → 选中 → 采纳 / 放弃的整条端到端判据。
//!
//! 零件都是产品同款，不读源码字符串：
//! - `InProcessMcp` 真监听环回，`ureq` 作为外部客户端发 `tools/call`；
//! - 真实 `MainWindow` 装进 `LivePort`（Tier-1 平台）；
//! - 打开抽屉点的是 AI 抽屉里的真按钮（旧实现绕过宿主直写属性，正是本单要红的洞）；
//! - 采纳 / 放弃点的是抽屉里的真按钮，读数落回唯一权威。

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
use yeban_app::proposals::{NO_OPEN_PROPOSAL_REASON, NO_SOURCE_REASON, ProposalSource};
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, PointerButton, Size, UiTestPort as _};

const WINDOW: Size = Size::new(1440, 900);

fn rpc(mount: &InProcessMcp, name: &str, arguments: serde_json::Value) -> serde_json::Value {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
    .to_string();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(std::time::Duration::from_secs(5)))
        .timeout_per_read(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    let response = agent
        .post(&mount.endpoint())
        .header(
            "Authorization",
            &format!("Bearer {}", mount.token().expose()),
        )
        .header("Content-Type", "application/json")
        .send(body.as_str())
        .expect("MCP HTTP 必须应答");
    let text = response
        .into_body()
        .read_to_string()
        .expect("MCP 响应体可读");
    let envelope: serde_json::Value = serde_json::from_str(&text).expect("MCP 响应是 JSON");
    assert!(
        envelope.get("error").is_none(),
        "MCP JSON-RPC 层错误: {envelope}"
    );
    let result = envelope.get("result").expect("必须有 result");
    assert_eq!(
        result.get("status").and_then(serde_json::Value::as_str),
        Some("success"),
        "MCP 工具层失败: {result}"
    );
    result.get("data").cloned().expect("必须有 data")
}

fn propose(mount: &InProcessMcp, section: &str) -> String {
    let data = rpc(
        mount,
        "yeban_propose_section",
        serde_json::json!({
            "sectionName": section,
            "stylePreset": "pop",
            "materialSource": "theory",
            "bars": 2,
        }),
    );
    data["proposal"]["proposalId"]
        .as_str()
        .unwrap_or_else(|| panic!("提案必须带 proposalId: {data}"))
        .to_owned()
}

struct Rig {
    port: LivePort<MainWindow>,
}

impl Rig {
    fn new(authority: &yeban_app::mcp_mount::ProjectAuthorityHandle) -> Self {
        let project = authority.project().expect("权威必须有活跃工程");
        let view = ViewState::from_project(&project).expect("demonstration 工程必须可投影");
        let scene = DemoScene::from_view(&view);
        let mut port = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window_with_console_tab(&view, &scene, 0)
        })
        .expect("Tier-1 窗口必须可构造");
        host::wire_view_callbacks(port.ui());
        host::wire_proposal_drawer(port.ui(), ProposalSource::from_authority(authority));
        port.refresh_tree(None).expect("初始树");
        Self { port }
    }

    fn ui(&self) -> &MainWindow {
        self.port.ui()
    }

    fn refresh(&mut self) {
        self.port.refresh_tree(None).expect("重抓树");
    }

    fn bounds(&self, id: &str) -> yeban_ui_test_port::Rect {
        self.port
            .tree()
            .find_by_id(id)
            .unwrap_or_else(|| panic!("{id} 必须在树里"))
            .bounds
            .unwrap_or_else(|| panic!("{id} 必须有几何"))
    }

    fn click(&mut self, id: &str) {
        self.refresh();
        let bounds = self.bounds(id);
        let x = f64::from(bounds.width) / 2.0;
        let y = f64::from(bounds.height) / 2.0;
        self.port
            .dispatch_pointer_down(id, x, y, PointerButton::Left)
            .unwrap_or_else(|error| panic!("{id} 按下失败: {error:?}"));
        self.port
            .dispatch_pointer_up(PointerButton::Left)
            .unwrap_or_else(|error| panic!("{id} 抬起失败: {error:?}"));
        self.refresh();
    }

    fn open_drawer_from_ai_panel(&mut self) {
        self.ui().set_ai_drawer_open(true);
        self.refresh();
        self.click("ai-drawer-open-proposals-button");
        assert!(self.ui().get_musical_pr_open(), "点完按钮抽屉必须打开");
    }

    fn drawer_count_in_tree(&mut self) -> String {
        self.refresh();
        self.port
            .tree()
            .find_by_id("musical-pr-drawer")
            .and_then(|node| node.value.clone())
            .expect("打开后的抽屉必须带 accessible-value")
    }
}

#[test]
fn mcp_proposal_is_visible_and_accept_reject_really_change_the_authority() {
    let project = yeban_model::samples::demo_project();
    let mount = InProcessMcp::start_for_project(
        true,
        project,
        SessionSource::InMemory(std::path::PathBuf::from("proposal-drawer-e2e")),
        Vec::new(),
    )
    .expect("MCP 挂载不得失败")
    .expect("requested=true 必须挂上");
    let authority = mount.project_authority();
    let mut rig = Rig::new(&authority);
    assert_eq!(authority.open_proposal_rows().len(), 0, "起点必须 0 条");

    let revision = authority.apply_revision();
    let accepted = propose(&mount, "Verse");
    assert_eq!(
        authority.open_proposal_rows().len(),
        1,
        "MCP 提案必须落进权威"
    );
    assert_eq!(authority.apply_revision(), revision, "提案本身不改工作工程");

    rig.open_drawer_from_ai_panel();
    assert_eq!(
        rig.ui().get_musical_pr_proposal_count(),
        1,
        "抽屉必须看见 1 条"
    );
    assert_eq!(rig.drawer_count_in_tree(), "1", "抽屉读数必须是 1");
    assert!(
        rig.ui().get_musical_pr_selected_id().is_empty(),
        "打开时不得预选任何一行"
    );

    rig.click("musical-pr-proposal-0-item");
    assert_eq!(
        rig.ui().get_musical_pr_selected_id(),
        accepted,
        "点行必须写领域给的 proposalId 原文"
    );
    assert!(
        rig.ui().get_musical_pr_resolve_available(),
        "选中后按钮必须亮"
    );
    rig.click("musical-pr-accept-button");

    assert_eq!(
        authority.open_proposal_rows().len(),
        0,
        "采纳后清单必须归零"
    );
    assert_eq!(
        authority.apply_revision(),
        revision + 1,
        "采纳必须真的推进一次施加修订号"
    );
    assert_eq!(
        rig.ui().get_musical_pr_proposal_count(),
        0,
        "采纳后界面必须读回 0"
    );
    assert!(
        rig.ui().get_musical_pr_selected_id().is_empty(),
        "采纳后陈旧身份必须被夹紧掉"
    );
    assert_eq!(
        rig.ui().get_musical_pr_empty_reason(),
        NO_OPEN_PROPOSAL_REASON,
        "采纳后应是“有来源、但清单空”"
    );

    // ---- 放弃：不清空项目，但记录必须翻转；界面读数同样归零。----
    let before_reject = authority.apply_revision();
    let rejected = propose(&mount, "Chorus");
    assert_eq!(authority.open_proposal_rows().len(), 1);
    rig.open_drawer_from_ai_panel();
    assert_eq!(rig.drawer_count_in_tree(), "1");
    rig.click("musical-pr-proposal-0-item");
    assert_eq!(rig.ui().get_musical_pr_selected_id(), rejected);
    assert!(rig.ui().get_musical_pr_resolve_available());
    rig.click("musical-pr-reject-button");

    assert_eq!(
        authority.open_proposal_rows().len(),
        0,
        "放弃后清单必须归零"
    );
    assert_eq!(
        authority.apply_revision(),
        before_reject,
        "放弃不得改工作工程，也不得推进施加修订号"
    );
    assert_eq!(rig.ui().get_musical_pr_proposal_count(), 0);

    // 没有来源的对照：同一句空态必须区分，不能把“没有来源”冒充成“没有提案”。
    assert_ne!(NO_SOURCE_REASON, NO_OPEN_PROPOSAL_REASON);
    drop(rig);
    mount.stop().expect("停机");
}
