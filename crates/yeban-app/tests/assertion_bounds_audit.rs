//! **常驻判据（R115 扩到 `yeban-app`）**：本 crate 里"在断言中遍历集合后断言性质"的 `.all(` 必须**有界**。
//!
//! ## 为什么要有它
//! `.all(..)` 在**空集合**上恒真（R109：`.all` 是真空侧）⇒ `assert!(xs.iter().all(|x| …))`
//! 在集合为空时**什么都没测**：拍屏里的 `tracks` 若因投影为空，"全部电平为 0"照样通过。
//! 一次性审计不是判据（R115）；本文件把审计变成**常驻**：新增一个无界站点 ⇒ 立刻红。
//!
//! ## 口径（沿用本仓库已落地的两份，逐条说明差异）
//! 1. **站点判定按"语句"而不是按"行"**（与 dsp 那份同口径）：`src` 里的 `.all(` 多为生产代码
//!    的链式调用，按行判会大面积误收。本文件先拼出**整条语句**，只有语句里出现
//!    `assert!`／`assert_eq!`／`assert_ne!`／`debug_assert` 才算站点。
//! 2. **字符／字节谓词按"字符串表达式"取根**：`text.chars().all(…)` 的界写在**字符串**上
//!    （`text.len() == 64`），故派生根时必须先剥掉 `.chars()`／`.bytes()` 这类适配器。
//! 3. **切片窗口**：`rows.windows(2).all(…)` 的根仍是 `rows`，界是 `rows.len() >= 2`；
//!    `version.stdout.lines()` 的根是 `version.stdout`（`is_empty()` 即界）。
//!
//! ## "界"的判定（R118）：只有**界定被遍历集合大小**的写法才算
//! * ✅ 认：`X.len() == N` ／ `X.len() >= N` ／ `X.len() > N` ／ `!X.is_empty()`
//! * ⛔ 不认：**元素值界**（`v > 0.0`）与**运行期计数器**（`checked`／`scanned`）—— 它们不界定集合
//! * ✅ 认：**取反形态** `assert!(!X.iter().all(…))` —— 空集时 `all` 为真 ⇒ `!all` 为**假**
//!   ⇒ 断言**必然失败**，不可能静默通过（R109 的反面）。
//!
//! ## R93／R100：非真空
//! ① `SOURCES.len() >= MIN_SOURCES`（下界**等于当前行数**）② 扫到 0 个站点 ⇒ `SKIP(vacuous)`
//! ③ 无界站点数必须**恰好等于**基线（棘轮：只能减不能增）④ [`every_file_that_contains_all_is_registered`]：
//! 含 `.all(` 的文件**全都**登记在册（⛔ 否则新文件里的无界站点会从守卫底下溜过去）。

use std::path::PathBuf;

/// 被扫文件：**编译期固定**（`include_str!`）⇒ ⛔ 不用 `read_dir` 做主体扫描
/// （外部夹具缺失会真空；`read_dir` 只用于第 ④ 条完整性检查）。
const SOURCES: &[(&str, &str)] = &[
    (
        "src/audio_inject.rs",
        include_str!("../src/audio_inject.rs"),
    ),
    ("src/automation.rs", include_str!("../src/automation.rs")),
    ("src/bridge.rs", include_str!("../src/bridge.rs")),
    (
        "src/builtin_sounds.rs",
        include_str!("../src/builtin_sounds.rs"),
    ),
    ("src/cli.rs", include_str!("../src/cli.rs")),
    (
        "src/demo_download.rs",
        include_str!("../src/demo_download.rs"),
    ),
    ("src/elements.rs", include_str!("../src/elements.rs")),
    ("src/host.rs", include_str!("../src/host.rs")),
    ("src/ui_latency.rs", include_str!("../src/ui_latency.rs")),
    (
        "tests/humanize_quantize_apply_receipt.rs",
        include_str!("humanize_quantize_apply_receipt.rs"),
    ),
    (
        "tests/pianoroll_playhead_seek.rs",
        include_str!("pianoroll_playhead_seek.rs"),
    ),
    (
        "tests/project_templates.rs",
        include_str!("project_templates.rs"),
    ),
    (
        "tests/record_count_in_sounds.rs",
        include_str!("record_count_in_sounds.rs"),
    ),
    (
        "src/record_device.rs",
        include_str!("../src/record_device.rs"),
    ),
    (
        "src/vst3_catalog.rs",
        include_str!("../src/vst3_catalog.rs"),
    ),
    (
        "tests/record_landing_start_tick_and_target.rs",
        include_str!("record_landing_start_tick_and_target.rs"),
    ),
    (
        "tests/record_places_clip_on_track.rs",
        include_str!("record_places_clip_on_track.rs"),
    ),
    (
        "tests/device_rack_send_visible.rs",
        include_str!("device_rack_send_visible.rs"),
    ),
    (
        "src/mcp_mount/embedded_digest.rs",
        include_str!("../src/mcp_mount/embedded_digest.rs"),
    ),
    ("src/meters.rs", include_str!("../src/meters.rs")),
    ("src/metronome.rs", include_str!("../src/metronome.rs")),
    ("src/midi_in.rs", include_str!("../src/midi_in.rs")),
    ("src/midi_notes.rs", include_str!("../src/midi_notes.rs")),
    (
        "src/missing_sounds.rs",
        include_str!("../src/missing_sounds.rs"),
    ),
    ("src/render_core.rs", include_str!("../src/render_core.rs")),
    ("src/scene.rs", include_str!("../src/scene.rs")),
    ("src/settings.rs", include_str!("../src/settings.rs")),
    ("src/sfz_load.rs", include_str!("../src/sfz_load.rs")),
    (
        "src/song_overview.rs",
        include_str!("../src/song_overview.rs"),
    ),
    (
        "src/sound_library.rs",
        include_str!("../src/sound_library.rs"),
    ),
    (
        "src/test_port_adapter.rs",
        include_str!("../src/test_port_adapter.rs"),
    ),
    (
        "tests/a11y_screen_reader.rs",
        include_str!("a11y_screen_reader.rs"),
    ),
    (
        "tests/aether_real_project_live.rs",
        include_str!("aether_real_project_live.rs"),
    ),
    (
        "tests/arrangement_section_band.rs",
        include_str!("arrangement_section_band.rs"),
    ),
    (
        "tests/clip_marquee_selection.rs",
        include_str!("clip_marquee_selection.rs"),
    ),
    (
        "tests/clip_multiselect_edit.rs",
        include_str!("clip_multiselect_edit.rs"),
    ),
    ("tests/cli_contract.rs", include_str!("cli_contract.rs")),
    ("tests/debug_output.rs", include_str!("debug_output.rs")),
    ("tests/demo_download.rs", include_str!("demo_download.rs")),
    (
        "tests/device_clip_creation.rs",
        include_str!("device_clip_creation.rs"),
    ),
    (
        "tests/device_rack_projection.rs",
        include_str!("device_rack_projection.rs"),
    ),
    (
        "tests/export_menu_repro_167.rs",
        include_str!("export_menu_repro_167.rs"),
    ),
    (
        "tests/export_wav_audio_clips.rs",
        include_str!("export_wav_audio_clips.rs"),
    ),
    (
        "tests/instrument_install.rs",
        include_str!("instrument_install.rs"),
    ),
    ("tests/live_ui_mcp.rs", include_str!("live_ui_mcp.rs")),
    ("tests/note_clipboard.rs", include_str!("note_clipboard.rs")),
    (
        "tests/master_meter_stereo_render.rs",
        include_str!("master_meter_stereo_render.rs"),
    ),
    (
        "tests/midi_round_trip.rs",
        include_str!("midi_round_trip.rs"),
    ),
    (
        "tests/pan_automation_monitor.rs",
        include_str!("pan_automation_monitor.rs"),
    ),
    (
        "tests/perf_draw_budget.rs",
        include_str!("perf_draw_budget.rs"),
    ),
    (
        "tests/production_meter_leg.rs",
        include_str!("production_meter_leg.rs"),
    ),
    (
        "tests/quantize_humanize_selection.rs",
        include_str!("quantize_humanize_selection.rs"),
    ),
    (
        "tests/record_device_wiring.rs",
        include_str!("record_device_wiring.rs"),
    ),
    (
        "tests/roll_note_viewport.rs",
        include_str!("roll_note_viewport.rs"),
    ),
    ("tests/roll_scope.rs", include_str!("roll_scope.rs")),
    (
        "tests/send_strip_projection.rs",
        include_str!("send_strip_projection.rs"),
    ),
    (
        "tests/sfz_model_chain.rs",
        include_str!("sfz_model_chain.rs"),
    ),
    ("tests/sfz_track_gain.rs", include_str!("sfz_track_gain.rs")),
    (
        "tests/startup_chooser.rs",
        include_str!("startup_chooser.rs"),
    ),
    (
        "tests/startup_chooser_inrepo_demos.rs",
        include_str!("startup_chooser_inrepo_demos.rs"),
    ),
    (
        "tests/status_bar_honesty.rs",
        include_str!("status_bar_honesty.rs"),
    ),
    (
        "tests/theme_selection.rs",
        include_str!("theme_selection.rs"),
    ),
    (
        "tests/tone_track_gain.rs",
        include_str!("tone_track_gain.rs"),
    ),
    (
        "tests/track_routing_crud.rs",
        include_str!("track_routing_crud.rs"),
    ),
    (
        "tests/track_select_keyboard.rs",
        include_str!("track_select_keyboard.rs"),
    ),
    ("src/autosave.rs", include_str!("../src/autosave.rs")),
    ("src/export_midi.rs", include_str!("../src/export_midi.rs")),
    ("src/undo.rs", include_str!("../src/undo.rs")),
    (
        "tests/ui_shortcut_claims.rs",
        include_str!("ui_shortcut_claims.rs"),
    ),
    (
        "tests/ui_action_log_bound.rs",
        include_str!("ui_action_log_bound.rs"),
    ),
    (
        "tests/help_tour_tab_copy.rs",
        include_str!("help_tour_tab_copy.rs"),
    ),
    (
        "tests/send_save_reopen.rs",
        include_str!("send_save_reopen.rs"),
    ),
    (
        "src/silence_check.rs",
        include_str!("../src/silence_check.rs"),
    ),
    ("src/import_midi.rs", include_str!("../src/import_midi.rs")),
    (
        "src/import_musicxml.rs",
        include_str!("../src/import_musicxml.rs"),
    ),
    (
        "src/record_landing.rs",
        include_str!("../src/record_landing.rs"),
    ),
    (
        "src/plugin_panel.rs",
        include_str!("../src/plugin_panel.rs"),
    ),
    (
        "src/sfz_load_details.rs",
        include_str!("../src/sfz_load_details.rs"),
    ),
    (
        "src/waveform_cache.rs",
        include_str!("../src/waveform_cache.rs"),
    ),
    ("src/macos_drop.rs", include_str!("../src/macos_drop.rs")),
    (
        "src/bin/macos_drop_smoke.rs",
        include_str!("../src/bin/macos_drop_smoke.rs"),
    ),
    (
        "tests/shortcut_coverage.rs",
        include_str!("shortcut_coverage.rs"),
    ),
    (
        "tests/drum_gen_style_preview.rs",
        include_str!("drum_gen_style_preview.rs"),
    ),
    (
        "tests/export_wav_receipt_sha256.rs",
        include_str!("export_wav_receipt_sha256.rs"),
    ),
    (
        "tests/export_stems_directory_picker_2005214.rs",
        include_str!("export_stems_directory_picker_2005214.rs"),
    ),
    (
        "tests/eq_mixer_roundtrip_2005086.rs",
        include_str!("eq_mixer_roundtrip_2005086.rs"),
    ),
    (
        "tests/eq_mixer_4band_2005121.rs",
        include_str!("eq_mixer_4band_2005121.rs"),
    ),
    (
        "tests/time_signature_edit.rs",
        include_str!("time_signature_edit.rs"),
    ),
    (
        "tests/record_starts_transport_706e.rs",
        include_str!("record_starts_transport_706e.rs"),
    ),
    (
        "tests/version_dag_honesty.rs",
        include_str!("version_dag_honesty.rs"),
    ),
];

/// 被扫文件数的下界（R93：**下界绑在同一集合根上**，且**等于当前行数**）。
///
/// 主判据是"无界站点数 == 基线"；整组删掉一个被扫文件**不会**让无界站点数增加 ⇒
/// 本判据仍绿，而 R115 的覆盖面已静默缩水。只有本下界能拦住这种**单向**偷工。
const MIN_SOURCES: usize = 89;

/// 注册基线：允许存在的"无界断言站点"数。⭐ **棘轮** —— 只能减，不能增。
const UNBOUNDED_BASELINE: usize = 0;

/// 已评审的例外：`(文件, 内容锚, 理由)`。
///
/// ⚠ **身份＝内容锚**（⛔ 不用行号：在上方插行会整体错位 ⇒ 假红，引擎那份的原文教训）。
/// ⚠ **本条守卫不做"内容锚必须唯一"检查**：`tests/tools_e2e.rs` 里有两处**逐字符相同**的
/// 内层站点（`!= pool_clip` 那两处），它们**共用同一条理由**；唯一性检查会把这对刻意同形的
/// 站点判成歧义。冒充风险由 [`stale_entries`] 兜住：任一处已经**有界**仍登记 ⇒ 直接红。
const ALLOWLIST: &[(&str, &str, &str)] = &[
    (
        "src/audio_inject.rs",
        ".all(|s| (*s - 0.25).abs() < 1e-6),",
        "Phase 1 warped 缓存测试：同一测试内先断言 stored.pcm.frames() == 44_100（夹具 vec![0.25; 44_100] 定长构造），.all 迭代的集合长度已被相邻断言钉死，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "src/missing_sounds.rs",
        "assert!(picked.iter().all(|s| s.id.starts_with(\"bass\")));",
        "缺音源救援 suggest 单元测试：同一测试内相邻 assert_eq 已把 picked 钉死为 [\"bass-small\", \"bass-big\"]（定长 2 元、非空），.all 迭代的集合已被相邻断言钉死，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "tests/record_count_in_sounds.rs",
        "out.iter().all(|sample| *sample == 0.0),",
        "录音计数测试：out 由 vec![0.0f32; 128 * 2 * 200] 定长构造且同测试内 assert_eq!(pushed, 200) 已钉死渲染量子数，.all 迭代的集合长度确定非空，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "src/bridge.rs",
        ".all(|p| p.curve == yeban_model::CurveType::SCurve),",
        "鼓机预置 automation 展开测试：同一测试内先把 new_lane.points 收集成 points 并 assert_eq 钉死为 [(0, 0.10), (3840, 0.15), (7680, 0.22)]（定长 3 元、非空），.all 迭代的集合已被相邻断言钉死，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "src/host.rs",
        ".all(|token| token.contains('=') || token.starts_with(\"DEVICE-ENDPOINT\")),",
        "设备端点日志测试：同一测试内先断言 line 含 attempts=4 与 device=USB_声卡_(2-_输出)，line 非空且 split 至少产出 DEVICE-ENDPOINT 段，.all 迭代的集合已被相邻断言钉死非空，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "src/host.rs",
        "fields.iter().all(|field| !field.starts_with(\"partial=\")),",
        "分轨取消回执测试：同一测试内先 assert_eq fields[0] 为 outcome=cancelled 并断言 fields 含 missing=1，fields 已被相邻断言钉死非空，.all 迭代的集合非空确定，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "tests/record_landing_start_tick_and_target.rs",
        "ui.get_track_arms().iter().all(|armed| !armed),",
        "旧式 armed 夹具测试：工程由 two_audio_tracks_project 定长构造两条音轨，同一测试内先断言目标行 armed 为真，track_arms 长度随音轨数确定非空，.all 迭代的集合已被夹具与相邻断言钉死，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "tests/startup_chooser.rs",
        ".all(|demo| demo.download.is_some() || demo.path.is_file()),",
        "演示清单测试：同一测试内紧随的 assert_eq 把带下载态的演示数钉死为 DEMOS.len()（8 首官方演示），demos 集合非空确定，.all 迭代的集合已被相邻断言钉死，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
    (
        "tests/export_stems_directory_picker_2005214.rs",
        "files.iter().all(|(n, _)| !n.ends_with(\".wav\")),",
        "分轨选择器取消测试：断言语义就是目录里不得出现 WAV，空目录正是期望的成功形态，同一测试内另有 manifest 不存在的独立断言；空集真空在此不是风险而是被测结论本身，故登记为例外。",
    ),
    (
        "tests/eq_mixer_4band_2005121.rs",
        "|| project.tracks[&track_id].devices.iter().all(|device| device",
        "EQ 装配前提断言：语义是 Lead 轨装配前没有 EQ 设备，devices 为空时前提成立，同一断言以 is_empty() 短路显式写明空集臂；空集真空在此是被测前提的一部分，故登记为例外。",
    ),
    (
        "tests/eq_mixer_4band_2005121.rs",
        ".all(|param| !param.name.starts_with(\"eq_\"))),",
        "EQ 装配前提断言内层：外层断言已以 is_empty() 短路显式处理空设备集，params 为空的设备同样满足无 eq_ 参数的前提语义；空集真空在此是被测前提的一部分，故登记为例外。",
    ),
    (
        "tests/record_starts_transport_706e.rs",
        "ticks.windows(2).all(|pair| pair[0] < pair[1]),",
        "录音起点递增测试：同一测试内先 assert_eq placed.len() 为 3，ticks 由 placed 映射而来长度同为 3，windows(2) 集合已被相邻断言钉死非空，空集真空风险不存在；审计的 has_bound 只认同一断言体内的界，故登记为例外。",
    ),
];

/// ⭐ **R207／R209②**：可检索标记（`eprintln!`：断言消息在**通过时**不打印）。
fn mark(id: &str, detail: &str) {
    eprintln!("[app-assertion-bounds][{id}] {detail}");
}

/// ⭐ **R96／R113**：把**注释／字符串／字符字面量**掩成空格 —— 逐字符等长、**保留换行**。
///
/// 与引擎那份的差别：字符串里的换行也**保留**（Rust 的 `\` 续行与多行原串会让"吃掉换行"
/// 的掩码器整体错位；本 crate 实测有这种续行）。
fn mask_noncode(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut state = 0u8; // 0 代码 1 行注释 2 块注释 3 字符串 4 字符字面量
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match state {
            0 => {
                if c == '/' && next == Some('/') {
                    state = 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if c == '/' && next == Some('*') {
                    state = 2;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if c == '"' {
                    state = 3;
                    out.push(' ');
                    i += 1;
                    continue;
                }
                // ⚠ 只有形如 `'x'` / `'\n'` 才算字符字面量（⛔ 生命周期 `'a` 不算）。
                if c == '\'' {
                    let closes = chars.get(i + 2).copied() == Some('\'')
                        || (next == Some('\\') && chars.get(i + 3).copied() == Some('\''));
                    if closes {
                        state = 4;
                        out.push(' ');
                        i += 1;
                        continue;
                    }
                }
                out.push(c);
            }
            1 => {
                if c == '\n' {
                    state = 0;
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            2 => {
                if c == '*' && next == Some('/') {
                    state = 0;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                out.push(if c == '\n' { '\n' } else { ' ' });
            }
            _ => {
                if c == '\\' {
                    out.push(' ');
                    out.push(if next == Some('\n') { '\n' } else { ' ' });
                    i += 2;
                    continue;
                }
                if (state == 3 && c == '"') || (state == 4 && c == '\'') {
                    state = 0;
                }
                out.push(if c == '\n' { '\n' } else { ' ' });
            }
        }
        i += 1;
    }
    out
}

/// **R139**：压缩文本必须**去掉全部空白**（跨行形态才匹配得上）。
fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// ⭐ **R143**：函数定义行用**通用判定**（逐个剥修饰词后以 `fn ` 起头），⛔ 不用前缀清单。
fn is_fn_definition(text: &str) -> bool {
    let mut rest = text.trim_start();
    loop {
        let before = rest;
        for keyword in [
            "pub(crate)",
            "pub(super)",
            "pub(self)",
            "pub",
            "const",
            "unsafe",
            "async",
            "default",
            "extern",
        ] {
            if let Some(stripped) = rest.strip_prefix(keyword) {
                rest = stripped.trim_start();
            }
        }
        if rest == before {
            break;
        }
    }
    rest.starts_with("fn ") || rest.starts_with("fn<")
}

/// 站点所在**语句**的起点行下标（0 起）：回退到上一个以 `;`／`{`／`}` 结尾的行之后。
///
/// ⭐ 这就是本 crate 与引擎版的关键差别：`let ok = xs.iter().all(…)` 是一条**没有断言**的语句，
/// 它的起点在 `let` 那行；而 `assert!(` 跨行的断言其起点在 `assert!(` 那行。
fn statement_start(lines: &[&str], index: usize) -> usize {
    let mut start = index;
    while start > 0 {
        let prev = lines[start - 1].trim_end();
        if prev.ends_with(';')
            || prev.ends_with('{')
            || prev.ends_with('}')
            || is_fn_definition(prev)
        {
            break;
        }
        start -= 1;
    }
    start
}

/// 该行的整条语句里是否有断言宏（掩码后：注释／字符串里的 `assert` 不算）。
fn statement_is_assertion(lines: &[&str], index: usize) -> bool {
    let start = statement_start(lines, index);
    let mut text = String::new();
    for line in &lines[start..=index] {
        text.push_str(&squeeze(line));
    }
    [
        "assert!(",
        "assert_eq!(",
        "assert_ne!(",
        "assert_matches!",
        "debug_assert",
    ]
    .iter()
    .any(|macro_name| text.contains(macro_name))
}

/// 站点所在行**之前**的压缩语句前缀（到这一行的 `.all(` 为止）。
fn site_prefix(lines: &[&str], index: usize) -> Option<String> {
    let current = squeeze(lines[index]);
    let position = current.find(".all(")?;
    let start = statement_start(lines, index);
    let mut prefix = String::new();
    for line in &lines[start..index] {
        prefix.push_str(&squeeze(line));
    }
    prefix.push_str(&current[..position]);
    Some(prefix)
}

/// 从压缩前缀的**末尾**向左取"被遍历的接收者表达式"（不越出本层括号，⛔ 不跨 `,`／`;`／`&&`／`||`）。
///
/// ⚠ `!` **不**当界符：`assert!(!x.chars().all(…))` 的接收者是 `!x.chars()`，
/// 取反与否由 [`split_negation`] 单独判定（`!` 属于表达式，不属于界符）。
fn expr_before(prefix: &str) -> &str {
    let chars: Vec<(usize, char)> = prefix.char_indices().collect();
    let mut index = chars.len();
    let mut depth = 0usize;
    while index > 0 {
        let c = chars[index - 1].1;
        match c {
            ')' => depth += 1,
            '(' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            _ if depth == 0 && matches!(c, ',' | ';' | '{' | '=' | '&' | '|') => break,
            _ => {}
        }
        index -= 1;
    }
    let byte_start = chars.get(index).map_or(prefix.len(), |(offset, _)| *offset);
    &prefix[byte_start..]
}

/// 迭代器适配器：剥掉之后剩下的才是"被遍历的**集合**"（或字符串）。
const ADAPTERS: &[&str] = &[
    ".iter()",
    ".iter_mut()",
    ".into_iter()",
    ".values()",
    ".values_mut()",
    ".keys()",
    ".chars()",
    ".bytes()",
    ".as_bytes()",
    ".cloned()",
    ".copied()",
    ".enumerate()",
    ".rev()",
];

/// 带参数的适配器：从**第一次出现**处截断（`windows(2)`／`chain(…)`／`split(…)`）。
const ARG_ADAPTERS: &[&str] = &[".windows(", ".chain(", ".split(", ".flat_map("];

/// 把接收者剥到"集合本身"：`text.chars()` ⇒ `text`；`ops.iter()` ⇒ `ops`；
/// `dorian.iter().chain(minor.iter())` ⇒ `dorian`。
fn strip_adapters(mut expr: &str) -> &str {
    loop {
        let before = expr;
        for marker in ARG_ADAPTERS {
            if let Some(position) = expr.find(marker) {
                expr = &expr[..position];
            }
        }
        for adapter in ADAPTERS {
            if let Some(head) = expr.strip_suffix(adapter)
                && !head.is_empty()
            {
                expr = head;
            }
        }
        if expr == before {
            return expr;
        }
    }
}

/// 表达式开头的标识符（根）。`!x.iter()` ⇒ `x`；`plain_peaks[1..]` ⇒ `plain_peaks`。
fn root_of(expr: &str) -> Option<&str> {
    let expr = expr.trim_start_matches('!');
    let end = expr
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(expr.len());
    let root = &expr[..end];
    let first = root.chars().next()?;
    if first.is_alphabetic() || first == '_' {
        Some(root)
    } else {
        None
    }
}

/// 取反形态：`!X` ⇒ `(true, X)`；`!=` 不算取反（那是比较运算符）。
fn split_negation(expr: &str) -> (bool, &str) {
    if let Some(rest) = expr.strip_prefix('!')
        && !rest.starts_with('=')
    {
        return (true, rest);
    }
    (false, expr)
}

/// `subject.len()` 之后**紧跟**比较／逗号才算"界"（⛔ `x.len() - 1`、把长度当实参传都不算）。
fn len_guard_holds(body: &str, subject: &str) -> bool {
    let needle = format!("{subject}.len()");
    let mut cursor = 0usize;
    while let Some(offset) = body[cursor..].find(&needle) {
        let end = cursor + offset + needle.len();
        let rest = &body[end..];
        if rest.starts_with("==") || rest.starts_with('>') || rest.starts_with(',') {
            return true;
        }
        cursor = end;
    }
    false
}

/// `!subject.is_empty()`（⛔ `subject.is_empty()` 单独出现不是界）。
fn non_empty_guard_holds(body: &str, subject: &str) -> bool {
    body.contains(&format!("!{subject}.is_empty()"))
}

fn guarded(body: &str, subject: &str) -> bool {
    !subject.is_empty() && (len_guard_holds(body, subject) || non_empty_guard_holds(body, subject))
}

/// 站点所在函数的**行区间**（含定义行与收尾的 `}`）。
///
/// ⚠ **只认"包住站点"的那个 `fn`**：起点 ≤ 站点、且花括号配平后的结尾 ≥ 站点，取最内层。
/// 原实现（取"向上第一个 `fn` 定义行"）在本 crate 实测有缺陷：若中间隔着一个**已经闭合**的
/// 嵌套辅助函数（`record_device_wiring.rs` 的 `fn ...`），窗口会被切在站点之前 ⇒ 真有界的站点
/// 被判成无界（假红）；反过来也可能从那个**无关**函数的同名界里借到证据（假绿）。
/// ⚠ 界可以写在站点**之后**（`tools_e2e.rs` 的 G2 判据把"边只少了命中的那些"钉在站点下方
/// `assert_eq!(…edges.len(), …)`）⇒ 窗口必须是**整个函数体**，只向前看会把真有界的站点误报。
fn function_body(lines: &[&str], line_no: usize) -> (usize, usize) {
    let target = line_no.saturating_sub(1);
    let mut best: Option<(usize, usize)> = None;
    for index in 0..=target.min(lines.len().saturating_sub(1)) {
        if !is_fn_definition(lines[index]) {
            continue;
        }
        let (start, end) = span_from(lines, index);
        if start <= target && target <= end && best.is_none_or(|(best_start, _)| best_start < start)
        {
            best = Some((start, end));
        }
    }
    best.unwrap_or((0, lines.len().saturating_sub(1)))
}

/// 从 `start`（一个 `fn` 定义行）花括号配平到函数结尾（掩码后的行 ⇒ 字面量里的花括号已被抹掉）。
fn span_from(lines: &[&str], start: usize) -> (usize, usize) {
    let mut depth = 0i32;
    let mut seen_open = false;
    for (index, line) in lines.iter().enumerate().skip(start) {
        for c in line.chars() {
            if c == '{' {
                depth += 1;
                seen_open = true;
            } else if c == '}' {
                depth -= 1;
            }
        }
        if seen_open && depth <= 0 {
            return (start, index);
        }
    }
    (start, lines.len().saturating_sub(1))
}

/// 函数体里**断言语句**的压缩文本（⛔ 不含非断言代码）。
///
/// ⚠ 这一点是本 crate 实测的第二个必要口径：若把整个函数体都当窗口，
/// `…find(|track| !track.clips.is_empty())` 这种**非断言的闭包**会把
/// "某条音轨有摆放"读成"内层站点有界" ⇒ 假阴（实测：`tools_e2e.rs` 的撤销判据因此被误判有界，
/// 棘轮把它的 allowlist 入口报成**陈旧入口**才暴露出来）。
/// R118 的原意是"**断言**里界定了集合大小"，故窗口＝**断言语句**。
fn assertion_text(lines: &[&str], line_no: usize) -> String {
    let (start, end) = function_body(lines, line_no);
    let mut text = String::new();
    let mut i = start;
    while i <= end {
        // ⚠ **嵌套的辅助函数是另一个作用域**：它的断言不证明外层站点的夹具非空
        //（`record_device_wiring.rs` 的实测形态 ⇒ 借它会假绿）。整段跳过。
        if i != start && is_fn_definition(lines[i]) {
            let (_, nested_end) = span_from(lines, i);
            i = nested_end + 1;
            continue;
        }
        if statement_is_assertion(lines, i) {
            let statement = statement_start(lines, i);
            for line in &lines[statement..=i] {
                text.push_str(&squeeze(line));
            }
        }
        i += 1;
    }
    text
}

/// 该站点之前（含本站点行）的**断言语句**里是否出现界定集合大小的写法。
fn has_bound_in(masked: &str, line_no: usize) -> bool {
    let lines: Vec<&str> = masked.lines().collect();
    let index = line_no.saturating_sub(1);
    if index >= lines.len() {
        return false;
    }
    let Some(prefix) = site_prefix(&lines, index) else {
        return false;
    };
    let expr = strip_adapters(expr_before(&prefix));
    let (_, core) = split_negation(expr);
    let body = assertion_text(&lines, line_no);
    if guarded(&body, core) {
        return true;
    }
    // 根回退：`plain_peaks[1..]` 的界写在 `plain_peaks` 上（⛔ 不是写在切片上）。
    match root_of(core) {
        Some(root) if root != core => guarded(&body, root),
        _ => false,
    }
}

fn has_bound(source: &str, line_no: usize) -> bool {
    let masked = mask_noncode(source);
    has_bound_in(&masked, line_no)
}

/// 取反形态（空集时断言**必然失败** ⇒ 不可能静默通过）。
fn negation_shaped(masked: &str, line_no: usize) -> bool {
    let lines: Vec<&str> = masked.lines().collect();
    let index = line_no.saturating_sub(1);
    if index >= lines.len() {
        return false;
    }
    let Some(prefix) = site_prefix(&lines, index) else {
        return false;
    };
    split_negation(strip_adapters(expr_before(&prefix))).0
}

/// 本文件里"断言中的 `.all(`"站点行号（1 起）。
fn sites(source: &str) -> Vec<usize> {
    let masked = mask_noncode(source);
    let lines: Vec<&str> = masked.lines().collect();
    let mut out = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if !line.contains(".all(") {
            continue;
        }
        if statement_is_assertion(&lines, index) {
            out.push(index + 1);
        }
    }
    out
}

/// 站点那一行的**原文**（去首尾空白）—— allowlist 的内容锚。
fn snippet(source: &str, line_no: usize) -> String {
    source
        .lines()
        .nth(line_no.saturating_sub(1))
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn allowlisted(allowlist: &[(&str, &str, &str)], file: &str, text: &str) -> bool {
    allowlist
        .iter()
        .any(|(path, anchor, _)| *path == file && squeeze(anchor) == squeeze(text))
}

/// ⭐ **R136**：棘轮**双向** —— 登记了入口、但该站点**已经**有界 ⇒ 陈旧入口 ⇒ 也必须红。
fn stale_entries(
    sources: &[(&str, &str)],
    allowlist: &[(&str, &str, &str)],
) -> Vec<(String, String)> {
    let mut stale = Vec::new();
    for (file, anchor, _) in allowlist {
        let Some((_, source)) = sources.iter().find(|(path, _)| path == file) else {
            continue;
        };
        for line_no in sites(source) {
            if squeeze(&snippet(source, line_no)) == squeeze(anchor) && has_bound(source, line_no) {
                stale.push(((*file).to_owned(), (*anchor).to_owned()));
            }
        }
    }
    stale
}

#[test]
fn every_all_assertion_in_this_crate_is_bounded_or_allowlisted() {
    mark(
        "every_all_assertion_in_this_crate_is_bounded_or_allowlisted",
        "entered",
    );
    assert!(
        SOURCES.len() >= MIN_SOURCES,
        "被扫文件数 {} 必须 ≥ {MIN_SOURCES}（R93：下界绑在同一集合根上）",
        SOURCES.len()
    );

    let mut scanned = 0usize;
    let mut negated = 0usize;
    let mut unbounded: Vec<(String, usize, String)> = Vec::new();
    for (path, source) in SOURCES {
        for line_no in sites(source) {
            scanned += 1;
            if has_bound(source, line_no) {
                continue;
            }
            let masked = mask_noncode(source);
            if negation_shaped(&masked, line_no) {
                negated += 1;
                continue;
            }
            let text = snippet(source, line_no);
            if allowlisted(ALLOWLIST, path, &text) {
                continue;
            }
            unbounded.push(((*path).to_owned(), line_no, text));
        }
    }

    // 非真空：一个站点都没扫到 ⇒ `SKIP(vacuous)`（⛔ 不记绿）。
    if scanned == 0 {
        println!("[app-assertion-bounds] SKIP(vacuous)：一个断言站点都没扫到 —— ⛔ 这不是绿");
        return;
    }

    println!(
        "[app-assertion-bounds] 扫过 {} 个文件 / {scanned} 个断言里的 `.all(` 站点；\
         取反形态（空集必失败）{negated} 处；allowlist {} 条；无界 {} 处：{unbounded:?}",
        SOURCES.len(),
        ALLOWLIST.len(),
        unbounded.len()
    );

    let stale = stale_entries(SOURCES, ALLOWLIST);
    assert!(
        stale.is_empty(),
        "陈旧入口（站点已**有界**却仍登记在 allowlist）⇒ 必须删除该入口：{stale:?}"
    );
    assert!(
        unbounded.len() == UNBOUNDED_BASELINE,
        "无界断言站点 {} 处 ≠ 基线 {UNBOUNDED_BASELINE} ⇒ 新增站点必须逐条评审并登记理由：{unbounded:?}",
        unbounded.len()
    );
}

// ---------------------------------------------------------------------------
// R56／R115：识别器必须"该报的报、不该报的不报"（每条都是独立断言，⛔ 不靠一次性进程级注入）。
// ⛔ 这里的夹具源码都写在**字符串字面量**里 ⇒ 本文件被完整性检查扫到时会被掩码，不会自我指涉。
// ---------------------------------------------------------------------------

#[test]
fn production_predicates_are_not_criteria_and_only_assertions_need_bounds() {
    mark(
        "production_predicates_are_not_criteria_and_only_assertions_need_bounds",
        "entered",
    );
    // ① **生产代码**里的 `.all(`（即便 `.all(` 独占一行）⛔ 不是判据站点。
    //    ⭐ 这是本 crate 与引擎版守卫的**关键差别**：引擎按"行首 `.all(`"收站点，会把它误收。
    let production = "fn ready(ops: &[Op]) -> bool {\n    !ops.is_empty()\n        && ops\n            .iter()\n            .all(|op| op.is_ready())\n}\n";
    assert_eq!(
        sites(production).len(),
        0,
        "⛔ 生产代码里的 `.all(` 不是判据站点（本 crate 有 35 处这种形态；按行收会大面积误伤）"
    );

    // ② 同一条表达式放进**跨行断言**⇒ 是站点，且**没有**规模界 ⇒ 无界。
    let assertion = "fn t() {\n    let ops = build();\n    assert!(\n        ops.iter().all(|op| op.is_ready()),\n        \"全部就绪\"\n    );\n}\n";
    let found = sites(assertion);
    assert_eq!(found.len(), 1, "跨行断言里的 `.all(` 必须被认成站点");
    assert!(
        !has_bound(assertion, found[0]),
        "没有规模界 ⇒ 必须判**无界**（否则主判据没有牙）"
    );

    // ③ 反向对照：同一站点加上 `ops.len() == 2` ⇒ 有界（证明上面那条不是恒假）。
    let bounded = "fn t() {\n    let ops = build();\n    assert_eq!(ops.len(), 2, \"夹具前提\");\n    assert!(\n        ops.iter().all(|op| op.is_ready()),\n        \"全部就绪\"\n    );\n}\n";
    let found_b = sites(bounded);
    assert_eq!(found_b.len(), 1);
    assert!(
        has_bound(bounded, found_b[0]),
        "同站点加上 `assert_eq!(ops.len(), 2)` ⇒ 必须判有界"
    );
}

#[test]
fn the_bound_recogniser_has_both_teeth_and_silence() {
    mark("the_bound_recogniser_has_both_teeth_and_silence", "entered");

    let bounded = [
        (
            "len() ==",
            "fn t() {\n    assert_eq!(xs.len(), 4);\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "len() >=",
            "fn t() {\n    assert!(xs.len() >= 3);\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "!is_empty()",
            "fn t() {\n    assert!(!xs.is_empty());\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "字符谓词 + 字符串长度界",
            "fn t() {\n    assert_eq!(text.len(), 64);\n    assert!(text.chars().all(|c| c.is_ascii_hexdigit()));\n}\n",
        ),
        (
            "字节谓词 + 链式长度界",
            "fn t() {\n    assert_eq!(token.expose().len(), 64);\n    assert!(token.expose().bytes().all(|b| b.is_ascii_hexdigit()));\n}\n",
        ),
    ];
    for (form, source) in bounded {
        let found = sites(source);
        assert_eq!(found.len(), 1, "对照夹具必须恰好 1 个站点（形态 {form}）");
        assert!(
            has_bound(source, found[0]),
            "**假阴**：形态 {form} 必须被认成「有界」（认不出 ⇒ 真站点会被误报）"
        );
    }

    // ⛔ R118 的**假阳**对照：元素值界与运行期计数器**不界定被遍历集合** ⇒ 必须判"无界"。
    let not_bounds = [
        (
            "元素值界",
            "fn t() {\n    assert!(v > 0.0);\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "运行期计数器",
            "fn t() {\n    let checked = 7;\n    assert!(checked > 0);\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "同形前缀孪生（`xs_other.len()`）",
            "fn t() {\n    assert_eq!(xs_other.len(), 3);\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "长度只被当实参（`take(xs.len())`）",
            "fn t() {\n    let n = xs.len();\n    assert!(n == xs.len());\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
        (
            "只有 `is_empty()` 没有否定",
            "fn t() {\n    assert!(xs.is_empty());\n    assert!(xs.iter().all(|x| *x > 0));\n}\n",
        ),
    ];
    for (form, source) in not_bounds {
        let found = sites(source);
        assert_eq!(found.len(), 1, "对照夹具必须恰好 1 个站点（{form}）");
        assert!(
            !has_bound(source, found[0]),
            "**假阳**：{form} 不界定被遍历集合（R118）⇒ 不得被当成界"
        );
    }
}

#[test]
fn the_window_is_the_function_body_and_negation_is_its_own_class() {
    mark(
        "the_window_is_the_function_body_and_negation_is_its_own_class",
        "entered",
    );
    // ① 界在**同一函数体**内、远在 ~120 行之前 ⇒ 必须认得出（固定窄窗口会漏）。
    let mut far = String::from("fn t() {\n    assert!(xs.len() >= 3);\n");
    for _ in 0..120 {
        far.push_str("    let _pad = 1;\n");
    }
    far.push_str("    assert!(xs.iter().all(|x| *x > 0));\n}\n");
    let site = sites(&far);
    assert_eq!(site.len(), 1, "对照夹具必须恰好 1 个站点");
    assert!(
        has_bound(&far, site[0]),
        "界在同一函数体内、远在 120 行之前 ⇒ 必须认得出（固定窗口会漏）"
    );

    // ② 界在**上一个函数**里 ⇒ 必须**不**认（借邻居 ＝ R114 禁的形态）。
    let neighbour = "fn a() {\n    assert!(xs.len() >= 3);\n}\nfn b() {\n    assert!(xs.iter().all(|x| *x > 0));\n}\n";
    let site_b = sites(neighbour);
    assert_eq!(site_b.len(), 1, "对照夹具必须恰好 1 个站点");
    assert!(
        !has_bound(neighbour, site_b[0]),
        "⛔ 界在上一个函数里 ⇒ 不得被当成本函数的界（借邻居 ⇒ 假阴）"
    );

    // ③ 取反形态：空集时 `all` 为真 ⇒ `!all` 为**假** ⇒ 断言必然失败 ⇒ 不可能静默通过。
    let negated = "fn t() {\n    for spec in TOOLS.iter() {\n        assert!(!spec.suffix.chars().all(|c| c.is_ascii_digit()));\n    }\n}\n";
    let found = sites(negated);
    assert_eq!(found.len(), 1, "取反形态也是一个站点");
    let masked = mask_noncode(negated);
    assert!(
        !has_bound_in(&masked, found[0]),
        "取反形态没有**规模界** —— 它靠的是'空集必失败'，不是靠界"
    );
    assert!(
        negation_shaped(&masked, found[0]),
        "⭐ 取反形态必须被单独识别（⛔ 否则会被当成普通无界站点误红）"
    );

    // 反向对照：**没有**取反的同一站点 ⇒ 不得落进取反类（证明取反识别不是恒真）。
    let plain = "fn t() {\n    for spec in TOOLS.iter() {\n        assert!(spec.suffix.chars().all(|c| c.is_ascii_digit()));\n    }\n}\n";
    let found_p = sites(plain);
    assert_eq!(found_p.len(), 1);
    assert!(
        !negation_shaped(&mask_noncode(plain), found_p[0]),
        "⛔ 没有 `!` 的站点不得被当成取反形态（否则整类守卫变成恒真）"
    );

    // ④ 掩码：注释里的 `len() >= 3` 不是界；**真代码**里同一句才是。
    let commented =
        "fn t() {\n    // 调用方保证 xs.len() >= 3\n    assert!(xs.iter().all(|x| *x > 0));\n}\n";
    let found_c = sites(commented);
    assert_eq!(found_c.len(), 1);
    assert!(
        !has_bound(commented, found_c[0]),
        "⛔ R96：注释里的 `len() >= 3` 不得被当成界"
    );
    let real =
        "fn t() {\n    assert!(xs.len() >= 3);\n    assert!(xs.iter().all(|x| *x > 0));\n}\n";
    let found_r = sites(real);
    assert_eq!(found_r.len(), 1);
    assert!(
        has_bound(real, found_r[0]),
        "对照：真代码里的 `len() >=` ⇒ 必须认（否则说明掩码把代码也掩了）"
    );

    // ⑤ 嵌套的**已闭合**辅助函数不得切掉外层窗口（本 crate 的实测缺陷，2026-10-30）：
    //    原实现取"向上第一个 `fn`"⇒ 窗口落在辅助函数里，外层站点既可能被误红、也可能借到假证据。
    let nested_closed = "fn t() {\n    assert!(xs.len() >= 3);\n    fn helper() {\n        assert!(xs.len() >= 3);\n    }\n    assert!(xs.iter().all(|x| *x > 0));\n}\n";
    let found_n = sites(nested_closed);
    assert_eq!(found_n.len(), 1, "对照夹具：只有外层 1 个 `.all(` 站点");
    assert!(
        has_bound(nested_closed, found_n[0]),
        "外层界在**已闭合的嵌套函数之前** ⇒ 必须认得出（窗口按'包住站点的 fn'取）"
    );
    let only_inner = "fn t() {\n    fn helper() {\n        assert!(xs.len() >= 3);\n    }\n    assert!(xs.iter().all(|x| *x > 0));\n}\n";
    let found_i = sites(only_inner);
    assert_eq!(found_i.len(), 1, "对照夹具：只有外层 1 个 `.all(` 站点");
    assert!(
        !has_bound(only_inner, found_i[0]),
        "⛔ 已闭合的嵌套函数里的同名界不得成为外层站点的证据（借邻居 ⇒ 假绿）"
    );
}

#[test]
fn every_file_that_contains_all_is_registered() {
    mark("every_file_that_contains_all_is_registered", "entered");
    let root = PathBuf::from(option_env!("CARGO_MANIFEST_DIR").unwrap_or("."));
    let registered: Vec<String> = SOURCES.iter().map(|(path, _)| (*path).to_owned()).collect();
    let mut scanned = 0usize;
    let mut unregistered: Vec<String> = Vec::new();
    for dir in ["src", "tests"] {
        let mut stack = vec![root.join(dir)];
        while let Some(next) = stack.pop() {
            let entries = std::fs::read_dir(&next)
                .unwrap_or_else(|error| panic!("目录必须可读 {}: {error}", next.display()));
            for entry in entries {
                let path = entry.expect("目录项").path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(std::ffi::OsStr::to_str) != Some("rs") {
                    continue;
                }
                scanned += 1;
                let text = std::fs::read_to_string(&path).expect("读源文件");
                if !mask_noncode(&text).contains(".all(") {
                    continue;
                }
                let relative = path
                    .strip_prefix(&root)
                    .expect("相对路径")
                    .to_string_lossy()
                    .replace('\\', "/");
                if !registered.contains(&relative) {
                    unregistered.push(relative);
                }
            }
        }
    }
    // 规模地板（R199 的口径：这是**覆盖面**读数，不是主守卫）：本 crate 现有 50 src + 125 tests。
    assert!(
        scanned >= 175,
        "被扫的 `.rs` 文件数 {scanned} 必须 ≥ 175（目录读不到会先 panic ⇒ 不会静默真空）"
    );
    assert!(
        unregistered.is_empty(),
        "以下文件含 `.all(` 却**未登记**进 SOURCES ⇒ 守卫有盲区（新站点会从底下溜过去）：{unregistered:?}"
    );
}
