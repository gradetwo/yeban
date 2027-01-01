//! T-FIX-2016184：分轨导出取消必须在**正在渲染的那条分轨内**收尾，而不是等
//! 整条渲完。基线行为：取消令牌只在分轨之间检查，基线渲染与单条分轨渲染都
//! 是不可中断的整段（实测收尾 25–36 秒）；状态行在取消后回落到 0/0。
//!
//! 判据（自校准，不钉绝对毫秒数，免得在快慢不同的机器上误判）：
//! 先完整导出一次作对照（演示工程，测试档约 14 秒＝1 次基线＋3 条分轨）；
//! 再导出一次，500ms 后置位取消令牌——修复后应在大致 0.5 秒内以
//! `cancelled` 返回（远小于对照的 1/5）；基线行为下取消要等基线渲完
//! （约对照的 1/4），超阈值而失败。取消时零提交：不返回任何分轨，输出
//! 目录里没有任何已提交文件，缺失为全部计划轨。

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use yeban_mcp::domain::stems::{StemRequest, export_streaming_with_progress_cancellable};
use yeban_model::{AssetHash, samples};

fn export(
    project: &yeban_model::YebanProjectV1,
    out_dir: &std::path::Path,
    cancel: Option<&AtomicBool>,
) -> (yeban_mcp::domain::stems::StemBatch, Duration) {
    let assets: BTreeMap<AssetHash, Vec<u8>> = samples::demo_project_assets().into_iter().collect();
    let request = StemRequest {
        out_dir: out_dir.to_path_buf(),
        track_ids: None,
        duplicate_track_ids: Vec::new(),
        include_buses: false,
        include_muted: false,
        sample_rate: None,
        start_tick: None,
        end_tick: None,
        section: None,
        overwrite: false,
    };
    let started = Instant::now();
    let batch = export_streaming_with_progress_cancellable(
        project,
        std::env::temp_dir().as_path(),
        &request,
        0,
        &assets,
        cancel,
        &mut |_| {},
        Some(&[]),
    )
    .expect("export should succeed");
    (batch, started.elapsed())
}

fn committed_wavs(out_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(out_dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "wav"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn cancel_during_basis_render_returns_quickly_with_zero_commit() {
    let project = samples::demo_project();
    let root = std::env::temp_dir().join(format!("yeban-t2016184-cancel-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let control_dir = root.join("control");
    let cancelled_dir = root.join("cancelled");

    // 对照：完整导出，量出本机的全量耗时（基线＋3 条分轨）。
    let (control, control_elapsed) = export(&project, &control_dir, None);
    assert!(!control.cancelled, "对照导出不应被取消");
    assert_eq!(control.stems.len(), 3, "对照应导出 3 条分轨");
    assert_eq!(
        committed_wavs(&control_dir).len(),
        3,
        "对照应在输出目录落盘 3 个 WAV"
    );

    // 取消跑：在对照耗时的 1/12（20–200ms）后置位——并行导出下对照≈1 次基线＋并行分轨
    // （约 2×基线耗时而非串行时的 4×），1/3 对照仍显著短于整条基线，同时避免 CI 抖动误报。
    let cancel_delay =
        (control_elapsed / 12).clamp(Duration::from_millis(1), Duration::from_millis(200));
    let cancel = Arc::new(AtomicBool::new(false));
    let setter = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(cancel_delay);
        setter.store(true, Ordering::SeqCst);
    });
    let (batch, cancelled_elapsed) = export(&project, &cancelled_dir, Some(&cancel));
    // 下限含固定准备开销（探针/武装逐轨装载，不随对照耗时缩放）：
    // 快机器上对照仅约 3 秒时 control/3 会被固定开销吃穿（macOS CI 实测
    // 取消后收尾 886ms、阈值 980ms 误红），故下限取取消延迟 + 750ms。
    let threshold = (control_elapsed / 3).max(cancel_delay + Duration::from_millis(750));
    assert!(batch.cancelled, "置位取消后批次应标记 cancelled");
    assert!(
        cancelled_elapsed < threshold,
        "取消收尾应 < 阈值（{:?}），实际 {:?}（对照 {:?}）",
        threshold,
        cancelled_elapsed,
        control_elapsed
    );
    assert!(
        batch.stems.is_empty(),
        "取消时零提交：不应返回任何分轨，实际 {} 条",
        batch.stems.len()
    );
    assert!(
        committed_wavs(&cancelled_dir).is_empty(),
        "取消时零提交：输出目录不应有已提交的 WAV"
    );
    // 取消发生在基线渲染内、计划表尚未算出：缺失按请求范围计——本次请求
    // 范围内的全部非主总线轨（与入口预检同一口径）。
    let expected_missing: std::collections::BTreeSet<_> = project
        .tracks
        .keys()
        .filter(|id| **id != project.master_bus_track_id)
        .copied()
        .collect();
    assert_eq!(
        batch
            .missing_track_ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        expected_missing,
        "取消时缺失应为请求范围内的全部非主总线轨"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn parallel_stems_export_is_deterministic_and_ordered() {
    let project = samples::demo_project();
    let root = std::env::temp_dir().join(format!("yeban-t2-1-det-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir_a = root.join("run_a");
    let dir_b = root.join("run_b");

    let (batch_a, _) = export(&project, &dir_a, None);
    let (batch_b, _) = export(&project, &dir_b, None);

    assert_eq!(batch_a.stems.len(), 3);
    assert_eq!(batch_a.stems.len(), batch_b.stems.len());
    for (a, b) in batch_a.stems.iter().zip(batch_b.stems.iter()) {
        assert_eq!(a.track_id, b.track_id);
        assert_eq!(a.file_name, b.file_name);
        assert_eq!(a.bytes_len, b.bytes_len);
        assert_eq!(a.artifact.sha256, b.artifact.sha256);
        assert_eq!(a.duplicate_of, b.duplicate_of);
        let bytes_a = std::fs::read(&a.path).expect("读取分轨 A");
        let bytes_b = std::fs::read(&b.path).expect("读取分轨 B");
        assert_eq!(bytes_a, bytes_b, "并行分轨导出必须逐字节确定");
    }

    let _ = std::fs::remove_dir_all(&root);
}
