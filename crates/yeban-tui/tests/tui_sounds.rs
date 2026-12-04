//! T-FIX-1531 判据：TUI 音源库管理面。
//!
//! 覆盖四条产品口径：
//! 1. 列表与 `scan_installed` 同源；
//! 2. 本地归档安装 / 确认卸载会即时改变列表；
//! 3. 在线下载失败响亮报错，且用户库与临时区不留半成品；
//! 4. 缺音源工程打开时引导视图可见（标题 + 轨道/路径行）。

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use yeban_app::save::save_archive_file;
use yeban_app::sound_library::{self, CatalogPack, SoundRoots};
use yeban_model::container::ProjectArchive;
use yeban_model::{SamplerBinding, YebanProjectV1};
use yeban_tui::app::{App, ListView};
use yeban_tui::sound::SoundRow;

const MISSING_SFZ: &str = "assets/samples/freepats-drawbar-organ/DrawbarOrganEmulation-SFZ-20190712/DrawbarOrganEmulation-20190712.sfz";

struct Scratch {
    dir: PathBuf,
    roots: SoundRoots,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-tui-sounds-{}-{tag}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        let _ = fs::remove_dir_all(&dir);
        let library_root = dir.join("library");
        let builtin_root = dir.join("builtin");
        fs::create_dir_all(&library_root).expect("建用户库");
        fs::create_dir_all(builtin_root.join("pack-a")).expect("建内置目录");
        fs::write(builtin_root.join("pack-a").join("a.sfz"), b"<group>").expect("写内置 sfz");
        Self {
            dir,
            roots: SoundRoots {
                library_root,
                builtin_root,
            },
        }
    }

    fn archive(&self, name: &str) -> PathBuf {
        let path = self.dir.join(format!("{name}.zip"));
        let file = File::create(&path).expect("建 zip");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer
            .start_file("TestPack/instrument.sfz", options)
            .expect("写 sfz 条目");
        writer.write_all(b"<group>").expect("写 sfz");
        writer
            .start_file("TestPack/samples/a.wav", options)
            .expect("写 wav 条目");
        writer.write_all(&[7u8; 2048]).expect("写 wav");
        writer.finish().expect("收尾 zip");
        path
    }

    fn pack(&self, id: &str, archive: &Path) -> CatalogPack {
        CatalogPack {
            id: id.to_owned(),
            name: format!("测试包 {id}"),
            description: "判据夹具".to_owned(),
            version: "1.0.0".to_owned(),
            size_bytes: fs::metadata(archive).expect("读 zip 大小").len(),
            sha256: String::new(),
            url: "https://example.invalid/test-pack.zip".to_owned(),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn app_with_roots(scratch: &Scratch) -> App {
    let mut app = App::with_demo().expect("演示工程");
    app.set_sound_roots(scratch.roots.clone());
    app
}

fn missing_project() -> YebanProjectV1 {
    let mut project = yeban_model::samples::project_with_notes(64);
    let mut bound = 0;
    for track in project.tracks.values_mut() {
        if track.kind == yeban_model::TrackKind::Master {
            continue;
        }
        track.sampler = Some(SamplerBinding {
            note_octave_override: None,
            path: MISSING_SFZ.to_owned(),
        });
        bound += 1;
    }
    assert!(bound > 0, "夹具必须至少绑定一条轨");
    project
}

fn compact(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn render_text(app: &mut App) -> String {
    let backend = TestBackend::new(140, 40);
    let mut terminal = Terminal::new(backend).expect("终端");
    terminal
        .draw(|frame| yeban_tui::ui::draw(frame, app))
        .expect("画帧");
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

#[test]
fn list_matches_scan_and_install_delete_updates_rows() {
    let scratch = Scratch::new("rows");
    let archive = scratch.archive("test-pack");
    let pack = scratch.pack("test-pack", &archive);
    let mut app = app_with_roots(&scratch);
    app.sound_panel_mut()
        .seed_catalog_for_test(vec![pack.clone()]);
    app.open_sound_library(false);

    let scanned = sound_library::scan_installed(&scratch.roots);
    assert_eq!(
        app.sound_panel().installed(),
        scanned,
        "面板已装列表必须与 scan_installed 逐条相同"
    );
    assert!(
        app.sound_panel().rows().iter().any(
            |row| matches!(row, SoundRow::Installed(library) if library.id == "builtin:pack-a")
        ),
        "内置音源必须在第一屏列出"
    );

    let installed = app
        .sound_panel_mut()
        .install_archive("test-pack", &archive)
        .expect("校验全对的本地归档必须装上");
    assert_eq!(installed.id, "user:test-pack");
    assert!(
        app.sound_panel()
            .installed()
            .iter()
            .any(|library| library.id == installed.id)
    );
    assert!(
        !app.sound_panel()
            .rows()
            .iter()
            .any(|row| matches!(row, SoundRow::Catalog(pack) if pack.id == "test-pack")),
        "装好后的包不能再以可下载行重复出现"
    );

    app.sound_panel_mut().request_delete("user:test-pack");
    assert_eq!(app.sound_panel().pending_delete(), Some("user:test-pack"));
    app.sound_panel_mut()
        .confirm_delete()
        .expect("确认后必须删掉");
    assert!(
        !app.sound_panel()
            .installed()
            .iter()
            .any(|library| library.id == "user:test-pack"),
        "卸载后已装列表必须少这一条"
    );
    assert!(
        app.sound_panel()
            .rows()
            .iter()
            .any(|row| matches!(row, SoundRow::Catalog(pack) if pack.id == "test-pack")),
        "卸载后目录包重新可下载"
    );
}

#[test]
fn download_failure_is_loud_and_leaves_no_half_product() {
    let scratch = Scratch::new("fail");
    let mut app = app_with_roots(&scratch);
    let fail = CatalogPack {
        id: "fail-pack".to_owned(),
        name: "失败包".to_owned(),
        description: "判据".to_owned(),
        version: "1.0.0".to_owned(),
        size_bytes: 4096,
        sha256: String::new(),
        url: "https://127.0.0.1:1/never.zip".to_owned(),
    };
    app.sound_panel_mut().seed_catalog_for_test(vec![fail]);
    app.open_sound_library(false);
    app.sound_panel_mut().install_id("fail-pack");
    assert!(
        app.sound_panel().is_downloading(),
        "安装必须马上进入可见下载态"
    );
    let messages = app
        .sound_panel_mut()
        .wait_for_job(std::time::Duration::from_secs(10));
    assert!(
        !messages.is_empty() || app.sound_panel().status().contains("安装失败"),
        "下载失败必须写进事件/状态，不能静默：{}",
        app.sound_panel().status()
    );
    let status = app.sound_panel().status().to_owned();
    assert!(status.contains("安装失败"), "失败状态必须点名：{status}");
    let user_dir = scratch.roots.library_root.join("fail-pack");
    assert!(!user_dir.exists(), "失败包不许落进用户库");
    let staging = scratch
        .roots
        .library_root
        .join(sound_library::STAGING_DIR_NAME);
    if staging.exists() {
        let leftovers: Vec<_> = fs::read_dir(&staging)
            .expect("读临时区")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            leftovers.is_empty(),
            "失败后临时区不许留半成品：{leftovers:?}"
        );
    }
}

#[test]
fn missing_project_opening_opens_the_guidance_view() {
    let scratch = Scratch::new("open");
    let project = missing_project();
    let path = scratch.dir.join("missing.yeban");
    let archive = ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    save_archive_file(&archive, &path).expect("写缺音源容器");

    let mut app = App::open_file(&path).expect("缺音源工程必须仍能打开");
    assert!(
        matches!(app.list_view, Some(ListView::Sounds)),
        "打开后必须自动进音源引导"
    );
    assert!(
        !app.sound_panel().missing().is_empty(),
        "缺音源识别不能为空：{:?}",
        app.sound_panel().missing()
    );
    assert!(
        app.log.iter().any(|line| line.contains("缺音源引导")),
        "日志必须有缺音源引导，实得：{:?}",
        app.log
    );
    let text = render_text(&mut app);
    let compact_text = compact(&text);
    assert!(
        compact_text.contains("缺音源引导"),
        "界面标题必须可见：\n{text}"
    );
    let track = app.sound_panel().missing()[0].track_name.clone();
    assert!(
        compact_text.contains(&compact(&track)),
        "界面必须点名缺音源的轨：{track}\n{text}"
    );
}

#[test]
fn sound_library_rows_are_visible_before_and_after_install() {
    let scratch = Scratch::new("visible");
    let archive = scratch.archive("visible-pack");
    let pack = scratch.pack("visible-pack", &archive);
    let mut app = app_with_roots(&scratch);
    app.sound_panel_mut().seed_catalog_for_test(vec![pack]);
    app.open_sound_library(false);
    let before = render_text(&mut app);
    let before_compact = compact(&before);
    assert!(
        before_compact.contains("音源库"),
        "音源库标题必须可见：\n{before}"
    );
    assert!(
        before_compact.contains("内置"),
        "内置音源行必须可见：\n{before}"
    );
    assert!(
        before_compact.contains("可下"),
        "可下载行必须可见：\n{before}"
    );
    assert!(before_compact.contains("KiB"), "大小必须显示：\n{before}");

    app.sound_panel_mut()
        .install_archive("visible-pack", &archive)
        .expect("装包");
    let after = render_text(&mut app);
    let after_compact = compact(&after);
    assert!(
        after_compact.contains("已装"),
        "安装后已装行必须可见：\n{after}"
    );
    assert!(
        !after_compact.contains("可下测试包visible-pack"),
        "装好后不能再显示可下载行：\n{after}"
    );
}
