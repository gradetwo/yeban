//! 片段增益拒收必须响亮带原因（T-FIX-2019783 F2/F3）。
//!
//! 实测缺陷：同一片段先成功设 3.0 dB、再输入 0 应用失败，界面只留一句
//! 「上一步操作没做成」——既没有对象也没有原因。模型侧的拒绝本来就带原因
//! （`ModelError` 里有 clip id），应用侧此前把 `Err` 整个吞掉。本判据钉住
//! 「模型拒绝的原因文本必须能原样到达调用方」，应用侧据此拼进提示与回执。

use yeban_model::ops::Op;
use yeban_model::project::ClipContent;
use yeban_model::samples::demo_project;

fn first_audio_clip(project: &yeban_model::YebanProjectV1) -> (yeban_model::EntityId, f32) {
    project
        .clip_pool
        .iter()
        .find_map(|(id, entry)| match &entry.content {
            ClipContent::Audio { gain_db, .. } => Some((*id, *gain_db)),
            ClipContent::Midi { .. } => None,
        })
        .expect("演示工程必须有音频片段")
}

/// 目标片段不存在时，拒绝文本必须点名是哪个片段（而不是一句「失败」）。
#[test]
fn set_clip_gain_on_missing_clip_names_the_clip() {
    let mut project = demo_project();
    let clip_id = yeban_model::EntityId::new();
    let error = Op::SetClipGain {
        clip_id,
        old_gain_db: 0.0,
        new_gain_db: 3.0,
    }
    .apply(&mut project)
    .expect_err("不存在的片段必须被模型拒绝");
    let text = error.to_string();
    assert!(
        text.contains(&clip_id.to_canonical_string()),
        "拒绝文本必须点名片段身份（actual: {text}）"
    );
}

/// 0 dB 是合法取值：「输入 0 应用失败」不许发生在模型这一层。
#[test]
fn set_clip_gain_accepts_zero_db() {
    let mut project = demo_project();
    let (clip_id, old_gain_db) = first_audio_clip(&project);
    Op::SetClipGain {
        clip_id,
        old_gain_db,
        new_gain_db: 0.0,
    }
    .apply(&mut project)
    .expect("0 dB 是合法取值，模型必须接受");
    let entry = project.clip_pool.get(&clip_id).expect("片段仍在");
    match &entry.content {
        ClipContent::Audio { gain_db, .. } => assert_eq!(*gain_db, 0.0, "0 dB 必须真写进片段"),
        ClipContent::Midi { .. } => panic!("片段类型不该变"),
    }
}
