//! T-FIX-2015927 回归判据：保存进度回调分阶段上报。
//!
//! 判据：`dispatch_save` 的第三个参数挂接进度钩子后，一次保存中钩子
//! 被调用；上报的百分比单调不降、均在 0..=100 内、首个为打包开始
//! （5%）、最后一个为写盘完成（100%）。

use std::sync::{Arc, Mutex};

use yeban_app::save_action::{SaveOutcome, SaveRequest};

#[test]
fn dispatch_save_reports_staged_progress() {
    let project = yeban_model::samples::filled_project();
    // 工程的 clip_pool 引用 filled kick 的哈希（见
    // `filled_project_assets`），须用工程自身的资产集，否则保存校验
    // 以“归档缺音频资产”拒绝写盘；此前误供的 0x5A 哑资产与工程无关。
    let assets = yeban_model::samples::filled_project_assets();
    let dir = std::env::temp_dir().join(format!("yeban-t2015927-progress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时目录");
    let target = dir.join("progress.yeban");

    let seen: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_hook = Arc::clone(&seen);
    let hook = move |percent: u8| seen_hook.lock().unwrap().push(percent);
    let request =
        SaveRequest::with_history_dag_and_assets(target.clone(), project, Vec::new(), assets);
    let outcome = yeban_app::save_action::dispatch_save(&request, None, Some(&hook));
    match &outcome {
        SaveOutcome::Saved { bytes, .. } => {
            assert!(*bytes > 0);
            assert_eq!(
                std::fs::metadata(&target).expect("目标文件").len() as usize,
                *bytes
            );
        }
        SaveOutcome::Failed { message, .. } => panic!("保存失败: {message}"),
        SaveOutcome::Cancelled { .. } => panic!("未置取消标志不得取消"),
    }
    let seen = seen.lock().unwrap().clone();
    eprintln!("T-FIX-2015927 progress: seen={seen:?}");
    assert!(!seen.is_empty(), "进度钩子至少被调用一次");
    assert!(
        seen.iter().all(|p| *p <= 100),
        "百分比须在 0..=100 内，实际：{seen:?}"
    );
    assert!(
        seen.windows(2).all(|w| w[0] <= w[1]),
        "百分比须单调不降，实际：{seen:?}"
    );
    assert_eq!(seen[0], 5, "首个上报须为打包开始 5%，实际：{seen:?}");
    assert_eq!(
        *seen.last().unwrap(),
        100,
        "最后一个上报须为写盘完成 100%，实际：{seen:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
