//! T-FIX-2006631：UI 输入延迟与进展/取消四时刻测量的定向集成判据。

use yeban_app::ui_latency::{
    BUDGET_CANCEL_CLEANUP_US, BUDGET_CANCEL_CONFIRM_US, BUDGET_CANCEL_WORKER_STOP_US,
    BUDGET_FIRST_FEEDBACK_US, BUDGET_INPUT_P95_US, BUDGET_INPUT_P99_US, BUDGET_PHASE_CHANGE_US,
    BUDGET_PROGRESS_MAX_GAP_US, CancelTracker, LATENCY_LOG_SCHEMA, LatencyDefectKind,
    LatencyRecordKind, ProgressTracker, UiLatencyCollector,
};

#[test]
fn known_progress_timestamps_compute_first_feedback_and_max_gap_accurately() {
    let mut collector = UiLatencyCollector::new();
    let mut tracker = ProgressTracker::start("export-wav", 500_000);
    tracker.record_refresh(512_000, "init", &mut collector); // first feedback = 12ms <= 50ms
    tracker.record_refresh(592_000, "frame-1", &mut collector); // gap = 80ms <= 100ms
    tracker.record_refresh(642_000, "frame-2", &mut collector); // gap = 50ms <= 100ms
    tracker.record_refresh(762_000, "frame-3", &mut collector); // gap = 120ms > 100ms (defect)
    tracker.record_phase_change("render", "write", 765_000, 800_000, &mut collector); // 35ms <= 50ms

    let summary = tracker.finish(&mut collector);
    assert_eq!(summary.first_feedback_us, Some(12_000));
    assert_eq!(summary.max_refresh_gap_us, 120_000);
    assert_eq!(summary.refresh_count, 4);
    assert_eq!(summary.phase_changes.len(), 1);
    assert_eq!(summary.phase_changes[0].display_latency_us, 35_000);
    assert_eq!(
        summary.defects,
        vec![LatencyDefectKind::ProgressRefreshGapExceeded]
    );

    let defects = collector.defect_records();
    assert_eq!(defects.len(), 1);
    assert_eq!(defects[0].schema, LATENCY_LOG_SCHEMA);
    assert_eq!(defects[0].budget_us, Some(BUDGET_PROGRESS_MAX_GAP_US));
    assert_eq!(defects[0].duration_us, 120_000);
}

#[test]
fn known_cancel_four_timestamps_compute_exact_deltas() {
    let mut collector = UiLatencyCollector::new();
    let mut tracker = CancelTracker::on_click("export-stems", 2_000_000);
    tracker.record_confirm(2_018_000); // +18ms
    tracker.record_worker_stopped(2_140_000); // +140ms from click, +122ms from confirm
    tracker.record_cleanup_finished(2_640_000); // +640ms from click, +500ms from worker stop

    let summary = tracker.finish(&mut collector);
    assert_eq!(summary.click_to_confirm_us, Some(18_000));
    assert_eq!(summary.click_to_worker_stop_us, Some(140_000));
    assert_eq!(summary.confirm_to_worker_stop_us, Some(122_000));
    assert_eq!(summary.click_to_cleanup_us, Some(640_000));
    assert_eq!(summary.worker_stop_to_cleanup_us, Some(500_000));
    assert!(summary.defects.is_empty());

    let records = collector.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, LatencyRecordKind::CancelFourPoint);
    assert!(!records[0].over_budget);
}

#[test]
fn over_budget_samples_are_flagged_as_defects_and_never_dropped() {
    let mut collector = UiLatencyCollector::new();

    // 1. Input-to-response: 1 normal (15ms), 1 > p95 (70ms), 1 > p99 (130ms).
    collector.record_input_response("clip-split", 0, 15_000);
    collector.record_input_response("clip-split", 100_000, 170_000);
    collector.record_input_response("clip-split", 300_000, 430_000);

    let stats = collector
        .summarize_inputs()
        .remove("clip-split")
        .expect("clip-split aggregated");
    assert_eq!(stats.count, 3, "超预算样本不得被静默丢弃");
    assert_eq!(stats.max_us, 130_000);
    assert_eq!(stats.over_budget_samples, 2);
    assert!(stats.p95_over_budget);
    assert!(stats.p99_over_budget);

    // 2. Progress first feedback > 50ms & phase change > 50ms.
    let mut prog = ProgressTracker::start("export-midi", 1_000_000);
    prog.record_refresh(1_065_000, "start", &mut collector); // 65ms > 50ms
    prog.record_phase_change("encode", "write", 1_070_000, 1_140_000, &mut collector); // 70ms > 50ms
    let prog_sum = prog.finish(&mut collector);
    assert_eq!(
        prog_sum.defects,
        vec![
            LatencyDefectKind::FirstFeedbackExceeded,
            LatencyDefectKind::PhaseChangeDisplayExceeded,
        ]
    );

    // 3. Cancel exceeding confirm (50ms), worker stop (200ms), and cleanup (1000ms).
    let mut cancel = CancelTracker::on_click("export-wav", 5_000_000);
    cancel.record_confirm(5_060_000);
    cancel.record_worker_stopped(5_250_000);
    cancel.record_cleanup_finished(6_300_000);
    let cancel_sum = cancel.finish(&mut collector);
    assert_eq!(
        cancel_sum.defects,
        vec![
            LatencyDefectKind::CancelConfirmExceeded,
            LatencyDefectKind::CancelWorkerStopExceeded,
            LatencyDefectKind::CancelCleanupExceeded,
        ]
    );

    // Total defects = 2 (input) + 2 (progress) + 3 (cancel) = 7.
    let defects = collector.defect_records();
    assert_eq!(defects.len(), 7);
    assert_eq!(BUDGET_INPUT_P95_US, 50_000);
    assert_eq!(BUDGET_INPUT_P99_US, 100_000);
    assert_eq!(BUDGET_FIRST_FEEDBACK_US, 50_000);
    assert_eq!(BUDGET_PHASE_CHANGE_US, 50_000);
    assert_eq!(BUDGET_CANCEL_CONFIRM_US, 50_000);
    assert_eq!(BUDGET_CANCEL_WORKER_STOP_US, 200_000);
    assert_eq!(BUDGET_CANCEL_CLEANUP_US, 1_000_000);

    let jsonl = collector.export_jsonl();
    assert!(jsonl.contains("\"schema\":\"yeban.ui.latency.v1\""));
    assert!(jsonl.contains("\"defect\":\"input_response_over_p99_budget\""));
    assert!(jsonl.contains("\"defect\":\"cancel_cleanup_exceeded\""));
}
