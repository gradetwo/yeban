//! 回归判据：实时走带跨速度图分段按逐段变速推进，而非恒用基准速度。

mod support;

use yeban_engine::ring::TransportCommand;

#[test]
fn realtime_transport_follows_tempo_map_segments() {
    let mut project = support::empty_project();
    project.bpm = 100.0;
    project.tempo_map.insert(3_840, 140.0);
    project.tempo_map.insert(7_680, 90.0);
    let mut rig = support::TransportRig::new(&project, 1);
    // 先让第一量子武装快照
    rig.quantum();
    assert_eq!(rig.send(&[TransportCommand::Play]), 1, "Play 命令必须进环");
    rig.quantum();
    // 100 BPM 下 3840 tick = 115200 帧 = 900 量子；再留 10 量子跨过速度点
    rig.quanta(890);
    let before = rig.runtime.stats().position_ticks;
    assert!(
        (3_700..3_840).contains(&before),
        "100 BPM 段在 890 个量子后应在 ~3797 tick，实际 {before}"
    );
    rig.quanta(200);
    let mid = rig.runtime.stats().position_ticks;
    // 跨过 3840 后按 140 BPM（每量子 128*140*960/(60*48000)=5.973 tick）
    assert!(mid > 3_840, "应已跨过第一个速度点，实际 {mid}");
    let over = (mid - 3_840) as f64;
    assert!(
        over > 900.0 && over < 1_300.0,
        "140 BPM 段推进应明显快于 100 BPM（200 量子≈1195 tick），实际推进 {over}"
    );
}
