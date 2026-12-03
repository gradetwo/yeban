//! T-FIX-2005006：demo 工程打开前**自动补齐所用音源**。
//!
//! 判据分三层，每层都要能独立变红：
//! ① **纯逻辑**（`demo_sounds`）：只挑「清单里有下载地址、且本机没装」的包，
//!    按赛道顺序去重；已装的包不再下一次；进度行不编百分比。
//! ② **真文件系统**（`builtin_sounds::is_installed` + 临时库根）：装上（写了包
//!    标记）之后计划当场变空 —— 这一条**不靠字符串存在**，走的是真实目录判定。
//! ③ **接线红对照**（源码级）：宿主 / 对话框 / `app.slint` / 注册表四处必须同时
//!    具备「预检 → 面板 → 后台下载 → 排空 → 打开」；摘掉任一处必须当场点名。

use std::path::{Path, PathBuf};

use yeban_app::builtin_sounds::{self, BuiltinSound};
use yeban_app::demo_sounds::{self, NeededPack};
use yeban_app::elements::{ElementKind, ElementRegistry};
use yeban_app::missing_sounds::{Kind, MissingSound};
use yeban_app::sound_library::{PACK_MARKER_FILE, SoundRoots};

fn sound(id: &str, name: &str, release_bytes: u64) -> BuiltinSound {
    BuiltinSound {
        id: id.to_owned(),
        name: name.to_owned(),
        category: "Keys".to_owned(),
        license: "CC0-1.0".to_owned(),
        author: String::new(),
        repo: "owner/repo".to_owned(),
        pin: "a".repeat(40),
        source_url: String::new(),
        total_bytes: release_bytes.saturating_mul(2),
        file_count: 12,
        bundled: false,
        sfz: "Programs/main.sfz".to_owned(),
        archive_override: String::new(),
        release_zip: String::new(),
        release_sha256: String::new(),
        release_bytes,
    }
}

fn missing(pack: Option<(&str, &str)>, track_name: &str) -> MissingSound {
    MissingSound {
        track_index: 0,
        track_name: track_name.to_owned(),
        path: pack
            .map(|(id, _)| format!("assets/samples/{id}/Programs/main.sfz"))
            .unwrap_or_else(|| "C:/mine/main.sfz".to_owned()),
        missing_samples: Vec::new(),
        pack_id: pack.map(|(id, _)| id.to_owned()),
        pack_name: pack.map(|(_, name)| name.to_owned()),
        kind: Kind::Keys,
        suggestions: Vec::new(),
    }
}

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "yeban-t2005006-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&root).expect("建临时库根");
        Self { root }
    }

    fn roots(&self) -> SoundRoots {
        SoundRoots {
            library_root: self.root.clone(),
            builtin_root: self.root.join("builtin"),
        }
    }

    fn install(&self, roots: &SoundRoots, id: &str) {
        let dir = root_of(roots).join(id);
        std::fs::create_dir_all(&dir).expect("建包目录");
        std::fs::write(dir.join(PACK_MARKER_FILE), "{}").expect("写包标记");
    }
}

fn root_of(roots: &SoundRoots) -> &Path {
    &roots.library_root
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// ① 计划只收「可下载 + 未安装」的包，并保序去重。
#[test]
fn plan_filters_and_dedupes_against_a_real_library_root() {
    let scratch = Scratch::new();
    let roots = scratch.roots();
    scratch.install(&roots, "installed");

    let catalog = vec![
        sound("piano", "Grand", 64 * 1024 * 1024),
        sound("bass", "Bass", 0),
        sound("installed", "Installed", 8 * 1024 * 1024),
        {
            // 没有下载地址：repo 为空、override 为空 ⇒ 不可装。
            let mut broken = sound("broken", "Broken", 1);
            broken.repo = String::new();
            broken.pin = String::new();
            broken
        },
    ];
    let items = vec![
        missing(Some(("bass", "Bass")), "Bass"),
        missing(Some(("piano", "Grand")), "Piano"),
        missing(Some(("piano", "Grand")), "Piano 2"),
        missing(Some(("installed", "Installed")), "Piano 3"),
        missing(Some(("broken", "Broken")), "Broken"),
        missing(None, "我的自定义音源"),
    ];
    let plan: Vec<NeededPack> = demo_sounds::plan_from_missing(&items, &catalog, |id| {
        builtin_sounds::is_installed(&roots, id)
    });
    assert_eq!(
        plan.iter().map(|pack| pack.id.as_str()).collect::<Vec<_>>(),
        vec!["bass", "piano"],
        "只下可下载且未安装的包，顺序按赛道先后，同包只一次"
    );
    // 体积口径：只认归档字节；未登记的包写 0（界面只报已下字节，⛔ 不拿解包总量冒充）。
    assert_eq!(plan[0].bytes, 0, "Bass 未登记归档大小 ⇒ 0（不是解包总量）");
    assert_eq!(plan[1].bytes, 64 * 1024 * 1024);
}

/// ② 装好之后再算，计划当场变空（真目录判定，不用字符串代表「已装」）。
#[test]
fn installing_the_pack_empties_the_plan() {
    let scratch = Scratch::new();
    let roots = scratch.roots();
    let catalog = vec![sound("piano", "Grand", 1024)];
    let items = vec![missing(Some(("piano", "Grand")), "Piano")];
    let before = demo_sounds::plan_from_missing(&items, &catalog, |id| {
        builtin_sounds::is_installed(&roots, id)
    });
    assert_eq!(before.len(), 1, "没装时必须有计划");
    scratch.install(&roots, "piano");
    let after = demo_sounds::plan_from_missing(&items, &catalog, |id| {
        builtin_sounds::is_installed(&roots, id)
    });
    assert!(after.is_empty(), "写完包标记后不该再下一次");
}

/// 真清单：读仓内 8.7 MB 的 `assets/samples/manifest.json`，确认真实清单里
/// 可下载的包确实能进计划（id / 体积 / 可装三件事都来自真实数据）。默认忽略
/// （解析要几十秒），需要证据时用 `cargo test --test demo_sound_autodownload
/// -- --ignored` 单跑。
#[test]
#[ignore = "读取 8.7 MB 内置音源清单；手动运行时用 --ignored"]
fn real_manifest_pack_enters_the_plan_while_uninstalled() {
    let catalog = builtin_sounds::load_builtin_sounds().expect("仓内清单必须能读");
    let first = catalog
        .iter()
        .find(|sound| sound.installable())
        .expect("清单里至少要有一件可下载的音源");
    println!(
        "real manifest: packs={} first={} name={:?} release_bytes={} total_bytes={}",
        catalog.len(),
        first.id,
        first.name,
        first.release_bytes,
        first.total_bytes
    );
    let scratch = Scratch::new();
    let roots = scratch.roots();
    let id = first.id.clone();
    let name = first.name.clone();
    let items = vec![missing(Some((id.as_str(), name.as_str())), "真实包")];
    let plan = demo_sounds::plan_from_missing(&items, &catalog, |pack| {
        builtin_sounds::is_installed(&roots, pack)
    });
    assert_eq!(plan.len(), 1, "真实清单里的可下载包必须进计划");
    assert_eq!(plan[0].id, id);
    assert_eq!(plan[0].bytes, first.release_bytes, "体积口径优先归档字节");
}

/// 进度行：报「第几件 / 共几件 / 包名 / 已下字节」，总量未知不编百分比。
#[test]
fn progress_line_reports_pack_index_and_never_fabricates_percent() {
    let text =
        demo_sounds::progress_text(yeban_app::cli::Language::ZhCn, 2, 3, "Grand", 4096, None);
    assert!(text.contains("2/3"), "必须报第几件，实际 {text:?}");
    assert!(text.contains("Grand"));
    assert!(!text.contains('%'), "总量未知不得写百分号，实际 {text:?}");
    let with_total = demo_sounds::progress_text(
        yeban_app::cli::Language::ZhCn,
        1,
        1,
        "Bass",
        4096,
        Some(8192),
    );
    assert!(with_total.contains("4.0 KiB") && with_total.contains("8.0 KiB"));
}

/// ③ 接线：四个文件都可寻址、可取消、可重试，且预检真的挡在打开之前。
const REQUIRED_WIRING: [(&str, &str); 12] = [
    ("src/host.rs", "fn open_demo_with_sound_precheck("),
    ("src/host.rs", "fn apply_demo_sound_event("),
    ("src/host.rs", "ui.on_startup_demo_sound_drain_requested("),
    ("src/host.rs", "ui.on_startup_demo_sound_cancel(move ||"),
    ("src/host.rs", "ui.on_startup_demo_sound_retry(move ||"),
    ("src/host.rs", "ui.on_startup_demo_sound_manual(move ||"),
    ("src/host.rs", "download_builtin_controlled("),
    (
        "ui/dialogs/startup_chooser.slint",
        "callback demo-sound-drain-requested();",
    ),
    (
        "ui/dialogs/startup_chooser.slint",
        "accessible-id: \"startup-demo-sound-panel\"",
    ),
    (
        "ui/dialogs/startup_chooser.slint",
        "callback demo-sound-cancel();",
    ),
    (
        "ui/app.slint",
        "callback startup-demo-sound-drain-requested();",
    ),
    ("src/elements.rs", "\"startup-demo-sound-retry-button\""),
];

fn sources() -> Vec<(&'static str, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    vec![
        (
            "src/host.rs",
            std::fs::read_to_string(root.join("src/host.rs")).expect("读 host.rs"),
        ),
        (
            "ui/dialogs/startup_chooser.slint",
            std::fs::read_to_string(root.join("ui/dialogs/startup_chooser.slint"))
                .expect("读 chooser.slint"),
        ),
        (
            "ui/app.slint",
            std::fs::read_to_string(root.join("ui/app.slint")).expect("读 app.slint"),
        ),
        (
            "src/elements.rs",
            std::fs::read_to_string(root.join("src/elements.rs")).expect("读 elements.rs"),
        ),
    ]
}

fn missing_wiring(sources: &[(&str, String)]) -> Vec<String> {
    REQUIRED_WIRING
        .iter()
        .filter(|(file, needle)| {
            sources
                .iter()
                .find(|(name, _)| name == file)
                .is_none_or(|(_, text)| !text.contains(needle))
        })
        .map(|(file, needle)| format!("{file}: 缺少 {needle}"))
        .collect()
}

#[test]
fn wiring_is_complete_and_has_red_contrast() {
    let src = sources();
    let missing = missing_wiring(&src);
    assert!(missing.is_empty(), "音源补装接线不全: {missing:?}");

    // demo 打开只允许经由预检（内置与文件型两个分支都走它）。
    let host = &src[0].1;
    assert!(
        host.contains("open_demo_with_sound_precheck(\n                                &ui,"),
        "内置 demo 分支必须走预检"
    );
    let precheck_calls = host.matches("open_demo_with_sound_precheck(").count();
    assert_eq!(
        precheck_calls, 3,
        "预检必须有定义 + 两个 demo 分支各一次，实际 {precheck_calls} 次"
    );

    // 红对照：摘掉 cancel 回调后判据必须点名它。
    let mut mutated = src.clone();
    mutated[0].1 = mutated[0].1.replace(
        "ui.on_startup_demo_sound_cancel(move ||",
        "REMOVED-BY-MUTATION",
    );
    let red = missing_wiring(&mutated);
    assert!(
        red.iter().any(|item| item.contains("demo_sound_cancel")),
        "变异后判据必须红在点名的缺口上，实际 {red:?}"
    );
}

/// 注册表：面板与三个按钮都可寻址（读屏 / 自动化看得到）。
#[test]
fn panel_and_buttons_are_registered() {
    let registry: ElementRegistry = ElementRegistry::demo();
    let expected = [
        ("startup-demo-sound-panel", ElementKind::Text),
        (
            "startup-demo-sound-progress",
            ElementKind::ProgressIndicator,
        ),
        ("startup-demo-sound-error", ElementKind::Text),
        ("startup-demo-sound-cancel-button", ElementKind::Button),
        ("startup-demo-sound-retry-button", ElementKind::Button),
        ("startup-demo-sound-manual-button", ElementKind::Button),
    ];
    for (id, kind) in expected {
        let meta = registry
            .get(id)
            .unwrap_or_else(|| panic!("元素注册表必须登记 {id}"));
        assert_eq!(meta.kind, kind, "{id} 的类型必须与 .slint 的 role 一致");
        assert_eq!(
            meta.component, "dialogs/startup_chooser.slint",
            "{id} 的来源文件必须与 .slint 一侧一致"
        );
        assert!(!meta.label.trim().is_empty(), "{id} 必须有可读标签");
    }
}

/// 九语：面板三句必须每份词表都有非空译文（en-US 由 i18n_coverage 精确对账）。
#[test]
fn panel_msgids_are_translated_in_every_locale() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("translations");
    let locales = [
        "en-US", "fr-FR", "es-ES", "pt-BR", "ja-JP", "ko-KR", "ru-RU", "de-DE",
    ];
    let needed = [
        "正在准备演示所需音源",
        "这首 demo 需要的音源不在本机，正在自动下载；完成后工程会自动打开。",
        "手动选择音源",
    ];
    for locale in locales {
        let po =
            std::fs::read_to_string(root.join(locale).join("LC_MESSAGES").join("yeban-app.po"))
                .unwrap_or_else(|error| panic!("读 {locale} 词表失败: {error}"));
        for msgid in needed {
            let needle = format!("msgid \"{msgid}\"");
            let at = po
                .find(&needle)
                .unwrap_or_else(|| panic!("{locale} 词表缺 msgid {msgid:?}"));
            let rest = &po[at + needle.len()..];
            let translated = rest
                .lines()
                .skip(1)
                .take_while(|line| !line.trim().is_empty())
                .any(|line| {
                    line.strip_prefix("msgstr \"")
                        .is_some_and(|text| !text.trim_end_matches('"').trim().is_empty())
                });
            assert!(translated, "{locale} 的 {msgid:?} msgstr 为空");
        }
    }
}
