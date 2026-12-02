//! T-FIX-158：远程 demo 下载核心的判据（本地夹具服务器，不依赖真 GitHub）。

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;

use sha2::{Digest as _, Sha256};
use yeban_app::demo_download::{
    CancelFlag, DEMOS, DemoSpec, DownloadError, DownloadEvent, DownloadOutcome, ExpectedKind,
    cached_cover, cached_project, cover_url, download_demo, download_to, download_to_expected,
    encode_segment, is_complete, is_cover_downloaded, is_downloaded, looks_like_container,
    looks_like_cover, part_path,
    project_url,
};

/// 夹具清单条目：大小与 SHA-256 都按实际夹具字节现算。
///
/// 生产清单一律来自 [`DEMOS`] 的静态常量；测试里服务的是假容器，所以用一个
/// 同形状的 `DemoSpec`，把期望值钉在夹具字节上。摘要是 `&'static str`，用
/// `Box::leak` 泄漏一份（测试进程内可忽略）。
fn fixture_spec(body: &[u8]) -> DemoSpec {
    let digest = Sha256::digest(body);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    let sha256: &'static str = Box::leak(hex.into_boxed_str());
    DemoSpec {
        dir: "demo",
        file: "fixture.yeban",
        cover: "fixture.png",
        title: "fixture",
        genre: "未标注",
        size_bytes: body.len() as u64,
        sha256,
    }
}

/// 一个真实可装载的 `.yeban` 容器（工程 + 空 history，不含资产）。
fn valid_container() -> Vec<u8> {
    let project = yeban_model::samples::filled_project();
    yeban_model::container::write_project_container(
        &project,
        &[],
        &std::collections::BTreeMap::new(),
    )
    .expect("写合法容器")
}

/// 用真实文件路径跑公开的 `looks_like_container`（判据不复制 ZIP 解析逻辑）。
fn looks_like_container_body(bytes: &[u8]) -> bool {
    let root = temp_root("precheck");
    let path = root.join("container.yeban");
    std::fs::write(&path, bytes).expect("写预检夹具");
    let ok = looks_like_container(&path);
    let _ = std::fs::remove_dir_all(&root);
    ok
}

/// 把首个中央目录头签名 `PK\x01\x02` 改坏，保留文件头与 EOCD。
fn corrupt_central_directory(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    let at = bytes
        .windows(4)
        .position(|window| window == b"PK\x01\x02")
        .expect("合法容器必须有中央目录");
    bytes[at..at + 4].copy_from_slice(b"BAD!");
    bytes
}

/// 翻转中央目录前的一个数据字节：长度不变、中央目录仍可解析，但摘要变了。
fn mutate_payload_byte(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    let at = bytes
        .windows(4)
        .position(|window| window == b"PK\x01\x02")
        .expect("合法容器必须有中央目录");
    let target = at.checked_sub(1).expect("中央目录前必须有数据");
    bytes[target] ^= 0x01;
    bytes
}

/// 起一个只回答 `requests` 次的极简 HTTP 服务器；返回 (基址, 收到的请求路径列表句柄)。
fn serve(body: Vec<u8>, requests: usize) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定端口");
    let addr = listener.local_addr().expect("地址");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_thread = Arc::clone(&seen);
    std::thread::spawn(move || {
        for _ in 0..requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(path) = text.split_whitespace().nth(1) {
                seen_thread.lock().unwrap().push(path.to_owned());
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}"), seen)
}

/// 起一个只回答一次、声明完整长度但只发送 `prefix` 的服务器；用于
/// 模拟“响应已开始、读取中途断流”。
fn serve_prefix(prefix: Vec<u8>, declared_len: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定端口");
    let addr = listener.local_addr().expect("地址");
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {declared_len}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&prefix);
        let _ = stream.flush();
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    format!("http://{addr}")
}

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-demo-dl-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

/// 起一个声明 `declared` 长度、实际只发 `body` 字节后就断开的服务器
/// （不完整下载的夹具）。
fn serve_short(declared: usize, body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定端口");
    let addr = listener.local_addr().expect("地址");
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {declared}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&body);
        let _ = stream.flush();
        // 随即关闭：客户端收到的字节少于声明值。
    });
    format!("http://{addr}")
}

/// T-FIX-640：断言事件序列以**恰好一次** `Failed` 结尾（无 Finished、无
/// Cancelled）；`want` 给出时再断言 Failed 报文含该子串。
fn assert_failed_terminal(events: &[DownloadEvent], want: Option<&str>) {
    assert!(
        matches!(events.last(), Some(DownloadEvent::Failed(_))),
        "事件序列必须以 Failed 结尾: {events:?}"
    );
    let failed: Vec<&String> = events
        .iter()
        .filter_map(|event| match event {
            DownloadEvent::Failed(reason) => Some(reason),
            _ => None,
        })
        .collect();
    assert_eq!(failed.len(), 1, "Failed 必须恰好出现一次: {events:?}");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, DownloadEvent::Finished(_))),
        "失败路径不得发 Finished: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, DownloadEvent::Cancelled)),
        "失败路径不得发 Cancelled: {events:?}"
    );
    if let Some(want) = want {
        assert!(
            failed[0].contains(want),
            "Failed 报文应含 {want:?}，实为 {:?}",
            failed[0]
        );
    }
}

#[test]
fn manifest_lists_eight_unique_demos() {
    assert_eq!(DEMOS.len(), 8);
    let mut dirs: Vec<&str> = DEMOS.iter().map(|spec| spec.dir).collect();
    dirs.sort_unstable();
    dirs.dedup();
    assert_eq!(dirs.len(), 8, "子目录必须两两不同");
    let base = "http://example.invalid/base";
    // ⭐ T-FIX-158 返工：清单必须与 gradetwo/yeban-extras 的 `demos/` **逐字**对应
    //    （目录名、工程名与封面名都只用干净歌名，不带 `_男声` / `_叙事版` 等后缀），
    //    且中文段一律百分号编码 —— http 1.5 的 URI 不接受 ≥127 的字节。
    let spec = DEMOS
        .iter()
        .find(|spec| spec.title == "雨声太吵")
        .expect("清单必须有《雨声太吵》");
    assert_eq!(
        project_url(base, spec),
        "http://example.invalid/base/%E9%9B%A8%E5%A3%B0%E5%A4%AA%E5%90%B5/%E9%9B%A8%E5%A3%B0%E5%A4%AA%E5%90%B5.yeban"
    );
    assert_eq!(
        cover_url(base, spec),
        "http://example.invalid/base/%E9%9B%A8%E5%A3%B0%E5%A4%AA%E5%90%B5/%E9%9B%A8%E5%A3%B0%E5%A4%AA%E5%90%B5.png"
    );
    // 每条 URL 都必须是纯 ASCII（否则 ureq 在发请求前就解析失败）。
    // 工程与封面只用干净歌名：工程是 `<歌名>.yeban`，封面是 `<歌名>.png/.jpg`。
    for spec in &DEMOS {
        let url = project_url(base, spec);
        assert!(url.is_ascii(), "URL 必须纯 ASCII: {url}");
        assert_eq!(spec.dir, spec.title, "demo 目录名必须是干净歌名");
        assert_eq!(
            spec.file,
            format!("{}.yeban", spec.title),
            "工程名必须是干净歌名加 .yeban"
        );
        assert!(
            spec.cover == format!("{}.png", spec.title)
                || spec.cover == format!("{}.jpg", spec.title),
            "封面名必须是干净歌名加图片后缀: {}",
            spec.cover
        );
        assert!(spec.size_bytes > 0, "{} 必须登记正数大小", spec.title);
        assert_eq!(
            spec.sha256.len(),
            64,
            "{} 的 SHA-256 必须恰好 64 位: {:?}",
            spec.title,
            spec.sha256
        );
        assert!(
            spec.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{} 的 SHA-256 必须是十六进制: {:?}",
            spec.title,
            spec.sha256
        );
    }
}

/// T-FIX-2003143：下载内容必须是**清单登记的那一份**，不是“随便一个合法容器”。
///
/// 红对照：删掉 `download_to_inner` 里的 SHA-256 对账后，本判据会把替换体
/// 当成功放行（正式文件落位）；绿态必须返回 `ChecksumMismatch` 且不留文件。
#[test]
fn substituted_container_with_matching_size_is_rejected_by_sha256() {
    let expected_body = valid_container();
    let served_body = mutate_payload_byte(&expected_body);
    assert_eq!(
        expected_body.len(),
        served_body.len(),
        "夹具必须同长，只测摘要"
    );
    assert!(
        looks_like_container_body(&expected_body),
        "期望体必须是合法容器"
    );
    assert!(
        looks_like_container_body(&served_body),
        "服务体必须是合法容器"
    );
    let spec = fixture_spec(&expected_body);
    let (base, _seen) = serve(served_body, 1);
    let root = temp_root("sha-substitution");
    let target = root.join("demo").join("substitution.yeban");
    let url = format!("{base}/demo/substitution.yeban");
    let mut events = Vec::new();
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("合法容器但摘要不符必须被拒");
    assert_eq!(error.0, DownloadError::ChecksumMismatch);
    assert!(
        error.1.contains("SHA-256") && error.1.contains("期望") && error.1.contains("实际"),
        "摘要失败必须点名期望/实际: {:?}",
        error.1
    );
    assert_failed_terminal(&events, Some("SHA-256"));
    assert!(!target.exists(), "摘要不符不得留下正式文件");
    assert!(!part_path(&target).exists(), "摘要不符不得留下 .part");
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-2003143：字节数不足、但魔数可读的响应必须先按大小拒绝。
///
/// 旧实现只看 `PK\x03\x04`，这种“可读的短文件”会被当成成功；本判据要求
/// `SizeMismatch`，且事件终态恰好一次 Failed。
#[test]
fn truncated_but_readable_container_is_rejected_by_size() {
    let expected_body = b"PK\x03\x04short-but-expected-longer";
    let served_body = b"PK\x03\x04short";
    let spec = fixture_spec(expected_body);
    let (base, _seen) = serve(served_body.to_vec(), 1);
    let root = temp_root("size-truncated");
    let target = root.join("demo").join("truncated.yeban");
    let url = format!("{base}/demo/truncated.yeban");
    let mut events = Vec::new();
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("字节数不符必须被拒");
    assert_eq!(error.0, DownloadError::SizeMismatch);
    assert!(
        error.1.contains("期望") && error.1.contains("实际"),
        "大小失败必须点名期望/实际: {:?}",
        error.1
    );
    assert_failed_terminal(&events, Some("大小"));
    assert!(!target.exists(), "大小不符不得留下正式文件");
    assert!(!part_path(&target).exists(), "大小不符不得留下 .part");
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-2003143：清单缺失完整性元数据时必须**下载前**响亮失败，
/// ⛔ 不许退化成“只看容器魔数”的静默放行。
#[test]
fn missing_integrity_is_a_loud_preflight_failure() {
    let mut spec = fixture_spec(b"PK\x03\x04payload");
    spec.sha256 = "";
    let root = temp_root("integrity");
    let target = root.join("demo").join("missing.yeban");
    let mut events = Vec::new();
    // 死链也不会被访问：预检先失败，错误必须是清单缺陷而不是 Network。
    let error = download_to(
        "http://127.0.0.1:9/demo/missing.yeban",
        &spec,
        &target,
        &CancelFlag::new(),
        |event| events.push(event),
    )
    .expect_err("缺摘要必须失败");
    assert_eq!(error.0, DownloadError::InvalidIntegrity);
    assert!(
        error.1.contains("SHA-256") && error.1.contains("清单"),
        "必须点名清单缺 SHA-256: {:?}",
        error.1
    );
    assert_failed_terminal(&events, Some("SHA-256"));
    assert!(!target.exists());
    assert!(!part_path(&target).exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn download_reports_monotonic_progress_and_lands_the_file() {
    let body = valid_container();
    let spec = fixture_spec(&body);
    let (base, seen) = serve(body.clone(), 1);
    let root = temp_root("ok");
    let target = root.join("demo").join("a.yeban");
    let url = format!("{base}/demo/a.yeban");

    let mut events = Vec::new();
    let path = download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect("下载必须成功");
    assert_eq!(path, target);
    assert!(target.is_file(), "正式文件必须落位");
    assert!(!part_path(&target).exists(), "半成品必须已改名，不留 .part");
    assert_eq!(std::fs::read(&target).unwrap(), body);
    assert!(looks_like_container(&target), "合法容器必须通过结构预检");
    assert_eq!(seen.lock().unwrap().as_slice(), ["/demo/a.yeban"]);

    let progresses: Vec<(u64, Option<u64>)> = events
        .iter()
        .filter_map(|event| match event {
            DownloadEvent::Progress { received, total } => Some((*received, *total)),
            _ => None,
        })
        .collect();
    assert!(!progresses.is_empty(), "必须发出进度事件");
    assert!(
        progresses.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "进度必须单调不减: {progresses:?}"
    );
    assert_eq!(progresses.last().unwrap().0, body.len() as u64);
    assert_eq!(progresses.last().unwrap().1, Some(body.len() as u64));
    assert!(matches!(events.last(), Some(DownloadEvent::Finished(_))));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn corrupt_payload_is_rejected_and_leaves_no_file() {
    let body = b"not a container".to_vec();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("corrupt");
    let target = root.join("demo").join("bad.yeban");
    let url = format!("{base}/demo/bad.yeban");
    let error =
        download_to(&url, &spec, &target, &CancelFlag::new(), |_| {}).expect_err("非容器必须被拒");
    assert_eq!(error.0, DownloadError::Corrupt);
    assert!(!target.exists(), "校验失败不得留下正式文件");
    assert!(!part_path(&target).exists(), "校验失败不得留下半成品");
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-638：魔数正确但 ZIP 结构被截断的响应必须判为 Corrupt，
/// 不留正式文件 / `.part`，`is_downloaded` 也不得认它。
#[test]
fn truncated_magic_container_is_rejected_and_not_downloaded() {
    let body = valid_container();
    let truncated = body[..body.len() / 2].to_vec();
    assert!(
        truncated.starts_with(b"PK\x03\x04"),
        "夹具必须以 ZIP 魔数开头"
    );
    let spec = fixture_spec(&truncated);
    let (base, _seen) = serve(truncated, 1);
    let root = temp_root("truncated-magic");
    let target = root.join("demo").join("truncated-magic.yeban");
    let url = format!("{base}/demo/truncated-magic.yeban");
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |_| {})
        .expect_err("截断容器必须被拒");
    assert_eq!(error.0, DownloadError::Corrupt);
    assert!(!target.exists(), "校验失败不得留下正式文件");
    assert!(!part_path(&target).exists(), "校验失败不得留下半成品");
    assert!(!is_downloaded(&root, &spec), "截断容器不得判为已下载");
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-638：文件头与 EOCD 都在、只坏了中央目录签名的容器也必须拒绝。
#[test]
fn bad_central_directory_is_rejected_and_not_downloaded() {
    let body = corrupt_central_directory(&valid_container());
    assert!(body.starts_with(b"PK\x03\x04"), "夹具必须以 ZIP 魔数开头");
    assert!(
        !looks_like_container_body(&body),
        "坏中央目录夹具本身必须预检失败"
    );
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("bad-central");
    let target = root.join("demo").join("bad-central.yeban");
    let url = format!("{base}/demo/bad-central.yeban");
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |_| {})
        .expect_err("坏中央目录必须被拒");
    assert_eq!(error.0, DownloadError::Corrupt);
    assert!(!target.exists(), "校验失败不得留下正式文件");
    assert!(!part_path(&target).exists(), "校验失败不得留下半成品");
    assert!(!is_downloaded(&root, &spec), "坏中央目录不得判为已下载");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn mid_stream_read_failure_cleans_part_and_target() {
    let body = b"PK\x03\x04partial-but-declared-longer".to_vec();
    let body_len = body.len();
    let declared = body_len + 64;
    let spec = fixture_spec(&body);
    let base = serve_prefix(body, declared);
    let root = temp_root("mid-read");
    let target = root.join("demo").join("mid-read.yeban");
    let url = format!("{base}/demo/mid-read.yeban");
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |_| {})
        .expect_err("响应中途断流必须失败");
    assert_eq!(error.0, DownloadError::Network);
    assert!(!target.exists(), "读取失败不得留下正式文件");
    assert!(
        !part_path(&target).exists(),
        "读取失败必须由 guard 清掉 .part"
    );
    assert!(
        !root.join("demo").exists(),
        "读取失败必须撤掉本次新建的空 demo 目录"
    );
    assert_network_message_is_actionable(&error.1);
    assert!(
        error.1.contains(&format!("已下载 {body_len} 字节"))
            || error.1.contains(&format!("已下载 {body_len} /")),
        "中途断流须报出本次已落盘的字节数: {:?}",
        error.1
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rename_failure_cleans_part_and_keeps_target() {
    let body = valid_container();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("rename-fail");
    let target = root.join("demo").join("rename-fail.yeban");
    std::fs::create_dir_all(&target).expect("目标路径放目录，制造 rename 失败");
    let url = format!("{base}/demo/rename-fail.yeban");
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |_| {})
        .expect_err("rename 到目录必须失败");
    assert_eq!(error.0, DownloadError::Io);
    assert!(target.is_dir(), "失败的 rename 不得破坏原 target");
    assert!(
        !part_path(&target).exists(),
        "rename 失败必须由 guard 清掉 .part"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancelled_download_cleans_up_partial_file() {
    let body = b"PK\x03\x04payload".to_vec();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("cancel");
    let target = root.join("demo").join("c.yeban");
    let url = format!("{base}/demo/c.yeban");
    let cancel = CancelFlag::new();
    cancel.cancel();
    let error = download_to(&url, &spec, &target, &cancel, |_| {}).expect_err("取消必须失败");
    assert_eq!(error.0, DownloadError::Cancelled);
    assert!(!target.exists());
    assert!(!part_path(&target).exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn network_failure_is_loud_and_retry_succeeds() {
    // 先指向一个没人监听的端口 ⇒ Network。
    let body = valid_container();
    let spec = fixture_spec(&body);
    let root = temp_root("net");
    let target = root.join("demo").join("d.yeban");
    let dead = "http://127.0.0.1:9/demo/d.yeban";
    let error =
        download_to(dead, &spec, &target, &CancelFlag::new(), |_| {}).expect_err("必须失败");
    assert_eq!(error.0, DownloadError::Network);
    assert!(!target.exists());

    // 再指向夹具 ⇒ 重试成功（同一个 target）。
    let (base, _seen) = serve(body, 1);
    let url = format!("{base}/demo/d.yeban");
    download_to(&url, &spec, &target, &CancelFlag::new(), |_| {}).expect("重试必须成功");
    assert!(target.is_file());
    let _ = std::fs::remove_dir_all(&root);
}

/// ⭐ T-FIX-158 返工：**中文目录名的真实 demo** 必须在上线路径里百分号编码。
///
/// 修前清单是手编的 ASCII 目录（`rain-too-loud`），真实 extras 是中文目录 + 带后缀
/// 文件名；且中文不编码时 `http` crate 在解析 URI 阶段就拒绝（≥127 字节），
/// 一个字节都发不出去。本判据从夹具服务器**收到的请求行**读回线上路径。
#[test]
fn chinese_demo_paths_are_encoded_on_the_wire_and_download() {
    let body = valid_container();
    let fixture = fixture_spec(&body);
    let (base, seen) = serve(body.clone(), 1);
    let root = temp_root("cn");
    let spec = DEMOS
        .iter()
        .find(|spec| spec.title == "回头路")
        .expect("清单必须有《回头路》");
    let url = project_url(&base, spec);
    let target = root.join("demo").join(spec.file);
    let path = download_to(&url, &fixture, &target, &CancelFlag::new(), |_| {})
        .expect("中文路径必须能下载（URI 已编码）");
    assert_eq!(path, target);
    assert_eq!(std::fs::read(&target).expect("读回"), body);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "必须恰好一次请求: {seen:?}");
    assert_eq!(
        seen[0],
        format!(
            "/{}/{}",
            encode_segment(spec.dir),
            encode_segment(spec.file)
        ),
        "线上路径必须是编码后的目录/文件名"
    );
    assert!(
        !seen[0].contains('回'),
        "线上路径不得含未编码中文: {seen:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// ⭐ T-FIX-158 返工：中文路径的下载被取消后**不留任何残留**（正式文件与 `.part` 都没有）。
#[test]
fn cancelled_chinese_path_download_leaves_no_residue() {
    let root = temp_root("cn-cancel");
    let spec = DEMOS
        .iter()
        .find(|spec| spec.title == "回头路")
        .expect("清单必须有《回头路》");
    // 用活着的夹具：`download_to` 在读到第一个块时才看取消位（与既有取消判据同一条路径）。
    let body = b"PK\x03\x04cn-cancel".to_vec();
    let fixture = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let url = project_url(&base, spec);
    let target = root.join("demo").join(spec.file);
    let cancel = CancelFlag::new();
    cancel.cancel();
    let error = download_to(&url, &fixture, &target, &cancel, |_| {}).expect_err("取消必须失败");
    assert_eq!(error.0, DownloadError::Cancelled);
    assert!(!target.exists(), "取消不得留下正式文件");
    assert!(!part_path(&target).exists(), "取消不得留下 .part");
    assert!(
        !root.join("demo").exists(),
        "取消必须撤掉本次新建的空 demo 目录"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// T-FIX-640：每条失败路径在返回 Err 前恰好发一次 Failed，事件序列以 Failed 结尾。
// ---------------------------------------------------------------------------

/// 网络失败（死链）：终态必须是恰好一次 Failed，报文点名"请求失败"。
#[test]
fn network_failure_ends_with_single_failed() {
    let spec = fixture_spec(b"PK\x03\x04net");
    let root = temp_root("net-failed");
    let target = root.join("demo").join("d.yeban");
    let dead = "http://127.0.0.1:9/demo/d.yeban";
    let mut events = Vec::new();
    let error = download_to(dead, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("必须失败");
    assert_eq!(error.0, DownloadError::Network);
    assert_failed_terminal(&events, Some("请求失败"));
    assert_network_message_is_actionable(&error.1);
    assert!(
        error.1.contains("无法连接 demo 服务器"),
        "连接被拒必须说成“无法连接”，不能泛化成未知失败: {:?}",
        error.1
    );
    assert!(!target.exists());
    assert!(
        !root.join("demo").exists(),
        "网络失败必须撤掉本次新建的空 demo 目录"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-1093：失败回执只给“可读原因 + 重试/取消指引”，不泄露 ureq/IO 原始串。
fn assert_network_message_is_actionable(message: &str) {
    assert!(
        message.contains("重试") && message.contains("取消"),
        "网络失败必须同时给出重试与取消指引: {message:?}"
    );
    assert!(
        message.contains("已下载"),
        "网络失败必须说明已下载字节数: {message:?}"
    );
    for raw in ["os error", "ureq", "Connection refused", "timed out"] {
        assert!(
            !message.contains(raw),
            "网络失败文案不得暴露底层 transport 串 {raw:?}: {message:?}"
        );
    }
}

/// T-FIX-1093：网络失败只删“本次新建且仍为空”的目录；已有非空缓存原样保留。
#[test]
fn network_failure_preserves_existing_nonempty_cache() {
    let spec = fixture_spec(b"PK\x03\x04keep");
    let root = temp_root("keep-cache");
    let cache = root.join("demo");
    std::fs::create_dir_all(&cache).expect("预建缓存目录");
    std::fs::write(cache.join("keep.yeban"), b"PK\x03\x04keep").expect("预置缓存文件");
    let target = cache.join("d.yeban");
    let dead = "http://127.0.0.1:9/demo/d.yeban";
    let error =
        download_to(dead, &spec, &target, &CancelFlag::new(), |_| {}).expect_err("必须失败");
    assert_eq!(error.0, DownloadError::Network);
    assert!(cache.is_dir(), "既有非空缓存目录不得被删除");
    assert_eq!(
        std::fs::read(cache.join("keep.yeban")).expect("读回缓存"),
        b"PK\x03\x04keep"
    );
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-1093：多层新建目录也要从深到浅撤干净，不能只删最内层。
#[test]
fn network_failure_removes_all_newly_created_empty_dirs() {
    let spec = fixture_spec(b"PK\x03\x04deep");
    let root = temp_root("deep-clean");
    let parent = root.join("fresh").join("demo");
    let target = parent.join("d.yeban");
    let dead = "http://127.0.0.1:9/demo/d.yeban";
    let error =
        download_to(dead, &spec, &target, &CancelFlag::new(), |_| {}).expect_err("必须失败");
    assert_eq!(error.0, DownloadError::Network);
    assert!(!parent.exists(), "最内层空目录必须撤掉");
    assert!(!root.join("fresh").exists(), "外层空目录也必须撤掉");
    assert!(root.is_dir(), "测试预建的根目录不得被删除");
    let _ = std::fs::remove_dir_all(&root);
}

/// IO 失败（改名）：目标已是目录 ⇒ rename(.part → 目录) 失败，终态 Failed 一次。
#[test]
fn rename_failure_ends_with_single_failed() {
    let body = valid_container();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("rename");
    let target = root.join("demo").join("e.yeban");
    std::fs::create_dir_all(&target).expect("建目标目录");
    let url = format!("{base}/demo/e.yeban");
    let mut events = Vec::new();
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("改名必须失败");
    assert_eq!(error.0, DownloadError::Io);
    assert_failed_terminal(&events, Some("改名失败"));
    let _ = std::fs::remove_dir_all(&root);
}

/// IO 失败（建目录）：父级分量是个文件 ⇒ create_dir_all 失败，终态 Failed 一次。
#[test]
fn mkdir_failure_ends_with_single_failed() {
    let spec = fixture_spec(b"PK\x03\x04mkdir");
    let root = temp_root("mkdir");
    let blocker = root.join("blocker");
    std::fs::write(&blocker, b"x").expect("写占位文件");
    let target = blocker.join("demo").join("f.yeban");
    let url = "http://127.0.0.1:9/demo/f.yeban";
    let mut events = Vec::new();
    let error = download_to(url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("建目录必须失败");
    assert_eq!(error.0, DownloadError::Io);
    assert_failed_terminal(&events, Some("建目录失败"));
    let _ = std::fs::remove_dir_all(&root);
}

/// 校验失败（非容器）：终态必须是恰好一次 Failed，报文点名"不是合法的工程容器"。
#[test]
fn corrupt_payload_ends_with_single_failed() {
    let body = b"not a container".to_vec();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("corrupt-failed");
    let target = root.join("demo").join("bad.yeban");
    let url = format!("{base}/demo/bad.yeban");
    let mut events = Vec::new();
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("非容器必须被拒");
    assert_eq!(error.0, DownloadError::Corrupt);
    assert_failed_terminal(&events, Some("不是合法的工程容器"));
    assert!(!target.exists());
    assert!(!part_path(&target).exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// 网络失败（不完整）：服务端声明的长度多于实际发送的字节 ⇒ 终态 Failed 一次。
///
/// 不论底层走"读取失败"还是"下载不完整"，终态必须是恰好一次 Failed，
/// 故此处只断言结构（终态 + 次数 + Network），不钉死报文措辞。
#[test]
fn incomplete_download_ends_with_single_failed() {
    let body = b"PK\x03\x04short".to_vec();
    let spec = fixture_spec(&body);
    let base = serve_short(body.len() + 100, body);
    let root = temp_root("short");
    let target = root.join("demo").join("i.yeban");
    let url = format!("{base}/demo/i.yeban");
    let mut events = Vec::new();
    let error = download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect_err("不完整必须失败");
    assert_eq!(error.0, DownloadError::Network);
    assert_failed_terminal(&events, None);
    assert!(!target.exists());
    assert!(
        !part_path(&target).exists(),
        "不完整下载必须由 guard 清掉 .part"
    );
    assert!(
        !root.join("demo").exists(),
        "不完整下载必须撤掉本次新建的空 demo 目录"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 成功路径终态不变：恰好一次 Finished，零 Failed、零 Cancelled。
#[test]
fn success_still_ends_with_single_finished_and_no_failed() {
    let body = valid_container();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body.clone(), 1);
    let root = temp_root("ok-terminal");
    let target = root.join("demo").join("g.yeban");
    let url = format!("{base}/demo/g.yeban");
    let mut events = Vec::new();
    download_to(&url, &spec, &target, &CancelFlag::new(), |event| {
        events.push(event)
    })
    .expect("下载必须成功");
    assert!(
        matches!(events.last(), Some(DownloadEvent::Finished(_))),
        "成功路径必须以 Finished 结尾: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, DownloadEvent::Finished(_)))
            .count(),
        1,
        "Finished 必须恰好一次: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, DownloadEvent::Failed(_))),
        "成功路径不得发 Failed: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, DownloadEvent::Cancelled)),
        "成功路径不得发 Cancelled: {events:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// 取消路径终态不变：恰好一次 Cancelled，零 Failed。
#[test]
fn cancel_still_ends_with_single_cancelled_and_no_failed() {
    let body = b"PK\x03\x04cancel-terminal".to_vec();
    let spec = fixture_spec(&body);
    let (base, _seen) = serve(body, 1);
    let root = temp_root("cancel-terminal");
    let target = root.join("demo").join("h.yeban");
    let url = format!("{base}/demo/h.yeban");
    let cancel = CancelFlag::new();
    cancel.cancel();
    let mut events = Vec::new();
    let error = download_to(&url, &spec, &target, &cancel, |event| events.push(event))
        .expect_err("取消必须失败");
    assert_eq!(error.0, DownloadError::Cancelled);
    assert!(
        matches!(events.last(), Some(DownloadEvent::Cancelled)),
        "取消路径必须以 Cancelled 结尾: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, DownloadEvent::Cancelled))
            .count(),
        1,
        "Cancelled 必须恰好一次: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, DownloadEvent::Failed(_))),
        "取消路径不得发 Failed: {events:?}"
    );
    assert!(!target.exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// T-FIX-2003143：缓存判定也读清单登记大小，短文件不能冒充“已下载”。
#[test]
fn cached_project_must_match_declared_size() {
    let body = valid_container();
    let spec = fixture_spec(&body);
    let root = temp_root("cached-size");
    let target = cached_project(&root, &spec);
    std::fs::create_dir_all(target.parent().expect("有父目录")).expect("建目录");
    std::fs::write(&target, &body[..body.len() / 2]).expect("写截断容器");
    assert!(
        !is_downloaded(&root, &spec),
        "短于清单大小的合法容器不得判为已下载"
    );
    std::fs::write(&target, &body).expect("写完整夹具");
    assert!(
        is_downloaded(&root, &spec),
        "大小与中央目录都匹配才可判为已下载"
    );
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// T-FIX-639：封面下载路径与“工程 + 封面”编排
// ---------------------------------------------------------------------------

/// 按请求顺序返回指定状态与正文的极简 HTTP 服务器。
fn serve_sequence(responses: Vec<(u16, Vec<u8>)>) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("绑定端口");
    let addr = listener.local_addr().expect("地址");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_thread = Arc::clone(&seen);
    std::thread::spawn(move || {
        for (status, body) in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let text = String::from_utf8_lossy(&buf).to_string();
            if let Some(path) = text.split_whitespace().nth(1) {
                seen_thread.lock().unwrap().push(path.to_owned());
            }
            let reason = match status {
                200 => "OK",
                404 => "Not Found",
                _ => "Error",
            };
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });
    (format!("http://{addr}"), seen)
}

/// 封面按内容认 PNG/JPEG，不再被工程容器校验误报 `Corrupt`。
#[test]
fn cover_png_and_jpeg_payloads_are_accepted_not_corrupt() {
    let root = temp_root("cover-magic");
    let spec = &DEMOS[0];

    let png = b"\x89PNG\r\n\x1a\nfake-png-rest".to_vec();
    let (base, _seen) = serve(png.clone(), 1);
    let target = cached_cover(&root, spec);
    download_to_expected(
        &cover_url(&base, spec),
        &target,
        ExpectedKind::Cover,
        &CancelFlag::new(),
        |_| {},
    )
    .expect("PNG 封面必须能落盘");
    assert_eq!(std::fs::read(&target).expect("读回 PNG"), png);
    assert!(looks_like_cover(&target));
    assert!(is_cover_downloaded(&root, spec));

    let jpeg = b"\xFF\xD8\xFF\xE0fake-jpeg-rest".to_vec();
    let (base, _seen) = serve(jpeg.clone(), 1);
    let target = cached_cover(&root, spec);
    std::fs::remove_file(&target).expect("先删掉上一张 PNG");
    download_to_expected(
        &cover_url(&base, spec),
        &target,
        ExpectedKind::Cover,
        &CancelFlag::new(),
        |_| {},
    )
    .expect("JPEG 封面必须能落盘");
    assert_eq!(std::fs::read(&target).expect("读回 JPEG"), jpeg);
    assert!(looks_like_cover(&target));

    let _ = std::fs::remove_dir_all(&root);
}

/// 不是 PNG/JPEG 的正文必须报 `Corrupt`，且不留正式文件或 `.part`。
#[test]
fn cover_that_is_not_an_image_is_corrupt_and_leaves_no_file() {
    let root = temp_root("cover-corrupt");
    let spec = &DEMOS[0];
    let (base, _seen) = serve(b"this is not an image".to_vec(), 1);
    let target = cached_cover(&root, spec);
    let error = download_to_expected(
        &cover_url(&base, spec),
        &target,
        ExpectedKind::Cover,
        &CancelFlag::new(),
        |_| {},
    )
    .expect_err("非图片必须被拒");
    assert_eq!(error.0, DownloadError::Corrupt, "{error:?}");
    assert!(!target.exists(), "校验失败不得留下正式封面");
    assert!(!part_path(&target).exists(), "校验失败不得留下 .part");
    let _ = std::fs::remove_dir_all(&root);
}

/// 工程与封面都成功 ⇒ 回执完整，两个文件都在。
#[test]
fn download_demo_completes_only_when_project_and_cover_both_land() {
    let root = temp_root("demo-complete");
    let project = b"PK\x03\x04project-bytes".to_vec();
    let spec = fixture_spec(&project);
    let png = b"\x89PNG\r\n\x1a\ncover-bytes".to_vec();
    let (base, seen) = serve_sequence(vec![(200, project.clone()), (200, png.clone())]);

    let receipt = download_demo(&base, &root, &spec, &CancelFlag::new(), |_| {});
    assert!(receipt.complete(), "{receipt:?}");
    assert_eq!(receipt.status(), "complete");
    assert!(receipt.project_available() && receipt.cover_available());
    assert!(!receipt.degraded_to_project_only());
    let project_path = receipt.project.path().expect("工程路径");
    let cover_path = receipt.cover.path().expect("封面路径");
    assert_eq!(std::fs::read(project_path).expect("读回工程"), project);
    assert_eq!(std::fs::read(cover_path).expect("读回封面"), png);
    assert!(is_complete(&root, &spec));

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "必须恰好两次请求: {seen:?}");
    assert_eq!(
        seen[0],
        format!(
            "/{}/{}",
            encode_segment(spec.dir),
            encode_segment(spec.file)
        )
    );
    assert_eq!(
        seen[1],
        format!(
            "/{}/{}",
            encode_segment(spec.dir),
            encode_segment(spec.cover)
        )
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// 封面失败不能丢掉工程：回执分别报 `Downloaded` / `Failed`，卡片降级为 project-only。
#[test]
fn cover_failure_keeps_the_project_and_reports_project_only() {
    let root = temp_root("demo-cover-fail");
    let project = b"PK\x03\x04project-stays".to_vec();
    let spec = fixture_spec(&project);
    let (base, _seen) =
        serve_sequence(vec![(200, project.clone()), (200, b"not a cover".to_vec())]);

    let receipt = download_demo(&base, &root, &spec, &CancelFlag::new(), |_| {});
    assert_eq!(receipt.status(), "project-only");
    assert!(receipt.project_available());
    assert!(!receipt.cover_available());
    assert!(!receipt.complete());
    assert!(receipt.degraded_to_project_only());
    match &receipt.project {
        DownloadOutcome::Downloaded(path) => {
            assert_eq!(std::fs::read(path).expect("工程必须可用"), project);
        }
        other => panic!("工程必须成功: {other:?}"),
    }
    match &receipt.cover {
        DownloadOutcome::Failed { reason, .. } => assert_eq!(*reason, DownloadError::Corrupt),
        other => panic!("封面必须是 Failed: {other:?}"),
    }
    assert!(is_downloaded(&root, &spec), "工程必须仍被判定为已下载");
    assert!(!is_cover_downloaded(&root, &spec));
    assert!(!is_complete(&root, &spec));
    assert!(!cached_cover(&root, &spec).exists());

    let _ = std::fs::remove_dir_all(&root);
}

/// 工程失败 ⇒ 封面不发请求（`NotAttempted`），不会用一张孤立封面冒充完整下载。
#[test]
fn project_failure_does_not_attempt_the_cover() {
    let root = temp_root("demo-project-fail");
    let bad = b"not a container".to_vec();
    let spec = fixture_spec(&bad);
    let (base, seen) = serve_sequence(vec![(200, bad)]);

    let receipt = download_demo(&base, &root, &spec, &CancelFlag::new(), |_| {});
    assert_eq!(receipt.status(), "project-failed");
    assert!(!receipt.project_available());
    assert!(!receipt.cover_available());
    assert!(!receipt.complete());
    assert!(matches!(receipt.cover, DownloadOutcome::NotAttempted));
    assert!(matches!(
        receipt.project,
        DownloadOutcome::Failed {
            reason: DownloadError::Corrupt,
            ..
        }
    ));
    assert!(!cached_cover(&root, &spec).exists());
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "封面不得被请求: {seen:?}");

    let _ = std::fs::remove_dir_all(&root);
}
