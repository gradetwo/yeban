//! T-FIX-688：活窗口判据 —— 演示分类从堆叠切到唱片架后，
//! 8 张卡片必须齐全、顺序一致（仓库内合成 demo + 合成封面，
//! 截图写到临时目录、不碰 `exp-demo-cover-assets`）。
//!
//! 复现口径：手工截图核查发现堆叠切唱片架后第三张卡片消失；
//! 本判据钉住切换后控件树里的卡片数与网格落点（4 列 × 2 行紧凑
//! 卡 146×184、列距 158px、行距 204px），并把切换后的首帧写进临时目录
//! 并核对八张合成封面的中心像素（ARCH-UI-005、TEST-SPEC-004）。
//!
//! 平台约束：一个文件只建一次活窗口。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::ScriptedPicker;
use slint::Model as _;
use yeban_app::file_picker::FilePicker;
use yeban_app::host;
use yeban_app::host::ProductionLoop;
use yeban_app::startup_chooser::NewProjectDetails;
use yeban_app::templates::TemplateRoots;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("yeban-688-shelf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // SAFETY: 本测试二进制里只有本条判据碰这两个环境变量。
        unsafe {
            std::env::remove_var(yeban_app::startup_chooser::DEMOS_DIR_ENV);
            std::env::remove_var(yeban_app::settings::SETTINGS_PATH_ENV);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_synthetic_cover(path: &Path, rgb: [u8; 3]) {
    use yeban_ui_test_port::image::Rgb8Image;
    let mut image = Rgb8Image::new(Size::new(2, 2));
    for y in 0..2 {
        for x in 0..2 {
            image.set_pixel(x, y, rgb);
        }
    }
    std::fs::write(path, yeban_ui_test_port::png::encode_rgb8(&image)).expect("写合成封面");
}

/// 等堆叠最前信息块落定（与 startup_chooser_all_demos 同款形态）。
fn wait_stack_top(live: &mut LivePort<yeban_app::ui::MainWindow>, info_id: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        slint::platform::update_timers_and_animations();
        let found = {
            let tree = live.refresh_tree(None).expect("等步进时重抓控件树");
            tree.find_by_id(info_id).is_some()
        };
        if found {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "堆叠步进 15 秒内未把 {info_id} 转到最前（循环移位未走完）"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let settle_until = std::time::Instant::now() + std::time::Duration::from_millis(450);
    while std::time::Instant::now() < settle_until {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn shelf_shows_all_eight_cards_after_stack_switch() {
    use yeban_app::bridge::ViewState;
    use yeban_app::scene::DemoScene;
    use yeban_app::undo::{UndoPort, UndoSession};
    use yeban_ui_test_port::{PointerButton, UiTestPort as _};

    let scratch = Scratch::new();
    let roots = TemplateRoots {
        factory: scratch.dir.join("factory"),
        user: scratch.dir.join("user"),
    };
    let demos = scratch.dir.join("demos");
    std::fs::create_dir_all(&demos).expect("建演示目录");
    // 8 条合成 demo：文件名数字前缀使路径序与标题序对齐；封面
    // 每条不同纯色，首帧截图里卡片可逐张分辨。
    let titles = [
        "合成壹",
        "合成贰",
        "合成叁",
        "合成肆",
        "合成伍",
        "合成陆",
        "合成柒",
        "合成捌",
    ];
    let cover_colors: [[u8; 3]; 8] = [
        [200, 40, 40],
        [40, 200, 40],
        [40, 40, 200],
        [200, 200, 40],
        [200, 40, 200],
        [40, 200, 200],
        [160, 90, 20],
        [90, 90, 90],
    ];
    for (index, title) in titles.iter().enumerate() {
        let stem = format!("{:02}-{title}", index + 1);
        let path = demos.join(format!("{stem}.yeban"));
        let mut archive = yeban_app::host::new_project_archive();
        archive.project.title = (*title).to_owned();
        yeban_app::save::save_archive_file(&archive, &path).expect("写合成 demo");
        write_synthetic_cover(
            &demos.join(format!("{stem}-cover.png")),
            cover_colors[index],
        );
    }

    // SAFETY: 本测试二进制里只有本条判据碰这两个环境变量，且活窗口只有一条。
    unsafe {
        std::env::set_var(
            yeban_app::settings::SETTINGS_PATH_ENV,
            scratch.dir.join("settings.json").as_os_str(),
        );
        std::env::set_var(yeban_app::startup_chooser::DEMOS_DIR_ENV, demos.as_os_str());
    }

    let placeholder = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&placeholder).expect("占位工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<chooser>", "yeban-app", placeholder.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&placeholder, 0).expect("引擎重建"),
    ));
    let mut live = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");

    let save_picker = ScriptedPicker::answering_save(scratch.dir.join("副本.yeban"));
    let untitled_port: Rc<host::PortOpenProject> = {
        let port_after = Rc::clone(&undo);
        let picker_after: Rc<dyn FilePicker> = {
            let owned: Rc<ScriptedPicker> = Rc::clone(&save_picker);
            owned
        };
        Rc::new(host::PortOpenProject {
            port: Rc::clone(&undo),
            production: Some(Rc::clone(&production)),
            quanta: 0,
            after: Rc::new(move |ui, path, _view| {
                let Some(project) = port_after.try_project() else {
                    return Err("打开后端口里没有工程（当前工程一位没动）".to_owned());
                };
                host::wire_save_with_engine(
                    ui,
                    host::SaveStatus {
                        target: None,
                        project: Rc::new(RefCell::new(project)),
                    },
                    Some(Rc::clone(&port_after)),
                    Rc::clone(&picker_after),
                    None,
                    None,
                );
                let _ = path;
                Ok(())
            }),
        })
    };
    let chooser_picker = ScriptedPicker::answering_open(demos.join("01-合成壹.yeban"));
    {
        let ui = live.ui();
        host::wire_startup_chooser(
            ui,
            {
                let owned: Rc<ScriptedPicker> = Rc::clone(&chooser_picker);
                let picker: Rc<dyn FilePicker> = owned;
                picker
            },
            untitled_port.clone(),
            untitled_port,
            roots,
            NewProjectDetails::from_project(&placeholder),
        );
        ui.set_startup_chooser_open(true);
        ui.invoke_startup_category_selected(2);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !host::poll_startup_demo_scan_for_test(ui) {
            assert!(std::time::Instant::now() < deadline, "后台演示扫描未返回");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // 官方演示常驻。用生产搜索入口只保留本测试的合成演示。
        ui.invoke_startup_search_changed("合成".into());
        let rows: Vec<String> = ui
            .get_startup_rows()
            .iter()
            .map(|r| r.label.to_string())
            .collect();
        assert_eq!(rows, titles, "合成 demo 必须按路径序进入演示分类（8 条）");
    }

    // 默认堆叠：最前 = 最后一行（合成捌，行 7）。等它落定。
    wait_stack_top(&mut live, "startup-stack-info-7");

    // ---- 堆叠 → 唱片架 -------------------------------------------------
    live.dispatch_pointer_down("startup-demo-view-shelf", 31.0, 10.0, PointerButton::Left)
        .expect("唱片架切换钮必须可按下");
    live.dispatch_pointer_up(PointerButton::Left)
        .expect("释放必须送达");
    slint::platform::update_timers_and_animations();

    // 切换后首帧截图（写临时目录，供目视核对）。
    live.window().request_redraw();
    let frame = live.window().capture().expect("切换后首帧抓帧");
    let shot_path = std::env::temp_dir().join(format!(
        "yeban-688-shelf-first-frame-{}.png",
        std::process::id()
    ));
    std::fs::write(&shot_path, yeban_ui_test_port::png::encode_rgb8(&frame)).expect("写首帧截图");
    eprintln!("688 shelf first frame: {}", shot_path.display());

    // ---- 控件树：8 张卡齐全、网格落点逐值对账 --------------------------
    // 面板 880×600 居中于 1600×1000 窗口 → 面板原点 (360, 200)；
    // 列表区原点 (560, 268)；架子 Flickable 原点 (560, 340)；
    // 卡 x = 560 + 30 + 列×158，y = 340 + 4 + 行×204，146×184。
    let tree = live.refresh_tree(None).expect("切到唱片架后重抓控件树");
    assert!(
        tree.find_by_id("startup-stack-info-7").is_none(),
        "架子模式不得残留堆叠信息块"
    );
    let mut found = 0usize;
    for (index, title) in titles.iter().enumerate() {
        let id = format!("startup-row-{index}");
        let Some(node) = tree.find_by_id(&id) else {
            panic!("切到唱片架后第 {index} 张卡 {id} 必须在控件树里（T-FIX-688：第三张卡消失）");
        };
        let b = node.bounds.expect("卡必须有几何包围盒");
        let expect_x: i32 = 560 + 30 + ((index % 4) as i32) * 158;
        let expect_y: i32 = 340 + 4 + ((index / 4) as i32) * 204;
        eprintln!(
            "688 shelf card {index}: x={} y={} {}x{} (expect {} {} 146x184)",
            b.x, b.y, b.width, b.height, expect_x, expect_y
        );
        assert_eq!(b.x, expect_x, "第 {index} 张卡 x 必须落网格列");
        assert_eq!(b.y, expect_y, "第 {index} 张卡 y 必须落网格行");
        assert_eq!(b.width, 146, "第 {index} 张卡宽 146");
        assert_eq!(b.height, 184, "第 {index} 张卡高 184");
        assert_eq!(node.label, *title, "第 {index} 张卡标题必须是 {title}");
        let cover_x = u32::try_from(expect_x + 73).expect("封面中心 x");
        let cover_y = u32::try_from(expect_y + 64).expect("封面中心 y");
        assert_eq!(
            frame.pixel(cover_x, cover_y),
            Some(cover_colors[index]),
            "第 {index} 张卡的合成封面必须出现在首帧"
        );
        found += 1;
    }
    assert_eq!(found, 8, "切换后唱片架必须有 8 张卡");

    // ---- 切回堆叠：环位与首帧状态一致（双向切换不丢卡） ---------------
    live.dispatch_pointer_down("startup-demo-view-stack", 31.0, 10.0, PointerButton::Left)
        .expect("堆叠切换钮必须可按下");
    live.dispatch_pointer_up(PointerButton::Left)
        .expect("释放必须送达");
    wait_stack_top(&mut live, "startup-stack-info-7");
    let tree = live.refresh_tree(None).expect("切回堆叠后重抓控件树");
    for index in 0..8 {
        assert!(
            tree.find_by_id(&format!("startup-row-{index}")).is_some(),
            "切回堆叠后第 {index} 张封面必须在控件树里"
        );
    }
}
