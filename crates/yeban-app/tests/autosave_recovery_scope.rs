//! T-FIX-2005436 / T-WIN-VAL-20261204-154：恢复提示只认**本工程**的草稿，
//! 且 Discard 必须关闭提示并隔离草稿。
//!
//! 修前两个缺口：
//! 1. 同目录别的工程的 `.yeban.autosave` 只进 `foreign` 报告，却仍让
//!    `recovery-prompt-open=true` —— 重开工程被一个「不属于本工程」的提示挡住。
//! 2. Discard 的处置结果没有正面判据；用户点击后提示是否真的关闭、草稿是否
//!    被移出候选没有机械覆盖。

#![allow(unused)]
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::YebanProjectV1;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::render::Tier1Window;

const NOW_MS: u64 = 1_760_000_000_000;
const WINDOW: Size = Size::new(1440, 900);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-recovery-scope-{tag}-{}-{}",
            std::process::id(),
            yeban_model::ids::EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn draft_bytes(tag: &str) -> Vec<u8> {
    yeban_model::container::write_project_container(
        &yeban_model::samples::filled_project(),
        tag.as_bytes(),
        &BTreeMap::new(),
    )
    .expect("构造合法草稿容器")
}

fn recovery_count(ui: &MainWindow) -> usize {
    ui.get_recovery_paths().iter().count()
}

#[test]
fn foreign_draft_does_not_open_prompt_and_discard_closes_it() {
    let _tier1 = Tier1Window::install(WINDOW).expect("装 Tier-1 无头平台");
    let scratch = Scratch::new("scope");
    let project_path = scratch.path("song.yeban");
    let own_draft = yeban_app::autosave::draft_path(&project_path);
    let foreign_draft = scratch.path("other.yeban.autosave");

    // ① 同目录只有**别家**草稿：不得打开恢复提示，也不得进本工程候选。
    std::fs::write(&foreign_draft, draft_bytes("other-history")).expect("写别家草稿");
    let project = YebanProjectV1::default();
    let view = ViewState::from_project(&project).expect("空工程投影");
    let scene = DemoScene::from_view(&view);
    let ui = host::build_main_window(&view, &scene).expect("生产窗口");
    let undo = Rc::new(UndoPort::new(
        UndoSession::open("<recovery-scope>", "yeban-app", project, NOW_MS).expect("撤销会话"),
    ));

    host::wire_autosave_and_recovery(&ui, &undo, None, 0);
    host::retarget_autosave_target(&ui, &project_path);

    assert!(
        !ui.get_recovery_prompt_open(),
        "别家 .autosave 不得打开恢复提示（否则重开被别人的草稿挡住）"
    );
    assert_eq!(recovery_count(&ui), 0, "别家草稿不得进本工程恢复候选");
    assert!(foreign_draft.exists(), "sweep/提示只读：别家草稿不许被删");

    // ② 本工程草稿出现：提示打开、候选恰好一份。
    std::fs::write(&own_draft, draft_bytes("own-history")).expect("写本工程草稿");
    host::retarget_autosave_target(&ui, &project_path);
    assert!(ui.get_recovery_prompt_open(), "本工程草稿必须提示");
    assert_eq!(recovery_count(&ui), 1, "候选只认本工程那一份");

    // ③ Discard：提示必须关闭、候选清空、草稿被隔离（原位不再有）。
    ui.invoke_recovery_discard(-1);
    assert!(
        !ui.get_recovery_prompt_open(),
        "Discard 之后恢复提示必须关闭"
    );
    assert_eq!(recovery_count(&ui), 0, "Discard 后候选必须清空");
    assert!(
        !own_draft.exists(),
        "Discard 必须把本工程草稿移出原位（隔离）"
    );
    let quarantined = scratch.path("song.yeban.autosave.corrupt").exists()
        || std::fs::read_dir(&scratch.dir)
            .expect("读目录")
            .flatten()
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("song.yeban.autosave.corrupt")
            });
    assert!(quarantined, "Discard 必须留下可追溯的隔离文件");
}
