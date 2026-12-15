//! macOS 真机拖放桥接冒烟：真实 Slint 窗口 + AppKit NSView 注册。
//! `slint::slint!` 生成的类型没有文档；仅本冒烟工具需要此例外。
#![allow(missing_docs)]
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macos-drop-smoke 是 macOS 真机冒烟，当前平台不构建 macOS 拖放桥接");
    std::process::exit(2);
}

#[cfg(target_os = "macos")]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::rc::Rc;

#[cfg(target_os = "macos")]
slint::slint! {
    export component DropSmoke inherits Window {
        width: 320px;
        height: 200px;
    }
}

#[cfg(target_os = "macos")]
fn main() {
    let ui = DropSmoke::new().expect("窗口");
    slint::ComponentHandle::show(&ui).expect("show");
    let weak = slint::ComponentHandle::as_weak(&ui);
    slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else {
            panic!("窗口已销毁")
        };
        // T-FIX-2016693：冒烟也走真实的扩展名判定（`drop_route`），不再本地手抄清单 ——
        // 真机上跑本二进制即验证与菜单导入同一集合。
        let accept = Rc::new(|paths: &[PathBuf]| {
            paths
                .iter()
                .all(|p| yeban_app::drop_route::drop_route(p).is_accepted())
        }) as yeban_app::macos_drop::DropHandler;
        let drop =
            Rc::new(|paths: &[PathBuf]| paths.len() == 2) as yeban_app::macos_drop::DropHandler;
        yeban_app::macos_drop::install(slint::ComponentHandle::window(&ui), accept, drop)
            .expect("在 macOS NSView 上安装拖放桥接");
        let r1 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.yeban")]);
        let r2 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.wav")]);
        let r3 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.txt")]);
        let r4 = yeban_app::macos_drop::simulate_paths(&[
            PathBuf::from("/tmp/a.yeban"),
            PathBuf::from("/tmp/a.wav"),
        ]);
        let r5 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.flac")]);
        let r6 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.aiff")]);
        let r7 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.mid")]);
        let r8 = yeban_app::macos_drop::simulate_accept(&[PathBuf::from("/tmp/a.mp3")]);
        println!(
            "SMOKE install=ok accept_project={r1} accept_audio={r2} reject_txt={r3} drop_two={r4} \
             accept_flac={r5} accept_aiff={r6} accept_midi={r7} reject_mp3={r8}"
        );
        let _ = slint::quit_event_loop();
    })
    .expect("分发到事件循环");
    slint::run_event_loop().expect("事件循环");
}
