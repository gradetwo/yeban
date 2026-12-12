//! SFZ keyswitch 运行时切换判据（T-FIX-2016973，裁决 4236）。
//!
//! 夹具：keyswitch 音域 24..=25，可演奏键 60/62/64。
//! - 区域 0：`sw_last=24 sw_default=24`（开机缺省奏法，幅度 0.25）
//! - 区域 1：`sw_last=25` 无缺省（旧静态口径下掩码全零、永不发声，幅度 0.5）
//! - 区域 2：`sw_down=26`（按住 26 才发声，幅度 0.75）
//! - 区域 3：`sw_up=26`（未按住 26 时发声，幅度 0.375）

use std::sync::Arc;

use yeban_engine::sfz_instrument::{InMemorySample, PreparedSfz, SfzInstrument, SfzVoicePool};
use yeban_sfz::ParseLimits;

const SFZ: &str = "\
<global> sw_lokey=24 sw_hikey=25 amp_veltrack=0 ampeg_attack=0 ampeg_release=0.01
<region> sample=a.wav key=60 sw_last=24 sw_default=24
<region> sample=b.wav key=60 sw_last=25
<region> sample=c.wav key=62 sw_down=26
<region> sample=d.wav key=64 sw_up=26
";

fn constant_sample(amplitude: f32) -> InMemorySample {
    InMemorySample {
        pcm: Arc::new(vec![amplitude; 48_000]),
        channels: 1,
        sample_hz: 48_000.0,
        loop_points: None,
        dfd: None,
    }
}

fn prepared() -> PreparedSfz {
    let instrument =
        SfzInstrument::load(SFZ.to_owned(), &ParseLimits::default()).expect("SFZ 解析应成功");
    let samples = vec![
        ("a.wav".to_owned(), constant_sample(0.25)),
        ("b.wav".to_owned(), constant_sample(0.5)),
        ("c.wav".to_owned(), constant_sample(0.75)),
        ("d.wav".to_owned(), constant_sample(0.375)),
    ];
    PreparedSfz::prepare_with_samples(&instrument, &samples, 48_000.0)
        .expect("PreparedSfz 构建应成功")
}

/// 触发一个音符并渲染一小块，返回 (新建声部数, 渲染峰值)。
fn strike(pool: &mut SfzVoicePool, plan: &PreparedSfz, note: u8, frame: u64) -> (usize, f32) {
    let created = pool.trigger_note(plan, note, 127, u64::MAX, 1.0, None);
    let mut out = [0.0f32; 256];
    pool.render_into(plan, frame, &mut out);
    let peak = out.iter().fold(0.0f32, |acc, s| acc.max(s.abs()));
    (created, peak)
}

#[test]
fn keyswitch_last_switches_articulation_at_runtime() {
    let plan = prepared();
    let mut pool = SfzVoicePool::new(48_000.0);

    // 开机缺省：last = sw_default = 24 ⇒ 区域 0 发声（幅度 0.25）。
    let (created, peak) = strike(&mut pool, &plan, 60, 0);
    assert_eq!(created, 1, "开机缺省奏法应发声");
    assert!(
        (peak - 0.25).abs() < 0.01,
        "开机应是缺省奏法 0.25，实测峰值 {peak}"
    );
    pool.silence();

    // 按下 keyswitch 25（本身不触发区域）后，同一键应切到区域 1（0.5）。
    let (created, _) = strike(&mut pool, &plan, 25, 1_000);
    assert_eq!(created, 0, "keyswitch 键本身不应触发演奏区域");
    let (created, peak) = strike(&mut pool, &plan, 60, 2_000);
    assert_eq!(created, 1, "按下 keyswitch 后非缺省奏法应发声");
    assert!(
        (peak - 0.5).abs() < 0.01,
        "切换后应是区域 1 的 0.5，实测峰值 {peak}"
    );
    pool.silence();

    // silence() 回到开机态：last 清除 ⇒ 再次落到 sw_default。
    let (created, peak) = strike(&mut pool, &plan, 60, 3_000);
    assert_eq!(created, 1);
    assert!(
        (peak - 0.25).abs() < 0.01,
        "silence 后应回缺省奏法 0.25，实测峰值 {peak}"
    );
}

#[test]
fn keyswitch_down_up_follow_held_state() {
    let plan = prepared();
    let mut pool = SfzVoicePool::new(48_000.0);

    // 未按住 26：sw_down 区域静默，sw_up 区域发声。
    let (created, peak) = strike(&mut pool, &plan, 62, 0);
    assert_eq!(created, 0, "未按住 sw_down 键时区域应静默，峰值 {peak}");
    let (created, peak) = strike(&mut pool, &plan, 64, 1_000);
    assert_eq!(created, 1, "未按住时 sw_up 区域应发声");
    assert!(
        (peak - 0.375).abs() < 0.01,
        "sw_up 幅度应为 0.375，实测 {peak}"
    );
    pool.silence();

    // 按住 26：sw_down 发声，sw_up 静默。
    let (created, _) = strike(&mut pool, &plan, 26, 2_000);
    assert_eq!(created, 0, "sw_down 键本身不应触发演奏区域");
    let (created, peak) = strike(&mut pool, &plan, 62, 3_000);
    assert_eq!(created, 1, "按住 sw_down 键时区域应发声");
    assert!(
        (peak - 0.75).abs() < 0.01,
        "sw_down 幅度应为 0.75，实测 {peak}"
    );
    pool.silence();
    // silence 清掉按住态后重新按住，再验 sw_up 静默。
    let _ = strike(&mut pool, &plan, 26, 4_000);
    let (created, _) = strike(&mut pool, &plan, 64, 5_000);
    assert_eq!(created, 0, "按住时 sw_up 区域应静默");

    // 松开 26：sw_down 恢复静默。
    pool.release_note(&plan, 26, 6_000);
    let (created, _) = strike(&mut pool, &plan, 62, 7_000);
    assert_eq!(created, 0, "松开 sw_down 键后区域应恢复静默");
}
