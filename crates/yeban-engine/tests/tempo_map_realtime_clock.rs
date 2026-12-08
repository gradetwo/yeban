//! `T-FIX-2012318`（返工 `T-FIX-2014353`）：**实时走带消费 `tempo_map`**。
//!
//! 判定量：同一份速度图下，`Transport` 的实时 tick 位置与离线
//! `TempoMap::ticks_for_frames_from(..., Round)` 的落点一致；量子切分方式
//! （一次大块 / 多个小块）不改变结果。夹具：48 kHz / 960 PPQ，128 BPM 起，
//! tick 960 起 240 BPM ⇒ tick 960 = 22500 帧、tick 1920 = 34500 帧。
//!
//! ⚠ 全部为纯状态机（无设备、无文件）；零分配由既有
//! `transport_rt_zero_alloc` 判据把守，本文件只钉时钟数值。

use yeban_engine::transport::{TempoPoint, Transport};
use yeban_model::time_math::{FrameToTickRounding, TempoMap};

const PPQ: u64 = 960;

fn mapped(sample_rate: u32) -> &'static [TempoPoint] {
    let map = TempoMap::new(128.0, [(960, 240.0)].into_iter().collect());
    let point_frame = map
        .frames_at_tick(960, PPQ, sample_rate)
        .expect("合法速度图");
    Box::leak(
        vec![
            TempoPoint::from_bpm(0, 128.0, 0),
            TempoPoint::from_bpm(960, 240.0, point_frame),
        ]
        .into_boxed_slice(),
    )
}

fn offline_ticks(frames: u64, sample_rate: u32) -> u64 {
    let map = TempoMap::new(128.0, [(960, 240.0)].into_iter().collect());
    map.ticks_for_frames_from(0, frames, PPQ, sample_rate, FrameToTickRounding::Round)
        .expect("合法速度图必须可换算")
}

fn realtime(sample_rate: u32, frames: u64, chunks: &[u64]) -> Transport {
    let points = mapped(sample_rate);
    let mut transport = Transport::free_running(sample_rate, 128.0);
    transport.arm_with_tempo(sample_rate, 128.0, Some(points));
    if chunks.is_empty() {
        transport.advance_frames_with_tempo(frames, points);
    } else {
        for chunk in chunks {
            transport.advance_frames_with_tempo(*chunk, points);
        }
    }
    transport
}

#[test]
fn realtime_crosses_one_tempo_point_like_offline() {
    let transport = realtime(48_000, 34_500, &[]);
    assert_eq!(
        transport.position_ticks(),
        1_920,
        "128→240 BPM 的 tick 1920 必须在 34500 帧处到达"
    );
    assert_eq!(
        transport.position_ticks(),
        offline_ticks(34_500, 48_000),
        "实时与离线必须给出同一个 tick"
    );
    println!(
        "[T-FIX-2012318] frames=34500 constant_before={} mapped_after={}",
        Transport::free_running(48_000, 128.0).ticks_for_frames(34_500),
        transport.position_ticks()
    );
    assert_eq!(transport.position_frames(), 34_500);
}

#[test]
fn quantum_split_does_not_change_the_clock() {
    let one_shot = realtime(48_000, 34_500, &[]);
    let mut chunks = vec![128u64; 269];
    chunks.push(68);
    let split = realtime(48_000, 34_500, &chunks);
    assert_eq!(
        split.position_ticks(),
        one_shot.position_ticks(),
        "269 个 128 帧量子的总 tick 必须与一次 34500 帧相同"
    );
    assert_eq!(split.position_frames(), one_shot.position_frames());
}

#[test]
fn seek_uses_the_mapped_frame_grid() {
    let points = mapped(48_000);
    let mut transport = Transport::free_running(48_000, 128.0);
    transport.arm_with_tempo(48_000, 128.0, Some(points));
    transport.seek_with_tempo(1_920, points);
    assert_eq!(transport.position_frames(), 34_500);
    assert_eq!(transport.advance_frames_with_tempo(12_000, points), 960);
    assert_eq!(transport.position_ticks(), 2_880);
    assert_eq!(transport.position_frames(), 46_500);
}

#[test]
fn an_empty_map_keeps_the_constant_path_bit_identical() {
    let mut constant = Transport::free_running(48_000, 128.0);
    constant.arm_with_tempo(48_000, 128.0, None);
    assert_eq!(constant.advance_frames(34_500), 1_472);
    assert_eq!(
        constant.position_ticks(),
        Transport::free_running(48_000, 128.0).ticks_for_frames(34_500),
        "空速度图必须仍走旧恒定路径"
    );
}

#[test]
fn mapped_clock_does_not_assume_48_khz() {
    let frames = |tick: u64| {
        let map = TempoMap::new(128.0, [(960, 240.0)].into_iter().collect());
        map.frames_at_tick(tick, PPQ, 44_100).expect("合法速度图")
    };
    let end = frames(1_920);
    let transport = realtime(44_100, end, &[]);
    assert_eq!(
        transport.position_ticks(),
        1_920,
        "44.1 kHz 下也必须按同一条速度图到达 tick 1920"
    );
    assert_eq!(
        transport.position_ticks(),
        offline_ticks(end, 44_100),
        "44.1 kHz 的实时/离线落点必须一致"
    );
    assert_eq!(frames_for_check(&transport, 1_920, mapped(44_100)), end);
}

fn frames_for_check(transport: &Transport, tick: u64, points: &[TempoPoint]) -> u64 {
    transport.frames_for_tick_with_tempo(tick, points)
}
