//! T-FIX-2005294：punch 门控 ＋ 循环多遍 take 的判据。
//!
//! ## 本单要证的三句话（与任务验收逐条对应）
//!
//! 1. **区间外不落录**：punch-in 之前的帧照拉、只不推 ⇒ 落盘 WAV 的首帧就是
//!    punch-in 那一帧（帧号可从样本值反推），帧数恰好 = punch-out − punch-in。
//! 2. **区间内落录**：punch-out 到了自动收尾（`take_ended`），停录后报告帧数、
//!    起录 tick 与落盘内容三者一致。
//! 3. **循环两圈生成两遍**：两圈循环 ⇒ 两遍 take（主报告 ＋ `additional_takes`），
//!    各遍帧数 = 循环跨度，落盘路径按 `-take-{n}` 派生；落进工程后一条摆放挂
//!    `TakeGroup { takes: [遍1, 遍2], active_take: 0 }`，激活 take 恒为第 1 遍。
//!
//! ## 帧号口径（⛔ 不靠"数了多少帧就信多少"）
//!
//! 假源是无限帧号斜坡 `value(frame) = frame × 3e-6`（[`record_device_wiring`] 同款）：
//! 落盘码反推帧号，容差 **±2 帧**（i24 量化 ＋ TPDF 抖动各 ±1 码 ≈ ±0.04 帧，
//! 容差留足）。于是"首帧是不是 punch-in 那一帧"是**逐帧可判**的，⛔ 不是数总数。
//!
//! ## 红对照（本文件自带）
//!
//! 同一套断言在 `RecordGate::default()`（门控关）下必须**变红**：
//! - `punch_gate_disabled_records_everything`：门控关 ⇒ 落盘帧数 = 全部拉帧
//!   （区间外也落了），证明判据 ①② 真的在量门控；
//! - `loop_rotation_disabled_records_a_single_take`：轮换关 ⇒ 只有一遍，
//!   证明判据 ③ 真的在量轮换。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use yeban_app::record_device::InputSourceFactory;
use yeban_app::record_landing::{RecordTarget, land_recording_as_take, land_recording_at};
use yeban_app::record_wav::{InputSource, RecordGate, RecordOptions, Recorder};
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::TrackKind;
use yeban_model::samples::filled_project;
use yeban_model::{EntityId, YebanProjectV1};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::{read_plain_wav, write_plain_wav};

/// 采样率（= [`RecordOptions::default`] 的值）。
const SAMPLE_RATE: u32 = 48_000;
/// 声道数（判据全程单声道：样本序号 = 帧序号，⛔ 不绕交错）。
const CHANNELS: u16 = 1;
/// 帧号斜坡步长（[`record_device_wiring`] 同款：`3e-6 × 8388608 ≈ 25 码/帧`）。
const RAMP_STEP: f32 = 3.0e-6;
/// punch-in（帧）：1.0 s 处开门。
const PUNCH_IN_FRAMES: u64 = 48_000;
/// punch-out（帧）：1.2 s 处收尾 ⇒ 区间内恰好 9600 帧。
const PUNCH_OUT_FRAMES: u64 = 57_600;
/// 循环跨度（帧）：0.1 s = 一圈。
const LOOP_SPAN_FRAMES: u64 = 4800;
/// 落工程会话用的固定时刻。
const NOW: u64 = 1_760_000_000_000;

/// 判据用目录（`target/` 已被 gitignore ⇒ ⛔ 不污染仓库）。
fn scratch(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tmp/mod-app-record-punch-gate-and-loop-takes");
    std::fs::create_dir_all(&dir).expect("建判据目录");
    dir.join(format!("{tag}-{}.wav", std::process::id()))
}

/// 建环参数（各判据同一条）。
fn options() -> RecordOptions {
    RecordOptions {
        seconds: 1.0,
        sample_rate: SAMPLE_RATE,
        channels: CHANNELS,
        capacity_frames: 8192,
        drain_batch: 512,
        ..RecordOptions::default()
    }
}

/// 等到条件成立（超时即**红**：⛔ 不用"睡固定时长"来赌）。
fn wait_until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("等待超时：{what}");
}

/// ⭐ **帧号斜坡源**（无限）：`value(frame) = frame × step` ⇒ 首帧索引可从落盘码反推。
#[derive(Debug)]
struct FrameIndexRamp {
    channels: u16,
    step: f32,
    produced: u64,
}

impl FrameIndexRamp {
    fn new(channels: u16, step: f32) -> Self {
        Self {
            channels,
            step,
            produced: 0,
        }
    }
}

impl InputSource for FrameIndexRamp {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn next_block(&mut self, frames: usize, out: &mut [f32]) -> usize {
        let channels = usize::from(self.channels.max(1));
        let whole = frames.min(out.len() / channels);
        for index in 0..whole {
            let value = (self.produced + index as u64) as f32 * self.step;
            out[index * channels..(index + 1) * channels].fill(value);
        }
        self.produced += whole as u64;
        whole
    }

    fn label(&self) -> &'static str {
        "frame-index-ramp(判据2005294)"
    }
}

/// 产出 [`FrameIndexRamp`] 的工厂（⭐ 判据走产品那条 `start_gated_with_factory` 缝）。
#[derive(Debug)]
struct RampFactory;

impl InputSourceFactory for RampFactory {
    fn open(&self, options: &RecordOptions) -> Result<Box<dyn InputSource + Send>, String> {
        Ok(Box::new(FrameIndexRamp::new(
            options.channels.max(1),
            RAMP_STEP,
        )))
    }

    fn label(&self) -> &'static str {
        "frame-index-ramp(判据2005294)"
    }
}

/// 读回一段 WAV 的 i24 码（单声道）。
fn read_codes(path: &Path) -> Vec<i32> {
    let (_format, buffer) = read_plain_wav(path).expect("读回 WAV");
    let PcmBuffer::Int24(codes) = buffer else {
        panic!("落盘必须是 24-bit 整数 PCM");
    };
    codes
}

/// 从 i24 码反推帧号（`码 ÷ (步长 × 2^23)`）。
fn frame_of(code: i32) -> f64 {
    f64::from(code) / (f64::from(RAMP_STEP) * 8_388_608.0)
}

/// 断言：落盘 WAV 的首帧帧号 ≈ `expected`（容差 ±2 帧），且帧数 = `frames`。
fn assert_first_frame(path: &Path, expected: u64, frames: u64) {
    let codes = read_codes(path);
    assert_eq!(
        codes.len() as u64,
        frames,
        "落盘帧数必须是 {frames}（{}）",
        path.display()
    );
    let first = frame_of(*codes.first().expect("至少一帧"));
    assert!(
        (first - expected as f64).abs() <= 2.0,
        "首帧帧号必须是 {expected}±2，实际 {first:.1}（{}）",
        path.display()
    );
}

/// ⭐ **判据 ①②：punch 门控 —— 区间外不落录、区间内落录、到 punch-out 自动收尾**。
#[test]
fn record_punch_gate_2005294() {
    let path = scratch("punch-gate");
    let mut recorder = Recorder::new();
    let gate = RecordGate {
        punch_in_frames: Some(PUNCH_IN_FRAMES),
        punch_out_frames: Some(PUNCH_OUT_FRAMES),
        ..RecordGate::default()
    };
    recorder
        .start_gated_with_factory(&path, &options(), &RampFactory, 0, Some(960), gate)
        .expect("起录");
    // ⭐ 起录当场门控还没开 ⇒ 红态必须晚到（`capture_open == false`）。
    assert_eq!(
        recorder.live_status().map(|live| live.capture_open),
        Some(false),
        "punch-in 之前捕获必须还没打开"
    );
    // ⭐ 等自动收尾（工作线程在 punch-out 边界退出循环并置位）。
    wait_until("等 punch-out 自动收尾", || recorder.take_ended());
    assert!(
        recorder.live_status().is_some_and(|live| live.capture_open),
        "punch-in 之后捕获必须已打开"
    );
    let report = recorder.stop().expect("停录");
    // ⭐ 帧数恰好 = 区间内帧数（区间外一帧都没推）。
    assert_eq!(
        report.frames,
        PUNCH_OUT_FRAMES - PUNCH_IN_FRAMES,
        "落盘帧数必须是区间内帧数"
    );
    assert_eq!(report.start_tick, Some(960), "起录 tick 原样进报告");
    assert!(report.additional_takes.is_empty(), "无轮换 ⇒ 只有一遍");
    // ⭐ 首帧就是 punch-in 那一帧、尾帧就是 punch-out 前一帧（逐帧反推）。
    assert_first_frame(&path, PUNCH_IN_FRAMES, report.frames);
    let codes = read_codes(&path);
    let last = frame_of(*codes.last().expect("至少一帧"));
    assert!(
        (last - (PUNCH_OUT_FRAMES - 1) as f64).abs() <= 2.0,
        "尾帧帧号必须是 {}±2，实际 {last:.1}",
        PUNCH_OUT_FRAMES - 1
    );
}

/// ⭐ **判据 ③：循环两圈生成两遍**（每遍 = 循环跨度，第二遍起录 tick = 循环起点）。
#[test]
fn record_loop_takes_2005294() {
    let path = scratch("loop-takes");
    let mut recorder = Recorder::new();
    let gate = RecordGate {
        // ⭐ 用 punch-out 当"两圈到了就停"的刹车：工作线程在 9600 帧处自动收尾，
        // 第 3 遍 0 帧 ⇒ 不落盘、不进报告（⛔ 不靠"睡固定时长"赌停录点）。
        punch_out_frames: Some(LOOP_SPAN_FRAMES * 2),
        take_span_frames: Some(LOOP_SPAN_FRAMES),
        first_take_span_frames: Some(LOOP_SPAN_FRAMES),
        loop_start_tick: Some(0),
        ..RecordGate::default()
    };
    recorder
        .start_gated_with_factory(&path, &options(), &RampFactory, 0, Some(0), gate)
        .expect("起录");
    wait_until("等两圈自动收尾", || recorder.take_ended());
    let report = recorder.stop().expect("停录");
    // ⭐ 两遍、每遍恰好一圈。
    assert_eq!(report.frames, LOOP_SPAN_FRAMES, "第 1 遍恰好一圈");
    assert_eq!(
        report.additional_takes.len(),
        1,
        "两圈 ⇒ 恰好多一遍（共两遍）"
    );
    let take2 = &report.additional_takes[0];
    assert_eq!(take2.frames, LOOP_SPAN_FRAMES, "第 2 遍恰好一圈");
    assert_eq!(take2.start_tick, Some(0), "第 2 遍起录 tick = 循环起点");
    // ⭐ 第 2 遍落盘路径按 `-take-2` 派生、文件真实存在。
    assert_eq!(take2.path, RecordGate::take_path(&path, 1));
    assert!(take2.path.is_file(), "第 2 遍 WAV 必须真实落盘");
    // ⭐ 逐帧反推：两遍是推入帧流上连续的两段（第 2 遍首帧 = 第 4800 帧）。
    assert_first_frame(&path, 0, LOOP_SPAN_FRAMES);
    assert_first_frame(&take2.path, LOOP_SPAN_FRAMES, LOOP_SPAN_FRAMES);
    assert!(
        report.summary().contains("takes=2"),
        "报告行必须写明遍数：{}",
        report.summary()
    );
}

/// ⭐ **红对照 ①②：门控关 ⇒ 区间外也落录**（同一套断言在无门控下必须变红）。
#[test]
fn punch_gate_disabled_records_everything() {
    let path = scratch("punch-gate-off");
    let mut recorder = Recorder::new();
    recorder
        .start_gated_with_factory(
            &path,
            &options(),
            &RampFactory,
            0,
            Some(960),
            RecordGate::default(),
        )
        .expect("起录");
    // ⭐ 门控关 ⇒ 没有自动收尾：拉够区间再手动停（等拉帧超过 punch-out）。
    wait_until("等拉帧超过 punch-out", || {
        recorder.pulled_frames() >= PUNCH_OUT_FRAMES
    });
    let report = recorder.stop().expect("停录");
    // ⭐ 旧行为：首帧是第 0 帧（区间外照录），帧数远大于区间内帧数。
    assert_first_frame(&path, 0, report.frames);
    assert!(
        report.frames > PUNCH_OUT_FRAMES - PUNCH_IN_FRAMES,
        "门控关时落盘帧数必须大于区间内帧数（实际 {}）",
        report.frames
    );
}

/// ⭐ **红对照 ③：轮换关 ⇒ 只有一遍**（同一套断言在无轮换下必须变红）。
#[test]
fn loop_rotation_disabled_records_a_single_take() {
    let path = scratch("loop-rotation-off");
    let mut recorder = Recorder::new();
    let gate = RecordGate {
        punch_out_frames: Some(LOOP_SPAN_FRAMES * 2),
        ..RecordGate::default()
    };
    recorder
        .start_gated_with_factory(&path, &options(), &RampFactory, 0, Some(0), gate)
        .expect("起录");
    wait_until("等自动收尾", || recorder.take_ended());
    let report = recorder.stop().expect("停录");
    assert_eq!(
        report.frames,
        LOOP_SPAN_FRAMES * 2,
        "轮换关时两圈录进同一遍"
    );
    assert!(report.additional_takes.is_empty(), "轮换关 ⇒ 必须只有一遍");
}

/// 落工程用的空工程 ＋ 一条音频轨（[`punch_landing`] 同款）。
fn project() -> (YebanProjectV1, EntityId) {
    let mut project = filled_project();
    for track in project.tracks.values_mut() {
        track.clips.clear();
    }
    let track = project
        .tracks
        .iter()
        .find(|(id, t)| **id != project.master_bus_track_id && t.kind == TrackKind::Audio)
        .map(|(id, _)| *id)
        .expect("音频轨");
    (project, track)
}

fn port_for(project: &YebanProjectV1) -> UndoPort {
    UndoPort::new(
        UndoSession::open("<punch-gate-loop-takes>", "yeban-app", project.clone(), NOW)
            .expect("会话"),
    )
}

/// 写一段 16-bit 单声道 WAV（落工程夹具；内容不同 ⇒ 资产哈希不同 ⇒ 不同的 clip）。
fn write_wav(path: &Path, frames: usize, value: i16) {
    write_plain_wav(
        path,
        &PcmFormat::integer(1, 48_000, 16),
        &PcmBuffer::Int16(vec![value; frames]),
    )
    .expect("写 WAV");
}

/// ⭐ **判据 ③（落工程一半）：两遍挂到同一摆放上当 take**。
#[test]
fn loop_takes_land_as_one_placement_with_a_take_group() {
    let dir = std::env::temp_dir().join(format!(
        "yeban-2005294-takes-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("临时目录");
    let take1_path = dir.join("take-1.wav");
    let take2_path = dir.join("take-2.wav");
    write_wav(&take1_path, 4800, 1000);
    write_wav(&take2_path, 4800, 2000);
    let (project, track) = project();
    let port = port_for(&project);
    // ⭐ `filled_project` 夹具自带 2 条片段在池里（`project()` 只清了摆放，
    // 没清池）；断言用增量（两遍 ⇒ 恰好 +2），⛔ 不写死绝对数。
    let pool_before = port.try_project().expect("工程").clip_pool.len();
    // ⭐ 第 1 遍正常落地 ⇒ 一条摆放。
    let landed = land_recording_at(&port, &take1_path, NOW, 0, RecordTarget::Track(track))
        .expect("第 1 遍落地");
    let placed = landed.placement.clone().expect("第 1 遍有摆放");
    // ⭐ 第 2 遍挂到同一摆放上 ⇒ 不新建摆放，只加 take。
    let extra = land_recording_as_take(&port, &take2_path, NOW, track, placed.placement.id)
        .expect("第 2 遍挂 take");
    assert!(extra.committed, "第 2 遍必须提交");
    let after = port.try_project().expect("工程");
    let group = after
        .take_groups
        .get(&placed.placement.id)
        .expect("摆放必须挂上 take 组");
    assert_eq!(group.takes.len(), 2, "两圈 ⇒ 组里恰好两遍");
    assert_eq!(group.active_take, 0, "激活 take 恒为第 1 遍");
    assert_eq!(
        group.takes[0], placed.placement.clip_id,
        "组首 = 第 1 遍 clip"
    );
    assert_eq!(group.takes[1], extra.clip_id, "组次 = 第 2 遍 clip");
    let placement_after = after
        .tracks
        .get(&track)
        .and_then(|t| t.clips.get(&placed.placement.id))
        .expect("摆放仍在");
    assert_eq!(
        placement_after.clip_id, placed.placement.clip_id,
        "挂 take 不改摆放自己的 clip_id"
    );
    assert_eq!(
        after.tracks.get(&track).expect("音轨").clips.len(),
        1,
        "两遍仍是一条摆放（⛔ 不新增摆放）"
    );
    assert_eq!(
        after.clip_pool.len(),
        pool_before + 2,
        "两遍 ⇒ clip 池恰好多两条音频片段（夹具自带 {pool_before} 条）"
    );
    assert!(
        after.clip_pool.contains_key(&placed.placement.clip_id),
        "第 1 遍 clip 必须在池里"
    );
    assert!(
        after.clip_pool.contains_key(&extra.clip_id),
        "第 2 遍 clip 必须在池里"
    );
    // ⭐ 幂等：同一遍再挂一次 ⇒ 不报错、不重复加。
    let dup = land_recording_as_take(&port, &take2_path, NOW, track, placed.placement.id)
        .expect("重复挂同一遍");
    assert!(!dup.committed, "内容相同的遍不重复加入");
    let after_dup = port.try_project().expect("工程");
    assert_eq!(
        after_dup
            .take_groups
            .get(&placed.placement.id)
            .expect("take 组")
            .takes
            .len(),
        2,
        "重复挂之后组里仍是两遍"
    );
    // ⭐ 摆放不存在 ⇒ 响亮拒绝，不新建摆放。
    let missing = land_recording_as_take(&port, &take2_path, NOW, track, EntityId::new());
    assert!(missing.is_err(), "目标摆放不存在必须响亮拒绝");
    let _ = std::fs::remove_dir_all(&dir);
}
