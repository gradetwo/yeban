//! T-FIX-2005986：`SetAuthor` / `SetDescription` / `SetTags` 的语义闭环。
//!
//! 钉住三件事：
//! 1. 三条 Op 只写自己的字段，载荷与值域照抄模型字段（空串 / 空集是合法明示值）；
//! 2. 陈旧载荷被 `precondition` 响亮拒绝（`OpStateMismatch`），文档不变；
//! 3. 三条 Op 包进 `Batch` 后一次 `apply_inverse` 能整体回退（GUI 一次撤销的模型基础）。

use yeban_model::{ModelError, Op, YebanProjectV1};

fn fixture() -> YebanProjectV1 {
    let mut project = yeban_model::samples::default_project();
    project.author = "旧作者".to_owned();
    project.metadata.description = "旧描述".to_owned();
    project.metadata.tags = vec!["old".to_owned(), "带,逗号".to_owned()];
    project
}

#[test]
fn project_metadata_ops_write_only_their_own_field_and_round_trip() {
    let original = fixture();

    let mut doc = original.clone();
    let author_op = Op::SetAuthor {
        old_author: doc.author.clone(),
        new_author: "Bigboy".to_owned(),
    };
    author_op.apply(&mut doc).expect("作者写点必须成立");
    assert_eq!(doc.author, "Bigboy");
    assert_eq!(doc.metadata, original.metadata, "写作者不得碰 metadata");
    author_op
        .apply_inverse(&mut doc)
        .expect("作者逆操作必须成立");
    assert_eq!(doc, original);

    let description_op = Op::SetDescription {
        old_description: doc.metadata.description.clone(),
        new_description: "第一行\n第二行".to_owned(),
    };
    description_op.apply(&mut doc).expect("描述写点必须成立");
    assert_eq!(doc.metadata.description, "第一行\n第二行");
    assert_eq!(doc.author, original.author, "写描述不得碰 author");
    assert_eq!(
        doc.metadata.tags, original.metadata.tags,
        "写描述不得碰 tags"
    );
    description_op
        .apply_inverse(&mut doc)
        .expect("描述逆操作必须成立");
    assert_eq!(doc, original);

    let tags_op = Op::SetTags {
        old_tags: doc.metadata.tags.clone(),
        new_tags: vec![
            "ambient".to_owned(),
            "demo".to_owned(),
            "带,逗号".to_owned(),
        ],
    };
    tags_op.apply(&mut doc).expect("标签写点必须成立");
    assert_eq!(
        doc.metadata.tags,
        vec![
            "ambient".to_owned(),
            "demo".to_owned(),
            "带,逗号".to_owned()
        ]
    );
    assert_eq!(doc.metadata.description, original.metadata.description);
    tags_op.apply_inverse(&mut doc).expect("标签逆操作必须成立");
    assert_eq!(doc, original);
}

#[test]
fn project_metadata_ops_reject_stale_payload_without_touching_document() {
    let doc = fixture();

    for op in [
        Op::SetAuthor {
            old_author: "不是当前作者".to_owned(),
            new_author: "Bigboy".to_owned(),
        },
        Op::SetDescription {
            old_description: "不是当前描述".to_owned(),
            new_description: "新描述".to_owned(),
        },
        Op::SetTags {
            old_tags: vec!["不是当前标签".to_owned()],
            new_tags: vec!["ambient".to_owned()],
        },
    ] {
        let mut touched = doc.clone();
        let error = op.apply(&mut touched).expect_err("陈旧载荷必须被拒绝");
        assert!(
            matches!(error, ModelError::OpStateMismatch { .. }),
            "必须是 OpStateMismatch，实际 {error:?}"
        );
        assert_eq!(touched, doc, "拒绝后文档必须逐字段不变");
    }
}

#[test]
fn project_metadata_batch_inverts_all_three_fields_at_once() {
    let original = fixture();
    let mut doc = original.clone();
    let batch = Op::Batch {
        ops: vec![
            Op::SetAuthor {
                old_author: doc.author.clone(),
                new_author: String::new(),
            },
            Op::SetDescription {
                old_description: doc.metadata.description.clone(),
                new_description: String::new(),
            },
            Op::SetTags {
                old_tags: doc.metadata.tags.clone(),
                new_tags: Vec::new(),
            },
        ],
        description: "工程信息".to_owned(),
    };
    batch.apply(&mut doc).expect("批量写点必须成立");
    assert_eq!(doc.author, "");
    assert_eq!(doc.metadata.description, "");
    assert!(doc.metadata.tags.is_empty(), "空集是合法的『没有标签』编码");
    batch
        .apply_inverse(&mut doc)
        .expect("一次逆操作必须整体回退");
    assert_eq!(doc, original);
}
