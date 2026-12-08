//! LAT-U16：诊断包导出在后台线程 —— `perform` 必须立即返回，大工程也不冻 UI。
//!
//! 用一份 pretty 口径 ≥ 10 MB 的合成大工程断言：
//! 1. `perform(ExportDiagnostics { include_project: true })` 在 300 ms 内返回
//!    （同步旧实现在同量级工程上是它的数倍 —— 见收据里的实测对照；
//!    这里只钉“立即返回”，不钉绝对毫数之外的任何东西）；
//! 2. join 后回执 `ok`，zip 真实落盘，包内 `project/project.json`
//!    能解析回同一工程（id / title 一致）。
//!
//! 大工程的造法：复制 `filled_project` 的首条轨，换新 `EntityId`（轨 id 与摆放 id
//! 都换新，片段池共用），直到 pretty 序列化 ≥ 10 MB。⛔ 不碰磁盘、不读外部文件。
//! 复制份数按种子轨的序列化大小一次算出，⛔ 不逐条重序列化整个工程（O(n²)）。

use std::io::Read;
use std::rc::Rc;
use std::time::{Duration, Instant};

use yeban_app::undo::{ActionOutcome, UiAction, UndoPort, UndoSession};
use yeban_model::{EntityId, YebanProjectV1};

const NOW_MS: u64 = 1_760_000_020_164;
/// 目标量级：pretty 序列化 ≥ 10 MB（与收据里的实测对照同量级）。
const TARGET_PRETTY_BYTES: usize = 10_000_000;
/// `perform` 必须在这个时间内返回 —— 同步旧实现在同量级工程上是它的数倍。
const PERFORM_BUDGET: Duration = Duration::from_millis(300);

fn large_project() -> YebanProjectV1 {
    let mut project: YebanProjectV1 = yeban_model::samples::filled_project();
    let seed = project
        .tracks
        .values()
        .next()
        .expect("filled_project 必须至少有一条轨可复制")
        .clone();
    // 一次算出份数：种子轨 pretty 大小 × 份数 ≈ 目标增量（条目开销另计，终态再实测一次）。
    let seed_bytes = serde_json::to_vec_pretty(&seed)
        .expect("种子轨必须能序列化")
        .len();
    let base_bytes = serde_json::to_vec_pretty(&project)
        .expect("工程必须能序列化")
        .len();
    let copies = TARGET_PRETTY_BYTES
        .saturating_sub(base_bytes)
        .div_ceil(seed_bytes.max(1));
    for index in 0..copies {
        let mut track = seed.clone();
        track.id = EntityId::new();
        track.name = format!("{}-copy-{index}", seed.name);
        // 摆放 id 也换新（片段池共用同一条 clip_id，⛔ 不复制片段池条目）。
        track.clips = seed
            .clips
            .values()
            .map(|placement| {
                let mut placement = *placement;
                placement.id = EntityId::new();
                (placement.id, placement)
            })
            .collect();
        project.tracks.insert(track.id, track);
    }
    project
}

fn read_entry(path: &std::path::Path, name: &str) -> Vec<u8> {
    let file = std::fs::File::open(path).expect("诊断包必须能打开");
    let mut archive = zip::ZipArchive::new(file).expect("诊断包必须是 zip");
    let mut entry = archive.by_name(name).expect("诊断包内必须有所找条目");
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).expect("条目必须能读全");
    bytes
}

#[test]
fn export_diagnostics_returns_immediately_on_large_project() {
    let project = large_project();
    let pretty_len = serde_json::to_vec_pretty(&project)
        .expect("合成大工程必须能序列化")
        .len();
    assert!(
        pretty_len >= TARGET_PRETTY_BYTES,
        "合成大工程 pretty 序列化必须 ≥ {TARGET_PRETTY_BYTES} 字节，实际 {pretty_len}"
    );
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<t2014204-bg>", "yeban-app", project.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));

    let started = Instant::now();
    let outcome = undo.perform(UiAction::ExportDiagnostics {
        include_project: true,
    });
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, ActionOutcome::DisplayOnly),
        "导出不改工程状态，必须是 DisplayOnly"
    );
    assert!(
        elapsed < PERFORM_BUDGET,
        "perform 必须在 {PERFORM_BUDGET:?} 内返回（后台化），实际 {elapsed:?}"
    );

    assert!(
        undo.wait_for_pending_diagnostics_export(),
        "导出诊断包必须 join 到一个工作线程"
    );
    let receipt = undo
        .last_diagnostics_export()
        .expect("导出完成后必须有可见回执");
    assert!(receipt.ok, "大工程导出必须成功：{}", receipt.detail);
    let path = receipt.path.clone().expect("成功回执必须带完整路径");
    assert!(path.is_file(), "回执里的路径必须真实可达");
    assert!(receipt.project_included, "含工程导出时包内必须真的有工程");
    let bytes = read_entry(&path, "project/project.json");
    let written: YebanProjectV1 =
        serde_json::from_slice(&bytes).expect("project/project.json 必须是工程文档");
    assert_eq!(written.id, project.id, "包内工程文档必须就是当前工程");
    assert_eq!(written.title, project.title, "包内工程标题必须一致");

    let _ = std::fs::remove_file(&path);
}
