//! T-FIX-2005381（现有工程拍号修改入口）的判据。
//!
//! 全部是**无 GUI** 的纯 Op / 投影 / 持久化判据：宿主把界面敲入的文本解析成模型
//! 拍号，构造 `Op::SetTimeSignature` + `Op::SetTimeSignaturePoint`；后者写进
//! `time_signature_map`，前者让小节线按新拍号重排。已有片段的绝对 tick 一位不动
//! （tick 基渲染器的不变量），这一点由「ops 不含任何片段类变体」与 tooltip 文案
//! 共同钉住。
//!
//! ⚠ 本文件是否在本机执行见回执 `tests` 字段；AGENTS.md §5 把 app test 判绿交给 CI。

use yeban_app::host::{parse_time_signature_text, time_signature_commit_ops_for};
use yeban_model::{BarGrid, Op, TimeSignature, YebanProjectV1};

fn base_project() -> YebanProjectV1 {
    let mut project = YebanProjectV1 {
        time_signature: TimeSignature {
            numerator: 4,
            denominator: 4,
        },
        ..YebanProjectV1::default()
    };
    project.time_signature_map.clear();
    project
}

#[test]
fn parse_delegates_to_the_model_validator_not_a_second_table() {
    let three_four = TimeSignature {
        numerator: 3,
        denominator: 4,
    };
    assert_eq!(parse_time_signature_text("3/4"), Some(three_four));
    assert_eq!(
        parse_time_signature_text(" 6/8 "),
        Some(TimeSignature {
            numerator: 6,
            denominator: 8,
        })
    );
    // 模型判据的四个边界：分子 0 / 33、分母不在 {1,2,4,8,16,32}、非数字。
    assert_eq!(parse_time_signature_text("0/4"), None);
    assert_eq!(parse_time_signature_text("33/4"), None);
    assert_eq!(parse_time_signature_text("3/3"), None);
    assert_eq!(parse_time_signature_text("abc"), None);
    assert_eq!(parse_time_signature_text("3"), None);
}

#[test]
fn commit_writes_top_level_and_time_signature_map() {
    let project = base_project();
    let ops = time_signature_commit_ops_for(&project, "3/4", 0).expect("合法敲入必须产出 ops");

    // 恰好两条：顶层拍号 + 拍号映射点；⛔ 不含任何音符 / 片段 / 位置变体。
    assert_eq!(ops.len(), 2);
    assert!(matches!(ops[0], Op::SetTimeSignature { .. }));
    assert!(matches!(ops[1], Op::SetTimeSignaturePoint { .. }));
    assert!(
        ops.iter().all(|op| matches!(
            op,
            Op::SetTimeSignature { .. } | Op::SetTimeSignaturePoint { .. }
        )),
        "改拍号⛔不得搬移已有片段"
    );

    let mut doc = project;
    for op in &ops {
        op.apply(&mut doc).expect("op 必须通过模型前置条件");
    }
    assert_eq!(
        doc.time_signature,
        TimeSignature {
            numerator: 3,
            denominator: 4,
        }
    );
    assert!(
        !doc.time_signature_map.is_empty(),
        "必须写入 time_signature_map"
    );
    assert!(
        doc.time_signature_map.keys().all(|tick| *tick > 0),
        "映射点 tick 必须 > 0"
    );
    assert!(doc.time_signature_map.values().all(|ts| *ts
        == TimeSignature {
            numerator: 3,
            denominator: 4,
        }));
    doc.validate().expect("改动后的工程仍须通过模型校验");
}

#[test]
fn bar_lines_follow_the_new_meter_after_the_change() {
    let project = base_project();
    let ops = time_signature_commit_ops_for(&project, "3/4", 0).expect("ops");
    let mut doc = project;
    for op in &ops {
        op.apply(&mut doc).expect("op");
    }

    let grid = BarGrid::new(doc.time_signature, &doc.time_signature_map).expect("网格可构造");
    // 顶层已改成 3/4 ⇒ 从 tick 0 起每小节 2880 tick；变更点落在自然小节线上。
    let segments = grid.segments();
    assert_eq!(
        segments[0].time_signature,
        TimeSignature {
            numerator: 3,
            denominator: 4,
        }
    );
    assert_eq!(segments[0].ticks_per_bar, 2880);
    let change_tick = *doc.time_signature_map.keys().next().expect("映射点");
    assert_eq!(
        change_tick, 2880,
        "播放头在 tick 0 时变更点 = 新拍号第一小节线"
    );
    assert!(
        segments
            .iter()
            .any(|segment| segment.start_tick == change_tick),
        "变更点必须恰好是一条小节线，⛔半截小节"
    );
    // 改前 4/4 的第一小节线是 3840；改后必须是 2880（判据要能抓到「小节线没动」）。
    let before = BarGrid::new(
        TimeSignature {
            numerator: 4,
            denominator: 4,
        },
        &Default::default(),
    )
    .expect("旧网格");
    assert_ne!(before.bar_start_tick(1), grid.bar_start_tick(1));
}

#[test]
fn meter_change_survives_save_and_reopen() {
    let project = base_project();
    let ops = time_signature_commit_ops_for(&project, "6/8", 0).expect("ops");
    let mut doc = project;
    for op in &ops {
        op.apply(&mut doc).expect("op");
    }
    let before_map = doc.time_signature_map.clone();

    let json = serde_json::to_string(&doc).expect("工程可序列化");
    let reopened: YebanProjectV1 = serde_json::from_str(&json).expect("工程可反序列化");

    assert_eq!(reopened.time_signature, doc.time_signature);
    assert_eq!(reopened.time_signature_map, before_map);
    let grid = BarGrid::new(reopened.time_signature, &reopened.time_signature_map)
        .expect("重开后网格可构造");
    assert_eq!(grid.segments()[0].ticks_per_bar, 6 * 960 / 8);
}

#[test]
fn same_meter_without_change_points_is_a_no_op() {
    let project = base_project();
    assert!(time_signature_commit_ops_for(&project, "4/4", 0).is_err());
}
