//! T-FIX-1020: TUI recording-session guards on quit/save/project-switch/stop/reload.
//! Red-first: before the fix these paths silently drop the active recording.

#![allow(unused)]

use std::path::PathBuf;
use std::rc::Rc;

use yeban_tui::app::App;

fn path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("yeban-t1020-{tag}-{}.wav", std::process::id()))
}

fn recording_app(tag: &str) -> (App, PathBuf) {
    let mut app = App::with_demo().expect("demo app");
    let wav = path(tag);
    let _ = std::fs::remove_file(&wav);
    app.set_record_seam(
        Rc::new(yeban_app::record_device::SilenceFactory),
        wav.clone(),
    );
    app.execute_command("record");
    assert!(app.is_recording(), "夹具必须进入录音态");
    (app, wav)
}

fn last_log(app: &App) -> String {
    app.log.last().cloned().unwrap_or_default()
}

#[test]
fn t1020_quit_refuses_while_recording() {
    let (mut app, wav) = recording_app("quit");
    app.execute_command("q");
    assert!(!app.quit, "录音中 :q 不得静默退出");
    assert!(app.is_recording(), "拒绝时录音会话必须保留");
    assert!(
        last_log(&app).contains("录音"),
        "必须点名原因: {}",
        last_log(&app)
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn t1020_save_refuses_while_recording() {
    let (mut app, wav) = recording_app("save");
    let before = app.project.clone();
    app.execute_command("w");
    assert!(app.is_recording(), "录音中 :w 不得吞掉会话");
    assert_eq!(app.project, before, "拒绝时工程不变");
    assert!(
        last_log(&app).contains("录音"),
        "必须点名原因: {}",
        last_log(&app)
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn t1020_open_and_sessions_open_refuse_while_recording() {
    let (mut app, wav) = recording_app("open");
    let before = app.project.clone();
    app.execute_command("open /nonexistent/t1020.yeban");
    assert!(app.is_recording(), "录音中 :open 不得替换 App/丢会话");
    assert_eq!(app.project, before, "拒绝时工程不变");
    app.execute_command("sessions open nonsense");
    assert!(
        app.is_recording(),
        "录音中 :sessions open 不得替换 App/丢会话"
    );
    assert!(
        last_log(&app).contains("录音"),
        "必须点名原因: {}",
        last_log(&app)
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn t1020_reload_engine_refuses_while_recording() {
    let (mut app, wav) = recording_app("reload");
    app.reload_engine();
    assert!(app.is_recording(), "录音中 reload_engine 不得丢会话");
    assert!(
        last_log(&app).contains("录音"),
        "必须点名原因: {}",
        last_log(&app)
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn t1020_stop_finishes_recording_and_lands_wav() {
    let (mut app, wav) = recording_app("stop");
    app.stop();
    assert!(!app.is_recording(), "stop 必须收尾活跃录音");
    assert!(wav.exists(), "stop 必须落盘 WAV: {}", wav.display());
    let receipt = app.log.iter().any(|l| {
        l.contains("录音")
            && (l.contains("进工程")
                || l.contains("落盘")
                || l.contains("0 帧")
                || l.contains("失败"))
    });
    assert!(
        receipt,
        "停录必须给出落盘/0帧/失败回执，而不是只显示“停止”: {:?}",
        app.log
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn t1020_force_quit_lands_wav_before_exiting() {
    let (mut app, wav) = recording_app("forcequit");
    app.execute_command("q!");
    assert!(app.quit, ":q! 必须退出");
    assert!(!app.is_recording(), ":q! 必须收尾活跃录音");
    assert!(wav.exists(), ":q! 必须把 WAV 落盘: {}", wav.display());
    assert!(
        app.log
            .iter()
            .any(|l| l.contains("录音") && l.contains(&wav.display().to_string())),
        ":q! 必须报告落盘路径或失败原因: {:?}",
        app.log
    );
    let _ = std::fs::remove_file(wav);
}

#[test]
fn t1020_non_recording_quit_still_works() {
    let mut app = App::with_demo().expect("demo app");
    app.execute_command("q");
    assert!(app.quit, "非录音路径 :q 行为不变");
}
