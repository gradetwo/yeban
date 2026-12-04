//! `T-FIX-2005369`：导入 beat 文件生成可撤销速度图提案的验收判据。

use std::cell::RefCell;

use yeban_model::beat_import::{BeatFileFormat, BeatImportError, BeatImportProposal};
use yeban_model::ids::PPQ;
use yeban_model::project::YebanProjectV1;

const VARIABLE_CSV: &[u8] = b"0.0\n0.5\n1.0\n1.4\n1.8\n";
const VARIABLE_TIMES: [f64; 5] = [0.0, 0.5, 1.0, 1.4, 1.8];

fn one_tick_micros(bpm: f64) -> f64 {
    1_000_000.0 * 60.0 / (bpm * PPQ as f64)
}

#[test]
fn fixed_csv_variable_tempo_points_match_within_one_tick() {
    let project = YebanProjectV1::default();
    let proposal = BeatImportProposal::plan_csv(&project, VARIABLE_CSV, "beats.csv")
        .expect("固定 CSV 必须可规划");
    assert_eq!(proposal.format, BeatFileFormat::Csv);
    assert_eq!(proposal.beat_count, 5);
    assert_eq!(proposal.uniform_bpm, None);
    assert_eq!(proposal.op_count(), 4); // 1 × SetTempo + 3 × SetTempoPoint

    let mut doc = project.clone();
    proposal.apply(&mut doc).expect("提案必须可应用");

    // 逐点相等：tick 按拍位 i*PPQ，速度等于该段 60/Δt。
    assert_eq!(doc.bpm, 120.0);
    let expected = [(PPQ, 120.0), (2 * PPQ, 150.0), (3 * PPQ, 150.0)];
    assert_eq!(doc.tempo_map.len(), expected.len());
    for (tick, bpm) in expected {
        assert_eq!(doc.tempo_map.get(&tick), Some(&bpm), "tick {tick}");
    }

    // 用 TempoMap 投影回时间：每个 beat 落在输入时间戳的 1 tick 以内。
    let tempo = doc.tempo();
    let tolerance = one_tick_micros(120.0);
    let mut max_error_us = 0.0f64;
    for (index, &seconds) in VARIABLE_TIMES.iter().enumerate() {
        let tick = u64::try_from(index).unwrap() * PPQ;
        let micros = tempo
            .micros_at_tick(tick, PPQ)
            .expect("合法速度图必须可换算");
        let error = (micros as f64 - seconds * 1_000_000.0).abs();
        max_error_us = max_error_us.max(error);
        assert!(
            error <= tolerance,
            "第 {index} 拍误差 {error}µs 超过 1 tick"
        );
    }
    assert!(max_error_us <= tolerance, "最大误差 {max_error_us}µs");
}

#[test]
fn uniform_speed_writes_only_bpm_not_tempo_map() {
    let project = YebanProjectV1::default();
    let proposal = BeatImportProposal::plan_csv(&project, b"0\n0.4\n0.8\n1.2\n", "uniform.csv")
        .expect("等间隔 CSV 必须可规划");
    assert_eq!(proposal.uniform_bpm, Some(150.0));
    assert!(proposal.tempo_points.is_empty());
    assert_eq!(proposal.op_count(), 1);

    let mut doc = project.clone();
    proposal.apply(&mut doc).expect("提案必须可应用");
    assert_eq!(doc.bpm, 150.0);
    assert!(doc.tempo_map.is_empty(), "单一速度不得写 tempo_map");
}

#[test]
fn csv_header_selects_time_column() {
    let project = YebanProjectV1::default();
    let proposal = BeatImportProposal::plan_csv(
        &project,
        b"beat,time_seconds,confidence\n1,0.0,0.99\n2,0.6,0.98\n3,1.0,0.97\n",
        "header.csv",
    )
    .expect("带表头的 CSV 必须可规划");
    let mut doc = project.clone();
    proposal.apply(&mut doc).unwrap();
    assert_eq!(doc.bpm, 100.0);
    assert_eq!(doc.tempo_map.get(&PPQ), Some(&150.0));
    assert_eq!(doc.tempo_map.len(), 1);
}

#[test]
fn beats_json_matches_fixed_csv() {
    let project = YebanProjectV1::default();
    let bytes = br#"{"beats":[[0.0,1,0.99],[0.5,2,0.98],[1.0,3,0.97],[1.4,4,0.9],[1.8,5,0.9]],"downbeats":[[0.0,1,0.99]]}"#;
    let proposal = BeatImportProposal::plan_beats_json(&project, bytes, "beats.json")
        .expect("Beat This! 形态的 JSON 必须可规划");
    let from_csv = BeatImportProposal::plan_csv(&project, VARIABLE_CSV, "beats.csv").unwrap();
    assert_eq!(proposal.format, BeatFileFormat::BeatsJson);
    assert_eq!(proposal.tempo_points, from_csv.tempo_points);
    assert_eq!(proposal.ops, from_csv.ops);

    let simple =
        BeatImportProposal::plan_beats_json(&project, br#"{"beats":[0.0,0.5,1.0]}"#, "simple.json")
            .expect("数字数组形态也必须可规划");
    assert_eq!(simple.uniform_bpm, Some(120.0));
    assert!(simple.tempo_points.is_empty());
}

#[test]
fn bad_inputs_fail_loudly_and_leave_project_unchanged() {
    let project = YebanProjectV1::default();
    let cases: Vec<(&[u8], &str)> = vec![
        (b"", "empty.csv"),
        (b"  \n\n# just a comment\n", "blank.csv"),
        (b"0\n1.0\n0.9\n", "decreasing.csv"),
        (b"0\n0.5\n0.5\n", "equal.csv"),
        (b"0\nabc\n1.0\n", "malformed.csv"),
        (b"0,1\n0.5,2\n", "no_header.csv"),
        (b"0\n0.001\n", "out_of_range.csv"),
        (b"-1\n0\n0.5\n", "negative.csv"),
        (b"0\n", "single.csv"),
    ];
    for (bytes, name) in cases {
        let before = project.clone();
        let result = BeatImportProposal::plan_csv(&project, bytes, name);
        assert!(result.is_err(), "{name} 必须响亮报错");
        assert_eq!(project, before, "{name} 规划失败后工程不得变化");
    }
    // 错误必须带可定位的信息。
    let err = BeatImportProposal::plan_csv(&project, b"0\n1.0\n0.9\n", "decreasing.csv")
        .expect_err("必须失败");
    assert!(matches!(
        err,
        BeatImportError::NonMonotonic { index: 2, .. }
    ));
    assert!(err.to_string().contains("非单调"), "{err}");

    let err = BeatImportProposal::plan_csv(&project, b"0\nabc\n1.0\n", "malformed.csv")
        .expect_err("必须失败");
    assert!(err.to_string().contains('2'), "错误应带行号: {err}");

    let err =
        BeatImportProposal::plan_beats_json(&project, b"{}", "missing.json").expect_err("必须失败");
    assert!(err.to_string().contains("beats"), "{err}");

    let err = BeatImportProposal::plan_file(&project, std::path::Path::new("/no/such/beats.csv"))
        .expect_err("必须失败");
    assert!(matches!(err, BeatImportError::Io { .. }), "{err}");
}

#[test]
fn one_commit_and_one_undo_rolls_back_whole_import() {
    let project = YebanProjectV1::default();
    let proposal = BeatImportProposal::plan_csv(&project, VARIABLE_CSV, "beats.csv").unwrap();
    let calls = RefCell::new(0usize);
    let mut doc = project.clone();
    let mut seen_message = String::new();

    proposal
        .confirm(1_700_000_000_000, |now_ms, message, ops| {
            *calls.borrow_mut() += 1;
            assert_eq!(now_ms, 1_700_000_000_000);
            seen_message.push_str(message);
            assert_eq!(ops.len(), proposal.op_count());
            for op in &ops {
                op.apply(&mut doc).expect("提交的整批操作必须可应用");
            }
            Ok(())
        })
        .expect("确认必须成功");

    assert_eq!(*calls.borrow(), 1, "导入必须恰好一次 commit_ops");
    assert!(!seen_message.is_empty());
    assert_ne!(doc.tempo_map, project.tempo_map);

    // 一次撤销：按逆序施加整批操作的逆操作。
    for op in proposal.ops.iter().rev() {
        op.apply_inverse(&mut doc).expect("整批操作必须可整体撤销");
    }
    assert_eq!(doc, project, "一次撤销应整体回滚");
}
