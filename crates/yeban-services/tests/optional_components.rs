//! 可选组件依赖管理/通用下载框架判据（T-FIX-2020918）。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use yeban_services::optional_components::{
    ArtifactSpec, ComponentManager, ComponentRegistry, ComponentSpec, DownloadPolicy, FailureKind,
    Phase, STEM_FISSION_LARGE_ID, STEM_FISSION_SMALL_ID, part_path_for,
};

#[derive(Clone, Debug)]
struct RecordedRequest {
    target: String,
    headers: HashMap<String, String>,
}

#[derive(Clone)]
struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

struct TestServer {
    url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest, &mut dyn Write) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local server");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let requests_copy = Arc::clone(&requests);
        let stop_copy = Arc::clone(&stop);
        let handler = Arc::new(handler);
        let thread = std::thread::spawn(move || {
            while !stop_copy.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let handler = Arc::clone(&handler);
                        let requests = Arc::clone(&requests_copy);
                        std::thread::spawn(move || {
                            handle_connection(stream, handler, requests);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(3));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url: format!("http://{addr}"),
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle_connection<F>(
    mut stream: TcpStream,
    handler: Arc<F>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
) where
    F: Fn(&RecordedRequest, &mut dyn Write) + Send + Sync + 'static,
{
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => {
                raw.extend_from_slice(&buffer[..read]);
                if raw.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if raw.len() > 64 * 1024 {
                    return;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines = text.split("\r\n");
    let first = lines.next().unwrap_or_default();
    let target = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let request = RecordedRequest { target, headers };
    requests
        .lock()
        .expect("requests lock")
        .push(request.clone());
    handler(&request, &mut stream);
}

fn serve_response(stream: &mut dyn Write, response: &HttpResponse) {
    let mut head = format!("HTTP/1.1 {} OK\r\n", response.status);
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

fn ranged_handler(
    data: Vec<u8>,
    support_range: bool,
) -> impl Fn(&RecordedRequest, &mut dyn Write) + Send + Sync + 'static {
    move |request, stream| {
        let total = data.len();
        let range_start = request
            .headers
            .get("range")
            .and_then(|value| value.strip_prefix("bytes="))
            .and_then(|value| value.split('-').next())
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        if support_range && range_start > 0 && range_start < total {
            let body = data[range_start..].to_vec();
            serve_response(
                stream,
                &HttpResponse {
                    status: 206,
                    headers: vec![
                        (
                            "Content-Range".to_owned(),
                            format!("bytes {range_start}-{}/{}", total - 1, total),
                        ),
                        ("Content-Length".to_owned(), body.len().to_string()),
                        ("Accept-Ranges".to_owned(), "bytes".to_owned()),
                    ],
                    body,
                },
            );
            return;
        }
        serve_response(
            stream,
            &HttpResponse {
                status: 200,
                headers: vec![
                    ("Content-Length".to_owned(), data.len().to_string()),
                    ("Accept-Ranges".to_owned(), "bytes".to_owned()),
                ],
                body: data.clone(),
            },
        );
    }
}

fn sha_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-opt-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("create scratch root");
    dir
}

fn test_policy() -> DownloadPolicy {
    DownloadPolicy {
        attempts: 1,
        backoff: vec![Duration::from_millis(1)],
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(5),
        reserve_bytes: 0,
        progress_interval: Duration::from_millis(1),
    }
}

fn make_registry(_optional: bool, artifacts: Vec<ArtifactSpec>) -> ComponentRegistry {
    ComponentRegistry::from_components(vec![
        ComponentSpec {
            id: STEM_FISSION_SMALL_ID.to_owned(),
            name_key: "small".to_owned(),
            feature_key: "small-feature".to_owned(),
            license: "MIT".to_owned(),
            attribution: "test".to_owned(),
            optional: false,
            artifacts,
        },
        ComponentSpec {
            id: STEM_FISSION_LARGE_ID.to_owned(),
            name_key: "large".to_owned(),
            feature_key: "large-feature".to_owned(),
            license: "MIT".to_owned(),
            attribution: "test".to_owned(),
            optional: true,
            artifacts: vec![ArtifactSpec {
                file_name: "large.bin".to_owned(),
                size_bytes: 1,
                sha256: sha_hex(b"L"),
                mirrors: vec!["http://127.0.0.1:1/unused".to_owned()],
            }],
        },
    ])
    .expect("valid registry")
}

#[test]
fn builtin_manifest_has_stem_fission_sizes_checksums_licenses_and_mirrors() {
    let registry = ComponentRegistry::builtin();
    let small = registry.component(STEM_FISSION_SMALL_ID).expect("small");
    assert!(!small.optional);
    assert_eq!(small.artifacts.len(), 2);
    assert_eq!(small.total_bytes(), 1_774_401_470);
    let large = registry.component(STEM_FISSION_LARGE_ID).expect("large");
    assert!(
        large.optional,
        "Large tier must be optional so it never counts missing"
    );
    assert_eq!(large.artifacts.len(), 4);
    assert_eq!(large.total_bytes(), 4_136_593_336);
    assert!(small.license.contains("MIT") && small.license.contains("PupuM2D"));
    for artifact in small.artifacts.iter().chain(large.artifacts.iter()) {
        assert_eq!(artifact.sha256.len(), 64);
        assert_eq!(artifact.mirrors.len(), 3);
        assert!(artifact.mirrors[0].contains("hf-mirror.com"));
        assert!(artifact.mirrors[1].contains("modelscope.cn"));
        assert!(artifact.mirrors[2].contains("huggingface.co"));
    }
    let json = r#"{"components":[{
      "id":"svs-third-party","nameKey":"SVS 第三方接口","featureKey":"SVS",
      "optional":true,
      "artifacts":[{"file":"svs.bin","sizeBytes":3,"sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "mirrors":["https://example.invalid/svs.bin"]}]}]}"#;
    let custom = ComponentRegistry::from_json_str(json).expect("external replaceable manifest");
    assert_eq!(custom.components()[0].id, "svs-third-party");
    assert!(custom.components()[0].optional);
    assert!(ComponentRegistry::from_json_str(r#"{"components":[{"id":"../escape"}]}"#).is_err());
}

#[test]
fn missing_count_excludes_optional_and_dot_part_is_not_ready() {
    let data = vec![7u8; 4096];
    let artifact = ArtifactSpec {
        file_name: "weights.bin".to_owned(),
        size_bytes: data.len() as u64,
        sha256: sha_hex(&data),
        mirrors: vec!["http://127.0.0.1:1/unused".to_owned()],
    };
    let root = temp_root("missing");
    let manager = ComponentManager::new(make_registry(true, vec![artifact.clone()]), &root);
    manager.refresh_blocking().expect("refresh");
    let snap = manager.snapshot();
    assert_eq!(snap.missing_required_count, 1);
    assert_eq!(snap.missing_required_bytes, data.len() as u64);
    assert!(!snap.stem_fission_ready);
    assert_eq!(snap.failed_count, 0);

    let dir = root.join(STEM_FISSION_SMALL_ID);
    std::fs::create_dir_all(&dir).expect("dir");
    let final_path = dir.join(&artifact.file_name);
    let part = part_path_for(&final_path);
    std::fs::write(&part, &data).expect("write .part");
    manager.refresh_blocking().expect("refresh with part");
    let snap = manager.snapshot();
    assert_eq!(
        snap.missing_required_count, 1,
        ".part alone must never be Ready"
    );
    assert_eq!(snap.components[0].phase, Phase::Missing);
    assert_eq!(snap.components[0].resumable_bytes, data.len() as u64);

    std::fs::write(&final_path, &data).expect("write final");
    manager.refresh_blocking().expect("refresh final");
    let snap = manager.snapshot();
    assert_eq!(snap.components[0].phase, Phase::Ready);
    assert_eq!(snap.missing_required_count, 0);
    assert!(snap.stem_fission_ready);

    // mtime/长度变化使缓存失效：同长度改写错误内容后重扫必须掉回 Missing。
    let mut corrupt = data.clone();
    corrupt[0] = 0xff;
    std::fs::write(&final_path, &corrupt).expect("corrupt final");
    let modified = std::time::SystemTime::now() + Duration::from_secs(2);
    let _ = filetime_set(&final_path, modified);
    manager.refresh_blocking().expect("refresh corrupt");
    let snap = manager.snapshot();
    assert_eq!(snap.components[0].phase, Phase::Missing);
    assert_eq!(snap.missing_required_count, 1);
    let _ = std::fs::remove_dir_all(&root);
}

fn filetime_set(path: &std::path::Path, time: std::time::SystemTime) -> std::io::Result<()> {
    // 用 File::set_modified 触发元数据变化，不引入额外依赖。
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_modified(time)
}

#[test]
fn retries_then_falls_back_to_next_mirror_and_records_ready() {
    let data = b"mirror-fallback-payload-0123456789".to_vec();
    let failing = TestServer::start(|_request, _stream| {
        // 直接关闭连接（网络失败）催生重试。
    });
    let good = TestServer::start(ranged_handler(data.clone(), true));
    let artifact = ArtifactSpec {
        file_name: "fallback.bin".to_owned(),
        size_bytes: data.len() as u64,
        sha256: sha_hex(&data),
        mirrors: vec![
            format!("{}/broken.bin", failing.url),
            format!("{}/good.bin", good.url),
        ],
    };
    let mut policy = test_policy();
    policy.attempts = 3;
    policy.backoff = vec![Duration::from_millis(20); 3];
    let root = temp_root("fallback");
    let manager = ComponentManager::new(make_registry(false, vec![artifact]), &root);
    let started = Instant::now();
    let summary = manager
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], policy)
        .expect("download batch");
    let elapsed = started.elapsed();
    assert!(
        summary
            .succeeded_components
            .contains(&STEM_FISSION_SMALL_ID.to_owned())
    );
    assert!(!summary.has_failures());
    assert_eq!(
        failing.requests().len(),
        3,
        "same mirror must be retried 3 attempts"
    );
    assert_eq!(good.requests().len(), 1, "fallback mirror called once");
    assert!(
        elapsed >= Duration::from_millis(40),
        "retry backoff must sleep between attempts, elapsed={elapsed:?}"
    );
    let final_path = root.join(STEM_FISSION_SMALL_ID).join("fallback.bin");
    assert_eq!(std::fs::read(&final_path).expect("final bytes"), data);
    assert!(!part_path_for(&final_path).exists());
    let snap = manager.snapshot();
    assert_eq!(snap.components[0].phase, Phase::Ready);
    assert_eq!(snap.missing_required_count, 0);
    assert!(snap.stem_fission_ready);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn all_mirrors_fail_loudly_with_failed_state_and_no_install() {
    let server = TestServer::start(|_request, stream| {
        serve_response(
            stream,
            &HttpResponse {
                status: 503,
                headers: vec![("Content-Length".to_owned(), "0".to_owned())],
                body: Vec::new(),
            },
        );
    });
    let artifact = ArtifactSpec {
        file_name: "down.bin".to_owned(),
        size_bytes: 10,
        sha256: sha_hex(b"0123456789"),
        mirrors: vec![format!("{}/down.bin", server.url)],
    };
    let mut policy = test_policy();
    policy.attempts = 2;
    policy.backoff = vec![Duration::from_millis(5)];
    let root = temp_root("allfail");
    let manager = ComponentManager::new(make_registry(false, vec![artifact]), &root);
    let summary = manager
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], policy)
        .expect("batch report");
    assert_eq!(
        server.requests().len(),
        2,
        "4-attempt policy default is injectable; here 2"
    );
    assert!(summary.has_failures());
    assert_eq!(
        summary.failed_artifacts[0].kind,
        FailureKind::HttpStatus(503)
    );
    let snap = manager.snapshot();
    assert_eq!(snap.components[0].phase, Phase::Failed);
    assert_eq!(snap.failed_count, 1);
    assert_eq!(snap.missing_required_count, 1);
    assert!(snap.components[0].failure.is_some());
    let dir = root.join(STEM_FISSION_SMALL_ID);
    assert!(!dir.join("down.bin").exists());
    assert!(!part_path_for(&dir.join("down.bin")).exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resume_uses_range_and_server_ignoring_range_restarts_cleanly() {
    let data: Vec<u8> = (0..300_000u32).map(|index| (index % 251) as u8).collect();
    let server = TestServer::start(ranged_handler(data.clone(), true));
    let artifact = ArtifactSpec {
        file_name: "resume.bin".to_owned(),
        size_bytes: data.len() as u64,
        sha256: sha_hex(&data),
        mirrors: vec![format!("{}/resume.bin", server.url)],
    };
    let root = temp_root("resume");
    let dir = root.join(STEM_FISSION_SMALL_ID);
    std::fs::create_dir_all(&dir).expect("dir");
    let final_path = dir.join("resume.bin");
    std::fs::write(part_path_for(&final_path), &data[..100_000]).expect("prefix part");
    let manager = ComponentManager::new(make_registry(false, vec![artifact]), &root);
    manager
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], test_policy())
        .expect("resume batch");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].headers.get("range").map(String::as_str),
        Some("bytes=100000-")
    );
    assert_eq!(std::fs::read(&final_path).expect("final"), data);
    assert_eq!(manager.snapshot().components[0].phase, Phase::Ready);
    let _ = std::fs::remove_dir_all(&root);

    // 服务器无视 Range 回 200：必须截断重下而不是把前缀重复追加坏掉。
    let other: Vec<u8> = (0..200_000u32).map(|index| (index % 239) as u8).collect();
    let ignore_range = TestServer::start(ranged_handler(other.clone(), false));
    let artifact2 = ArtifactSpec {
        file_name: "restart.bin".to_owned(),
        size_bytes: other.len() as u64,
        sha256: sha_hex(&other),
        mirrors: vec![format!("{}/restart.bin", ignore_range.url)],
    };
    let root2 = temp_root("restart");
    let dir2 = root2.join(STEM_FISSION_SMALL_ID);
    std::fs::create_dir_all(&dir2).expect("dir");
    std::fs::write(part_path_for(&dir2.join("restart.bin")), &other[..50_000]).expect("prefix");
    let manager2 = ComponentManager::new(make_registry(false, vec![artifact2]), &root2);
    manager2
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], test_policy())
        .expect("restart batch");
    assert_eq!(
        std::fs::read(dir2.join("restart.bin")).expect("final2"),
        other
    );
    assert_eq!(ignore_range.requests().len(), 1);
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn checksum_mismatch_and_incomplete_stream_are_loud_and_never_install() {
    let expected = b"expected-payload".to_vec();
    let wrong = b"tampered-payload".to_vec();
    assert_eq!(expected.len(), wrong.len());
    let wrong_server = TestServer::start(ranged_handler(wrong, true));
    let artifact = ArtifactSpec {
        file_name: "bad.bin".to_owned(),
        size_bytes: expected.len() as u64,
        sha256: sha_hex(&expected),
        mirrors: vec![format!("{}/bad.bin", wrong_server.url)],
    };
    let root = temp_root("badsum");
    let manager = ComponentManager::new(make_registry(false, vec![artifact]), &root);
    let summary = manager
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], test_policy())
        .expect("batch report");
    assert_eq!(
        summary.failed_artifacts[0].kind,
        FailureKind::ChecksumMismatch
    );
    let dir = root.join(STEM_FISSION_SMALL_ID);
    assert!(
        !dir.join("bad.bin").exists(),
        "must not install half/corrupt product"
    );
    assert!(
        !part_path_for(&dir.join("bad.bin")).exists(),
        "corrupt .part must be discarded so retry is not poisoned"
    );
    assert_eq!(manager.snapshot().components[0].phase, Phase::Failed);
    let _ = std::fs::remove_dir_all(&root);

    // 响应 Content-Length 宣称满长但提前断开：Incomplete，.part 保留可续。
    let payload = vec![9u8; 10_000];
    let payload_for_server = payload.clone();
    let truncating = TestServer::start(move |_request, stream| {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload_for_server.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&payload_for_server[..4_000]);
        let _ = stream.flush();
    });
    let artifact2 = ArtifactSpec {
        file_name: "cut.bin".to_owned(),
        size_bytes: 10_000,
        sha256: sha_hex(&payload),
        mirrors: vec![format!("{}/cut.bin", truncating.url)],
    };
    let root2 = temp_root("cut");
    let manager2 = ComponentManager::new(make_registry(false, vec![artifact2]), &root2);
    let summary2 = manager2
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], test_policy())
        .expect("batch report");
    assert_eq!(summary2.failed_artifacts[0].kind, FailureKind::Incomplete);
    let dir2 = root2.join(STEM_FISSION_SMALL_ID);
    assert!(!dir2.join("cut.bin").exists());
    assert_eq!(
        std::fs::metadata(part_path_for(&dir2.join("cut.bin")))
            .expect(".part kept")
            .len(),
        4_000
    );
    let _ = std::fs::remove_dir_all(&root2);
}

#[test]
fn batch_single_failure_continues_other_artifacts_and_components_and_summarizes() {
    let first = vec![1u8; 2048];
    let second = vec![2u8; 1024];
    let other = vec![3u8; 512];
    let second_for_server = second.clone();
    let other_for_server = other.clone();
    let server = TestServer::start(move |request, stream| match request.target.as_str() {
        "/first.bin" => serve_response(
            stream,
            &HttpResponse {
                status: 404,
                headers: vec![("Content-Length".to_owned(), "0".to_owned())],
                body: Vec::new(),
            },
        ),
        "/second.bin" => serve_response(
            stream,
            &HttpResponse {
                status: 200,
                headers: vec![(
                    "Content-Length".to_owned(),
                    second_for_server.len().to_string(),
                )],
                body: second_for_server.clone(),
            },
        ),
        "/other.bin" => serve_response(
            stream,
            &HttpResponse {
                status: 200,
                headers: vec![(
                    "Content-Length".to_owned(),
                    other_for_server.len().to_string(),
                )],
                body: other_for_server.clone(),
            },
        ),
        _ => serve_response(
            stream,
            &HttpResponse {
                status: 404,
                headers: vec![("Content-Length".to_owned(), "0".to_owned())],
                body: Vec::new(),
            },
        ),
    });
    let registry = ComponentRegistry::from_components(vec![
        ComponentSpec {
            id: "comp-a".to_owned(),
            name_key: "A".to_owned(),
            feature_key: "A".to_owned(),
            license: "MIT".to_owned(),
            attribution: "test".to_owned(),
            optional: false,
            artifacts: vec![
                ArtifactSpec {
                    file_name: "first.bin".to_owned(),
                    size_bytes: first.len() as u64,
                    sha256: sha_hex(&first),
                    mirrors: vec![format!("{}/first.bin", server.url)],
                },
                ArtifactSpec {
                    file_name: "second.bin".to_owned(),
                    size_bytes: second.len() as u64,
                    sha256: sha_hex(&second),
                    mirrors: vec![format!("{}/second.bin", server.url)],
                },
            ],
        },
        ComponentSpec {
            id: "comp-b".to_owned(),
            name_key: "B".to_owned(),
            feature_key: "B".to_owned(),
            license: "MIT".to_owned(),
            attribution: "test".to_owned(),
            optional: false,
            artifacts: vec![ArtifactSpec {
                file_name: "other.bin".to_owned(),
                size_bytes: other.len() as u64,
                sha256: sha_hex(&other),
                mirrors: vec![format!("{}/other.bin", server.url)],
            }],
        },
    ])
    .expect("registry");
    let root = temp_root("continue");
    let manager = ComponentManager::new(registry, &root);
    let summary = manager
        .download_many_blocking(&["comp-a".to_owned(), "comp-b".to_owned()], test_policy())
        .expect("batch");
    assert_eq!(summary.failed_artifacts.len(), 1);
    assert_eq!(summary.failed_artifacts[0].file_name, "first.bin");
    assert_eq!(
        summary.failed_artifacts[0].kind,
        FailureKind::HttpStatus(404)
    );
    assert_eq!(summary.succeeded_components, vec!["comp-b".to_owned()]);
    assert!(
        root.join("comp-a/second.bin").exists(),
        "second artifact continued after first failed"
    );
    assert!(!root.join("comp-a/first.bin").exists());
    assert!(
        root.join("comp-b/other.bin").exists(),
        "next component continued"
    );
    let snap = manager.snapshot();
    let comp_a = snap
        .components
        .iter()
        .find(|row| row.id == "comp-a")
        .expect("a");
    assert_eq!(comp_a.phase, Phase::Failed);
    assert_eq!(comp_a.verified_artifacts, vec!["second.bin".to_owned()]);
    assert_eq!(comp_a.missing_artifacts, vec!["first.bin".to_owned()]);
    assert_eq!(comp_a.failed_artifacts.len(), 1);
    let comp_b = snap
        .components
        .iter()
        .find(|row| row.id == "comp-b")
        .expect("b");
    assert_eq!(comp_b.phase, Phase::Ready);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn disk_full_preflight_is_loud_before_network_and_hints_space() {
    let server = TestServer::start(ranged_handler(vec![1u8; 8], true));
    let artifact = ArtifactSpec {
        file_name: "huge.bin".to_owned(),
        size_bytes: 8,
        sha256: sha_hex(&[1u8; 8]),
        mirrors: vec![format!("{}/huge.bin", server.url)],
    };
    let mut policy = test_policy();
    policy.reserve_bytes = u64::MAX;
    let root = temp_root("diskfull");
    let manager = ComponentManager::new(make_registry(false, vec![artifact]), &root);
    let summary = manager
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], policy)
        .expect("batch report");
    assert_eq!(summary.failed_artifacts[0].kind, FailureKind::DiskFull);
    assert!(
        summary.failed_artifacts[0].detail.contains("need")
            && summary.failed_artifacts[0].detail.contains("available"),
        "detail must name needed/available space: {}",
        summary.failed_artifacts[0].detail
    );
    assert!(
        server.requests().is_empty(),
        "preflight disk check must run before HTTP"
    );
    assert!(!root.join(STEM_FISSION_SMALL_ID).join("huge.bin").exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_keeps_part_and_next_attempt_resumes_then_ready() {
    let data: Vec<u8> = (0..2_000_000u32).map(|index| (index % 251) as u8).collect();
    let slow_data = data.clone();
    let slow = TestServer::start(move |_request, stream| {
        let total = slow_data.len();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(head.as_bytes());
        for chunk in slow_data.chunks(16 * 1024) {
            if stream.write_all(chunk).is_err() {
                return;
            }
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(4));
        }
    });
    let fast = TestServer::start(ranged_handler(data.clone(), true));
    let artifact = ArtifactSpec {
        file_name: "cancel.bin".to_owned(),
        size_bytes: data.len() as u64,
        sha256: sha_hex(&data),
        mirrors: vec![
            format!("{}/slow.bin", slow.url),
            format!("{}/fast.bin", fast.url),
        ],
    };
    let root = temp_root("cancel");
    let manager = ComponentManager::new(make_registry(false, vec![artifact]), &root);
    let mut policy = test_policy();
    policy.read_timeout = Duration::from_secs(10);
    manager
        .download_many_async(&[STEM_FISSION_SMALL_ID.to_owned()], policy.clone())
        .expect("start async");
    let started = Instant::now();
    loop {
        let snap = manager.snapshot();
        if snap.components[0].phase == Phase::Downloading && snap.components[0].received_bytes > 0 {
            break;
        }
        if started.elapsed() > Duration::from_secs(5) {
            panic!(
                "download never entered Downloading with progress: {:?}",
                manager.snapshot()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    manager.cancel(STEM_FISSION_SMALL_ID);
    let wait_start = Instant::now();
    while manager.is_busy() {
        if wait_start.elapsed() > Duration::from_secs(5) {
            panic!("cancel did not finish worker");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let snap = manager.snapshot();
    let view = &snap.components[0];
    assert_eq!(view.phase, Phase::Missing);
    assert!(view.cancelled, "cancel must be disclosed on row");
    assert!(view.resumable_bytes > 0, "resumable .part must be reported");
    let final_path = root.join(STEM_FISSION_SMALL_ID).join("cancel.bin");
    assert!(!final_path.exists());
    assert!(
        part_path_for(&final_path).exists(),
        ".part must be kept after cancel"
    );
    let prefix_len = std::fs::metadata(part_path_for(&final_path))
        .expect("part")
        .len();

    // 续传一次：慢镜像若被选会重发；这里令慢镜像直接 503，快镜像应收到 Range 前缀并成功。
    drop(slow);
    let failing = TestServer::start(|_request, stream| {
        serve_response(
            stream,
            &HttpResponse {
                status: 503,
                headers: vec![("Content-Length".to_owned(), "0".to_owned())],
                body: Vec::new(),
            },
        )
    });
    // 重建清单以慢镜像 503 在前、快镜像在后，并引用同一 root 下已有 .part。
    let artifact2 = ArtifactSpec {
        file_name: "cancel.bin".to_owned(),
        size_bytes: data.len() as u64,
        sha256: sha_hex(&data),
        mirrors: vec![
            format!("{}/bad.bin", failing.url),
            format!("{}/fast.bin", fast.url),
        ],
    };
    let manager2 = ComponentManager::new(make_registry(false, vec![artifact2]), &root);
    let mut policy2 = test_policy();
    policy2.attempts = 1;
    let summary = manager2
        .download_many_blocking(&[STEM_FISSION_SMALL_ID.to_owned()], policy2)
        .expect("resume batch");
    assert!(
        !summary.has_failures(),
        "fast mirror must complete resumed download: {summary:?}"
    );
    let fast_reqs = fast.requests();
    assert!(!fast_reqs.is_empty());
    let expected_range = format!("bytes={prefix_len}-");
    assert_eq!(
        fast_reqs[0].headers.get("range").map(String::as_str),
        Some(expected_range.as_str()),
        "resume must request Range from existing .part length"
    );
    assert_eq!(std::fs::read(&final_path).expect("final"), data);
    assert_eq!(manager2.snapshot().components[0].phase, Phase::Ready);
    let _ = std::fs::remove_dir_all(&root);
}
