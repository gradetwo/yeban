//! T-FIX-2005222：T-FIX-803 的走带三开关落点已由 T-FIX-1492 取代，
//! 但顶栏 `transport_switch_badges` 仍是残余差异。本判据钉住：
//! 三个开关在顶栏常驻可见，拨动后同一帧读数立即变化。

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use unicode_width::UnicodeWidthStr;

use yeban_tui::app::App;
use yeban_tui::ui;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        let mut x = 0;
        while x < buffer.area.width {
            let symbol = buffer[(x, y)].symbol();
            out.push_str(symbol);
            x += if UnicodeWidthStr::width(symbol) >= 2 {
                2
            } else {
                1
            };
        }
        out.push('\n');
    }
    out
}

#[test]
fn top_bar_shows_live_transport_switch_badges() {
    let mut app = App::with_demo().expect("demo app");
    assert_eq!(
        app.transport_switch_badges(),
        "节拍○ 循环○ 预备○",
        "演示工程三开关默认全关"
    );

    app.execute_command("metronome on");
    app.execute_command("loop on");
    app.execute_command("count-in 2");
    let badges = app.transport_switch_badges();
    assert_eq!(badges, "节拍● 循环● 预备2");
    assert_eq!(
        app.transport_switches_line(),
        "节拍器 开 · 循环 开 · 预备拍 2 小节"
    );

    let backend = TestBackend::new(160, 40);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| ui::draw(frame, &mut app))
        .expect("draw");
    let text = buffer_text(&terminal);
    assert!(
        text.contains(&badges),
        "顶栏必须逐字显示当前三开关读数 `{badges}`：\n{text}"
    );
    for label in ["节拍", "循环", "预备"] {
        assert!(text.contains(label), "顶栏缺少开关状态 `{label}`：\n{text}");
    }
}
