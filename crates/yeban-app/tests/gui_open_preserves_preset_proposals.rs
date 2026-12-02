//! T-FIX-2004527 回归判据：GUI 打开带 `proposals.json`（含 `kind=preset` 未合并提案）的
//! `.yeban` 工程后，提案权威、提案清单（`yeban_list_proposals`）与 Musical PR 抽屉必须
//! 可见该提案；保存与另存后未合并提案段仍保留在容器里。

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use yeban_app::bridge::ViewState;
use yeban_app::file_picker::{FilePicker, PickerRequest};
use yeban_app::host::{self, OpenProjectRuntime, PortOpenProject, SaveStatus};
use yeban_app::open::{ProjectOpenOptions, open_project_document_file};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::samples::{filled_project, filled_project_assets};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW: u64 = 1_760_000_000_000;
const WINDOW: Size = Size::new(1440, 900);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2004527-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct FixedSavePicker {
    save_target: RefCell<Option<PathBuf>>,
}

impl FixedSavePicker {
    fn new(target: PathBuf) -> Self {
        Self {
            save_target: RefCell::new(Some(target)),
        }
    }
}

impl FilePicker for FixedSavePicker {
    fn choose_open(&self, _request: &PickerRequest) -> Option<PathBuf> {
        None
    }

    fn choose_save(&self, _request: &PickerRequest) -> Option<PathBuf> {
        self.save_target.borrow().clone()
    }

    fn confirm_overwrite(&self, _path: &Path) -> bool {
        true
    }
}

#[cfg(feature = "in-process-mcp")]
mod with_mcp {
    use super::*;
    use serde_json::Value;
    use slint::Model as _;
    use std::io::{Read as _, Write as _};
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;
    use yeban_app::mcp_mount::{InProcessMcp, SessionSource};
    use yeban_app::proposals::ProposalSource;
    use yeban_mcp::Dispatcher;
    use yeban_mcp::domain::proposal::restore_proposals;
    use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
    use yeban_mcp::transport::http::MCP_PATH;

    const IO_TIMEOUT: Duration = Duration::from_secs(5);

    fn http_tool_call(address: SocketAddr, token: &BearerToken, name: &str, args: Value) -> Value {
        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": args,
            }
        })
        .to_string();
        let mut stream = TcpStream::connect_timeout(&address, IO_TIMEOUT).expect("连接环回控制面");
        stream
            .set_read_timeout(Some(IO_TIMEOUT))
            .expect("设置读超时");
        stream
            .set_write_timeout(Some(IO_TIMEOUT))
            .expect("设置写超时");
        let request = format!(
            "POST {MCP_PATH} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            token.expose(),
            body.len(),
            body
        );
        stream.write_all(request.as_bytes()).expect("写请求");
        stream.flush().expect("刷出请求");
        let mut raw = String::new();
        stream.read_to_string(&mut raw).expect("读响应");
        let (_, resp_body) = raw.split_once("\r\n\r\n").expect("HTTP 头体分隔");
        let rpc: Value = serde_json::from_str(resp_body).expect("解析 JSON-RPC 响应");
        let result = &rpc["result"];
        assert_eq!(result["status"], "success", "工具 {name} 返回失败: {rpc}");
        result["data"].clone()
    }

    fn dispatch_tool(dispatcher: &mut Dispatcher, name: &str, args: Value) -> Value {
        let auth = format!("Bearer {}", dispatcher.expected_token().expose());
        let line = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": args,
            }
        })
        .to_string();
        let outcome = dispatcher.handle_line(Channel::Http, Some(&auth), &line);
        assert_eq!(
            outcome.error_code(),
            None,
            "`{name}` 不得产出 JSON-RPC 层错误: {outcome:?}"
        );
        let result = outcome.response.expect("响应").result.expect("result");
        assert_eq!(result["status"], "success", "工具 {name} 失败: {result}");
        result["data"].clone()
    }

    /// 端到端回归：
    /// 1) 造 1 条 `kind=preset` 未合并提案并保存到 `orig.yeban`；
    /// 2) 经 GUI `--open` 路径（`open_project_document_file` + `start_for_project_with_proposals`）重开；
    /// 3) `yeban_list_proposals` 与 Musical PR 抽屉都可见该 `preset` 提案；
    /// 4) GUI 另存为 `copy-auth.yeban` 后，容器仍含 `proposals.json` 且恢复出同一条提案；
    /// 5) 无控制面 `PortOpenProject::open_runtime` 打开后，GUI 保存与另存为 `copy-local.yeban`
    ///    均完整保留 `proposals.json` 段。
    #[test]
    fn gui_open_restores_preset_proposal_to_authority_drawer_and_save_as() {
        let scratch = Scratch::new("mcp");
        let orig_path = scratch.path("orig.yeban");
        let copy_auth_path = scratch.path("copy-auth.yeban");
        let copy_local_path = scratch.path("copy-local.yeban");

        // ① 造 1 条真实 `kind=preset` 未合并提案并落盘到 orig.yeban。
        let project = filled_project();
        let target_track_id = project
            .tracks
            .values()
            .find(|track| track.id != project.master_bus_track_id)
            .expect("样本工程至少有一条非主总线轨")
            .id
            .to_canonical_string();
        let mut creator = Dispatcher::new(
            BearerToken::generate().token,
            ScopeSet::all(),
            RunMode::Production,
        );
        creator
            .domain_mut()
            .open_in_memory_with_assets(orig_path.clone(), project, false, filled_project_assets())
            .expect("内存打开工程");
        let applied = dispatch_tool(
            &mut creator,
            "yeban_apply_preset",
            serde_json::json!({
                "trackId": target_track_id,
                "presetId": "sys:salamander-grand:piano-warm-room",
                "categories": ["strip", "effects"],
                "autoMerge": false,
            }),
        );
        let proposal_id = applied["proposal"]["proposalId"]
            .as_str()
            .expect("yeban_apply_preset(autoMerge=false) 必须返回 proposal.proposalId")
            .to_owned();
        dispatch_tool(
            &mut creator,
            "yeban_save_project",
            serde_json::json!({ "force": true }),
        );
        drop(creator);

        // 核对落盘容器确实带有 proposals.json 且可恢复出 1 条 preset 提案。
        let open_opts = ProjectOpenOptions::default();
        let orig_doc =
            open_project_document_file(&orig_path, &open_opts).expect("GUI 路径读取 orig.yeban");
        let orig_proposals_raw = orig_doc
            .archive
            .proposals
            .as_deref()
            .expect("保存后的容器必须含 proposals.json");
        let restored_before = restore_proposals(orig_proposals_raw).expect("恢复提案段");
        assert_eq!(restored_before.len(), 1);
        assert_eq!(
            restored_before.values().next().expect("1 条").kind,
            "preset"
        );

        // ② 经 GUI --open 路径挂载进程内 MCP 控制面（与 main.rs::mount_in_process_mcp 同一入口）。
        let mount = InProcessMcp::start_for_project_with_proposals(
            true,
            orig_doc.archive.project.clone(),
            SessionSource::WritableFile(orig_path.clone()),
            orig_doc.archive.assets.clone(),
            orig_doc.archive.proposals.as_deref(),
        )
        .expect("挂载控制面")
        .expect("控制面已启用");

        // ③ 通过真实环回 HTTP 调 yeban_list_proposals：必须看到 1 条 kind=preset 提案。
        let listed = http_tool_call(
            mount.address(),
            mount.token(),
            "yeban_list_proposals",
            serde_json::json!({}),
        );
        assert_eq!(
            listed["openCount"], 1,
            "GUI --open 重开后 yeban_list_proposals 必须返回 1 条未合并提案: {listed}"
        );
        let rows = listed["proposals"].as_array().expect("proposals 数组");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["proposalId"], proposal_id);
        assert_eq!(rows[0]["kind"], "preset");

        // ④ 装配 GUI 窗口 + Musical PR 抽屉，验证抽屉可见该 preset 提案。
        let view = ViewState::from_project(&orig_doc.archive.project).expect("投影");
        let scene = DemoScene::from_view(&view);
        let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
            host::build_main_window(&view, &scene)
        })
        .expect("启动无头 MainWindow");
        let ui = live.ui();
        let authority = mount.project_authority();
        let proposal_source = ProposalSource::from_authority(&authority);
        host::wire_proposal_drawer(ui, proposal_source);
        ui.invoke_open_musical_pr();
        assert_eq!(
            ui.get_musical_pr_proposal_count(),
            1,
            "Musical PR 抽屉必须显示 1 条提案"
        );
        assert_eq!(
            ui.get_musical_pr_proposal_ids()
                .row_data(0)
                .expect("第 0 行 id")
                .as_str(),
            proposal_id
        );
        assert_eq!(
            ui.get_musical_pr_proposal_kinds()
                .row_data(0)
                .expect("第 0 行 kind")
                .as_str(),
            "preset"
        );

        // ⑤ 经 GUI 另存为路径保存到 copy-auth.yeban，核对提案段仍在。
        let auth_port = Rc::new(UndoPort::from_authority(authority.clone()));
        host::wire_save(
            ui,
            SaveStatus {
                target: Some(orig_path.clone()),
                project: Rc::new(RefCell::new(orig_doc.archive.project.clone())),
            },
            Some(Rc::clone(&auth_port)),
            Rc::new(FixedSavePicker::new(copy_auth_path.clone())),
            Some(authority),
        );
        ui.invoke_save_project_as();
        assert!(
            ui.get_save_succeeded(),
            "权威路径另存为必须成功: {}",
            ui.get_save_status()
        );
        let copy_auth_doc =
            open_project_document_file(&copy_auth_path, &open_opts).expect("读取 copy-auth.yeban");
        let copy_auth_raw = copy_auth_doc
            .archive
            .proposals
            .as_deref()
            .expect("另存为后的容器必须保留 proposals.json");
        let copy_auth_restored = restore_proposals(copy_auth_raw).expect("恢复另存为后的提案段");
        assert_eq!(copy_auth_restored.len(), 1);
        let only = copy_auth_restored.values().next().expect("1 条");
        assert_eq!(only.id.to_canonical_string(), proposal_id);
        assert_eq!(only.kind, "preset");

        // 停掉控制面，释放 orig.yeban 的排他锁，再验无控制面运行期打开 + 保存/另存路径。
        mount.stop().expect("停掉控制面");

        // ⑥ 无控制面运行期打开（PortOpenProject::open_runtime → open_archive_runtime）。
        let local_port = Rc::new(UndoPort::new(
            UndoSession::open("seed", "yeban-app", filled_project(), NOW).expect("初始会话"),
        ));
        let opener = PortOpenProject {
            port: Rc::clone(&local_port),
            production: None,
            quanta: 0,
            after: Rc::new(|_, _, _| Ok(())),
        };
        opener
            .open_runtime(ui, &orig_path)
            .expect("无控制面运行期打开 orig.yeban");
        assert_eq!(
            local_port.proposals().as_deref(),
            Some(orig_proposals_raw),
            "open_archive_runtime 必须把容器 proposals 段装入 UndoPort"
        );

        host::wire_save(
            ui,
            SaveStatus {
                target: Some(orig_path.clone()),
                project: local_port
                    .project_shared()
                    .expect("本地端口必有共享工程句柄"),
            },
            Some(Rc::clone(&local_port)),
            Rc::new(FixedSavePicker::new(copy_local_path.clone())),
            None,
        );
        ui.invoke_save_project();
        assert!(
            ui.get_save_succeeded(),
            "无控制面原地保存必须成功: {}",
            ui.get_save_status()
        );
        let resaved_orig =
            open_project_document_file(&orig_path, &open_opts).expect("重读原地保存的 orig");
        assert_eq!(
            resaved_orig.archive.proposals.as_deref(),
            Some(orig_proposals_raw),
            "无控制面原地保存必须保留 proposals.json"
        );

        ui.invoke_save_project_as();
        assert!(
            ui.get_save_succeeded(),
            "无控制面另存为必须成功: {}",
            ui.get_save_status()
        );
        let resaved_copy = open_project_document_file(&copy_local_path, &open_opts)
            .expect("重读无控制面另存的 copy-local");
        assert_eq!(
            resaved_copy.archive.proposals.as_deref(),
            Some(orig_proposals_raw),
            "无控制面另存为必须保留 proposals.json"
        );
    }
}

#[cfg(not(feature = "in-process-mcp"))]
#[test]
fn gui_local_open_save_and_save_as_preserve_proposals_segment() {
    let scratch = Scratch::new("local");
    let orig_path = scratch.path("orig.yeban");
    let copy_path = scratch.path("copy.yeban");

    let proposals_bytes = br#"{"version":1,"proposals":[{"id":"01J8Z5Q0R7K3M9X2V4B6N8P0A1","kind":"preset","title":"Warm Piano","branch":"proposal/preset-1","base_digest":"0000000000000000000000000000000000000000000000000000000000000000","created_ms":1760000000000,"ops":[],"status":"open"}]}"#.to_vec();
    let archive = yeban_model::container::ProjectArchive {
        project: filled_project(),
        history_dag: Vec::new(),
        proposals: Some(proposals_bytes.clone()),
        assets: filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    yeban_app::save::save_archive_file(&archive, &orig_path).expect("写出含提案段的工程");

    let view = ViewState::from_project(&filled_project()).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("启动无头 MainWindow");
    let ui = live.ui();

    let local_port = Rc::new(UndoPort::new(
        UndoSession::open("seed", "yeban-app", filled_project(), NOW).expect("初始会话"),
    ));
    let opener = PortOpenProject {
        port: Rc::clone(&local_port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    };
    opener
        .open_runtime(ui, &orig_path)
        .expect("运行期打开 orig.yeban");
    assert_eq!(
        local_port.proposals().as_deref(),
        Some(proposals_bytes.as_slice()),
        "open_archive_runtime 必须消费并保留 proposals 段"
    );

    host::wire_save(
        ui,
        SaveStatus {
            target: Some(orig_path.clone()),
            project: local_port
                .project_shared()
                .expect("本地端口必有共享工程句柄"),
        },
        Some(Rc::clone(&local_port)),
        Rc::new(FixedSavePicker::new(copy_path.clone())),
        None,
    );
    let open_opts = ProjectOpenOptions::default();
    ui.invoke_save_project();
    assert!(ui.get_save_succeeded(), "{}", ui.get_save_status());
    let saved_orig = open_project_document_file(&orig_path, &open_opts).expect("重读 orig");
    assert_eq!(
        saved_orig.archive.proposals.as_deref(),
        Some(proposals_bytes.as_slice())
    );

    ui.invoke_save_project_as();
    assert!(ui.get_save_succeeded(), "{}", ui.get_save_status());
    let saved_copy = open_project_document_file(&copy_path, &open_opts).expect("重读 copy");
    assert_eq!(
        saved_copy.archive.proposals.as_deref(),
        Some(proposals_bytes.as_slice())
    );
}
