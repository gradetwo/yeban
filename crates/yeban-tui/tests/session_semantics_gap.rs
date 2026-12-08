//! T-FIX-1541：Session 量化触发 / Back-to-Arrangement 的"设计分支"守卫。
//!
//! 前提：活尖端会话级语义仍缺（见 docs/design/session-quantize-and-back-to-arrangement.md §1），
//! 故本单只交设计 + 子单规格，⛔ 不在 TUI 硬接假开关。本判据把这条裁决钉成机械事实：
//! ① 模型会话层证据不漂移；② TUI 无假开关；③ 设计文档三节齐备。
//!
//! 若有人绕过引擎子单直接在 TUI 加 `:scene-launch` / `:back-to-arrangement` 的"实现"，
//! ② 变红，迫使其先补会话语义（默认不静默）。
//!
//! ⭐ T-FIX-2012326：回编曲语义已落地（接线分支：`playback_owner` +
//! `TransportCommand::HandoffToTimeline` + GUI 接线）。判据①随之改写为断言
//! `playback_owner` **在场**（仍缺时变红）；量化触发的模型层镜像（`pending_launch` /
//! `scene_launch_count`）仍未落地（引擎侧已有对应状态，模型层不重复建第二套），
//! 继续断言缺席。

#![allow(unused)]

const SESSION: &str = include_str!("../../yeban-model/src/session.rs");
const TUI_APP: &str = include_str!("../src/app.rs");
const DESIGN: &str =
    include_str!("../../../docs/design/session-quantize-and-back-to-arrangement.md");

fn session_struct() -> &'static str {
    let start = SESSION
        .find("pub struct SessionRuntimeState {")
        .expect("SessionRuntimeState 结构体");
    let rest = &SESSION[start..];
    let end = rest.find("\n}").expect("结构体闭合");
    &rest[..end]
}

#[test]
fn engine_session_layer_has_handoff_semantics() {
    let body = session_struct();
    // T-FIX-2012326：回编曲语义已落地（接线分支）——`playback_owner` 在场。
    assert!(
        body.contains("playback_owner"),
        "会话层应有 `playback_owner` 字段（T-FIX-2012326 已落地回编曲语义）"
    );
    // 量化触发的模型层镜像仍未落地（引擎侧已有 `pending_launch` /
    // `scene_launches_applied`，模型层不重复建第二套）。
    for absent in ["pending_launch", "scene_launch_count"] {
        assert!(!body.contains(absent), "会话层尚不应有 `{absent}` 字段");
    }
    // 既有字段仍在（证据未过期）。
    for present in ["playhead_ticks", "is_playing", "undo_cursor"] {
        assert!(body.contains(present), "会话层字段 `{present}` 证据漂移");
    }
}

#[test]
fn tui_has_no_fake_session_switches() {
    // 只允许视图切换（F5/F6 / :view），不许假装能量化触发或回编曲。
    for fake in [
        "\"scene-launch\"",
        "\"back-to-arrangement\"",
        "set_scene_launch(",
        "set_back_to_arrangement(",
    ] {
        assert!(
            !TUI_APP.contains(fake),
            "TUI 不得硬接假开关 `{fake}`（引擎语义未落地，见设计文档 §1）"
        );
    }
    assert!(
        TUI_APP.contains("\"view\" =>"),
        "TUI 的 :view 视图切换入口应保留"
    );
}

#[test]
fn design_document_covers_grid_handoff_and_child_specs() {
    for section in [
        "## 1. 引擎 / 模型现状证据",
        "## 2. 语义设计",
        "### 2.1 量化触发",
        "### 2.2 Back-to-Arrangement",
        "## 3. 可立线子单规格",
        "next_launch_quantization_tick",
        "SessionRuntimeState",
        "不回零",
    ] {
        assert!(
            DESIGN.contains(section),
            "设计文档缺少必需节/锚点 `{section}`"
        );
    }
    // 现状证据的文件:行号必须逐条在文档里出现。
    for evidence in [
        "crates/yeban-model/src/session.rs:196-209",
        "crates/yeban-engine/src/ring.rs:89-98",
        "crates/yeban-engine/src/transport.rs:259",
        "crates/yeban-engine/src/rt.rs:4965",
        "crates/yeban-app/src/host.rs:9805-9817",
        "docs/ledger/feature-alignment.md:176",
    ] {
        assert!(DESIGN.contains(evidence), "设计文档缺少证据 `{evidence}`");
    }
}
