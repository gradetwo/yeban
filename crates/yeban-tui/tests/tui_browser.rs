//! yeban-tui 统一浏览器集成测试（T-FIX-2002052）：`:browse` 打开音色 / 设备 /
//! 效果三区合一的清单；`Enter` 应用、`Delete` 删设备、`Esc` 返回。
//! 每笔编辑都经 `UndoPort`，测试逐项断言「改 → 撤销回原状」。
//! 贯穿夹具 = `yeban_model::samples::demo_project()`（6 轨：Midi / Audio /
//! Midi / Midi / Midi / Audio ＋ 主总线；首轨（Midi）带一台非默认乐器
//! 「Yeban PolySynth」（仅 2 参数）；其余轨无设备、无采样器绑定）。

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use yeban_model::builtin_instrument::builtin_instrument_device;
use yeban_model::ids::EntityId;
use yeban_model::project::DeviceKind;
use yeban_tui::app::{App, BrowserRow, ListView, TimbreKind, is_default_synth_device};
use yeban_tui::ui;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn char_key(ch: char) -> KeyEvent {
    key(KeyCode::Char(ch))
}

/// 在浏览器行里找第一个满足谓词的行下标。
fn find_row(app: &App, want: impl Fn(&BrowserRow) -> bool) -> Option<usize> {
    app.browser_rows().iter().position(want)
}

/// 选中指定行（用 `j`/`k` 真实走键，避免直接改 `list_view` 的内部下标）。
fn move_to_row(app: &mut App, target: usize) {
    let current = match app.list_view {
        Some(ListView::Browser { selected }) => selected,
        _ => panic!("应已打开浏览器"),
    };
    let step = if target > current { 'j' } else { 'k' };
    let count = target.abs_diff(current);
    for _ in 0..count {
        app.handle_key(char_key(step));
    }
    assert_eq!(
        match app.list_view {
            Some(ListView::Browser { selected }) => selected,
            _ => panic!("应已打开浏览器"),
        },
        target,
        "j/k 应把选中行移到 {target}"
    );
}

/// 终端画面取文本（与 `tui_p3.rs` 的 `buffer_text` 同一做法）：宽字符占两格，
/// 延续格要跳过，⛔ 不能逐格拼（那样「浏览器」会变成「浏 览 器」）。
fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        let mut x = 0;
        while x < buffer.area.width {
            let symbol = buffer[(x, y)].symbol();
            out.push_str(symbol);
            x += if unicode_width::UnicodeWidthStr::width(symbol) >= 2 {
                2
            } else {
                1
            };
        }
        out.push('\n');
    }
    out
}

fn open_browser(app: &mut App) {
    app.execute_command("browse");
    assert!(
        matches!(app.list_view, Some(ListView::Browser { .. })),
        "`:browse` 应打开浏览器视图，实际 {:?}",
        app.list_view
    );
}

/// `:browse` 打开三区清单：分区标题按音色/设备/效果顺序出现，首个音色行是
/// 内置合成器，三台内置效果器齐全。
#[test]
fn browse_opens_with_three_sections() {
    let mut app = App::with_demo().expect("demo app");
    open_browser(&mut app);
    let rows = app.browser_rows();
    let sections: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            BrowserRow::Section(name) => Some(*name),
            _ => None,
        })
        .collect();
    assert_eq!(
        sections,
        vec!["音色", "设备", "效果"],
        "三区标题应按顺序出现"
    );
    let first_timbre = rows.iter().find_map(|row| match row {
        BrowserRow::Timbre(timbre) => Some(timbre),
        _ => None,
    });
    let first_timbre = first_timbre.expect("音色区至少应有内置合成器一行");
    assert_eq!(first_timbre.label, "内置合成器");
    assert!(matches!(first_timbre.kind, TimbreKind::Synth));
    let effects: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            BrowserRow::Effect(effect) => Some(effect.display_name()),
            _ => None,
        })
        .collect();
    assert_eq!(effects, vec!["EQ", "Reverb", "压缩器"]);
    // 首轨带一台非默认乐器，设备区应如实列出它。
    let devices: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            BrowserRow::Device { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(devices, vec!["Yeban PolySynth"]);
}

/// 浏览器内导航：`j` 下移、`k` 上移、`G` 到尾、`gg` 回首。
#[test]
fn browse_navigation_jk_and_edges() {
    let mut app = App::with_demo().expect("demo app");
    open_browser(&mut app);
    let len = app.browser_rows().len();
    assert!(len > 3, "清单应多于三行，实际 {len} 行");
    app.handle_key(char_key('j'));
    assert_eq!(
        match app.list_view {
            Some(ListView::Browser { selected }) => selected,
            _ => panic!("应已打开浏览器"),
        },
        1,
        "`j` 应下移一行"
    );
    app.handle_key(char_key('k'));
    assert_eq!(
        match app.list_view {
            Some(ListView::Browser { selected }) => selected,
            _ => panic!("应已打开浏览器"),
        },
        0,
        "`k` 应上移一行"
    );
    app.handle_key(char_key('G'));
    assert_eq!(
        match app.list_view {
            Some(ListView::Browser { selected }) => selected,
            _ => panic!("应已打开浏览器"),
        },
        len - 1,
        "`G` 应到尾行"
    );
    app.handle_key(char_key('g'));
    app.handle_key(char_key('g'));
    assert_eq!(
        match app.list_view {
            Some(ListView::Browser { selected }) => selected,
            _ => panic!("应已打开浏览器"),
        },
        0,
        "`gg` 应回首行"
    );
}

/// `Enter` 在效果行上把效果装到选中轨链尾（一步可撤销）。
#[test]
fn browse_enter_effect_inserts_device() {
    let mut app = App::with_demo().expect("demo app");
    let track_id = app.selected_track_id().expect("应有选中轨");
    let before = app.project.tracks[&track_id].devices.len();
    assert_eq!(before, 1, "首轨起初应只有一台设备");
    open_browser(&mut app);
    let reverb = find_row(
        &app,
        |row| matches!(row, BrowserRow::Effect(effect) if effect.display_name() == "Reverb"),
    )
    .expect("效果区应有 Reverb 行");
    move_to_row(&mut app, reverb);
    app.handle_key(key(KeyCode::Enter));
    let track = &app.project.tracks[&track_id];
    assert_eq!(track.devices.len(), before + 1, "装效果后设备链应多一台");
    let added = track.devices.last().expect("链尾应有新设备");
    assert_eq!(added.name, "Reverb");
    assert_eq!(added.kind, DeviceKind::InternalEffect);
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("已装效果「Reverb」")),
        "装完应如实记日志：{:?}",
        app.log.last()
    );
    // 撤销：回到一台设备。
    app.handle_key(char_key('u'));
    assert_eq!(app.project.tracks[&track_id].devices.len(), before);
}

/// `Enter` 在内置合成器行上：首轨已有非默认乐器「Yeban PolySynth」时
/// 响亮拒绝，工程不动（不静默拆掉用户调过的乐器）。
#[test]
fn browse_enter_synth_refuses_existing_custom_instrument() {
    let mut app = App::with_demo().expect("demo app");
    let track_id = app.selected_track_id().expect("应有选中轨");
    open_browser(&mut app);
    let synth = find_row(
        &app,
        |row| matches!(row, BrowserRow::Timbre(timbre) if matches!(timbre.kind, TimbreKind::Synth)),
    )
    .expect("音色区应有内置合成器行");
    move_to_row(&mut app, synth);
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        app.project.tracks[&track_id].devices.len(),
        1,
        "拒绝时设备链应不动"
    );
    assert_eq!(
        app.project.tracks[&track_id].devices[0].name, "Yeban PolySynth",
        "拒绝时原乐器应还在"
    );
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("已有乐器「Yeban PolySynth」")),
        "拒绝应如实记日志并指明出路：{:?}",
        app.log.last()
    );
}

/// `Enter` 在内置合成器行上：无乐器、无采样器绑定的 MIDI 轨应装上默认合成器
/// （0 号槽、9 参数，一步可撤销）。
#[test]
fn browse_enter_synth_assigns_on_empty_midi_track() {
    let mut app = App::with_demo().expect("demo app");
    // 三轨（下标 2）是无设备、无采样器的 MIDI 轨。
    app.selected = 2;
    let track_id = app.selected_track_id().expect("应有选中轨");
    assert_eq!(app.project.tracks[&track_id].devices.len(), 0);
    assert!(app.project.tracks[&track_id].sampler.is_none());
    open_browser(&mut app);
    let synth = find_row(
        &app,
        |row| matches!(row, BrowserRow::Timbre(timbre) if matches!(timbre.kind, TimbreKind::Synth)),
    )
    .expect("音色区应有内置合成器行");
    move_to_row(&mut app, synth);
    app.handle_key(key(KeyCode::Enter));
    let track = &app.project.tracks[&track_id];
    assert_eq!(track.devices.len(), 1, "装完应有一台设备");
    assert!(
        is_default_synth_device(&track.devices[0]),
        "装上的应是默认合成器"
    );
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("已换乐器为内置合成器")),
        "装完应如实记日志：{:?}",
        app.log.last()
    );
    // 撤销：回到无设备。
    app.handle_key(char_key('u'));
    assert_eq!(app.project.tracks[&track_id].devices.len(), 0);
    assert!(app.project.tracks[&track_id].sampler.is_none());
}

/// `Delete` 在「设备」区的行上删掉该设备（一步可撤销）。
#[test]
fn browse_delete_removes_device_row() {
    let mut app = App::with_demo().expect("demo app");
    let track_id = app.selected_track_id().expect("应有选中轨");
    open_browser(&mut app);
    let device = find_row(&app, |row| matches!(row, BrowserRow::Device { .. }))
        .expect("设备区应有首轨的乐器行");
    move_to_row(&mut app, device);
    app.handle_key(key(KeyCode::Delete));
    assert_eq!(
        app.project.tracks[&track_id].devices.len(),
        0,
        "删完设备链应为空"
    );
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("已删设备「Yeban PolySynth」")),
        "删完应如实记日志：{:?}",
        app.log.last()
    );
    // 撤销：乐器回来。
    app.handle_key(char_key('u'));
    assert_eq!(app.project.tracks[&track_id].devices.len(), 1);
    assert_eq!(
        app.project.tracks[&track_id].devices[0].name,
        "Yeban PolySynth"
    );
}

/// `Enter` 在分区标题行上不做任何改动，只报一句提示。
#[test]
fn browse_enter_section_header_is_noop_with_hint() {
    let mut app = App::with_demo().expect("demo app");
    let track_id = app.selected_track_id().expect("应有选中轨");
    let before = app.project.tracks[&track_id].devices.len();
    open_browser(&mut app);
    // 选中行起初就是 0 号「音色」标题行。
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        app.project.tracks[&track_id].devices.len(),
        before,
        "标题行 Enter 不应改工程"
    );
    assert!(
        app.log.last().is_some_and(|line| line.contains("分区标题")),
        "标题行 Enter 应报提示：{:?}",
        app.log.last()
    );
}

/// `Delete` 在非设备行上拒绝，不改工程。
#[test]
fn browse_delete_on_non_device_row_refuses() {
    let mut app = App::with_demo().expect("demo app");
    let track_id = app.selected_track_id().expect("应有选中轨");
    open_browser(&mut app);
    let effect = find_row(
        &app,
        |row| matches!(row, BrowserRow::Effect(effect) if effect.display_name() == "EQ"),
    )
    .expect("效果区应有 EQ 行");
    move_to_row(&mut app, effect);
    app.handle_key(key(KeyCode::Delete));
    assert_eq!(
        app.project.tracks[&track_id].devices.len(),
        1,
        "非设备行 Delete 不应改工程"
    );
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("删除只对「设备」区的行有效")),
        "拒绝应如实记日志：{:?}",
        app.log.last()
    );
}

/// 音色区每一行要么能定位到真实存在的 SFZ 文件，要么明确标不可用并给出原因。
#[test]
fn browse_sfz_rows_resolve_to_real_files_or_unavailable() {
    let mut app = App::with_demo().expect("demo app");
    open_browser(&mut app);
    let mut sfz_rows = 0;
    for row in app.browser_rows() {
        if let BrowserRow::Timbre(timbre) = row {
            match &timbre.kind {
                TimbreKind::Synth | TimbreKind::SynthPreset(_) => {}
                TimbreKind::Sfz(path) => {
                    sfz_rows += 1;
                    assert!(
                        path.is_file(),
                        "SFZ 行「{}」的路径应是真实文件：{}",
                        timbre.label,
                        path.display()
                    );
                }
                TimbreKind::Unavailable(reason) => {
                    assert!(!reason.is_empty(), "不可用行应给出原因");
                }
            }
        }
    }
    // 仓库自带 assets/samples 有已安装包，正常应至少解析出一件 SFZ；
    // 若环境里一个包都没有，本判据仍以"行行有交代"为准（不钉死数量）。
    let _ = sfz_rows;
}

/// 主总线轨换乐器应响亮拒绝（总线轨没有自己的乐器）。
#[test]
fn browse_enter_synth_on_master_refuses() {
    let mut app = App::with_demo().expect("demo app");
    app.selected = app.track_ids.len() - 1;
    let track_id = app.selected_track_id().expect("应有选中轨");
    assert_eq!(
        app.project.tracks[&track_id].kind,
        yeban_model::project::TrackKind::Master,
        "末轨应是主总线"
    );
    open_browser(&mut app);
    let synth = find_row(
        &app,
        |row| matches!(row, BrowserRow::Timbre(timbre) if matches!(timbre.kind, TimbreKind::Synth)),
    )
    .expect("音色区应有内置合成器行");
    move_to_row(&mut app, synth);
    app.handle_key(key(KeyCode::Enter));
    assert!(
        app.log
            .last()
            .is_some_and(|line| line.contains("没有自己的乐器")),
        "主总线换乐器应响亮拒绝：{:?}",
        app.log.last()
    );
}

/// `Esc` 关浏览器，回到普通片段网格。
#[test]
fn browse_esc_closes() {
    let mut app = App::with_demo().expect("demo app");
    open_browser(&mut app);
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.list_view, None, "Esc 应关掉浏览器视图");
}

/// 浏览器渲染一帧不 panic：首屏有浏览器标题与音色区标题；按 `G` 到尾行
/// 后重画，效果区标题出现（清单 36 行上下，24 行终端一屏装不下、效果区在
/// 折叠线之下 —— 断言分两帧做，不钉死终端高度）。
#[test]
fn browse_renders_frame() {
    let mut app = App::with_demo().expect("demo app");
    open_browser(&mut app);
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw 浏览器帧");
    let text = buffer_text(&terminal);
    assert!(text.contains("浏览器"), "画面应有浏览器标题：\n{text}");
    assert!(text.contains("音色"), "画面应有音色区标题：\n{text}");
    // 到尾行：列表滚动，效果区应进入视口。
    app.handle_key(char_key('G'));
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw 浏览器尾帧");
    let text = buffer_text(&terminal);
    assert!(text.contains("效果"), "尾行帧应有效果区标题：\n{text}");
}

/// 默认合成器判定：原样构造的通过；改任一参数值 / 改名 / 换种类都不通过。
#[test]
fn is_default_synth_device_predicate() {
    let id = EntityId::new();
    let device = builtin_instrument_device(id);
    assert!(is_default_synth_device(&device));
    let mut renamed = device.clone();
    renamed.name = "Yeban PolySynth".to_owned();
    assert!(!is_default_synth_device(&renamed), "改名后不应再认");
    let mut tweaked = device.clone();
    tweaked.params[0].value = 999.0;
    assert!(!is_default_synth_device(&tweaked), "改参数值后不应再认");
    let mut effect_kind = device.clone();
    effect_kind.kind = DeviceKind::InternalEffect;
    assert!(!is_default_synth_device(&effect_kind), "换种类后不应再认");
}
