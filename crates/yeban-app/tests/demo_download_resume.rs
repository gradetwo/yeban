//! T-FIX-2016164：demo 下载断点续传集成测试（本地可控 HTTP 服务器）。
//!
//! 用 `download_to_expected`（封面路径，PNG 魔数校验）与 `download_to`
//!（工程路径，ZIP 容器 + SHA-256 校验）验证：取消/断连后 .part 保留、
//! 重试带 Range 续传、服务器忽略 Range/416 时安全从零重下、完成 sha 一致。
//!
//! `EXPECTED_PROJECT_SHA` 是确定性 ZIP 载荷的 SHA-256：由产品在校验失败时
//! 报告的实际值填入（见 PREMISE.md）；载荷固定（固定 DOS 时间戳、无随机
//! 字节），同一常量对所有运行有效。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use yeban_app::demo_download::{
    CancelFlag, DemoSpec, ExpectedKind, download_to, download_to_expected,
};

/// 确定性工程 ZIP 载荷的 SHA-256（见文件头注释）。
const EXPECTED_PROJECT_SHA: &str =
    "6538c55e9d0c319adf4a4955f82ee749711ef78850b686da2c23c2bbd9e1b2e2";

const COVER_LEN: usize = 400_000;
const CANCEL_AFTER: u64 = 100_000;
const PROJECT_PAD_LEN: usize = 200_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ServerMode {
    /// 支持 Range：有合法 Range ⇒ 206 + Content-Range；无 Range ⇒ 200。
    SupportRange,
    /// 忽略 Range：永远 200 全量。
    IgnoreRange,
}

struct ServerConfig {
    mode: ServerMode,
    /// 首个连接发出这么多字节后断开（None = 发完；仅首次连接生效，重试不再断）。
    abort_after: Option<u64>,
    /// 是否细流发送（每 8 KiB 停 5ms，便于测试中途取消）。
    trickle: bool,
}

struct TestServer {
    base_url: String,
    requests: Arc<Mutex<Vec<Option<String>>>>,
}

fn start_server(payload: Arc<Vec<u8>>, config: ServerConfig) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let port = listener.local_addr().expect("local addr").port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_for_thread = Arc::clone(&requests);
    let aborted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            handle_connection(
                &mut stream,
                &payload,
                &config,
                &requests_for_thread,
                &aborted,
            );
        }
    });
    TestServer {
        base_url: format!("http://127.0.0.1:{port}/demo.bin"),
        requests,
    }
}

fn handle_connection(
    stream: &mut TcpStream,
    payload: &[u8],
    config: &ServerConfig,
    requests: &Arc<Mutex<Vec<Option<String>>>>,
    aborted: &Arc<std::sync::atomic::AtomicBool>,
) {
    let mut buf = [0u8; 8192];
    let mut raw = Vec::new();
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
                if raw.len() > 16_384 {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut range: Option<String> = None;
    for line in text.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("range")
        {
            range = Some(value.trim().to_owned());
        }
    }
    requests.lock().unwrap().push(range.clone());

    let total = payload.len() as u64;
    let (status, start, body_len, content_range): (&str, u64, u64, Option<String>) =
        match config.mode {
            ServerMode::SupportRange => match range.as_deref() {
                Some(value) => {
                    let start = value
                        .trim()
                        .strip_prefix("bytes=")
                        .and_then(|v| v.trim_end_matches('-').parse::<u64>().ok())
                        .unwrap_or(u64::MAX);
                    if start >= total {
                        (
                            "416 Range Not Satisfiable",
                            0,
                            0,
                            Some(format!("bytes */{total}")),
                        )
                    } else {
                        (
                            "206 Partial Content",
                            start,
                            total - start,
                            Some(format!("bytes {start}-{}/{total}", total - 1)),
                        )
                    }
                }
                None => ("200 OK", 0, total, None),
            },
            ServerMode::IgnoreRange => ("200 OK", 0, total, None),
        };

    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nConnection: close\r\n"
    );
    if let Some(content_range) = content_range {
        head.push_str(&format!("Content-Range: {content_range}\r\n"));
    }
    head.push_str(&format!("Content-Length: {body_len}\r\n\r\n"));
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let mut sent: u64 = 0;
    let body = &payload[start as usize..(start + body_len) as usize];
    // 仅首个连接按 abort_after 断开；重试连接发完（否则重试永远断不完）。
    let abort_this = !aborted.swap(true, std::sync::atomic::Ordering::SeqCst);
    let limit = if abort_this {
        config.abort_after.unwrap_or(body_len)
    } else {
        body_len
    };
    while sent < body_len.min(limit) {
        let end = (sent + 8192).min(body_len).min(limit);
        if stream
            .write_all(&body[sent as usize..end as usize])
            .is_err()
        {
            return;
        }
        sent = end;
        if config.trickle {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // abort_after：发够即断（客户端读到 EOF，Content-Length 未满足 ⇒ 读失败）。
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn cover_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(COVER_LEN);
    payload.extend_from_slice(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    for i in 8..COVER_LEN {
        payload.push((i % 251) as u8);
    }
    payload
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// 确定性最小 ZIP（stored、无压缩、固定 DOS 时间戳）：`project.json` + `history.dag`。
fn project_payload() -> Vec<u8> {
    let mut pad = Vec::with_capacity(PROJECT_PAD_LEN);
    pad.extend_from_slice(b"{\"pad\":\"");
    pad.resize(PROJECT_PAD_LEN - 2, b'x');
    pad.extend_from_slice(b"\"}");
    let entries: [(&str, &[u8]); 2] = [("project.json", &pad), ("history.dag", b"dag-v1\n")];
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x0021u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x0021u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("yeban-resume-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn part_path(target: &std::path::Path) -> std::path::PathBuf {
    let mut name = target.file_name().unwrap().to_os_string();
    name.push(".part");
    target.with_file_name(name)
}

#[test]
fn cancel_keeps_part_and_retry_resumes_with_range() {
    let payload = Arc::new(cover_payload());
    let server = start_server(
        Arc::clone(&payload),
        ServerConfig {
            mode: ServerMode::SupportRange,
            abort_after: None,
            trickle: true,
        },
    );
    let dir = temp_dir("cover-cancel");
    let target = dir.join("cover.png");
    let part = part_path(&target);

    let cancel = CancelFlag::new();
    let cancel_for_notify = cancel.clone();
    let result = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |event| {
            if let yeban_app::demo_download::DownloadEvent::Progress { received, .. } = event
                && received >= CANCEL_AFTER
            {
                cancel_for_notify.cancel();
            }
        },
    );
    assert!(result.is_err(), "first attempt must be cancelled");
    assert!(part.exists(), "cancel must keep .part");
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(
        kept >= CANCEL_AFTER && kept < COVER_LEN as u64,
        "kept {kept} bytes, want [{CANCEL_AFTER}, {})",
        COVER_LEN
    );
    assert_eq!(server.requests.lock().unwrap().len(), 1);
    assert_eq!(
        server.requests.lock().unwrap()[0],
        None,
        "first request: no Range"
    );

    let cancel = CancelFlag::new();
    let result = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |_| {},
    );
    let finished = result.expect("retry must complete");
    assert_eq!(finished, target);
    assert!(!part.exists(), ".part must be renamed away on success");
    let downloaded = std::fs::read(&target).unwrap();
    assert_eq!(
        downloaded,
        payload.as_slice(),
        "resumed bytes must equal payload"
    );
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2, "want 2 requests, got {requests:?}");
    assert_eq!(
        requests[1],
        Some(format!("bytes={kept}-")),
        "retry must carry Range from the kept point"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disconnect_keeps_part_and_retry_resumes() {
    let payload = Arc::new(cover_payload());
    let server = start_server(
        Arc::clone(&payload),
        ServerConfig {
            mode: ServerMode::SupportRange,
            abort_after: Some(60_000),
            trickle: false,
        },
    );
    let dir = temp_dir("cover-disconnect");
    let target = dir.join("cover.png");
    let part = part_path(&target);

    let cancel = CancelFlag::new();
    let result = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |_| {},
    );
    let error = result.expect_err("first attempt must fail on disconnect");
    eprintln!("disconnect first-attempt error: {error:?}");
    assert!(part.exists(), "disconnect must keep .part");
    let kept = std::fs::metadata(&part).unwrap().len();
    assert_eq!(kept, 60_000, "kept {kept} bytes, want 60000");

    let cancel = CancelFlag::new();
    let result = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |_| {},
    );
    result.expect("retry must complete");
    assert!(!part.exists());
    let downloaded = std::fs::read(&target).unwrap();
    assert_eq!(downloaded, payload.as_slice());
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1], Some("bytes=60000-".to_owned()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_ignoring_range_restarts_from_zero() {
    let payload = Arc::new(cover_payload());
    let server = start_server(
        Arc::clone(&payload),
        ServerConfig {
            mode: ServerMode::IgnoreRange,
            abort_after: None,
            trickle: true,
        },
    );
    let dir = temp_dir("cover-ignore-range");
    let target = dir.join("cover.png");
    let part = part_path(&target);

    let cancel = CancelFlag::new();
    let cancel_for_notify = cancel.clone();
    let _ = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |event| {
            if let yeban_app::demo_download::DownloadEvent::Progress { received, .. } = event
                && received >= CANCEL_AFTER
            {
                cancel_for_notify.cancel();
            }
        },
    );
    assert!(part.exists(), "cancel must keep .part");
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(kept >= CANCEL_AFTER);

    let cancel = CancelFlag::new();
    let result = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |_| {},
    );
    result.expect("retry must complete even when server ignores Range");
    let downloaded = std::fs::read(&target).unwrap();
    assert_eq!(
        downloaded,
        payload.as_slice(),
        "must be the full payload, not kept+full"
    );
    assert_eq!(downloaded.len(), COVER_LEN);
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1],
        Some(format!("bytes={kept}-")),
        "client must still try Range; the restart is the server's doing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_416_restarts_from_zero() {
    let payload = Arc::new(cover_payload());
    let server = start_server(
        Arc::clone(&payload),
        ServerConfig {
            mode: ServerMode::SupportRange,
            abort_after: None,
            trickle: false,
        },
    );
    let dir = temp_dir("cover-416");
    let target = dir.join("cover.png");
    let part = part_path(&target);
    // 过大断点（超过载荷）：服务器必回 416。
    let junk = vec![0xAAu8; 500_000];
    std::fs::write(&part, &junk).unwrap();

    let cancel = CancelFlag::new();
    let result = download_to_expected(
        &server.base_url,
        &target,
        ExpectedKind::Cover,
        &cancel,
        |_| {},
    );
    result.expect("416 must restart from zero and complete");
    let downloaded = std::fs::read(&target).unwrap();
    assert_eq!(downloaded, payload.as_slice());
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        2,
        "want [Range, no-Range], got {requests:?}"
    );
    assert_eq!(requests[0], Some("bytes=500000-".to_owned()));
    assert_eq!(requests[1], None, "after 416 the retry must not send Range");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_cancel_resume_sha_matches() {
    let payload = Arc::new(project_payload());
    let server = start_server(
        Arc::clone(&payload),
        ServerConfig {
            mode: ServerMode::SupportRange,
            abort_after: None,
            trickle: true,
        },
    );
    let dir = temp_dir("project-resume");
    let target = dir.join("demo.yeban");
    let part = part_path(&target);
    let spec = DemoSpec {
        dir: "t2016164",
        file: "demo.yeban",
        cover: "demo.png",
        title: "t2016164",
        genre: "test",
        size_bytes: payload.len() as u64,
        sha256: EXPECTED_PROJECT_SHA,
    };

    let cancel = CancelFlag::new();
    let cancel_for_notify = cancel.clone();
    let result = download_to(&server.base_url, &spec, &target, &cancel, |event| {
        if let yeban_app::demo_download::DownloadEvent::Progress { received, .. } = event
            && received >= CANCEL_AFTER
        {
            cancel_for_notify.cancel();
        }
    });
    assert!(result.is_err(), "first attempt must be cancelled");
    assert!(part.exists(), "cancel must keep .part");
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(
        kept >= CANCEL_AFTER && (kept as usize) < payload.len(),
        "kept {kept} bytes, payload {}",
        payload.len()
    );

    let cancel = CancelFlag::new();
    let result = download_to(&server.base_url, &spec, &target, &cancel, |_| {});
    match result {
        Ok(finished) => assert_eq!(finished, target),
        Err(error) => {
            // SHA 常量尚未填入真实值时：打印产品报告的实际 SHA，便于一次填入。
            eprintln!("project retry error (bootstrap): {error:?}");
            panic!("project retry failed: {error:?}");
        }
    }
    assert!(!part.exists());
    let downloaded = std::fs::read(&target).unwrap();
    assert_eq!(
        downloaded,
        payload.as_slice(),
        "resumed project bytes must equal payload"
    );
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1], Some(format!("bytes={kept}-")));
    let _ = std::fs::remove_dir_all(&dir);
}
