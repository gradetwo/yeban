//! **通道条 Ø 极性反转**（T-FIX-2012329）—— 纯函数 + 源码接线判据。
//!
//! ## 本文件要证的句子
//!
//! 通道条上的 Ø 按钮**不是装饰**：点按 ⇒ `Op::SetTrackPolarity`（可撤销、
//! 随工程落盘），默认关；模型字段 / 引擎翻转 / MCP 入口早已存在，本单只补
//! GUI 写路（`.slint` 触控 + 宿主接线 + 语义注册表 + 词表）。
//!
//! ## 判据
//!
//! | 判据 | 证的事 |
//! | :--- | :--- |
//! | ①（纯函数） | `toggle_track_polarity_ops_for` 拨动恰好一条 `Op::SetTrackPolarity`，
//! | | `None`（关）→ `Some(true)`（开），再拨回 `None`；身份解析不出 /
//! | | 不在工程里 ⇒ 空批（⛔ 不误动第一条轨） |
//! | ②（应用 + 逆） | `Op::apply` 把 `invert_polarity` 写成 `Some(true)`；
//! | | `apply_inverse` 回到 `None`（撤销回到原值；默认工程逐字节不变） |
//! | ③（源码接线） | lower_dock.slint 有 Ø 的 `accessible-id` / `accessible-label` /
//! | | `accessible-checkable` / `accessible-checked` / 两个上抛点；
//! | | app.slint 有 `track-toggle-polarity` / `mixer-polarity-toggle` 声明与转发；
//! | | host.rs 有 `on_track_toggle_polarity` / `on_mixer_polarity_toggle` /
//! | | `wire_mixer_polarity_toggle`；elements.rs 登记了
//! | | `track-{i}-mixer-polarity-button`（宿主 `lower_dock.slint`）；
//! | | tokens.slint 的 `TrackData` 有 `polarity_inverted`；8 个 `.po` 都有两条新词条 |
//!
//! ## 平台无关：行尾不是被判对象（任务单 `#137`）
//!
//! 入口先把源码归一到 LF（[`lf`]）；⛔ 归一只动 `\r\n`。

#![allow(unused)]

use yeban_app::host::toggle_track_polarity_ops_for;
use yeban_model::ops::Op;

const LOWER_DOCK_SLINT: &str = include_str!("../ui/lower_dock.slint");
const APP_SLINT: &str = include_str!("../ui/app.slint");
const TOKENS_SLINT: &str = include_str!("../ui/tokens.slint");
const HOST_RS: &str = include_str!("../src/host.rs");
const ELEMENTS_RS: &str = include_str!("../src/elements.rs");
const EN_US_PO: &str = include_str!("../translations/en-US/LC_MESSAGES/yeban-app.po");

/// 把 **Windows 检出**的行尾归一到 LF（只动 `\r\n`）。
fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// ①：一次拨动 = 恰好一条 `Op::SetTrackPolarity`，关 ↔ 开；坏身份 ⇒ 空批。
#[test]
fn toggle_track_polarity_ops_flip_one_track() {
    let project = yeban_model::samples::filled_project();
    let id = project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .expect("填充工程必须有非主总线轨");
    let id_text = id.to_canonical_string();
    let track = project.tracks.get(id).expect("填充工程的轨");
    assert_eq!(
        track.invert_polarity, None,
        "填充工程默认不反转（None = 关）"
    );
    let ops = toggle_track_polarity_ops_for(&project, &id_text);
    assert_eq!(ops.len(), 1, "一次拨动必须恰好一条 op");
    match &ops[0] {
        Op::SetTrackPolarity {
            track_id,
            old_invert,
            new_invert,
        } => {
            assert_eq!(*track_id, *id);
            assert_eq!(*old_invert, false);
            assert_eq!(*new_invert, true);
        }
        other => panic!("op 形状错误: {other:?}"),
    }
    // 身份解析不出 / 不在工程 ⇒ 空批（⛔ 不误动第一条轨）。
    assert!(toggle_track_polarity_ops_for(&project, "not-a-ulid").is_empty());
    assert!(toggle_track_polarity_ops_for(&project, "01J0000000000000000000000").is_empty());
}

/// ②：`apply` 写 `Some(true)`，`apply_inverse` 回到 `None`（可撤销；默认不落盘）。
#[test]
fn set_track_polarity_applies_and_inverts() {
    let mut project = yeban_model::samples::filled_project();
    let id = *project
        .tracks
        .keys()
        .find(|id| **id != project.master_bus_track_id)
        .expect("填充工程必须有非主总线轨");
    let id_text = id.to_canonical_string();
    let op = toggle_track_polarity_ops_for(&project, &id_text)
        .into_iter()
        .next()
        .expect("一次拨动必须恰好一条 op");
    op.apply(&mut project).expect("SetTrackPolarity 必须可应用");
    assert_eq!(
        project.tracks.get(&id).unwrap().invert_polarity,
        Some(true),
        "应用后该轨极性反转"
    );
    op.apply_inverse(&mut project)
        .expect("SetTrackPolarity 必须可逆");
    assert_eq!(
        project.tracks.get(&id).unwrap().invert_polarity,
        None,
        "撤销后回到默认（None，不落盘）"
    );
}

/// ③：Ø 的源码接线（`.slint` 触控 + 主窗口声明/转发 + 宿主接线 + 注册表 + 词表）。
#[test]
fn polarity_button_is_wired_from_slint_to_host() {
    let dock = lf(LOWER_DOCK_SLINT);
    let app = lf(APP_SLINT);
    let tokens = lf(TOKENS_SLINT);
    let host = lf(HOST_RS);
    let elements = lf(ELEMENTS_RS);
    let en_po = lf(EN_US_PO);

    // ---- ③a 下坞：回调声明 + Ø 按钮的 a11y 与两个上抛点 ----
    assert!(
        dock.contains("callback toggle-track-polarity(int);"),
        "`lower_dock.slint` 缺少 `callback toggle-track-polarity(int);`"
    );
    for (what, needle) in [
        (
            "accessible-id",
            "accessible-id: \"track-\" + (trk.id - 1) + \"-mixer-polarity-button\";",
        ),
        (
            "accessible-label",
            "accessible-label: @tr(\"轨道 {} 极性反转\", trk.name);",
        ),
        ("accessible-checkable", "accessible-checkable: true;"),
        (
            "accessible-checked",
            "accessible-checked: trk.polarity_inverted;",
        ),
        (
            "accessible-action-default",
            "accessible-action-default => {\n                                                root.toggle-track-polarity(trk.id);\n                                            }",
        ),
        (
            "clicked",
            "clicked => {\n                                                root.toggle-track-polarity(trk.id);\n                                            }",
        ),
    ] {
        assert!(
            dock.contains(needle),
            "`lower_dock.slint` 缺少 {what}：`{needle}`"
        );
    }

    // ---- ③b 主窗口：根级回调声明 + 下坞回调的转发 ----
    assert!(
        app.contains("callback track-toggle-polarity(int);"),
        "`app.slint` 缺少 `callback track-toggle-polarity(int);`"
    );
    assert!(
        app.contains("callback mixer-polarity-toggle(int);"),
        "`app.slint` 缺少 `callback mixer-polarity-toggle(int);`"
    );
    assert!(
        app.contains("toggle-track-polarity(t-id) => { root.track-toggle-polarity(t-id); }"),
        "`app.slint` 缺少 `toggle-track-polarity` 的转发"
    );

    // ---- ③c 宿主：转发 + 接线函数 + 纯函数调用 ----
    assert!(
        host.contains("ui.on_track_toggle_polarity("),
        "`host.rs` 缺少 `ui.on_track_toggle_polarity(`（1 起轨号 → 0 起下标的转发）"
    );
    assert!(
        host.contains("ui.on_mixer_polarity_toggle("),
        "`host.rs` 缺少 `ui.on_mixer_polarity_toggle(`（Op 提交面）"
    );
    assert!(
        host.contains("wire_mixer_polarity_toggle(ui, port, &weak);"),
        "`wire_aether_actions` 缺少 `wire_mixer_polarity_toggle` 的调用"
    );
    assert!(
        host.contains("toggle_track_polarity_ops_for(&project, &track_id)"),
        "`wire_mixer_polarity_toggle` 必须调纯函数 `toggle_track_polarity_ops_for`"
    );

    // ---- ③d 模型投影 + 结构 + 注册表 ----
    assert!(
        tokens.contains("polarity_inverted: bool,"),
        "`tokens.slint` 的 `TrackData` 缺少 `polarity_inverted: bool`"
    );
    assert!(
        elements.contains("track-{track_index}-mixer-polarity-button"),
        "`elements.rs` 缺少 `track-{track_index}-mixer-polarity-button` 的登记"
    );
    assert!(
        elements.contains("\"lower_dock.slint\""),
        "极性反转按钮登记的宿主文件必须是 `lower_dock.slint`"
    );

    // ---- ③e 词表：两条新 msgid 必须进 en-US.po（其余 7 语见 i18n_coverage 判据）----
    assert!(
        en_po.contains("msgid \"轨道 {} 极性反转\""),
        "`en-US.po` 缺少 `msgid \"轨道 {} 极性反转\"`"
    );
    assert!(
        en_po.contains("msgid \"极性反转此轨道\""),
        "`en-US.po` 缺少 `msgid \"极性反转此轨道\"`"
    );
}
