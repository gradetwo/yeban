//! T-FIX-2016689 判据：`yeban-record` 的 crate 层语义（此前该 crate 零测试，
//! 只能靠 engine/mcp 间接覆盖）。覆盖裁决 3862 F-01 要求的三组：`record_channel`
//! 帧数守恒与丢帧计数、`RecordDrain::pump` 落盘字节与 `frames_written`、`push_input_block`
//! 多声道分块推送。
//!
//! 红对照（回执 §4）：把 `RecordSender::push_frame` 的容量前置检查从 `slots() < channels`
//! 改成 `slots() <= channels`，`full_ring_drops_frames_...` 立即红（第 3 帧会被误判丢帧）。

use yeban_record::{RecordDrain, push_input_block, record_channel, record_channel_preflight};

/// 判据 1：帧数守恒 —— push 多少帧，drain 就交出多少帧，样本逐个一致，声道数两头一致。
#[test]
fn channel_conserves_frames_and_channels() {
    let (mut sender, mut receiver) = record_channel(4, 2);
    assert_eq!(sender.channels(), 2, "生产端声道数");
    assert_eq!(receiver.channels(), 2, "消费端声道数");

    assert!(sender.push_frame(&[0.1, 0.2]));
    assert!(sender.push_frame(&[-0.5, 0.25]));
    assert!(sender.push_frame(&[1.0, -1.0]));
    assert_eq!(sender.pushed_frames(), 3);
    assert_eq!(sender.dropped_frames(), 0);
    assert_eq!(sender.spare_frames(), 1, "容量 4 帧已用 3 帧");

    let mut drained = Vec::new();
    let count = receiver.drain_frames(16, |frame| drained.extend_from_slice(frame));
    assert_eq!(count, 3, "一帧不多一帧不少");
    assert_eq!(
        drained,
        vec![0.1, 0.2, -0.5, 0.25, 1.0, -1.0],
        "交错顺序与推入顺序一致"
    );
    assert_eq!(sender.spare_frames(), 4, "抽干后容量全空");
    assert_eq!(
        receiver.drain_frames(16, |_| panic!("空环不该再交出帧")),
        0,
        "空环 drain 必须返回 0 且不回调"
    );
}

/// 判据 2：环满丢帧必须响亮计数（`dropped_frames` 递增），不能静默丢。
#[test]
fn full_ring_drops_frames_and_counts_them() {
    let (mut sender, mut receiver) = record_channel(2, 2);
    assert!(sender.push_frame(&[0.0, 0.0]));
    assert!(sender.push_frame(&[0.0, 0.0]));
    assert_eq!(sender.spare_frames(), 0, "容量 2 帧已满");

    assert!(
        !sender.push_frame(&[0.0, 0.0]),
        "环满时整帧推入必须失败（不许半帧写入）"
    );
    assert_eq!(sender.dropped_frames(), 1, "丢帧计数必须 +1");
    assert_eq!(sender.pushed_frames(), 2, "丢的帧不计入 pushed");

    let mut frames = 0usize;
    receiver.drain_frames(8, |_| frames += 1);
    assert_eq!(frames, 2, "环里仍只有成功的 2 帧");
}

/// 判据 3：宽度不符的帧必须拒绝，且既不进环也不计丢帧（属调用方错误，不是降级）。
#[test]
fn wrong_width_frame_is_refused_without_counters() {
    let (mut sender, mut receiver) = record_channel(4, 2);
    assert!(!sender.push_frame(&[1.0]), "单声道帧交给双声道信道必须失败");
    assert!(!sender.push_frame(&[1.0, 2.0, 3.0]), "三声道帧必须失败");
    assert_eq!(sender.pushed_frames(), 0);
    assert_eq!(sender.dropped_frames(), 0, "宽度错误不是环满，不能计丢帧");
    assert_eq!(receiver.drain_frames(4, |_| unreachable!()), 0);
}

/// 判据 4：`drain_frames` 尊重 `max_frames`，多次抽取不重不漏。
#[test]
fn drain_respects_max_frames_and_accumulates() {
    let (mut sender, mut receiver) = record_channel(8, 1);
    for value in 0..5u8 {
        assert!(sender.push_frame(&[f32::from(value)]));
    }
    let mut seen = Vec::new();
    assert_eq!(receiver.drain_frames(2, |frame| seen.push(frame[0])), 2);
    assert_eq!(receiver.drain_frames(2, |frame| seen.push(frame[0])), 2);
    assert_eq!(receiver.drain_frames(2, |frame| seen.push(frame[0])), 1);
    assert_eq!(seen, vec![0.0, 1.0, 2.0, 3.0, 4.0], "顺序保持且不重复");
    assert_eq!(receiver.drain_frames(0, |_| unreachable!()), 0, "0 帧请求");
}

/// 判据 5：`RecordDrain::pump` 落盘字节数 = 帧数 × 声道 × 4（小端 f32），
/// 空 pump 返回 0、多 pump 累计正确，`into_inner` 交回写入器。
#[test]
fn pump_writes_exact_bytes_and_accumulates_frames() {
    let (mut sender, receiver) = record_channel(8, 2);
    let mut drain = RecordDrain::new(receiver, std::io::Cursor::new(Vec::new()));
    assert_eq!(drain.frames_written(), 0, "初始为 0");
    assert_eq!(
        drain.pump(8).expect("空 pump 不是错误"),
        0,
        "空 pump 返回 0"
    );
    assert_eq!(drain.frames_written(), 0);

    assert!(sender.push_frame(&[1.0, -1.0]));
    assert!(sender.push_frame(&[0.5, -0.5]));
    assert_eq!(drain.pump(2).expect("pump 成功"), 2);
    assert_eq!(drain.frames_written(), 2);
    assert_eq!(
        drain.pump(2).expect("再 pump 空环"),
        0,
        "抽干后再 pump 为 0"
    );
    assert_eq!(drain.frames_written(), 2, "空 pump 不累加");

    let sink = drain.into_inner().into_inner();
    assert_eq!(sink.len(), 2 * 2 * 4, "2 帧 × 2 声道 × 4 字节");
    let first = f32::from_le_bytes([sink[0], sink[1], sink[2], sink[3]]);
    let second = f32::from_le_bytes([sink[4], sink[5], sink[6], sink[7]]);
    assert_eq!((first, second), (1.0, -1.0), "小端交错写盘且顺序正确");
}

/// 判据 6：`push_input_block` 按整帧切块推送，返回被接受的帧数（多声道）。
#[test]
fn push_input_block_counts_accepted_frames_per_channel_width() {
    let (mut sender, receiver) = record_channel(2, 2);
    // 3 帧 × 2 声道 = 6 样本；容量 2 帧 ⇒ 接受 2 帧，第 3 帧丢弃。
    let block = [0.0, 1.0, 2.0, 3.0, 4.0, 5.0];
    assert_eq!(
        push_input_block(&mut sender, &block, 2),
        2,
        "只接受放得下的整帧"
    );
    assert_eq!(sender.dropped_frames(), 1, "放不下的那帧必须计入丢帧");
    assert_eq!(
        push_input_block(&mut sender, &block, 0),
        0,
        "0 声道是空操作"
    );

    let (mut mono, mut mono_rx) = record_channel(4, 1);
    assert_eq!(
        push_input_block(&mut mono, &[0.0, 1.0, 2.0], 1),
        3,
        "单声道 3 帧"
    );
    let mut values = Vec::new();
    assert_eq!(mono_rx.drain_frames(4, |frame| values.push(frame[0])), 3);
    assert_eq!(values, vec![0.0, 1.0, 2.0]);
    drop(receiver);
}

/// 判据 7：容量预探成功路径（失败路径只可能由真实 OOM 触发，不在判据里伪造）。
#[test]
fn preflight_accepts_a_normal_capacity() {
    record_channel_preflight(48_000, 2).expect("48 kHz 立体声一秒钟的容量必须可预探");
}

/// 判据 8：容量按**帧**算 —— 声道数翻倍时同一帧容量占用的样本槽翻倍。
#[test]
fn capacity_is_counted_in_frames_not_samples() {
    let (mut stereo, _stereo_rx) = record_channel(2, 2);
    assert_eq!(stereo.spare_frames(), 2, "容量 2 帧");
    assert_eq!(stereo.channels(), 2);
    assert!(stereo.push_frame(&[0.0, 0.0]));
    assert_eq!(
        stereo.spare_frames(),
        1,
        "推 1 帧后还剩 1 帧（不是剩 2 个样本被当帧）"
    );

    let (mono, _mono_rx) = record_channel(2, 1);
    assert_eq!(mono.spare_frames(), 2, "单声道同样按帧计数");
}
