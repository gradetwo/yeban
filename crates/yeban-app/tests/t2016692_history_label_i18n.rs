//! T-FIX-2016692：撤销/重做历史标签 i18n 化判据（裁决 3874）。
//!
//! 新标签存稳定键+参数、九语随语言渲染；旧 history.dag 无键时映射表
//! 兜底、未命中原样；无分支哨兵按语言渲染。语言钉死在判据内（喂
//! `Language` 给 `_in` 纯函数），与进程 locale 无关。

use yeban_app::cli::Language;
use yeban_app::i18n::{branch_name_text_in, history_label_text_in};
use yeban_model::{CommitDraft, CommitGraph, EntityId, decode_history_dag, encode_history_dag};

fn graph_with(message: &str) -> CommitGraph {
    let mut graph = CommitGraph::new();
    graph
        .genesis(CommitDraft::new(
            EntityId::new(),
            "main",
            "test",
            message.to_owned(),
        ))
        .expect("genesis");
    graph
}

fn only_commit(graph: &CommitGraph) -> &yeban_model::Commit {
    graph.commits.values().next().expect("one commit")
}

#[test]
fn new_label_stores_key_and_renders_in_nine_languages() {
    let graph = graph_with("move track");
    let commit = only_commit(&graph);
    assert_eq!(commit.label_key.as_deref(), Some("移动轨道"));
    assert!(commit.label_params.is_empty());
    let expected = [
        (Language::ZhCn, "移动轨道"),
        (Language::EnUs, "Move track"),
        (Language::DeDe, "Spur verschieben"),
        (Language::EsEs, "Mover pista"),
        (Language::FrFr, "Déplacer la piste"),
        (Language::JaJp, "トラック移動"),
        (Language::KoKr, "트랙 이동"),
        (Language::PtBr, "Mover faixa"),
        (Language::RuRu, "Переместить дорожку"),
    ];
    for (lang, want) in expected {
        assert_eq!(history_label_text_in(lang, commit), want, "{lang:?}");
    }
}

#[test]
fn parameterized_label_stores_params_and_renders() {
    let graph = graph_with("open My Song");
    let commit = only_commit(&graph);
    assert_eq!(commit.label_key.as_deref(), Some("打开工程：{}"));
    assert_eq!(commit.label_params, vec!["My Song".to_owned()]);
    assert_eq!(
        history_label_text_in(Language::EnUs, commit),
        "Open project: My Song"
    );
    assert_eq!(
        history_label_text_in(Language::ZhCn, commit),
        "打开工程：My Song"
    );

    let graph = graph_with("merge proposal p-42");
    let commit = only_commit(&graph);
    assert_eq!(commit.label_key.as_deref(), Some("合并提案 {}"));
    assert_eq!(commit.label_params, vec!["p-42".to_owned()]);
}

#[test]
fn key_and_params_survive_history_dag_roundtrip() {
    let graph = graph_with("apply preset Warm to track-1");
    let raw = encode_history_dag(&graph);
    let back = decode_history_dag(&raw)
        .expect("decode")
        .expect("graph present");
    let commit = only_commit(&back);
    assert_eq!(
        commit.label_key.as_deref(),
        Some("将预设「{}」应用到轨道 {}")
    );
    assert_eq!(
        commit.label_params,
        vec!["Warm".to_owned(), "track-1".to_owned()]
    );
    assert_eq!(
        history_label_text_in(Language::EnUs, commit),
        "Apply preset “Warm” to track track-1"
    );
}

#[test]
fn legacy_dag_without_key_maps_known_and_keeps_unknown() {
    // 旧 history.dag 形态：只有 message，无 label_key/label_params 键。
    let graph = graph_with("delete clip");
    let mut value: serde_json::Value =
        serde_json::from_slice(&encode_history_dag(&graph)).expect("json");
    for commit in value["commits"]
        .as_object_mut()
        .expect("commits")
        .values_mut()
    {
        commit.as_object_mut().expect("commit").remove("label_key");
        commit
            .as_object_mut()
            .expect("commit")
            .remove("label_params");
    }
    let back = decode_history_dag(&serde_json::to_vec(&value).expect("encode"))
        .expect("decode legacy")
        .expect("graph present");
    let commit = only_commit(&back);
    assert_eq!(commit.label_key, None);
    assert_eq!(history_label_text_in(Language::EnUs, commit), "Delete Clip");
    assert_eq!(history_label_text_in(Language::ZhCn, commit), "删除片段");

    let graph = graph_with("some user free text");
    let commit = only_commit(&graph);
    assert_eq!(commit.label_key, None);
    assert_eq!(
        history_label_text_in(Language::EnUs, commit),
        "some user free text"
    );
    assert_eq!(
        history_label_text_in(Language::ZhCn, commit),
        "some user free text"
    );
}

#[test]
fn no_branch_sentinel_renders_per_language() {
    assert_eq!(branch_name_text_in(Language::ZhCn, ""), "无分支");
    assert_eq!(branch_name_text_in(Language::EnUs, ""), "No Branch");
    assert_eq!(branch_name_text_in(Language::EnUs, "main"), "main");
    assert_eq!(yeban_app::undo::undo_session::NO_BRANCH_LABEL, "");
}

#[test]
fn every_registry_key_has_catalog_entry() {
    const LANGS: [&str; 8] = [
        "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
    ];
    for lang in LANGS {
        let path = format!(
            "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
            env!("CARGO_MANIFEST_DIR")
        );
        let catalog = std::fs::read_to_string(&path).expect("read catalog");
        for key in yeban_model::history_label_keys() {
            let needle = format!("msgid \"{}\"", key.replace('"', "\\\""));
            assert_eq!(
                catalog.matches(&needle).count(),
                1,
                "{lang} 的 {key} 必须恰好 1 条"
            );
        }
    }
}
