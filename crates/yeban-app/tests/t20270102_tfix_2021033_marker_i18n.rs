//! T-FIX-2021033 / ISS-MYBQM75U-819FC0：标记重命名失败文案与 placement cue /
//! 标记列表行模板必须随当前 locale 本地化，并在运行时切换语言后刷新（无需重开列表）。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::Model;
use yeban_app::bridge::ViewState;
use yeban_app::cli::Language;
use yeban_app::engine_host::EngineHost;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::ops::Op;
use yeban_model::{PlacementCue, PlaybackMarker, TimeSignature};
use yeban_ui_test_port::render::LivePort;
use yeban_ui_test_port::{Permission, Size};

fn pump_for(d: Duration) {
    let start = std::time::Instant::now();
    while start.elapsed() < d {
        std::thread::sleep(Duration::from_millis(5));
        yeban_app::ui_scheduler::pump();
    }
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c,
            '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}')
    })
}

fn node_value(port: &mut LivePort<MainWindow>, id: &str) -> String {
    let tree = port.refresh_tree(None).expect("tree");
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("missing control `{id}`"));
    node.value.clone().unwrap_or_else(|| node.label.clone())
}

fn row_displays(ui: &MainWindow) -> Vec<String> {
    ui.get_marker_list()
        .iter()
        .map(|item| item.display.to_string())
        .collect()
}

struct Checks {
    failures: Vec<String>,
}

impl Checks {
    fn str_eq(&mut self, label: &str, actual: &str, expected: &str) {
        if actual != expected {
            self.failures
                .push(format!("{label}: got {actual:?}, want {expected:?}"));
        }
    }

    fn rows_eq(&mut self, label: &str, actual: Vec<String>, expected: &[&str]) {
        if actual != expected {
            self.failures
                .push(format!("{label}: got {actual:?}, want {expected:?}"));
        }
    }

    fn truth(&mut self, label: &str, cond: bool, detail: impl FnOnce() -> String) {
        if !cond {
            self.failures.push(format!("{label}: {}", detail()));
        }
    }
}

#[test]
fn marker_i18n_rows_and_rename_errors_follow_runtime_language() {
    let mut project = yeban_model::samples::filled_project();
    project.time_signature = TimeSignature {
        numerator: 4,
        denominator: 4,
    };
    project.time_signature_map.clear();
    project.markers.clear();
    project.placement_cues.clear();
    let placement_id = project
        .tracks
        .values_mut()
        .find_map(|track| {
            let (pid, placement) = track.clips.iter_mut().next()?;
            track.name = "Drums".to_owned();
            placement.start_tick = 240;
            Some(*pid)
        })
        .expect("fixture placement");
    project.placement_cues.insert(
        placement_id,
        PlacementCue {
            number: "C-01".to_owned(),
            name: "Opening".to_owned(),
            ..Default::default()
        },
    );
    let marker = PlaybackMarker {
        id: yeban_model::EntityId::new(),
        tick: 960,
        label: "Verse".to_owned(),
    };
    project.markers.push(marker);

    let view = ViewState::from_project(&project).expect("view");
    let scene = DemoScene::from_view(&view);
    let mut port = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 platform + main window");
    host::apply_language(port.ui(), Language::ZhCn);
    let session = UndoSession::open(
        "t20270102_tfix_2021033_marker_i18n",
        "ui-test",
        project.clone(),
        1,
    )
    .expect("undo session");
    let undo = Rc::new(UndoPort::new(session));
    let engine = Rc::new(RefCell::new(EngineHost::new()));
    host::wire_marker_actions(port.ui(), engine, Some(Rc::clone(&undo)));
    host::reproject_now(port.ui(), &undo);
    pump_for(Duration::from_millis(60));
    let _ = port.refresh_tree(None).expect("tree");

    let mut c = Checks {
        failures: Vec::new(),
    };

    let zh_cue = "Cue C-01 Opening · Drums · 001.01.240 · 240 tick";
    let zh_marker = "Verse · 001.02.000 · 960 tick";
    c.rows_eq("zh rows", row_displays(port.ui()), &[zh_cue, zh_marker]);

    // en：tick 单位按 en 词表用 ticks；用户编号/名称/轨道保留。
    c.truth(
        "apply en",
        host::apply_language(port.ui(), Language::EnUs),
        || "apply_language(EnUs) failed".to_owned(),
    );
    pump_for(Duration::from_millis(40));
    c.rows_eq(
        "en rows",
        row_displays(port.ui()),
        &[
            "Cue C-01 Opening · Drums · 001.01.240 · 240 ticks",
            "Verse · 001.02.000 · 960 ticks",
        ],
    );

    // ru：Cue/tick 均须俄语化，不残留英文硬编码模板与中文。
    c.truth(
        "apply ru",
        host::apply_language(port.ui(), Language::RuRu),
        || "apply_language(RuRu) failed".to_owned(),
    );
    pump_for(Duration::from_millis(40));
    let ru_rows = row_displays(port.ui());
    c.rows_eq(
        "ru rows",
        ru_rows.clone(),
        &[
            "Маркер C-01 Opening · Drums · 001.01.240 · 240 тиков",
            "Verse · 001.02.000 · 960 тиков",
        ],
    );
    for row in &ru_rows {
        c.truth(
            "ru raw token",
            !row.contains("Cue") && !row.contains("tick"),
            || row.clone(),
        );
    }

    // de：与同屏工具条 Markierung/Markenliste 同词表；不残留 Cue/tick。
    c.truth(
        "apply de rows",
        host::apply_language(port.ui(), Language::DeDe),
        || "apply_language(DeDe) failed".to_owned(),
    );
    pump_for(Duration::from_millis(40));
    let de_rows = row_displays(port.ui());
    c.rows_eq(
        "de rows",
        de_rows.clone(),
        &[
            "Markierung C-01 Opening · Drums · 001.01.240 · 240 Ticks",
            "Verse · 001.02.000 · 960 Ticks",
        ],
    );
    for row in &de_rows {
        c.truth(
            "de raw token",
            !row.contains("Cue") && !row.contains("tick"),
            || row.clone(),
        );
        c.truth("de row Han", !has_han(row), || row.clone());
    }

    // 切回原语言 zh 复核；上面语言切换均未关闭/重开列表，模型即时刷新。
    c.truth(
        "apply zh back",
        host::apply_language(port.ui(), Language::ZhCn),
        || "apply_language(ZhCn) failed".to_owned(),
    );
    pump_for(Duration::from_millis(40));
    c.rows_eq(
        "zh rows after back",
        row_displays(port.ui()),
        &[zh_cue, zh_marker],
    );

    // 重命名失败（播放头及之前没有标记）：de 下 toast 与模块回执正文整句德文，
    // 不允许「Fehler:」前缀 + 中文正文。
    c.truth(
        "apply de error",
        host::apply_language(port.ui(), Language::DeDe),
        || "apply_language(DeDe) failed".to_owned(),
    );
    pump_for(Duration::from_millis(40));
    port.ui().set_playhead_ticks(0);
    port.ui().invoke_marker_rename("Neu".into());
    pump_for(Duration::from_millis(60));
    let _ = port.refresh_tree(None).expect("tree");
    let de_no_target =
        "An oder vor der aktuellen Abspielposition gibt es keine Marke zum Umbenennen";
    let toast = port.ui().get_toast_message().to_string();
    c.str_eq("de no-target toast", &toast, de_no_target);
    c.truth("de toast is error", port.ui().get_toast_is_error(), || {
        "not error".to_owned()
    });
    c.str_eq(
        "de no-target status",
        port.ui().get_module_status_text().as_str(),
        de_no_target,
    );
    let receipt = node_value(&mut port, "module-receipt-text");
    c.str_eq("de no-target receipt", &receipt, de_no_target);
    c.truth("de receipt Han", !has_han(&receipt), || receipt.clone());
    c.truth("de toast Han", !has_han(&toast), || toast.clone());
    c.truth(
        "no-target mutation count",
        undo.with_project(|p| p.markers.len()) == Some(1),
        || format!("{:?}", undo.with_project(|p| p.markers.len())),
    );

    // 锁定目标后正常改名：改名链路未被 i18n 破坏，列表行随即刷新为 de。
    port.ui().set_playhead_ticks(960);
    port.ui().invoke_marker_rename_begin();
    port.ui().invoke_marker_rename("Neu2".into());
    pump_for(Duration::from_millis(40));
    let renamed = undo.with_project(|p| p.markers.first().map(|m| m.label.clone()));
    c.truth(
        "de rename success",
        renamed == Some(Some("Neu2".to_owned())),
        || format!("{renamed:?}"),
    );
    c.rows_eq(
        "de rows after rename",
        row_displays(port.ui()),
        &[
            "Markierung C-01 Opening · Drums · 001.01.240 · 240 Ticks",
            "Neu2 · 001.02.000 · 960 Ticks",
        ],
    );

    // 锁定目标后被删：第二类失败同样整句本地化，且不改动工程。
    port.ui().invoke_marker_rename_begin();
    let current_marker = undo
        .with_project(|p| p.markers.first().cloned())
        .flatten()
        .expect("marker exists");
    undo.commit_ops(
        0,
        "test delete marker before rename",
        vec![Op::DeletePlaybackMarker {
            marker: current_marker,
        }],
    )
    .expect("delete marker");
    port.ui().invoke_marker_rename("Neu3".into());
    pump_for(Duration::from_millis(60));
    let _ = port.refresh_tree(None).expect("tree");
    let de_gone = "Die umzubenennende Marke existiert nicht mehr; der Name wurde nicht geändert.";
    let toast_gone = port.ui().get_toast_message().to_string();
    c.str_eq("de stale toast", &toast_gone, de_gone);
    c.str_eq(
        "de stale status",
        port.ui().get_module_status_text().as_str(),
        de_gone,
    );
    let receipt_gone = node_value(&mut port, "module-receipt-text");
    c.str_eq("de stale receipt", &receipt_gone, de_gone);
    c.truth("de stale receipt Han", !has_han(&receipt_gone), || {
        receipt_gone.clone()
    });
    c.truth(
        "stale mutation count",
        undo.with_project(|p| p.markers.len()) == Some(0),
        || format!("{:?}", undo.with_project(|p| p.markers.len())),
    );

    // 切回 zh：列表只剩 cue 行，模板恢复原中文源语言口径。
    c.truth(
        "apply zh final",
        host::apply_language(port.ui(), Language::ZhCn),
        || "apply_language(ZhCn) failed".to_owned(),
    );
    pump_for(Duration::from_millis(40));
    c.rows_eq("zh final row", row_displays(port.ui()), &[zh_cue]);

    if !c.failures.is_empty() {
        panic!(
            "{} checks failed:\n{}",
            c.failures.len(),
            c.failures.join("\n")
        );
    }
}
