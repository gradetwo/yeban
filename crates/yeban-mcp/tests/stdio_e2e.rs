//! [ROAD-M4-002] **端到端**判据: 真的 `spawn` `yeban-mcp` 二进制, 走 stdio 说 JSON-RPC。
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use yeban_model::CommitGraph;
use yeban_model::container::write_project_container;

/// 被测真二进制 `yeban-mcp` 的绝对路径 —— **运行期**解析（`T-ISS-MWWLLBW8`）。
#[must_use]
fn bin_path() -> PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_yeban-mcp") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    let exe = std::env::current_exe().expect("取当前测试可执行文件的路径");
    let profile_dir = exe.parent().and_then(std::path::Path::parent).expect(
        "测试可执行文件应在 target/<profile>/deps/ 下（current_exe 的父目录的父目录即 <profile>/）",
    );
    let path = profile_dir.join("yeban-mcp");
    assert!(
        path.is_file(),
        "找不到真二进制 {}：先跑 `cargo build -p yeban-mcp` 构建一次（`CARGO_BIN_EXE_yeban-mcp` 也未注入，见 `bin_path` 的文档）",
        path.display()
    );
    path
}

/// 仓库内临时目录(沙箱只允许写工作区; 也避免污染用户 `~/.yeban`)。
fn scratch() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/e2e-scratch");
    std::fs::create_dir_all(&dir).expect("建 scratch 目录");
    dir
}

/// 一次 stdio 会话允许的最长时间。
const SESSION_TIMEOUT: Duration = Duration::from_secs(30);

/// 注册表的权威工具名(**顺序即注册顺序**, 与 `tools/list` 的输出顺序是同一件事)。
fn registry_names() -> Vec<String> {
    yeban_mcp::tools::TOOLS
        .iter()
        .map(|spec| spec.name.to_owned())
        .collect()
}

/// 起一次 stdio 会话: 写请求 → 关 stdin(EOF) → 等子进程自己退出 → 读全部响应行。
fn session(requests: &[String]) -> Vec<Value> {
    let bin = bin_path();
    let token = scratch().join(format!("token-{}.txt", std::process::id()));
    let mut child = Command::new(bin)
        .args(["--stdio", "--token-file"])
        .arg(&token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn yeban-mcp");

    let mut stdout = child.stdout.take().expect("子进程 stdout");
    let out_reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let mut stderr = child.stderr.take().expect("子进程 stderr");
    let err_reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    {
        let mut stdin = child.stdin.take().expect("子进程 stdin");
        for r in requests {
            writeln!(stdin, "{r}").expect("写请求行");
        }
    } // stdin 掉出作用域 ⇒ 关闭 ⇒ 子进程读到 EOF 后自行退出

    let deadline = Instant::now() + SESSION_TIMEOUT;
    loop {
        if child.try_wait().expect("try_wait").is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("yeban-mcp 在 {SESSION_TIMEOUT:?} 内没有退出 —— stdio 批处理可能卡住了");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = child.wait().expect("回收子进程");
    let out = out_reader.join().expect("stdout 抽取线程");
    let err = err_reader.join().expect("stderr 抽取线程");

    assert_eq!(
        status.code(),
        Some(0),
        "yeban-mcp 非正常退出: {status:?}; stderr={err}"
    );
    out.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("响应行不是 JSON ({e}): {l}")))
        .collect()
}

macro_rules! req_json {
    ($id:expr, $method:expr, $($tt:tt)*) => {
        req($id, $method, serde_json::json!({ $($tt)* }))
    };
}

fn req(id: u32, method: &str, params: Value) -> String {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

/// 写一份**真容器**工程(与既有夹具同一条路径: `write_project_container`), 返回路径。
fn write_container_project(name: &str) -> PathBuf {
    let project = yeban_model::samples::filled_project();
    let history = serde_json::to_vec(&CommitGraph::new()).expect("空图谱 JSON");
    let assets: BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &history, &assets).expect("写真容器");
    let path = scratch().join(name);
    std::fs::write(&path, bytes).expect("写容器工程");
    path
}

/// [ROAD-M4-002] **台账点名的那一条判据**: 一个真实的 MCP 客户端在**一次** stdio 会话里
#[test]
fn one_client_session_does_handshake_tools_list_and_a_real_call() {
    let path = write_container_project("e2e-one-session.yeban");
    let res = session(&[
        req_json!(1, "initialize", "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "yeban-stdio-e2e", "version": env!("CARGO_PKG_VERSION")},),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_owned(),
        req_json!(2, "tools/list",),
        req_json!(3, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        req_json!(4, "tools/call", "name": "yeban_query_project",
                "arguments": {"limit": 3},),
    ]);

    let ids: Vec<Value> = res.iter().map(|r| r["id"].clone()).collect();
    assert_eq!(
        ids,
        vec![
            serde_json::json!(1),
            serde_json::json!(2),
            serde_json::json!(3),
            serde_json::json!(4)
        ],
        "notification 不得占一行响应, 响应必须按请求顺序: {res:?}"
    );

    let init = &res[0]["result"];
    assert_eq!(init["serverInfo"]["name"], "yeban-mcp", "{init}");
    assert_eq!(init["protocolVersion"], "2024-11-05", "{init}");
    assert!(init["capabilities"]["tools"].is_object(), "{init}");

    let names: Vec<String> = res[1]["result"]["tools"]
        .as_array()
        .expect("tools 必须是数组")
        .iter()
        .map(|t| {
            t["name"]
                .as_str()
                .unwrap_or_else(|| panic!("工具描述符必须有字符串 name: {t}"))
                .to_owned()
        })
        .collect();
    assert_eq!(
        names.len(),
        yeban_mcp::tools::TOOL_COUNT,
        "无参 tools/list 必须一次回全集: {names:?}"
    );
    assert_eq!(
        names,
        registry_names(),
        "全集必须与注册表逐项相同（名字与顺序）"
    );
    assert_eq!(
        res[1]["result"]["total"],
        yeban_mcp::tools::TOOL_COUNT,
        "全集必须带 total"
    );
    assert!(
        res[1]["result"].get("nextCursor").is_none(),
        "缺省全集不得带 nextCursor"
    );

    let opened = &res[2];
    assert!(
        opened.get("error").is_none(),
        "打开不该有 JSON-RPC 层错误: {opened}"
    );
    assert_eq!(opened["result"]["status"], "success", "{opened}");
    let od = &opened["result"]["data"];
    assert_eq!(od["opened"], true, "{od}");
    assert_eq!(od["path"], path.display().to_string(), "{od}");
    assert_eq!(od["locked"], true, "{od}");
    assert!(
        od["project"]["trackCount"].as_u64().unwrap_or(0) > 0,
        "打开必须带回非空工程视图: {od}"
    );

    let queried = &res[3];
    assert_eq!(queried["result"]["status"], "success", "{queried}");
    let qd = &queried["result"]["data"];
    let page = &qd["page"];
    assert_eq!(page["limit"], 3, "必须回显请求的 limit: {page}");
    let total = page["total"].as_u64().expect("page.total 必须是整数");
    assert!(
        total >= 3,
        "夹具工程至少有 3 个实体, 否则下一条断言没有意义: {total}"
    );
    assert_eq!(page["returned"], 3, "{page}");
    assert!(page["hasMore"].is_boolean(), "{page}");
    let entities = qd["entities"].as_array().expect("entities 必须是数组");
    assert_eq!(entities.len(), 3, "一页必须真的装 3 条: {entities:?}");
    for entity in entities {
        assert!(entity["id"].is_string(), "实体必须有 id: {entity}");
        assert!(entity["kind"].is_string(), "实体必须有 kind: {entity}");
    }
    assert!(
        qd["project"].is_object(),
        "查询必须带回工程视图(不是只有实体列表): {qd}"
    );
}

#[test]
fn tools_list_over_stdio_is_real() {
    let page_size = 10usize;
    let mut requests = vec![req_json!(2, "tools/list",)];
    let pages = yeban_mcp::tools::TOOL_COUNT.div_ceil(page_size);
    for (id, page) in (3u32..).zip(0..pages) {
        let mut params = serde_json::json!({"pageSize": page_size});
        if page > 0 {
            params["cursor"] = serde_json::json!(format!("tools-list:{}", page * page_size));
        }
        requests.push(req(id, "tools/list", params));
    }
    let res = session(&requests);
    assert_eq!(res.len(), requests.len(), "每页都必须有响应: {res:?}");

    let default_tools = res[0]["result"]["tools"]
        .as_array()
        .expect("tools 必须是数组");
    assert_eq!(
        default_tools.len(),
        yeban_mcp::tools::TOOL_COUNT,
        "stdio 无参 tools/list 必须一次回全集"
    );
    assert_eq!(res[0]["result"]["total"], yeban_mcp::tools::TOOL_COUNT);
    assert!(res[0]["result"].get("nextCursor").is_none());

    let mut tools: Vec<serde_json::Value> = Vec::new();
    for (i, r) in res.iter().skip(1).enumerate() {
        assert_eq!(r["id"], i as u32 + 3, "响应必须回显请求 id: {r}");
        tools.extend(
            r["result"]["tools"]
                .as_array()
                .expect("tools 必须是数组")
                .iter()
                .cloned(),
        );
    }
    assert_eq!(
        tools.len(),
        yeban_mcp::tools::TOOL_COUNT,
        "翻页收齐的 tools/list 条数必须等于注册表 TOOL_COUNT"
    );
    assert_eq!(
        tools,
        default_tools.clone(),
        "stdio 显式分页拼回的全集必须与缺省全集逐项相同"
    );
    let names: Vec<String> = tools
        .iter()
        .map(|t| {
            t["name"]
                .as_str()
                .unwrap_or_else(|| panic!("工具描述符必须有字符串 name: {t}"))
                .to_owned()
        })
        .collect();
    assert_eq!(
        names,
        registry_names(),
        "tools/list 必须与注册表逐项相同(名字与顺序)"
    );
    for want in [
        "yeban_open_project",
        "yeban_query_project",
        "yeban_undo",
        "yeban_edit_automation",
        "yeban_query_engine_state",
        "yeban_import_audio",
    ] {
        assert!(
            names.iter().any(|name| name == want),
            "工具 {want} 不在 tools/list 里: {names:?}"
        );
    }
}

#[test]
fn open_then_query_over_stdio_succeeds() {
    let path = write_container_project("e2e-open-then-query.yeban");
    let open = req_json!(2, "tools/call", "name": "yeban_open_project", "arguments": {"path": path.display().to_string()});
    let query = req_json!(3, "tools/call", "name": "yeban_query_project", "arguments": {});
    let res = session(&[open, query]);
    let o = res.iter().find(|v| v["id"] == 2).expect("应有 id=2 的响应");
    assert!(o.get("error").is_none(), "打开不应有 JSON-RPC 层错误: {o}");
    assert_eq!(
        o["result"]["status"], "success",
        "打开真容器工程应成功: {o}"
    );
    let q = res.iter().find(|v| v["id"] == 3).expect("应有 id=3 的响应");
    assert_eq!(q["result"]["status"], "success", "查询应成功: {q}");
    assert!(q["result"].get("data").is_some(), "查询应带回 data: {q}");
}

#[test]
fn unknown_path_is_refused_has_teeth() {
    let missing = scratch().join("definitely-not-here.yeban");
    let _ = std::fs::remove_file(&missing);
    let open = req_json!(4, "tools/call", "name": "yeban_open_project", "arguments": {"path": missing.display().to_string()});
    let res = session(&[open]);
    let r = res.first().expect("至少一行响应");
    assert_eq!(
        r["result"]["error"]["code"], "FILE_NOT_FOUND",
        "不存在的路径必须被点名拒绝(否则上一条判据没牙): {r}"
    );
}

#[test]
fn initialize_handshake_over_stdio_succeeds() {
    let res = session(&[req_json!(1, "initialize",)]);
    let r = res.first().expect("至少一行响应");
    assert!(r.get("error").is_none(), "握手不应报错: {r}");
    assert_eq!(
        r["result"]["serverInfo"]["name"], "yeban-mcp",
        "服务器自述: {r}"
    );
    assert!(
        r["result"]["protocolVersion"].as_str().is_some(),
        "必须给出协议版本: {r}"
    );
    assert!(
        r["result"]["capabilities"]["tools"].is_object(),
        "必须声明 tools 能力: {r}"
    );
}

#[test]
fn notification_produces_no_response_but_the_session_survives() {
    let res = session(&[
        req_json!(1, "initialize",),
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        req_json!(2, "tools/list",),
    ]);
    assert_eq!(
        res.len(),
        2,
        "3 行输入(含 1 条 notification) 应只产生 2 行响应: {res:?}"
    );
    let ids: Vec<_> = res.iter().map(|v| v["id"].clone()).collect();
    assert!(ids.contains(&serde_json::json!(1)), "握手响应在: {ids:?}");
    assert!(
        ids.contains(&serde_json::json!(2)),
        "通知之后的 tools/list 仍被回答: {ids:?}"
    );
    assert!(
        !res.iter().any(|v| v["id"].is_null()),
        "不得为 notification 编造响应: {res:?}"
    );
}

/// **主链路的第一步，经真 stdio 进程走完**：一个不存在的路径 ⇒ 建工程 ⇒
#[test]
fn a_new_project_can_be_created_over_stdio_and_reaches_a_rendered_master() {
    let dir = scratch().join(format!("create-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建 scratch 子目录");
    let path = dir.join("brand-new.yeban");
    let _ = std::fs::remove_file(&path);
    assert!(!path.exists(), "前提: 目标路径必须不存在");

    let res = session(&[
        req_json!(1, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string(), "create": true, "title": "Stdio"},),
        req_json!(2, "tools/call", "name": "yeban_propose_section",
                "arguments": {"sectionName": "Intro", "stylePreset": "pop", "bars": 2},),
        req_json!(3, "tools/call", "name": "yeban_export_midi", "arguments": {}),
        req_json!(4, "tools/call", "name": "yeban_render_master",
                "arguments": {"format": "wav", "sampleRate": 48000},),
    ]);
    assert_eq!(res.len(), 4, "4 行请求 ⇒ 4 行响应: {res:?}");

    let created = &res[0]["result"]["data"];
    assert_eq!(res[0]["result"]["status"], "success", "{created}");
    assert_eq!(created["created"], true, "{created}");
    let bus = created["seed"]["masterBusTrackId"]
        .as_str()
        .expect("seed.masterBusTrackId");
    assert_ne!(
        bus, "00000000000000000000000000",
        "主总线不得是全零身份: {created}"
    );
    assert_eq!(
        created["seed"]["masterBusInRoutingGraph"], true,
        "{created}"
    );
    assert!(path.exists(), "工程容器必须真的落盘: {}", path.display());

    assert_eq!(
        res[1]["result"]["status"], "success",
        "建好主总线之后 propose_section 必须能跑: {}",
        res[1]
    );

    // T-FIX-2016143 / T-FIX-2016915：未合并提案随工程保存落盘、重开恢复
    // （无需先合并），回执必须写明须保存才持久化、未保存则随会话丢失。
    let proposed = &res[1]["result"]["data"];
    let next_step = &proposed["nextStep"];
    assert_eq!(
        next_step["tool"], "yeban_merge_proposal",
        "待合并提案的 nextStep 仍须指向合并工具: {proposed}"
    );
    assert!(
        next_step["proposalId"].is_string(),
        "nextStep 必须带 proposalId: {proposed}"
    );
    assert_eq!(
        next_step["saveTool"], "yeban_save_project",
        "提案须保存才持久化，nextStep 必须点名落盘工具: {proposed}"
    );
    assert!(
        next_step["action"]
            .as_str()
            .is_some_and(|hint| hint.contains("yeban_save_project")),
        "落盘提示必须点明 yeban_save_project 且说明未保存就结束会话则丢失: {proposed}"
    );

    let midi = &res[2]["result"]["data"];
    assert_eq!(res[2]["result"]["status"], "success", "{midi}");
    assert!(midi["notes"].as_u64().unwrap_or(0) > 0, "{midi}");

    let rendered = &res[3]["result"]["data"];
    assert_eq!(
        res[3]["result"]["status"], "success",
        "主总线在路由图里 ⇒ 必须真的渲染出母带: {}",
        res[3]
    );
    let wav = std::path::PathBuf::from(rendered["path"].as_str().expect("母带路径"));
    assert!(wav.exists(), "母带必须落在磁盘上: {}", wav.display());
    let bytes = std::fs::read(&wav).expect("读母带");
    assert_eq!(
        yeban_model::AssetHash::of_bytes(&bytes).as_str(),
        rendered["sha256"].as_str().expect("sha256"),
        "磁盘字节的摘要必须等于响应里的读数"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// ⭐ `#241`（stdio 腿）：**真二进制**打开一份带循环的容器工程，`yeban_render_master`
#[test]
fn a_looping_container_project_renders_n_times_over_stdio() {
    let dir = scratch().join(format!("loop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建 scratch 子目录");
    let write = |name: &str, duration_ticks: u64| {
        let mut project = yeban_model::samples::filled_project();
        let lead = project
            .tracks
            .values_mut()
            .find(|track| track.name == "Lead")
            .expect("filled_project 有 Lead 轨");
        let placement = lead.clips.values_mut().next().expect("Lead 有摆放");
        placement.duration_ticks = duration_ticks;
        let assets: BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
            .into_iter()
            .collect();
        let history = serde_json::to_vec(&CommitGraph::new()).expect("空图谱 JSON");
        let bytes = write_project_container(&project, &history, &assets).expect("写真容器");
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("写容器工程");
        path
    };
    let render = |path: &std::path::Path, out_name: &str| {
        let out = dir.join(out_name);
        let res = session(&[
            req_json!(1, "tools/call", "name": "yeban_open_project",
                    "arguments": {"path": path.display().to_string()},),
            req_json!(2, "tools/call", "name": "yeban_render_master",
                    "arguments": {"format": "wav", "sampleRate": 48000,
                                  "path": out.display().to_string()},),
        ]);
        assert_eq!(res.len(), 2, "{res:?}");
        assert_eq!(
            res[0]["result"]["status"], "success",
            "打开容器工程必须成功: {}",
            res[0]
        );
        assert_eq!(
            res[1]["result"]["status"], "success",
            "渲染必须成功: {}",
            res[1]
        );
        assert!(out.exists(), "母带必须真的落盘: {}", out.display());
        res[1]["result"]["data"].clone()
    };

    let plain = write("plain.yeban", 3_840);
    let looping = write("looping.yeban", 7_680);
    let plain = render(&plain, "plain.wav");
    let looping = render(&looping, "looping.wav");
    println!(
        "### stdio 循环读数: plain frames={} notes={} / loop frames={} notes={} / unsupported={:?}",
        plain["frames"],
        plain["sources"]
            .as_array()
            .and_then(|sources| sources.iter().find(|s| s["track"] == "Lead"))
            .map_or(Value::Null, |lead| lead["notes"].clone()),
        looping["frames"],
        looping["sources"]
            .as_array()
            .and_then(|sources| sources.iter().find(|s| s["track"] == "Lead"))
            .map_or(Value::Null, |lead| lead["notes"].clone()),
        looping["unsupported"],
    );
    // 自动导出无隐式尾音：循环主体 2 倍 ⇒ 输出帧数亦即裸 2 倍。
    let plain_frames = plain["frames"].as_u64().expect("frames");
    assert_eq!(
        looping["frames"].as_u64().expect("frames"),
        2 * plain_frames,
        "N=2 ⇒ 循环主体导出帧数必须是单次播放的 2 倍（无隐式尾音）"
    );
    let notes = |data: &Value| {
        data["sources"]
            .as_array()
            .and_then(|sources| sources.iter().find(|source| source["track"] == "Lead"))
            .and_then(|lead| lead["notes"].as_u64())
            .expect("Lead 源的 notes 读数")
    };
    assert_eq!(
        notes(&looping),
        2 * notes(&plain),
        "N=2 ⇒ Lead 的排程音符数也必须恰好 2 倍（不是只撑长缓冲）"
    );
    assert!(
        !looping["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|key| key == "clipLoopRepetition"),
        "循环已展开 ⇒ unsupported 不许再含 clipLoopRepetition: {looping}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **23 个 `ops[].kind` 逐个走一次真 `tools/call`**（真进程 / 真 stdio 批处理）。
#[test]
fn every_catalog_kind_reaches_the_domain_implementation_over_stdio() {
    let path = write_container_project("e2e-kinds.yeban");
    let probe = session(&[
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        req_json!(3, "tools/call", "name": "yeban_query_project",
                "arguments": {
                    "fields": ["tracks", "sections", "scenes", "clip_pool.full",
                               "routing_graph", "master_bus_track_id"],
                    "limit": 1000,
                },),
    ]);
    assert_eq!(
        probe[1]["result"]["status"], "success",
        "打开夹具容器必须成功: {}",
        probe[1]
    );
    let project = &probe[2]["result"]["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .expect("主总线")
        .to_owned();
    let tracks = project["tracks"].as_object().expect("tracks");
    let lead = tracks
        .iter()
        .find(|(id, track)| **id != master && track["kind"] == "Midi")
        .map(|(id, _)| id.clone())
        .expect("夹具里必须有非主总线的 MIDI 音轨");
    let device = tracks[&lead]["devices"]
        .as_array()
        .and_then(|list| list.first())
        .and_then(|value| value["id"].as_str())
        .expect("夹具的音轨必须带一台设备")
        .to_owned();
    let placement = tracks[&lead]["clips"]
        .as_object()
        .and_then(|clips| clips.keys().next())
        .expect("夹具的音轨必须有一条摆放")
        .to_owned();
    let (clip, note) = project["clip_pool"]
        .as_object()
        .expect("clip_pool")
        .iter()
        .find_map(|(id, entry)| {
            entry["content"]["Midi"]["notes"]
                .as_object()
                .and_then(|notes| notes.keys().next())
                .map(|note| (id.clone(), note.clone()))
        })
        .expect("夹具里必须有一条带音符的 MIDI 片段");
    let edge = project["routing_graph"]["edges"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|value| {
                    matches!(
                        value["kind"].as_str(),
                        Some("SendToAux" | "Sidechain" | "AuxSend")
                    )
                })
                .or_else(|| {
                    list.iter().find(|value| {
                        !matches!(value["kind"].as_str(), Some("TrackToBus" | "BusToMaster"))
                    })
                })
                .or_else(|| list.first())
        })
        .and_then(|value| value["id"].as_str())
        .expect("夹具必须有路由边")
        .to_owned();
    let node = project["routing_graph"]["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter_map(Value::as_str)
        .find(|id| **id != master)
        .expect("夹具必须有非主总线节点")
        .to_owned();
    let scene = project["scenes"]
        .as_object()
        .and_then(|map| map.keys().next())
        .expect("夹具必须有场景")
        .clone();
    let section = project["sections"]
        .as_object()
        .and_then(|map| map.keys().next())
        .expect("夹具必须有曲段")
        .clone();
    let (lane_name, lane_tick) = tracks
        .values()
        .filter_map(|track| track["automation_lanes"].as_array())
        .flat_map(|lanes| lanes.iter())
        .filter_map(|lane| {
            let target = lane["target"].as_object()?.keys().next()?.clone();
            if target != "TrackVolume" && target != "TrackPan" {
                return None;
            }
            let tick = lane["points"].as_array()?.first()?["tick"].as_u64()?;
            Some((target, tick))
        })
        .next()
        .unwrap_or_else(|| {
            panic!(
                "夹具里必须有一条 TrackVolume / TrackPan 泳道且带采样点: tracks={}",
                serde_json::to_string(&tracks).expect("json")
            )
        });

    let ops: Vec<(&str, Value)> = vec![
        (
            "add",
            serde_json::json!({"kind": "add",
            "note": {"startTick": 0, "pitch": 61, "durationTicks": 480}}),
        ),
        (
            "delete",
            serde_json::json!({"kind": "delete", "noteId": note}),
        ),
        (
            "move",
            serde_json::json!({"kind": "move", "noteId": note, "deltaTick": 0, "deltaPitch": 1}),
        ),
        (
            "velocity",
            serde_json::json!({"kind": "velocity", "noteId": note, "velocity": 64}),
        ),
        ("removeClip", serde_json::json!({"kind": "removeClip"})),
        (
            "removeTrack",
            serde_json::json!({"kind": "removeTrack", "trackId": lead}),
        ),
        (
            "insertDevice",
            serde_json::json!({"kind": "insertDevice", "trackId": lead,
            "device": {"deviceId": "01J8ZQ000000000000000000DV", "name": "Probe",
                       "kind": "InternalEffect", "bypassed": false,
                       "latencySamples": 8, "params": []}}),
        ),
        (
            "removeDevice",
            serde_json::json!({"kind": "removeDevice", "trackId": lead,
            "deviceId": device}),
        ),
        (
            "setParam",
            serde_json::json!({"kind": "setParam", "lane": "TrackVolume", "value": -4.5}),
        ),
        (
            "setTrackMute",
            serde_json::json!({"kind": "setTrackMute", "value": true}),
        ),
        (
            "setTrackSolo",
            serde_json::json!({"kind": "setTrackSolo", "value": true}),
        ),
        (
            "setTrackPolarity",
            serde_json::json!({"kind": "setTrackPolarity", "value": true}),
        ),
        (
            "setTrackDelay",
            serde_json::json!({"kind": "setTrackDelay", "delaySamples": 240}),
        ),
        (
            "setTrackTune",
            serde_json::json!({"kind": "setTrackTune", "tuneCents": -100.0}),
        ),
        (
            "setClipPlacementOffset",
            serde_json::json!({"kind": "setClipPlacementOffset", "trackId": lead,
            "placementId": placement, "offsetSamples": 48}),
        ),
        (
            "setAutomationLane",
            serde_json::json!({"kind": "setAutomationLane",
            "lane": {"lane": "TrackVolume", "readEnabled": true}}),
        ),
        (
            "removeAutomationPoint",
            serde_json::json!({"kind": "removeAutomationPoint",
            "point": {"lane": lane_name, "tick": lane_tick}}),
        ),
        (
            "setRoutingGain",
            serde_json::json!({"kind": "setRoutingGain", "edgeId": edge, "value": -3.0}),
        ),
        (
            "disconnectRouting",
            serde_json::json!({"kind": "disconnectRouting", "edgeId": edge}),
        ),
        (
            "removeRoutingNode",
            serde_json::json!({"kind": "removeRoutingNode", "nodeId": node}),
        ),
        (
            "removeSection",
            serde_json::json!({"kind": "removeSection", "sectionId": section}),
        ),
        (
            "removeScene",
            serde_json::json!({"kind": "removeScene", "sceneId": scene}),
        ),
        (
            "setScene",
            serde_json::json!({"kind": "setScene",
            "scene": {"sceneId": scene, "tempo": 128.0}}),
        ),
    ];
    assert_eq!(ops.len(), 23, "目录是 23 个 kind");

    let mut requests = vec![
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
    ];
    for (index, (_kind, op)) in ops.iter().enumerate() {
        requests.push(req(
            u32::try_from(index).expect("小") + 10,
            "tools/call",
            serde_json::json!({
                "name": "yeban_edit_notes",
                "arguments": {"trackId": lead, "clipId": clip, "ops": [op]},
            }),
        ));
    }
    let res = session(&requests);
    assert_eq!(res.len(), 25, "1 个握手 + 1 次打开 + 23 次调用: {res:?}");

    let mut reached = 0usize;
    let mut succeeded = 0usize;
    for (index, (kind, _op)) in ops.iter().enumerate() {
        let response = &res[index + 2];
        assert!(
            response.get("error").is_none(),
            "`{kind}` 掉进了 JSON-RPC 出口（实现级 / 协议级）: {response}"
        );
        assert_eq!(response["id"], serde_json::json!(index + 10));
        let result = &response["result"];
        match result["status"].as_str() {
            Some("success") => {
                succeeded += 1;
                assert!(
                    result["data"]["proposal"]["proposalId"].is_string(),
                    "`{kind}` 成功时必须真的建成提案: {result}"
                );
            }
            Some("error") => {
                let code = result["error"]["code"].as_str().expect("码是字符串");
                assert!(
                    yeban_mcp::tools::ErrorCode::SCHEMA_CONTRACT
                        .iter()
                        .any(|known| known.as_str() == code),
                    "`{kind}` 的失败码 `{code}` 不在契约 enum 里: {result}"
                );
            }
            other => panic!("`{kind}` 的响应既不是 success 也不是 error: {other:?}"),
        }
        reached += 1;
    }
    assert_eq!(reached, 23, "23 个形态都必须走到领域实现");
    let refusals: Vec<String> = ops
        .iter()
        .enumerate()
        .filter(|(index, _)| res[index + 2]["result"]["status"] == "error")
        .map(|(_, (kind, _))| (*kind).to_owned())
        .collect();
    assert_eq!(
        succeeded, 21,
        "21 / 23 真的建成提案；另外 2 条是**带内**领域拒绝（不是实现级出口）：\
         `removeClip`（池条目仍被摆放引用）与 `removeRoutingNode`（节点仍被边引用）—— \
         模型的前置条件，判据 `the_declared...` 之外由它们各自的用例覆盖。\
         实际 {succeeded}; 被拒的形态 = {refusals:?}"
    );
    assert_eq!(
        refusals,
        vec!["removeClip".to_owned(), "removeRoutingNode".to_owned()],
        "被拒的必须是那两条'仍被引用'的形态（换掉夹具会改变这个读数，届时改这里）"
    );
}

/// **方向 1：23 个 `kind` 的响亮失败路径**（真进程 / 真 stdio）。
#[test]
fn every_catalog_kind_also_has_a_loud_failure_path_over_stdio() {
    let path = write_container_project("e2e-kinds-refusals.yeban");
    let query = req_json!(3, "tools/call", "name": "yeban_query_project",
            "arguments": {
                "fields": ["tracks", "sections", "scenes", "clip_pool.full",
                           "routing_graph", "master_bus_track_id"],
                "limit": 1000,
            },);
    let probe = session(&[
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        query.clone(),
    ]);
    assert_eq!(probe[1]["result"]["status"], "success");
    let project = probe[2]["result"]["data"]["project"].clone();
    let before = serde_json::to_string(&project).expect("JSON");

    let master = project["master_bus_track_id"]
        .as_str()
        .expect("主总线")
        .to_owned();
    let tracks = project["tracks"].as_object().expect("tracks");
    let lead = tracks
        .iter()
        .find(|(id, track)| **id != master && track["kind"] == "Midi")
        .map(|(id, _)| id.clone())
        .expect("MIDI 音轨");
    let (clip, note) = project["clip_pool"]
        .as_object()
        .expect("clip_pool")
        .iter()
        .find_map(|(id, entry)| {
            entry["content"]["Midi"]["notes"]
                .as_object()
                .and_then(|notes| notes.keys().next())
                .map(|note| (id.clone(), note.clone()))
        })
        .expect("带音符的 MIDI 片段");
    let placement = tracks[&lead]["clips"]
        .as_object()
        .and_then(|clips| clips.keys().next())
        .expect("夹具的音轨必须有一条摆放")
        .to_owned();
    let node = project["routing_graph"]["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .filter_map(Value::as_str)
        .find(|id| **id != master)
        .expect("非主总线节点")
        .to_owned();
    let (lane_name, lane_tick) = tracks
        .values()
        .filter_map(|track| track["automation_lanes"].as_array())
        .flat_map(|lanes| lanes.iter())
        .find_map(|lane| {
            let target = lane["target"].as_object()?.keys().next()?.clone();
            if target != "TrackVolume" && target != "TrackPan" {
                return None;
            }
            let tick = lane["points"].as_array()?.first()?["tick"].as_u64()?;
            Some((target, tick))
        })
        .expect("TrackVolume/TrackPan 泳道");
    let _ = (&clip, &node);
    let ghost = "01J8ZQ00000000000000000999";
    let valid_device = serde_json::json!({
        "deviceId": "01J8ZQ000000000000000000DV", "name": "Probe",
        "kind": "InternalEffect", "bypassed": false, "latencySamples": 0, "params": [],
    });

    let cases: Vec<(&str, Value, &str)> = vec![
        ("add", serde_json::json!({}), "INVALID_PARAMETER_RANGE"),
        ("delete", serde_json::json!({}), "INVALID_PARAMETER_RANGE"),
        (
            "move",
            serde_json::json!({"noteId": note, "deltaTick": 0, "deltaPitch": "x"}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "velocity",
            serde_json::json!({"noteId": note, "velocity": 200}),
            "OUT_OF_RANGE",
        ),
        (
            "removeClip",
            serde_json::json!({"clipId": clip}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "removeTrack",
            serde_json::json!({"trackId": ghost}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "insertDevice",
            serde_json::json!({"trackId": lead, "slotIndex": 999,
            "device": valid_device}),
            "OUT_OF_RANGE",
        ),
        (
            "removeDevice",
            serde_json::json!({"trackId": lead, "deviceId": ghost}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "setParam",
            serde_json::json!({"lane": "TrackVolume", "value": 1e39}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setTrackMute",
            serde_json::json!({"value": "yes"}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setTrackSolo",
            serde_json::json!({"value": 1}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setTrackPolarity",
            serde_json::json!({"value": "yes"}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setTrackDelay",
            serde_json::json!({"delaySamples": 240, "delayMs": 5.0}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setTrackTune",
            serde_json::json!({"tuneCents": "high"}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setClipPlacementOffset",
            serde_json::json!({"trackId": lead, "placementId": placement,
            "offsetSamples": "48"}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setAutomationLane",
            serde_json::json!({"lane": {"lane": "Bogus"}}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "removeAutomationPoint",
            serde_json::json!({"point": {"lane": lane_name,
            "tick": lane_tick, "pointId": ghost}}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            "setRoutingGain",
            serde_json::json!({"edgeId": ghost, "value": 0.0}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "disconnectRouting",
            serde_json::json!({"edgeId": ghost}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "removeRoutingNode",
            serde_json::json!({"nodeId": ghost}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "removeSection",
            serde_json::json!({"sectionId": ghost}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "removeScene",
            serde_json::json!({"sceneId": ghost}),
            "ENTITY_NOT_FOUND",
        ),
        (
            "setScene",
            serde_json::json!({"scene": {"sceneId": ghost, "create": true}}),
            "INVALID_PARAMETER_RANGE",
        ),
    ];
    assert_eq!(cases.len(), 23, "23 个 kind 各一条失败路径");

    let mut requests = vec![
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
    ];
    for (index, (kind, payload, _code)) in cases.iter().enumerate() {
        let mut object = payload.as_object().expect("对象").clone();
        object.insert("kind".to_owned(), Value::from(*kind));
        // 顶层 trackId 必须与 op 自带 trackId 一致（否则判 trackIdConflict），
        // 因此照抄 op 的 trackId，让 ghost 用例仍走到实体查找。
        let envelope_track = object
            .get("trackId")
            .and_then(Value::as_str)
            .unwrap_or(lead.as_str());
        requests.push(req(
            u32::try_from(index).expect("小") + 10,
            "tools/call",
            serde_json::json!({
                "name": "yeban_edit_notes",
                "arguments": {"trackId": envelope_track, "clipId": clip,
                              "ops": [Value::Object(object)]},
            }),
        ));
    }
    requests.push(req_json!(99, "tools/call", "name": "yeban_query_project",
            "arguments": {"fields": ["tracks", "sections", "scenes", "clip_pool.full",
                                     "routing_graph", "master_bus_track_id"],
                          "limit": 1000},));
    let res = session(&requests);
    assert_eq!(
        res.len(),
        26,
        "1 握手 + 1 打开 + 23 次调用 + 1 次回读: {res:?}"
    );

    for (index, (kind, _payload, expected)) in cases.iter().enumerate() {
        let response = &res[index + 2];
        assert!(
            response.get("error").is_none(),
            "`{kind}` 的失败掉进了 JSON-RPC 出口: {response}"
        );
        let result = &response["result"];
        assert_eq!(
            result["status"], "error",
            "`{kind}` 必须被响亮拒绝: {result}"
        );
        let code = result["error"]["code"].as_str().expect("码是字符串");
        assert_eq!(code, *expected, "`{kind}` 的契约码");
        assert!(
            yeban_mcp::tools::ErrorCode::SCHEMA_CONTRACT
                .iter()
                .any(|known| known.as_str() == code),
            "`{kind}` 的码 `{code}` 不在契约 enum 里"
        );
        assert!(
            result["data"].is_null() || result.get("data").is_some(),
            "带内失败必须给出结构化的 `error.data`（哪怕是 null）"
        );
    }
    let after = serde_json::to_string(&res[25]["result"]["data"]["project"]).expect("JSON");
    assert_eq!(after, before, "被拒的调用不得改动工程");
}

/// **方向 4：单条请求/响应的规模端点**（真进程 / 真 stdio）。
#[test]
fn request_and_response_scale_edges_over_stdio() {
    let path = write_container_project("e2e-scale.yeban");
    let ticks_exact: Vec<u64> = (0..256).collect();
    let ticks_over: Vec<u64> = (0..257).collect();
    let bulk: Vec<Value> = (0..1000_u64)
        .map(|index| {
            serde_json::json!({
                "kind": "add",
                "note": {"startTick": index * 480, "pitch": 60, "durationTicks": 480},
            })
        })
        .collect();

    let probe = session(&[
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        req_json!(3, "tools/call", "name": "yeban_query_project",
                "arguments": {"fields": ["tracks", "clip_pool", "master_bus_track_id"],
                              "limit": 1000},),
    ]);
    assert_eq!(probe.len(), 3, "探测会话必须有三条响应: {probe:?}");
    let project = &probe[2]["result"]["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .unwrap_or_else(|| panic!("探测会话的响应不对: {probe:?}"))
        .to_owned();
    let tracks = project["tracks"]
        .as_object()
        .unwrap_or_else(|| panic!("tracks 不是对象: {project:?}"));
    let lead = tracks
        .iter()
        .find(|(id, track)| **id != master && track["kind"] == "Midi")
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| panic!("没有 MIDI 音轨: {project:?}"));
    let clip = project["clip_pool"]
        .as_object()
        .and_then(|pool| pool.keys().next())
        .unwrap_or_else(|| panic!("没有池条目: {project:?}"))
        .clone();

    let res = session(&[
        req_json!(1, "initialize",),
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#.to_owned(),
        req_json!(3, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        req_json!(4, "tools/call", "name": "yeban_edit_notes",
                "arguments": {"trackId": lead, "clipId": clip, "ops": []},),
        req_json!(5, "tools/call", "name": "yeban_edit_notes",
                "arguments": {
                    "trackId": lead, "clipId": clip, "ops": [],
                    "placement": {"kind": "add", "startTick": 0, "durationTicks": 1920},
                },),
        req_json!(6, "tools/call", "name": "yeban_edit_automation",
                "arguments": {"trackId": lead, "lane": "TrackVolume", "ticks": ticks_exact},),
        req_json!(7, "tools/call", "name": "yeban_edit_automation",
                "arguments": {"trackId": lead, "lane": "TrackVolume", "ticks": ticks_over},),
        req_json!(8, "tools/call", "name": "yeban_edit_notes",
                "arguments": {"trackId": lead, "clipId": clip, "ops": bulk,
                              "includeOps": true},),
    ]);
    assert_eq!(res.len(), 8, "8 条请求都必须有响应: {res:?}");

    assert_eq!(
        res[1]["result"]["tools"].as_array().map(Vec::len),
        Some(yeban_mcp::tools::TOOL_COUNT)
    );
    assert_eq!(res[1]["result"]["total"], yeban_mcp::tools::TOOL_COUNT);
    assert!(res[1]["result"].get("nextCursor").is_none());
    let empty = &res[3]["result"];
    assert_eq!(empty["status"], "error", "{empty}");
    assert_eq!(empty["error"]["code"], "INVALID_PARAMETER_RANGE", "{empty}");
    let placed = &res[4]["result"];
    assert_eq!(placed["status"], "success", "{placed}");
    assert_eq!(res[5]["result"]["status"], "success", "{}", res[5]);
    let over = &res[6]["result"];
    assert_eq!(over["status"], "error", "{over}");
    assert_eq!(over["error"]["code"], "INVALID_PARAMETER_RANGE", "{over}");
    assert_eq!(over["error"]["data"]["limit"], 256, "上限必须是字面 256");
    let big = &res[7]["result"];
    assert_eq!(big["status"], "success", "{}", res[7]);
    let ops = big["data"]["proposal"]["ops"]
        .as_array()
        .expect("includeOps 必须回显 op 载荷");
    assert_eq!(ops.len(), 1000, "1000 条 add 必须一条不少地回显");
    let wire = serde_json::to_string(&res[7]).expect("JSON");
    assert!(
        wire.len() > 100 * 1024,
        "1000 条 op 的响应必须真的超过 100 KB（实测 {} 字节）—— 否则可能是被截断了",
        wire.len()
    );
}

/// 用给定实参跑一次真二进制，喂可选 stdin，返回 `(退出码, stdout, stderr)`。
fn run_cli(args: &[&str], stdin: &str) -> (i32, String, String) {
    use std::io::Write as _;

    let bin = bin_path();
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn yeban-mcp");
    {
        let mut sink = child.stdin.take().expect("stdin");
        if !stdin.is_empty() {
            let _ = sink.write_all(stdin.as_bytes());
        }
    }
    let output = child.wait_with_output().expect("等待子进程");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// **CLI 面是已发布的契约**：`--help` 的用法文本、未知实参的退出码与报文。
#[test]
fn the_cli_surface_is_a_published_contract() {
    let (code, out, _err) = run_cli(&["--help"], "");
    assert_eq!(code, 0, "--help 必须成功退出");
    for flag in [
        "--stdio",
        "--print-token",
        "--token-file",
        "--scopes",
        "--test-mode",
        "--enable-mcp-http",
        "-h, --help",
    ] {
        assert!(out.contains(flag), "用法文本必须列出 `{flag}`: {out}");
    }
    let (code, _out, err) = run_cli(&["--probe-unknown"], "");
    assert_eq!(code, 2, "未知实参必须用退出码 2");
    assert!(
        err.contains("--probe-unknown"),
        "报文必须点名未知实参: {err}"
    );
    assert!(err.contains("用法:"), "未知实参也要打用法: {err}");
    let (code, _out, err) = run_cli(&["--token-file"], "");
    assert_eq!(code, 2, "缺值的实参必须用退出码 2");
    assert!(!err.is_empty());
}

/// **`--print-token` 的平台契约**：全平台"生成一次、之后复用"。
#[test]
fn the_print_token_flag_writes_then_reuses_the_token_file() {
    let path = scratch().join(format!("cli-token-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let shown = path.display().to_string();

    let (code, out, err) = run_cli(&["--print-token", "--token-file", &shown], "");
    assert!(err.contains("权限 0600"), "必须报出权限 0600: {err}");

    assert_eq!(code, 0, "--print-token 必须成功退出: {err}");
    let token = out.trim();
    assert!(
        token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "stdout 上必须是一枚 64 位十六进制令牌: {token:?}"
    );
    assert!(err.contains("已生成"), "第一次必须报「已生成」: {err}");
    assert!(err.contains(&shown), "必须报出令牌文件路径: {err}");
    let first = std::fs::read_to_string(&path).expect("令牌文件必须落盘");

    let (code, out2, err2) = run_cli(&["--print-token", "--token-file", &shown], "");
    assert_eq!(code, 0);
    assert_eq!(out2.trim(), token, "第二次必须复用同一枚令牌");
    assert!(err2.contains("已复用"), "第二次必须报「已复用」: {err2}");
    assert_eq!(
        std::fs::read_to_string(&path).expect("令牌文件还在"),
        first,
        "复用不得改写令牌文件"
    );
    let _ = std::fs::remove_file(&path);
}

/// **`--test-mode` 在进程退出时被如实报出**（`模式 production` vs `模式 test`）。
#[test]
fn the_test_mode_flag_is_reported_by_the_process() {
    let path = scratch().join(format!("cli-mode-{}.txt", std::process::id()));
    let shown = path.display().to_string();
    let initialize = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n";

    let (code, _out, err) = run_cli(&["--stdio", "--token-file", &shown], initialize);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("模式 production"), "缺省必须是生产模式: {err}");

    let (code, _out, err) = run_cli(
        &["--stdio", "--test-mode", "--token-file", &shown],
        initialize,
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains("模式 test"),
        "`--test-mode` 必须报到 stderr: {err}"
    );
    let _ = std::fs::remove_file(&path);
}

/// **`#214` 的生产形状判据**：真的 spawn **两次** `yeban-mcp`（每个进程在启动时各读一次
#[test]
fn two_processes_render_the_same_wav_bytes() {
    let project = write_container_project("e2e-wav-repro.yeban");
    let dir = scratch().join("wav-repro");
    std::fs::create_dir_all(&dir).expect("建 wav-repro 目录");

    let mut results = Vec::new();
    for (index, name) in ["first.wav", "second.wav"].into_iter().enumerate() {
        if index == 1 {
            std::thread::sleep(Duration::from_millis(1_100));
        }
        let out = dir.join(name);
        let responses = session(&[
            req_json!(1, "tools/call", "name": "yeban_open_project",
                    "arguments": {"path": project.display().to_string()},),
            req_json!(2, "tools/call", "name": "yeban_render_master",
                    "arguments": {
                        "format": "wav",
                        "sampleRate": 48000,
                        "overwrite": true,
                        "path": out.display().to_string(),
                    },),
        ]);
        assert_eq!(
            responses.len(),
            2,
            "open + render 必须各有一行响应: {responses:?}"
        );
        let rendered = responses[1]["result"].clone();
        assert_eq!(rendered["status"], "success", "{rendered}");
        results.push((out, rendered));
    }

    let (first_path, first) = &results[0];
    let (second_path, second) = &results[1];
    let first_bytes = std::fs::read(first_path).expect("第一份产物");
    let second_bytes = std::fs::read(second_path).expect("第二份产物");
    assert_eq!(
        first_bytes.len(),
        second_bytes.len(),
        "两次的文件长度必须相同"
    );
    assert_eq!(
        first_bytes, second_bytes,
        "两次独立进程渲染同一工程必须逐字节相同 (#214)"
    );
    assert_eq!(first["data"]["sha256"], second["data"]["sha256"]);
    assert_eq!(
        first["data"]["masterDigest"], second["data"]["masterDigest"],
        "PCM 摘要也必须相同"
    );
    assert_ne!(
        first["data"]["renderedAtUnixMs"], second["data"]["renderedAtUnixMs"],
        "两次进程必须读到不同的墙钟，判据才有牙"
    );
    assert_eq!(
        first["data"]["bwf"]["originationDate"],
        second["data"]["bwf"]["originationDate"]
    );
    assert_eq!(
        first["data"]["bwf"]["originationTime"],
        second["data"]["bwf"]["originationTime"]
    );
}

/// 手写一份 24-bit 单声道 PCM WAV（常量值；⛔ 不用被测写入器自证）。
fn write_constant_wav_24(path: &std::path::Path, value: f64, frames: usize, sample_rate: u32) {
    let scaled = (value * ((1_i32 << 23) - 1) as f64).round() as i32;
    let mut data = Vec::with_capacity(frames * 3);
    for _ in 0..frames {
        data.extend_from_slice(&scaled.to_le_bytes()[..3]);
    }
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::try_from(36 + data.len()).expect("小").to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 3).to_le_bytes());
    out.extend_from_slice(&3_u16.to_le_bytes());
    out.extend_from_slice(&24_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::try_from(data.len()).expect("小").to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, &out).expect("写常量样本夹具");
}

/// 写一份**绑了采样器**的真容器工程，返回 `(工程路径, 期望的 sfz 读数行前缀)`。
fn write_sampler_container_project(name: &str) -> PathBuf {
    let dir = scratch().join("sampler-e2e");
    std::fs::create_dir_all(&dir).expect("建采样器夹具目录");
    write_constant_wav_24(&dir.join("tone.wav"), 0.5, 48_000, 48_000);
    std::fs::write(
        dir.join("tone.sfz"),
        "<region> sample=tone.wav lokey=0 hikey=127 pitch_keycenter=60\n",
    )
    .expect("写 SFZ 夹具");
    let mut project = yeban_model::samples::filled_project();
    let track_id = project
        .tracks
        .values()
        .find(|track| {
            track.kind == yeban_model::TrackKind::Midi
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| entry.content.notes().is_some())
                })
        })
        .expect("样本工程必须有一条带音符的 MIDI 轨")
        .id;
    project.tracks.get_mut(&track_id).expect("轨").sampler = Some(yeban_model::SamplerBinding {
        note_octave_override: None,
        path: dir.join("tone.sfz").display().to_string(),
    });
    project.validate().expect("夹具工程必须合法");
    let history = serde_json::to_vec(&CommitGraph::new()).expect("空图谱 JSON");
    let assets: BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &history, &assets).expect("写真容器");
    let path = scratch().join(name);
    std::fs::write(&path, bytes).expect("写容器工程");
    path
}

/// ⭐ 判据 5（stdio 腿）：**真二进制**读一份绑了采样器的容器工程，`yeban_render_master`
#[test]
fn the_stdio_binary_really_renders_a_bound_sampler() {
    let bound = write_sampler_container_project("sampler-bound.yeban");
    let plain = write_container_project("sampler-plain.yeban");
    let out_bound = scratch().join("sampler-bound.wav");
    let out_plain = scratch().join("sampler-plain.wav");

    let res = session(&[
        req_json!(1, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": bound.display().to_string()},),
        req_json!(2, "tools/call", "name": "yeban_render_master",
                "arguments": {
                    "format": "wav",
                    "sampleRate": 48000,
                    "overwrite": true,
                    "path": out_bound.display().to_string(),
                },),
        req_json!(3, "tools/call", "name": "yeban_close_project", "arguments": {},),
        req_json!(4, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": plain.display().to_string()},),
        req_json!(5, "tools/call", "name": "yeban_render_master",
                "arguments": {
                    "format": "wav",
                    "sampleRate": 48000,
                    "overwrite": true,
                    "path": out_plain.display().to_string(),
                },),
    ]);

    assert_eq!(
        res[2]["result"]["status"], "success",
        "关闭前一个会话必须成功: {}",
        res[2]["result"]
    );
    assert_eq!(
        res[3]["result"]["status"], "success",
        "打开未绑采样器的工程必须成功: {}",
        res[3]["result"]
    );
    assert_eq!(res.len(), 5, "响应条数必须等于请求条数");
    let bound_result = &res[1]["result"];
    let plain_result = &res[4]["result"];
    assert_eq!(bound_result["status"], "success", "{bound_result}");
    assert_eq!(plain_result["status"], "success", "{plain_result}");
    let sha_bound = bound_result["data"]["sha256"].as_str().expect("sha256");
    let sha_plain = plain_result["data"]["sha256"].as_str().expect("sha256");
    let peak_bound = bound_result["data"]["peak"]["before"]
        .as_f64()
        .expect("peak");
    let peak_plain = plain_result["data"]["peak"]["before"]
        .as_f64()
        .expect("peak");
    let label = bound_result["data"]["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| !source["sampler"].is_null())
        .unwrap_or_else(|| panic!("stdio 腿必须报出 per-track 采样器读数: {bound_result}"))
        ["sampler"]["label"]
        .as_str()
        .expect("label")
        .to_owned();
    println!("### stdio 腿 sha256（逐字）: 绑={sha_bound} 未绑={sha_plain}");
    println!("### stdio 腿峰值: 绑={peak_bound:.9} 未绑={peak_plain:.9}");
    println!("### stdio 腿 per-track 读数（逐字）: {label}");

    assert_ne!(sha_bound, sha_plain, "绑了采样器的导出必须真的不同");
    assert_ne!(
        peak_bound.to_bits(),
        peak_plain.to_bits(),
        "峰值必须真的不同"
    );
    assert!(
        label.starts_with("sfz(tracks=1 regions=1 samples=1 silent=0"),
        "per-track 读数形状必须与 --export-wav 同形: {label}"
    );
    assert!(label.contains("missing=[]"), "不得有缺失样本: {label}");
    assert!(
        !bound_result["data"]["unsupported"]
            .as_array()
            .expect("unsupported")
            .iter()
            .any(|key| key == "sfzSampler"),
        "采样器已经真的被渲染 ⇒ 不许再报 sfzSampler"
    );
}

/// 写一份**每条轨都 +24 dB** 的真容器工程（必然削波），返回 `(路径, 响应用的 wav 路径)`。
fn write_clipping_container_project(name: &str) -> PathBuf {
    let mut project = yeban_model::samples::filled_project();
    for track in project.tracks.values_mut() {
        track.volume_db = 24.0;
    }
    project.validate().expect("过载夹具工程必须合法");
    let history = serde_json::to_vec(&CommitGraph::new()).expect("空图谱 JSON");
    let assets: BTreeMap<_, _> = yeban_model::samples::filled_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &history, &assets).expect("写真容器");
    let path = scratch().join(name);
    std::fs::write(&path, bytes).expect("写容器工程");
    path
}

/// ⭐ 判据 5（stdio 腿）：真二进制渲染一份**会削波**的工程 ⇒ 响应里恰好一条
#[test]
fn the_stdio_binary_warns_when_the_export_clips() {
    let project_path = write_clipping_container_project("clip-warning.yeban");
    let out = scratch().join("clip-warning.wav");
    let res = session(&[
        req_json!(1, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": project_path.display().to_string()},),
        req_json!(2, "tools/call", "name": "yeban_render_master",
                "arguments": {
                    "format": "wav",
                    "sampleRate": 48000,
                    "overwrite": true,
                    "path": out.display().to_string(),
                },),
    ]);
    assert_eq!(res.len(), 2, "两行请求 ⇒ 两行响应");
    let opened = &res[0]["result"];
    assert_eq!(opened["status"], "success", "{opened}");
    let rendered = &res[1]["result"];
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    let warnings = data["warnings"].as_array().expect("warnings");
    println!(
        "### stdio 腿削波读数（逐字）: clippedSamples={} truePeakDbtp={} suggestedTrimDb={} warnings={}",
        data["clippedSamples"],
        data["truePeakDbtp"],
        warnings
            .iter()
            .find(|warning| warning["code"] == "exportClipping")
            .map_or(serde_json::Value::Null, |warning| {
                warning["suggestedTrimDb"].clone()
            }),
        serde_json::to_string(warnings).expect("warnings")
    );
    assert!(
        data["clippedSamples"].as_u64().unwrap_or(0) > 0,
        "夹具必须真的削波（否则本条没有前提）: {data}"
    );
    let clipping: Vec<&serde_json::Value> = warnings
        .iter()
        .filter(|warning| warning["code"] == "exportClipping")
        .collect();
    assert_eq!(
        clipping.len(),
        1,
        "削波工程必须恰好一条 exportClipping 预警: {data}"
    );
    let warning = clipping[0];
    assert_eq!(warning["code"], "exportClipping", "{warning}");
    assert_eq!(
        warning["clippedSamples"], data["clippedSamples"],
        "警告的 clippedSamples 必须与顶层一致: {warning}"
    );
    assert_eq!(
        warning["truePeakDbtp"], data["truePeakDbtp"],
        "警告的 truePeakDbtp 必须与顶层一致: {warning}"
    );
    assert_eq!(
        warning["headroomDb"], data["headroomDb"],
        "警告的 headroomDb 必须与顶层一致: {warning}"
    );
    assert_eq!(
        data["normalize"]["applied"], false,
        "默认导出不得自动归一化: {data}"
    );
    assert!(
        data["request"]["targetLufs"].is_null(),
        "默认导出不得隐含 targetLufs: {data}"
    );
    assert!(
        warning["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("yeban_edit_notes")),
        "警告必须给可执行的修正路径: {warning}"
    );
    assert_eq!(
        warning["suggestedTrimDbFormula"], "suggestedTrimDb = -(ceil(truePeakDbtp * 2) / 2)",
        "{warning}"
    );
    assert!(
        warning["suggestedTrimDb"]
            .as_f64()
            .is_some_and(|value| value < 0.0),
        "必须给出负的 trim 建议: {warning}"
    );
    assert!(
        warning["loudestSource"]["track"].is_string(),
        "必须点名最响的源: {warning}"
    );
    let sources = data["sources"].as_array().expect("sources");
    assert!(!sources.is_empty(), "{data}");
    for source in sources {
        let peak = source["peak"].as_f64().expect("sources[].peak 必须是数");
        if peak > 0.0 {
            assert!(
                source["peakDbfs"].is_number(),
                "有信号的源必须有 peakDbfs: {source}"
            );
        } else {
            assert_eq!(
                source["peakDbfs"],
                serde_json::Value::Null,
                "静音源的 peakDbfs 必须是 null（⛔ 不写 -inf / 0）: {source}"
            );
        }
    }
}

/// **T-FIX-2016753**：`yeban_render_master` 的 `format=flac` 必须产出**真的** 24-bit FLAC 流，
/// 且回执口径（container/bitDepth/headerBytes）与有损分支一致；枚举外值必须响亮拒绝。
#[test]
fn render_master_flac_is_a_real_24bit_flac_stream() {
    let project = write_container_project("e2e-flac.yeban");
    let dir = scratch().join("flac");
    std::fs::create_dir_all(&dir).expect("建 flac 目录");
    let out = dir.join("master.flac");
    let _ = std::fs::remove_file(&out);

    let responses = session(&[
        req_json!(1, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": project.display().to_string()},),
        req_json!(2, "tools/call", "name": "yeban_render_master",
                "arguments": {
                    "format": "flac",
                    "sampleRate": 48000,
                    "overwrite": true,
                    "path": out.display().to_string(),
                },),
        req_json!(3, "tools/call", "name": "yeban_render_master",
                "arguments": {"format": "alac", "sampleRate": 48000},),
    ]);
    assert_eq!(responses.len(), 3, "三条请求 ⇒ 三条响应: {responses:?}");

    let rendered = &responses[1]["result"];
    assert_eq!(rendered["status"], "success", "{rendered}");
    let data = &rendered["data"];
    assert_eq!(data["container"], "FLAC", "{data}");
    assert_eq!(data["bitDepth"], 24, "{data}");
    assert_eq!(data["headerBytes"], 0, "{data}");
    assert_eq!(data["channels"], 2, "{data}");
    assert_eq!(data["sampleRate"], 48000, "{data}");

    let bytes = std::fs::read(&out).expect("FLAC 产物必须落盘");
    assert!(bytes.len() > 4, "FLAC 不得为空: {} B", bytes.len());
    assert_eq!(&bytes[..4], b"fLaC", "必须以 FLAC 标记开头");
    // STREAMINFO（RFC 9639 §8.2）：4 字节 "fLaC" 标记 + 4 字节块头（类型 0、24 位长度）后是 18 字节块体。
    assert_eq!(bytes[4] & 0x7f, 0, "首块必须是 STREAMINFO");
    let info = &bytes[8..8 + 18];
    let sample_rate =
        (u32::from(info[10]) << 12) | (u32::from(info[11]) << 4) | (u32::from(info[12]) >> 4);
    let bits_per_sample = ((u32::from(info[12]) & 0x01) << 4 | u32::from(info[13]) >> 4) + 1;
    let channels = ((u32::from(info[12]) >> 1) & 0x07) + 1;
    assert_eq!(sample_rate, 48000, "STREAMINFO 采样率必须与请求一致");
    assert_eq!(bits_per_sample, 24, "STREAMINFO 位深必须为 24");
    assert_eq!(channels, 2, "STREAMINFO 声道数必须为 2");
    assert_eq!(
        data["sha256"], rendered["data"]["sha256"],
        "回执 sha256 必须非空"
    );
    assert_ne!(rendered["data"]["sha256"], "", "回执必须带产物摘要");

    let rejected = &responses[2]["result"];
    assert_ne!(
        rejected["status"], "success",
        "枚举外值必须拒绝: {rejected}"
    );
    let supported = rejected["error"]["data"]["supportedFormats"]
        .as_array()
        .expect("拒绝载荷必须带 supportedFormats");
    let names: Vec<&str> = supported.iter().filter_map(Value::as_str).collect();
    assert!(
        names.contains(&"flac"),
        "supportedFormats 必须含 flac: {names:?}"
    );
    assert_eq!(names.len(), 6, "支持的格式应为六种: {names:?}");
}

/// T-FIX-2019767（审计 R1747-2）：MCP connectRouting 建违反端点种类
/// 矩阵的边（SendToAux → Master）必须响亮拒绝，fault 带 reason。
#[test]
fn connect_routing_matrix_violation_is_rejected_over_stdio() {
    let path = write_container_project("e2e-routing-matrix.yeban");
    let probe = session(&[
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        req_json!(3, "tools/call", "name": "yeban_query_project",
                "arguments": {"fields": ["tracks", "clip_pool", "master_bus_track_id"],
                              "limit": 1000},),
    ]);
    let project = &probe[2]["result"]["data"]["project"];
    let master = project["master_bus_track_id"]
        .as_str()
        .unwrap_or_else(|| panic!("探测会话的响应不对: {probe:?}"))
        .to_owned();
    let tracks = project["tracks"]
        .as_object()
        .unwrap_or_else(|| panic!("tracks 不是对象: {project:?}"));
    let lead = tracks
        .iter()
        .find(|(id, track)| **id != master && track["kind"] == "Midi")
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| panic!("没有 MIDI 音轨: {project:?}"));
    let clip = project["clip_pool"]
        .as_object()
        .and_then(|pool| pool.keys().next())
        .unwrap_or_else(|| panic!("没有池条目: {project:?}"))
        .clone();
    let edge_id = yeban_model::samples::demo_id("Q9").to_string();

    let res = session(&[
        req_json!(1, "initialize",),
        req_json!(2, "tools/call", "name": "yeban_open_project",
                "arguments": {"path": path.display().to_string()},),
        req_json!(3, "tools/call", "name": "yeban_edit_notes",
                "arguments": {
                    "trackId": lead, "clipId": clip,
                    "ops": [{
                        "kind": "connectRouting",
                        "edgeId": edge_id,
                        "sourceNode": lead,
                        "destinationNode": master,
                        "edgeKind": "SendToAux",
                    }],
                },),
    ]);
    let rejected = &res[2]["result"];
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected["error"]["code"], "INVALID_PARAMETER_RANGE",
        "{rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["reason"], "routingEdgeKindMismatch",
        "fault 必须带矩阵拒绝 reason: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["edgeKind"], "SendToAux",
        "fault 必须指明被拒边的种类: {rejected}"
    );
    assert_eq!(
        rejected["error"]["data"]["destinationKind"], "Master",
        "fault 必须指明目标端点种类: {rejected}"
    );
}
