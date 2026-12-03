//! T-FIX-2003037：GUI「装载 SFZ」必须在成功臂前检查 `sample=` 样本字节。
//!
//! 同一份夹具先缺样本、再补齐：缺样本时回执必须 `outcome=error`，带前 N 条路径、
//! 总数和下一步；补齐后回执必须恢复 `outcome=ok` / `wired_to_export=yes`，
//! 且不再出现缺样本字段。

use std::path::PathBuf;
use std::rc::Rc;

use yeban_app::host::{self, ModulePaths};
use yeban_app::scene::DemoScene;
use yeban_model::ids::EntityId;
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "yeban-gui-missing-samples-{}-{}",
            std::process::id(),
            EntityId::new().to_canonical_string()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn write_sample(path: &std::path::Path) {
    let buffer = PcmBuffer::Int16(vec![1_000; 4_800]);
    let format = PcmFormat::integer(1, 48_000, 16);
    write_plain_wav(path, &format, &buffer).expect("写夹具 WAV");
}

#[test]
fn gui_load_sfz_gates_on_sample_bytes_and_keeps_the_success_receipt() {
    let scratch = Scratch::new();
    let sfz = scratch.dir.join("missing.sfz");
    let mut body = String::new();
    for index in 1..=6 {
        body.push_str(&format!(
            "<region> sample=tone{index}.wav lokey=60 hikey=60 pitch_keycenter=60\n"
        ));
    }
    std::fs::write(&sfz, body).expect("写夹具 SFZ");

    let project = yeban_app::bridge::demo_project();
    let view = yeban_app::bridge::ViewState::from_project(&project).expect("投影");
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(Size::new(1200, 700), Permission::Interactive, None, || {
        host::build_main_window_with_console_tab(&view, &scene, 0)
    })
    .expect("Tier-1 平台");
    let ui = live.ui();

    host::wire_module_actions_with(
        ui,
        None,
        ModulePaths {
            load_sfz: sfz.clone(),
            ..ModulePaths::default()
        },
        Rc::new(yeban_app::file_picker::NoPicker),
    );

    // ── 缺样本：不得报成功 ────────────────────────────────────────────────
    ui.invoke_load_sfz();
    // 当前 main 的 GUI 装载走后台线程；Tier-1 无事件循环，需显式 join + drain。
    assert!(
        host::wait_for_pending_load_sfz(),
        "必须 join 到装载工作线程"
    );
    assert!(host::drain_pending_load_sfz(ui), "必须排空装载结果");
    let missing_receipt = ui.get_module_status().to_string();
    assert!(
        !ui.get_module_status_succeeded(),
        "缺样本不得报成功；回执：{missing_receipt}"
    );
    assert!(
        missing_receipt.contains("outcome=error"),
        "缺样本必须走失败臂；回执：{missing_receipt}"
    );
    assert!(
        missing_receipt.contains("error=sfz-missing-samples"),
        "缺样本要用稳定错误码；回执：{missing_receipt}"
    );
    assert!(
        missing_receipt.contains("missing_samples=6"),
        "缺样本总数必须可见（⛔ 不是只报展开的前 5 条）；回执：{missing_receipt}"
    );
    assert!(
        missing_receipt.contains(
            "missing_sample_files=\"tone1.wav, tone2.wav, tone3.wav, tone4.wav, tone5.wav\""
        ),
        "缺失路径前 5 条必须可见；回执：{missing_receipt}"
    );
    assert!(
        missing_receipt.contains("next=\"下载采样库 / 修正 sample= 路径 / 更换音源\""),
        "下一步必须可见；回执：{missing_receipt}"
    );
    assert!(
        !missing_receipt.contains("outcome=ok"),
        "缺样本回执里不得出现 outcome=ok；回执：{missing_receipt}"
    );

    // ── 补齐样本：旧成功回执保持不变 ──────────────────────────────────────
    for index in 1..=6 {
        write_sample(&scratch.dir.join(format!("tone{index}.wav")));
    }
    ui.invoke_load_sfz();
    // 当前 main 的 GUI 装载走后台线程；Tier-1 无事件循环，需显式 join + drain。
    assert!(
        host::wait_for_pending_load_sfz(),
        "必须 join 到装载工作线程"
    );
    assert!(host::drain_pending_load_sfz(ui), "必须排空装载结果");
    let success_receipt = ui.get_module_status().to_string();
    assert!(
        ui.get_module_status_succeeded(),
        "样本齐全必须恢复成功；回执：{success_receipt}"
    );
    assert!(
        success_receipt.contains("outcome=ok"),
        "样本齐全仍要走成功臂；回执：{success_receipt}"
    );
    assert!(
        success_receipt.contains("wired_to_export=yes"),
        "成功臂仍须接线到导出；回执：{success_receipt}"
    );
    assert!(
        !success_receipt.contains("missing_samples="),
        "样本齐全时不得多出缺样本字段；回执：{success_receipt}"
    );
}
