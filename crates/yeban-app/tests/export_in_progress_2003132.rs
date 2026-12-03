//! T-FIX-2004932 判据：**WAV 导出在途进度 ticker**（纯源码 + 文案判据，不建窗）。
//!
//! ## 前提（本单是 T-FIX-2003132 的返工重做，分半核查，live tip c9ac8b07）
//!
//! - MIDI 一半**已在 main**（T-FIX-2003920，b018cb221）：`midi_progress_start_message`
//!   九语文案与原补丁逐字相同，`report_midi_export_progress` 在 spawn 前同步写
//!   `outcome=in-progress:stage=serializing:path=…`，另有在途标志 + 工作线程，
//!   已超出原补丁范围。本单**不重做** MIDI 一半，只钉住它仍在位。
//! - WAV 一半**仍缺**：`wav_progress_elapsed_message` / `spawn_wav_progress_ticker`
//!   全仓 0 命中；WAV worker 25–30 秒渲染期间只有 spawn 前一条 start marker，
//!   全程零 in-progress 刷新（T-FIX-2002377 的缺口仍在）。本单只重做这一半。
//! - 对照：stems 有 `report_stems_progress(done/total)` 且在 worker 渲染期被回调。
//!
//! ## 修法（本判据钉住）
//!
//! 1. WAV：worker 内起 ticker，每 2 秒刷人话行带"已进行 N 秒"，渲染后 stop + join，
//!    ⛔ 不碰结构化回执与终局写点。
//! 2. 九语文案：`wav_progress_elapsed_message` 含 `{}` 秒数占位符；
//!    `midi_progress_start_message`（已在 main）仍在位且点名 MIDI。
//! 3. MIDI 一半仍在位：`report_midi_export_progress` 在 worker spawn 前同步调用，
//!    其回执含 `outcome=in-progress` 与 `stage=serializing`。
//!
//! ## 红 → 绿
//!
//! 修复前 `host.rs` 无 `wav_progress_elapsed_message` / `spawn_wav_progress_ticker`，
//! ①② 全红；修复后全绿。③ 在修复前已绿（MIDI 一半已落地），钉住不回归。

#![allow(unused)]

use yeban_app::cli::Language;
use yeban_app::host;

const HOST: &str = include_str!("../src/host.rs");

/// ① WAV 渲染期 ticker：spawn 在渲染前、stop+join 在渲染后（红：修复前无 ticker）。
#[test]
fn wav_render_has_elapsed_ticker_around_render_call() {
    assert!(
        HOST.contains("fn spawn_wav_progress_ticker("),
        "缺少 WAV 渲染期进度 ticker（T-FIX-2004932 新增）"
    );
    let ticker_spawn = HOST
        .find("let progress_ticker = spawn_wav_progress_ticker(")
        .expect("worker 内必须启动进度 ticker");
    let render_call = HOST
        .find("crate::export_wav::export_wav_with_sfz_file_and_assets_under_cancellable(")
        .expect("仍应调用 WAV 渲染器");
    let stop_at = HOST
        .find("progress_stop.store(true")
        .expect("渲染后必须停 ticker");
    let join_at = HOST
        .find("progress_ticker.join()")
        .expect("渲染后必须 join ticker 再投递终局");
    assert!(
        ticker_spawn < render_call && render_call < stop_at && stop_at < join_at,
        "ticker 必须在渲染前启动、渲染后先 stop 再 join（保证终局人话行不被覆盖）"
    );
}

/// ② 九语人话文案齐全且非空：WAV 耗时行含占位符 `{}`，MIDI 起始行点名 MIDI。
#[test]
fn progress_messages_cover_all_nine_languages() {
    let langs = [
        Language::ZhCn,
        Language::EnUs,
        Language::FrFr,
        Language::EsEs,
        Language::PtBr,
        Language::JaJp,
        Language::KoKr,
        Language::RuRu,
        Language::DeDe,
    ];
    for lang in langs {
        let midi = host::midi_progress_start_message(lang);
        assert!(!midi.is_empty(), "{lang:?} MIDI 在途文案不得为空");
        assert!(
            midi.contains("MIDI"),
            "{lang:?} MIDI 在途文案应含 MIDI：{midi}"
        );
        let elapsed = host::wav_progress_elapsed_message(lang);
        assert!(!elapsed.is_empty(), "{lang:?} WAV 耗时文案不得为空");
        assert!(
            elapsed.contains("{}"),
            "{lang:?} WAV 耗时文案应含秒数占位符 {{}}：{elapsed}"
        );
    }
}

/// ③ MIDI 一半已落地不回归：在途写点在 worker spawn 前同步调用，回执带 in-progress 阶段。
#[test]
fn midi_in_progress_write_still_in_place_before_worker_spawn() {
    let call_site = HOST
        .find("report_midi_export_progress(&ui, &target);")
        .expect("MIDI 在途写点 report_midi_export_progress 必须在位（T-FIX-2003920 已落地）");
    // 从写点往后找最近的 worker spawn（即 MIDI 的那一处；全文件第一个 spawn 是 WAV 的）。
    let tail = &HOST[call_site..];
    let spawn_rel = tail
        .find("let worker = std::thread::spawn(move || {")
        .expect("仍应有 worker spawn");
    let spawn_site = call_site + spawn_rel;
    // 该 spawn 是 MIDI 的：其后应出现 MIDI 导出器调用。注意全文件第一次出现
    // export_project_to_file_with_policy 在 :21170，是另一条更早的导出路径，
    // 不能用 HOST.find（会落在写点之前）；必须从 spawn 往后找。
    let midi_call = HOST[spawn_site..]
        .find("crate::export_midi::export_project_to_file_with_policy(")
        .map(|rel| spawn_site + rel)
        .expect("仍应调用 MIDI 导出器");
    assert!(
        call_site < spawn_site && spawn_site < midi_call,
        "MIDI 在途写点必须在 worker spawn 之前（否则长曲目序列化期间界面静默）"
    );
    let receipt =
        host::midi_export_progress_receipt(std::path::Path::new("/tmp/夜半 导出/曲目.mid"));
    assert!(
        receipt.contains("outcome=in-progress"),
        "MIDI 在途回执必须带 outcome=in-progress：{receipt}"
    );
    assert!(
        receipt.contains("stage=serializing"),
        "MIDI 在途回执必须带 stage=serializing：{receipt}"
    );
}
