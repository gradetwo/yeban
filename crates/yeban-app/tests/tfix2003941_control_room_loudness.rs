//! T-FIX-2003941（ISS-MX4EWQ4E-B22BEB）：控制室响度表三项（积分 / 短期 / 真峰值）
//! 全部接真实数据，彻底移除 `.slint` 里的 `-9.4 LUFS` / `-8.8 LUFS` / `-0.3 dBTP` 硬编码常量，
//! 并将短期窗口从 400ms momentary 改为 3s `short_term_lufs`。

use yeban_app::bridge::{ViewState, demo_project};
use yeban_app::meters::{METER_STALE_AFTER_TICKS, MeterRuntime, silent_snapshot};
use yeban_engine::meter::{MeterBank, MeterFrame, meter_channel};
use yeban_model::EntityId;

const APP_SLINT: &str = include_str!("../ui/app.slint");
const CONTROL_ROOM_SLINT: &str = include_str!("../ui/control_room.slint");
const HOST_RS: &str = include_str!("../src/host.rs");

#[test]
fn slint_defaults_have_no_hardcoded_lufs_constants_and_host_writes_all_three() {
    for forbidden in ["-9.4 LUFS", "-8.8 LUFS", "-0.3 dBTP"] {
        assert!(
            !APP_SLINT.contains(forbidden),
            "ui/app.slint 不得保留硬编码常量 `{forbidden}`"
        );
        assert!(
            !CONTROL_ROOM_SLINT.contains(forbidden),
            "ui/control_room.slint 不得保留硬编码常量 `{forbidden}`"
        );
    }
    assert!(
        APP_SLINT.contains("in-out property <string> lufs-integrated: \"--\";"),
        "app.slint lufs-integrated 缺省必须为 \"--\""
    );
    assert!(
        APP_SLINT.contains("in-out property <string> lufs-peak: \"--\";"),
        "app.slint lufs-peak 缺省必须为 \"--\""
    );
    assert!(
        HOST_RS.contains("ui.set_lufs_integrated("),
        "host.rs 必须有真实 set_lufs_integrated 写入点"
    );
    assert!(
        HOST_RS.contains("ui.set_lufs_short("),
        "host.rs 必须有真实 set_lufs_short 写入点"
    );
    assert!(
        HOST_RS.contains("ui.set_lufs_peak("),
        "host.rs 必须有真实 set_lufs_peak 写入点"
    );
    assert!(
        !HOST_RS
            .contains("let lufs = ui.get_master_meter_lufs();\n    if ui.get_lufs_short() != lufs"),
        "sync_aether_display 不得再用 400ms master_meter_lufs 覆盖 lufs_short"
    );
}

#[test]
fn silent_snapshot_displays_dash_for_all_three_control_room_readouts() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("投影视图");
    let shot = silent_snapshot(&view);
    assert_eq!(shot.master_integrated_lufs_label(), "--");
    assert_eq!(shot.master_short_term_lufs_label(), "--");
    assert_eq!(shot.master_true_peak_label(), "--");
}

#[test]
fn short_term_reads_3s_short_term_lufs_not_400ms_momentary() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("投影视图");
    let master_id = project.master_bus_track_id;

    let (mut pub_ch, collector) = meter_channel(16);
    let mut runtime = MeterRuntime::with_collector(collector);

    // 窗口未满 3s：momentary 已有值（-10.0），short_term 仍为 -∞ ⇒ 控制室短期必须显示 "--"
    let mut early = MeterFrame::new(master_id, 1, 0.5, 0.35);
    early.momentary_lufs = -10.0;
    early.short_term_lufs = f32::NEG_INFINITY;
    early.true_peak = 0.5;
    pub_ch.publish(&[early]);
    runtime.poll(view.tracks.len() + 1);
    let shot_early = runtime.snapshot(&view);
    assert_eq!(shot_early.master_lufs_label(), "-10.0");
    assert_eq!(
        shot_early.master_short_term_lufs_label(),
        "--",
        "3s 窗口未满时短期读数必须是 \"--\"，不能拿 400ms momentary 顶替"
    );

    // 3s 窗口满后：momentary=-10.0 与 short_term=-16.5 不同 ⇒ 短期必须反映 -16.5 LUFS
    let mut full = MeterFrame::new(master_id, 2, 0.5, 0.35);
    full.momentary_lufs = -10.0;
    full.short_term_lufs = -16.5;
    full.true_peak = 0.5;
    pub_ch.publish(&[full]);
    runtime.poll(view.tracks.len() + 1);
    let shot_full = runtime.snapshot(&view);
    assert_eq!(shot_full.master_short_term_lufs_label(), "-16.5 LUFS");
}

#[test]
fn integrated_lufs_uses_bs1770_gating_and_true_peak_holds_until_reset() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("投影视图");
    let master_id = project.master_bus_track_id;

    let (mut pub_ch, collector) = meter_channel(32);
    let mut runtime = MeterRuntime::with_collector(collector);

    // 喂入 -14.0 LUFS 的有声帧，真峰值 0.89125 ≈ -1.0 dBTP
    let mut loud = MeterFrame::new(master_id, 1, 0.85, 0.25);
    loud.momentary_lufs = -14.0;
    loud.short_term_lufs = -14.0;
    loud.true_peak = 0.891_25;
    pub_ch.publish(&[loud]);
    runtime.poll(view.tracks.len() + 1);
    let shot1 = runtime.snapshot(&view);
    assert_eq!(shot1.master_integrated_lufs_label(), "-14.0 LUFS");
    assert_eq!(shot1.master_true_peak_label(), "-1.0 dBTP");

    // 再喂入多帧低于 -70 LUFS 绝对门限的静音/极小帧，真峰值更小
    // 门限积分不得被静音拉低，真峰值保持仍锁在 -1.0 dBTP
    for q in 2..=6 {
        let mut quiet = MeterFrame::new(master_id, q, 0.01, 0.005);
        quiet.momentary_lufs = -80.0;
        quiet.short_term_lufs = -22.0;
        quiet.true_peak = 0.01;
        pub_ch.publish(&[quiet]);
        runtime.poll(view.tracks.len() + 1);
        let shot = runtime.snapshot(&view);
        assert_eq!(
            shot.master_integrated_lufs_label(),
            "-14.0 LUFS",
            "低于 -70 LUFS 绝对门限的块不得拉低积分响度"
        );
        assert_eq!(
            shot.master_true_peak_label(),
            "-1.0 dBTP",
            "真峰值保持应保留历史最大真峰值直到清零"
        );
    }

    // 清零后积分与真峰值保持均回到 "--"
    runtime.clear_over_latches();
    let shot_after_clear = runtime.snapshot(&view);
    assert_eq!(shot_after_clear.master_integrated_lufs_label(), "--");
    assert_eq!(shot_after_clear.master_true_peak_label(), "--");
}

#[test]
fn engine_master_meter_detects_intersample_true_peak_above_sample_peak() {
    let mut bank: MeterBank<4> = MeterBank::new();
    bank.set_sample_rate(48_000.0);
    let node = EntityId::new();

    // fs/4 45° 相移正弦：[+0.7071, +0.7071, -0.7071, -0.7071, ...]
    // 采样点峰值仅 0.7071 (-3.01 dBFS)，样本间真实波峰接近 1.0 (0 dBTP)
    let v = std::f32::consts::FRAC_1_SQRT_2;
    let wave = [v, v, -v, -v, v, v, -v, -v, v, v, -v, -v];
    let frame = bank.measure_master_bus_stereo(node, 1, &wave, &wave);
    assert!(frame.is_sane(), "帧必须有效: {frame:?}");
    assert!(
        frame.true_peak > frame.peak + 0.1,
        "4x Catmull-Rom 真峰值 ({}) 必须高于采样点峰值 ({})",
        frame.true_peak,
        frame.peak
    );
    assert!(
        frame.true_peak_dbtp() > frame.peak_dbfs() + 1.0,
        "真峰值 dBTP ({:.2}) 应明显高于采样峰值 dBFS ({:.2})",
        frame.true_peak_dbtp(),
        frame.peak_dbfs()
    );
}

/// T-FIX-568 / T-FIX-2003941（返工）：引擎断流后，控制室的积分响度与真峰值
/// 必须和瞬时响度一样回到「未测出」（`"--"`），不能把最后一帧的数值继续冒充
/// 当前读数。原 T-FIX-568 的假初值问题已由 T-FIX-2003941 用真实测量 + `"--"`
/// 哨兵解决；这里补上该替代实现之前没钉住的 stale 分支。
#[test]
fn t_fix_568_stale_master_marks_integrated_and_true_peak_unmeasured() {
    let project = demo_project();
    let view = ViewState::from_project(&project).expect("投影视图");
    let master_id = project.master_bus_track_id;

    let (mut pub_ch, collector) = meter_channel(16);
    let mut runtime = MeterRuntime::with_collector(collector);

    let mut loud = MeterFrame::new(master_id, 1, 0.85, 0.25);
    loud.momentary_lufs = -14.0;
    loud.short_term_lufs = -14.0;
    loud.true_peak = 0.891_25; // ≈ -1.0 dBTP
    pub_ch.publish(&[loud]);
    runtime.poll(view.tracks.len() + 1);
    let fresh = runtime.snapshot(&view);
    assert!(!fresh.stale, "有新量子时不得 stale");
    assert_eq!(fresh.master_integrated_lufs_label(), "-14.0 LUFS");
    assert_eq!(fresh.master_true_peak_label(), "-1.0 dBTP");

    // 不再发布任何帧，推进超过 stale 阈值：数值仍在最后一帧，但文本必须回 "--"。
    for _ in 0..=METER_STALE_AFTER_TICKS {
        runtime.poll(view.tracks.len() + 1);
    }
    let stale = runtime.snapshot(&view);
    assert!(
        stale.stale,
        "断流超过 {METER_STALE_AFTER_TICKS} 跳必须 stale"
    );
    assert_eq!(stale.master_lufs_label(), "--");
    assert_eq!(
        stale.master_integrated_lufs_label(),
        "--",
        "stale 时积分响度不得继续显示最后一帧的 -14.0 LUFS"
    );
    assert_eq!(
        stale.master_true_peak_label(),
        "--",
        "stale 时真峰值不得继续显示最后一帧的 -1.0 dBTP"
    );
}
