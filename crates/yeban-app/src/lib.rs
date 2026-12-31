//! # yeban-app — Slint 桌面主程序

#[doc(hidden)]
#[macro_export]
#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[doc(hidden)]
#[macro_export]
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[doc(hidden)]
#[macro_export]
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[doc(hidden)]
#[macro_export]
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}
#[doc(hidden)]
#[macro_export]
#[allow(unused_macros)]
macro_rules! l9 {
    ($lang:expr => $zh:expr; $en:expr; $fr:expr; $es:expr; $pt:expr; $ja:expr; $ko:expr; $ru:expr; $de:expr) => {
        $crate::cli::Language::pick($lang, [$zh, $en, $fr, $es, $pt, $ja, $ko, $ru, $de])
    };
    ($lang:expr; $zh:expr; $en:expr; $fr:expr; $es:expr; $pt:expr; $ja:expr; $ko:expr; $ru:expr; $de:expr) => {
        match $lang {
            $crate::cli::Language::ZhCn => $zh,
            $crate::cli::Language::EnUs => $en,
            $crate::cli::Language::FrFr => $fr,
            $crate::cli::Language::EsEs => $es,
            $crate::cli::Language::PtBr => $pt,
            $crate::cli::Language::JaJp => $ja,
            $crate::cli::Language::KoKr => $ko,
            $crate::cli::Language::RuRu => $ru,
            $crate::cli::Language::DeDe => $de,
        }
    };
}

pub mod arm_worker;
pub mod audio_clip;
pub mod audio_import_async;
pub mod audio_inject;
/// 音频切片 / 人声精修 / 音频转 MIDI：实现已下移 `yeban-sample-edit`
/// （T-FIX-2019866，MCP 三工具共用），此处再导出保持 CLI 调用点不变。
pub use yeban_sample_edit as audio_slicer;
pub mod audition;
pub mod automation;
pub mod autosave;
/// 草稿写盘的单通道后台线程（L-02 / T-FIX-2012209）。
pub mod autosave_worker;
pub mod bridge;
pub mod builtin_sounds;
pub mod clap_live;
pub mod cli;
pub mod debug_out;
pub mod demo_download;
pub mod demo_sounds;
pub mod device_switch_text;
pub mod dirty_guard;
pub mod drop_route;
pub mod drum_pattern;
#[path = "../../yeban-mcp/src/effect_params.rs"]
pub mod effect_params;
pub mod elements;
pub mod engine_host;
pub mod export_als;
pub mod export_failure_code;
pub mod export_logic;
pub mod export_midi;
pub mod export_musicxml;
pub mod export_temp_cleanup;
pub mod export_wav;
pub mod file_picker;
#[cfg(feature = "in-process-mcp")]
pub mod freeze_bake;
pub mod github_proxy;
pub mod headless_idle;
pub mod help;
pub mod help_state;
pub mod host;
/// Rust 侧用户可见错误的词表查询层（T-FIX-2003067）。
pub mod i18n;
pub mod import_audio;
#[cfg(feature = "experimental-logic-import")]
pub mod import_logic;
pub mod import_midi;
pub mod import_musicxml;
pub mod input;
pub mod lessons;
pub mod lyrics_export;
#[cfg(target_os = "macos")]
pub mod macos_drop;
pub mod manual;
pub mod meters;
pub mod metronome;
pub mod midi_in;
pub mod midi_learn;
#[cfg(feature = "midi-input")]
pub mod midi_live;
pub mod midi_notes;
/// Physical MIDI output settings (T-FIX-2012328, minimal outlet).
pub mod midi_output;
pub mod midi_settings;
pub mod migrate_groove;
pub mod missing_sounds;
pub mod native_drop;
pub mod open;
#[cfg(feature = "in-process-mcp")]
pub mod otcp_gui;
pub mod path_normalize;
#[cfg(feature = "in-process-mcp")]
pub mod phase_align_gui;
pub mod plugin_live;
pub mod plugin_panel;
pub mod project_lock;
pub mod proposals;
pub mod record_device;
pub mod record_landing;
pub mod record_quality;
pub mod record_wav;
pub mod recovery;
pub mod render_backend;
pub mod render_core;
pub mod sample_editor;
pub mod samples;
pub mod save;
pub mod save_action;
pub mod save_path;
pub mod scene;
/// 最小设置存储：平台配置目录下 `yeban/settings.json`。存九项 ——
pub mod settings;
pub mod sfz_cache;
pub mod sfz_doctor;
pub mod sfz_load;
pub mod sfz_load_details;
pub mod silence_check;
pub mod single_instance;
pub mod smart_download;
#[cfg(feature = "in-process-mcp")]
pub mod song_overview;
pub mod sound_library;
pub mod startup_chooser;
pub mod templates;
pub mod undo;
pub mod vst3_catalog;
pub mod vst3_live;
pub mod waveform_cache;
#[cfg(windows)]
mod win_save_dialog;
#[cfg(target_os = "windows")]
pub mod windows_drop;
pub mod work_area;

#[cfg(feature = "in-process-mcp")]
pub mod mcp_mount;

/// `--export-song-overview`：总览图的**批处理**出口。
#[cfg(feature = "in-process-mcp")]
pub mod song_overview_export;

/// `--apply-ops`：批量编辑（ops）的**批处理**出口。
#[cfg(feature = "in-process-mcp")]
pub mod apply_ops;

/// `--export-stems`：分轨导出的**批处理**出口。
#[cfg(feature = "in-process-mcp")]
pub mod export_stems;

pub mod toast;
pub mod ui_latency;
pub mod ui_scheduler;
pub mod ui_timing;

#[cfg(feature = "in-process-mcp")]
pub mod reproject;

#[cfg(feature = "ui-mcp-http")]
pub mod live_surface;

#[cfg(feature = "ui-mcp-http")]
extern crate self as yeban_app;

/// `--enable-ui-mcp-http` 的执行体（挂载 + 服务 + 停机）。
#[cfg(feature = "ui-mcp-http")]
pub mod ui_mcp_serve;

/// `build.rs` 里 `slint_build::compile("ui/app.slint")` 生成的 Slint 组件类型。
#[allow(missing_docs, clippy::all, rust_2018_idioms)]
pub mod ui {
    #![allow(missing_docs, clippy::all, rust_2018_idioms)]

    slint::include_modules!();
}
