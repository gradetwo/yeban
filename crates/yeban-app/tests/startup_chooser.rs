//! 判据：**启动工程选择器**（line/startup-chooser，学 Logic Pro
//! 「Choose a Project」的内容与思想，Wang 2026-11-17 令）。
//!
//! ## 本文件钉住的口径
//!
//! 1. **路由**：无 `--open` 的窗口启动 ⇒ 先出选择器；带 `--open`
//!    ⇒ 直进工程；批处理开关 ⇒ 永远到不了选择器。
//! 2. **最近**：按记录顺序列（最近在前）；文件已不存在的条目
//!    置灰不可点，点它只报错、当前工程不动、选择器不关。
//! 3. **演示与模板**：一律未命名副本 —— 从选择器打开模板后保存
//!    副本，模板文件**字节不变**；模板打开**不**进最近清单。
//! 4. **新建**：Details 的字段真的落进新工程（速度 / 调号 / 拍号 /
//!    采样率从界面读数构造，不是摆设）。
//! 5. **打开已有**：经选择器打开磁盘工程后，它排进最近清单第一位。
//!
//! ## 平台约束：活窗口判据只有一条
//!
//! `slint::platform::set_platform` 是线程局部的（与
//! `tests/project_templates.rs` 同款约束）：一个文件里只建一次活窗口。
//! 纯函数判据（路由 / 行模型 / 汇集）不建窗口。

#![allow(unused)]
#[path = "common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};

use yeban_app::cli::{Language, StartupRoute};
use yeban_app::settings::{RecentProject, Settings};
use yeban_app::startup_chooser::{
    ChooserRowKind, DemoEntry, DemoMeta, NewProjectDetails, demo_rows, gather, recent_rows,
    template_rows,
};
use yeban_app::templates::{TemplateRoots, TemplateSource};

use slint::Model as _;

const NOW_MS: u64 = 1_700_000_000_000;

/// 临时目录（`Drop` 时清理，**绝不污染仓库**）。形态照
/// `tests/project_templates.rs`。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-startup-chooser-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn roots(&self) -> TemplateRoots {
        TemplateRoots {
            factory: self.join("factory"),
            user: self.join("user"),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_project_file(path: &Path) -> Vec<u8> {
    std::fs::create_dir_all(path.parent().expect("父目录")).expect("建目录");
    let archive = yeban_app::host::new_project_archive();
    yeban_app::save::save_archive_file(&archive, path).expect("写工程夹具");
    std::fs::read(path).expect("读回工程夹具")
}

// ---------------------------------------------------------------------------
// 纯函数判据
// ---------------------------------------------------------------------------

/// 路由：无参 ⇒ 选择器；`--open` ⇒ 直进；无头 ⇒ 直进（到不了 GUI）。
#[test]
fn startup_route_follows_open_argument() {
    let args = |items: &[&str]| -> Vec<String> { items.iter().map(ToString::to_string).collect() };
    let bare = yeban_app::cli::parse(&args(&[])).expect("空参数必须可解析");
    assert_eq!(
        bare.startup_route(),
        StartupRoute::Chooser,
        "无工程参数启动必须先出选择器"
    );
    let opened = yeban_app::cli::parse(&args(&["--open", "song.yeban"])).expect("带 open 解析");
    assert_eq!(
        opened.startup_route(),
        StartupRoute::Direct,
        "带工程路径启动必须直进工程、不出选择器"
    );
    let headless = yeban_app::cli::parse(&args(&["--headless"])).expect("无头解析");
    assert_eq!(
        headless.startup_route(),
        StartupRoute::Direct,
        "批处理 / 无头路径永远到不了选择器"
    );
}

/// 最近行模型：顺序 = 记录顺序；**失效条目保留为置灰行**（ISS-MX334H5B-5CD4FB，
/// `gather` 保留 exists=false 的行，见 ee5105fe1「keep missing recent projects
/// visible and removable」）；相对时间跟打开时刻走。
///
/// `recent_rows` 的置灰分支：失效条目 enabled=false，副文字写明失效原因，
/// 让 UI 的置灰分支、原因文案与点击移除可达（⛔ 不再静默消失）。
#[test]
fn recent_rows_keep_order_and_keep_missing_files_as_disabled() {
    let scratch = Scratch::new();
    let alive = scratch.join("活着.yeban");
    write_project_file(&alive);
    let ghost = scratch.join("已删除.yeban");
    let settings = Settings {
        recent_projects: vec![
            RecentProject {
                path: alive.clone(),
                opened_at_unix_ms: NOW_MS - 5 * 60_000,
            },
            RecentProject {
                path: ghost.clone(),
                opened_at_unix_ms: NOW_MS - 60_000,
            },
        ],
        ..Settings::default()
    };
    let data = gather(&settings, &scratch.roots());
    assert_eq!(
        data.recent.len(),
        2,
        "ISS-MX334H5B-5CD4FB：一活一死两条，顺序与输入一致，失效条目保留为 exists=false"
    );
    assert!(data.recent[0].exists, "在盘上的条目必须判为存在");
    assert_eq!(data.recent[0].path, alive);
    assert!(!data.recent[1].exists, "已删除的条目必须判为不存在");
    assert_eq!(data.recent[1].path, ghost);

    let rows = recent_rows(&data.recent, Language::ZhCn, NOW_MS);
    assert_eq!(rows.len(), 2, "最近清单一条一行，失效条目也占一行");
    assert_eq!(rows[0].label, "活着");
    assert!(rows[0].enabled, "存在的条目可点");
    assert!(
        rows[0].detail.contains("5 分钟前"),
        "副文字必须带相对时间，实际 {}",
        rows[0].detail
    );
    assert_eq!(rows[1].label, "已删除");
    assert!(!rows[1].enabled, "失效条目必须置灰不可点");
    assert!(
        rows[1].detail.contains("文件已不存在"),
        "失效条目的副文字必须写明原因，实际 {}",
        rows[1].detail
    );
    // 只有死条目时：gather 返回 1 条 exists=false，recent_rows 输出 1 行置灰行。
    let dead = [RecentProject {
        path: ghost,
        opened_at_unix_ms: 0,
    }];
    let data = gather(
        &Settings {
            recent_projects: dead.to_vec(),
            ..Settings::default()
        },
        &scratch.roots(),
    );
    assert_eq!(
        data.recent.len(),
        1,
        "只有死条目时 gather 也必须保留 1 条 exists=false"
    );
    assert!(!data.recent[0].exists, "死条目必须判为不存在");
    let rows = recent_rows(&data.recent, Language::ZhCn, NOW_MS);
    assert_eq!(rows.len(), 1, "只有死条目时 recent_rows 输出 1 行置灰行");
    assert_eq!(rows[0].label, "已删除");
    assert!(!rows[0].enabled, "失效条目必须置灰不可点");
    assert!(
        rows[0].detail.contains("文件已不存在"),
        "失效条目的副文字必须写明原因，实际 {}",
        rows[0].detail
    );
    // 纯行模型层：即使调用方硬塞一条死条目，也必须置灰并写明原因。
    let rows = recent_rows(
        &[yeban_app::startup_chooser::RecentEntry {
            name: "已删除".to_owned(),
            exists: false,
            path: scratch.join("已删除.yeban"),
            opened_at_unix_ms: 0,
        }],
        Language::ZhCn,
        NOW_MS,
    );
    assert!(!rows[0].enabled, "失效条目在纯行模型层仍必须置灰不可点");
    assert!(
        rows[0].detail.contains("文件已不存在"),
        "失效条目的副文字必须写明原因，实际 {}",
        rows[0].detail
    );
}

/// 汇集：演示清单只有文件型条目（Builtin 来源已随类型删除；
/// T-FIX-951 起未设演示目录时清单也有 8 条官方下载卡片）；
/// 行模型的轨道数口径用 filled 样本实数构造的文件型条目核；
/// 模板按来源分组、条目下标指全量清单。
#[test]
fn gather_collects_demos_and_templates() {
    let scratch = Scratch::new();
    let roots = scratch.roots();
    let factory_template = roots
        .factory
        .join("流行")
        .join("抒情")
        .join("工厂模板.yeban");
    write_project_file(&factory_template);
    let user_template = roots
        .user
        .join("摇滚")
        .join("硬摇滚")
        .join("我的模板.yeban");
    write_project_file(&user_template);

    let data = gather(&Settings::default(), &roots);
    // T-FIX-292 返工：Builtin 来源已随类型一起删除，清单里的每一条都必须有
    // 真实落点——官方下载入口，或磁盘上的真实文件，不许有内置幻影。
    // （T-FIX-951 起未设 YEBAN_DEMOS_DIR 时清单也有 8 条官方下载卡片；
    // 同一二进制里另有判据会设置演示目录环境变量，故这里不断言总数，
    // 只断言官方入口数与每条的真实落点。）
    assert!(
        data.demos
            .iter()
            .all(|demo| demo.download.is_some() || demo.path.is_file()),
        "演示清单的每一条都必须有真实落点（官方下载入口，或磁盘真实文件），实际 {:?}",
        data.demos
    );
    assert_eq!(
        data.demos
            .iter()
            .filter(|demo| demo.download.is_some())
            .count(),
        yeban_app::demo_download::DEMOS.len(),
        "8 首官方演示必须都在清单里（带下载态），实际 {:?}",
        data.demos
    );
    let filled = yeban_model::samples::filled_project();
    let filled_tracks = filled
        .tracks
        .keys()
        .filter(|id| **id != filled.master_bus_track_id)
        .count();
    let filled_entry = DemoEntry {
        path: PathBuf::from("filled.yeban"),
        title: filled.title.clone(),
        track_count: filled_tracks,
        author: None,
        genre: None,
        meta: DemoMeta::default(),
        meta_error: None,
        bpm: filled.bpm,
        bars: 0,
        duration_secs: 0.0,
        size_bytes: None,
        cover: yeban_app::startup_chooser::DemoCover::None,
        download: None,
    };
    let demo_rows = demo_rows(&[filled_entry], Language::ZhCn);
    assert_eq!(
        demo_rows.len(),
        1,
        "单条演示条目应投影出 1 行，实际 {demo_rows:?}"
    );
    assert!(
        demo_rows
            .iter()
            .any(|row| row.details.contains(&format!("轨道数 {filled_tracks}"))),
        "演示行模型「详情」里的轨道数必须与条目实数一致，实际 {demo_rows:?}"
    );
    assert!(
        demo_rows.iter().all(|row| row.detail.is_empty()),
        "演示行主面不得带轨道数等技术信息（detail 恒空），实际 {demo_rows:?}"
    );

    let factory_rows = template_rows(&data.templates, TemplateSource::Factory);
    let labels: Vec<&str> = factory_rows.iter().map(|row| row.label.as_str()).collect();
    assert_eq!(labels, ["流行", "抒情", "工厂模板"], "工厂分类按三级分组");
    assert_eq!(factory_rows[2].kind, ChooserRowKind::Entry);
    let user_rows = template_rows(&data.templates, TemplateSource::User);
    assert_eq!(user_rows.len(), 3);
    assert_eq!(
        user_rows[2].entry_index,
        Some(1),
        "条目下标必须是全量模板清单的下标（工厂在前）"
    );
}

/// Details 初值 = 规范空工程的出厂字段（不改 Details 建出的工程
/// 与既有空工程除创建时间外逐字段一致）。
#[test]
fn new_project_details_default_to_the_canonical_empty_project() {
    let canonical = yeban_model::samples::default_project();
    let details = NewProjectDetails::from_project(&canonical);
    let built = details.build_project(NOW_MS);
    assert_eq!(built.bpm, canonical.bpm);
    assert_eq!(built.time_signature, canonical.time_signature);
    assert_eq!(built.key_signature, canonical.key_signature);
    assert_eq!(
        built.audio_config.sample_rate, canonical.audio_config.sample_rate,
        "采样率初值必须来自规范空工程"
    );
    assert_eq!(built.tracks.len(), canonical.tracks.len());
}

// ---------------------------------------------------------------------------
// 活窗口判据（本文件唯一一条）
// ---------------------------------------------------------------------------

/// 生产同款装配里走完选择器的五条腿：失效最近条目拒开、打开已有
/// 工程进最近第一位、模板未命名副本不回写且不记最近、新建工程
/// Details 落盘、演示工程打开。
#[test]
fn startup_chooser_live_window_flow() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use common::ScriptedPicker;
    use yeban_app::bridge::ViewState;
    use yeban_app::file_picker::FilePicker;
    use yeban_app::host;
    use yeban_app::host::ProductionLoop;
    use yeban_app::scene::DemoScene;
    use yeban_app::undo::{UndoPort, UndoSession};
    use yeban_ui_test_port::Size;
    use yeban_ui_test_port::port::Permission;
    use yeban_ui_test_port::render::LivePort;

    let scratch = Scratch::new();
    let roots = scratch.roots();
    // macOS 保留缺失用户模板根以验证扫描诊断，其余平台创建该目录。
    #[cfg(not(target_os = "macos"))]
    std::fs::create_dir_all(&roots.user).expect("建用户模板根");

    // ---- 夹具：磁盘工程 B、工厂模板 T、失效的最近条目 -------------------
    let project_b_path = scratch.join("工程B.yeban");
    {
        let mut archive = yeban_app::host::new_project_archive();
        archive.project.title = "工程B".to_owned();
        yeban_app::save::save_archive_file(&archive, &project_b_path).expect("写工程 B");
    }
    let template_path = roots.factory.join("流行").join("抒情").join("模板甲.yeban");
    {
        std::fs::create_dir_all(template_path.parent().expect("模板父目录")).expect("建模板目录");
        let mut archive = yeban_app::host::new_project_archive();
        archive.project.title = "模板甲".to_owned();
        archive.project.bpm = 88.0;
        yeban_app::save::save_archive_file(&archive, &template_path).expect("写模板甲");
    }
    let template_bytes = std::fs::read(&template_path).expect("读模板字节");
    // T-FIX-312：最近清单里预置一条**在盘上**的记录。修前这里故意放一条
    // 死路径来钉"置灰行"；现在 `load()` 会 prune + gather 会 filter，死行
    // 根本进不了选择器，因此夹具改成活文件（点击/打开在下面的腿里另有覆盖）。
    let recent_file_path = scratch.join("最近工程.yeban");
    std::fs::write(&recent_file_path, b"fixture-only").expect("夹具：最近记录在盘上");
    // 文件型 demo 夹具：filled 样本写成 `.yeban` 放进演示目录
    // （演示清单已无内置条目，§5 的打开腿走文件型 demo）。
    let demos_dir = scratch.join("demos");
    std::fs::create_dir_all(&demos_dir).expect("建演示目录");
    let demo_file_path = demos_dir.join("填充演示.yeban");
    {
        let archive = yeban_model::container::ProjectArchive {
            project: yeban_model::samples::filled_project(),
            history_dag: Vec::new(),
            proposals: None,
            assets: yeban_model::samples::filled_project_assets(),
            embedded_presets: Vec::new(),
            load_notes: Vec::new(),
        };
        yeban_app::save::save_archive_file(&archive, &demo_file_path).expect("写演示工程");
    }

    // 设置文件隔离到临时路径，并预置一条失效的最近记录。
    let settings_path = scratch.join("settings.json");
    // SAFETY: 本测试二进制内只有本条判据碰设置文件与演示目录
    // 环境变量（其余判据都走显式 Settings 值），且活窗口判据
    // 全文件只有一条。
    unsafe {
        std::env::set_var(
            yeban_app::settings::SETTINGS_PATH_ENV,
            settings_path.as_os_str(),
        );
        std::env::set_var(
            yeban_app::startup_chooser::DEMOS_DIR_ENV,
            demos_dir.as_os_str(),
        );
    }
    yeban_app::settings::record_recent_project(&recent_file_path, NOW_MS - 60_000);
    assert_eq!(
        yeban_app::settings::load().recent_projects.len(),
        1,
        "预置的失效最近记录必须落盘"
    );

    // ---- 装配（生产同款形态）：会话 = 占位工程（默认样本） --------------
    let placeholder = yeban_model::samples::filled_project();
    let view = ViewState::from_project(&placeholder).expect("占位工程必须能投影");
    let scene = DemoScene::from_view(&view);
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<chooser>", "yeban-app", placeholder.clone(), NOW_MS)
            .expect("撤销会话必须能打开"),
    ));
    let placeholder_fingerprint = undo.fingerprint().expect("占位指纹");
    let production = Rc::new(RefCell::new(
        ProductionLoop::start(&placeholder, 0).expect("引擎重建"),
    ));
    let mut live = LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 活窗口");
    let ui = live.ui();

    // after 两个变体（与 main.rs 的 make_after 同一条语义）：titled 的
    // 保存落点跟着文件走；untitled 的落点为空（副本首存问路径）。
    let copy_path = scratch.join("副本.yeban");
    let save_picker = ScriptedPicker::answering_save(copy_path.clone());
    let make_after = |untitled: bool| -> host::OpenProjectAfter {
        let port_after = Rc::clone(&undo);
        let picker_after: Rc<dyn FilePicker> = {
            let owned: Rc<ScriptedPicker> = Rc::clone(&save_picker);
            owned
        };
        Rc::new(move |ui, path, _view| {
            // T-FIX-428：`after` 不再接工程入参 —— 从端口取快照（与 main.rs 同款）。
            let Some(project) = port_after.try_project() else {
                return Err("打开后端口里没有工程（当前工程一位没动）".to_owned());
            };
            host::wire_save_with_engine(
                ui,
                host::SaveStatus {
                    target: if untitled {
                        None
                    } else {
                        Some(path.to_path_buf())
                    },
                    project: Rc::new(RefCell::new(project.clone())),
                },
                Some(Rc::clone(&port_after)),
                Rc::clone(&picker_after),
                None,
                None,
            );
            Ok(())
        })
    };
    let titled_port: Rc<host::PortOpenProject> = Rc::new(host::PortOpenProject {
        port: Rc::clone(&undo),
        production: Some(Rc::clone(&production)),
        quanta: 0,
        after: make_after(false),
    });
    let untitled_port: Rc<host::PortOpenProject> = Rc::new(host::PortOpenProject {
        port: Rc::clone(&undo),
        production: Some(Rc::clone(&production)),
        quanta: 0,
        after: make_after(true),
    });
    let titled: Rc<dyn host::OpenProjectRuntime> = titled_port;
    let chooser_picker = ScriptedPicker::answering_open(project_b_path.clone());
    // T-ISS-MWXZ1PQZ：文件名异常在接线前注入，扫描后显示一条置灰警告行。
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::os::unix::ffi::OsStringExt as _;
        let mut bad = std::ffi::OsString::from_vec(vec![b't', 0xFF, b'm', b'p', b'l']);
        bad.push(".yeban");
        std::fs::write(roots.factory.join("流行").join("抒情").join(bad), b"bad")
            .expect("写非 UTF-8 模板名");
    }
    #[cfg(target_os = "macos")]
    eprintln!("跳过非 UTF-8 模板名：macOS APFS 要求有效 UTF-8，改用缺失的用户模板根验证扫描警告");
    // T-FIX-553：生产装配走异步模板扫描；这里用判据排空口径把它搬回
    // 界面，再按原口径核对模板行与诊断。
    let startup_load = host::wire_startup_chooser_async(
        ui,
        {
            let owned: Rc<ScriptedPicker> = Rc::clone(&chooser_picker);
            let picker: Rc<dyn FilePicker> = owned;
            picker
        },
        titled,
        untitled_port,
        roots.clone(),
        NewProjectDetails::from_project(&placeholder),
    );
    ui.set_startup_chooser_open(true);
    // 接线返回时模板扫描必须还在飞、模板分类仍是空壳（⛔ 没有在 UI 线程
    // 同步读完容器 EOCD 再返回）。
    assert!(
        ui.get_startup_scan_in_flight(),
        "生产装配返回时模板扫描必须仍在飞"
    );
    assert!(
        ui.get_startup_scan_status().starts_with("正在扫描模板"),
        "接线期必须给出可见的扫描进行态，实际 {}",
        ui.get_startup_scan_status()
    );
    ui.invoke_startup_category_selected(3);
    assert_eq!(
        ui.get_startup_rows().iter().count(),
        0,
        "模板扫描未回填前模板分类必须是空壳"
    );
    for _ in 0..5_000 {
        if host::poll_startup_template_scan_for_test(ui) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        !ui.get_startup_scan_in_flight(),
        "模板扫描必须已经回填（判据轮询超时）"
    );
    assert!(
        ui.get_startup_scan_status().contains("模板扫描完成"),
        "扫描完成必须有用户可见回执，实际 {}",
        ui.get_startup_scan_status()
    );
    #[cfg(unix)]
    assert!(
        ui.get_startup_scan_status().contains("1 处警告"),
        "扫描回执必须报告一条警告，实际 {}",
        ui.get_startup_scan_status()
    );

    // ---- 1. 最近：在盘上的记录可点；失效记录（纯函数层另测）不进清单 -----
    ui.invoke_startup_category_selected(1);
    let rows = ui.get_startup_rows();
    assert_eq!(rows.iter().count(), 1, "最近分类应有一条活记录");
    let recent_row = rows.iter().next().expect("第一行");
    assert!(recent_row.enabled, "在盘上的条目必须可点");
    assert!(
        recent_row.detail.contains("最近工程.yeban"),
        "副文字必须带路径（相对时间按真实时钟算，不钉字面值），实际 {}",
        recent_row.detail
    );
    // 本段只核对最近行的可见性；「点击最近工程起后台加载」由
    // `startup_chooser_background_load.rs` 的专用判据覆盖。
    assert!(
        ui.get_startup_chooser_open(),
        "仅核对最近行不得把选择器关掉"
    );
    assert_eq!(
        undo.fingerprint().as_deref(),
        Some(placeholder_fingerprint.as_str()),
        "未触发打开前当前工程必须一位不动"
    );

    // ---- 2. 打开已有工程…：B 打开且排进最近第一位 ------------------------
    ui.invoke_startup_open_existing();
    assert!(startup_load.wait(), "文件选择器打开必须在后台线程跑完");
    assert!(startup_load.apply(ui), "文件选择器结果必须能排空");
    assert!(!ui.get_startup_chooser_open(), "打开成功后选择器必须关");
    assert!(
        ui.get_module_status_succeeded(),
        "打开成功必须有可见的成功回执，不能只有窗口关了"
    );
    assert_eq!(undo.project().title, "工程B", "会话必须换成工程 B");
    let recent = yeban_app::settings::load().recent_projects;
    assert_eq!(recent.len(), 2, "打开 B 后最近清单 = B + 先前那条活记录");
    // Windows 的 `std::fs::canonicalize` 会带 verbatim 前缀（`\\?\C:\...`），
    // 而宿主写最近清单用的就是这条 identity；判据也按 identity 比，别拿未规范化的
    // `Scratch::join` 字面量去比（不同 Windows 路径长度策略下会假红）。
    assert_eq!(
        recent[0].path,
        std::fs::canonicalize(&project_b_path).expect("canonicalize 工程 B"),
        "刚打开的工程必须排最近第一位"
    );
    assert_eq!(
        recent[1].path,
        std::fs::canonicalize(&recent_file_path).expect("canonicalize 旧最近工程"),
        "旧条目顺延一位"
    );

    // ---- 3. 工程模板：未命名副本打开，模板字节不变，不记最近 -------------
    // Unix 夹具触发的扫描诊断排在正常模板行之后。
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(3);
    let rows = ui.get_startup_rows();
    let shape: Vec<(i32, String)> = rows
        .iter()
        .map(|row| (row.kind, row.label.to_string()))
        .collect();
    #[cfg(unix)]
    assert_eq!(
        shape,
        vec![
            (0, "流行".to_owned()),
            (1, "抒情".to_owned()),
            (2, "模板甲".to_owned()),
            (2, "模板扫描警告".to_owned()),
        ],
        "启动选择器必须保留正常模板行并把扫描警告排在末尾"
    );
    #[cfg(not(unix))]
    assert_eq!(
        shape,
        vec![
            (0, "流行".to_owned()),
            (1, "抒情".to_owned()),
            (2, "模板甲".to_owned()),
        ],
        "工程模板分类必须按 曲风 → 子曲风 → 模板名 分组"
    );
    #[cfg(unix)]
    {
        let warning = rows
            .iter()
            .find(|row| row.label.as_str() == "模板扫描警告")
            .expect("扫描警告行必须存在");
        assert!(!warning.enabled, "扫描警告行必须置灰不可打开");
        assert_eq!(warning.entry_index, -1, "警告行不得指到任何模板条目");
        #[cfg(target_os = "macos")]
        let diagnostic = "模板根不存在";
        #[cfg(not(target_os = "macos"))]
        let diagnostic = "不是 UTF-8";
        assert!(
            warning.detail.contains(diagnostic),
            "警告行必须带扫描器原文 {diagnostic}，实际 {}",
            warning.detail
        );
    }
    let entry_index = rows
        .iter()
        .find(|row| row.kind == 2)
        .map(|row| row.entry_index)
        .expect("必须有模板条目行");
    ui.invoke_startup_entry_activated(entry_index);
    assert!(startup_load.wait(), "模板打开必须在后台线程跑完");
    assert!(startup_load.apply(ui), "模板打开结果必须能排空");
    assert!(!ui.get_startup_chooser_open(), "模板打开后选择器必须关");
    assert_eq!(undo.project().title, "模板甲", "会话必须换成模板副本");
    assert_eq!(
        yeban_app::settings::load().recent_projects.len(),
        2,
        "从模板打开不得记进最近清单"
    );
    // 副本无路径关联 ⇒ 首存问路径、写新文件；模板字节一字不变。
    ui.invoke_save_project();
    assert_eq!(
        save_picker.call_count("save"),
        1,
        "模板副本首存必须问一次路径"
    );
    assert!(copy_path.exists(), "副本必须写到问来的新路径");
    assert_eq!(
        std::fs::read(&template_path).expect("再读模板字节"),
        template_bytes,
        "打开并保存副本之后，模板文件必须一字节不变"
    );
    // ⭐ T-FIX-1478：模板副本首存是落盘成功 ⇒ 新路径记进最近清单（首位）。
    //    模板打开本身不记（上面 2 条不变），+1 的是这一存 —— 这正是本单
    //    要修的行为（保存成功的新路径必须进最近列表），不是回归。
    let recent_after_copy_save = yeban_app::settings::load().recent_projects;
    assert_eq!(
        recent_after_copy_save.len(),
        3,
        "模板副本首存成功后最近清单应是副本、工程 B、最近工程三条"
    );
    assert_eq!(
        recent_after_copy_save[0].path,
        std::fs::canonicalize(&copy_path).expect("副本已落盘"),
        "副本首存后新路径必须排首位"
    );

    // ---- 4. 新建工程：Details 读数真的落进工程 ---------------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(0);
    ui.set_startup_tempo_text("96".into());
    for _ in 0..8 {
        ui.invoke_startup_cycle_key(1);
    }
    assert_eq!(
        ui.get_startup_key_label().as_str(),
        "C 大调",
        "调号步进 8 档必须到 C 大调，实际 {}",
        ui.get_startup_key_label()
    );
    ui.invoke_startup_new_project();
    assert!(!ui.get_startup_chooser_open(), "新建成功后选择器必须关");
    let created = undo.project();
    assert_eq!(created.bpm, 96.0, "Details 的速度必须落进新工程");
    assert_eq!(
        created.key_signature,
        Some(yeban_model::project::KeySignature {
            sharps_flats: 0,
            is_minor: false,
        }),
        "Details 的调号必须落进新工程"
    );
    assert_eq!(
        created.tracks.len(),
        1,
        "新工程必须是空工程形状（只有主总线）"
    );

    // ---- 4c. 单击「空工程」卡 + 点「创建新工程」 -------------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(0);
    ui.set_startup_tempo_text("84".into());
    assert!(
        !ui.get_startup_empty_selected(),
        "换分类后卡片必须回到未选中"
    );
    {
        use yeban_ui_test_port::{PointerButton, UiTestPort as _};
        live.refresh_tree(None).expect("打开空工程分类后重抓控件树");
        live.dispatch_pointer_down("startup-empty-project", 20.0, 20.0, PointerButton::Left)
            .expect("单击空工程卡必须可按下");
        live.dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
    }
    let ui = live.ui();
    assert!(
        ui.get_startup_empty_selected(),
        "单击空工程卡必须留下可见/可读选中态"
    );
    if let Ok(path) = std::env::var("YEBAN_722_SHOT") {
        live.refresh_tree(None).expect("截图前重抓控件树");
        let frame = live.window().capture().expect("抓选中态帧");
        std::fs::write(&path, yeban_ui_test_port::png::encode_rgb8(&frame))
            .unwrap_or_else(|error| panic!("写截图 {path} 失败: {error}"));
    }
    {
        use yeban_ui_test_port::{PointerButton, UiTestPort as _};
        live.dispatch_pointer_down("startup-confirm-button", 20.0, 18.0, PointerButton::Left)
            .expect("创建新工程按钮必须可按下");
        live.dispatch_pointer_up(PointerButton::Left)
            .expect("释放必须送达");
    }
    let ui = live.ui();
    assert!(
        !ui.get_startup_chooser_open(),
        "单击卡片再点确认后选择器必须关"
    );
    assert_eq!(undo.project().bpm, 84.0, "确认创建设置的速度必须落进新工程");

    // ---- 4d. 双击「空工程」卡仍直接创建（不回归） -------------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(0);
    ui.set_startup_tempo_text("90".into());
    {
        use yeban_ui_test_port::{PointerButton, UiTestPort as _};
        live.refresh_tree(None).expect("双击前重抓控件树");
        for _ in 0..2 {
            live.dispatch_pointer_down("startup-empty-project", 20.0, 20.0, PointerButton::Left)
                .expect("双击空工程卡必须可按下");
            live.dispatch_pointer_up(PointerButton::Left)
                .expect("释放必须送达");
        }
    }
    let ui = live.ui();
    assert!(
        !ui.get_startup_chooser_open(),
        "双击空工程卡必须直接创建并关窗"
    );
    assert_eq!(
        undo.project().bpm,
        90.0,
        "双击创建的工程必须用 Details 当前速度"
    );

    // ---- 4b. 越界/非有限速度必须响亮拒绝，不得静默钳值 -------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(0);
    let title_before_bad_speed = undo.project().title.clone();
    for bad in ["1000", "NaN", "inf"] {
        ui.set_startup_tempo_text(bad.into());
        ui.invoke_startup_new_project();
        assert!(
            ui.get_startup_chooser_open(),
            "速度 {bad} 必须留在 Details 页并报错，不得创建工程"
        );
        assert_eq!(
            undo.project().title,
            title_before_bad_speed,
            "速度 {bad} 被拒后当前工程必须一位没动"
        );
        assert!(
            !ui.get_module_status_succeeded(),
            "速度 {bad} 的失败回执必须标成失败"
        );
        let said = ui.get_module_status_text().to_string();
        assert!(
            said.contains("新工程没有创建") || said.contains("不是有限"),
            "速度 {bad} 必须在界面上响亮说明，实际「{said}」"
        );
    }

    // ---- 4e. T-FIX-1480：启动选择器键盘路径（焦点 / Tab / Enter / Esc）-----
    // 焦点读数从九枚 FocusScope.has-focus 推导；先钉“打开即进第一个动作”，
    // 再钉 Tab 八次闭环、Esc 只关面板不退进程、Enter 走默认确认。
    // 4b 把速度留在非法值，Enter 判据前先恢复出厂 120，否则创建会被详情校验
    // 明确拒绝（那是另一条判据，不该污染键盘确认路径）。
    ui.set_startup_tempo_text("120".into());
    host::open_startup_chooser(ui);
    assert_eq!(
        ui.get_startup_focused_control(),
        0,
        "启动选择器打开后焦点必须落在确认按钮（0）"
    );
    if let Ok(path) = std::env::var("YEBAN_1480_SHOT") {
        let frame = live.window().capture().expect("抓启动选择器焦点帧");
        std::fs::write(&path, yeban_ui_test_port::png::encode_rgb8(&frame))
            .unwrap_or_else(|error| panic!("写焦点截图 {path} 失败: {error}"));
    }
    // 方向键与 Tab 同一套轮转：Down = next、Up = previous，首格回环。
    live.window().key_press(slint::platform::Key::DownArrow);
    assert_eq!(
        ui.get_startup_focused_control(),
        1,
        "↑↓ 方向键必须能在面板内移动焦点"
    );
    live.window().key_press(slint::platform::Key::UpArrow);
    assert_eq!(ui.get_startup_focused_control(), 0, "Up 必须能回到上一格");
    for expected in 1..=8 {
        live.window().key_press(slint::platform::Key::Tab);
        assert_eq!(
            ui.get_startup_focused_control(),
            expected,
            "Tab 后焦点必须按视觉顺序到第 {expected} 格"
        );
    }
    live.window().key_press(slint::platform::Key::Tab);
    assert_eq!(
        ui.get_startup_focused_control(),
        0,
        "Tab 八次后必须闭环回到确认按钮"
    );

    // Esc：只关选择器、回到主界面；判据下一条语句仍能执行 = 进程没有退出。
    live.window().key_press(slint::platform::Key::Escape);
    assert!(
        !ui.get_startup_chooser_open(),
        "Esc 必须关闭选择器，而不是退出整个应用"
    );
    assert!(
        ui.get_shortcut_layer_focused(),
        "关闭选择器后焦点必须回到主界面快捷键层"
    );
    // T-FIX-1920：取消是中性用户决定。4b 刚留下过失败回执，取消后不得再显示
    // 「上一步操作没做成」，且背后已加载的演示工程必须可直接播放。
    let neutral = ui.get_module_status_text().to_string();
    assert!(
        !neutral.contains("没做成") && !neutral.contains("没有创建"),
        "取消选择器后状态栏必须中性，实际「{neutral}」"
    );
    assert!(
        ui.get_module_status_succeeded(),
        "取消是中性状态，状态标不得留在失败位"
    );
    // 本测试只装配启动选择器；`key-action` / `wire_transport` 由 main.rs 另接，
    // 所以这里只证明取消后面板让位、主界面播放入口在场可达（demo 可直接播放）。
    {
        use yeban_ui_test_port::inspect::find_by_accessible_id;
        assert!(
            find_by_accessible_id(ui, "transport-play-button").is_some(),
            "取消选择器后顶栏播放入口必须可达（新用户 demo 路径）"
        );
    }

    // Enter：重新打开后，焦点在确认按钮，直接 Enter 必须创建工程。
    host::open_startup_chooser(ui);
    assert_eq!(ui.get_startup_focused_control(), 0);
    live.window().key_press(slint::platform::Key::Return);
    assert!(
        !ui.get_startup_chooser_open(),
        "确认按钮聚焦时 Enter 必须创建工程并关窗"
    );
    assert!(
        ui.get_module_status_succeeded(),
        "纯键盘 Enter 创建后必须留下成功回执，不能只是把面板藏起来"
    );
    assert_eq!(
        undo.project().bpm,
        120.0,
        "Enter 必须走与「创建新工程」按钮同一条落点（速度 120 已落进工程）"
    );

    // ---- 5. 演示工程：文件型 demo 以未命名副本打开 -------------------------
    ui.set_startup_chooser_open(true);
    ui.invoke_startup_category_selected(2);
    // 扫描在后台跑（T-FIX-510）：这里没有事件循环，用判据钩子把结果搬进来。
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !yeban_app::host::poll_startup_demo_scan_for_test(ui) {
        assert!(
            std::time::Instant::now() < deadline,
            "后台演示扫描必须落地（骨架态不能一直挂着）"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let rows = ui.get_startup_rows();
    let filled = yeban_model::samples::filled_project();
    let demo_index = rows
        .iter()
        .position(|row| row.label.as_str() == filled.title.as_str())
        .expect("文件型演示行必须在演示分类里");
    ui.invoke_startup_entry_activated(demo_index as i32);
    assert!(!ui.get_startup_chooser_open(), "演示打开后选择器必须关");
    let demo_project = undo.project();
    assert_eq!(
        demo_project.tracks.len(),
        filled.tracks.len(),
        "演示打开的必须是文件里那份 filled 工程（轨道数对上）"
    );
    assert_eq!(
        yeban_app::settings::load().recent_projects.len(),
        3,
        "演示打开不得记进最近清单（3 条 = 模板副本首存记的 copy_path + 工程 B + 最近工程）"
    );
    assert_eq!(
        yeban_app::settings::load().recent_projects[0].path,
        std::fs::canonicalize(&copy_path).expect("副本已落盘"),
        "演示打开后首位仍是副本首存记的路径"
    );
}
