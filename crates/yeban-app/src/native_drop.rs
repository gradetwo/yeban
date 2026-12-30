//! 原生文件拖放桥接的**跨平台宿主层**（T-FIX-2019808）。
//!
//! 平台差异只在“如何收到原生拖入路径”：
//! - macOS：[`crate::macos_drop`]（NSDraggingDestination）；
//! - Windows：[`crate::windows_drop`]（WM_DROPFILES + DragAcceptFiles）；
//! - 其它平台：明确返回“不支持”，⛔ 不静默假装已安装。
//!
//! 收到路径后的分类、接受面、打开/导入入口只在本文件定义一次；macOS 与 Windows
//! 都复用这里的 [`DropHandler`] 与 [`install`]，⛔ 不在平台模块里复制业务逻辑。
//! 分类唯一事实源仍是 [`crate::drop_route`]。

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::host;
use crate::ui::MainWindow;
use crate::undo::UndoPort;

/// 宿主回调：给定拖入路径，返回是否接受（macOS 用于 `performDragOperation` 回报；
/// Windows 的 WM_DROPFILES 没有悬停协商阶段，只在落点后调用 drop 回调）。
pub type DropHandler = Rc<dyn Fn(&[PathBuf]) -> bool>;

/// 一批路径是否全部落在 `drop_route` 的接受面内。
///
/// 这是 accept 与 drop 共用的唯一判据；单独抽成纯函数便于在无窗口环境下做红绿对照。
#[must_use]
pub fn all_paths_accepted(paths: &[PathBuf]) -> bool {
    !paths.is_empty()
        && paths
            .iter()
            .all(|path| crate::drop_route::drop_route(path).is_accepted())
}

/// 构造与平台无关的 accept/drop 回调。
///
/// 逻辑与 T-FIX-2002002 的 macOS 原生拖放逐字一致：accept 只报识别结果，
/// drop 才真正打开工程 / 导入音频 / 导入 MIDI；不支持的类型与不存在的路径都响亮提示。
#[must_use]
pub fn handlers(ui: &MainWindow, port: Rc<UndoPort>) -> (DropHandler, DropHandler) {
    let weak = ui.as_weak();
    let accept: DropHandler = Rc::new(move |paths: &[PathBuf]| {
        let ui = some_or_return!(weak.upgrade(), false);
        if paths.is_empty() {
            return false;
        }
        let mut all_ok = true;
        for path in paths {
            // T-FIX-2016693：与菜单导入/空态拖入共用同一份扩展名表
            // （`drop_route`，音频集合来自 `import_audio` 常量）⇒ 同一文件
            // 在原生拖入与菜单导入下结果一致。
            let route = crate::drop_route::drop_route(path);
            if !route.is_accepted() {
                host::report_notice(
                    &ui,
                    &format!(
                        "拖放被拒绝：不支持的文件类型 · {}（后缀 {}）；可接受：{}",
                        path.display(),
                        crate::drop_route::drop_extension_label(path),
                        crate::drop_route::accepted_drop_extensions_label()
                    ),
                    true,
                );
            }
            all_ok &= route.is_accepted();
        }
        if all_ok {
            host::report_notice(
                &ui,
                "拖入的工程 / 音频 / MIDI 已识别，松开即可打开或导入",
                false,
            );
        }
        all_ok
    });

    let weak = ui.as_weak();
    let drop: DropHandler = Rc::new(move |paths: &[PathBuf]| {
        let ui = some_or_return!(weak.upgrade(), false);
        let mut accepted = true;
        let mut audio_paths: Vec<PathBuf> = Vec::new();
        for path in paths {
            // T-FIX-2019422：Windows 超长 / UNC 路径先补前缀，否则 exists() 假阴性。
            if !crate::path_normalize::probe(path).exists() {
                host::report_notice(
                    &ui,
                    &format!("拖放失败：路径不存在 · {}", path.display()),
                    true,
                );
                accepted = false;
                continue;
            }
            // T-FIX-2016693：与 accept 同一判定表；多音频文件先收集成批走 FIFO 队列
            // （ISS-MXZLIEJ4），避免后一个拖入取消前一个；失败提示交由导入回执统一吐出
            // （ISS-MY5AM16D），不再先弹重复的「已开始后台导入」toast。
            match crate::drop_route::drop_route(path) {
                crate::drop_route::DropRoute::Project => {
                    // 与 Slint 落点同一入口：回执、九语提示只在 host 定义一次。
                    accepted &= host::open_dropped_project(&ui, path);
                }
                crate::drop_route::DropRoute::Audio => {
                    audio_paths.push(path.clone());
                }
                crate::drop_route::DropRoute::Midi => {
                    host::drop_import_path(&ui, &port, path);
                }
                crate::drop_route::DropRoute::Unsupported => {
                    host::report_notice(
                        &ui,
                        &format!(
                            "拖放被拒绝：不支持的文件类型 · {}（后缀 {}）；可接受：{}",
                            path.display(),
                            crate::drop_route::drop_extension_label(path),
                            crate::drop_route::accepted_drop_extensions_label()
                        ),
                        true,
                    );
                    accepted = false;
                }
            }
        }
        if !audio_paths.is_empty() {
            host::import_audio_paths_queued(&ui, Rc::clone(&port), &audio_paths);
        }
        accepted
    });

    (accept, drop)
}

/// 安装原生拖放桥接。调用方必须在窗口已显示后（事件循环首帧）调用一次。
pub fn install(ui: &MainWindow, port: Rc<UndoPort>) -> Result<(), String> {
    let (accept, drop) = handlers(ui, port);
    #[cfg(target_os = "macos")]
    {
        crate::macos_drop::install(ui.window(), accept, drop)
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows_drop::install(ui.window(), accept, drop)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (accept, drop);
        Err(crate::tr!(
            "当前平台没有原生文件拖放桥接（仅 macOS / Windows）"
        ))
    }
}

thread_local! {
    /// `Rc<UndoPort>` 不是 Send，不能直接进 Slint 的事件循环闭包；沿用 macOS
    /// 桥接原来的做法，先把端口寄存到 GUI 线程的 thread-local，闭包里只搬 Weak。
    static DROP_PORT: RefCell<Option<Rc<UndoPort>>> = const { RefCell::new(None) };
}

/// 在事件循环首帧安装桥接（窗口此时才有真实原生句柄）。
///
/// 返回的是“调度是否成功”；真正的安装失败会以界面提示 + stderr 报出。
pub fn schedule_install(ui: &MainWindow, port: Rc<UndoPort>) -> Result<(), String> {
    DROP_PORT.with(|cell| *cell.borrow_mut() = Some(port));
    let weak = ui.as_weak();
    slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some(port) = DROP_PORT.with(|cell| cell.borrow().clone()) else {
            return;
        };
        if let Err(error) = install(&ui, port) {
            crate::etr!("[native-drop] 安装失败：{}", error);
            host::report_notice(&ui, &crate::trf!("文件拖放桥接安装失败：{}", error), true);
        }
    })
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::all_paths_accepted;
    use std::path::PathBuf;

    /// 判据：四类扩展名在“接受面”上的红绿对照 —— .yeban/.wav/.mid 接受，.txt 拒绝。
    #[test]
    fn four_drop_classes_are_decided_by_the_shared_route() {
        for path in ["song.yeban", "take.wav", "song.mid"] {
            assert!(
                all_paths_accepted(&[PathBuf::from(path)]),
                "{path} 必须被接受"
            );
        }
        assert!(
            !all_paths_accepted(&[PathBuf::from("notes.txt")]),
            ".txt 必须被拒绝"
        );
        assert!(!all_paths_accepted(&[]), "空批次不能算接受");
    }

    /// 混合批次：只要有一条不支持，整批不报“已识别”（与 macOS accept 同口径）。
    #[test]
    fn a_mixed_batch_is_not_fully_accepted() {
        assert!(!all_paths_accepted(&[
            PathBuf::from("song.yeban"),
            PathBuf::from("notes.txt"),
        ]));
    }
}
