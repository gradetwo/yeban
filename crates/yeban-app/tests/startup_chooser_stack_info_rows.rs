//! T-FIX-841：demo 选择页堆叠模式最前卡片的信息块四行必须首屏全部可见。
//!
//! 前提（08b88739 实测，T-FIX-689 已合入）：列表区高 468px，堆叠 Flickable
//! 视口高 396px；689 把信息块从 y = stage-h + 8 = 376 提到 stage-h − 4 = 364，
//! 保住了标题（366..392），但曲风 394..414 只露 2px、BPM/详情 416..440 完全
//! 在视口底 396 之下，仍须手动滚动且无滚动提示；详情按钮首屏零像素时甚至不在
//! 控件树里（树是几何裁剪相交的结论）。本判据是 689 的续片：把 8 首歌名逐一
//! 转到最前，断言标题/曲风/BPM/详情四行全部完全落在视口内，且信息块不压住最前
//! 封面（封面底约 326px 含 −2° 旋转包围盒），最后校验详情展开开关不回退。
//!
//! 布局目标（.slint 声明几何）：ring-cy 182→168（最前封面 y 84→70、未旋转底
//! 326），信息块改两行并排、高 56、y = stage-h − 32 = 336（底 392，留 4px
//! 余量），与最前封面底（含 −2° 旋转约 330）留约 6px 间隙；T-FIX-953 的体积
//! 行从旧第三行 y=58 挪到标题行右侧（x 188 / y 8 / 72×18）。
//!
//! 平台约束：一个文件只建一次活窗口。不写 `exp-demo-cover-assets`，
//! 证据图写临时目录（路径打印到 stderr），由人工拷入回执目录。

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
use yeban_ui_test_port::image::Rect;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const NOW_MS: u64 = 1_700_000_000_000;

/// 8 首官方 demo 歌名（`demo_download::DEMOS` 同款顺序）；最长 5 字。
const TITLES: [&str; 8] = [
    "雨声太吵",
    "潮",
    "失重",
    "失语",
    "呢喃",
    "下一个路口",
    "回头路",
    "那个午后",
];

/// 每首的曲风（旁挂 `<stem>.meta.json` 写入，与行内 genre 同源）。
const GENRES: [&str; 8] = [
    "流行", "电子", "摇滚", "民谣", "爵士", "古典", "氛围", "放克",
];

/// 每首的速度（写进合成工程的 `project.bpm`；含一位小数，验最长标签）。
const BPMS: [f64; 8] = [120.0, 128.5, 100.0, 90.0, 132.0, 115.5, 140.0, 96.0];

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-841-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // SAFETY: 本测试二进制里只有本条判据碰这两个环境变量，且活窗口只有一条。
        unsafe {
            std::env::remove_var(yeban_app::startup_chooser::DEMOS_DIR_ENV);
            std::env::remove_var(yeban_app::settings::SETTINGS_PATH_ENV);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_synthetic_cover(path: &Path) {
    use yeban_ui_test_port::image::Rgb8Image;
    let mut image = Rgb8Image::new(Size::new(2, 2));
    for y in 0..2 {
        for x in 0..2 {
            image.set_pixel(x, y, [48, 96, 24]);
        }
    }
    std::fs::write(path, yeban_ui_test_port::png::encode_rgb8(&image)).expect("写合成封面");
}

fn write_png(path: &Path, image: &yeban_ui_test_port::image::Rgb8Image) {
    let bytes = yeban_ui_test_port::png::encode_rgb8(image);
    std::fs::write(path, bytes)
        .unwrap_or_else(|error| panic!("写截图 {} 失败: {error}", path.display()));
}

/// 从整帧裁出 `rect`（与图像求交夹取）并最近邻放大 3 倍。
fn crop_scaled_3x(
    frame: &yeban_ui_test_port::image::Rgb8Image,
    rect: yeban_ui_test_port::image::Rect,
) -> yeban_ui_test_port::image::Rgb8Image {
    use yeban_ui_test_port::Size;
    use yeban_ui_test_port::image::Rgb8Image;
    let rect = rect
        .intersect(frame.size())
        .expect("裁图区域必须与整帧相交");
    let mut out = Rgb8Image::new(Size::new(rect.width * 3, rect.height * 3));
    for oy in 0..rect.height * 3 {
        for ox in 0..rect.width * 3 {
            let rgb = frame
                .pixel(rect.x as u32 + ox / 3, rect.y as u32 + oy / 3)
                .expect("源像素必须在帧内");
            out.set_pixel(ox, oy, rgb);
        }
    }
    out
}

/// 等指定行的信息块出现在控件树里（即该行已转到最前并落定）。
fn wait_stack_top(live: &mut LivePort<yeban_app::ui::MainWindow>, row: usize) {
    let info_id = format!("startup-stack-info-{row}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        slint::platform::update_timers_and_animations();
        let found = {
            let tree = live.refresh_tree(None).expect("等步进时重抓控件树");
            tree.find_by_id(&info_id).is_some()
        };
        if found {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "堆叠步进 15 秒内未把第 {row} 行转到最前（循环移位未走完）"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let settle_until = std::time::Instant::now() + std::time::Duration::from_millis(450);
    while std::time::Instant::now() < settle_until {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// 等详情按钮的无障碍标签相对 `initial` 翻转（或翻回）。语言无关：
/// 当前测试环境可能按 en-US 跑，标签是 "Details"/"Collapse"，
/// 不能把中文「详情」/「收起」写死。
fn wait_details_toggle(
    live: &mut LivePort<yeban_app::ui::MainWindow>,
    row: usize,
    initial: &str,
    flipped: bool,
) {
    let details_id = format!("startup-row-details-{row}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        slint::platform::update_timers_and_animations();
        let label = {
            let tree = live.refresh_tree(None).expect("等详情翻转时重抓控件树");
            tree.find_by_id(&details_id).map(|node| node.label.clone())
        };
        let matches = if flipped {
            label.as_deref() != Some(initial) && label.as_deref() != Some("")
        } else {
            label.as_deref() == Some(initial)
        };
        if matches {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "详情按钮 10 秒内未{}为「{}」的反面/原值（当前 {label:?}）",
            if flipped { "翻转" } else { "翻回" },
            initial,
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn stack_front_info_rows_fully_visible_for_all_eight_demos() {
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
    // 文件名必须与官方清单（T-FIX-641/951 的 official_demo_spec）逐字同名：
    // 扫描结果与常驻官方卡片按同一身份去重，否则会 8+8 重复；官方清单本身
    // 已按 TITLES 顺序回填，不靠数字前缀排序。
    for (index, title) in TITLES.iter().enumerate() {
        let stem = (*title).to_owned();
        let path = demos.join(format!("{stem}.yeban"));
        let mut archive = yeban_app::host::new_project_archive();
        archive.project.title = (*title).to_owned();
        archive.project.bpm = BPMS[index];
        yeban_app::save::save_archive_file(&archive, &path).expect("写合成 demo");
        write_synthetic_cover(&demos.join(format!("{stem}-cover.png")));
        std::fs::write(
            demos.join(format!("{stem}.meta.json")),
            format!("{{\"genre\":\"{}\"}}", GENRES[index]),
        )
        .expect("写曲风旁挂");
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
    let chooser_picker = ScriptedPicker::answering_open(demos.join("雨声太吵.yeban"));
    let demo_titles: Vec<String> = {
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
        // 当前 main 的 demo 扫描是异步的，切换分类后先有一行「正在扫描演示…」；
        // 等它退场，再断言 8 首按路径序就位（不把瞬态行当成正式 demo）。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            slint::platform::update_timers_and_animations();
            // 生产里是 100 ms 心跳搬后台扫描结果；判据里用测试入口显式搬。
            let _ = yeban_app::host::poll_startup_demo_scan_for_test(ui);
            let rows: Vec<String> = ui
                .get_startup_rows()
                .iter()
                .map(|r| r.label.to_string())
                .collect();
            if rows.len() == TITLES.len() {
                break rows;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "15 秒内 demo 扫描未落定：{rows:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    // 文件型 demo 的排序是路径序（中文 UTF-8 字节序），与官方清单顺序不同；
    // 断言的是同一组 8 首，不把后者当成唯一合法顺序。后续转盘按 UI 实际序走。
    let mut expected_titles = TITLES.map(str::to_owned);
    expected_titles.sort();
    let mut actual_titles = demo_titles.clone();
    actual_titles.sort();
    assert_eq!(actual_titles, expected_titles, "8 首 demo 必须完整且不重复");

    // 证据图输出目录（临时目录，路径打印出来供人工拷入回执目录）。
    let evidence = std::env::temp_dir().join("yeban-841-evidence");
    let _ = std::fs::remove_dir_all(&evidence);
    std::fs::create_dir_all(&evidence).expect("建证据目录");
    eprintln!("841 evidence dir: {}", evidence.display());

    // 四行在信息块内的相对位置（.slint 声明几何；信息块本身不 clip，
    // 裁切只发生在 Flickable 视口）。详情按钮用控件树实测包围盒——
    // 它自带 accessible-id；树是几何裁剪相交的结论，首屏零像素的
    // 按钮根本不在树里（基线即如此），存在性本身就是一条断言。
    const TITLE_DY: i32 = 2;
    const TITLE_H: i32 = 26;
    const GENRE_DY: i32 = 30;
    const GENRE_H: i32 = 20;
    const BPM_DY: i32 = 31;
    const BPM_H: i32 = 18;
    // 详情按钮在信息块内的声明偏移（.slint: x 208 / y 30 / 宽 52 / 高 24），
    // 与树实测包围盒逐值对账，防止声明与实现脱节。

    // 逐首转到最前并断言四行全部完全落在堆叠 Flickable 视口内，
    // 且信息块不压住最前封面。
    // 默认最前 = 最后一行（行 7《那个午后》）；每步点当前 slot-1 卡
    // （左环位露边）的左沿，顶层沿环次序前进一格。
    let mut top: usize = 7;
    for step in 0..8usize {
        let expected = demo_titles[top].as_str();
        wait_stack_top(&mut live, top);
        let (info_bounds, card_bounds, details_bounds, list_bounds) = {
            let tree = live.refresh_tree(None).expect("重抓控件树");
            let info = tree
                .find_by_id(&format!("startup-stack-info-{top}"))
                .unwrap_or_else(|| panic!("第 {top} 行（《{expected}》）转到最前时必须有信息块"));
            assert!(
                info.label.contains(expected),
                "最前信息块必须是《{expected}》，实际 {}",
                info.label
            );
            for index in 0..8 {
                if index != top {
                    assert!(
                        tree.find_by_id(&format!("startup-stack-info-{index}"))
                            .is_none(),
                        "非最前专辑不得出现信息块（行 {index}）"
                    );
                }
            }
            let card = tree
                .find_by_id(&format!("startup-row-{top}"))
                .unwrap_or_else(|| panic!("第 {top} 张封面必须在控件树里"));
            let details = tree
                .find_by_id(&format!("startup-row-details-{top}"))
                .unwrap_or_else(|| {
                    panic!(
                        "第 {top} 行的详情按钮必须在控件树里：树是几何裁剪相交的结论，\
                        首屏零像素的按钮会被剪掉——它不在树里就是首屏不可见的证据"
                    )
                });
            let list = tree
                .find_by_id("startup-chooser-list")
                .expect("列表区必须在控件树里");
            (
                info.bounds.expect("信息块必须有几何包围盒"),
                card.bounds.expect("封面必须有几何包围盒"),
                details.bounds.expect("详情按钮必须有几何包围盒"),
                list.bounds.expect("列表区必须有几何包围盒"),
            )
        };
        // 堆叠 Flickable 在列表区内 y 72、视口高 = 列表高 - 72。
        let viewport_top = list_bounds.y + 72;
        let viewport_bottom = list_bounds.y + list_bounds.height as i32;
        let title_top = info_bounds.y + TITLE_DY;
        let title_bottom = info_bounds.y + TITLE_DY + TITLE_H;
        let genre_top = info_bounds.y + GENRE_DY;
        let genre_bottom = info_bounds.y + GENRE_DY + GENRE_H;
        let bpm_top = info_bounds.y + BPM_DY;
        let bpm_bottom = info_bounds.y + BPM_DY + BPM_H;
        let card_bottom = card_bounds.y + card_bounds.height as i32;
        eprintln!(
            "841 step{step} top={top} 《{expected}》 info y={} h={} card y={} h={} list y={} h={} viewport {}..{} title {}..{} genre {}..{} bpm {}..{} details {}..{}",
            info_bounds.y,
            info_bounds.height,
            card_bounds.y,
            card_bounds.height,
            list_bounds.y,
            list_bounds.height,
            viewport_top,
            viewport_bottom,
            title_top,
            title_bottom,
            genre_top,
            genre_bottom,
            bpm_top,
            bpm_bottom,
            details_bounds.y,
            details_bounds.y + details_bounds.height as i32,
        );
        // 四行逐行断言：全部完全落在视口内。
        assert!(
            title_top >= viewport_top && title_bottom <= viewport_bottom,
            "《{expected}》标题框必须完全落在堆叠视口内：标题 {title_top}..{title_bottom}，视口 {viewport_top}..{viewport_bottom}（信息块 y={} 高={}，列表 y={} 高={}）",
            info_bounds.y,
            info_bounds.height,
            list_bounds.y,
            list_bounds.height,
        );
        assert!(
            genre_top >= viewport_top && genre_bottom <= viewport_bottom,
            "《{expected}》曲风行必须完全落在堆叠视口内：曲风 {genre_top}..{genre_bottom}，视口 {viewport_top}..{viewport_bottom}（信息块 y={} 高={}）",
            info_bounds.y,
            info_bounds.height,
        );
        assert!(
            bpm_top >= viewport_top && bpm_bottom <= viewport_bottom,
            "《{expected}》BPM 行必须完全落在堆叠视口内：BPM {bpm_top}..{bpm_bottom}，视口 {viewport_top}..{viewport_bottom}（信息块 y={} 高={}）",
            info_bounds.y,
            info_bounds.height,
        );
        assert!(
            details_bounds.y >= viewport_top
                && details_bounds.y + details_bounds.height as i32 <= viewport_bottom,
            "《{expected}》详情入口必须完全落在堆叠视口内：详情 {}..{}，视口 {viewport_top}..{viewport_bottom}（信息块 y={} 高={}）",
            details_bounds.y,
            details_bounds.y + details_bounds.height as i32,
            info_bounds.y,
            info_bounds.height,
        );
        // 详情按钮实测包围盒必须与 .slint 声明偏移逐值一致。
        assert_eq!(
            (
                details_bounds.x - info_bounds.x,
                details_bounds.y - info_bounds.y,
                details_bounds.width,
                details_bounds.height
            ),
            (208, 30, 52, 24),
            "《{expected}》详情按钮实测几何必须等于声明偏移（x 208 / y 30 / 宽 52 / 高 24）"
        );
        // 信息块不得压住最前封面：信息块顶沿必须在封面底沿之下。
        // （控件树报的是未旋转包围盒；−2° 旋转另撑约 4px，故留 4px 余量。）
        assert!(
            info_bounds.y >= card_bottom + 4,
            "《{expected}》信息块不得压住最前封面：信息块顶 {}，封面底 {}（未旋转包围盒，旋转另撑约 4px）",
            info_bounds.y,
            card_bottom,
        );

        // 最长歌名《下一个路口》（行 5）抓 1x 整帧 + 3x 信息块裁图 +
        // 3x 接缝裁图（封面底沿→信息块底沿，证无重叠）。
        if top == 5 {
            live.window().request_redraw();
            let frame = live.window().capture().expect("最长歌名态抓帧");
            write_png(&evidence.join("stack-info-longest-1x.png"), &frame);
            let crop = crop_scaled_3x(
                &frame,
                Rect {
                    x: info_bounds.x,
                    y: info_bounds.y,
                    width: info_bounds.width,
                    height: info_bounds.height,
                },
            );
            write_png(&evidence.join("stack-info-longest-3x.png"), &crop);
            let seam_top = card_bounds.y + card_bounds.height as i32 - 8;
            let seam = crop_scaled_3x(
                &frame,
                Rect {
                    x: info_bounds.x,
                    y: seam_top,
                    width: info_bounds.width,
                    height: (info_bounds.y + info_bounds.height as i32 - seam_top) as u32,
                },
            );
            write_png(&evidence.join("stack-info-seam-3x.png"), &seam);
            eprintln!(
                "841 longest-title evidence: {}",
                evidence.join("stack-info-longest-3x.png").display()
            );
        }

        if step == 7 {
            break;
        }
        // 下一步：点当前 slot-1 卡（行 (top+1)%8）的左沿露边。
        let next = (top + 1) % 8;
        let card = {
            let tree = live.refresh_tree(None).expect("点卡前重抓控件树");
            tree.find_by_id(&format!("startup-row-{next}"))
                .unwrap_or_else(|| panic!("第 {next} 张封面必须在控件树里"))
                .bounds
                .expect("封面必须有几何包围盒")
        };
        live.dispatch_pointer_down(
            &format!("startup-row-{next}"),
            24.0,
            card.height as f64 / 2.0,
            PointerButton::Left,
        )
        .expect("背面封面左沿露边必须可按下");
        live.dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
        top = next;
    }

    // 展开详情开关不回退：点详情→标签翻转（语言无关），再点→翻回原值。
    {
        let details_id = format!("startup-row-details-{top}");
        let (details, initial_label) = {
            let tree = live.refresh_tree(None).expect("点详情前重抓控件树");
            let node = tree
                .find_by_id(&details_id)
                .expect("详情按钮必须在控件树里");
            (
                node.bounds.expect("详情按钮必须有几何包围盒"),
                node.label.clone(),
            )
        };
        live.dispatch_pointer_down(
            &details_id,
            details.width as f64 / 2.0,
            details.height as f64 / 2.0,
            PointerButton::Left,
        )
        .expect("详情按钮必须可按下");
        live.dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
        wait_details_toggle(&mut live, top, &initial_label, true);
        live.dispatch_pointer_down(
            &details_id,
            details.width as f64 / 2.0,
            details.height as f64 / 2.0,
            PointerButton::Left,
        )
        .expect("详情按钮必须可再按下");
        live.dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
        wait_details_toggle(&mut live, top, &initial_label, false);
    }
}
