//! 素材池去重回归（T-FIX-2015986）：同一音频资产的粘贴副本只占一行。
//!
//! 场景（源 issue ISS-MXFM3MDG-65F9E3）：1 个 WAV 导入 + 4 次粘贴 → 素材池
//! 应为 1 行（行内注明引用 5 个片段），而不是 5 条同名行；“素材 N 条”计数
//! 也不应随粘贴次数膨胀。MIDI 片段没有资产可认，不参与折叠。

use yeban_app::bridge::{TrackHeightLayout, ViewState, asset_pool_clip_id_at, demo_project};
use yeban_model::project::{ClipContent, ClipPlacement, ClipPoolEntry, LoopConfig};
use yeban_model::{EntityId, ops::Op};

/// 演示工程的音频条目（“909 鼓组”）与 MIDI 条目（“夜色铺底”）各一份。
fn demo_audio_entry(project: &yeban_model::YebanProjectV1) -> ClipPoolEntry {
    project
        .clip_pool
        .values()
        .find(|entry| entry.name == "909 鼓组")
        .expect("演示工程必须有音频条目“909 鼓组”")
        .clone()
}

/// 把工程投影成视图并取素材池行。
fn pool_rows(project: &yeban_model::YebanProjectV1) -> Vec<yeban_app::bridge::AssetPoolRowView> {
    ViewState::from_project_with_layout(project, &TrackHeightLayout::default())
        .expect("演示工程必须能投影")
        .asset_pool
}

/// 粘贴的 observable 效果：新身份、同名、同内容（[`yeban_app::host::clipboard_paste_ops_for_entry`]
/// 对音频正是这么做的——只换新身份、照抄资产引用与增益）。
fn paste_copy(entry: &ClipPoolEntry) -> ClipPoolEntry {
    ClipPoolEntry {
        id: EntityId::new(),
        name: entry.name.clone(),
        content: entry.content.clone(),
    }
}

/// 1 导入 + 4 粘贴 → 素材池仍为 2 行（MIDI 1 行 + 音频 1 行），音频行注明引用 5 个片段。
#[test]
fn audio_paste_copies_fold_into_one_pool_row() {
    let mut project = demo_project();
    let audio = demo_audio_entry(&project);
    assert_eq!(pool_rows(&project).len(), 2, "演示工程基线应为 2 行");
    for _ in 0..4 {
        let copy = paste_copy(&audio);
        project.clip_pool.insert(copy.id, copy);
    }
    assert_eq!(
        project.clip_pool.len(),
        6,
        "粘贴确实新建了 4 个片段池条目（前提：副本进 clip_pool）"
    );
    let rows = pool_rows(&project);
    assert_eq!(rows.len(), 2, "5 份同内容音频只应占 1 行，总行数应仍为 2");
    assert_eq!(
        rows.iter().filter(|row| row.name == "909 鼓组").count(),
        1,
        "同名行必须只剩 1 条"
    );
    let row = rows
        .iter()
        .find(|row| row.name == "909 鼓组")
        .expect("音频行必须存在");
    assert!(
        row.detail.contains("引用 5 个片段"),
        "折叠行必须注明引用数，实测 detail={:?}",
        row.detail
    );
    // 折叠行的代表是原件（键序最小的条目），行身份与摆放落点一致。
    let index = rows.iter().position(|row| row.name == "909 鼓组").unwrap();
    assert_eq!(row.clip_id, audio.id.to_canonical_string());
    assert_eq!(
        asset_pool_clip_id_at(&project, index).as_deref(),
        Some(audio.id.to_canonical_string().as_str()),
        "行号 → 片段身份的落点必须与行一致，否则双击摆放会摆错片段"
    );
}

/// 改过增益的副本是另一份内容，必须另起一行，不能被吞掉。
#[test]
fn audio_copy_with_different_gain_stays_a_separate_row() {
    let mut project = demo_project();
    let audio = demo_audio_entry(&project);
    let mut changed = paste_copy(&audio);
    if let ClipContent::Audio { gain_db, .. } = &mut changed.content {
        *gain_db = -6.0;
    } else {
        panic!("音频条目内容必须是 Audio");
    }
    project.clip_pool.insert(changed.id, changed);
    let rows = pool_rows(&project);
    assert_eq!(rows.len(), 3, "增益不同的副本必须另起一行");
    assert_eq!(
        rows.iter().filter(|row| row.name == "909 鼓组").count(),
        2,
        "两行同名但增益不同，都应可见"
    );
}

/// MIDI 副本不参与折叠：每条各占一行（MIDI 没有资产可认，同名也可能是不同音符）。
#[test]
fn midi_copies_are_not_folded() {
    let mut project = demo_project();
    let midi = project
        .clip_pool
        .values()
        .find(|entry| entry.name == "夜色铺底")
        .expect("演示工程必须有 MIDI 条目“夜色铺底”")
        .clone();
    // 按粘贴的做法克隆音符并换新音符身份。
    let mut copy = paste_copy(&midi);
    if let ClipContent::Midi { notes } = &mut copy.content {
        let old: Vec<_> = notes.values().cloned().collect();
        notes.clear();
        for mut note in old {
            note.id = EntityId::new();
            notes.insert(note.id, note);
        }
    } else {
        panic!("MIDI 条目内容必须是 Midi");
    }
    project.clip_pool.insert(copy.id, copy);
    let rows = pool_rows(&project);
    assert_eq!(rows.len(), 3, "MIDI 副本必须另起一行");
    assert_eq!(
        rows.iter().filter(|row| row.name == "夜色铺底").count(),
        2,
        "两条 MIDI 同名行都应可见"
    );
}

/// 前提钉：粘贴确实产出“新身份、同名、同资产”的片段池条目（本修复的去重
/// 前提）。若粘贴语义将来改为复用条目，此测试先响，提醒复核池侧去重。
#[test]
fn paste_ops_create_same_asset_copies() {
    let project = demo_project();
    let audio = demo_audio_entry(&project);
    let track_id = *project.tracks.keys().next().expect("演示工程必须有轨道");
    let base = ClipPlacement {
        id: EntityId::new(),
        clip_id: audio.id,
        start_tick: 0,
        duration_ticks: 960,
        loop_config: LoopConfig::default(),
        muted: false,
        solo: false,
        offset_samples: None,
        fade_in_ticks: None,
        fade_out_ticks: None,
        source_start_samples: None,
    };
    let (ops, _) =
        yeban_app::host::clipboard_paste_ops_for_entry(&audio, &base, track_id, 960, None);
    let [Op::AddClip { clip }, Op::AddClipPlacement { .. }] = ops.as_slice() else {
        panic!("粘贴应产出 AddClip + AddClipPlacement 两步，实测 {ops:?}");
    };
    assert_ne!(clip.id, audio.id, "副本必须是新身份");
    assert_eq!(clip.name, audio.name, "副本必须同名");
    assert_eq!(
        clip.content, audio.content,
        "音频副本必须照抄内容（含同一资产引用）"
    );
}
