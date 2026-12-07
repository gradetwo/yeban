//! T-FIX-2014203 / LAT-U15：VST3 下载进度节流 —— 同场景实测。
//!
//! 本地 HTTP 服务器提供 128 MiB 固定体；一次下载里同时数两路：
//! - 原始回调数（旧代码会投递的事件循环回调数，一块 64KB 一次）；
//! - 节流门放行数（新代码实际投递数）。
//!
//! 同一次下载、同台机器、同冷热状态，直接可比。终态判据：成功落盘且无 .part 残留。

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use yeban_app::vst3_catalog::{
    InstallTarget, download_installer, should_emit_vst3_download_progress,
};

/// 128 MiB → 2048 块 64KB 回调（TCP 短读只会更多，不会更少）。
const BODY_LEN: u64 = 128 * 1024 * 1024;
const CHUNK: u64 = 64 * 1024;

/// 单次请求的本地 HTTP 服务器：读完请求头后回固定体（Content-Length 齐全）。
fn serve_once(listener: TcpListener, body: Arc<Vec<u8>>) {
    let (mut stream, _) = listener.accept().expect("accept");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let mut buf = [0_u8; 4096];
    let mut head = Vec::new();
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                head.extend_from_slice(&buf[..n]);
                if head.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).expect("write header");
    stream.write_all(&body).expect("write body");
    stream.flush().ok();
    drop(stream);
}

#[test]
fn download_progress_throttle_cuts_event_loop_posts() {
    let body = Arc::new(vec![0xAB_u8; BODY_LEN as usize]);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server_body = Arc::clone(&body);
    let server = std::thread::spawn(move || serve_once(listener, server_body));

    let dir = std::env::temp_dir().join(format!("yeban-lat-u15-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let target = InstallTarget {
        url: format!("http://127.0.0.1:{port}/installer.zip"),
        file_name: "installer.zip".to_string(),
    };

    let raw = Arc::new(AtomicUsize::new(0));
    let gated = Arc::new(AtomicUsize::new(0));
    let raw_c = Arc::clone(&raw);
    let gated_c = Arc::clone(&gated);
    let mut last_percent = -1_i32;
    let mut last_emit = Instant::now();
    let started = Instant::now();
    let result = download_installer(&target, &dir, |received, total| {
        raw_c.fetch_add(1, Ordering::Relaxed);
        let fraction = total.map_or(0.0, |total| {
            if total == 0 {
                0.0
            } else {
                received as f32 / total as f32
            }
        });
        let percent = (fraction * 100.0) as i32;
        if should_emit_vst3_download_progress(
            percent,
            last_percent,
            last_emit.elapsed().as_millis(),
        ) {
            last_percent = percent;
            last_emit = Instant::now();
            gated_c.fetch_add(1, Ordering::Relaxed);
        }
    });
    let elapsed = started.elapsed();
    server.join().expect("server thread");
    let path = result.expect("本地下载必须成功");
    // 终态判据：成功落盘、.part 不残留。
    assert!(path.exists(), "终态：成功必须落盘");
    assert!(
        !dir.join("installer.zip.part").exists(),
        "终态：不得留 .part"
    );

    let raw_n = raw.load(Ordering::Relaxed);
    let gated_n = gated.load(Ordering::Relaxed);
    let secs = elapsed.as_secs_f64();
    println!(
        "LAT-U15 raw_callbacks={raw_n} gated_emissions={gated_n} elapsed_ms={} raw_per_sec={:.0} gated_per_sec={:.0} ratio={:.1}x",
        elapsed.as_millis(),
        raw_n as f64 / secs,
        gated_n as f64 / secs,
        raw_n as f64 / gated_n.max(1) as f64
    );
    // 原始回调数至少等于块数（TCP 短读只会更多）。
    assert!(
        raw_n >= (BODY_LEN / CHUNK) as usize,
        "64KB 一块，回调数至少等于块数，实测 {raw_n}"
    );
    // 结构界：放行数 ≤ 101 个百分点 + 每 100ms 一次 + 2（首发/边界余量）。
    let time_legs = (elapsed.as_millis() / 100) as usize;
    assert!(
        gated_n <= 101 + time_legs + 2,
        "节流后放行数必须受百分点+100ms 双门约束，实测 {gated_n}（耗时 {}ms）",
        elapsed.as_millis()
    );
    assert!(gated_n >= 1, "至少首发一次");
    // 降幅：投递数至少砍到 1/5 以下（本地 128 MiB 实测约 1/17）。
    assert!(
        raw_n >= gated_n * 5,
        "节流必须把投递数砍到 1/5 以下，实测 raw={raw_n} gated={gated_n}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
