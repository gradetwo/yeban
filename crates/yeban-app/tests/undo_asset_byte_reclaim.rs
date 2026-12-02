//! T-FIX-1135：撤销导入/录音后，会话池里的孤儿资产字节不得被保存进容器，
//! 且「撤销 → 重做」仍能从会话池恢复资产字节（⛔ 不静默丢字节）。
//!
//! ## 缺陷（ISS-MX09SDNU-3F25FE / T-FIX-1073 审计）
//!
//! 导入/录音落地时做两件事：`Op::SetAsset` 把索引写进 `project.assets`（进撤销历史），
//! `UndoPort::insert_asset` 把字节写进会话池（**不进撤销历史**）。撤销时 `SetAsset` 的逆
//! `RemoveAsset` 回退索引、`AddClip` 的逆回退片段，但池字节原地不动 ⇒ 池里留下一个
//! 没有索引、没有片段引用的孤儿字节。保存侧 `host.rs` 取 `live.assets()` 整包写盘，
//! 于是孤儿字节进了 `assets/{sha256}`，且没有任何回收通道。
//!
//! ## 修法（本单）
//!
//! 保存前按「当前工程文档 + 当前提交图谱的撤销后可达集」过滤会话池：被撤销掉的
//! 导入字节不写进容器；字节仍留在**会话池**里（⛔ 不从池删），所以紧接着重做后
//! 引用恢复、再次保存时字节又写进容器 ⇒ 满足验收的「撤销→重做仍可恢复资产」。

use std::path::PathBuf;

use yeban_app::open::audit_project_assets;
use yeban_app::record_landing::{RecordTarget, audio_track_ids, land_recording_at};
use yeban_app::undo::{UiAction, UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_model::container::ProjectArchive;
use yeban_model::samples::{default_project, filled_project_assets};
use yeban_model::{EntityId, TrackKind, TrackV3};

const NOW: u64 = 1_760_000_000_100;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-undo-reclaim-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn port_of(project: YebanProjectV1) -> UndoPort {
    UndoPort::new(UndoSession::open("undo-reclaim", "yeban-app", project, NOW).expect("会话"))
}

/// 空工程 ＋ 一条音频轨：录音有地方可摆（⭐ T-FIX-331：`NoAudioTrack` 现在是
/// 响亮拒绝，⛔ 不再是“只落池不摆放”的旧口径；本文件要的是“落池”这一半）。
fn project_with_audio_track() -> (YebanProjectV1, RecordTarget) {
    let mut project = default_project();
    let id = EntityId::new();
    project.tracks.insert(
        id,
        TrackV3 {
            id,
            name: "Audio".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        },
    );
    let target = RecordTarget::Track(audio_track_ids(&project)[0]);
    (project, target)
}

fn write_kick_wav(scratch: &Scratch) -> (PathBuf, yeban_model::AssetHash, usize) {
    let (hash, bytes) = filled_project_assets()
        .into_iter()
        .next()
        .expect("filled 夹具应带一份 kick");
    let path = scratch.join("take.wav");
    std::fs::write(&path, &bytes).expect("写 WAV");
    (path, hash, bytes.len())
}

/// 保存路径用的资产池快照：本判据直连「过滤后」的池，避开原生文件对话框。
fn archive_from_pool(
    port: &UndoPort,
    pool: Vec<(yeban_model::AssetHash, Vec<u8>)>,
) -> ProjectArchive {
    ProjectArchive {
        project: port.try_project().expect("project"),
        history_dag: yeban_model::commit::encode_history_dag(&port.graph()),
        proposals: None,
        assets: pool,
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

/// 判据 A：撤销落地后，`project.assets` 索引与片段都回退，池里字节成孤儿 ⇒
/// 保存时**不得**把孤儿字节写进容器；紧接着重做后，引用恢复 ⇒ 字节又写进容器。
#[test]
fn undone_import_bytes_are_not_saved_but_redo_restores_them() {
    let scratch = Scratch::new("undo-redo");
    let (wav, hash, _len) = write_kick_wav(&scratch);
    let (project, target) = project_with_audio_track();
    let port = port_of(project);

    land_recording_at(&port, &wav, NOW, 0, target).expect("录音落地");
    assert!(port.asset_bytes(&hash).is_some(), "落地后池里有字节");
    assert!(
        port.try_project()
            .expect("project")
            .assets
            .contains_key(&hash),
        "落地后 project.assets 有索引"
    );

    // 撤销：索引与片段回退，字节留在会话池（这是设计，⛔ 不删池）。
    let outcome = port.perform(UiAction::Undo);
    assert!(
        matches!(outcome, yeban_app::undo::ActionOutcome::Changed { .. }),
        "撤销必须成功: {outcome:?}"
    );
    assert!(
        !port
            .try_project()
            .expect("project")
            .assets
            .contains_key(&hash),
        "撤销后 project.assets 索引必须回退"
    );
    assert!(
        port.asset_bytes(&hash).is_some(),
        "会话池仍保留字节以支持重做"
    );

    // 保存可用的池：撤销态下过滤后不得含该孤儿字节。
    let saved_pool = port.assets_for_save();
    assert!(
        !saved_pool.iter().any(|(h, _)| *h == hash),
        "撤销后保存的资产池不得包含孤儿字节: {:?}",
        saved_pool
            .iter()
            .map(|(h, _)| h.to_string())
            .collect::<Vec<_>>()
    );

    // 重做：引用恢复；再次保存时字节写回容器。
    let outcome = port.perform(UiAction::Redo);
    assert!(
        matches!(outcome, yeban_app::undo::ActionOutcome::Changed { .. }),
        "重做必须成功: {outcome:?}"
    );
    assert!(
        port.try_project()
            .expect("project")
            .assets
            .contains_key(&hash),
        "重做后索引恢复"
    );
    let saved_pool = port.assets_for_save();
    assert!(
        saved_pool.iter().any(|(h, _)| *h == hash),
        "重做后保存的资产池必须重新包含该字节（撤销→重做可恢复资产）"
    );

    // 双保险：重做后写的归档，审计无缺口、无孤儿。
    let archive = archive_from_pool(&port, saved_pool);
    let audit = audit_project_assets(&archive);
    assert!(
        audit.missing.is_empty(),
        "重做后不应有缺口: {:?}",
        audit.missing
    );
    assert!(
        audit.unindexed_pool.is_empty(),
        "重做后不应有孤儿: {:?}",
        audit.unindexed_pool
    );
}

/// 判据 B：红对照 —— 未撤销的正常落地字节必须照常写进保存池（不过度过滤）。
#[test]
fn live_import_bytes_are_still_saved() {
    let scratch = Scratch::new("live");
    let (wav, hash, _len) = write_kick_wav(&scratch);
    let (project, target) = project_with_audio_track();
    let port = port_of(project);
    land_recording_at(&port, &wav, NOW, 0, target).expect("录音落地");
    let saved_pool = port.assets_for_save();
    assert!(
        saved_pool.iter().any(|(h, _)| *h == hash),
        "未撤销的落地字节必须照常进保存池"
    );
}

/// 判据 C：撤销 → 保存 → **严格模式**重开，容器自洽（无 MissingAsset）。
/// 证明「保存前过滤孤儿字节」不会因 history DAG 里残留的导入提交而误判缺口。
#[test]
fn saved_after_undo_reopens_cleanly_in_strict_mode() {
    use yeban_app::open::{ProjectOpenOptions, open_project_archive_file};

    let scratch = Scratch::new("reopen");
    let (wav, _hash, _len) = write_kick_wav(&scratch);
    let (project, target) = project_with_audio_track();
    let port = port_of(project);
    land_recording_at(&port, &wav, NOW, 0, target).expect("录音落地");
    port.perform(UiAction::Undo);

    let saved_pool = port.assets_for_save();
    assert!(saved_pool.is_empty(), "撤销后保存池里不应有孤儿字节");
    let archive = archive_from_pool(&port, saved_pool);
    let path = scratch.join("saved.yeban");
    yeban_app::save::save_archive_file(&archive, &path).expect("保存");

    let strict = ProjectOpenOptions {
        strict_missing_assets: true,
        ..ProjectOpenOptions::default()
    };
    let reopened = open_project_archive_file(&path, &strict).expect("严格模式必须能重开");
    let audit = audit_project_assets(&reopened);
    assert!(
        audit.missing.is_empty(),
        "重开不应报缺失资产: {:?}",
        audit.missing
    );
    assert!(
        reopened.assets.is_empty(),
        "撤销后保存的容器里不应有孤儿资产字节"
    );
}
