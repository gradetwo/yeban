//! ⭐ **T-FIX-538 判据**：捕获流"帧停了却没人说"这件事必须消灭。
//!
//! 背景（`ISS-MWWZ84O9-74AE6F`，本机两次复现）：Windows 捕获流在端点失效后
//! **静默停帧** —— `play()` 仍 `Ok`、`backend_errors` 只 +1 后冻结、帧数永久不增长，
//! 录音报告写 `dropped=0`，用户拿到一条静默截断的 take。
//!
//! 本文件钉四条：
//!
//! 1. **零帧一致性读数**：设备间歇停帧时，报告必须暴露"墙钟走了多久、其中多少
//!    毫秒连续零帧"——⛔ 不允许只看 `dropped=0` 就当作没问题（连续停帧已由
//!    T-FIX-508 响亮判为 `InputLost`，本判据钉未触发该看门狗的累计读数）；
//! 2. **端点失效种类进 `needs_rebuild`、正常种类不进**（与输出侧同一张表）；
//! 3. **零帧超门槛 ⇒ 重建**，即使端点健康读数是 `Ok`（本机实测的失效形态就是这样：
//!    后端只报 `XRun`，设备 id 仍在）；
//! 4. **重建失败如实记账**（次数 ＋ 原因），⛔ 不静默停帧。
//!
//! ⚠ 第 1 条是**行为红对照**：修前 `RecordReport::summary()` 里没有 `stalled-ms` 键，
//! 同一条断言在 `b4a20fd6` 上直接失败。第 2–4 条用到的看护入口（`attach_supervisor`、
//! `capture_health`）修前不存在 ⇒ 在 `b4a20fd6` 上编译即红（见回执的 red 记录）。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use yeban_app::record_device::{DeviceInputSource, InputBackendHealthReader};
use yeban_app::record_wav::InputBackendHealth;
use yeban_app::record_wav::{InputSource, RecordOptions, Recorder};
use yeban_engine::device::{EndpointHealth, classify_endpoint};
use yeban_engine::record::{RecordSender, record_channel};

/// T-FIX-759 后 `DeviceInputSource<H>` 要求句柄实现后端健康读取；
/// 判据不需要真实后端计数，用零读数的本地句柄满足类型约束。
#[derive(Debug, Default)]
struct FakeHandle;

impl InputBackendHealthReader for FakeHandle {
    fn backend_health(&self) -> InputBackendHealth {
        InputBackendHealth::default()
    }
}

/// 间歇停帧的"设备"：每 150 ms 只给 1 帧，其余轮询返回 0 帧。
///
/// 每段零帧短于 T-FIX-508 的测试看门狗（250 ms），不会被判为 `InputLost`；
/// 累计零帧仍须由 T-FIX-538 的捕获健康读数暴露。
struct IntermittentDeviceSource {
    channels: u16,
    next_at: Instant,
}

impl InputSource for IntermittentDeviceSource {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, _frames: usize, out: &mut [f32]) -> usize {
        let now = Instant::now();
        if now < self.next_at {
            return 0;
        }
        self.next_at = now + Duration::from_millis(150);
        let channels = usize::from(self.channels.max(1));
        for sample in &mut out[..channels] {
            *sample = 0.25;
        }
        1
    }

    fn label(&self) -> &'static str {
        "judge-intermittent-device(stalled-frames)"
    }
}

/// 从报告摘要里取一个整数键（`stalled-ms=1234` ⇒ `1234`）。
fn report_field(summary: &str, key: &str) -> u64 {
    let at = summary
        .find(key)
        .unwrap_or_else(|| panic!("报告摘要缺 {key}：{summary}"));
    summary[at + key.len()..]
        .split_whitespace()
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("{key} 的值不是整数：{summary}"))
}

/// ⭐ **判据 1（红对照）**：设备间歇停帧 ⇒ 报告必须暴露累计停帧，⛔ 不许被 `dropped=0` 掩盖。
#[test]
fn a_device_that_repeatedly_stalls_is_exposed_in_the_report() {
    let dir = std::env::temp_dir().join(format!("yeban-t538-zero-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let path = dir.join("zero.wav");
    let options = RecordOptions {
        seconds: 2.0,
        sample_rate: 48_000,
        channels: 2,
        capacity_frames: 48_000,
        drain_batch: 4096,
        tone_hz: 440.0,
    };
    let mut recorder = Recorder::new();
    recorder
        .start(
            &path,
            &options,
            Box::new(IntermittentDeviceSource {
                channels: 2,
                next_at: Instant::now(),
            }),
            0,
            None,
        )
        .expect("起录（静音腿不该在起录阶段失败）");
    std::thread::sleep(Duration::from_millis(2_100));
    let report = recorder.stop().expect("停录");

    // 既有读数：只有少量帧、0 丢弃 —— 单看它们仍会掩盖大量零帧时段。
    assert!(
        report.frames > 0 && report.frames < 100,
        "间歇设备应只落少量帧：{}",
        report.frames
    );
    assert_eq!(
        report.dropped, 0,
        "`dropped` 只数环满拒帧 ⇒ 设备停帧时它仍是 0（这就是要消灭的掩盖）"
    );

    // 新读数：墙钟与零帧累计必须把"设备停了"摆出来。
    let summary = report.summary();
    let wall = report_field(&summary, "wall-ms=");
    let stalled = report_field(&summary, "stalled-ms=");
    assert!(wall >= 2_000, "采集墙钟应≈录制时长：{summary}");
    assert!(
        stalled >= 1_500,
        "零帧累计必须超过告警阈值（{stalled} ms）并被报告暴露：{summary}"
    );
    assert!(
        stalled <= wall + 200,
        "零帧累计不可能超过墙钟（stalled={stalled} wall={wall}）：{summary}"
    );
    assert!(
        report
            .capture
            .is_stalled(yeban_app::record_wav::CAPTURE_STALL_WARN_MS),
        "报告必须能直接判出\"已停帧\"：{summary}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// ⭐ **判据 2**：端点失效种类进 `needs_rebuild`，`XRun` 这种抖动不进（与输出侧同表）。
#[test]
fn endpoint_loss_kinds_rebuild_and_heartbeat_kinds_do_not() {
    for kind in [2_u8, 3, 9] {
        let health = classify_endpoint(Some("wasapi:mic"), false, None, true, Some(kind));
        assert!(
            health.needs_rebuild(),
            "端点失效种类 {kind} 必须触发重建（实际 {health:?}）"
        );
    }
    // 12 = XRun：本机实测的失效形态**只报它**，它本身不算端点失效（由零帧看护兜底）。
    let heartbeat = classify_endpoint(Some("wasapi:mic"), false, None, true, Some(12));
    assert!(
        !heartbeat.needs_rebuild(),
        "XRun 是抖动，不该进 needs_rebuild（实际 {heartbeat:?}）"
    );
    // 点名设备不在输入清单里 ⇒ 重建。
    let gone = classify_endpoint(Some("wasapi:mic"), false, None, false, None);
    assert!(
        gone.needs_rebuild(),
        "点名设备消失必须重建（实际 {gone:?}）"
    );
}

/// ⭐ **判据 3**：零帧超门槛 ⇒ 重建，**即使**端点健康读数是 `Ok`（本机失效形态）。
#[test]
fn a_stalled_capture_rebuilds_even_when_endpoint_health_is_ok() {
    let (old_sender, receiver) = record_channel(4096, 2);
    // 旧流"还在"，但一帧都不给（模拟 audiosrv 重启后的冻结）。
    let _keep_old_sender = old_sender;
    let mut source = DeviceInputSource::new(receiver, FakeHandle);

    let polls = Arc::new(AtomicU32::new(0));
    let rebuilds = Arc::new(AtomicU32::new(0));
    let (sender_tx, sender_rx) = mpsc::channel::<RecordSender>();
    let polls_in_probe = Arc::clone(&polls);
    let rebuilds_in_closure = Arc::clone(&rebuilds);
    source.attach_supervisor(
        move || {
            polls_in_probe.fetch_add(1, Ordering::Relaxed);
            // ⭐ 关键：健康读数是 Ok —— 只看它永远不会重建（修前的形态）。
            EndpointHealth::Ok
        },
        Box::new(move |channels| {
            rebuilds_in_closure.fetch_add(1, Ordering::Relaxed);
            let (sender, receiver) = record_channel(4096, channels);
            sender_tx
                .send(sender)
                .map_err(|_| "判据侧没有接住新环".to_owned())?;
            Ok((receiver, FakeHandle))
        }),
    );

    let mut out = vec![0.0_f32; 512 * 2];
    let mut new_sender: Option<RecordSender> = None;
    let mut frames_after_rebuild = 0_usize;
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if new_sender.is_none() {
            new_sender = sender_rx.try_recv().ok();
        }
        if let Some(sender) = new_sender.as_mut() {
            for _ in 0..16 {
                let _ = sender.push_frame(&[0.25, 0.25]);
            }
        }
        let got = source.next_block(512, &mut out);
        frames_after_rebuild += got;
        if rebuilds.load(Ordering::Relaxed) >= 1 && frames_after_rebuild > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    assert!(
        rebuilds.load(Ordering::Relaxed) >= 1,
        "零帧超过门槛必须重建（即使端点健康读数是 Ok）"
    );
    assert!(polls.load(Ordering::Relaxed) >= 1, "重建前必须先问过端点");
    assert!(
        frames_after_rebuild > 0,
        "重建后的新环必须能继续供帧（帧数恢复增长）"
    );
    let health = source.capture_health();
    assert_eq!(health.rebuilds, 1, "重建尝试次数必须如实记账");
    assert_eq!(health.rebuild_failures, 0, "这次重建是成功的");
}

/// ⭐ **判据 4**：健康流从不重建（⛔ 不能把正常录音"看护"成换流）。
#[test]
fn a_healthy_capture_never_rebuilds() {
    let (mut sender, receiver) = record_channel(4096, 2);
    let mut source = DeviceInputSource::new(receiver, FakeHandle);
    let rebuilds = Arc::new(AtomicU32::new(0));
    let rebuilds_in_closure = Arc::clone(&rebuilds);
    source.attach_supervisor(
        || EndpointHealth::Ok,
        Box::new(move |_channels| {
            rebuilds_in_closure.fetch_add(1, Ordering::Relaxed);
            Err("健康流不该走到重建".to_owned())
        }),
    );

    let mut out = vec![0.0_f32; 512 * 2];
    let started = Instant::now();
    let mut total = 0_usize;
    while started.elapsed() < Duration::from_millis(600) {
        for _ in 0..16 {
            let _ = sender.push_frame(&[0.1, 0.1]);
        }
        total += source.next_block(512, &mut out);
        std::thread::sleep(Duration::from_millis(2));
    }

    assert!(total > 0, "健康流必须持续供帧");
    assert_eq!(rebuilds.load(Ordering::Relaxed), 0, "健康流不该重建");
    assert_eq!(source.capture_health().rebuilds, 0);
}

/// ⭐ **判据 5**：重建失败必须**如实记账**（次数 ＋ 原因），⛔ 不静默停帧。
#[test]
fn a_failed_rebuild_is_counted_and_reported_instead_of_silently_stalling() {
    let (_sender, receiver) = record_channel(4096, 2);
    let mut source = DeviceInputSource::new(receiver, FakeHandle);
    let attempts = Arc::new(AtomicU32::new(0));
    let attempts_in_closure = Arc::clone(&attempts);
    source.attach_supervisor(
        || EndpointHealth::DeviceGone {
            id: "wasapi:absent".to_owned(),
        },
        Box::new(move |_channels| {
            attempts_in_closure.fetch_add(1, Ordering::Relaxed);
            Err("设备不在场".to_owned())
        }),
    );

    let mut out = vec![0.0_f32; 512 * 2];
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1_300) {
        let _ = source.next_block(512, &mut out);
        std::thread::sleep(Duration::from_millis(2));
    }

    let health = source.capture_health();
    assert!(
        attempts.load(Ordering::Relaxed) >= 1,
        "端点没了必须尝试重建"
    );
    assert_eq!(
        health.rebuilds,
        u64::from(attempts.load(Ordering::Relaxed)),
        "重建尝试次数必须与看护实际调用次数一致"
    );
    assert!(
        health.rebuild_failures >= 1,
        "重建失败必须计数（⛔ 不静默停帧）"
    );
    assert_eq!(
        health.last_rebuild_error.as_deref(),
        Some("设备不在场"),
        "失败原因必须如实带进报告"
    );
    let line = health.machine_line();
    assert!(
        line.contains("rebuild-failures=") && line.contains("last-error="),
        "机器行必须暴露失败读数：{line}"
    );
}
