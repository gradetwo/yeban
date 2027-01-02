//! UI 兜底、Aether 回调与动作、分轨导出 UI、帮助系统、缺音对话、插件面板与退出守卫。

#[allow(unused_imports)]
use super::*;

/// 无端口装配（`build_main_window`）的旧回调兜底：共享转发层把 Aether 回调
pub fn wire_ui_only_fallbacks(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_toggle_play({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                let playing = !ui.get_is_playing();
                ui.set_is_playing(playing);
                update_toast(
                    &ui,
                    if playing {
                        "[走带] 走带已启动"
                    } else {
                        "[走带] 走带已停止"
                    },
                );
            }
        }
    });
    ui.on_toggle_record({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                let rec = !ui.get_is_recording();
                ui.set_is_recording(rec);
                update_toast(
                    &ui,
                    if rec {
                        "[录音] 录音与回溯捕获已激活"
                    } else {
                        "[录音] 录音已关闭"
                    },
                );
            }
        }
    });
    ui.on_mixer_mute_toggle({
        let w = weak.clone();
        move |index: i32| {
            if let Some(ui) = w.upgrade() {
                flip_track_switch(&ui, index, true);
            }
        }
    });
    ui.on_mixer_solo_toggle({
        let w = weak.clone();
        move |index: i32| {
            if let Some(ui) = w.upgrade() {
                flip_track_switch(&ui, index, false);
            }
        }
    });
    ui.on_mixer_polarity_toggle({
        let w = weak.clone();
        move |index: i32| {
            if let Some(ui) = w.upgrade() {
                flip_track_polarity(&ui, index);
            }
        }
    });
    wire_track_arm(ui);
}

/// 兜底层的静音/独奏翻转：`tracks` 行与平行开关数组同翻，保持两处显示一致。
pub(super) fn flip_track_switch(ui: &MainWindow, index: i32, mute: bool) {
    let idx = ok_or_return!(usize::try_from(index));
    let tracks = ui.get_tracks();
    let mut t = some_or_return!(tracks.row_data(idx));
    let (now_on, label) = if mute {
        t.muted = !t.muted;
        (t.muted, "静音")
    } else {
        t.soloed = !t.soloed;
        (t.soloed, "独奏")
    };
    let msg = format!(
        "轨道 [{}] {label}: {}",
        t.name,
        if now_on { "开启" } else { "关闭" }
    );
    if let Some(vm) = tracks.as_any().downcast_ref::<VecModel<TrackData>>() {
        vm.set_row_data(idx, t);
    } else {
        let mut vec: Vec<TrackData> = (0..tracks.row_count())
            .filter_map(|i| tracks.row_data(i))
            .collect();
        if let Some(slot) = vec.get_mut(idx) {
            *slot = t;
        }
        ui.set_tracks(ModelRc::new(VecModel::from(vec)));
    }
    let switch_model = if mute {
        ui.get_track_mutes()
    } else {
        ui.get_track_solos()
    };
    if let Some(vm) = switch_model.as_any().downcast_ref::<VecModel<bool>>()
        && idx < vm.row_count()
    {
        vm.set_row_data(idx, now_on);
    } else {
        let mut switches: Vec<bool> = switch_model.iter().collect();
        if idx < switches.len() {
            switches[idx] = now_on;
        }
        if mute {
            ui.set_track_mutes(booleans(&switches));
        } else {
            ui.set_track_solos(booleans(&switches));
        }
    }
    update_toast(ui, msg);
}

/// 兜底层的极性反转翻转（T-FIX-2012329）：只翻 `tracks` 行的 `polarity_inverted`，
pub(super) fn flip_track_polarity(ui: &MainWindow, index: i32) {
    let idx = ok_or_return!(usize::try_from(index));
    let tracks = ui.get_tracks();
    let mut t = some_or_return!(tracks.row_data(idx));
    t.polarity_inverted = !t.polarity_inverted;
    let msg = format!(
        "轨道 [{}] 极性反转: {}",
        t.name,
        if t.polarity_inverted {
            "开启"
        } else {
            "关闭"
        }
    );
    if let Some(vm) = tracks.as_any().downcast_ref::<VecModel<TrackData>>() {
        vm.set_row_data(idx, t);
    } else {
        let mut vec: Vec<TrackData> = (0..tracks.row_count())
            .filter_map(|i| tracks.row_data(i))
            .collect();
        if let Some(slot) = vec.get_mut(idx) {
            *slot = t;
        }
        ui.set_tracks(ModelRc::new(VecModel::from(vec)));
    }
    update_toast(ui, msg);
}

/// 浏览器条目是否属于 Samples（素材池音频）分类。
fn browser_item_is_sample(ui: &MainWindow, name: &str) -> bool {
    use slint::Model as _;
    ui.get_browser_items()
        .iter()
        .find(|row| row.name.as_str() == name)
        .is_some_and(|row| row.tag.as_str() == "sample")
}

/// 样卡单击/试听的可见状态：不写工程、不改 dirty；无输出设备时明确说不可用。
fn set_browser_audition_status(ui: &MainWindow, name: &str, audio_output: bool) {
    let status = if audio_output {
        format!("试听：{name}（素材实时试听通道未接入，未播放；已选中，工程未修改）")
    } else {
        format!("试听不可用：{name}（无可用音频输出设备，未播放；已选中，工程未修改）")
    };
    ui.set_browser_selected_item(name.into());
    ui.set_browser_preview_status(status.clone().into());
    crate::toast::notify(ui, &status, false);
    ui.set_show_floating_toast(true);
}

/// 非采样条目（乐器/效果）的显式载入实现：单击非 Samples 行或显式摆放共用。
fn apply_browser_non_sample_load(ui: &MainWindow, name: &str) {
    let lower = name.to_ascii_lowercase();
    let track_id = ui.get_selected_track_index().max(1);
    if let Some(preset_id) = crate::bridge::find_physical_instrument_preset_id(name) {
        ui.invoke_track_instrument_change(track_id, preset_id.into());
        return;
    }
    if let Some(effect) = crate::bridge::BuiltinEffect::ALL
        .iter()
        .copied()
        .find(|fx| {
            fx.display_name().eq_ignore_ascii_case(name)
                || fx.fx_action_id().eq_ignore_ascii_case(name)
                || fx.group_id().eq_ignore_ascii_case(name)
        })
    {
        ui.invoke_track_instrument_change(track_id, effect.fx_action_id().into());
        return;
    }
    if lower.contains("multiband") || name.contains("多段压缩") {
        ui.invoke_track_instrument_change(track_id, "fx:multiband".into());
    } else if lower.contains("compressor") || lower.contains("comp") || name.contains("压缩") {
        ui.invoke_track_instrument_change(track_id, "fx:compressor".into());
    } else if lower.contains("limiter") || name.contains("限制") {
        ui.invoke_track_instrument_change(track_id, "fx:limiter".into());
    } else if lower.contains("gate") || name.contains("噪声门") {
        ui.invoke_track_instrument_change(track_id, "fx:gate".into());
    } else if lower.contains("pro-q") || lower.contains("eq") || name.contains("均衡") {
        ui.invoke_track_instrument_change(track_id, "fx:eq".into());
    } else if lower.contains("convolution") || name.contains("卷积") {
        ui.invoke_track_instrument_change(track_id, "fx:convolution".into());
    } else if lower.contains("reverb") || lower.contains("verb") || name.contains("混响") {
        ui.invoke_track_instrument_change(track_id, "fx:reverb".into());
    } else if lower.contains("sample delay") || name.contains("采样延迟") {
        ui.invoke_track_instrument_change(track_id, "fx:sample-delay".into());
    } else if lower.contains("delay") || name.contains("延迟") {
        ui.invoke_track_instrument_change(track_id, "fx:delay".into());
    } else if lower.contains("sub bass") || lower.contains("808") || lower.contains("bass") {
        ui.invoke_track_instrument_change(track_id, "synth:bass".into());
    } else if lower.contains("granulator") || lower.contains("wavetable") || lower.contains("synth")
    {
        ui.invoke_track_instrument_change(track_id, "synth:hollow".into());
    } else if lower.ends_with(".sfz") {
        ui.invoke_track_instrument_change(track_id, format!("sfz:{}", name).into());
    }
}

/// Aether 的**共享 UI-only 转发层**：15 个不依赖 `UndoPort` / 引擎 / 活投影的回调，
pub fn wire_aether_callbacks(ui: &MainWindow) {
    let weak = ui.as_weak();

    ui.on_transport_toggle_play({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                ui.invoke_toggle_play();
            }
        }
    });

    ui.on_transport_toggle_rec({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                ui.invoke_toggle_record();
            }
        }
    });

    ui.on_transport_rewind({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                ui.invoke_stop();
            }
        }
    });

    ui.on_transport_set_bpm({
        let w = weak.clone();
        move |bpm: i32| {
            if let Some(ui) = w.upgrade() {
                ui.invoke_bpm_commit(format!("{bpm}.00").into());
            }
        }
    });

    ui.on_transport_toggle_loop({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                ui.invoke_key_action("c".into(), false, false, false, false);
            }
        }
    });

    wire_trigger_shortcut(ui);

    ui.on_track_toggle_mute({
        let w = weak.clone();
        move |id: i32| {
            if let Some(ui) = w.upgrade() {
                ui.invoke_mixer_mute_toggle(id - 1);
            }
        }
    });

    ui.on_track_toggle_polarity({
        let w = weak.clone();
        move |id: i32| {
            if let Some(ui) = w.upgrade() {
                ui.invoke_mixer_polarity_toggle(id - 1);
            }
        }
    });

    ui.on_track_toggle_solo({
        let w = weak.clone();
        move |id: i32| {
            if let Some(ui) = w.upgrade() {
                ui.invoke_mixer_solo_toggle(id - 1);
            }
        }
    });

    ui.on_track_toggle_arm({
        let w = weak.clone();
        move |id: i32| {
            if let Some(ui) = w.upgrade() {
                let index = usize::try_from(id - 1).ok();
                let rows = ui.get_tracks();
                if let Some(index) = index
                    && let Some(mut row) = rows.row_data(index)
                {
                    row.armed = !row.armed;
                    rows.set_row_data(index, row);
                }
                ui.invoke_track_arm_toggle(id - 1);
            }
        }
    });

    ui.on_track_add_requested({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                ui.invoke_track_create_midi();
            }
        }
    });

    ui.on_track_selected({
        let w = weak.clone();
        move |id: i32| {
            if let Some(ui) = w.upgrade() {
                ui.set_selected_track_index(id);
                ui.invoke_track_select(id - 1);
            }
        }
    });

    ui.on_edit_tool_selected({
        let w = weak.clone();
        move |tool| {
            if let Some(ui) = w.upgrade() {
                let digit = match tool.as_str() {
                    "pointer" => 1,
                    "draw" | "pencil" => 2,
                    "split" | "knife" => 3,
                    "range" | "velocity" => 4,
                    "erase" | "eraser" => 5,
                    _ => 1,
                };
                ui.invoke_tool_selected(digit);
            }
        }
    });

    ui.on_piano_note_select({
        let w = weak.clone();
        move |id| {
            use slint::Model as _;
            let ui = try_upgrade_ui!(w);
            let ulids = ui.get_note_ulids();
            let count = ulids.row_count();
            let selected: Vec<bool> = (1..=count).map(|n| n as i32 == id).collect();
            let chosen_ulids: Vec<slint::SharedString> = ulids
                .iter()
                .enumerate()
                .filter_map(|(i, u)| selected.get(i).copied().filter(|v| *v).map(|_| u))
                .collect();
            let hits = chosen_ulids.len();
            ui.set_note_selected(ModelRc::new(VecModel::from(selected)));
            ui.set_selected_note_count(hits as i32);
            ui.set_selected_ulids(ModelRc::new(VecModel::from(chosen_ulids)));
            super::refresh_roll_dense_bitmap(&ui);
            ui.set_selected_clip_ulid("".into());
            ui.set_last_edit_surface("roll".into());
        }
    });

    ui.on_scene_trigger({
        let w = weak.clone();
        move |index| {
            if let Some(ui) = w.upgrade() {
                ui.invoke_scene_launch(index);
            }
        }
    });

    ui.on_browser_item_load({
        let w = weak.clone();
        move |name| {
            let ui = try_upgrade_ui!(w);
            if browser_item_is_sample(&ui, name.as_str()) {
                ui.set_browser_selected_item(name.clone());
                set_browser_audition_status(&ui, name.as_str(), false);
                return;
            }
            apply_browser_non_sample_load(&ui, name.as_str());
        }
    });

    ui.on_browser_item_audition({
        let w = weak.clone();
        move |name| {
            let ui = try_upgrade_ui!(w);
            ui.set_browser_selected_item(name.clone());
            set_browser_audition_status(&ui, name.as_str(), false);
        }
    });

    ui.on_browser_item_place({
        let w = weak.clone();
        move |name| {
            let ui = try_upgrade_ui!(w);
            if browser_item_is_sample(&ui, name.as_str()) {
                let names = ui.get_asset_pool_names();
                if let Some(index) = names.iter().position(|n| n.as_str() == name.as_str()) {
                    ui.invoke_asset_pool_place(i32::try_from(index).unwrap_or(i32::MAX));
                    return;
                }
                crate::toast::notify(
                    &ui,
                    format!("无法摆放：素材池里找不到「{}」", name.as_str()),
                    true,
                );
                ui.set_show_floating_toast(true);
                return;
            }
            apply_browser_non_sample_load(&ui, name.as_str());
        }
    });

    // T-FIX-2016697：走带栏点击热切换只问这一处（六档循环的唯一实现）。
    ui.on_next_buffer_samples(|current| {
        let current = u32::try_from(current).unwrap_or_default();
        i32::try_from(crate::settings::next_audio_buffer_size(current)).unwrap_or(64)
    });

    // T-FIX-2016853：走带栏缓冲行在真实装配（wire_audio_settings）接真实
    // 改档路径；无端口兜底不注册假动作（旧假热切换 + 编造 DSP CPU% 已删）。

    on_ui!(ui, on_ara_bind_drain_requested, weak, move || {
        let ui = try_upgrade_ui!(weak);
        let state = some_or_return!(PLUGIN_PANEL_STATE.with(|slot| slot.borrow().clone()));
        let message = {
            let mut state_borrow = state.borrow_mut();
            let rx = some_or_return!(state_borrow.bind_rx.as_ref());
            match rx.try_recv() {
                Ok(message) => {
                    state_borrow.bind_rx = None;
                    Some(message)
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    state_borrow.bind_rx = None;
                    ui.set_ara_progress(0.0);
                    ui.set_ara_status("ARA 绑定线程异常结束；会话未登记".into());
                    return;
                }
            }
        };
        let message = some_or_return!(message);
        let stale = match &message {
            AraBindMessage::Done { generation, .. }
            | AraBindMessage::Failed { generation, .. }
            | AraBindMessage::Cancelled { generation } => *generation != state.borrow().generation,
        };
        if stale {
            ui.set_ara_progress(0.0);
            return;
        }
        match message {
            AraBindMessage::Done {
                id,
                session,
                bytes,
                summary,
                ..
            } => {
                if state
                    .borrow()
                    .bind_cancel
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    ui.set_ara_progress(0.0);
                    ui.set_ara_status("ARA 绑定已取消（会话未登记）".into());
                    return;
                }
                let mut state_borrow = state.borrow_mut();
                state_borrow.ara.adopt(id.clone(), *session, bytes);
                state_borrow.ara_rows.push(AraRowState {
                    id: id.clone(),
                    factory: format!(
                        "{} v{} · {}Hz · {} 帧",
                        summary.factory_name,
                        summary.factory_version,
                        summary.sample_rate,
                        summary.frames
                    ),
                    state: "已绑定".to_owned(),
                    detail: String::new(),
                });
                let index = state_borrow.ara_rows.len() - 1;
                state_borrow.selected_ara = Some(index);
                ui.set_ara_rows(ModelRc::new(VecModel::from(ara_ui_rows(
                    &state_borrow.ara_rows,
                ))));
                ui.set_ara_selected_row(index as i32);
                ui.set_ara_progress(1.0);
                ui.set_ara_status(format!("已绑定 {id}").into());
                ui.set_ara_query_result("".into());
                ui.set_ara_result(
                    format!(
                        "{} v{} · {} 帧 @ {} Hz · 循环 {} · {}",
                        summary.factory_name,
                        summary.factory_version,
                        summary.frames,
                        summary.sample_rate,
                        summary.loop_iterations,
                        if summary.muted { "静音" } else { "非静音" }
                    )
                    .into(),
                );
            }
            AraBindMessage::Failed { error, .. } => {
                ui.set_ara_progress(0.0);
                ui.set_ara_status(error.into());
                ui.set_ara_result("".into());
            }
            AraBindMessage::Cancelled { .. } => {
                ui.set_ara_progress(0.0);
                ui.set_ara_status("ARA 绑定已取消（会话未登记）".into());
            }
        }
    });

    ui.on_ara_bind_cancel({
        move || {
            let state = some_or_return!(PLUGIN_PANEL_STATE.with(|slot| slot.borrow().clone()));
            if state.borrow().bind_rx.is_none() {
                return;
            }
            state
                .borrow()
                .bind_cancel
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });
}

/// 把新 UI 的显示属性与契约面(旧接线写入)对齐。
pub fn sync_aether_display(ui: &MainWindow) {
    let playing = ui.get_playing();
    if ui.get_is_playing() != playing {
        ui.set_is_playing(playing);
    }
    let recording = ui.get_recording();
    if ui.get_is_recording() != recording {
        ui.set_is_recording(recording);
    }
    let cycle = ui.get_cycle_enabled();
    if ui.get_is_looping() != cycle {
        ui.set_is_looping(cycle);
    }
    let timecode = ui.get_timecode();
    if ui.get_timecode_text() != timecode {
        ui.set_timecode_text(timecode);
    }
    // `apply_view_domains` 已直接从数值 `view.bpm_millis` 写入 `bpm_val`；
    // 仅在尚未写入（`<= 0`）时兜底回退，消除心跳热路径上的字符串解析往返。
    if ui.get_bpm_val() <= 0 {
        let bpm = ui
            .get_bpm_display()
            .as_str()
            .parse::<f32>()
            .unwrap_or(120.0)
            .round() as i32;
        if bpm > 0 {
            ui.set_bpm_val(bpm);
        }
    }
}

pub(super) fn tool_name_for_digit(digit: u8) -> &'static str {
    match digit {
        1 => "pointer",
        2 => "draw",
        3 => "split",
        4 => "range",
        5 => "erase",
        _ => "pointer",
    }
}

pub(super) fn parse_pitch_name(name: &str) -> Option<u8> {
    let trimmed = name.trim();
    let mut chars = trimmed.chars();
    let letter = chars.next()?;
    let base: i32 = match letter.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut rest = chars.as_str();
    let accidental: i32 =
        if let Some(after) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
            rest = after;
            1
        } else if let Some(after) = rest.strip_prefix('b').or_else(|| rest.strip_prefix('♭')) {
            rest = after;
            -1
        } else {
            0
        };
    let octave = rest.trim().parse::<i32>().ok()?;
    let midi = (octave + 1) * 12 + base + accidental;
    u8::try_from(midi).ok().filter(|&p| p <= 127)
}

pub(super) fn parse_chord_pitches(chord: &str) -> Result<Vec<u8>, String> {
    let trimmed = chord.trim();
    let mut chars = trimmed.chars();
    let letter = some_or_return!(chars.next(), Err("和弦为空".into()));
    let base = match letter.to_ascii_uppercase() {
        'C' => 0_i32,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(format!("无法识别和弦根音“{chord}”")),
    };
    let mut rest = chars.as_str();
    let accidental: i32 =
        if let Some(after) = rest.strip_prefix('#').or_else(|| rest.strip_prefix('♯')) {
            rest = after;
            1
        } else if let Some(after) = rest.strip_prefix('b').or_else(|| rest.strip_prefix('♭')) {
            rest = after;
            -1
        } else {
            0
        };

    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    let (octave, quality) = if digits_len > 0 {
        let digits = &rest[..digits_len];
        let tail = &rest[digits_len..];
        let digits_are_quality = (matches!(digits, "7" | "9" | "11" | "13")
            && (tail.is_empty()
                || tail.starts_with('#')
                || tail.starts_with('b')
                || tail.starts_with('♯')
                || tail.starts_with('♭')
                || tail.chars().next().is_some_and(|c| c.is_ascii_alphabetic())))
            || (digits == "6"
                && (tail.is_empty() || tail.starts_with('/') || tail.starts_with('9')))
            || digits == "69";
        if digits_are_quality {
            (4_i32, rest.trim())
        } else {
            let parsed = digits
                .parse::<i32>()
                .map_err(|_| format!("无法解析和弦“{chord}”的八度"))?;
            (parsed, tail.trim())
        }
    } else {
        (4_i32, rest.trim())
    };

    let root = (octave + 1) * 12 + base + accidental;
    let intervals = parse_chord_quality(quality, chord)?;
    let mut pitches = Vec::with_capacity(intervals.len());
    for interval in intervals {
        let pitch = root + interval;
        if !(0..=127).contains(&pitch) {
            return Err(format!("和弦“{chord}”超出 MIDI 音域"));
        }
        pitches.push(pitch as u8);
    }
    if pitches.is_empty() {
        return Err(format!("和弦“{chord}”没有可用音高"));
    }
    Ok(pitches)
}

pub(super) fn parse_chord_quality(quality: &str, chord: &str) -> Result<Vec<i32>, String> {
    let normalized = quality
        .trim()
        .to_ascii_lowercase()
        .replace('♯', "#")
        .replace('♭', "b");
    let mut rest = normalized.as_str();
    if rest.is_empty() {
        return Ok(vec![0, 4, 7]);
    }

    let mut intervals = vec![0];
    let mut major_seventh = false;
    let mut has_seventh = false;
    if let Some(r) = rest.strip_prefix("sus2") {
        intervals.extend([2, 7]);
        rest = r;
    } else if let Some(r) = rest.strip_prefix("sus4") {
        intervals.extend([5, 7]);
        rest = r;
    } else if let Some(r) = rest.strip_prefix("dim7") {
        intervals.extend([3, 6, 9]);
        has_seventh = true;
        rest = r;
    } else if let Some(r) = rest.strip_prefix("dim").or_else(|| rest.strip_prefix('o')) {
        intervals.extend([3, 6]);
        rest = r;
    } else if let Some(r) = rest.strip_prefix("aug").or_else(|| rest.strip_prefix('+')) {
        intervals.extend([4, 8]);
        rest = r;
    } else if let Some(r) = rest.strip_prefix("maj") {
        intervals.extend([4, 7]);
        major_seventh = true;
        rest = r;
    } else if let Some(r) = rest.strip_prefix("min") {
        intervals.extend([3, 7]);
        rest = r;
    } else if let Some(r) = rest.strip_prefix('m') {
        intervals.extend([3, 7]);
        rest = r;
    } else {
        intervals.extend([4, 7]);
    }

    if let Some(r) = rest.strip_prefix("maj7") {
        intervals.push(11);
        has_seventh = true;
        rest = r;
    } else if let Some(r) = rest.strip_prefix('7') {
        intervals.push(if major_seventh { 11 } else { 10 });
        has_seventh = true;
        rest = r;
    } else if let Some(r) = rest.strip_prefix("maj") {
        intervals.push(11);
        has_seventh = true;
        rest = r;
    }

    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("add9") {
            intervals.push(14);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("sus4") {
            if intervals.len() >= 3 {
                intervals[1] = 5;
                intervals[2] = 7;
            }
            rest = r;
        } else if let Some(r) = rest.strip_prefix("sus2") {
            if intervals.len() >= 3 {
                intervals[1] = 2;
                intervals[2] = 7;
            }
            rest = r;
        } else if let Some(r) = rest.strip_prefix("9") {
            ensure_chord_seventh(&mut intervals, &mut has_seventh, major_seventh);
            intervals.push(14);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("11") {
            ensure_chord_seventh(&mut intervals, &mut has_seventh, major_seventh);
            intervals.extend([14, 17]);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("13") {
            ensure_chord_seventh(&mut intervals, &mut has_seventh, major_seventh);
            intervals.extend([14, 21]);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("6/9").or_else(|| rest.strip_prefix("69")) {
            intervals.extend([9, 14]);
            rest = r;
        } else if let Some(r) = rest.strip_prefix('6') {
            intervals.push(9);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("#9") {
            ensure_chord_seventh(&mut intervals, &mut has_seventh, major_seventh);
            intervals.push(15);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("b9") {
            ensure_chord_seventh(&mut intervals, &mut has_seventh, major_seventh);
            intervals.push(13);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("#11") {
            intervals.push(18);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("b11") {
            intervals.push(16);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("#13") {
            intervals.push(22);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("b13") {
            intervals.push(20);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("#5") {
            if intervals.len() >= 3 {
                intervals[2] = 8;
            }
            rest = r;
        } else if let Some(r) = rest.strip_prefix("b5") {
            if intervals.len() >= 3 {
                intervals[2] = 6;
            }
            rest = r;
        } else {
            return Err(format!(
                "无法解析和弦“{chord}”的质量“{quality}”（剩余“{rest}”）"
            ));
        }
    }
    Ok(intervals)
}

pub(super) fn ensure_chord_seventh(
    intervals: &mut Vec<i32>,
    has_seventh: &mut bool,
    major_seventh: bool,
) {
    if !*has_seventh {
        intervals.push(if major_seventh { 11 } else { 10 });
        *has_seventh = true;
    }
}

pub(super) fn resolve_roll_target(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
) -> Result<(yeban_model::EntityId, yeban_model::EntityId), String> {
    let displayed = display_track(ui, project);
    let selected_clip = ui.get_selected_clip_ulid();
    let selected_clip = selected_clip.as_str().trim();
    if !selected_clip.is_empty()
        && let Some((track_id, _, placement)) = clip_placement_for(project, selected_clip)
        && displayed.is_none_or(|t| t.id == track_id)
        && matches!(
            project
                .clip_pool
                .get(&placement.clip_id)
                .map(|entry| &entry.content),
            Some(yeban_model::project::ClipContent::Midi { .. })
        )
    {
        return Ok((track_id, placement.clip_id));
    }
    if let Some(track) = displayed {
        if track.kind != yeban_model::project::TrackKind::Midi {
            return Err(format!("当前轨道“{}”不是 MIDI 轨道", track.name));
        }
        if let Some(clip_id) = track.clips.values().find_map(|placement| {
            matches!(
                project
                    .clip_pool
                    .get(&placement.clip_id)
                    .map(|entry| &entry.content),
                Some(yeban_model::project::ClipContent::Midi { .. })
            )
            .then_some(placement.clip_id)
        }) {
            return Ok((track.id, clip_id));
        }
        return Err(format!(
            "轨道“{}”尚无 MIDI 片段，请先双击该轨时间轴空白处创建片段（或点控制台设备架的「+ 片段」）后再写音符",
            track.name
        ));
    }
    Err("当前工程没有可编辑的 MIDI 片段，请先在 MIDI 轨双击时间轴空白处创建片段".to_owned())
}

pub(super) fn instrument_display_label(inst: &str) -> String {
    if let Some(name) = crate::bridge::physical_instrument_preset_label(inst) {
        return name;
    }
    if let Some((name, _)) = crate::bridge::synth_preset_definition(inst) {
        return name;
    }
    match inst {
        "fx:eq" => "Parametric EQ".to_owned(),
        "fx:reverb" => "Reverb".to_owned(),
        "fx:compressor" | "fx:comp" => "Compressor".to_owned(),
        "fx:delay" => "Delay".to_owned(),
        "fx:gate" => "Noise Gate".to_owned(),
        "sfz:default" => "SFZ 采样库...".to_owned(),
        _ => inst
            .strip_prefix("sfz:")
            .unwrap_or(inst)
            .rsplit('/')
            .next()
            .unwrap_or(inst)
            .to_owned(),
    }
}

pub(super) fn update_control_room_status(ui: &MainWindow, toggled: &str) {
    let dim = ui.get_control_room_dim();
    let mono = ui.get_control_room_mono();
    let side = ui.get_control_room_side();
    let msg = format!(
        "控制室监听({toggled}) · DIM={} · MONO={} · SIDE={}",
        if dim { "开(-20dB)" } else { "关" },
        if mono { "开" } else { "关" },
        if side { "开" } else { "关" },
    );
    ui.set_status_selection(msg.clone().into());
    update_toast(ui, format!("[控制室] {msg}"));
}

pub(super) fn select_aether_track_for_action(ui: &MainWindow, id: i32) {
    if id > 0 && ui.get_selected_track_index() != id {
        ui.set_selected_track_index(id);
        ui.invoke_track_select(id - 1);
    }
}

/// 由 pitch 范围算 16 行窗口的 `roll_base_pitch`：
pub(super) fn roll_base_for_pitch_range(lo: u8, hi: u8) -> u8 {
    let lane_count = crate::bridge::PITCH_LANE_COUNT as u8;
    let span = hi.saturating_sub(lo);
    let base = if span < lane_count {
        lo.saturating_sub((lane_count - 1 - span).min(2))
    } else {
        lo.saturating_add(span / 2).saturating_sub(lane_count / 2)
    };
    base.min(127 - (lane_count - 1))
}

/// 由片段起始 tick 算卷帘横向 scroll（片段起点留 16px 边距）。
pub(super) fn roll_scroll_for_tick(ui: &MainWindow, start_tick: u64) -> f32 {
    let tpp = roll_ticks_per_pixel(ui).max(1);
    let px = crate::bridge::tick_to_px(start_tick, tpp)
        .map(|v| v as f32)
        .unwrap_or(0.0);
    (px - 16.0).max(0.0)
}

/// 编曲时间线**实际可见宽**（px）。
pub(super) fn arrangement_viewport_px(ui: &MainWindow) -> f32 {
    let reported = ui.get_arrangement_timeline_px();
    if reported.is_finite() && reported > 0.0 {
        return reported;
    }
    let width = slint::ComponentHandle::window(ui).size().width as f32;
    if width.is_finite() && width > 0.0 {
        width
    } else {
        0.0
    }
}

/// 一段 tick 区间在**当前** scroll 下是否与视口有交集（半开区间）。
pub(super) fn tick_range_intersects_view(ui: &MainWindow, start_tick: u64, end_tick: u64) -> bool {
    let viewport = arrangement_viewport_px(ui);
    if viewport <= 0.0 {
        return true;
    }
    let tpp = roll_ticks_per_pixel(ui).max(1);
    let start_px = ok_or_return!(crate::bridge::tick_to_px(start_tick, tpp), true);
    let end_px = ok_or_return!(crate::bridge::tick_to_px(end_tick, tpp), true);
    let scroll = ui.get_roll_scroll_x();
    let start_px = start_px as f32;
    let end_px = end_px as f32;
    end_px > scroll && start_px < scroll + viewport
}

/// 选中**屏外片段**时的最小滚动目标：能看见整段就让它贴边（留 16px），
pub(super) fn clip_reveal_scroll(ui: &MainWindow, start_tick: u64, end_tick: u64) -> Option<f32> {
    if tick_range_intersects_view(ui, start_tick, end_tick) {
        return None;
    }
    let viewport = arrangement_viewport_px(ui);
    if viewport <= 0.0 {
        return None;
    }
    let tpp = roll_ticks_per_pixel(ui).max(1);
    let start_px = crate::bridge::tick_to_px(start_tick, tpp).ok()? as f32;
    let end_px = crate::bridge::tick_to_px(end_tick, tpp).ok()? as f32;
    let current = ui.get_roll_scroll_x();
    let mut target = if start_px >= current + viewport {
        if end_px - start_px <= viewport {
            (end_px + 16.0 - viewport).max(0.0)
        } else {
            (start_px - 16.0).max(0.0)
        }
    } else {
        (start_px - 16.0).max(0.0)
    };
    let content = ui.get_arrangement_content_px();
    if content.is_finite() && content > 0.0 {
        target = target.min((content - viewport).max(0.0));
    }
    Some(target.max(0.0))
}

/// 把卷帘音高窗口取景到 `[lo, hi]`（**唯一**的取景公式落点：选轨联动与
pub(super) fn frame_roll_pitch_to_range(ui: &MainWindow, lo: u8, hi: u8) {
    apply_roll_pitch_range(ui, roll_base_for_pitch_range(lo, hi));
}

/// 当前卷帘作用域的**取景键 + 音高范围**：作用域优先级与 `apply_view` 的音符
pub(super) fn roll_scope_key_and_range(
    ui: &MainWindow,
    view: &ViewState,
) -> (String, Option<(u8, u8)>) {
    let (key, allowed): (String, Option<std::collections::BTreeSet<&str>>) =
        if let Some(scope) = roll_scope(ui, view) {
            (
                format!("clip:{scope}"),
                Some(std::collections::BTreeSet::from([scope])),
            )
        } else if let Some(track_id) = view.selected_track.as_deref() {
            match view.tracks.iter().position(|track| track.id == track_id) {
                Some(index) => {
                    let allowed = view
                        .clips
                        .iter()
                        .filter(|clip| clip.track_index == index)
                        .map(|clip| clip.clip_id.as_str())
                        .collect();
                    (format!("track:{track_id}"), Some(allowed))
                }
                None => ("all".to_string(), None),
            }
        } else {
            ("all".to_string(), None)
        };
    let mut lo: Option<u8> = None;
    let mut hi: Option<u8> = None;
    for note in &view.notes {
        if allowed
            .as_ref()
            .is_some_and(|set| !set.contains(note.clip_id.as_ref()))
        {
            continue;
        }
        lo = Some(lo.map_or(note.pitch, |x| x.min(note.pitch)));
        hi = Some(hi.map_or(note.pitch, |x| x.max(note.pitch)));
    }
    (key, lo.zip(hi))
}

/// ⭐ **作用域变了才重取景**（2026-11-23 Wang 实证）：先 O(1) 比对作用域键，未变直接返回，避免每次 `apply_view` 扫全工程音符。
pub(super) fn reframe_roll_pitch_if_scope_changed(ui: &MainWindow, view: &ViewState) {
    let scope_key: String = if let Some(scope) = roll_scope(ui, view) {
        format!("clip:{scope}")
    } else if let Some(track_id) = view.selected_track.as_deref() {
        if view.tracks.iter().any(|track| track.id == track_id) {
            format!("track:{track_id}")
        } else {
            "all".to_string()
        }
    } else {
        "all".to_string()
    };
    if ui.get_roll_framed_scope().as_str() == scope_key {
        return;
    }
    let (key, range) = roll_scope_key_and_range(ui, view);
    ui.set_roll_framed_scope(key.into());
    match range {
        Some((lo, hi)) => frame_roll_pitch_to_range(ui, lo, hi),
        None => {
            apply_roll_pitch_range(ui, crate::bridge::PITCH_LANE_BASE);
        }
    }
}

/// 选轨时的**卷帘精准联动**：把卷帘横向滚到该轨**首个音符**（⛔ 不是摆放起点 —— 摆放可以从 0 起而音符在很后面），纵向把
pub(super) fn first_note_tick_on_track(
    project: &yeban_model::YebanProjectV1,
    track_id: yeban_model::EntityId,
) -> Option<u64> {
    let track = project.tracks.get(&track_id)?;
    let mut first: Option<u64> = None;
    for placement in track.clips.values() {
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        let yeban_model::project::ClipContent::Midi { notes } = &entry.content else {
            continue;
        };
        for note in notes.values() {
            let absolute = placement.start_tick.saturating_add(note.start_tick);
            first = Some(first.map_or(absolute, |tick| tick.min(absolute)));
        }
    }
    first
}

pub(super) fn roll_focus_on_track(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    track_id: &str,
) -> bool {
    let tid = ok_or_return!(track_id.parse::<yeban_model::EntityId>(), false);
    let track = some_or_return!(project.tracks.get(&tid), false);
    let mut lo: Option<u8> = None;
    let mut hi: Option<u8> = None;
    for placement in track.clips.values() {
        let entry = some_or_continue!(project.clip_pool.get(&placement.clip_id));
        let yeban_model::project::ClipContent::Midi { notes } = &entry.content else {
            continue;
        };
        if notes.is_empty() {
            continue;
        }
        for note in notes.values() {
            lo = Some(lo.map_or(note.pitch, |x| x.min(note.pitch)));
            hi = Some(hi.map_or(note.pitch, |x| x.max(note.pitch)));
        }
    }
    let (Some(lo), Some(hi)) = (lo, hi) else {
        return false;
    };
    let start_tick = some_or_return!(first_note_tick_on_track(project, tid), false);
    let lane_count = crate::bridge::PITCH_LANE_COUNT as u8;
    let span = hi.saturating_sub(lo);
    frame_roll_pitch_to_range(ui, lo, hi);
    if span >= lane_count {
        ui.set_module_status(
            format!(
                "卷帘已对准该轨音区（{lo}–{hi}，跨 {span} 半音，超出 16 行窗口，可纵向滚动查看）"
            )
            .into(),
        );
        ui.set_module_status_succeeded(true);
    }
    let viewport = arrangement_viewport_px(ui);
    let in_view = if viewport > 0.0 {
        let tpp = roll_ticks_per_pixel(ui).max(1);
        crate::bridge::tick_to_px(start_tick, tpp).is_ok_and(|px| {
            let px = px as f32;
            px >= ui.get_roll_scroll_x() && px <= ui.get_roll_scroll_x() + viewport
        })
    } else {
        true
    };
    if !in_view {
        ui.set_roll_scroll_x(roll_scroll_for_tick(ui, start_tick));
    }
    true
}

/// 选片段时的**横向精准联动**：滚到该片段起点。
pub(super) fn roll_focus_on_clip(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    clip_ulid: &str,
) -> bool {
    let Some((_, _, placement)) = clip_placement_for(project, clip_ulid) else {
        return false;
    };
    let end_tick = placement
        .start_tick
        .saturating_add(placement.duration_ticks);
    let target = some_or_return!(
        clip_reveal_scroll(ui, placement.start_tick, end_tick),
        false
    );
    let fallback = roll_scroll_for_tick(ui, placement.start_tick);
    let target = if target.is_finite() { target } else { fallback };
    ui.set_roll_scroll_x(target);
    let feedback = "已滚动定位到视口外的选中片段";
    ui.set_module_status(feedback.into());
    ui.set_module_status_text(feedback.into());
    ui.set_module_status_succeeded(true);
    true
}

/// ⭐ T-FIX-2006233：step sequencer 的行号↔音高是**固定 84 基**（`row = 84 - pitch`），
pub(super) const PIANO_STEP_PITCH_BASE: i32 = 84;

#[must_use]
pub(super) fn piano_step_pitch(row: i32) -> Option<u8> {
    if !(0..=PIANO_STEP_PITCH_BASE).contains(&row) {
        return None;
    }
    u8::try_from(PIANO_STEP_PITCH_BASE - row).ok()
}

pub(super) fn roll_base_pitch(ui: &MainWindow) -> u8 {
    let raw = ui.get_roll_base_pitch();
    u8::try_from(raw.clamp(0, 112)).unwrap_or(crate::bridge::PITCH_LANE_BASE)
}

/// 音高 → 卷帘行号：`pitch_for_roll_row_with_base` 的逆映射。
pub(super) fn roll_row_for_pitch(ui: &MainWindow, pitch: u8) -> i32 {
    i32::from(roll_base_pitch(ui)) + (crate::bridge::PITCH_LANE_COUNT - 1) - i32::from(pitch)
}

pub(super) fn apply_roll_pitch_range(ui: &MainWindow, next: u8) -> String {
    ui.set_roll_base_pitch(i32::from(next));
    let (min_pitch, max_pitch) = roll_visible_pitch_window(ui);
    ui.set_roll_min_pitch(i32::from(min_pitch));
    ui.set_roll_max_pitch(i32::from(max_pitch));
    let top_pitch = next.saturating_add((crate::bridge::PITCH_LANE_COUNT - 1) as u8);
    let range_label = format!("{} – {}", midi_pitch_name(next), midi_pitch_name(top_pitch));
    ui.set_roll_pitch_range_label(range_label.clone().into());
    let mut labels = Vec::with_capacity(crate::bridge::PITCH_LANE_COUNT as usize);
    let mut whites = Vec::with_capacity(crate::bridge::PITCH_LANE_COUNT as usize);
    for lane in 0..crate::bridge::PITCH_LANE_COUNT {
        if let Some(p) = crate::bridge::pitch_for_lane_with_base(lane, next) {
            labels.push(slint::SharedString::from(roll_key_sharp_label(p)));
            whites.push(is_white_midi_key(p));
        }
    }
    ui.set_roll_lane_key_labels(slint::ModelRc::new(slint::VecModel::from(labels)));
    ui.set_roll_lane_is_white(slint::ModelRc::new(slint::VecModel::from(whites)));
    range_label
}

pub(super) fn roll_key_sharp_label(pitch: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = i32::from(pitch / 12) - 1;
    format!("{}{}", NAMES[usize::from(pitch % 12)], octave)
}

pub(super) fn is_white_midi_key(pitch: u8) -> bool {
    matches!(pitch % 12, 0 | 2 | 4 | 5 | 7 | 9 | 11)
}

pub(super) fn track_audibility_warning(
    project: &yeban_model::YebanProjectV1,
    track_id: yeban_model::EntityId,
) -> Option<&'static str> {
    let track = project.tracks.get(&track_id)?;
    if project.track_effective_mute(track_id) {
        return Some("当前轨道处于静音 (Mute)");
    }
    if !project.track_is_audible(track_id) {
        return Some("其它轨道正在 Solo，当前轨已静音");
    }
    if track.volume_db <= -60.0 {
        return Some("当前轨道推子已拉至最小 (-∞ dB)");
    }
    None
}

pub(super) fn track_can_play_pitches(
    track: &yeban_model::project::TrackV3,
    pitches: &[u8],
) -> bool {
    if track.mute || track.volume_db <= -60.0 {
        return false;
    }
    if let Some(drums) = yeban_engine::drums::DrumsParams::from_devices(&track.devices) {
        return !pitches.is_empty()
            && pitches
                .iter()
                .any(|p| drums.notes().voice_for(*p).is_some());
    }
    true
}

pub(super) fn track_audible_for_pitches(
    project: &yeban_model::YebanProjectV1,
    track: &yeban_model::project::TrackV3,
    pitches: &[u8],
    any_solo: bool,
) -> bool {
    if track.id == project.master_bus_track_id {
        return false;
    }
    if any_solo && !track.solo && !track.solo_safe {
        return false;
    }
    track_can_play_pitches(track, pitches)
}

/// 冻结/解冻被拒的统一出口：toast 里给**具体原因**，detail 走可复制通道。
///
/// `message` 已按当前界面语言本地化（含原因），`detail` 是原始原因（供「复制详情」）。
/// Aether 冻结动作的处置判定（T-FIX-2017665 / 审计 549 R3）：已冻结与无目标
/// 都必须响亮提示，绝不构造等值 `SetTrackFrozen` 冒充新冻结、也不静默返回。
#[derive(Debug, PartialEq, Eq)]
enum FreezeBounceDecision {
    /// 解析不到目标轨（无工程 / 轨不在工程里）。
    NoTrack,
    /// 目标轨已冻结：提示已冻结，不重复烘焙。
    AlreadyFrozen,
    /// 未冻结：提交 `SetTrackFrozen`；提交失败（如主总线）由调用方响亮报错。
    Proceed,
}

fn freeze_bounce_decision(old_frozen: Option<bool>) -> FreezeBounceDecision {
    match old_frozen {
        None => FreezeBounceDecision::NoTrack,
        Some(true) => FreezeBounceDecision::AlreadyFrozen,
        Some(false) => FreezeBounceDecision::Proceed,
    }
}

fn report_freeze_failure(ui: &MainWindow, message: String, detail: String) {
    ui.set_module_status(message.clone().into());
    ui.set_module_status_text(message.clone().into());
    ui.set_module_status_succeeded(false);
    crate::toast::notify(ui, message, true);
    ui.set_toast_detail_text(detail.into());
    ui.set_toast_action_label(crate::tr!("复制详情").into());
    ui.set_toast_action_visible(true);
    ui.set_toast_action_copies_details(true);
    ui.set_show_floating_toast(true);
}

/// 冻结动作收尾的 GUI 结局（F3：`Deferred` 不得被当成烘焙完成）。
enum FreezeBakeActionOutcome {
    Baked,
    Skipped,
    Deferred,
    Failed,
}

/// 冻结后把「烘焙跳过」从 stderr 抬到 GUI：点名轨道 + 原因，回退实时声源。
///
/// 烘焙仍由 `EngineHost` 唯一执行（本函数只 publish 一次并读 `frozen_bake_report()`），
/// ⛔ 不在这里另起一口烘焙器。`Deferred` 时登记目标轨，由异步结果落终态后经 GUI 心跳响亮提示。
fn report_freeze_bake_skip(
    ui: &MainWindow,
    port: &UndoPort,
    engine: &Rc<RefCell<EngineHost>>,
    track_id: EntityId,
) -> FreezeBakeActionOutcome {
    match publish_project_for_audition(port, engine) {
        Some(Ok(PublishOutcome::Deferred)) => {
            engine.borrow_mut().watch_deferred_freeze_bake(track_id);
            return FreezeBakeActionOutcome::Deferred;
        }
        Some(Ok(PublishOutcome::Published(_))) => {}
        Some(Err(error)) => {
            let reason = error.to_string();
            report_freeze_failure(ui, crate::trf!("冻结失败：{}", reason.clone()), reason);
            return FreezeBakeActionOutcome::Failed;
        }
        None => {
            if !engine.borrow().has_engine() {
                report_freeze_failure(
                    ui,
                    crate::tr!("音频引擎未连接：无法播放。"),
                    "音频引擎未连接".to_owned(),
                );
                return FreezeBakeActionOutcome::Failed;
            }
        }
    }
    let (reason, baked) = {
        let host = engine.borrow();
        let report = host.frozen_bake_report();
        (
            report
                .skipped
                .iter()
                .find(|skip| skip.track == track_id)
                .map(|skip| skip.reason.clone()),
            report.baked.iter().any(|baked| baked.track == track_id),
        )
    };
    if let Some(reason) = reason {
        let label = port
            .with_project(|project| freeze_track_label(project, track_id))
            .unwrap_or_else(|| track_id.to_canonical_string());
        report_freeze_bake_skip_named(ui, &label, reason);
        return FreezeBakeActionOutcome::Skipped;
    }
    if baked {
        return FreezeBakeActionOutcome::Baked;
    }
    // 报告里既没写成功也没写跳过 ⇒ 烘焙还没落终态（例如后台仍在写 WAV）：
    // 绝不能提前报“烘焙完成”；登记异步通知，等终态报告到达再报。
    engine.borrow_mut().watch_deferred_freeze_bake(track_id);
    FreezeBakeActionOutcome::Deferred
}

/// 把异步落终态的冻结烘焙通知（跳过或完成）投到 GUI。
pub(super) fn announce_freeze_bake_notices(
    ui: &MainWindow,
    project: &YebanProjectV1,
    notices: Vec<crate::engine_host::FrozenBakeNotice>,
) {
    for notice in notices {
        if let Some(reason) = notice.skipped_reason {
            let label = freeze_track_label(project, notice.track);
            report_freeze_bake_skip_named(ui, &label, reason);
        } else {
            update_toast(ui, crate::tr!("已冻结当前轨（烘焙完成）"));
        }
    }
}

/// 「烘焙跳过」提示的唯一文案/详情格式（同步与异步路径共用）。
fn report_freeze_bake_skip_named(ui: &MainWindow, label: &str, reason: String) {
    let message = crate::trf!(
        "冻结烘焙跳过：轨道「{}」未烘焙，已回退实时声源；原因：{}",
        label,
        reason.clone()
    );
    report_freeze_failure(ui, message, reason);
}

/// 报错时点名轨道用的标签：轨名优先，空名回退工程内 ULID。
fn freeze_track_label(project: &YebanProjectV1, track_id: EntityId) -> String {
    project
        .tracks
        .get(&track_id)
        .map(|track| track.name.trim())
        .filter(|name| !name.is_empty())
        .map_or_else(
            || track_id.to_canonical_string(),
            std::string::ToString::to_string,
        )
}

pub(super) fn publish_project_for_audition(
    port: &UndoPort,
    engine: &Rc<RefCell<EngineHost>>,
) -> Option<Result<PublishOutcome, EngineHostError>> {
    let mark = crate::engine_host::EditMark::from_display(&port.display());
    let should = {
        let host = engine.borrow();
        host.has_engine() && host.should_publish(mark)
    };
    if should {
        port.with_project(|project| engine.borrow_mut().publish_project(project, mark))
    } else {
        None
    }
}

/// 解析试听目标轨并补齐最小可发声链路：
pub(super) fn resolve_and_prepare_audition_target(
    ui: &MainWindow,
    port: &UndoPort,
    engine: &Rc<RefCell<EngineHost>>,
    pitches: &[u8],
    prepare: bool,
) -> Option<(yeban_model::EntityId, Option<&'static str>)> {
    enum PrepStep {
        Done,
        CreateMidiTrack(Result<Vec<yeban_model::ops::Op>, ()>),
        InstallInstrument(Vec<yeban_model::ops::Op>),
    }

    let selected = selected_track_id(ui);
    let step1 = port.with_project(|project| {
        if crate::bridge::display_track(project, selected.as_deref()).is_none() {
            PrepStep::CreateMidiTrack(
                crate::bridge::track_create_ops(project, crate::bridge::NewTrackKind::Midi)
                    .map_err(|_| ()),
            )
        } else {
            PrepStep::Done
        }
    })?;
    if let PrepStep::CreateMidiTrack(res) = step1 {
        match res {
            Ok(ops) => {
                if !prepare {
                    return None;
                }
                let created_id = ops.iter().find_map(|op| match op {
                    yeban_model::ops::Op::AddTrack { track, .. } => Some(track.id),
                    _ => None,
                });
                if port
                    .commit_ops(now_ms(), "piano-roll: auto create midi track", ops)
                    .is_ok()
                {
                    if let Some(tid) = created_id {
                        ui.set_selected_track_id(tid.to_canonical_string().into());
                    }
                    refresh_undo_window(ui, port, true);
                } else {
                    report_rejected(ui, "自动建轨");
                }
            }
            Err(()) => report_rejected(ui, "自动建轨"),
        }
    }

    let selected2 = selected_track_id(ui);
    let step2 = port.with_project(|project| {
        let Some(track) = crate::bridge::display_track(project, selected2.as_deref()) else {
            return PrepStep::Done;
        };
        if track.kind == yeban_model::project::TrackKind::Midi {
            if !track.mute {
                let ops = ensure_track_instrument_ops(project, track.id);
                if !ops.is_empty() {
                    return PrepStep::InstallInstrument(ops);
                }
            }
            return PrepStep::Done;
        }
        let any_solo = project.any_solo_excluding_master();
        let existing_midi = project
            .tracks
            .values()
            .filter(|t| {
                t.id != project.master_bus_track_id
                    && t.kind == yeban_model::project::TrackKind::Midi
            })
            .collect::<Vec<_>>();
        let fallback_candidate = existing_midi
            .iter()
            .copied()
            .find(|t| {
                track_audible_for_pitches(project, t, pitches, any_solo)
                    && yeban_engine::drums::DrumsParams::from_devices(&t.devices).is_none()
            })
            .or_else(|| {
                existing_midi
                    .iter()
                    .copied()
                    .find(|t| track_audible_for_pitches(project, t, pitches, any_solo))
            })
            .or_else(|| {
                existing_midi.iter().copied().find(|t| {
                    track_can_play_pitches(t, pitches)
                        && yeban_engine::drums::DrumsParams::from_devices(&t.devices).is_none()
                })
            })
            .or_else(|| {
                existing_midi
                    .iter()
                    .copied()
                    .find(|t| track_can_play_pitches(t, pitches))
            });
        if let Some(candidate) = fallback_candidate {
            let ops = ensure_track_instrument_ops(project, candidate.id);
            if !ops.is_empty() {
                PrepStep::InstallInstrument(ops)
            } else {
                PrepStep::Done
            }
        } else {
            PrepStep::CreateMidiTrack(
                crate::bridge::track_create_ops(project, crate::bridge::NewTrackKind::Midi)
                    .map_err(|_| ()),
            )
        }
    })?;
    match step2 {
        PrepStep::Done => {}
        PrepStep::InstallInstrument(ops) => {
            if !prepare {
                return None;
            }
            if port
                .commit_ops(now_ms(), "piano-roll: auto install instrument", ops)
                .is_ok()
            {
                refresh_undo_window(ui, port, true);
            } else {
                report_rejected(ui, "自动装乐器");
            }
        }
        PrepStep::CreateMidiTrack(res) => match res {
            Ok(ops) => {
                if !prepare {
                    return None;
                }
                let created_id = ops.iter().find_map(|op| match op {
                    yeban_model::ops::Op::AddTrack { track, .. } => Some(track.id),
                    _ => None,
                });
                if port
                    .commit_ops(now_ms(), "piano-roll: auto create midi track", ops)
                    .is_ok()
                {
                    if let Some(tid) = created_id {
                        ui.set_selected_track_id(tid.to_canonical_string().into());
                    }
                    refresh_undo_window(ui, port, true);
                } else {
                    report_rejected(ui, "自动建轨");
                }
            }
            Err(()) => report_rejected(ui, "自动建轨"),
        },
    }

    let _ = publish_project_for_audition(port, engine);

    let selected3 = selected_track_id(ui);
    port.with_project(|project| {
        let any_solo = project.any_solo_excluding_master();
        let track = crate::bridge::display_track(project, selected3.as_deref())
            .or_else(|| {
                project
                    .tracks
                    .values()
                    .find(|t| t.id != project.master_bus_track_id)
            })
            .or_else(|| project.tracks.values().next())?;

        if track.kind == yeban_model::project::TrackKind::Midi {
            if track.mute {
                return Some((track.id, Some("当前轨道处于静音 (Mute)")));
            }
            if track.volume_db <= -60.0 {
                return Some((track.id, Some("当前轨道推子已拉至最小 (-∞ dB)")));
            }
            if track_audible_for_pitches(project, track, pitches, any_solo) {
                return Some((track.id, None));
            }
            if let Some(fallback) = project.tracks.values().find(|candidate| {
                candidate.id != project.master_bus_track_id
                    && candidate.kind == yeban_model::project::TrackKind::Midi
                    && track_audible_for_pitches(project, candidate, pitches, any_solo)
                    && yeban_engine::drums::DrumsParams::from_devices(&candidate.devices).is_none()
            }) {
                return Some((fallback.id, None));
            }
            if let Some(fallback) = project.tracks.values().find(|candidate| {
                candidate.id != project.master_bus_track_id
                    && candidate.kind == yeban_model::project::TrackKind::Midi
                    && track_audible_for_pitches(project, candidate, pitches, any_solo)
            }) {
                return Some((fallback.id, None));
            }
            return Some((track.id, track_audibility_warning(project, track.id)));
        }

        if let Some(midi_track) = project
            .tracks
            .values()
            .find(|candidate| {
                candidate.id != project.master_bus_track_id
                    && candidate.kind == yeban_model::project::TrackKind::Midi
                    && track_audible_for_pitches(project, candidate, pitches, any_solo)
                    && yeban_engine::drums::DrumsParams::from_devices(&candidate.devices).is_none()
            })
            .or_else(|| {
                project.tracks.values().find(|candidate| {
                    candidate.id != project.master_bus_track_id
                        && candidate.kind == yeban_model::project::TrackKind::Midi
                        && track_audible_for_pitches(project, candidate, pitches, any_solo)
                })
            })
            .or_else(|| {
                project.tracks.values().find(|candidate| {
                    candidate.id != project.master_bus_track_id
                        && candidate.kind == yeban_model::project::TrackKind::Midi
                        && track_can_play_pitches(candidate, pitches)
                        && yeban_engine::drums::DrumsParams::from_devices(&candidate.devices)
                            .is_none()
                })
            })
            .or_else(|| {
                project.tracks.values().find(|candidate| {
                    candidate.id != project.master_bus_track_id
                        && candidate.kind == yeban_model::project::TrackKind::Midi
                        && track_can_play_pitches(candidate, pitches)
                })
            })
        {
            return Some((midi_track.id, None));
        }

        if let Some(any_midi) = project
            .tracks
            .values()
            .find(|candidate| candidate.kind == yeban_model::project::TrackKind::Midi)
        {
            return Some((any_midi.id, track_audibility_warning(project, any_midi.id)));
        }
        Some((track.id, track_audibility_warning(project, track.id)))
    })
    .flatten()
}

pub(super) fn dispatch_aether_audition(
    ui: &MainWindow,
    engine: &Rc<RefCell<EngineHost>>,
    track: yeban_model::EntityId,
    pitches: &[u8],
    velocity: u8,
    status_prefix: &str,
    audibility_warning: Option<&'static str>,
) {
    if !engine.borrow().has_engine() {
        ui.set_module_status("试听: 引擎未接线（工程可继续编辑）".into());
        ui.set_module_status_succeeded(false);
        return;
    }
    let on_events: Vec<yeban_engine::ring::EngineEvent> = pitches
        .iter()
        .copied()
        .map(|pitch| yeban_engine::ring::EngineEvent::NoteOn {
            track,
            pitch,
            velocity,
        })
        .collect();
    let off_events: Vec<yeban_engine::ring::EngineEvent> = pitches
        .iter()
        .copied()
        .map(|pitch| yeban_engine::ring::EngineEvent::NoteOff { track, pitch })
        .collect();
    let (count, device_active) = {
        let mut host = engine.borrow_mut();
        let active = host.device_active();
        let written = host.send_engine_events(&on_events);
        if !active {
            let _ = host.pump(4);
            let _ = host.send_engine_events(&off_events);
        }
        (written, active)
    };
    if device_active {
        let engine_weak = Rc::downgrade(engine);
        slint::Timer::single_shot(std::time::Duration::from_millis(800), move || {
            if let Some(host_rc) = engine_weak.upgrade() {
                let _ = host_rc.borrow_mut().send_engine_events(&off_events);
            }
        });
    }
    let msg = match audibility_warning {
        Some(warn) => {
            ui.set_roll_edit_status(format!("试听提示: {warn}").into());
            format!("{status_prefix}: 引擎事件通道已调用, 写入 {count} 条（提示: {warn}）")
        }
        None => {
            if ui.get_roll_edit_status().as_str().starts_with("试听提示:") {
                ui.set_roll_edit_status("".into());
            }
            format!("{status_prefix}: 引擎事件通道已调用, 写入 {count} 条")
        }
    };
    ui.set_module_status(msg.into());
    ui.set_module_status_succeeded(true);
}

/// Windows 下注册 `.yeban` 文件关联所需的 `(注册表键, 默认值)` 清单（键相对 HKCU\Software\Classes）。
#[must_use]
#[cfg_attr(not(windows), allow(dead_code))]
fn file_association_reg_entries(exe: &std::path::Path) -> Vec<(String, String)> {
    let exe_text = exe.display().to_string();
    vec![
        (
            "HKCU\\Software\\Classes\\.yeban".to_owned(),
            "Yeban.Project".to_owned(),
        ),
        (
            "HKCU\\Software\\Classes\\Yeban.Project".to_owned(),
            "Yeban Project".to_owned(),
        ),
        (
            "HKCU\\Software\\Classes\\Yeban.Project\\DefaultIcon".to_owned(),
            format!("\"{exe_text}\",0"),
        ),
        (
            "HKCU\\Software\\Classes\\Yeban.Project\\shell\\open\\command".to_owned(),
            format!("\"{exe_text}\" \"%1\""),
        ),
    ]
}

/// 便携版/设置菜单里的 `.yeban` 文件关联注册入口：只写当前用户 HKCU，无需管理员权限。
fn register_yeban_file_association() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        use std::process::Command;
        for (key, value) in file_association_reg_entries(&exe) {
            let status = Command::new("reg.exe")
                .arg("add")
                .arg(&key)
                .arg("/ve")
                .arg("/t")
                .arg("REG_SZ")
                .arg("/d")
                .arg(&value)
                .arg("/f")
                .status()
                .map_err(|error| crate::trf!("调用 reg.exe 失败：{}", error))?;
            if !status.success() {
                return Err(crate::trf!(
                    "写入注册表 `{}` 失败（退出码 {}）",
                    key,
                    status
                        .code()
                        .map_or_else(|| "unknown".to_owned(), |code| code.to_string())
                ));
            }
        }
        Ok(exe)
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        Err(crate::tr!("当前平台不支持此入口；请在系统文件关联设置中把 .yeban 指向夜半").to_owned())
    }
}

pub(super) fn dispatch_aether_command(ui: &MainWindow, cmd: &str, port: Option<&UndoPort>) {
    match cmd {
        "file-new" => ui.invoke_new_project(),
        "file-new-from-template" => ui.invoke_new_from_template(),
        "file-open" => ui.invoke_open_project(),
        "file-restore-backup" => {
            let current = super::project_io::last_failed_open_path()
                .filter(|p| !yeban_model::container::backup::list_project_backups(p, 5).is_empty())
                .or_else(crate::autosave::current_target)
                .or_else(super::project_io::last_failed_open_path)
                .or_else(|| {
                    if std::env::var_os("YEBAN_HEADLESS").is_some() || cfg!(test) {
                        return None;
                    }
                    rfd::FileDialog::new()
                        .add_filter("Yeban project / backup", &["yeban", "bak"])
                        .pick_file()
                        .map(|picked| {
                            crate::autosave::project_path_from_backup(&picked).unwrap_or(picked)
                        })
                });
            let Some(current) = current else {
                update_toast(
                    ui,
                    crate::tr!("当前工程尚未保存到磁盘，没有 .bak 备份可恢复"),
                );
                return;
            };
            let backups = yeban_model::container::backup::list_project_backups(&current, 5);
            if backups.is_empty() {
                update_toast(ui, crate::trf!("未找到备份文件：{}", current.display()));
                return;
            }
            let mut paths = Vec::with_capacity(backups.len());
            let mut labels = Vec::with_capacity(backups.len());
            let mut meta = Vec::with_capacity(backups.len());
            for bp in &backups {
                paths.push(SharedString::from(bp.display().to_string()));
                let file_name = bp.file_name().and_then(|n| n.to_str()).unwrap_or("backup");
                labels.push(SharedString::from(file_name));
                let meta_text = std::fs::metadata(bp)
                    .map(|m| {
                        let ts = m
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| {
                                let secs = d.as_secs();
                                let day_s = secs % 86_400;
                                format!(
                                    "{:02}:{:02}:{:02} UTC",
                                    day_s / 3600,
                                    (day_s % 3600) / 60,
                                    day_s % 60
                                )
                            })
                            .unwrap_or_default();
                        if ts.is_empty() {
                            crate::trf!("{} 字节", m.len())
                        } else {
                            crate::trf!("{} 字节 · {}", m.len(), ts)
                        }
                    })
                    .unwrap_or_else(|_| crate::tr!("无法读取大小"));
                meta.push(SharedString::from(meta_text));
            }
            ui.set_backup_restore_project_path(current.display().to_string().into());
            ui.set_backup_restore_paths(ModelRc::new(VecModel::from(paths)));
            ui.set_backup_restore_labels(ModelRc::new(VecModel::from(labels)));
            ui.set_backup_restore_meta(ModelRc::new(VecModel::from(meta)));
            ui.set_backup_restore_open(true);
        }
        "file-save" => ui.invoke_save_project(),
        "file-save-as" => {
            // Defer native save dialog so Slint's File menu popup finishes dismissing/repainting
            // before the modal blocks the event loop; direct `ui.invoke_save_project_as()` callers
            // remain synchronous.
            let weak = slint::ComponentHandle::as_weak(ui);
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.invoke_save_project_as();
                }
            });
        }
        "file-save-as-template" => ui.invoke_save_as_template(),
        "file-register-association" => match register_yeban_file_association() {
            Ok(exe) => update_toast(
                ui,
                crate::trf!(
                    "已注册 .yeban 文件关联：双击工程用 `{}` 打开",
                    exe.display()
                ),
            ),
            Err(reason) => update_toast(ui, crate::trf!("注册 .yeban 文件关联失败：{}", reason)),
        },
        "file-rename-project" => ui.invoke_open_rename_project(),
        "file-project-info" => ui.invoke_open_project_info(),
        "open-export-wav" => {
            ui.invoke_open_export_wav();
            if !ui.get_export_wav_open() {
                update_toast(
                    ui,
                    "[导出] 无法打开 Export Audio (WAV) 对话框：宿主接线缺失或窗口不可用",
                );
                eprintln!(
                    "[yeban-app] open-export-wav: dialog stayed closed after command (host callback missing?)"
                );
            }
        }
        "open-audio-settings" => ui.invoke_open_audio_settings(),
        "export-midi" => ui.invoke_export_midi(),
        "export-als" => ui.invoke_export_als(),
        "export-logic" => ui.invoke_export_logic(),
        "import-midi" | "import-beats" | "import-musicxml" | "import-audio" | "load-sfz" => {
            // Defer native file dialogs via zero-delay timer (matching file-save-as) so the
            // Slint menu popup finishes dismissing/repainting before blocking on OS rfd.
            let weak = slint::ComponentHandle::as_weak(ui);
            let cmd = cmd.to_owned();
            let invoke = move || {
                if let Some(ui) = weak.upgrade() {
                    match cmd.as_str() {
                        "import-midi" => ui.invoke_import_midi(),
                        "import-beats" => ui.invoke_import_beats(),
                        "import-musicxml" => ui.invoke_import_musicxml(),
                        "import-audio" => ui.invoke_import_audio(),
                        "load-sfz" => ui.invoke_load_sfz(),
                        _ => {}
                    }
                }
            };
            if cfg!(test) {
                invoke();
            } else {
                slint::Timer::single_shot(std::time::Duration::ZERO, invoke);
            }
        }
        "record-wav" => ui.invoke_record_wav(),
        "undo-step" => ui.invoke_undo_step(),
        "redo-step" => ui.invoke_redo_step(),
        "toggle-undo-tree" => ui.invoke_toggle_undo_tree(),
        "open-quantize" => ui.invoke_open_quantize(),
        "open-otcp" => ui.invoke_open_otcp(),
        "open-phase-align" => ui.invoke_open_phase_align(),
        "open-humanize" => ui.invoke_open_humanize(),
        "open-drum-gen" => ui.invoke_open_drum_gen(),
        "open-drum-pattern" => ui.invoke_open_drum_pattern(),
        "open-sound-library" => ui.invoke_open_sound_library(),
        "toggle-musical-pr" => ui.invoke_open_musical_pr(),
        "track-add-midi" => ui.invoke_track_create_midi(),
        "track-add-audio" => ui.invoke_track_create_audio(),
        "track-add-aux" | "track-add-bus" => ui.invoke_track_create_aux(),
        "track-delete" => ui.invoke_track_delete(),
        "track-duplicate" => ui.invoke_track_duplicate(),
        "track-color-cycle" => {
            const PALETTE: [&str; 10] = [
                "#3B82F6", "#10B981", "#F59E0B", "#EF4444", "#8B5CF6", "#EC4899", "#14B8A6",
                "#F97316", "#6366F1", "#64748B",
            ];
            let Some(port) = port else { return };
            let Some(tid_str) = selected_track_id(ui) else {
                report_rejected(ui, "更换轨道颜色");
                return;
            };
            let Ok(track_id) = tid_str.parse::<yeban_model::EntityId>() else {
                report_rejected(ui, "更换轨道颜色");
                return;
            };
            // T-FIX-2021372：主选轨在多选集合内时改色作用于全部选中轨，
            // 一批 ops 一步 undo；不得只改右键单轨、其余选中轨静默漏改。
            // 新色以主选轨（右键轨）当前色为基准轮换，整组统一新色。
            let multi_ids = multi_selected_track_ids(ui);
            let targets: Vec<yeban_model::EntityId> =
                if multi_ids.len() > 1 && multi_ids.contains(&track_id) {
                    multi_ids
                } else {
                    vec![track_id]
                };
            let Some(planned) = port.with_project(|p| {
                let primary_old = p.tracks.get(&track_id)?.color.clone();
                let next_idx = primary_old
                    .as_deref()
                    .and_then(|c| PALETTE.iter().position(|x| x.eq_ignore_ascii_case(c)))
                    .map_or(0, |i| (i + 1) % PALETTE.len());
                let new_color = Some(PALETTE[next_idx].to_owned());
                let ops: Vec<yeban_model::Op> = targets
                    .iter()
                    .filter_map(|id| {
                        let old_color = p.tracks.get(id)?.color.clone();
                        (old_color != new_color).then(|| yeban_model::Op::SetTrackColor {
                            track_id: *id,
                            old_color,
                            new_color: new_color.clone(),
                        })
                    })
                    .collect();
                Some(ops)
            }) else {
                report_rejected(ui, "更换轨道颜色");
                return;
            };
            let Some(ops) = planned else {
                report_rejected(ui, "更换轨道颜色");
                return;
            };
            if ops.is_empty() {
                report_rejected(ui, "更换轨道颜色");
                return;
            }
            let changed = ops.len();
            if port.commit_ops(now_ms(), "set track color", ops).is_ok() {
                if targets.len() > 1 {
                    report_notice(
                        ui,
                        &crate::trf!("已为 {} 条选中轨道更换颜色（Ctrl+Z 可撤销）", changed),
                        false,
                    );
                }
                refresh_undo_window(ui, port, true);
            } else {
                report_rejected(ui, "更换轨道颜色");
            }
        }
        "edit-insert-bar" => {
            let Some(port) = port else { return };
            let at_tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let Some(ops) =
                port.with_project(|p| super::roll_editing::insert_bars_ops(p, at_tick, 1))
            else {
                return;
            };
            if ops.is_empty() {
                return;
            }
            if port.commit_ops(now_ms(), "insert bar", ops).is_ok() {
                refresh_undo_window(ui, port, true);
            }
        }
        "transport-locate" => ui.invoke_enter_transport_locate(),
        "new-midi-clip" => ui.invoke_clip_create(),
        "insert-eq" => ui.invoke_device_insert_eq(),
        "mixer-pan-center" => {
            if let Some(port) = port
                && let Some(Some(track_id)) = port
                    .with_project(|project| display_track(ui, project).map(|t| t.id.to_string()))
            {
                commit_mixer_reset(
                    ui,
                    port,
                    &MixerTarget::Track { index: 0, track_id },
                    MixerResetField::Pan,
                );
            }
        }
        "mixer-insert-eq" => ui.invoke_device_insert_eq(),
        "mixer-new-send" => ui.invoke_send_create(),
        "insert-reverb" => ui.invoke_device_insert_reverb(),
        "insert-delay" => ui.invoke_device_insert_delay(),
        "insert-compressor" => {
            let id = ui.get_selected_track_index().max(1);
            ui.invoke_track_instrument_change(id, "fx:compressor".into());
        }
        "insert-gate" => {
            let id = ui.get_selected_track_index().max(1);
            ui.invoke_track_instrument_change(id, "fx:gate".into());
        }
        "normalize-heights" | "track-equal-heights" => ui.invoke_normalize_track_heights(),
        "track-toggle-headers-side" => {
            let theme = ui.global::<crate::ui::Theme<'_>>();
            let next = !theme.get_track_headers_on_right();
            theme.set_track_headers_on_right(next);
            update_toast(
                ui,
                if next {
                    "[视图] 轨道头已切换到右侧"
                } else {
                    "[视图] 轨道头已切换到左侧"
                },
            );
        }
        "toggle-chord-lane" => {
            let next = !ui.get_show_chord_track();
            ui.set_show_chord_track(next);
            update_toast(
                ui,
                if next {
                    "[编曲] 已显示和弦参考轨"
                } else {
                    "[编曲] 已隐藏和弦参考轨"
                },
            );
        }
        "transport-play" => ui.invoke_toggle_play(),
        "transport-stop" => ui.invoke_stop(),
        "transport-jump-to-loop-start" => ui.invoke_jump_to_loop_start(),
        "transport-rewind" => {
            ui.invoke_stop();
            update_toast(ui, "[走带] 播放头已归零至 001.01.000");
        }
        "transport-loop" => {
            ui.invoke_key_action("c".into(), false, false, false, false);
        }
        "transport-metronome" => ui.invoke_toggle_metronome(),
        "transport-scroll-in-play" | "toggle-scroll-in-play" => {
            let next = !ui.get_scroll_in_play();
            ui.set_scroll_in_play(next);
            crate::settings::save_scroll_in_play_async(next);
            update_toast(
                ui,
                if next {
                    crate::tr!("[走带] 滚动跟随：Scroll in Play（播放头居中）")
                } else {
                    crate::tr!("[走带] 滚动跟随：经典 Catch（播放头贴左缘）")
                },
            );
            report_pending_settings_warnings(ui);
        }
        "transport-count-in" => {
            let _ = ui.invoke_key_action("d".into(), false, true, true, false);
        }
        "transport-input-monitor" => ui.invoke_toggle_input_monitor(),
        "master-reset-fader" => ui.invoke_mixer_master_fader_reset(),
        "master-toggle-mono" => {
            ui.set_control_room_mono(!ui.get_control_room_mono());
            ui.invoke_control_room_toggle_mono();
        }
        "master-mute-toggle" => ui.invoke_mixer_master_mute_toggle(),
        "master-solo-toggle" => ui.invoke_mixer_master_solo_toggle(),
        "toggle-control-room" => {
            ui.set_show_control_room(!ui.get_show_control_room());
            ui.invoke_zone_toggle("control-room".into());
        }
        "toggle-inspector" => {
            ui.set_show_left_inspector(!ui.get_show_left_inspector());
            ui.invoke_zone_toggle("inspector".into());
        }
        "toggle-browser" => {
            toggle_browser(ui);
        }
        "grid-strength-light" | "grid-strength-normal" | "grid-strength-strong" => {
            let level = match cmd {
                "grid-strength-normal" => 1,
                "grid-strength-strong" => 2,
                _ => 0,
            };
            ui.global::<crate::ui::Tokens<'_>>()
                .set_grid_strength(level);
        }
        "toggle-clip-matrix" => {
            ui.set_show_clip_matrix(!ui.get_show_clip_matrix());
            ui.invoke_zone_toggle("clip-matrix".into());
        }
        "toggle-maximize-dock" => ui.invoke_console_maximize_toggle(),
        "toggle-automation" => {
            let next = !ui.get_automation_visible();
            ui.set_automation_visible(next);
            update_toast(
                ui,
                if next {
                    "[视图] 已展开自动化泳道"
                } else {
                    "[视图] 已收起自动化泳道"
                },
            );
        }
        "tab-pianoroll" => {
            ui.set_show_lower_dock(true);
            ui.invoke_apply_dock_tab("pianoroll".into());
        }
        "tab-waveform" | "open-waveform-editor" | "clip-open-waveform-editor" => {
            let target = ui.get_selected_clip_ulid().to_string();
            let _ = super::waveform_editor::open_waveform_editor_for_ui(ui, port, target.as_str());
        }
        "tab-mixer" => {
            ui.set_show_lower_dock(true);
            ui.invoke_apply_dock_tab("mixer".into());
        }
        "tab-devices" => {
            ui.set_show_lower_dock(true);
            ui.invoke_apply_dock_tab("devices".into());
        }
        "tab-stacked" => {
            ui.set_show_lower_dock(true);
            ui.invoke_apply_dock_tab("stacked".into());
        }
        "tab-routing" => {
            ui.set_show_lower_dock(true);
            ui.invoke_apply_dock_tab("routing".into());
        }
        "run-acoustic-diagnosis" => ui.invoke_run_acoustic_diagnosis(),
        "export-diagnostics" => ui.invoke_export_diagnostics(),
        "toggle-tooltips" => {
            let theme = ui.global::<crate::ui::Theme<'_>>();
            let next = !theme.get_show_tooltips();
            theme.set_show_tooltips(next);
            update_toast(
                ui,
                if next {
                    "[提示] 已开启悬浮功能提示"
                } else {
                    "[提示] 已关闭悬浮功能提示"
                },
            );
        }
        "toggle-hotspots" => {
            let next = !ui.get_show_hotspots();
            ui.set_show_hotspots(next);
            update_toast(
                ui,
                if next {
                    "[视图] 已开启架构热区透视"
                } else {
                    "[视图] 已关闭架构热区透视"
                },
            );
        }
        "保存" | "save" => ui.invoke_save_project(),
        "打开" | "open" => ui.invoke_open_project(),
        "新建" | "new" => ui.invoke_new_project(),
        "撤销" | "undo" => ui.invoke_undo_step(),
        "重做" | "redo" => ui.invoke_redo_step(),
        "导出WAV" | "导出 WAV" => ui.invoke_open_export_wav(),
        "导出MIDI" | "导出 MIDI" => ui.invoke_export_midi(),
        "导入音频" | "导入 音频" => ui.invoke_import_audio(),
        "导入MIDI" | "导入 MIDI" => ui.invoke_import_midi(),
        "录音" | "record" => ui.invoke_record_wav(),
        "播放" | "play" => ui.invoke_toggle_play(),
        _ => {
            update_toast(ui, format!("[未知命令] {cmd}"));
        }
    }
}

/// 零 `ViewState` 重建按 0-based 投影下标查找音符 ID（与 `ViewState::notes` 枚举/去重序逐位一致）。
fn project_note_id_at_index(
    project: &yeban_model::YebanProjectV1,
    target_index: usize,
) -> Option<yeban_model::EntityId> {
    let midi_clip_count = project
        .clip_pool
        .values()
        .filter(|entry| entry.content.notes().is_some())
        .count();
    if midi_clip_count == 0 {
        return None;
    }
    if midi_clip_count == 1 {
        let notes = project
            .clip_pool
            .values()
            .find_map(|entry| entry.content.notes())?;
        return notes.keys().nth(target_index).copied();
    }
    let mut seen: std::collections::HashSet<yeban_model::EntityId> =
        std::collections::HashSet::with_capacity(target_index.saturating_add(1).min(4096));
    let mut count = 0usize;
    for entry in project.clip_pool.values() {
        let Some(entry_notes) = entry.content.notes() else {
            continue;
        };
        for &note_id in entry_notes.keys() {
            if !seen.insert(note_id) {
                continue;
            }
            if count == target_index {
                return Some(note_id);
            }
            count += 1;
        }
    }
    None
}

/// 从新 UI 的卷帘音符 id(1-based, 与卷帘投影的音符身份同源)解析工程里的音符身份。
pub(super) fn aether_note_ref(
    ui: &MainWindow,
    fallback_view: &ViewState,
    project: &yeban_model::YebanProjectV1,
    ui_id: i32,
) -> Option<(
    yeban_model::EntityId,
    yeban_model::EntityId,
    yeban_model::EntityId,
    yeban_model::MidiNote,
)> {
    let index = usize::try_from(ui_id).ok()?.checked_sub(1)?;
    let selected_clip = ui.get_selected_clip_ulid();
    let note_id = if selected_clip.as_str().is_empty() {
        if let Some(ulid) = ui
            .get_note_ulids()
            .row_data(index)
            .and_then(|s| s.as_str().parse::<yeban_model::EntityId>().ok())
        {
            ulid
        } else if let Some(ulid) = project_note_id_at_index(project, index) {
            ulid
        } else {
            fallback_view
                .notes
                .get(index)?
                .id
                .parse::<yeban_model::EntityId>()
                .ok()?
        }
    } else if let Some(ulid) = project_note_id_at_index(project, index) {
        ulid
    } else if let Some(ulid) = ui
        .get_note_ulids()
        .row_data(index)
        .and_then(|s| s.as_str().parse::<yeban_model::EntityId>().ok())
    {
        ulid
    } else {
        fallback_view
            .notes
            .get(index)?
            .id
            .parse::<yeban_model::EntityId>()
            .ok()?
    };
    let (clip_id, track_id, _) = note_identity_for(project, note_id)?;
    let entry = project.clip_pool.get(&clip_id)?;
    let yeban_model::project::ClipContent::Midi { notes } = &entry.content else {
        return None;
    };
    let previous_note = notes.get(&note_id)?.clone();
    Some((track_id, clip_id, note_id, previous_note))
}

/// 提交一批真实 Op 并重投影(与 `wire_mixer_edit` 的松手提交同一条模型路径)。
pub(super) fn aether_commit(
    ui: &MainWindow,
    port: &UndoPort,
    ops: Vec<yeban_model::Op>,
    label: &str,
) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    if let Err(err) = port.commit_ops(now, label, ops) {
        eprintln!("[yeban-app] {label} 提交被拒绝：{err}");
        let action = label.strip_prefix("aether: ").unwrap_or(label);
        report_rejected(ui, action);
        return false;
    }
    refresh_undo_window(ui, port, true);
    true
}

/// T-FIX-2016616：[`aether_commit`] 的子集域版——切合成器音色只动
/// 器件机架 + 轨采样器列，全量五域重投影是点击回调里的大头
/// （实测切 Warm Organ 首帧 708ms）；子集域跳过其余三域写入。
pub(super) fn aether_commit_domains(
    ui: &MainWindow,
    port: &UndoPort,
    ops: Vec<yeban_model::Op>,
    label: &str,
    domains: ProjectionDirtyDomains,
) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64);
    if let Err(err) = port.commit_ops(now, label, ops) {
        eprintln!("[yeban-app] {label} 提交被拒绝：{err}");
        let action = label.strip_prefix("aether: ").unwrap_or(label);
        report_rejected(ui, action);
        return false;
    }
    refresh_undo_window_domains(ui, port, Some(domains));
    true
}

pub(super) fn device_name_matches(dev_name: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let lower = dev_name.to_ascii_lowercase();
    lower == needle_lower || lower.contains(needle_lower)
}

pub(super) fn param_name_is_alias(param_name: &str, needle_lower: &str) -> bool {
    matches!(
        (param_name.to_ascii_lowercase().as_str(), needle_lower),
        ("cutoff_hz", "cutoff") | ("cutoff", "cutoff_hz")
    )
}

pub(super) fn find_device_param_exact(
    track: &yeban_model::project::TrackV3,
    dev_lower: &str,
    param_lower: &str,
    allow_alias: bool,
) -> Option<(usize, usize, f32)> {
    if dev_lower.is_empty() || param_lower.is_empty() {
        return None;
    }
    track.devices.iter().enumerate().find_map(|(slot, dev)| {
        device_name_matches(&dev.name, dev_lower)
            .then(|| {
                dev.params.iter().enumerate().find_map(|(pidx, p)| {
                    let matched = if allow_alias {
                        param_name_is_alias(&p.name, param_lower)
                    } else {
                        p.name.eq_ignore_ascii_case(param_lower)
                    };
                    matched.then_some((slot, pidx, p.value))
                })
            })
            .flatten()
    })
}

/// T-FIX-2005327：按**设备身份**（`DeviceDefinition::id`）在一条轨上找参数。
pub(super) fn find_device_param_by_id(
    track: &yeban_model::project::TrackV3,
    device_id: yeban_model::EntityId,
    param_lower: &str,
    allow_alias: bool,
) -> Option<(usize, usize, f32)> {
    if param_lower.is_empty() {
        return None;
    }
    let (slot, dev) = track
        .devices
        .iter()
        .enumerate()
        .find(|(_, dev)| dev.id == device_id)?;
    dev.params.iter().enumerate().find_map(|(pidx, p)| {
        let matched = p.name.eq_ignore_ascii_case(param_lower)
            || (allow_alias && param_name_is_alias(&p.name, param_lower));
        matched.then_some((slot, pidx, p.value))
    })
}

pub(super) fn find_device_param_by_name(
    track: &yeban_model::project::TrackV3,
    param_lower: &str,
    allow_alias: bool,
) -> Option<(usize, usize, f32)> {
    if param_lower.is_empty() {
        return None;
    }
    track.devices.iter().enumerate().find_map(|(slot, dev)| {
        dev.params.iter().enumerate().find_map(|(pidx, p)| {
            let matched = if allow_alias {
                param_name_is_alias(&p.name, param_lower)
            } else {
                p.name.eq_ignore_ascii_case(param_lower)
            };
            matched.then_some((slot, pidx, p.value))
        })
    })
}

pub(super) fn find_device_param_fallback(
    track: &yeban_model::project::TrackV3,
    dev_lower: &str,
) -> Option<(usize, usize, f32)> {
    if !dev_lower.is_empty() {
        return track.devices.iter().enumerate().find_map(|(slot, dev)| {
            device_name_matches(&dev.name, dev_lower)
                .then(|| dev.params.first().map(|p| (slot, 0, p.value)))
                .flatten()
        });
    }
    track
        .devices
        .iter()
        .enumerate()
        .find_map(|(slot, dev)| dev.params.first().map(|p| (slot, 0, p.value)))
}

pub(super) fn find_param_in_tracks<'a, I>(
    tracks: I,
    dev_lower: &str,
    param_lower: &str,
) -> Option<(yeban_model::EntityId, usize, usize, f32)>
where
    I: Iterator<Item = &'a yeban_model::project::TrackV3> + Clone,
{
    for allow_alias in [false, true] {
        for track in tracks.clone() {
            if let Some((s, p, v)) =
                find_device_param_exact(track, dev_lower, param_lower, allow_alias)
            {
                return Some((track.id, s, p, v));
            }
        }
    }
    for allow_alias in [false, true] {
        for track in tracks.clone() {
            if let Some((s, p, v)) = find_device_param_by_name(track, param_lower, allow_alias) {
                return Some((track.id, s, p, v));
            }
        }
    }
    for track in tracks {
        if let Some((s, p, v)) = find_device_param_fallback(track, dev_lower) {
            return Some((track.id, s, p, v));
        }
    }
    None
}

/// 按严格优先级解析 UI `device-param-changed` 回调的模型目标：
pub(super) fn resolve_device_param_target(
    project: &yeban_model::YebanProjectV1,
    preferred_track_id: Option<&str>,
    device: &str,
    param: &str,
) -> Option<(yeban_model::EntityId, usize, usize, f32)> {
    let dev_lower = device.trim().to_ascii_lowercase();
    let param_lower = param.trim().to_ascii_lowercase();
    let explicit_track = preferred_track_id
        .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
        .and_then(|id| project.tracks.get(&id));
    let rack_track = crate::bridge::display_track(project, preferred_track_id)
        .filter(|rack| explicit_track.is_none_or(|exp| exp.id != rack.id));
    let (pref_storage, pref_len) = if let (Some(a), Some(b)) = (explicit_track, rack_track) {
        ([a, b], 2)
    } else if let Some(a) = explicit_track.or(rack_track) {
        ([a, a], 1)
    } else {
        return find_param_in_tracks(project.tracks.values(), &dev_lower, &param_lower);
    };

    if let Ok(device_id) = device.trim().parse::<yeban_model::EntityId>() {
        for allow_alias in [false, true] {
            for track in &pref_storage[..pref_len] {
                if let Some((slot, param_index, value)) =
                    find_device_param_by_id(track, device_id, &param_lower, allow_alias)
                {
                    return Some((track.id, slot, param_index, value));
                }
            }
            for track in project.tracks.values() {
                if let Some((slot, param_index, value)) =
                    find_device_param_by_id(track, device_id, &param_lower, allow_alias)
                {
                    return Some((track.id, slot, param_index, value));
                }
            }
        }
        return None;
    }

    if pref_len == 0 {
        return find_param_in_tracks(project.tracks.values(), &dev_lower, &param_lower);
    }
    let pref = &pref_storage[..pref_len];

    for allow_alias in [false, true] {
        if let Some(hit) = pref
            .iter()
            .copied()
            .find_map(|t| {
                find_device_param_exact(t, &dev_lower, &param_lower, allow_alias)
                    .map(|(s, p, v)| (t.id, s, p, v))
            })
            .or_else(|| {
                project.tracks.values().find_map(|t| {
                    find_device_param_exact(t, &dev_lower, &param_lower, allow_alias)
                        .map(|(s, p, v)| (t.id, s, p, v))
                })
            })
        {
            return Some(hit);
        }
        if let Some(hit) = pref
            .iter()
            .copied()
            .find_map(|t| {
                find_device_param_by_name(t, &param_lower, allow_alias)
                    .map(|(s, p, v)| (t.id, s, p, v))
            })
            .or_else(|| {
                project.tracks.values().find_map(|t| {
                    find_device_param_by_name(t, &param_lower, allow_alias)
                        .map(|(s, p, v)| (t.id, s, p, v))
                })
            })
        {
            return Some(hit);
        }
    }

    pref.iter()
        .copied()
        .find_map(|t| find_device_param_fallback(t, &dev_lower).map(|(s, p, v)| (t.id, s, p, v)))
        .or_else(|| {
            project.tracks.values().find_map(|t| {
                find_device_param_fallback(t, &dev_lower).map(|(s, p, v)| (t.id, s, p, v))
            })
        })
}

/// 新 UI 的 `FocusScope`（`key-handler` / 各模态陷阱）把逻辑键交给 `trigger-shortcut`；
pub fn wire_trigger_shortcut(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_trigger_shortcut({
        let w = weak.clone();
        move |text, event| {
            if let Some(ui) = w.upgrade() {
                return ui.invoke_key_action(
                    text,
                    event.modifiers.shift,
                    event.modifiers.control,
                    event.modifiers.alt,
                    event.modifiers.meta,
                );
            }
            false
        }
    });
}

/// ⭐ T-FIX-521：主控电平条点击 ⇒ 清过载锁存（`app.slint` 的 `meter-over-clear`）。
pub fn wire_meter_over_clear(ui: &MainWindow) {
    ui.on_meter_over_clear(|| {
        METER_OVER_CLEAR_REQUESTED.with(|flag| flag.set(true));
    });
}

/// 换工程后可重跑的“编辑面”接线（T-FIX-323）。
pub fn wire_clip_fade_handle(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(
        ui,
        on_clip_fade_handle_step,
        weak,
        port,
        move |ulid, side| {
            let ui = try_upgrade_ui!(weak);
            let side = match side.as_str() {
                "in" => ClipFadeSide::In,
                "out" => ClipFadeSide::Out,
                _ => {
                    report_rejected(&ui, "片段淡入淡出");
                    return;
                }
            };
            let Some(ops_res) = port.with_project(|project| {
                clip_fade_ops_for_many(project, &[ulid.to_string()], side, Some(24))
            }) else {
                report_rejected(&ui, "片段淡入淡出");
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(reason) => {
                    eprintln!("[yeban-app] 片段淡入淡出被拒绝：{reason}");
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            if port.commit_ops(now_ms(), "set clip fade", ops).is_err() {
                report_rejected(&ui, "片段淡入淡出");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
    on_ui!(
        ui,
        on_clip_fade_drag_grab,
        weak,
        port,
        move |clip_ulid: SharedString, edge: SharedString, x: f32| {
            let ui = try_upgrade_ui!(weak, false);
            begin_clip_fade_drag(&ui, Some(&port), clip_ulid.as_str(), edge.as_str(), x)
        }
    );
    on_ui!(
        ui,
        on_clip_fade_drag_move,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32| {
            let ui = try_upgrade_ui!(weak);
            preview_clip_fade_drag(&ui, Some(&port), clip_ulid.as_str(), x);
        }
    );
    on_ui!(
        ui,
        on_clip_fade_drag_release,
        weak,
        port,
        move |clip_ulid: SharedString, x: f32| {
            let ui = try_upgrade_ui!(weak);
            commit_clip_fade_drag(&ui, Some(&port), clip_ulid.as_str(), x);
        }
    );
    on_ui!(ui, on_clip_fade_drag_cancel, weak, move || {
        let ui = try_upgrade_ui!(weak);
        cancel_clip_fade_drag(&ui);
    });
}

/// 编辑面回调的总接线入口：逐项安装各编辑面的宿主回调。
pub fn wire_edit_surfaces(ui: &MainWindow, port: &Rc<UndoPort>) {
    wire_roll_edit(ui, port);
    wire_clip_drag(ui, port);
    wire_track_height_drag(ui, port);
    wire_track_select(ui, port);
    wire_zoom_controls(ui, port);
    wire_track_reorder(ui, port);
    wire_arrangement_wheel(ui, port);
    wire_arrangement_scroll_y(ui, port);
    wire_vst3_catalog(ui);
    wire_arrangement_hscroll(ui, port);
    wire_track_rename(ui, port);
    wire_track_folders(ui, port);
    wire_clip_rename(ui, port);
    wire_clip_gain_apply(ui, port);
    wire_track_arm(ui);
    wire_automation_lane_click(ui, port);
    wire_automation_lane_add_point(ui, port);
    wire_automation_lane_drag(ui, port);
    wire_automation_lane_cycle_curve(ui, port);
    wire_automation_lane_delete(ui, port);
    wire_automation_lane_cycle_write_mode(ui, port);
    wire_automation_lane_toggle_read(ui, port);
    wire_automation_lane_toggle_fold(ui, port);
    wire_mixer_edit(ui, port);
    wire_device_rack(ui, port);
    wire_send_strip(ui, port);
    wire_routing_graph(ui, port);
    wire_macro_panel(ui, port);
    wire_mod_panel(ui, port);
    wire_chord_panel(ui, port);
    wire_takes_panel(ui, port);
    wire_backup_restore(ui);
    wire_bpm_commit(ui, port);
    wire_time_signature_commit(ui, port);
    wire_track_strip(ui, port);
    wire_clip_create(ui, port);
    wire_clip_fade_handle(ui, port);
    wire_drop_import(ui, port);
    wire_meter_over_clear(ui);
}

/// 换工程后的重装入口：先重绑混音写入面，再用 [`wire_aether_actions`] 接回
pub fn rewire_aether_actions_after_project_switch(
    ui: &MainWindow,
    port: Rc<UndoPort>,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) {
    wire_mixer_edit(ui, &port);
    wire_track_folders(ui, &port);
    set_input_monitor_port(&port);
    wire_aether_actions(ui, port, engine, view, picker);
}

/// 设备参数提交的唯一落点：解析目标 → 同值短路 → 提交；未找到目标必须响亮提示。
pub fn commit_device_param(
    ui: &MainWindow,
    port: &UndoPort,
    device: &str,
    param: &str,
    value: f32,
) -> bool {
    let preferred = ui.get_selected_track_id();
    let target = port.with_project(|project| {
        resolve_device_param_target(
            project,
            (!preferred.is_empty()).then_some(preferred.as_str()),
            device,
            param,
        )
    });
    let Some(Some((track_id, slot_index, param_index, old_val))) = target else {
        report_notice(
            ui,
            &crate::trf!(
                "[设备] 参数未找到：{} / {}（当前轨没有可写目标）",
                device,
                param
            ),
            true,
        );
        // T-FIX-2021371：拖动 preview 已把假读数写进设备架模型，未找到
        // 目标同样必须按权威工程重投影，否则面板残留被拒值。
        refresh_display_device_rack(ui, port);
        return false;
    };
    if (old_val - value).abs() <= f32::EPSILON {
        refresh_display_device_rack(ui, port);
        return false;
    }
    let op = yeban_model::Op::SetParam {
        target: yeban_model::project::AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        },
        old_val,
        new_val: value,
    };
    if let Err(err) = port.commit_ops(now_ms(), "aether: 设备参数", vec![op]) {
        eprintln!("[yeban-app] aether: 设备参数提交被拒绝：{err}");
        report_rejected(ui, "设备参数");
        // T-FIX-2021371：被拒（如冻结轨）时工程未变，但 preview 已把
        // 拖动值写进全部参数面板模型；按权威工程重投影恢复真实读数，
        // 与「工程没有变化」提示及设备摘要一致，保存后也不残留假值。
        refresh_display_device_rack(ui, port);
        return false;
    }
    // Forward live parameter updates to isolated external plugin subprocesses (lock-free SHM).
    let ext_target = port.with_project(|project| {
        let track = project.tracks.get(&track_id)?;
        let dev = track.devices.get(slot_index)?;
        if matches!(dev.kind, yeban_model::DeviceKind::ExternalEffect) {
            let pid = dev.params.get(param_index)?.param_id?;
            let is_clap = dev
                .plugin
                .as_ref()
                .is_some_and(|p| p.path.to_ascii_lowercase().ends_with(".clap"));
            Some((dev.id, pid, is_clap))
        } else {
            None
        }
    });
    if let Some(Some((device_id, param_id, is_clap))) = ext_target {
        let norm = f64::from(value.clamp(0.0, 1.0));
        let ok = if is_clap {
            crate::clap_live::set_live_clap_effect_param(device_id, param_id, norm)
        } else {
            crate::vst3_live::set_live_vst3_effect_param(device_id, param_id, norm)
        };
        if !ok {
            update_toast(
                ui,
                format!("[插件] 实时参数写入未生效 (param_id={param_id})"),
            );
        }
    }
    refresh_undo_window(ui, port, false);
    refresh_display_device_rack(ui, port);
    true
}

/// 音色菜单动作的目标轨解析（`sfz:default` 与 `sfz:<path>` 共用一份）：
/// 行号轨 → 显示轨 → 工程首轨；解析出的轨必须仍在工程里。
pub(super) fn resolve_instrument_target_track(
    ui: &MainWindow,
    port: &UndoPort,
    id: i32,
) -> Option<yeban_model::EntityId> {
    port.with_project(|project| {
        let tid = if id > 0 {
            track_id_at(ui, id - 1)
                .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                .or_else(|| display_track(ui, project).map(|t| t.id))
        } else {
            display_track(ui, project).map(|t| t.id)
        }
        .or_else(|| project.tracks.keys().next().copied())?;
        project.tracks.contains_key(&tid).then_some(tid)
    })
    .flatten()
}

/// T-FIX-2016790：报告行修复入口的共同取数——按行号取绑定、重装载 SFZ、
/// 交出第一条缺失样本与缺失总数（面板按钮只在有缺失时出现；取不到时
/// 调用方响亮提示，不静默）。
fn first_missing_sample(
    ui: &MainWindow,
    port: &UndoPort,
    index: i32,
) -> Option<(
    yeban_model::SamplerBinding,
    crate::sfz_load::MissingSample,
    usize,
)> {
    let track_id = track_id_at(ui, index)?;
    let binding = authoritative_sampler(port, &track_id)??;
    if let Some((first, total)) =
        crate::bridge::cached_first_missing_sample(&binding.path, binding.note_octave_override)
    {
        return Some((binding, first, total));
    }
    let resolved =
        crate::sfz_load::resolve_sampler_path(&binding.path, crate::sfz_load::SfzRoots::none())
            .ok()?;
    let (report, _instrument) =
        crate::sfz_load::load_sfz_adapted(&resolved, None, 48_000.0, binding.note_octave_override)
            .ok()?;
    let total = report.missing_samples.len();
    let first = report.missing_samples.into_iter().next()?;
    Some((binding, first, total))
}

/// 生产与无头共用的 **Aether 上下文动作层**：把需要 `UndoPort` / 引擎的 UI 回调接线。
pub fn wire_aether_actions(
    ui: &MainWindow,
    port: Rc<UndoPort>,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) {
    let weak = ui.as_weak();
    #[cfg(not(feature = "in-process-mcp"))]
    let _ = &picker;

    ui.on_browser_item_audition({
        let weak = weak.clone();
        let engine = Rc::clone(&engine);
        move |name| {
            let ui = try_upgrade_ui!(weak);
            let audio_output = {
                let host = engine.borrow();
                host.has_engine() && host.device_active()
            };
            ui.set_browser_selected_item(name.clone());
            set_browser_audition_status(&ui, name.as_str(), audio_output);
        }
    });

    let last_stems_output_dir: Rc<RefCell<Option<std::path::PathBuf>>> =
        Rc::new(RefCell::new(None));
    ui.on_open_module_output_directory({
        let weak = weak.clone();
        let last = Rc::clone(&last_stems_output_dir);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(dir) = last.borrow().clone() else {
                crate::toast::notify(&ui, "尚无分轨导出结果；先完成一次导出再打开目录", false);
                ui.set_show_floating_toast(true);
                return;
            };
            if let Err(error) = open_output_directory(&dir) {
                crate::toast::notify(
                    &ui,
                    format!(
                        "打开输出目录失败：{error}；请在文件管理器手动打开 {}",
                        dir.display()
                    ),
                    true,
                );
                ui.set_show_floating_toast(true);
            }
        }
    });

    let transport = port
        .with_project(|project| project.transport)
        .unwrap_or_default();
    sync_transport_range_views(ui, transport, CycleSwitch::KeepCurrent);
    refresh_marker_list(ui, &port);
    on_ui!(ui, on_set_punch_in, weak, port, move || {
        if let Some(ui) = weak.upgrade() {
            edit_punch_markers(&ui, &port, PunchEdit::SetIn);
        }
    });
    on_ui!(ui, on_set_punch_out, weak, port, move || {
        if let Some(ui) = weak.upgrade() {
            edit_punch_markers(&ui, &port, PunchEdit::SetOut);
        }
    });
    on_ui!(ui, on_clear_punch, weak, port, move || {
        if let Some(ui) = weak.upgrade() {
            edit_punch_markers(&ui, &port, PunchEdit::Clear);
        }
    });

    ui.on_track_volume_changed({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |id: i32, db: f32| {
            let ui = try_upgrade_ui!(w);
            if id == 0 {
                let track_id = some_or_return!(master_track_id(&port));
                let old_val =
                    mixer_track_state(&port, &track_id).map_or(0.0, |state| state.volume_db);
                if !commit_mixer_fader_volume(
                    &ui,
                    &port,
                    &MixerTarget::Master { track_id },
                    old_val,
                    db,
                    "aether: 主控推子",
                    "主控推子",
                ) {
                    report_commit_rejected(&ui, CommitRejectionAction::Fader);
                }
                return;
            }
            let track_id = some_or_return!(track_id_at(&ui, id - 1));
            let old_val = mixer_track_state(&port, &track_id).map_or(0.0, |state| state.volume_db);
            if !commit_mixer_fader_volume(
                &ui,
                &port,
                &MixerTarget::Track {
                    index: id - 1,
                    track_id,
                },
                old_val,
                db,
                "aether: 推子",
                "推子",
            ) {
                report_commit_rejected(&ui, CommitRejectionAction::Fader);
            }
        }
    });

    ui.on_track_pan_changed({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |id: i32, pan: f32| {
            let ui = try_upgrade_ui!(w);
            let clamped = pan.clamp(-1.0, 1.0);
            let track_id = some_or_return!(track_id_at(&ui, id - 1));
            let tid = ok_or_return!(track_id.parse::<yeban_model::EntityId>());
            preview_track_pan(&ui, id - 1, clamped);
            let old_val = mixer_track_state(&port, &track_id).map_or(0.0, |state| state.pan);
            if (old_val - clamped).abs() <= f32::EPSILON {
                return;
            }
            let op = yeban_model::Op::SetParam {
                target: yeban_model::AutomationTarget::TrackPan { track_id: tid },
                old_val,
                new_val: clamped,
            };
            if aether_commit(&ui, &port, vec![op], "aether: 声像") {
                let pan_text = crate::bridge::pan_display(pan_millis_of(clamped));
                ui.set_status_selection(format!("轨道 #{} 声像: {}", id, pan_text).into());
            } else {
                report_commit_rejected(&ui, CommitRejectionAction::Pan);
            }
        }
    });

    ui.on_track_instrument_change({
        let w = weak.clone();
        let port = Rc::clone(&port);
        let engine = Rc::clone(&engine);
        move |id: i32, inst: SharedString| {
            let ui = try_upgrade_ui!(w);
            let inst_str = inst.as_str();
            match inst_str {
                "fx:eq" => {
                    select_aether_track_for_action(&ui, id);
                    ui.invoke_device_insert_eq();
                    return;
                }
                "fx:reverb" => {
                    select_aether_track_for_action(&ui, id);
                    ui.invoke_device_insert_reverb();
                    return;
                }
                "fx:compressor" | "fx:comp" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Compressor,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:delay" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Delay,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:convolution" | "fx:conv" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::ConvolutionReverb,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:sample-delay" | "fx:sample_delay" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::SampleDelay,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:clipper" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Clipper,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:tape" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Tape,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:limiter" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Limiter,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:gate" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::NoiseGate,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:amp-cab" | "fx:amp_cab" | "fx:amp" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::AmpCab,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:multiband" | "fx:multiband-comp" | "fx:mbc" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::MultibandComp,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:deesser" | "fx:de-esser" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::DeEsser,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:chorus" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Chorus,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:flanger" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Flanger,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:vibrato" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Vibrato,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:micro-pitch" | "fx:micro_pitch" | "fx:micropitch" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::MicroPitch,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:vocal-rider" | "fx:vocal_rider" | "fx:rider" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::VocalRider,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:vocal-shifter" | "fx:vocal_shifter" | "fx:shifter" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::VocalShifter,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                // T-FIX-2019759：comb/transient/crusher/noise 四组补一键插入
                // 入口（与既有十二种同为 fx: 动作面；轨道菜单仍只列四种常用）。
                "fx:comb" | "fx:comb-filter" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Comb,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:transient" | "fx:transient-shaper" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Transient,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:crusher" | "fx:bit-crusher" | "fx:bitcrusher" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Crusher,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "fx:noise" | "fx:noise-source" => {
                    select_aether_track_for_action(&ui, id);
                    insert_builtin_device(
                        &ui,
                        &port,
                        crate::bridge::BuiltinEffect::Noise,
                        DeviceTarget::DisplayTrack,
                    );
                    return;
                }
                "track:freeze-bounce" => {
                    select_aether_track_for_action(&ui, id);
                    let target = resolve_instrument_target_track(&ui, &port, id).and_then(|tid| {
                        port.with_project(|project| {
                            project
                                .tracks
                                .get(&tid)
                                .map(|tr| (tid, tr.is_frozen()))
                        })
                        .flatten()
                    });
                    match freeze_bounce_decision(target.map(|(_, frozen)| frozen)) {
                        FreezeBounceDecision::NoTrack => {
                            report_notice(
                                &ui,
                                &crate::tr!("请先选中一条要冻结/解冻的音轨"),
                                true,
                            );
                        }
                        FreezeBounceDecision::AlreadyFrozen => {
                            report_notice(
                                &ui,
                                &crate::tr!("该轨已经是冻结状态：不重复烘焙，也不改工程"),
                                false,
                            );
                        }
                        FreezeBounceDecision::Proceed => {
                            let (tid, old_frozen) = target.expect("Proceed 必有目标轨");
                            let ops = vec![yeban_model::Op::SetTrackFrozen {
                                track_id: tid,
                                old_frozen,
                                new_frozen: true,
                            }];
                            match port.commit_ops(now_ms(), "冻结轨道（烘焙 WAV）", ops) {
                                Ok(_) => {
                                    refresh_undo_window(&ui, &port, true);
                                    match report_freeze_bake_skip(&ui, &port, &engine, tid) {
                                        FreezeBakeActionOutcome::Baked => report_notice(
                                            &ui,
                                            &crate::tr!("已冻结当前轨（烘焙完成）"),
                                            false,
                                        ),
                                        FreezeBakeActionOutcome::Deferred => report_notice(
                                            &ui,
                                            &crate::tr!("已冻结当前轨（触发烘焙 WAV）"),
                                            false,
                                        ),
                                        FreezeBakeActionOutcome::Skipped
                                        | FreezeBakeActionOutcome::Failed => {}
                                    }
                                }
                                Err(err) => {
                                    // 主总线等拒绝不得静默：与 GUI 冻结切换同口径，
                                    // toast 带具体原因（审计 549 R3）。
                                    eprintln!("[yeban-app] Aether 冻结被拒绝：{err}");
                                    let reason = err.to_string();
                                    report_freeze_failure(
                                        &ui,
                                        crate::trf!("冻结失败：{}", reason),
                                        reason,
                                    );
                                }
                            }
                        }
                    }
                    return;
                }
                "audio:vocal-polish" => {
                    select_aether_track_for_action(&ui, id);
                    let Some(tid) = resolve_instrument_target_track(&ui, &port, id) else {
                        report_notice(&ui, "请先选中包含音频片段的轨道", true);
                        return;
                    };
                    let clip_info = port
                        .with_project(|project| {
                            let sr = project.audio_config.sample_rate.hz();
                            let track = project.tracks.get(&tid)?;
                            for placement in track.clips.values() {
                                let entry = project.clip_pool.get(&placement.clip_id)?;
                                if let yeban_model::ClipContent::Audio { asset, .. } = &entry.content
                                {
                                    return Some((
                                        asset.clone(),
                                        sr,
                                        placement.start_tick,
                                        placement.duration_ticks,
                                        entry.name.clone(),
                                    ));
                                }
                            }
                            None
                        })
                        .flatten();
                    let Some((asset_hash, sample_rate, start_tick, duration_ticks, clip_name)) =
                        clip_info
                    else {
                        report_notice(&ui, "当前轨没有可去噪的音频片段", true);
                        return;
                    };
                    let Some(raw_bytes) = port.asset_bytes_shared(&asset_hash) else {
                        report_notice(&ui, "未在资产池中找到音频字节，无法去噪", true);
                        return;
                    };
                    let weak_ui = slint::ComponentHandle::as_weak(&ui);
                    let weak_port = Rc::downgrade(&port);
                    thread_local! {
                        static VOCAL_POLISH_PORTS: std::cell::RefCell<
                            std::collections::BTreeMap<u64, std::rc::Weak<UndoPort>>,
                        > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
                    }
                    static NEXT_VOCAL_POLISH_JOB: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    let job_id = NEXT_VOCAL_POLISH_JOB
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    VOCAL_POLISH_PORTS.with(|map| {
                        map.borrow_mut().insert(job_id, weak_port);
                    });
                    report_notice(&ui, "正在后台执行人声去噪...", false);
                    let spawn = std::thread::Builder::new()
                        .name("yeban-vocal-polish".to_owned())
                        .spawn(move || {
                            let result: Result<(Vec<u8>, usize, u64, u32), &'static str> = (|| {
                                let decoded = yeban_decode::decode_bytes(
                                    &raw_bytes,
                                    &yeban_decode::DecodeOptions::default(),
                                )
                                .map_err(|_| "audio decode failed for vocal polish")?;
                                let ch = usize::from(decoded.channels().max(1));
                                let mono: Vec<f32> = decoded
                                    .samples()
                                    .chunks_exact(ch)
                                    .map(|frame| frame.iter().copied().sum::<f32>() / (ch as f32))
                                    .collect();
                                let out_sr = decoded.sample_rate().max(sample_rate);
                                let (polished, report) = run_vocal_polish_mono(
                                    &mono,
                                    out_sr,
                                    yeban_dsp::gate::NoiseGateParams::default(),
                                    &[],
                                    &[],
                                    &[],
                                );
                                let frames = polished.len() as u64;
                                let mut wav_bytes = Vec::new();
                                let spec = hound::WavSpec {
                                    channels: 1,
                                    sample_rate: out_sr,
                                    bits_per_sample: 32,
                                    sample_format: hound::SampleFormat::Float,
                                };
                                let mut writer = hound::WavWriter::new(
                                    std::io::Cursor::new(&mut wav_bytes),
                                    spec,
                                )
                                .map_err(|_| "failed to create vocal polish WAV writer")?;
                                for &s in &polished {
                                    writer
                                        .write_sample(s)
                                        .map_err(|_| "failed to write vocal polish WAV sample")?;
                                }
                                writer
                                    .finalize()
                                    .map_err(|_| "failed to finalize vocal polish WAV")?;
                                if wav_bytes.is_empty() {
                                    return Err("vocal polish produced empty WAV output");
                                }
                                Ok((wav_bytes, report.gated_samples, frames, out_sr))
                            })();
                            let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                                let Some(port) = VOCAL_POLISH_PORTS
                                    .with(|map| map.borrow_mut().remove(&job_id))
                                    .and_then(|w| w.upgrade())
                                else {
                                    return;
                                };
                                let (wav_bytes, gated_samples, frames, sample_rate) = match result {
                                    Ok(quad) => quad,
                                    Err(msg) => {
                                        report_notice(&ui, msg, true);
                                        return;
                                    }
                                };
                                let new_hash = yeban_model::AssetHash::of_bytes(&wav_bytes);
                                let indexed_assets = port
                                    .with_project(|project| {
                                        project.assets.keys().cloned().collect()
                                    })
                                    .unwrap_or_default();
                                let ops = super::audio_tools::plan_generated_audio_clip_ops(
                                    &format!("{clip_name} (去噪)"),
                                    new_hash.clone(),
                                    &wav_bytes,
                                    frames,
                                    sample_rate,
                                    &indexed_assets,
                                    tid,
                                    start_tick,
                                    duration_ticks,
                                );
                                port.insert_asset(new_hash, wav_bytes);
                                if port.commit_ops(now_ms(), "人声去噪并写回片段", ops).is_ok() {
                                    refresh_undo_window(&ui, &port, true);
                                    report_notice(
                                        &ui,
                                        &format!(
                                            "人声去噪完成并写回：{} 采样（仅噪声门，气口/EQ 未处理）",
                                            gated_samples
                                        ),
                                        false,
                                    );
                                } else {
                                    report_notice(&ui, "人声去噪结果提交失败", true);
                                }
                            });
                        });
                    if spawn.is_err() {
                        VOCAL_POLISH_PORTS.with(|map| {
                            map.borrow_mut().remove(&job_id);
                        });
                        report_notice(&ui, "无法启动后台人声去噪线程", true);
                    }
                    return;
                }
                "audio:to-midi" => {
                    select_aether_track_for_action(&ui, id);
                    let Some(tid) = resolve_instrument_target_track(&ui, &port, id) else {
                        report_notice(&ui, "请先选中包含音频片段的轨道", true);
                        return;
                    };
                    let clip_info = port
                        .with_project(|project| {
                            let bpm = project.tempo_map.values().next().copied().unwrap_or(120.0);
                            let track = project.tracks.get(&tid)?;
                            for placement in track.clips.values() {
                                let entry = project.clip_pool.get(&placement.clip_id)?;
                                if let yeban_model::ClipContent::Audio { asset, .. } = &entry.content
                                {
                                    return Some((
                                        asset.clone(),
                                        bpm,
                                        placement.start_tick,
                                        placement.duration_ticks,
                                        entry.name.clone(),
                                    ));
                                }
                            }
                            None
                        })
                        .flatten();
                    let Some((asset_hash, bpm, start_tick, duration_ticks, clip_name)) = clip_info
                    else {
                        report_notice(&ui, "当前轨没有可提取 MIDI 的音频片段", true);
                        return;
                    };
                    let Some(raw_bytes) = port.asset_bytes_shared(&asset_hash) else {
                        report_notice(&ui, "未在资产池中找到音频字节，无法提取 MIDI", true);
                        return;
                    };
                    let weak_ui = slint::ComponentHandle::as_weak(&ui);
                    let weak_port = Rc::downgrade(&port);
                    thread_local! {
                        static AUDIO_TO_MIDI_PORTS: std::cell::RefCell<
                            std::collections::BTreeMap<u64, std::rc::Weak<UndoPort>>,
                        > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
                    }
                    static NEXT_AUDIO_TO_MIDI_JOB: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    let job_id = NEXT_AUDIO_TO_MIDI_JOB
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    AUDIO_TO_MIDI_PORTS.with(|map| {
                        map.borrow_mut().insert(job_id, weak_port);
                    });
                    report_notice(&ui, "正在后台提取 MIDI...", false);
                    let spawn = std::thread::Builder::new()
                        .name("yeban-audio-to-midi".to_owned())
                        .spawn(move || {
                            let result: Result<
                                std::collections::BTreeMap<
                                    yeban_model::EntityId,
                                    yeban_model::MidiNote,
                                >,
                                &'static str,
                            > = (|| {
                                let decoded = yeban_decode::decode_bytes(
                                    &raw_bytes,
                                    &yeban_decode::DecodeOptions::default(),
                                )
                                .map_err(|_| "audio decode failed for audio-to-midi")?;
                                let ch = usize::from(decoded.channels().max(1));
                                let mono: Vec<f32> = decoded
                                    .samples()
                                    .chunks_exact(ch)
                                    .map(|frame| frame.iter().copied().sum::<f32>() / (ch as f32))
                                    .collect();
                                let notes = crate::audio_slicer::audio_to_midi_notes(
                                    &mono,
                                    decoded.sample_rate(),
                                    bpm,
                                    &[],
                                );
                                let mut note_map = std::collections::BTreeMap::new();
                                for note in &notes {
                                    let nid = yeban_model::EntityId::new();
                                    note_map.insert(
                                        nid,
                                        yeban_model::MidiNote {
                                            id: nid,
                                            pitch: note.pitch,
                                            start_tick: note.start_tick,
                                            duration_ticks: note.duration_ticks.max(1),
                                            velocity: note.velocity,
                                            channel: Some(0),
                                            probability: None,
                                            ratchet: None,
                                            micro_timing_ticks: None,
                                            slide: None,
                                            pitch_bend_curve: Vec::new(),
                                            syllable: None,
                                            phonemes: Vec::new(),
                                            detune_cents: None,
                                        },
                                    );
                                }
                                Ok(note_map)
                            })();
                            let _ = weak_ui.upgrade_in_event_loop(move |ui| {
                                let Some(port) = AUDIO_TO_MIDI_PORTS
                                    .with(|map| map.borrow_mut().remove(&job_id))
                                    .and_then(|w| w.upgrade())
                                else {
                                    return;
                                };
                                let note_map = match result {
                                    Ok(m) => m,
                                    Err(msg) => {
                                        report_notice(&ui, msg, true);
                                        return;
                                    }
                                };
                                let note_count = note_map.len();
                                let new_clip_id = yeban_model::EntityId::new();
                                let new_placement = yeban_model::ClipPlacement {
                                    id: yeban_model::EntityId::new(),
                                    clip_id: new_clip_id,
                                    start_tick,
                                    duration_ticks,
                                    ..yeban_model::ClipPlacement::default()
                                };
                                let target_midi_track = port
                                    .with_project(|project| {
                                        project
                                            .tracks
                                            .iter()
                                            .find(|(_, tr)| tr.kind == yeban_model::TrackKind::Midi)
                                            .map(|(&id, _)| id)
                                    })
                                    .flatten()
                                    .unwrap_or(tid);
                                let ops = vec![
                                    yeban_model::Op::AddClip {
                                        clip: yeban_model::ClipPoolEntry {
                                            id: new_clip_id,
                                            name: format!("{clip_name} (MIDI)"),
                                            content: yeban_model::ClipContent::Midi {
                                                notes: note_map,
                                            },
                                        },
                                    },
                                    yeban_model::Op::AddClipPlacement {
                                        track_id: target_midi_track,
                                        placement: new_placement,
                                    },
                                ];
                                if port.commit_ops(now_ms(), "音频转 MIDI 片段", ops).is_ok() {
                                    refresh_undo_window(&ui, &port, true);
                                    report_notice(
                                        &ui,
                                        &format!(
                                            "音频转 MIDI 完成：提取 {} 个音符并写入工程",
                                            note_count
                                        ),
                                        false,
                                    );
                                }
                            });
                        });
                    if spawn.is_err() {
                        AUDIO_TO_MIDI_PORTS.with(|map| {
                            map.borrow_mut().remove(&job_id);
                        });
                        report_notice(&ui, "无法启动后台音频转 MIDI 线程", true);
                    }
                    return;
                }
                "piano-roll:expression-point" => {
                    select_aether_track_for_action(&ui, id);
                    if let Some(tid) = resolve_instrument_target_track(&ui, &port, id) {
                        let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
                        let ops_result = port.with_project(|project| {
                            apply_expression_lane_point(
                                project,
                                tid,
                                crate::bridge::PianoRollExpressionLane::PitchBend,
                                tick,
                                0.5,
                            )
                        });
                        if let Some(Ok(ops)) = ops_result {
                            let _ = port.commit_ops(
                                now_ms(),
                                "写入钢琴卷帘表情泳道控制点",
                                ops,
                            );
                            report_notice(&ui, "已写入表情泳道控制点", false);
                        }
                    }
                    return;
                }
                "sfz:default" => {
                    select_aether_track_for_action(&ui, id);
                    // 记住发起轨：装载成功后绑定到它（期间切轨不误绑新轨）。
                    match resolve_instrument_target_track(&ui, &port, id) {
                        Some(track) => {
                            let _ = request_sfz_bind_on_load(track);
                        }
                        None => {
                            let msg = crate::tr!("[音色] 未找到发起轨，SFZ 将只装载不绑定");
                            ui.set_module_status(msg.clone().into());
                            ui.set_module_status_succeeded(false);
                            update_toast(&ui, msg);
                        }
                    }
                    ui.invoke_load_sfz();
                    return;
                }
                _ => {}
            }
            if let Some(path) = inst_str.strip_prefix("sfz:") {
                let trimmed = path.trim();
                if trimmed.is_empty() {
                    let msg = "[音色] SFZ 路径为空，未加载";
                    ui.set_module_status(msg.into());
                    ui.set_module_status_succeeded(false);
                    update_toast(&ui, msg);
                    return;
                }
                let Some(tid) = resolve_instrument_target_track(&ui, &port, id) else {
                    return;
                };
                static AETHER_SFZ_PROBE_GEN: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let gen_id = AETHER_SFZ_PROBE_GEN
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                let trimmed_owned = trimmed.to_owned();
                let inst_owned = inst_str.to_owned();
                let loading_msg = format!(
                    "[音色] 正在验证 SFZ: {}…",
                    instrument_display_label(&inst_owned)
                );
                ui.set_module_status(loading_msg.into());
                ui.set_module_status_succeeded(false);
                let (tx, rx) = std::sync::mpsc::channel();
                let probe_path = trimmed_owned.clone();
                let spawn_res = std::thread::Builder::new()
                    .name("yeban-aether-sfz-probe".to_owned())
                    .spawn(move || {
                        let probe = crate::bridge::probe_instrument_samples(&probe_path);
                        let _ = tx.send(probe);
                    });
                if let Err(err) = spawn_res {
                    let msg = format!("[音色] 启动 SFZ 后台验证失败: {err}");
                    ui.set_module_status(msg.clone().into());
                    ui.set_module_status_succeeded(false);
                    update_toast(&ui, msg);
                    return;
                }
                let probe_timer: Rc<RefCell<Option<crate::ui_scheduler::UiTimer>>> =
                    Rc::new(RefCell::new(Some(crate::ui_scheduler::UiTimer::default())));
                let timer_slot = Rc::clone(&probe_timer);
                let weak_done = ui.as_weak();
                let port_done = Rc::clone(&port);
                if let Some(timer) = probe_timer.borrow().as_ref() {
                    timer.start(
                        slint::TimerMode::Repeated,
                        std::time::Duration::from_millis(16),
                        move || {
                            if AETHER_SFZ_PROBE_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id
                            {
                                if let Some(t) = timer_slot.borrow_mut().take() {
                                    t.stop();
                                }
                                return;
                            }
                            let probe = match rx.try_recv() {
                                Ok(probe) => probe,
                                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    if let Some(t) = timer_slot.borrow_mut().take() {
                                        t.stop();
                                    }
                                    return;
                                }
                            };
                            if let Some(t) = timer_slot.borrow_mut().take() {
                                t.stop();
                            }
                        let Some(ui) = weak_done.upgrade() else {
                            return;
                        };
                        match probe {
                            crate::bridge::InstrumentSampleProbe::Installable {
                                decoded_samples,
                            } => {
                                if commit_sampler_binding_to(
                                    &ui,
                                    &port_done,
                                    tid,
                                    Some(&trimmed_owned),
                                    "aether: 更换 SFZ 音色",
                                ) != SamplerBindOutcome::Failed
                                {
                                    let msg = format!(
                                        "[音色] 已加载 SFZ: {} ({decoded_samples} 样本)",
                                        instrument_display_label(&inst_owned)
                                    );
                                    ui.set_module_status(msg.clone().into());
                                    ui.set_module_status_succeeded(true);
                                    update_toast(&ui, msg);
                                }
                            }
                            crate::bridge::InstrumentSampleProbe::MissingSamples {
                                missing_files,
                                missing_sample_paths,
                                silent_regions,
                                ..
                            } => {
                                let msg = if missing_files > 0 {
                                    format!(
                                        "[音色] {}",
                                        crate::bridge::instrument_missing_samples_status(
                                            &inst_owned,
                                            missing_files,
                                            &missing_sample_paths,
                                        )
                                    )
                                } else {
                                    format!(
                                        "[音色] 拒绝加载 SFZ: 有 {silent_regions} 个区域没有样本 ({trimmed_owned})—— 换一份 SFZ 重试"
                                    )
                                };
                                ui.set_module_status(msg.clone().into());
                                ui.set_module_status_succeeded(false);
                                update_toast(&ui, msg);
                            }
                            crate::bridge::InstrumentSampleProbe::UnreadableSfz => {
                                let msg = format!(
                                    "[音色] SFZ 文件不存在或解析失败: {trimmed_owned}"
                                );
                                ui.set_module_status(msg.clone().into());
                                ui.set_module_status_succeeded(false);
                                update_toast(&ui, msg);
                            }
                        }
                        },
                    );
                }
                return;
            }
            let Some((track_name, ops_res)) = port
                .with_project(|project| {
                    let tid = if id > 0 {
                        track_id_at(&ui, id - 1)
                            .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                            .or_else(|| display_track(&ui, project).map(|t| t.id))
                    } else {
                        display_track(&ui, project).map(|t| t.id)
                    }
                    .or_else(|| project.tracks.keys().next().copied())?;
                    let track = project.tracks.get(&tid)?;
                    Some((
                        track.name.clone(),
                        crate::bridge::instrument_preset_ops(project, tid, inst_str),
                    ))
                })
                .flatten()
            else {
                return;
            };
            let (name, ops) = match ops_res {
                Ok(pair) => pair,
                Err(reason) => {
                    update_toast(&ui, format!("[音色] {reason}"));
                    return;
                }
            };
            if aether_commit_domains(
                &ui,
                &port,
                ops,
                &format!("aether: 音色 {name}"),
                ProjectionDirtyDomains::TRACKS_MIXER
                    .union(ProjectionDirtyDomains::DEVICES_ROUTING),
            ) {
                update_toast(&ui, format!("[音色] 轨道“{}”已切换为 {name}", track_name));
            } else {
                report_commit_rejected(&ui, CommitRejectionAction::Instrument);
            }
        }
    });

    ui.on_track_instrument_preview({
        let w = weak.clone();
        move |_id: i32, inst: SharedString| {
            let ui = try_upgrade_ui!(w);
            let inst_str = inst.as_str();
            let known = crate::bridge::physical_instrument_preset_label(inst_str).is_some()
                || crate::bridge::synth_preset_definition(inst_str).is_some()
                || matches!(
                    inst_str,
                    "fx:eq"
                        | "fx:reverb"
                        | "fx:compressor"
                        | "fx:comp"
                        | "fx:delay"
                        | "fx:gate"
                        | "sfz:default"
                )
                || inst_str.starts_with("sfz:");
            if !known {
                let msg = format!("[音色] 未识别的预置: {inst_str}");
                ui.set_module_status(msg.clone().into());
                ui.set_module_status_succeeded(false);
                update_toast(&ui, msg);
                return;
            }
            let label = instrument_display_label(inst_str);
            let msg = format!("[音色] 试听预置“{label}”（预览不改变当前工程；确认后才应用）");
            ui.set_module_status(msg.clone().into());
            ui.set_module_status_succeeded(true);
            update_toast(&ui, msg);
        }
    });
    ui.on_track_instrument_apply({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |id: i32, inst: SharedString, label: SharedString| {
            let _input_latency =
                crate::ui_latency::InputResponseGuard::start("track-instrument-apply");
            let ui = try_upgrade_ui!(w);
            let before = port.revision_key();
            ui.invoke_track_instrument_change(id, inst.clone());
            if port.revision_key() == before {
                return;
            }
            let expected = instrument_display_label(inst.as_str());
            let Some(Some(actual)) = port.with_project(|project| {
                let tid = if id > 0 {
                    track_id_at(&ui, id - 1)
                        .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                        .or_else(|| display_track(&ui, project).map(|t| t.id))
                } else {
                    display_track(&ui, project).map(|t| t.id)
                };
                let tid = tid.or_else(|| project.tracks.keys().next().copied())?;
                let actual = project
                    .tracks
                    .get(&tid)
                    .and_then(|track| {
                        track
                            .devices
                            .iter()
                            .find(|device| device.name == expected)
                            .or_else(|| track.devices.iter().find(|device| !device.name.is_empty()))
                    })
                    .map(|device| device.name.clone())
                    .unwrap_or_else(|| "无设备".to_owned());
                Some(actual)
            }) else {
                return;
            };
            let preset = if label.trim().is_empty() {
                expected
            } else {
                label.to_string()
            };
            let msg = format!("[音色] 已应用预置“{preset}” · 实际设备“{actual}”");
            ui.set_module_status(msg.clone().into());
            ui.set_module_status_succeeded(true);
            update_toast(&ui, msg);
        }
    });

    // 恢复上次会话的 MONO 开关到引擎监听路径（仅 UI 属性恢复不够）。
    engine.borrow().set_monitor_mono(ui.get_control_room_mono());
    ui.on_control_room_toggle_dim({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine.borrow().set_monitor_dim(ui.get_control_room_dim());
                update_control_room_status(&ui, "DIM");
            }
        }
    });
    ui.on_control_room_toggle_mono({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine.borrow().set_monitor_mono(ui.get_control_room_mono());
                let _ = crate::settings::update(|settings| {
                    settings.control_room_mono = Some(ui.get_control_room_mono());
                });
                update_control_room_status(&ui, "MONO");
            }
        }
    });
    ui.on_control_room_toggle_side({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine.borrow().set_monitor_side(ui.get_control_room_side());
                update_control_room_status(&ui, "SIDE");
            }
        }
    });
    ui.on_control_room_set_solo_mode({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move |mode_str| {
            if let Some(ui) = w.upgrade() {
                let mode = yeban_engine::mixer::SoloMode::from_name(mode_str.as_str())
                    .unwrap_or(yeban_engine::mixer::SoloMode::Sip);
                engine.borrow().set_solo_mode(mode);
                ui.set_control_room_solo_mode(mode.as_name().into());
                ui.set_control_room_cue_on_main(!matches!(
                    mode,
                    yeban_engine::mixer::SoloMode::Sip
                ));
                update_control_room_status(&ui, mode.as_name());
            }
        }
    });
    ui.on_control_room_set_cue_gain({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move |gain| {
            if let Some(ui) = w.upgrade() {
                let clamped = gain.clamp(0.0, 2.0);
                engine.borrow().set_cue_gain(clamped);
                ui.set_control_room_cue_gain(clamped);
                update_control_room_status(&ui, "CUE");
            }
        }
    });
    ui.on_control_room_toggle_cue_mute({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine.borrow().set_cue_mute(ui.get_control_room_cue_mute());
                update_control_room_status(&ui, "CUE-MUTE");
            }
        }
    });
    ui.on_control_room_toggle_talkback({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine
                    .borrow()
                    .set_talkback_active(ui.get_control_room_talkback());
                update_control_room_status(&ui, "TALKBACK");
            }
        }
    });
    ui.on_control_room_toggle_talkback_dim({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine
                    .borrow()
                    .set_talkback_dim(ui.get_control_room_talkback_dim());
                update_control_room_status(&ui, "TB-DIM");
            }
        }
    });
    ui.on_control_room_toggle_cue_on_main({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                engine
                    .borrow()
                    .set_cue_audition_on_main(ui.get_control_room_cue_on_main());
                update_control_room_status(&ui, "CUE-MAIN");
            }
        }
    });
    ui.on_control_room_set_translation_profile({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move |profile_str| {
            if let Some(ui) = w.upgrade() {
                let profile =
                    yeban_engine::mixer::MonitorTranslationProfile::from_name(profile_str.as_str())
                        .unwrap_or_default();
                engine.borrow().set_monitor_translation_profile(profile);
                ui.set_control_room_translation_profile(profile.as_name().into());
                ui.set_control_room_translation_trim(
                    format!("TRIM {:+.1} dB", profile.headroom_trim_db()).into(),
                );
                update_control_room_status(&ui, profile.as_name());
            }
        }
    });
    ui.on_control_room_toggle_streaming_norm({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                let enabled = ui.get_control_room_streaming_norm();
                if let Ok(lufs) = ui.get_lufs_integrated().as_str().parse::<f32>() {
                    engine.borrow().update_monitor_streaming_penalty(lufs);
                }
                engine.borrow().set_monitor_streaming_norm_preview(enabled);
                update_control_room_status(&ui, "-14 LUFS");
            }
        }
    });

    ui.on_piano_note_create({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |row: i32, step: i32| {
            let ui = try_upgrade_ui!(w);
            let pitch =
                crate::bridge::pitch_for_roll_row_with_base(row, roll_base_pitch(&ui)).unwrap_or(0);
            let start_tick = u64::try_from(step.max(0)).unwrap_or(0) * 240;
            let note =
                yeban_model::MidiNote::new(yeban_model::EntityId::new(), start_tick, pitch, 240);
            let selected_track = selected_track_id(&ui);
            let selected_clip = ui.get_selected_clip_ulid().to_string();
            let Some(inserted_res) = port.with_project(|project| {
                build_roll_note_insert_ops(
                    project,
                    selected_track.as_deref(),
                    Some(selected_clip.as_str()),
                    note,
                )
            }) else {
                return;
            };
            let inserted = match inserted_res {
                Ok(inserted) => inserted,
                Err(reason) => {
                    ui.set_roll_edit_status(reason.into());
                    update_toast(&ui, reason);
                    return;
                }
            };
            if let Err(err) = port.commit_ops(now_ms(), "aether: 新建音符", inserted.ops.clone())
            {
                eprintln!("[yeban-app] 新建音符提交被拒绝：{err}");
                report_commit_rejected_in_roll(&ui, CommitRejectionAction::Note);
            } else {
                let _ = port.with_project(|updated_project| {
                    sync_roll_target_selection(&ui, updated_project, &inserted);
                });
                if let Some(notice) = auto_insert_status_message(&inserted) {
                    ui.set_roll_edit_status(notice.into());
                    update_toast(&ui, notice);
                } else {
                    ui.set_roll_edit_status("".into());
                }
                refresh_undo_window(&ui, &port, true);
                ui.invoke_piano_key_audition(midi_pitch_name(pitch).into(), row);
            }
        }
    });

    ui.on_command_execute({
        let w = weak.clone();
        let port = Rc::clone(&port);
        let silence_engine = Rc::clone(&engine);
        #[cfg(feature = "in-process-mcp")]
        let engine = Rc::clone(&engine);
        #[cfg(feature = "in-process-mcp")]
        let picker = Rc::clone(&picker);
        #[cfg(feature = "in-process-mcp")]
        let last_stems_output_dir = Rc::clone(&last_stems_output_dir);
        move |cmd| {
            let _input_latency_guard = crate::ui_latency::InputResponseGuard::start(cmd.as_str());
            if let Some(ui) = w.upgrade() {
                #[cfg(feature = "in-process-mcp")]
                let w = w.clone();
                // T-FIX-2016187: 执行任何命令（顶部菜单项、命令面板、快捷键命令）
                // 都先解散已开的音色弹出菜单 —— 打开其他菜单/对话框不得让它悬浮遮挡。
                ui.set_dock_instrument_menu_open(false);
                match cmd.as_str() {
                    "edit-copy" => {
                        let _ = port.with_project(|project| {
                            clipboard_copy_from_context(&ui, project);
                        });
                    }
                    "edit-paste" => {
                        clipboard_paste_from_port(&ui, &port);
                    }
                    "edit-cut" => {
                        clipboard_cut_from_port(&ui, &port);
                    }
                    "merge-clips" => {
                        if port.has_project() {
                            merge_selected_clip_placements(&ui, &port);
                        }
                    }
                    "place-audio-clip" => place_latest_audio_clip(&ui, &port),
                    "clip-delete" => {
                        delete_selected_clip_placement(&ui, &port);
                    }
                    "clip-copy" => {
                        let frozen = port
                            .with_project(|project| {
                                super::roll_editing::frozen_clip_selection_for_ui(&ui, project)
                            })
                            .flatten();
                        if let Some(disclosure) = frozen {
                            super::roll_editing::report_clipboard_copy_frozen(&ui, &disclosure);
                        } else if let Some(ok) =
                            port.with_project(|project| clipboard_copy_selected(&ui, project))
                        {
                            report_clipboard(&ui, ClipboardVerb::Copy, ok);
                        }
                    }
                    "clip-mute" => {
                        super::roll_editing::toggle_selected_clip_mute(&ui, &port);
                    }
                    "clip-solo" => {
                        super::roll_editing::toggle_selected_clip_solo(&ui, &port);
                    }
                    "clip-split-playhead" => clip_menu_split(&ui, &port),
                    "clip-trim-start-playhead" => clip_menu_trim(&ui, &port, ClipTrimEdge::Start),
                    "clip-trim-end-playhead" => clip_menu_trim(&ui, &port, ClipTrimEdge::End),
                    "clip-fade-in-beat" => clip_menu_fade(&ui, &port, ClipFadeMenu::InBeat),
                    "clip-fade-out-beat" => clip_menu_fade(&ui, &port, ClipFadeMenu::OutBeat),
                    "clip-fade-in-bar" => clip_menu_fade(&ui, &port, ClipFadeMenu::InBar),
                    "clip-fade-out-bar" => clip_menu_fade(&ui, &port, ClipFadeMenu::OutBar),
                    "clip-fade-clear" => clip_menu_fade(&ui, &port, ClipFadeMenu::Clear),
                    "clip-reverse" => super::roll_editing::clip_menu_toggle_reverse(&ui, &port),
                    "clip-normalize-peak" => clip_menu_normalize_peak(&ui, &port),
                    "place-audio-clip-new-track" => {
                        place_latest_audio_clip_on_new_track(&ui, &port)
                    }
                    "midi-quickstart" => {
                        let selected = selected_track_id(&ui);
                        if let Some(plan_res) = port.with_project(|project| {
                            crate::bridge::midi_entry_ops(project, selected.as_deref())
                        }) {
                            match plan_res {
                                Ok(plan) => {
                                    if !plan.ops.is_empty()
                                        && port
                                            .commit_ops(
                                                now_ms(),
                                                "midi quickstart",
                                                plan.ops.clone(),
                                            )
                                            .is_err()
                                    {
                                        report_rejected(&ui, "新建 MIDI 片段");
                                        return;
                                    }
                                    ui.set_selected_track_id(
                                        plan.track_id.to_canonical_string().into(),
                                    );
                                    ui.set_selected_clip_ulid(
                                        plan.placement_id.to_canonical_string().into(),
                                    );
                                    refresh_undo_window(&ui, &port, true);
                                    let _ = apply_action(
                                        &ui,
                                        Some(&port),
                                        None,
                                        crate::input::Action::SelectTool(
                                            crate::input::Tool::Pencil,
                                        ),
                                    );
                                    ui.set_show_lower_dock(true);
                                    ui.invoke_apply_dock_tab("pianoroll".into());
                                    update_toast(
                                        &ui,
                                        midi_entry_feedback(current_language(), &plan),
                                    );
                                }
                                Err(_) => report_rejected(&ui, "新建 MIDI 片段"),
                            }
                        }
                    }
                    "freeze-track" | "unfreeze-track" => {
                        // T-FIX-2021370：菜单文案按行号投影轨显示，命令目标
                        // 必须同指一条轨。ULID 选中态为空时（重开无 MIDI
                        // 音符工程）回退到行号投影轨，不得静默落空。
                        let want_frozen = cmd.as_str() == "freeze-track";
                        let track_id = selected_track_entity(&ui).or_else(|| {
                            let index =
                                usize::try_from(ui.get_selected_track_index() - 1).ok()?;
                            port.with_project(|project| {
                                project.display_track_ids().get(index).copied()
                            })
                            .flatten()
                        });
                        let Some(track_id) = track_id else {
                            update_toast(&ui, crate::tr!("请先选中一条要冻结/解冻的音轨"));
                            return;
                        };
                        let Some(old_frozen_opt) = port.with_project(|project| {
                            project.tracks.get(&track_id).map(|track| track.is_frozen())
                        }) else {
                            update_toast(&ui, crate::tr!("没有可切换冻结状态的工程"));
                            return;
                        };
                        let Some(old_frozen) = old_frozen_opt else {
                            update_toast(&ui, crate::tr!("选中的音轨不在工程里"));
                            return;
                        };
                        // 意图与现状相同必须响亮说明，不得静默切换或无操作：
                        // 冻结态点「冻结」提示已冻结，未冻结态点「解冻」同理。
                        if old_frozen == want_frozen {
                            update_toast(
                                &ui,
                                if want_frozen {
                                    crate::tr!("该轨已经是冻结状态：不重复烘焙，也不改工程")
                                } else {
                                    crate::tr!("该轨尚未冻结：无需解冻，也不改工程")
                                },
                            );
                            return;
                        }
                        let new_frozen = want_frozen;
                        let ops = vec![yeban_model::Op::SetTrackFrozen {
                            track_id,
                            old_frozen,
                            new_frozen,
                        }];
                        if let Err(err) = port.commit_ops(now_ms(), "GUI: 切换轨冻结", ops) {
                            eprintln!("[yeban-app] 冻结切换被拒绝：{err}");
                            let reason = err.to_string();
                            report_freeze_failure(
                                &ui,
                                if new_frozen {
                                    crate::trf!("冻结失败：{}", reason)
                                } else {
                                    crate::trf!("解冻失败：{}", reason)
                                },
                                reason,
                            );
                            return;
                        }
                        refresh_undo_window(&ui, &port, true);
                        if new_frozen {
                            match report_freeze_bake_skip(&ui, &port, &engine, track_id) {
                                FreezeBakeActionOutcome::Baked => {
                                    update_toast(&ui, crate::tr!("已冻结当前轨（烘焙完成）"));
                                }
                                FreezeBakeActionOutcome::Deferred => {
                                    update_toast(&ui, crate::tr!("已冻结当前轨（触发烘焙 WAV）"));
                                }
                                FreezeBakeActionOutcome::Skipped
                                | FreezeBakeActionOutcome::Failed => {}
                            }
                        } else {
                            update_toast(&ui, crate::tr!("已解冻当前轨（恢复实时渲染）"));
                        }
                    }
                    #[cfg(feature = "in-process-mcp")]
                    "export-stems" => {
                        let started = std::time::Instant::now();
                        let lang = current_language();
                        let authorized_dir = STEMS_OVERWRITE_GATE
                            .lock()
                            .ok()
                            .and_then(|gate| gate.authorized_dir());
                        let out_dir = if let Some(dir) = authorized_dir {
                            dir
                        } else if picker.can_prompt() {
                            // 起点目录必须先存在: rfd 解析不了不存在的路径时就跳过
                            // `SetFolder`, 选择器会落到系统默认位置, 与手册「在固定默认目录
                            // 打开」相反。建不出来就响亮失败, 不静默降级。
                            let default_dir = match ensure_stems_output_dir() {
                                Ok(dir) => dir,
                                Err(err) => {
                                    if let Ok(mut gate) = STEMS_OVERWRITE_GATE.lock() {
                                        gate.cancel();
                                    }
                                    report_module_failure(
                                        &ui,
                                        "export-stems",
                                        "stems-create-default-dir-failed",
                                        stems_mkdir_failure_message(lang),
                                        Some(&err.to_string()),
                                    );
                                    return;
                                }
                            };
                            let request = crate::file_picker::PickerRequest::folder(
                                crate::file_picker::PickerTitle::StemsFolder.text(),
                            )
                            .in_directory(default_dir);
                            match picker.choose_folder(&request) {
                                Some(dir) => dir,
                                None => {
                                    if let Ok(mut gate) = STEMS_OVERWRITE_GATE.lock() {
                                        gate.cancel();
                                    }
                                    report_notice(
                                        &ui,
                                        &crate::tr!(
                                            "分轨导出已取消：未选择输出目录，没有写出任何文件。若系统没有可用的文件夹对话框（Linux 缺少 xdg-desktop-portal 时常见），可在命令行用 --export-stems <目录> 导出；默认目录见导出分轨说明。"
                                        ),
                                        true,
                                    );
                                    return;
                                }
                            }
                        } else {
                            stems_output_dir()
                        };
                        if let Err(err) = std::fs::create_dir_all(&out_dir) {
                            if let Ok(mut gate) = STEMS_OVERWRITE_GATE.lock() {
                                gate.cancel();
                            }
                            report_module_failure(
                                &ui,
                                "export-stems",
                                "stems-create-output-dir-failed",
                                stems_mkdir_failure_message(lang),
                                Some(&err.to_string()),
                            );
                            return;
                        }
                        let Some(project) = port.try_project() else {
                            if let Ok(mut gate) = STEMS_OVERWRITE_GATE.lock() {
                                gate.cancel();
                            }
                            let human = stems_no_project_message(lang);
                            report_module_failure(
                                &ui,
                                "export-stems",
                                NO_ACTIVE_PROJECT_CODE,
                                human,
                                None,
                            );
                            return;
                        };
                        let project_path = stems_project_path(&engine.borrow());
                        let existing =
                            crate::export_stems::existing_target_files(&project, &out_dir);
                        let overwrite_targets = match STEMS_OVERWRITE_GATE
                            .lock()
                            .map(|mut gate| gate.request(&out_dir, existing.clone()))
                        {
                            Ok(Ok(())) => existing,
                            Ok(Err(files)) => {
                                ui.set_export_stems_overwrite_files(
                                    files
                                        .iter()
                                        .map(|p| p.display().to_string())
                                        .collect::<Vec<_>>()
                                        .join("\n")
                                        .into(),
                                );
                                ui.set_export_stems_overwrite_prompt(true);
                                return;
                            }
                            Err(error) => {
                                report_notice(
                                    &ui,
                                    &crate::trf!("分轨覆盖确认状态不可用，已停止导出：{}", error),
                                    true,
                                );
                                return;
                            }
                        };
                        if STEMS_EXPORT_IN_FLIGHT
                            .compare_exchange(
                                false,
                                true,
                                std::sync::atomic::Ordering::SeqCst,
                                std::sync::atomic::Ordering::SeqCst,
                            )
                            .is_err()
                        {
                            report_module_failure(
                                &ui,
                                "export-stems",
                                "stems-export-in-progress",
                                stems_export_in_progress_message(lang),
                                None,
                            );
                            return;
                        }
                        let assets_shared = port.assets_for_save_shared();
                        // T-FIX-2021013：导出启动即捕获未合并提案披露快照，同源用于
                        // 在途预检/回执/toast 与 manifest；跨 worker 不重复解析。
                        let pending_disclosure = crate::open::export_pending_disclosure(
                            port.proposals().as_deref(),
                            super::project_io::pending_proposal_count_snapshot(),
                            lang,
                        );
                        let pending_count =
                            pending_disclosure.as_ref().map_or(0, |pending| pending.count);
                        let pending_for_worker = pending_disclosure.clone();
                        let total_hint = project
                            .tracks
                            .values()
                            .filter(|track| {
                                track.id != project.master_bus_track_id
                                    && track.kind != yeban_model::TrackKind::AuxReturn
                            })
                            .count();
                        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                        if let Ok(mut slot) = STEMS_EXPORT_CANCEL.lock() {
                            *slot = Some(std::sync::Arc::clone(&cancel));
                        } else {
                            STEMS_EXPORT_IN_FLIGHT
                                .store(false, std::sync::atomic::Ordering::SeqCst);
                            report_module_failure(
                                &ui,
                                "export-stems",
                                "stems-export-cancel-slot-failed",
                                stems_render_failure_message(lang),
                                None,
                            );
                            return;
                        }
                        *last_stems_output_dir.borrow_mut() = Some(out_dir.clone());
                        // T-FIX-2015912：导出完成前不显示“打开输出目录”（成功完成时才按
                        // !cancelled 显示）；此处同时清掉上一次成功残留的可见态。
                        ui.set_module_receipt_open_folder_visible(false);
                        set_export_stems_exporting(&ui, true);
                        // T-FIX-2016184：新一批开始时清掉上一批的取消受理态与进度快照。
                        set_export_stems_cancelling(&ui, false);
                        // T-FIX-2020651：推进导出代际，同时清掉上一批的进度快照 / 合并闸门 /
                        // 未排空终局；旧批次迟到的进度 tick 与终局都会因代际不符被丢弃。
                        let generation = begin_stems_export_generation();
                        let worker = w.clone();
                        let weak_progress = w.clone();
                        let out_for_msg = out_dir.clone();
                        report_stems_progress(
                            &ui,
                            &crate::open::append_export_pending_warning(
                                &stems_progress_text(
                                    lang,
                                    0,
                                    total_hint,
                                    Some(stems_progress_preparing_label(lang)),
                                ),
                                pending_count,
                                lang,
                            ),
                            0,
                            total_hint,
                        );
                        let cancel_worker = std::sync::Arc::clone(&cancel);
                        let cancel_cleanup = std::sync::Arc::clone(&cancel);
                        let cancel_fallback = std::sync::Arc::clone(&cancel);
                        // T-FIX-2016182：覆盖须原子/可回滚——不再先删旧文件，旧文件只在
                        // 整批新分轨全部成功后才被逐条替换。
                        // T-FIX-2017111：确认按文件集传递——overwrite_targets 是门
                        // （STEMS_OVERWRITE_GATE）核对过的确切目录+文件集（为空表示
                        // 预检无既有目标）；后端逐一核对实际既有目标，清单外目标
                        // 响亮拒绝，⛔ 不再只回布尔放行整批覆盖。
                        let generation_terminal = generation;
                        let export_worker = std::thread::spawn(move || {
                            let mut progress = |sample: &yeban_mcp::domain::stems::StemProgress| {
                                // T-FIX-2020651：worker 只写最新快照 + 合并投递一个进度 tick。
                                // 渲染每 128 帧回调一次（65s 工程 4 次渲染 ≈ 9.7 万次），
                                // 逐次格式化文案 + 逐次 upgrade_in_event_loop 会把 UI 事件队列
                                // 灌满：UI 线程淹在过期进度里，终局投递排在数万条之后永远轮不到
                                // （底栏永久停在在途百分比）。改为同一时刻最多一个 tick 在途，
                                // 其余采样只覆盖快照，UI 线程排空时读最新快照一次刷新到位。
                                // T-FIX-2016184/2016751：快照记下 done/total/当前轨/轨内百分比，
                                // 取消受理与取消终局据此保留“n/m · 当前轨”。
                                let snapshot = StemsProgressSnapshot {
                                    done: sample.done,
                                    total: sample.total,
                                    current: sample.current.clone(),
                                    track_percent: sample.track_percent(),
                                    track_done: sample.track_done,
                                    track_total: sample.track_total,
                                    pending_proposals: pending_count,
                                };
                                if let Ok(mut slot) = LAST_STEMS_PROGRESS.lock() {
                                    *slot = Some(snapshot);
                                }
                                if STEMS_EXPORT_GENERATION
                                    .load(std::sync::atomic::Ordering::SeqCst)
                                    != generation
                                {
                                    return;
                                }
                                if !STEMS_PROGRESS_TICK_IN_FLIGHT
                                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                                {
                                    STEMS_PROGRESS_TICK_POSTS
                                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    let weak = weak_progress.clone();
                                    let _ = weak.upgrade_in_event_loop(move |ui| {
                                        if STEMS_EXPORT_GENERATION
                                            .load(std::sync::atomic::Ordering::SeqCst)
                                            != generation
                                        {
                                            return;
                                        }
                                        STEMS_PROGRESS_TICK_IN_FLIGHT.store(
                                            false,
                                            std::sync::atomic::Ordering::Release,
                                        );
                                        let _ = apply_pending_stems_progress(&ui);
                                    });
                                }
                            };
                            let result =
                                crate::export_stems::export_stems_with_progress_cancellable(
                                    lang,
                                    &project,
                                    &project_path,
                                    &out_dir,
                                    None,
                                    &assets_shared
                                        .iter()
                                        .map(|(hash, bytes)| (hash.clone(), bytes.as_slice()))
                                        .collect::<Vec<_>>(),
                                    Some(cancel_worker),
                                    &mut progress,
                                    Some(&overwrite_targets),
                                    pending_for_worker.as_ref(),
                                );
                            // T-FIX-2020651：终局先落槽，再由 UI 线程排空收口
                            // （`apply_stems_export_outcome`）。进度投递已合并成至多一个在途
                            // tick，终局就排在它后面到达，不再被进度洪峰淹没。
                            let outcome = StemsExportOutcome {
                                generation: generation_terminal,
                                lang,
                                result,
                                out_dir: out_for_msg,
                                started,
                                cancel: cancel_cleanup,
                            };
                            let stored = if let Ok(mut slot) = STEMS_EXPORT_OUTCOME.lock() {
                                *slot = Some(outcome);
                                true
                            } else {
                                false
                            };
                            let loop_alive = stored
                                && worker
                                    .upgrade_in_event_loop(move |ui| {
                                        let _ = apply_stems_export_outcome(&ui);
                                    })
                                    .is_ok();
                            if !loop_alive {
                                // 事件循环已不在（或终局槽不可用）：兜底清在途标志与令牌。
                                STEMS_EXPORT_IN_FLIGHT
                                    .store(false, std::sync::atomic::Ordering::SeqCst);
                                // T-FIX-2016184：事件循环已不在时同样清掉取消受理态。
                                if let Ok(mut slot) = STEMS_EXPORT_CANCEL.lock()
                                    && slot.as_ref().is_some_and(|token| {
                                        std::sync::Arc::ptr_eq(token, &cancel_fallback)
                                    })
                                {
                                    *slot = None;
                                }
                            }
                        });
                        if let Ok(mut pending) = STEMS_EXPORT_WORKER.lock() {
                            *pending = Some(export_worker);
                        }
                    }
                    "cancel-stems-export" => {
                        let lang = current_language();
                        if cancel_stems_export() {
                            // T-FIX-2016184：受理后置灰两个取消按钮；状态行保留
                            // 最近一次进度（n/m · 当前轨），不再回落到 0/0。
                            set_export_stems_cancelling(&ui, true);
                            let progress = last_stems_progress();
                            let (done, total) = (progress.done, progress.total);
                            let current = progress.current.clone();
                            let mut text = if current.is_some() {
                                stems_cancel_requested_message(lang).to_owned()
                            } else {
                                stems_cancel_not_started_message(lang).to_owned()
                            };
                            if current.is_some() {
                                let reached = done.saturating_add(1).min(total);
                                text = format!("{text} · 已到第 {reached}/{total} 轨");
                                if let Some(current) = &current {
                                    text = format!("{text} · {current}");
                                }
                            }
                            let text = crate::open::append_export_pending_warning(
                                &text,
                                progress.pending_proposals,
                                lang,
                            );
                            report_stems_progress(&ui, &text, done, total);
                        } else {
                            set_export_stems_exporting(&ui, false);
                            set_export_stems_cancelling(&ui, false);
                            update_toast(&ui, stems_not_in_progress_message(lang));
                        }
                    }
                    "app-quit" => {
                        if !finish_recording_before_exit(&ui) {
                            return;
                        }
                        if let Some(kind) = close_busy_kind_for_ui(&ui) {
                            show_close_busy_dialog(&ui, kind);
                            return;
                        }
                        let proposals_unsaved = arm_unsaved_guard(&ui, &port);
                        if crate::dirty_guard::current_is_dirty(port.display().head)
                            || proposals_unsaved
                        {
                            ui.set_quit_confirm_open(true);
                        } else {
                            cancel_and_wait_wav_export(); // ⭐ T-FIX-2003176：退出前先取消并 join 分轨 worker，
                            let _ = cancel_and_wait_stems_export();
                            set_export_stems_exporting(&ui, false);
                            set_export_stems_cancelling(&ui, false);
                            let _ = ui.window().hide();
                            if let Err(err) = slint::quit_event_loop() {
                                crate::toast::notify(&ui, format!("[退出] 事件循环未退出：{err}"), false);
                            }
                        }
                    }
                    "open-mod-panel" => {
                        ui.set_mod_panel_open(!ui.get_mod_panel_open());
                    }
                    "open-chord-panel" => {
                        ui.set_chord_panel_open(!ui.get_chord_panel_open());
                    }
                    "open-takes-panel" => {
                        sync_takes_panel(&ui, &port);
                        ui.set_takes_panel_open(true);
                    }
                    "audio:vocal-polish" => {
                        ui.invoke_track_instrument_change(
                            ui.get_selected_track_index(),
                            "audio:vocal-polish".into(),
                        );
                    }
                    "audio:to-midi" => {
                        ui.invoke_track_instrument_change(
                            ui.get_selected_track_index(),
                            "audio:to-midi".into(),
                        );
                    }
                    "audio:spectral-denoise" => {
                        super::audio_tools::dispatch_audio_spectral_denoise(&ui, &port);
                    }
                    "audio:strip-silence" => {
                        super::audio_tools::dispatch_audio_silence_edit(&ui, &port, false);
                    }
                    "audio:trim-silence" => {
                        super::audio_tools::dispatch_audio_silence_edit(&ui, &port, true);
                    }
                    "audio:separate-stems" => {
                        super::audio_tools::dispatch_audio_separate_stems(&ui, &port);
                    }
                    "help-manual" => crate::help::open_manual(&ui),
                    "help-about" => crate::help::open_about(&ui),
                    "help-shortcuts" => crate::help::open_shortcuts(&ui),
                    "help-silence" => {
                        let line = live_audio_device_status_line(&silence_engine);
                        crate::help::open_silence_checklist(&ui, &port, Some(line.as_str()));
                    }
                    "help-onboarding" => crate::help::open_onboarding(&ui),
                    "help-lessons" => crate::help::open_lessons(&ui, &port),
                    "recent-clear" => {
                        crate::settings::clear_recent_projects_async();
                        update_toast(&ui, "最近工程清单已清空（正在后台写回设置）");
                    }
                    "zoom-to-fit" => {
                        let _ = apply_action(&ui, Some(&port), None, Action::ZoomToFit);
                    }
                    other if other.starts_with("help-topic:") => {
                        let anchor = &other["help-topic:".len()..];
                        crate::help::open_help_topic(&ui, anchor, &port);
                    }
                    other => dispatch_aether_command(&ui, other, Some(&port)),
                }
            }
        }
    });

    ui.on_transport_set_scale({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |text| {
            let ui = try_upgrade_ui!(w);
            let new_key_signature = match resolve_transport_key_signature(text.as_str()) {
                Some(key) => key,
                None => {
                    report_notice(&ui, &format!("无法识别的调式身份：{text}"), true);
                    return;
                }
            };
            let old_key_signature =
                some_or_return!(port.with_project(|project| project.key_signature));
            if old_key_signature != new_key_signature {
                aether_commit(
                    &ui,
                    &port,
                    vec![yeban_model::Op::SetKeySignature {
                        old_key_signature,
                        new_key_signature,
                    }],
                    "aether: 调号",
                );
            }
        }
    });

    ui.on_device_param_changed({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |device, param, value| {
            let ui = try_upgrade_ui!(w);
            commit_device_param(&ui, &port, device.as_str(), param.as_str(), value);
        }
    });

    // T-FIX-2020683：旋钮拖动预览只回读显示，不提交（松手才 commit 一次）。
    ui.on_device_param_preview({
        let w = weak.clone();
        move |device, param, value| {
            let ui = try_upgrade_ui!(w);
            super::tracks_mixer::apply_device_param_preview(
                &ui,
                device.as_str(),
                param.as_str(),
                value,
            );
        }
    });

    ui.on_piano_note_delete({
        let w = weak.clone();
        let port = Rc::clone(&port);
        let view = Rc::clone(&view);
        move |id| {
            let ui = try_upgrade_ui!(w);
            let Some(Some((track_id, clip_id, note_id, previous_note))) =
                port.with_project(|project| {
                    let borrowed = view.borrow();
                    aether_note_ref(&ui, &borrowed, project, id)
                })
            else {
                return;
            };
            aether_commit(
                &ui,
                &port,
                vec![yeban_model::Op::DeleteNote {
                    track_id,
                    clip_id,
                    note_id,
                    previous_note,
                }],
                "aether: 删除音符",
            );
        }
    });

    ui.on_piano_note_velocity({
        let w = weak.clone();
        let port = Rc::clone(&port);
        let view = Rc::clone(&view);
        move |id, velocity| {
            let ui = try_upgrade_ui!(w);
            let Some(Some((track_id, clip_id, note_id, note))) = port.with_project(|project| {
                let borrowed = view.borrow();
                aether_note_ref(&ui, &borrowed, project, id)
            }) else {
                return;
            };
            let new_vel = velocity.clamp(0, 127) as u8;
            aether_commit(
                &ui,
                &port,
                vec![yeban_model::Op::ModifyNoteVelocity {
                    track_id,
                    clip_id,
                    note_id,
                    old_vel: note.velocity,
                    new_vel,
                }],
                "aether: 音符力度",
            );
        }
    });

    ui.on_piano_note_split({
        let w = weak.clone();
        let port = Rc::clone(&port);
        let view = Rc::clone(&view);
        move |id| {
            let ui = try_upgrade_ui!(w);
            let Some(Some((track_id, clip_id, _note_id, note))) = port.with_project(|project| {
                let borrowed = view.borrow();
                aether_note_ref(&ui, &borrowed, project, id)
            }) else {
                return;
            };
            let half = (note.duration_ticks / 2).max(1);
            let mut second = note.clone();
            second.id = yeban_model::EntityId::new();
            second.start_tick = note.start_tick.saturating_add(half);
            second.duration_ticks = note.duration_ticks.saturating_sub(half).max(1);
            let ops = vec![
                yeban_model::Op::SetNoteTiming {
                    track_id,
                    clip_id,
                    note_id: note.id,
                    old_start_tick: note.start_tick,
                    old_duration_ticks: note.duration_ticks,
                    new_start_tick: note.start_tick,
                    new_duration_ticks: half,
                },
                yeban_model::Op::AddNote {
                    track_id,
                    clip_id,
                    note: second,
                },
            ];
            aether_commit(&ui, &port, ops, "aether: 拆分音符");
        }
    });

    ui.on_piano_step_toggle({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |row, step| {
            let ui = try_upgrade_ui!(w);
            let start_tick = u64::try_from(step.max(0)).unwrap_or(0) * 240;
            let pitch = some_or_return!(piano_step_pitch(row));
            let selected_track = selected_track_id(&ui);
            let selected_clip = ui.get_selected_clip_ulid().to_string();
            enum StepToggleAction<T> {
                Delete(Vec<yeban_model::Op>),
                Insert(T),
            }
            let Some(action) = port.with_project(|project| {
                let existing = if let Ok((track_id, fallback_clip_id)) =
                    resolve_roll_target(&ui, project)
                {
                    let track = project.tracks.get(&track_id);
                    let preferred = Some(selected_clip.trim())
                        .filter(|s| !s.is_empty())
                        .and_then(|sel| sel.parse::<yeban_model::EntityId>().ok())
                        .and_then(|sel_id| {
                            track.and_then(|t| {
                                t.clips.values().find(|p| {
                                    (p.id == sel_id || p.clip_id == sel_id)
                                        && start_tick >= p.start_tick
                                        && start_tick
                                            < p.start_tick.saturating_add(p.duration_ticks)
                                        && matches!(
                                            project.clip_pool.get(&p.clip_id).map(|e| &e.content),
                                            Some(yeban_model::project::ClipContent::Midi { .. })
                                        )
                                })
                            })
                        });
                    let covering = preferred.or_else(|| {
                        track.and_then(|t| {
                            t.clips.values().find(|p| {
                                start_tick >= p.start_tick
                                    && start_tick < p.start_tick.saturating_add(p.duration_ticks)
                                    && matches!(
                                        project.clip_pool.get(&p.clip_id).map(|e| &e.content),
                                        Some(yeban_model::project::ClipContent::Midi { .. })
                                    )
                            })
                        })
                    });
                    let (target_clip_id, placement_start) = covering
                        .map(|p| (p.clip_id, p.start_tick))
                        .unwrap_or_else(|| {
                            let fallback_start = track
                                .and_then(|t| {
                                    t.clips
                                        .values()
                                        .filter(|p| p.clip_id == fallback_clip_id)
                                        .map(|p| p.start_tick)
                                        .min()
                                })
                                .unwrap_or(0);
                            (fallback_clip_id, fallback_start)
                        });
                    project
                        .clip_pool
                        .get(&target_clip_id)
                        .and_then(|entry| match &entry.content {
                            yeban_model::project::ClipContent::Midi { notes } => notes
                                .values()
                                .find(|n| {
                                    placement_start.saturating_add(n.start_tick) == start_tick
                                        && n.pitch == pitch
                                })
                                .cloned()
                                .map(|note| (track_id, target_clip_id, note)),
                            _ => None,
                        })
                } else {
                    None
                };
                if let Some((track_id, clip_id, note)) = existing {
                    return StepToggleAction::Delete(vec![yeban_model::Op::DeleteNote {
                        track_id,
                        clip_id,
                        note_id: note.id,
                        previous_note: note,
                    }]);
                }
                let note = yeban_model::MidiNote::new(
                    yeban_model::EntityId::new(),
                    start_tick,
                    pitch,
                    240,
                );
                StepToggleAction::Insert(build_roll_note_insert_ops(
                    project,
                    selected_track.as_deref(),
                    Some(selected_clip.as_str()),
                    note,
                ))
            }) else {
                return;
            };
            let inserted = match action {
                StepToggleAction::Delete(ops) => {
                    if aether_commit(&ui, &port, ops, "aether: 步进格") {
                        ui.set_roll_edit_status("".into());
                    }
                    return;
                }
                StepToggleAction::Insert(Ok(inserted)) => inserted,
                StepToggleAction::Insert(Err(reason)) => {
                    ui.set_roll_edit_status(reason.into());
                    update_toast(&ui, reason);
                    return;
                }
            };
            if port
                .commit_ops(now_ms(), "aether: 步进格", inserted.ops.clone())
                .is_ok()
            {
                let _ = port.with_project(|updated_project| {
                    sync_roll_target_selection(&ui, updated_project, &inserted);
                });
                if let Some(notice) = auto_insert_status_message(&inserted) {
                    ui.set_roll_edit_status(notice.into());
                    update_toast(&ui, notice);
                } else {
                    ui.set_roll_edit_status("".into());
                }
                refresh_undo_window(&ui, &port, true);
                ui.invoke_piano_key_audition(midi_pitch_name(pitch).into(), row);
            }
        }
    });

    ui.on_clip_trigger({
        let w = weak.clone();
        let view = Rc::clone(&view);
        let port = Rc::clone(&port);
        move |track_id, clip_idx| {
            let ui = try_upgrade_ui!(w);
            let Some(track_index) = usize::try_from(track_id)
                .ok()
                .and_then(|id| id.checked_sub(1))
            else {
                update_toast(&ui, "未选中：轨道编号非法");
                return;
            };
            let Some(clip_index) = usize::try_from(clip_idx).ok() else {
                update_toast(&ui, "未选中：片段编号非法");
                return;
            };
            let Some((ulid, track_name, clip_name)) = ({
                let view = view.borrow();
                view.clips
                    .iter()
                    .filter(|clip| clip.track_index == track_index)
                    .nth(clip_index)
                    .map(|clip| {
                        (
                            clip.placement_id.clone(),
                            clip.track_name.clone(),
                            clip.clip_name.clone(),
                        )
                    })
            }) else {
                // ISS-MY3DRXED-9861A3: Empty matrix "+" slot advertises creating
                // an empty clip; create a bar-aligned empty MIDI clip on MIDI tracks
                // and disclose frozen / non-MIDI rejections loudly.
                let entity_id = i32::try_from(track_index)
                    .ok()
                    .and_then(|idx| super::tracks_mixer::track_id_at(&ui, idx))
                    .and_then(|raw| raw.parse::<yeban_model::EntityId>().ok());
                let Some(entity_id) = entity_id else {
                    update_toast(
                        &ui,
                        format!("未选中：第 {track_id} 轨第 {} 格没有片段", clip_index + 1),
                    );
                    return;
                };
                let Some(plan) =
                    port.with_project(|project| empty_clip_matrix_slot_ops(project, entity_id))
                else {
                    update_toast(
                        &ui,
                        format!("未选中：第 {track_id} 轨第 {} 格没有片段", clip_index + 1),
                    );
                    return;
                };
                match plan {
                    Ok((ops, placement_id, created_track_name, created_clip_name)) => {
                        if port.commit_ops(now_ms(), "create empty clip", ops).is_ok() {
                            refresh_undo_window(&ui, &port, true);
                            ui.invoke_clip_select(placement_id.to_canonical_string().into());
                            update_toast(
                                &ui,
                                format!(
                                    "已创建空白片段：{created_track_name} · {created_clip_name}"
                                ),
                            );
                        } else {
                            update_toast(
                                &ui,
                                format!("未选中：第 {track_id} 轨第 {} 格没有片段", clip_index + 1),
                            );
                        }
                    }
                    Err(EmptySlotCreateError::FrozenTrack) => {
                        update_toast(&ui, "未创建：目标轨道已冻结，解冻后再创建片段");
                    }
                    Err(EmptySlotCreateError::NonMidiTrack) => {
                        update_toast(&ui, "未创建：仅 MIDI 轨可创建空白片段，音频轨请导入或录音");
                    }
                    Err(_) => {
                        update_toast(
                            &ui,
                            format!("未选中：第 {track_id} 轨第 {} 格没有片段", clip_index + 1),
                        );
                    }
                }
                return;
            };
            let known = ui.get_clip_ulids();
            if !known.iter().any(|id| id.as_str() == ulid) {
                update_toast(&ui, "未选中：目标片段不在当前视图");
                return;
            }
            ui.invoke_clip_select(ulid.into());
            update_toast(&ui, format!("已选中：{track_name} · {clip_name}"));
        }
    });

    ui.on_chord_audition({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        let port = Rc::clone(&port);
        move |chord| {
            let ui = try_upgrade_ui!(w);
            let pitches = match parse_chord_pitches(chord.as_str()) {
                Ok(pitches) => pitches,
                Err(err) => {
                    ui.set_module_status(crate::l9!(current_language(); format!("试听: {err}"); format!("Audition: {err}"); format!("Écoute : {err}"); format!("Escucha: {err}"); format!("Audição: {err}"); format!("試聴: {err}"); format!("미리 듣기: {err}"); format!("Прослушивание: {err}"); format!("Vorhören: {err}")).into());
                    ui.set_module_status_succeeded(false);
                    return;
                }
            };
            let Some((track, warning)) =
                resolve_and_prepare_audition_target(&ui, &port, &engine, &pitches, true)
            else {
                ui.set_module_status("试听: 工程里没有音轨".into());
                ui.set_module_status_succeeded(false);
                return;
            };
            dispatch_aether_audition(&ui, &engine, track, &pitches, 96, "试听和弦", warning);
        }
    });
    ui.on_piano_key_audition({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        let port = Rc::clone(&port);
        move |key, row| {
            let ui = try_upgrade_ui!(w);
            let pitch = parse_pitch_name(key.as_str()).unwrap_or_else(|| {
                crate::bridge::pitch_for_roll_row_with_base(row, roll_base_pitch(&ui)).unwrap_or(0)
            });
            let Some((track, warning)) =
                resolve_and_prepare_audition_target(&ui, &port, &engine, &[pitch], true)
            else {
                ui.set_module_status("试听: 工程里没有音轨".into());
                ui.set_module_status_succeeded(false);
                return;
            };
            dispatch_aether_audition(&ui, &engine, track, &[pitch], 100, "试听琴键", warning);
        }
    });

    // T-FIX-2016008：SFZ 报告行的一键绑定（选文件即提交，复用混音台的
    // `commit_sampler_binding`；取消选择则静默返回）与一键试听（先选中
    // 该轨，再复用琴键试听的解析 + `dispatch_aether_audition`；C4 = 60）。
    ui.on_sfz_report_bind({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        let picker = Rc::clone(&picker);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            let request = crate::file_picker::sfz_open_request();
            let path = some_or_return!(picker.choose_open(&request));
            let text = path.to_string_lossy();
            commit_sampler_binding(&ui, &port, index, Some(&text), "set track sampler");
        }
    });
    ui.on_sfz_report_audition({
        let weak = weak.clone();
        let engine = Rc::clone(&engine);
        let port = Rc::clone(&port);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            let Some(track_id) = track_id_at(&ui, index) else {
                return;
            };
            ui.set_selected_track_id(track_id.into());
            let pitch = 60u8;
            let Some((track, warning)) =
                resolve_and_prepare_audition_target(&ui, &port, &engine, &[pitch], true)
            else {
                ui.set_module_status("试听: 工程里没有音轨".into());
                ui.set_module_status_succeeded(false);
                return;
            };
            dispatch_aether_audition(&ui, &engine, track, &[pitch], 100, "试听本轨", warning);
        }
    });

    // T-FIX-2016790：缺样本修复入口——重新指定样本（选文件复制到期望路径，
    // 失效显示缓存后整窗刷新，面板旧文案不残留）与打开样本所在目录。
    ui.on_sfz_report_repair_sample({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        let picker = Rc::clone(&picker);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            let Some((binding, missing, total)) = first_missing_sample(&ui, &port, index) else {
                report_notice(&ui, &crate::tr!("没有可修复的缺失样本"), true);
                return;
            };
            let request = crate::file_picker::PickerRequest::open(
                crate::file_picker::PickerTitle::Sample.text(),
            )
            .with_extensions(
                crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS
                    .iter()
                    .copied(),
            );
            let picked = some_or_return!(picker.choose_open(&request));
            match crate::sfz_load::copy_replacement_sample(&picked, &missing) {
                Ok(_target) => {
                    crate::bridge::invalidate_sampler_display_for(
                        &binding.path,
                        binding.note_octave_override,
                    );
                    refresh_undo_window(&ui, &port, true);
                    if total > 1 {
                        report_notice(
                            &ui,
                            &crate::trf!(
                                "已修复样本 {}，还缺 {} 件，可继续重新指定",
                                missing.display_name(),
                                total - 1
                            ),
                            false,
                        );
                    } else {
                        report_notice(
                            &ui,
                            &crate::trf!("已修复样本 {}，音源恢复", missing.display_name()),
                            false,
                        );
                    }
                }
                Err(error) => report_notice(&ui, &error, true),
            }
        }
    });
    ui.on_sfz_report_open_sample_folder({
        let weak = weak.clone();
        let port = Rc::clone(&port);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            let Some((_binding, missing, _total)) = first_missing_sample(&ui, &port, index) else {
                report_notice(&ui, &crate::tr!("没有可修复的缺失样本"), true);
                return;
            };
            let expected = std::path::PathBuf::from(&missing.path);
            let dir = expected
                .parent()
                .filter(|parent| parent.is_dir())
                .map(std::path::Path::to_path_buf);
            match dir {
                Some(dir) => {
                    if let Err(error) = open_output_directory(&dir) {
                        report_notice(
                            &ui,
                            &crate::trf!("打开所在目录失败：{}", error.to_string()),
                            true,
                        );
                    }
                }
                None => report_notice(
                    &ui,
                    &crate::trf!(
                        "样本所在目录不存在：{}",
                        expected
                            .parent()
                            .map_or_else(String::new, |parent| parent.display().to_string())
                    ),
                    true,
                ),
            }
        }
    });

    ui.on_piano_key_audition_preview({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        let port = Rc::clone(&port);
        type Revision = (Option<String>, Option<yeban_model::EntityId>, usize, usize);
        type Target = Option<(yeban_model::EntityId, Option<&'static str>)>;
        type TargetCache = Option<(Revision, Target)>;
        let target_cache: Rc<RefCell<TargetCache>> = Rc::new(RefCell::new(None));
        move |key, row| {
            let ui = try_upgrade_ui!(w);
            let pitch = parse_pitch_name(key.as_str()).unwrap_or_else(|| {
                crate::bridge::pitch_for_roll_row_with_base(row, roll_base_pitch(&ui)).unwrap_or(0)
            });
            let display = port.display();
            let revision = (
                selected_track_id(&ui),
                display.head,
                display.commit_count,
                display.undone,
            );
            let cached = target_cache
                .borrow()
                .as_ref()
                .filter(|(cached, _)| cached == &revision)
                .map(|(_, target)| *target);
            let target = cached.unwrap_or_else(|| {
                let target =
                    resolve_and_prepare_audition_target(&ui, &port, &engine, &[pitch], false);
                *target_cache.borrow_mut() = Some((revision, target));
                target
            });
            let Some((track, warning)) = target else {
                return;
            };
            dispatch_aether_audition(&ui, &engine, track, &[pitch], 100, "拖动试听", warning);
        }
    });

    let active_pressed_keys: Rc<
        RefCell<std::collections::BTreeMap<i32, (yeban_model::EntityId, u8)>>,
    > = Rc::new(RefCell::new(std::collections::BTreeMap::new()));
    ui.on_piano_key_pressed({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        let port = Rc::clone(&port);
        let active_keys = Rc::clone(&active_pressed_keys);
        move |lane| {
            let ui = try_upgrade_ui!(w);
            let Some(pitch) = crate::bridge::pitch_for_roll_row_with_base(lane, roll_base_pitch(&ui))
            else {
                ui.set_module_status("试听: 行号超出可发声范围".into());
                ui.set_module_status_succeeded(false);
                return;
            };
            let Some((track, warning)) =
                resolve_and_prepare_audition_target(&ui, &port, &engine, &[pitch], true)
            else {
                ui.set_module_status("试听: 工程里没有音轨".into());
                ui.set_module_status_succeeded(false);
                return;
            };
            if !engine.borrow().has_engine() {
                ui.set_module_status("试听: 引擎未接线（工程可继续编辑）".into());
                ui.set_module_status_succeeded(false);
                return;
            }
            let stale = active_keys.borrow_mut().remove(&lane);
            let written = {
                let mut host = engine.borrow_mut();
                if let Some((old_track, old_pitch)) = stale {
                    let _ = host.send_engine_events(&[yeban_engine::ring::EngineEvent::NoteOff {
                        track: old_track,
                        pitch: old_pitch,
                    }]);
                }
                host.send_engine_events(&[yeban_engine::ring::EngineEvent::NoteOn {
                    track,
                    pitch,
                    velocity: 100,
                }])
            };
            active_keys.borrow_mut().insert(lane, (track, pitch));
            let pitch_label = midi_pitch_name(pitch);
            let msg = match warning {
                Some(warn) => {
                    ui.set_roll_edit_status(format!("试听提示: {warn}").into());
                    format!("试听琴键({pitch_label}): 引擎事件通道已调用, 写入 {written} 条（提示: {warn}）")
                }
                None => {
                    if ui.get_roll_edit_status().as_str().starts_with("试听提示:") {
                        ui.set_roll_edit_status("".into());
                    }
                    format!("试听琴键({pitch_label}): 引擎事件通道已调用, 写入 {written} 条")
                }
            };
            ui.set_module_status(msg.into());
            ui.set_module_status_succeeded(true);
        }
    });
    ui.on_piano_key_released({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        let port = Rc::clone(&port);
        let active_keys = Rc::clone(&active_pressed_keys);
        move |lane| {
            let ui = try_upgrade_ui!(w);
            let target = active_keys.borrow_mut().remove(&lane).or_else(|| {
                let pitch =
                    crate::bridge::pitch_for_roll_row_with_base(lane, roll_base_pitch(&ui))?;
                let track = port
                    .with_project(|project| {
                        display_track(&ui, project)
                            .map(|t| t.id)
                            .or_else(|| project.tracks.keys().next().copied())
                    })
                    .flatten()?;
                Some((track, pitch))
            });
            if let Some((track, pitch)) = target {
                let mut host = engine.borrow_mut();
                if host.has_engine() {
                    let _ = host.send_engine_events(&[yeban_engine::ring::EngineEvent::NoteOff {
                        track,
                        pitch,
                    }]);
                }
            }
        }
    });
    ui.on_piano_roll_octave_shift({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move |delta| {
            let ui = try_upgrade_ui!(w);
            let current = i32::from(roll_base_pitch(&ui));
            if (delta < 0 && current <= 24) || (delta > 0 && current >= 96) {
                return;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let next = if delta < 0 {
                (current + delta).max(24) as u8
            } else {
                (current + delta).min(96) as u8
            };
            if next == current as u8 {
                return;
            }
            let range_label = apply_roll_pitch_range(&ui, next);
            let width = slint::ComponentHandle::window(&ui).size().width as f32;
            let scroll = ui.get_roll_scroll_x();
            reproject_roll(&ui, &port, width, scroll);
            ui.set_module_status(format!("钢琴卷帘音域已切换至 {range_label}").into());
            ui.set_module_status_succeeded(true);
        }
    });

    ui.on_dock_tab_selected({
        let w = weak.clone();
        move |tab| {
            if let Some(ui) = w.upgrade() {
                let index = match tab.as_str() {
                    "pianoroll" | "piano" | "waveform" => 0,
                    "mixer" => 1,
                    "devices" => 2,
                    "stacked" => 3,
                    "routing" => 4,
                    _ => return,
                };
                ui.set_console_tab(index);
            }
        }
    });

    ui.on_monitor_switch({
        let w = weak.clone();
        let engine = Rc::clone(&engine);
        move |mon| {
            if let Some(ui) = w.upgrade() {
                let Some(bus) = MonitorBus::from_name(mon.as_str()) else {
                    let current = engine.borrow().monitor_bus().as_name().to_owned();
                    let text = format!(
                        "未知监听名 `{mon}`，未切换（当前仍是 {current}；可用 main / alt）"
                    );
                    ui.set_status_selection(text.clone().into());
                    crate::toast::notify(&ui, text, true);
                    ui.set_show_floating_toast(true);
                    return;
                };
                engine.borrow().set_monitor_bus(bus);
                let actual = engine.borrow().monitor_bus().as_name().to_owned();
                let device = engine
                    .borrow()
                    .device_name()
                    .unwrap_or("(无设备 / 离线)")
                    .to_owned();
                ui.set_status_selection(format!("监听 {} · 引擎输出 {}", actual, device).into());
            }
        }
    });

    ui.on_normalize_track_heights({
        let w = weak.clone();
        let port = Rc::clone(&port);
        move || {
            let ui = try_upgrade_ui!(w);
            let _ = set_track_height_percent(&ui, 100);
            ui.set_track_height_override_ids(ModelRc::new(VecModel::from(
                Vec::<SharedString>::new(),
            )));
            ui.set_track_height_override_pxs(ModelRc::new(VecModel::from(Vec::<f32>::new())));
            if let Some(Ok(view_state)) =
                port.with_project(|project| project_with_view_state(project, &ui))
            {
                apply_view_domains(
                    &ui,
                    &view_state,
                    viewport_width_or_fallback(&ui, crate::scene::DEMO_VIEWPORT_WIDTH as f32),
                    ui.get_roll_scroll_x(),
                    ProjectionDirtyDomains::TRACKS_MIXER
                        .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
            }
        }
    });

    ui.on_open_cmd_palette({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                ui.set_show_cmd_palette(true);
            }
        }
    });

    wire_help_system(ui, &port, Rc::clone(&engine));
}

/// 帮助系统的回调注册（line/onboarding-help）。落点全在 `crate::help`；
pub fn wire_help_system(ui: &MainWindow, port: &Rc<UndoPort>, engine: Rc<RefCell<EngineHost>>) {
    let weak = ui.as_weak();

    ui.on_help_manual_select({
        let w = weak.clone();
        move |index| {
            if let Some(ui) = w.upgrade() {
                crate::help::apply_manual_chapter(&ui, index);
            }
        }
    });
    ui.on_help_manual_close({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::close_manual(&ui);
            }
        }
    });
    ui.on_help_shortcuts_close({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::close_shortcuts(&ui);
            }
        }
    });
    ui.on_silence_checklist_refresh({
        let w = weak.clone();
        let port = Rc::clone(port);
        let engine = Rc::clone(&engine);
        move || {
            if let Some(ui) = w.upgrade() {
                let line = live_audio_device_status_line(&engine);
                crate::help::refresh_silence_checklist(&ui, &port, Some(line.as_str()));
            }
        }
    });
    ui.on_silence_checklist_close({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::close_silence_checklist(&ui);
            }
        }
    });
    ui.on_onboarding_next({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::onboarding_next(&ui);
            }
        }
    });
    ui.on_onboarding_back({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::onboarding_back(&ui);
            }
        }
    });
    ui.on_onboarding_skip({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::onboarding_skip(&ui);
            }
        }
    });
    ui.on_onboarding_dismiss_forever({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::onboarding_dismiss_forever(&ui);
            }
        }
    });
    ui.on_lessons_start({
        let w = weak.clone();
        let port = Rc::clone(port);
        move |lesson_id| {
            if let Some(ui) = w.upgrade() {
                crate::help::start_lesson(&ui, &port, lesson_id.as_str());
            }
        }
    });
    ui.on_lesson_check_step({
        let w = weak.clone();
        let port = Rc::clone(port);
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::check_current_step(&ui, &port);
            }
        }
    });
    ui.on_lesson_exit({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::exit_lesson(&ui);
            }
        }
    });
    ui.on_lessons_close({
        let w = weak.clone();
        move || {
            if let Some(ui) = w.upgrade() {
                crate::help::close_lessons(&ui);
            }
        }
    });
}

/// T-FIX-1018：调式的**稳定身份** token（与显示语言无关）：
pub(super) fn scale_key_token(key: Option<yeban_model::KeySignature>) -> String {
    match key {
        None => "key:none".to_owned(),
        Some(key) => format!("key:{}:{}", key.sharps_flats, u8::from(key.is_minor)),
    }
}

/// [`scale_key_token`] 的逆。外层 `None` = 认不出的 token（⛔ 不猜、不静默降级）。
pub(super) fn parse_scale_key_token(token: &str) -> Option<Option<yeban_model::KeySignature>> {
    let body = token.strip_prefix("key:")?;
    if body == "none" {
        return Some(None);
    }
    let (signed, minor) = body.rsplit_once(':')?;
    let sharps_flats: i8 = signed.parse().ok()?;
    if !(-7..=7).contains(&sharps_flats) {
        return None;
    }
    let is_minor = match minor {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    Some(Some(yeban_model::KeySignature {
        sharps_flats,
        is_minor,
    }))
}

/// 走带栏调式写入的唯一入口解析：只认 [`scale_key_token`] 的 `key:` 身份
/// token。UI 只发这类 token（`scale-next-key` 由宿主以 token 形式下发）；
/// 教会调式等自由文本没有 UI 入口，一律响亮拒绝（外层 `None`），
/// ⛔ 不折叠、不静默落 C 大调（T-FIX-2017402 删除死分支）。
pub(super) fn resolve_transport_key_signature(
    text: &str,
) -> Option<Option<yeban_model::KeySignature>> {
    parse_scale_key_token(text)
}

/// T-FIX-2005121：把 `ViewState` 的通道 EQ 投影打包成下坞的聚合数组。
/// 通道条非 EQ 参数的行投影（压缩 / 动态 EQ / 滤波 / 宽度 + M-S），逐轨一份。
pub(super) fn view_to_strip_params(view: &ViewState) -> Vec<StripParamsData> {
    view.tracks
        .iter()
        .map(|trk| {
            let rows = &trk.channel_strip_params;
            StripParamsData {
                names: ModelRc::new(VecModel::from(
                    rows.iter()
                        .map(|row| SharedString::from(row.name.as_str()))
                        .collect::<Vec<_>>(),
                )),
                values: ModelRc::new(VecModel::from(
                    rows.iter()
                        .map(|row| SharedString::from(row.value.as_str()))
                        .collect::<Vec<_>>(),
                )),
                ranges: ModelRc::new(VecModel::from(
                    rows.iter()
                        .map(|row| SharedString::from(row.range.as_str()))
                        .collect::<Vec<_>>(),
                )),
            }
        })
        .collect()
}

pub(super) fn view_to_eq_rows(view: &ViewState) -> Vec<EqTrackData> {
    view.tracks
        .iter()
        .map(|trk| {
            let some_eq = trk.channel_eq.as_ref();
            let (device_id, enabled, connected, gains, freqs, qs) = some_eq.map_or_else(
                || {
                    (
                        String::new(),
                        false,
                        vec![false; crate::bridge::CHANNEL_EQ_BAND_COUNT],
                        vec![String::new(); crate::bridge::CHANNEL_EQ_BAND_COUNT],
                        vec![String::new(); crate::bridge::CHANNEL_EQ_BAND_COUNT],
                        vec![String::new(); crate::bridge::CHANNEL_EQ_BAND_COUNT],
                    )
                },
                |eq| {
                    (
                        eq.device_id.clone(),
                        eq.enabled,
                        eq.bands.iter().map(|band| band.connected).collect(),
                        eq.bands
                            .iter()
                            .map(|band| {
                                if band.connected {
                                    format!("{:.1}", band.gain)
                                } else {
                                    String::new()
                                }
                            })
                            .collect(),
                        eq.bands
                            .iter()
                            .map(|band| {
                                if band.connected {
                                    format!("{:.0}", band.freq)
                                } else {
                                    String::new()
                                }
                            })
                            .collect(),
                        eq.bands
                            .iter()
                            .map(|band| {
                                if band.connected {
                                    band.q.map_or_else(String::new, |q| format!("{q:.2}"))
                                } else {
                                    String::new()
                                }
                            })
                            .collect(),
                    )
                },
            );
            EqTrackData {
                present: some_eq.is_some(),
                device_id: device_id.into(),
                enabled,
                connected: ModelRc::new(VecModel::from(connected)),
                gains: ModelRc::new(VecModel::from(
                    gains
                        .iter()
                        .map(|text| SharedString::from(text.as_str()))
                        .collect::<Vec<_>>(),
                )),
                freqs: ModelRc::new(VecModel::from(
                    freqs
                        .iter()
                        .map(|text| SharedString::from(text.as_str()))
                        .collect::<Vec<_>>(),
                )),
                qs: ModelRc::new(VecModel::from(
                    qs.iter()
                        .map(|text| SharedString::from(text.as_str()))
                        .collect::<Vec<_>>(),
                )),
            }
        })
        .collect()
}

pub(super) fn view_to_tracks(view: &ViewState) -> Vec<TrackData> {
    let track_count = view.tracks.len();
    let mut track_clips: Vec<([&str; 4], usize)> = vec![([""; 4], 0); track_count];
    let mut remaining = track_count;
    for c in &view.clips {
        if remaining == 0 {
            break;
        }
        if let Some((names, count)) = track_clips.get_mut(c.track_index)
            && *count < 4
        {
            names[*count] = c.clip_name.as_str();
            *count += 1;
            if *count == 4 {
                remaining -= 1;
            }
        }
    }
    view.tracks
        .iter()
        .map(|trk| {
            let next_id = (trk.index + 1) as i32;
            let [clip1, clip2, clip3, clip4] = track_clips
                .get(trk.index)
                .map_or([""; 4], |(names, _)| *names);
            let kind = match trk.kind {
                "midi" => SharedString::from("MIDI"),
                "audio" => SharedString::from("AUDIO"),
                "bus" => SharedString::from("BUS"),
                "master" => SharedString::from("MASTER"),
                "folder" => SharedString::from("FOLDER"),
                other => other.to_uppercase().into(),
            };

            TrackData {
                id: next_id,
                name: SharedString::from(trk.name.as_str()),
                kind,
                color: to_color(trk.color_rgb),
                bus: SharedString::from(trk.bus_name.as_str()),
                volume_db: trk.volume_db,
                pan: SharedString::from(trk.pan_display.as_str()),
                muted: trk.mute,
                soloed: trk.solo,
                solo_safe: trk.solo_safe,
                polarity_inverted: trk.invert_polarity,
                folder_depth: i32::try_from(trk.folder_depth).unwrap_or(i32::MAX),
                has_children: trk.has_children,
                folder_collapsed: trk.folder_collapsed,
                visible: trk.visible,
                armed: trk.armed,
                frozen: trk.frozen,
                input_routing: SharedString::from(trk.input_routing_label.as_str()),
                insert1: trk
                    .devices
                    .first()
                    .map(String::as_str)
                    .or(trk.sampler_path.as_deref())
                    .unwrap_or("")
                    .into(),
                insert2: trk.devices.get(1).map_or("", String::as_str).into(),
                insert3: trk.devices.get(2).map_or("", String::as_str).into(),
                clip1: clip1.into(),
                clip2: clip2.into(),
                clip3: clip3.into(),
                clip4: clip4.into(),
            }
        })
        .collect()
}

/// 音频片段的波形峰值柱数：按**像素宽度**取，约每 3 px 一根，夹在 8..=200。
pub(super) fn waveform_bins_for_width(width_px: f32) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let bins = (width_px / 3.0).round() as usize;
    bins.clamp(8, 200)
}

/// 一个片段的峰值数组（非音频 / 无哈希 / 未分析 ⇒ 空）。
#[allow(dead_code)]
pub(super) fn waveform_peaks_for(clip: &crate::bridge::ClipView) -> Vec<f32> {
    if clip.content != "audio" {
        return Vec::new();
    }
    let hash = some_or_return!(clip.asset_hash.as_deref(), Vec::new());
    crate::waveform_cache::peaks_for_clip(
        hash,
        waveform_bins_for_width(clip.width),
        clip.source_start_samples,
        clip.source_frames,
        clip.audio_stretch_ratio,
        clip.audio_pitch_shift_cents,
        clip.audio_reverse,
    )
}

type WaveformModelKey = (u64, String, usize, u64, u64, u32, u32, bool);

thread_local! {
    static WAVEFORM_MODEL_CACHE: std::cell::RefCell<std::collections::HashMap<WaveformModelKey, ModelRc<f32>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(test)]
std::thread_local! {
    static WAVEFORM_MODEL_PROJECTIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn waveform_peak_model_for(clip: &crate::bridge::ClipView) -> ModelRc<f32> {
    if clip.content != "audio" {
        return ModelRc::default();
    }
    let hash = some_or_return!(clip.asset_hash.as_deref(), ModelRc::default());
    let bins = waveform_bins_for_width(clip.width);
    let key = (
        crate::waveform_cache::revision(),
        hash.to_owned(),
        bins,
        clip.source_start_samples,
        clip.source_frames,
        clip.audio_stretch_ratio.to_bits(),
        clip.audio_pitch_shift_cents.to_bits(),
        clip.audio_reverse,
    );
    if let Some(hit) = WAVEFORM_MODEL_CACHE.with(|cache| cache.borrow().get(&key).cloned()) {
        return hit;
    }
    let peaks = crate::waveform_cache::peaks_for_clip(
        hash,
        bins,
        clip.source_start_samples,
        clip.source_frames,
        clip.audio_stretch_ratio,
        clip.audio_pitch_shift_cents,
        clip.audio_reverse,
    );
    if peaks.is_empty() {
        // 分析未完成/失败时绝不缓存空模型：后台批次完成后重投影必须重新取峰值，
        // 否则「波形待分析」占位会永久卡住（ISS-MY85BFEL-A0684B 等）。
        return ModelRc::default();
    }
    #[cfg(test)]
    WAVEFORM_MODEL_PROJECTIONS.with(|count| count.set(count.get().saturating_add(1)));
    let model = ModelRc::new(VecModel::from(peaks));
    WAVEFORM_MODEL_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= 256 {
            map.clear();
        }
        map.insert(key, model.clone());
    });
    model
}

pub(super) fn timeline_block_data(
    view: &ViewState,
    clip: &crate::bridge::ClipView,
    index: usize,
) -> TimelineBlockData {
    let track_id = (clip.track_index + 1) as i32;
    let track_rgb = view
        .tracks
        .get(clip.track_index)
        .map(|t| t.color_rgb)
        .unwrap_or(crate::bridge::DEFAULT_TRACK_COLOR);
    let col = to_color(track_rgb);
    let base_rgb = crate::bridge::clip_base_color(track_rgb);
    let marker_rgb = crate::bridge::clip_marker_color(track_rgb);
    let fade_rgb = crate::bridge::clip_fade_color(track_rgb);
    let is_audio = clip.content == "audio";
    let note_count = if is_audio {
        0
    } else {
        i32::try_from(clip.note_count).unwrap_or(i32::MAX)
    };
    let waveform_peaks = waveform_peak_model_for(clip);
    TimelineBlockData {
        index: i32::try_from(index).unwrap_or(i32::MAX),
        track_id,
        clip_ulid: SharedString::from(clip.placement_id.as_str()),
        label: SharedString::from(clip.label.as_str()),
        start_px: clip.x.max(0.0),
        width_px: clip.width.max(12.0),
        is_audio,
        gain_label: crate::bridge::clip_gain_label_text(clip.muted, clip.gain_db).into(),
        gain_db: clip.gain_db.filter(|db| db.is_finite()).unwrap_or(0.0),
        color: col,
        base_color: to_color(base_rgb),
        text_color: to_color(crate::bridge::clip_text_color(base_rgb)),
        guide_color: to_color(marker_rgb),
        marker_color: to_color(marker_rgb),
        fade_color: to_color(fade_rgb),
        note_count,
        waveform_peaks,
        fade_in_ticks: i32::try_from(clip.fade_in_ticks).unwrap_or(i32::MAX),
        fade_out_ticks: i32::try_from(clip.fade_out_ticks).unwrap_or(i32::MAX),
    }
}

pub(super) fn view_to_timeline_blocks(view: &ViewState) -> Vec<TimelineBlockData> {
    view.clips
        .iter()
        .enumerate()
        .map(|(index, clip)| timeline_block_data(view, clip, index))
        .collect()
}

/// 扁平块模型只服务全量长度与选中下标；片段 id 顺序不变时可跳过整份重建。
pub(super) fn timeline_block_ids_match(ui: &MainWindow, view: &ViewState) -> bool {
    use slint::Model as _;
    let ids = ui.get_clip_ulids();
    ids.row_count() == view.clips.len()
        && view.clips.iter().enumerate().all(|(index, clip)| {
            ids.row_data(index)
                .is_some_and(|id| id.as_str() == clip.placement_id.as_str())
        })
}

/// 窗口相交判据的唯一定义在 bridge（索引查询与判据共用）；此处仅转出给 host 判据。
#[cfg(test)]
pub(super) use crate::bridge::clip_in_horizontal_window;

/// 按轨道下标分组同一批片段块：UI 每条轨只遍历自己的片段，避免 42×4802 的空判。
#[cfg(test)]
pub(super) fn timeline_blocks_by_track(
    track_count: usize,
    blocks: &[TimelineBlockData],
) -> Vec<Vec<TimelineBlockData>> {
    let mut rows: Vec<Vec<TimelineBlockData>> = (0..track_count).map(|_| Vec::new()).collect();
    for block in blocks {
        let Some(row) = usize::try_from(block.track_id - 1)
            .ok()
            .and_then(|index| rows.get_mut(index))
        else {
            eprintln!(
                "[yeban-app] 时间轴片段 {} 的轨道下标 {} 不在 {} 条轨道内，已跳过该片段",
                block.index, block.track_id, track_count
            );
            continue;
        };
        row.push(block.clone());
    }
    rows
}

/// 直接按轨道分桶构造视口（含余量）内的片段块，省去扁平中间数组与逐块克隆。
///
/// T-FIX-2017683：余量收紧 + 纵向裁剪。旧口径横向余量 = 整幅视口宽
/// （发布 3 幅宽的块）、纵向不裁剪（全部轨道行都发布）：48 轨 × 100
/// 片段工程跟随播放每跳发布约 1584 个块，Slint 为每个块实例化元素树
/// 并在 `scroll-x` 变化时逐个重估绑定，真机帧间隔 p95 达 1.4s 量级。
/// 新口径：横向余量为视口宽的 1/4（96–320px 夹紧，覆盖 16ms 延迟
/// 提交与跟随推进）；纵向只发布与 `[scroll_y − vh/2, scroll_y + 3vh/2]`
/// 相交的行（纵向滚动经 `arrangement-scroll-y-changed` 重发布补行）。
/// 视口高未知（≤0/非有限）或纵向窗口与任何行都不相交（陈旧偏移）时
/// 不裁剪，避免整表空白。
pub(super) fn timeline_blocks_by_track_window(
    view: &ViewState,
    viewport_width: f32,
    scroll_x: f32,
    scroll_y: f32,
    viewport_height: f32,
) -> Vec<Vec<TimelineBlockData>> {
    let overscan = (viewport_width.max(0.0) * 0.25).clamp(96.0, 320.0);
    let left = scroll_x.max(0.0) - overscan;
    let right = scroll_x.max(0.0) + viewport_width.max(0.0) + overscan;
    let track_count = view.tracks.len();
    let row_visible: Vec<bool> = if viewport_height.is_finite() && viewport_height > 0.0 {
        let top = scroll_y.max(0.0) - viewport_height * 0.5;
        let bottom = scroll_y.max(0.0) + viewport_height * 1.5;
        let visible: Vec<bool> = view
            .tracks
            .iter()
            .map(|track| track.y + track.height >= top && track.y <= bottom)
            .collect();
        if visible.iter().any(|&v| v) {
            visible
        } else {
            vec![true; track_count]
        }
    } else {
        vec![true; track_count]
    };
    let mut rows: Vec<Vec<TimelineBlockData>> = (0..track_count).map(|_| Vec::new()).collect();
    // T-FIX-2019718：横向候选走片段 x 序块索引（O(log N + K)），不再每跳
    // 全表扫描全部片段；下标升序与旧扫描发布序逐字一致。
    for index in view.clips_visible_in(left, right) {
        let clip = &view.clips[index];
        if !row_visible.get(clip.track_index).copied().unwrap_or(false) {
            continue;
        }
        let block = timeline_block_data(view, clip, index);
        let Some(row) = usize::try_from(block.track_id - 1)
            .ok()
            .and_then(|track_index| rows.get_mut(track_index))
        else {
            eprintln!(
                "[yeban-app] 时间轴片段 {} 的轨道下标 {} 不在 {} 条轨道内，已跳过该片段",
                block.index, block.track_id, track_count
            );
            continue;
        };
        row.push(block);
    }
    rows
}

/// 把横向视口内的片段按轨发布给 UI；滚动与整份重投影共用这一条写入口。
///
/// 轨道数未变时按轨就地 diff：未变轨道零通知，长度一致轨道仅替换变更行，
/// 仅对可见片段数发生增减的单个轨道替换内层 `VecModel`，避免整棵轨道树重建。
pub(super) fn publish_timeline_blocks_window(
    ui: &MainWindow,
    view: &ViewState,
    viewport_width: f32,
    scroll_x: f32,
) {
    use slint::Model as _;
    let by_track = timeline_blocks_by_track_window(
        view,
        viewport_width,
        scroll_x,
        ui.get_arrangement_scroll_y(),
        ui.get_arrangement_lanes_viewport_height(),
    );
    let current = ui.get_timeline_blocks_by_track();
    if let Some(outer) =
        slint::Model::as_any(&current).downcast_ref::<VecModel<ModelRc<TimelineBlockData>>>()
        && outer.row_count() == by_track.len()
    {
        for (track_index, next_row) in by_track.into_iter().enumerate() {
            let existing = outer.row_data(track_index);
            if let Some(ref existing_row) = existing
                && existing_row.row_count() == 0
                && next_row.is_empty()
            {
                continue;
            }
            let updated_in_place = existing.is_some_and(|existing_row| {
                update_model_in_place(&existing_row, &next_row, timeline_block_equal, Clone::clone)
            });
            if !updated_in_place {
                outer.set_row_data(track_index, ModelRc::new(VecModel::from(next_row)));
            }
        }
        return;
    }
    let rows: Vec<ModelRc<TimelineBlockData>> = by_track
        .into_iter()
        .map(|row| ModelRc::new(VecModel::from(row)))
        .collect();
    ui.set_timeline_blocks_by_track(ModelRc::new(VecModel::from(rows)));
}

/// 面板里的行（宿主持有：换掉一件就把那一行摘掉，列表越点越短）。
pub(super) type MissingRows =
    std::rc::Rc<std::cell::RefCell<Vec<crate::missing_sounds::MissingSound>>>;

/// 把当前行状态重播进界面（平行数组；三项候选各自 name / path / installed）。
pub(super) fn publish_missing_rows(ui: &MainWindow, rows: &MissingRows) {
    let items = rows.borrow();
    let mut track_names = Vec::with_capacity(items.len());
    let mut details = Vec::with_capacity(items.len());
    // T-FIX-2016042：弹窗必须显示**实际缺失路径**（之前只给 SFZ 名主干）。
    let mut paths = Vec::with_capacity(items.len());
    let mut reason_details = Vec::with_capacity(items.len());
    let mut hints = Vec::with_capacity(items.len());
    let mut can_download = Vec::with_capacity(items.len());
    // T-FIX-2016042：原包的下载大小（空串 = 对不上清单或清单没登记大小）。
    let mut download_sizes = Vec::with_capacity(items.len());
    let (mut s1_name, mut s1_path, mut s1_on, mut s1_id, mut s1_size) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut s2_name, mut s2_path, mut s2_on, mut s2_id, mut s2_size) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut s3_name, mut s3_path, mut s3_on, mut s3_id, mut s3_size) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut ready = 0usize;
    let mut browse_only = 0usize;
    for item in items.iter() {
        track_names.push(SharedString::from(item.track_name.as_str()));
        details.push(SharedString::from(missing_detail(item)));
        paths.push(SharedString::from(item.path.as_str()));
        reason_details.push(SharedString::from(missing_reason_detail(item)));
        download_sizes.push(SharedString::from(
            item.pack_total_bytes
                .filter(|bytes| *bytes > 0)
                .map(crate::sound_library::format_size)
                .unwrap_or_default(),
        ));
        let installed = item
            .suggestions
            .iter()
            .filter(|suggestion| suggestion.installed)
            .count();
        if installed > 0 {
            ready += 1;
        }
        if item.suggestions.is_empty() && item.pack_id.is_none() {
            browse_only += 1;
        }
        hints.push(SharedString::from(missing_row_hint(item, installed)));
        can_download.push(item.pack_id.is_some());
        let mut slots = [
            (
                &mut s1_name,
                &mut s1_path,
                &mut s1_on,
                &mut s1_id,
                &mut s1_size,
            ),
            (
                &mut s2_name,
                &mut s2_path,
                &mut s2_on,
                &mut s2_id,
                &mut s2_size,
            ),
            (
                &mut s3_name,
                &mut s3_path,
                &mut s3_on,
                &mut s3_id,
                &mut s3_size,
            ),
        ];
        for (index, slot) in slots.iter_mut().enumerate() {
            let (name, path, on, id, size) = slot;
            match item.suggestions.get(index) {
                Some(suggestion) => {
                    name.push(SharedString::from(suggestion.name.as_str()));
                    path.push(SharedString::from(suggestion.path.as_str()));
                    on.push(suggestion.installed);
                    id.push(SharedString::from(suggestion.id.as_str()));
                    // 已装好的候选不用下载，不标大小；未登记大小（0）时也不硬编。
                    size.push(SharedString::from(
                        if suggestion.installed || suggestion.total_bytes == 0 {
                            String::new()
                        } else {
                            crate::sound_library::format_size(suggestion.total_bytes)
                        },
                    ));
                }
                None => {
                    name.push(SharedString::from(""));
                    path.push(SharedString::from(""));
                    on.push(false);
                    id.push(SharedString::from(""));
                    size.push(SharedString::from(""));
                }
            }
        }
    }
    let summary = missing_sounds_summary_in(items.len(), ready, browse_only, current_language());
    ui.set_missing_sounds_summary(SharedString::from(summary.as_str()));
    ui.set_missing_row_count(i32::try_from(items.len()).unwrap_or(0));
    ui.set_missing_track_names(ModelRc::new(VecModel::from(track_names)));
    ui.set_missing_details(ModelRc::new(VecModel::from(details)));
    ui.set_missing_paths(ModelRc::new(VecModel::from(paths)));
    ui.set_missing_reason_details(ModelRc::new(VecModel::from(reason_details)));
    ui.set_missing_hints(ModelRc::new(VecModel::from(hints)));
    ui.set_missing_can_download(ModelRc::new(VecModel::from(can_download)));
    ui.set_missing_download_sizes(ModelRc::new(VecModel::from(download_sizes)));
    ui.set_missing_s1_name(ModelRc::new(VecModel::from(s1_name)));
    ui.set_missing_s1_path(ModelRc::new(VecModel::from(s1_path)));
    ui.set_missing_s1_installed(ModelRc::new(VecModel::from(s1_on)));
    ui.set_missing_s2_name(ModelRc::new(VecModel::from(s2_name)));
    ui.set_missing_s2_path(ModelRc::new(VecModel::from(s2_path)));
    ui.set_missing_s2_installed(ModelRc::new(VecModel::from(s2_on)));
    ui.set_missing_s3_name(ModelRc::new(VecModel::from(s3_name)));
    ui.set_missing_s3_path(ModelRc::new(VecModel::from(s3_path)));
    ui.set_missing_s3_installed(ModelRc::new(VecModel::from(s3_on)));
    ui.set_missing_s1_id(ModelRc::new(VecModel::from(s1_id)));
    ui.set_missing_s2_id(ModelRc::new(VecModel::from(s2_id)));
    ui.set_missing_s3_id(ModelRc::new(VecModel::from(s3_id)));
    ui.set_missing_s1_size(ModelRc::new(VecModel::from(s1_size)));
    ui.set_missing_s2_size(ModelRc::new(VecModel::from(s2_size)));
    ui.set_missing_s3_size(ModelRc::new(VecModel::from(s3_size)));
}

/// 路径 ⇒ 只留文件名主干（`samples/bass/ebass_rel.sfz` ⇒ `ebass_rel`）。
pub(super) fn missing_file_label(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let name = normalized.rsplit('/').next().unwrap_or_default();
    let stem = name.strip_suffix(".sfz").unwrap_or(name);
    if stem.is_empty() {
        name.to_owned()
    } else {
        stem.to_owned()
    }
}

/// 救援行标题里的"缺的那件"：只留 SFZ 名主干。
pub(super) fn missing_detail(item: &crate::missing_sounds::MissingSound) -> String {
    missing_file_label(&item.path)
}

/// 救援行第二条：每条缺失样本的**具体理由**（逐条，⛔ 不用"缺 N 件"替代）。
pub(super) fn missing_reason_detail(item: &crate::missing_sounds::MissingSound) -> String {
    if item.missing_samples.is_empty() {
        return String::new();
    }
    let entries: Vec<String> = item
        .missing_samples
        .iter()
        .map(|sample| sample.short_label())
        .collect();
    format!(
        "缺 {} 件样本：{}",
        item.missing_samples.len(),
        entries.join("、")
    )
}

/// 救援行「复制原因」的完整原文：轨道、音源路径、每条缺样本的 `path + reason + detail`。
pub(super) fn missing_reasons_text(item: &crate::missing_sounds::MissingSound) -> String {
    let mut text = format!("轨道：{}\n音源：{}\n", item.track_name, item.path);
    if item.missing_samples.is_empty() {
        text.push_str("缺样本：无（SFZ 本身缺失或未能解析，原因见上行音源路径）\n");
        return text;
    }
    text.push_str(&format!("缺样本：{} 件\n", item.missing_samples.len()));
    for sample in &item.missing_samples {
        text.push_str(&sample.diagnostic_line());
        text.push('\n');
    }
    text
}

/// 写系统剪贴板。失败**返回错误文本**，由调用方显示（⛔ 不静默）。
///
/// Windows 上写出的文本**不进剪贴板历史（Win+V）、不上云同步、不被监控处理**
/// （审计 181 D1 / T-FIX-2019428）：缺音源原因与 toast 详情里有工程内路径与文件名，
/// 默认落进历史等于把工作目录留在公共剪贴板里。三项排除都置位，单个 helper 一处
/// 改动，两个调用点自动受益。
///
/// 三项是三个独立的剪贴板格式：监控排除（\texttt{ExcludeClipboardContentFromMonitorProcessing}）
/// 本身即「历史与云端一并排除」的总开关，arboard 因此不建议再调另两项；这里仍按
/// 审计 181 D1 三项齐置——多写的两个格式幂等、不改变结果，也免除对 umbrella 语义
/// 变化的依赖。
/// Windows 剪贴板文本的换行归一（审计 238 O2）：先把既有 CRLF 收回 LF，
/// 再统一展开为 CRLF，避免双 CR；无换行文本原样。纯函数，判据在非
/// Windows 上也跑（`cfg(test)`），生产路径只有 Windows 拷贝入口使用。
#[cfg(any(windows, test))]
fn clipboard_text_for_windows(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(windows)]
pub(super) fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    use arboard::SetExtWindows;
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set()
        .exclude_from_history()
        .exclude_from_cloud()
        .exclude_from_monitoring()
        .text(clipboard_text_for_windows(text))
        .map_err(|error| error.to_string())
}

/// 写系统剪贴板（非 Windows 平台没有剪贴板历史/云同步的概念，行为与既有实现一致）。
#[cfg(not(windows))]
pub(super) fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard
        .set_text(text.to_owned())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod clipboard_text_tests {
    use super::clipboard_text_for_windows;

    /// 审计 238 O2：LF 展开 CRLF、既有 CRLF 不双 CR、混合与无换行各归其位。
    #[test]
    fn windows_clipboard_text_normalizes_line_endings() {
        assert_eq!(clipboard_text_for_windows("a\nb\n"), "a\r\nb\r\n");
        assert_eq!(clipboard_text_for_windows("a\r\nb\r\n"), "a\r\nb\r\n");
        assert_eq!(clipboard_text_for_windows("a\r\nb\nc"), "a\r\nb\r\nc");
        assert_eq!(clipboard_text_for_windows("no newline"), "no newline");
        assert_eq!(clipboard_text_for_windows(""), "");
    }
}

/// 一行下面那句提示：说清"这条轨是哪种乐器、有几种走法"。
pub(super) fn missing_row_hint(
    item: &crate::missing_sounds::MissingSound,
    installed: usize,
) -> String {
    missing_row_hint_in(item, installed, current_language())
}

/// 按轨名推断的乐器大类只是**推测**（T-FIX-2016042）：`infer_kind` 只看了轨名与
/// 文件名，弹窗提示里必须写明是推测，不能把它当成确定的修复依据。
#[must_use]
pub(super) fn kind_guess_in(kind: crate::missing_sounds::Kind, lang: Language) -> String {
    let kind = kind.label_in(lang);
    crate::l9!(lang; format!("按轨道名推测，可能是「{kind}」"); format!("Guessing from the track name, this is probably a “{kind}” instrument"); format!("D'après le nom de la piste, il s'agit probablement d'un instrument de type « {kind} »"); format!("Por el nombre de la pista, probablemente sea un instrumento de tipo «{kind}»"); format!("Pelo nome da faixa, provavelmente é um instrumento do tipo «{kind}»"); format!("トラック名から推測すると、「{kind}」の楽器と思われます"); format!("트랙 이름으로 추측하면 “{kind}” 악기일 가능성이 높습니다"); format!("Судя по названию дорожки, это, вероятно, инструмент типа «{kind}»"); format!("Dem Spurnamen nach handelt es sich vermutlich um ein Instrument vom Typ „{kind}“"))
}

/// 在 `lang` 下的一行提示。其余八语不得残留中文。
/// T-FIX-2016042：推断类别一律按推测口径写（旧文案"认作/是"把它说成了事实），
/// 中文态因此与旧实现不同——是有意改动，不是回归。
pub(super) fn missing_row_hint_in(
    item: &crate::missing_sounds::MissingSound,
    installed: usize,
    lang: Language,
) -> String {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    let guess = kind_guess_in(item.kind, lang);
    if item.suggestions.is_empty() {
        return match lang {
            ZhCn if item.pack_id.is_some() => format!(
                "这件{guess}，但这台机器和清单里都没有可替换的同类。可以下载原音源，或去音源管理装好一件再回来。"
            ),
            ZhCn => format!(
                "这件{guess}，但这台机器和清单里都没有可替换的同类。先去音源管理装好一件，或先用别的音源顶一下。"
            ),
            EnUs if item.pack_id.is_some() => format!(
                "{guess}, but neither this machine nor the catalog has a similar replacement. Download the original sound, or install one in the Sound Library and come back."
            ),
            EnUs => format!(
                "{guess}, but neither this machine nor the catalog has a similar replacement. Install one in the Sound Library first, or use another sound for now."
            ),
            FrFr if item.pack_id.is_some() => format!(
                "{guess}, mais ni cette machine ni le catalogue n'ont d'équivalent. Téléchargez le son d'origine, ou installez-en un dans la bibliothèque de sons puis revenez."
            ),
            FrFr => format!(
                "{guess}, mais ni cette machine ni le catalogue n'ont d'équivalent. Installez-en un dans la bibliothèque de sons, ou utilisez un autre son en attendant."
            ),
            EsEs if item.pack_id.is_some() => format!(
                "{guess}, pero ni esta máquina ni el catálogo tienen un reemplazo similar. Descarga el sonido original o instala uno en la biblioteca de sonidos y vuelve."
            ),
            EsEs => format!(
                "{guess}, pero ni esta máquina ni el catálogo tienen un reemplazo similar. Instala uno en la biblioteca de sonidos o usa otro sonido mientras tanto."
            ),
            PtBr if item.pack_id.is_some() => format!(
                "{guess}, mas nem esta máquina nem o catálogo têm um substituto semelhante. Baixe o som original ou instale um na biblioteca de sons e volte."
            ),
            PtBr => format!(
                "{guess}, mas nem esta máquina nem o catálogo têm um substituto semelhante. Instale um na biblioteca de sons ou use outro som por enquanto."
            ),
            JaJp if item.pack_id.is_some() => format!(
                "{guess}が、このマシンにもカタログにも同類の代替音源がありません。元の音源をダウンロードするか、音源ライブラリで一件インストールしてから戻ってください。"
            ),
            JaJp => format!(
                "{guess}が、このマシンにもカタログにも同類の代替音源がありません。まず音源ライブラリで一件インストールするか、別の音源で代用してください。"
            ),
            KoKr if item.pack_id.is_some() => format!(
                "{guess}만, 이 컴퓨터와 카탈로그 모두에 비슷한 대체 음원이 없습니다. 원본 음원을 다운로드하거나 음원 라이브러리에서 하나 설치한 뒤 돌아오세요."
            ),
            KoKr => format!(
                "{guess}만, 이 컴퓨터와 카탈로그 모두에 비슷한 대체 음원이 없습니다. 먼저 음원 라이브러리에서 하나 설치하거나 다른 음원으로 대신하세요."
            ),
            RuRu if item.pack_id.is_some() => format!(
                "{guess}, но ни на этом компьютере, ни в каталоге нет похожей замены. Скачайте исходный звук или установите звук в библиотеке и вернитесь."
            ),
            RuRu => format!(
                "{guess}, но ни на этом компьютере, ни в каталоге нет похожей замены. Сначала установите звук в библиотеке или используйте другой звук."
            ),
            DeDe if item.pack_id.is_some() => format!(
                "{guess}, aber weder dieser Rechner noch der Katalog haben einen ähnlichen Ersatz. Laden Sie den Original-Sound herunter oder installieren Sie einen Sound in der Soundbibliothek und kommen Sie zurück."
            ),
            DeDe => format!(
                "{guess}, aber weder dieser Rechner noch der Katalog haben einen ähnlichen Ersatz. Installieren Sie zuerst einen Sound in der Soundbibliothek oder verwenden Sie vorerst einen anderen Sound."
            ),
        };
    }
    if installed == 0 {
        return crate::l9!(lang; format!("{guess}。同类音源本机还没装，选一件下载后就能立刻换上。"); format!( "{guess}. No similar sound is installed yet; pick one to download and it will be swapped in immediately." ); format!( "{guess}. Aucun son similaire n'est encore installé ; choisissez-en un à télécharger et il sera remplacé immédiatement." ); format!( "{guess}. Aún no hay ningún sonido similar instalado; elige uno para descargar y se cambiará al instante." ); format!( "{guess}. Ainda não há nenhum som semelhante instalado; escolha um para baixar e ele será trocado na hora." ); format!( "{guess}。同類の音源はまだインストールされていません。ダウンロードするものを選ぶと、すぐに差し替えられます。" ); format!( "{guess}. 비슷한 음원이 아직 설치되어 있지 않습니다. 다운로드할 항목을 고르면 바로 교체됩니다." ); format!( "{guess}. Похожий звук ещё не установлен; выберите звук для загрузки, и он сразу будет заменён." ); format!( "{guess}. Ein ähnlicher Sound ist noch nicht installiert; wählen Sie einen zum Herunterladen aus, und er wird sofort ausgetauscht." ));
    }
    crate::l9!(lang; format!( "{guess}。{} 件同类候选里有 {installed} 件都在这台机器上，点一下立刻换上。", item.suggestions.len() ); format!( "{guess}. {installed} of {} similar candidates are already on this machine; tap one to swap immediately.", item.suggestions.len() ); format!( "{guess}. {installed} des {} candidats similaires sont déjà sur cette machine ; cliquez pour remplacer immédiatement.", item.suggestions.len() ); format!( "{guess}. {installed} de {} candidatos similares ya están en esta máquina; pulsa uno para cambiar al instante.", item.suggestions.len() ); format!( "{guess}. {installed} de {} candidatos semelhantes já estão nesta máquina; toque em um para trocar na hora.", item.suggestions.len() ); format!( "{guess}。同類候補 {} 件のうち {installed} 件がこのマシンにあります。選ぶとすぐに差し替えます。", item.suggestions.len() ); format!( "{guess}. 비슷한 후보 {}개 중 {installed}개가 이 컴퓨터에 있습니다. 하나를 선택하면 바로 교체됩니다.", item.suggestions.len() ); format!( "{guess}. {installed} из {} похожих кандидатов уже на этом компьютере; нажмите, чтобы сразу заменить.", item.suggestions.len() ); format!( "{guess}. {installed} von {} ähnlichen Kandidaten sind bereits auf diesem Rechner; tippen Sie einen an, um sofort zu tauschen.", item.suggestions.len() ))
}

/// 救援面板摘要（空表 / 全部已装 / 部分可换 / 无同类 / 只能去音源管理）。
pub(super) fn missing_sounds_summary_in(
    items: usize,
    ready: usize,
    browse_only: usize,
    lang: Language,
) -> String {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    if items == 0 {
        return String::new();
    }
    match lang {
        ZhCn => {
            if ready == items {
                format!(
                    "有 {items} 条轨的音源没装好。下面每条都给了本机已装好的同类音源，点一下立刻换上就能出声。"
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "有 {items} 条轨的音源没装好，其中 {ready} 条可以直接换成已装好的同类音源；其余的点「下载」或去音源管理装上再换。"
                    )
                } else {
                    format!(
                        "有 {items} 条轨的音源没装好，其中 {ready} 条可以直接换成已装好的同类音源；其余的点「下载」装上再换。"
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "有 {items} 条轨的音源没装好，同类音源这台机器上也还没装。点「下载」装好一件，回来我再帮你换。"
                )
            } else if browse_only == items {
                format!(
                    "有 {items} 条轨的音源没装好，同类音源这台机器上还没装。先去音源管理装好一件，回来我再帮你换。"
                )
            } else {
                format!(
                    "有 {items} 条轨的音源没装好，同类音源这台机器上还没装。点「下载」或先去音源管理装好一件，回来我再帮你换。"
                )
            }
        }
        EnUs => {
            if ready == items {
                format!(
                    "{items} tracks have missing sounds. Each row below offers a similar sound already installed on this machine; tap one to swap and hear audio immediately."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "{items} tracks have missing sounds; {ready} can be swapped to an installed similar sound. For the rest, tap “Download” or install one in the Sound Library."
                    )
                } else {
                    format!(
                        "{items} tracks have missing sounds; {ready} can be swapped to an installed similar sound. For the rest, tap “Download” to install one."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "{items} tracks have missing sounds, and no similar sound is installed on this machine. Tap “Download” to install one, then come back and I'll swap it in."
                )
            } else if browse_only == items {
                format!(
                    "{items} tracks have missing sounds, and no similar sound is installed on this machine. Install one in the Sound Library first, then come back and I'll swap it in."
                )
            } else {
                format!(
                    "{items} tracks have missing sounds, and no similar sound is installed on this machine. Tap “Download”, or install one in the Sound Library first, then come back and I'll swap it in."
                )
            }
        }
        FrFr => {
            if ready == items {
                format!(
                    "{items} pistes ont des sons manquants. Chaque ligne ci-dessous propose un son similaire déjà installé ; cliquez pour remplacer et entendre le son immédiatement."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "{items} pistes ont des sons manquants ; {ready} peuvent être remplacées par un son similaire déjà installé. Pour les autres, cliquez sur « Télécharger » ou installez-en un dans la bibliothèque de sons."
                    )
                } else {
                    format!(
                        "{items} pistes ont des sons manquants ; {ready} peuvent être remplacées par un son similaire déjà installé. Pour les autres, cliquez sur « Télécharger » pour en installer un."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "{items} pistes ont des sons manquants et aucun son similaire n'est installé. Cliquez sur « Télécharger » pour en installer un, puis revenez : je le remplacerai."
                )
            } else if browse_only == items {
                format!(
                    "{items} pistes ont des sons manquants et aucun son similaire n'est installé. Installez-en un dans la bibliothèque de sons, puis revenez : je le remplacerai."
                )
            } else {
                format!(
                    "{items} pistes ont des sons manquants et aucun son similaire n'est installé. Cliquez sur « Télécharger » ou installez-en un dans la bibliothèque de sons, puis revenez : je le remplacerai."
                )
            }
        }
        EsEs => {
            if ready == items {
                format!(
                    "{items} pistas tienen sonidos faltantes. Cada fila de abajo ofrece un sonido similar ya instalado; pulsa uno para cambiarlo y oírlo de inmediato."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "{items} pistas tienen sonidos faltantes; {ready} pueden cambiarse por un sonido similar ya instalado. Para las demás, pulsa «Descargar» o instala uno en la biblioteca de sonidos."
                    )
                } else {
                    format!(
                        "{items} pistas tienen sonidos faltantes; {ready} pueden cambiarse por un sonido similar ya instalado. Para las demás, pulsa «Descargar» para instalar uno."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "{items} pistas tienen sonidos faltantes y no hay ningún sonido similar instalado. Pulsa «Descargar» para instalar uno y vuelve: lo cambiaré."
                )
            } else if browse_only == items {
                format!(
                    "{items} pistas tienen sonidos faltantes y no hay ningún sonido similar instalado. Instala uno en la biblioteca de sonidos y vuelve: lo cambiaré."
                )
            } else {
                format!(
                    "{items} pistas tienen sonidos faltantes y no hay ningún sonido similar instalado. Pulsa «Descargar» o instala uno en la biblioteca de sonidos y vuelve: lo cambiaré."
                )
            }
        }
        PtBr => {
            if ready == items {
                format!(
                    "{items} faixas têm sons ausentes. Cada linha abaixo oferece um som semelhante já instalado; toque para trocar e ouvir na hora."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "{items} faixas têm sons ausentes; {ready} podem ser trocadas por um som semelhante já instalado. Para as demais, toque em «Baixar» ou instale um na biblioteca de sons."
                    )
                } else {
                    format!(
                        "{items} faixas têm sons ausentes; {ready} podem ser trocadas por um som semelhante já instalado. Para as demais, toque em «Baixar» para instalar um."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "{items} faixas têm sons ausentes e nenhum som semelhante está instalado. Toque em «Baixar» para instalar um e volte: eu o trocarei."
                )
            } else if browse_only == items {
                format!(
                    "{items} faixas têm sons ausentes e nenhum som semelhante está instalado. Instale um na biblioteca de sons e volte: eu o trocarei."
                )
            } else {
                format!(
                    "{items} faixas têm sons ausentes e nenhum som semelhante está instalado. Toque em «Baixar» ou instale um na biblioteca de sons e volte: eu o trocarei."
                )
            }
        }
        JaJp => {
            if ready == items {
                format!(
                    "{items} トラックの音源が未インストールです。下の各行にはこのマシンにインストール済みの同類音源があります。選ぶとすぐに差し替えて鳴らせます。"
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "{items} トラックの音源が未インストールです。うち {ready} 件はインストール済みの同類音源にすぐ差し替えられます。残りは「ダウンロード」または音源ライブラリでインストールしてください。"
                    )
                } else {
                    format!(
                        "{items} トラックの音源が未インストールです。うち {ready} 件はインストール済みの同類音源にすぐ差し替えられます。残りは「ダウンロード」でインストールしてください。"
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "{items} トラックの音源が未インストールで、同類音源もこのマシンにはありません。「ダウンロード」で一件インストールしてから戻ってください。差し替えます。"
                )
            } else if browse_only == items {
                format!(
                    "{items} トラックの音源が未インストールで、同類音源もこのマシンにはありません。先に音源ライブラリで一件インストールしてから戻ってください。差し替えます。"
                )
            } else {
                format!(
                    "{items} トラックの音源が未インストールで、同類音源もこのマシンにはありません。「ダウンロード」または音源ライブラリで一件インストールしてから戻ってください。差し替えます。"
                )
            }
        }
        KoKr => {
            if ready == items {
                format!(
                    "{items}개 트랙의 음원이 설치되지 않았습니다. 아래 각 행에는 이 컴퓨터에 이미 설치된 비슷한 음원이 있습니다. 하나를 선택하면 바로 교체되어 소리가 납니다."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "{items}개 트랙의 음원이 설치되지 않았습니다. 그중 {ready}개는 이미 설치된 비슷한 음원으로 바로 교체할 수 있습니다. 나머지는 “다운로드”를 누르거나 음원 라이브러리에서 설치하세요."
                    )
                } else {
                    format!(
                        "{items}개 트랙의 음원이 설치되지 않았습니다. 그중 {ready}개는 이미 설치된 비슷한 음원으로 바로 교체할 수 있습니다. 나머지는 “다운로드”로 설치하세요."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "{items}개 트랙의 음원이 설치되지 않았고, 이 컴퓨터에 비슷한 음원도 없습니다. “다운로드”로 하나 설치한 뒤 돌아오세요. 제가 교체하겠습니다."
                )
            } else if browse_only == items {
                format!(
                    "{items}개 트랙의 음원이 설치되지 않았고, 이 컴퓨터에 비슷한 음원도 없습니다. 먼저 음원 라이브러리에서 하나 설치한 뒤 돌아오세요. 제가 교체하겠습니다."
                )
            } else {
                format!(
                    "{items}개 트랙의 음원이 설치되지 않았고, 이 컴퓨터에 비슷한 음원도 없습니다. “다운로드”를 누르거나 음원 라이브러리에서 하나 설치한 뒤 돌아오세요. 제가 교체하겠습니다."
                )
            }
        }
        RuRu => {
            if ready == items {
                format!(
                    "У {items} дорожек отсутствуют звуки. В каждой строке ниже есть похожий звук, уже установленный на этом компьютере; нажмите, чтобы сразу заменить и услышать."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "У {items} дорожек отсутствуют звуки; {ready} можно сразу заменить на установленный похожий звук. Для остальных нажмите «Скачать» или установите звук в библиотеке."
                    )
                } else {
                    format!(
                        "У {items} дорожек отсутствуют звуки; {ready} можно сразу заменить на установленный похожий звук. Для остальных нажмите «Скачать», чтобы установить звук."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "У {items} дорожек отсутствуют звуки, и похожий звук на этом компьютере не установлен. Нажмите «Скачать», установите один и вернитесь — я заменю его."
                )
            } else if browse_only == items {
                format!(
                    "У {items} дорожек отсутствуют звуки, и похожий звук на этом компьютере не установлен. Сначала установите звук в библиотеке и вернитесь — я заменю его."
                )
            } else {
                format!(
                    "У {items} дорожек отсутствуют звуки, и похожий звук на этом компьютере не установлен. Нажмите «Скачать» или установите звук в библиотеке и вернитесь — я заменю его."
                )
            }
        }
        DeDe => {
            if ready == items {
                format!(
                    "Bei {items} Spuren fehlen Sounds. Jede Zeile unten bietet einen bereits installierten ähnlichen Sound; tippen Sie darauf, um sofort zu tauschen und Audio zu hören."
                )
            } else if ready > 0 {
                if browse_only > 0 {
                    format!(
                        "Bei {items} Spuren fehlen Sounds; {ready} können sofort durch einen installierten ähnlichen Sound ersetzt werden. Für die übrigen „Herunterladen“ tippen oder einen Sound in der Soundbibliothek installieren."
                    )
                } else {
                    format!(
                        "Bei {items} Spuren fehlen Sounds; {ready} können sofort durch einen installierten ähnlichen Sound ersetzt werden. Für die übrigen „Herunterladen“ tippen, um einen zu installieren."
                    )
                }
            } else if browse_only == 0 {
                format!(
                    "Bei {items} Spuren fehlen Sounds, und auf diesem Rechner ist kein ähnlicher Sound installiert. Tippen Sie auf „Herunterladen“, installieren Sie einen und kommen Sie zurück — ich tausche ihn aus."
                )
            } else if browse_only == items {
                format!(
                    "Bei {items} Spuren fehlen Sounds, und auf diesem Rechner ist kein ähnlicher Sound installiert. Installieren Sie zuerst einen in der Soundbibliothek und kommen Sie zurück — ich tausche ihn aus."
                )
            } else {
                format!(
                    "Bei {items} Spuren fehlen Sounds, und auf diesem Rechner ist kein ähnlicher Sound installiert. Tippen Sie auf „Herunterladen“ oder installieren Sie einen in der Soundbibliothek und kommen Sie zurück — ich tausche ihn aus."
                )
            }
        }
    }
}

/// 换上一条候选音源（一次点击的完整闭环：提交 + 回执）。
pub(super) fn swap_track_sampler(
    ui: &MainWindow,
    port: &UndoPort,
    index: i32,
    path: &str,
    name: &str,
) -> bool {
    if !commit_sampler_binding(ui, port, index, Some(path), "swap missing sound") {
        return false;
    }
    report_notice(
        ui,
        &MissingSoundsNotice::SwappedOne {
            name: name.to_string(),
        }
        .text_in(current_language()),
        false,
    );
    true
}

/// 开音源管理并**筛好**一件（"去下载"的那条腿）。顺序是契约：先开、再写搜索、最后重播。
pub(super) fn open_library_for(ui: &MainWindow, seed: &str, status: &str) {
    ui.set_missing_sounds_open(false);
    ui.invoke_open_sound_library();
    ui.set_sound_library_search(SharedString::from(seed));
    ui.set_sound_library_status(SharedString::from(status));
    ui.set_sound_library_status_is_error(false);
    ui.invoke_sound_library_filter_changed(SharedString::from(seed));
}

/// 没有候选、也没有原音源包时：开音源管理，但**不筛任何包**（清单里没有可筛的）。
pub(super) fn open_library_for_browse(ui: &MainWindow) {
    ui.set_missing_sounds_open(false);
    ui.invoke_open_sound_library();
    ui.set_sound_library_search(SharedString::from(""));
    let status = missing_browse_status_in(current_language());
    ui.set_sound_library_status(SharedString::from(status));
    ui.set_sound_library_status_is_error(false);
    ui.invoke_sound_library_filter_changed(SharedString::from(""));
}

/// "没有同类、也没有原包"时音源管理状态行；九语模板，包名不译。
pub(super) fn missing_browse_status_in(lang: Language) -> &'static str {
    use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "这台机器和清单里都没有可直接替换的同类。可以在音源管理里装好一件，回来再换。",
        EnUs => {
            "Neither this machine nor the catalog has a directly usable similar sound. Install one in the Sound Library, then come back and swap it."
        }
        FrFr => {
            "Ni cette machine ni le catalogue n'ont de son similaire directement utilisable. Installez-en un dans la bibliothèque de sons, puis revenez pour le remplacer."
        }
        EsEs => {
            "Ni esta máquina ni el catálogo tienen un sonido similar directamente utilizable. Instala uno en la biblioteca de sonidos y vuelve para cambiarlo."
        }
        PtBr => {
            "Nem esta máquina nem o catálogo têm um som semelhante diretamente utilizável. Instale um na biblioteca de sons e volte para trocá-lo."
        }
        JaJp => {
            "このマシンにもカタログにも、そのまま使える同類音源がありません。音源ライブラリで一件インストールしてから戻り、差し替えてください。"
        }
        KoKr => {
            "이 컴퓨터와 카탈로그 모두에 바로 사용할 수 있는 비슷한 음원이 없습니다. 음원 라이브러리에서 하나 설치한 뒤 돌아와 교체하세요."
        }
        RuRu => {
            "Ни на этом компьютере, ни в каталоге нет напрямую пригодного похожего звука. Установите звук в библиотеке и вернитесь, чтобы заменить его."
        }
        DeDe => {
            "Weder dieser Rechner noch der Katalog haben einen direkt nutzbaren ähnlichen Sound. Installieren Sie einen in der Soundbibliothek und kommen Sie zum Austauschen zurück."
        }
    }
}

/// 一条"下载完就换到轨上"的待办（用户点了「下载 X」那一刻记下）。
#[derive(Clone, Debug)]
pub(super) struct PendingBind {
    pub(super) track_index: i32,
    pub(super) pack_id: String,
    /// 界面上那件音源的显示名（回执里要用）。
    pub(super) name: String,
}

/// 救援面板的**活引用**：下载完成那一跳（音源管理那边）拿它继续把轨换掉。
pub(super) struct RescueSink {
    pub(super) port: Rc<UndoPort>,
    pub(super) rows: MissingRows,
    pub(super) pending: Vec<PendingBind>,
    /// T-FIX-2015929：当前救援面板对应的工程文件（`None` = 内置样本/未落盘），
    /// 「忽略，不再提醒」只对真实工程路径持久化。
    pub(super) project_path: Option<std::path::PathBuf>,
}

thread_local! {
    pub(super) static RESCUE_SINK: RefCell<Option<RescueSink>> = const { RefCell::new(None) };
    /// T-FIX-2019555：本会话已「先不管」/「忽略」的（工程路径， 缺失集合指纹）。
    /// 无工程路径时持久化无从落盘，会话内抑制是唯一防线；有路径时与
    /// 设置清单双保险（异步落盘完成前同会话重开也不再弹）。
    static MISSING_SOUNDS_SESSION_SUPPRESSED: RefCell<Vec<(String, String)>> =
        const { RefCell::new(Vec::new()) };
    /// T-FIX-2005008：最近一次「智能下载」计划（宿主算好、对话框点「确定」时取走）。
    pub(super) static SMART_PLAN: RefCell<Vec<crate::sound_library::CatalogPack>> =
        const { RefCell::new(Vec::new()) };
    /// T-FIX-2019563：下一次缺音源扫描结果来自 demo 音源引导打开
    /// （补装面板已引导过用户）——一次性标记，`apply_missing_sounds_items`
    /// 消费后按 `missing_modal_plan` 只留横幅、不连弹模态。
    static MISSING_MODAL_DEMO_GUIDED_NEXT: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// T-FIX-2019563：demo 打开工程前置位（打开失败且画面未换时由调用方清掉，
/// 免得误抑制下一次普通打开的缺音源弹窗）。
pub(super) fn mark_demo_guided_missing_open(demo_guided: bool) {
    MISSING_MODAL_DEMO_GUIDED_NEXT.with(|slot| slot.set(demo_guided));
}

/// T-FIX-2005008：取出并清空上一次的智能下载计划（点「确定」时调用）。
pub(super) fn take_smart_plan() -> Vec<crate::sound_library::CatalogPack> {
    SMART_PLAN.with(|slot| std::mem::take(&mut *slot.borrow_mut()))
}

/// T-FIX-2005008：缺音源「智能下载」的入口判决。
pub(super) fn open_smart_download_if_possible(
    ui: &MainWindow,
    items: &[crate::missing_sounds::MissingSound],
) -> bool {
    let catalog = builtin_catalog().ok();
    let packs: &[crate::sound_library::CatalogPack] = catalog
        .as_ref()
        .map_or(&[], |catalog| catalog.packs.as_slice());
    let plan = crate::smart_download::plan(items, packs, builtin_pack_usable);
    let enabled = crate::settings::resolve_smart_download(crate::settings::load().smart_download);
    ui.set_smart_download_enabled(enabled);
    if !plan.should_prompt(enabled) {
        SMART_PLAN.with(|slot| *slot.borrow_mut() = Vec::new());
        ui.set_smart_download_open(false);
        return false;
    }
    let lang = current_language();
    ui.set_smart_download_prompt(crate::smart_download::prompt_line(&plan, lang).into());
    let names: Vec<slint::SharedString> = plan
        .packs
        .iter()
        .map(|pack| slint::SharedString::from(pack.name.as_str()))
        .collect();
    let sizes: Vec<slint::SharedString> = plan
        .packs
        .iter()
        .map(|pack| slint::SharedString::from(crate::sound_library::format_size(pack.size_bytes)))
        .collect();
    ui.set_smart_download_items(slint::ModelRc::new(slint::VecModel::from(names)));
    ui.set_smart_download_sizes(slint::ModelRc::new(slint::VecModel::from(sizes)));
    ui.set_smart_download_outcome("".into());
    ui.set_smart_download_outcome_is_error(false);
    ui.set_smart_download_running(false);
    SMART_PLAN.with(|slot| *slot.borrow_mut() = plan.packs);
    ui.set_smart_download_open(true);
    true
}

/// 记下"这条轨在等这件音源装好"（同一条轨只留最新一件：用户改主意了就按新的来）。
pub(super) fn remember_pending_bind(track_index: i32, pack_id: &str, name: &str) {
    RESCUE_SINK.with(|slot| {
        let mut guard = ok_or_return!(slot.try_borrow_mut());
        let sink = some_or_return!(guard.as_mut());
        sink.pending
            .retain(|pending| pending.track_index != track_index);
        sink.pending.push(PendingBind {
            track_index,
            pack_id: pack_id.to_owned(),
            name: name.to_owned(),
        });
    });
}

/// 救援面板里还有没解决的轨吗？（音源管理关闭时要据此把面板还回去）
pub(super) fn rescue_rows_remaining() -> bool {
    RESCUE_SINK.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|guard| guard.as_ref().map(|sink| !sink.rows.borrow().is_empty()))
            .unwrap_or(false)
    })
}

/// 一个音源包装好了 ⇒ 把**等着它的那些轨**立刻换上（用户点过一次「下载」就不该再点第二次）。
pub fn rescue_after_pack_installed(ui: &MainWindow, pack_id: &str) {
    crate::bridge::invalidate_sampler_display_cache();
    RESCUE_SINK.with(|slot| {
        let mut guard = ok_or_return!(slot.try_borrow_mut());
        let sink = some_or_return!(guard.as_mut());
        let targets: Vec<PendingBind> = sink
            .pending
            .iter()
            .filter(|pending| pending.pack_id == pack_id)
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        sink.pending.retain(|pending| pending.pack_id != pack_id);
        let roots = crate::sfz_load::SfzRoots::none();
        let mut swapped: Vec<String> = Vec::new();
        let pre_rows: Vec<i32> = sink
            .rows
            .borrow()
            .iter()
            .map(|item| item.track_index)
            .collect();
        let mut deleted_rows: Vec<i32> = Vec::new();
        for target in targets {
            let track_name = sink
                .rows
                .borrow()
                .iter()
                .find(|item| item.track_index == target.track_index)
                .map(|item| item.track_name.clone())
                .unwrap_or_default();
            let Some(path) = crate::missing_sounds::installed_path(&target.pack_id, roots) else {
                report_notice(
                    ui,
                    &MissingSoundsNotice::NoUsableSfz {
                        name: target.name.clone(),
                    }
                    .text_in(current_language()),
                    true,
                );
                continue;
            };
            if !swap_track_sampler(ui, &sink.port, target.track_index, &path, &target.name) {
                continue;
            }
            if let Some(pos) = pre_rows
                .iter()
                .position(|&index| index == target.track_index)
            {
                deleted_rows.push(i32::try_from(pos).unwrap_or(0));
            }
            sink.rows
                .borrow_mut()
                .retain(|item| item.track_index != target.track_index);
            if track_name.is_empty() {
                swapped.push(target.name.clone());
            } else {
                swapped.push(format!("{}（{track_name}）", target.name));
            }
        }
        if swapped.is_empty() {
            return;
        }
        let focused_before = if ui.get_missing_sounds_open() {
            ui.get_missing_sounds_focused_control()
        } else {
            -1
        };
        if ui.get_missing_sounds_open()
            && deleted_rows.iter().any(|&row| {
                focused_before >= 100 + row * 10 && focused_before < 100 + (row + 1) * 10
            })
        {
            ui.invoke_focus_missing_sounds_dialog();
        }
        let empty = sink.rows.borrow().is_empty();
        publish_missing_rows(ui, &sink.rows);
        if focused_before >= 100 {
            let row = (focused_before - 100) / 10;
            let cell = (focused_before - 100) % 10;
            let on_deleted = deleted_rows.contains(&row);
            if !on_deleted {
                let above = deleted_rows
                    .iter()
                    .filter(|&&deleted| deleted < row)
                    .count();
                if above > 0 {
                    ui.invoke_rebase_missing_sounds_focused_row_slot(
                        100 + (row - i32::try_from(above).unwrap_or(0)) * 10 + cell,
                    );
                }
            }
        }
        if empty {
            ui.set_missing_sounds_open(false);
            ui.set_engine_error(SharedString::from(""));
        }
        report_notice(
            ui,
            &MissingSoundsNotice::Swapped { swapped }.text_in(current_language()),
            false,
        );
    });
}

/// 缺音源救援面板是否应自动打开（T-FIX-2015929 的唯一判据）：
/// 有缺口且用户没有对这个工程选过「忽略，不再提醒」。
#[must_use]
pub fn should_auto_open_missing_sounds(has_gaps: bool, ignored: bool) -> bool {
    has_gaps && !ignored
}

/// 当前缺失集合是否已被抑制自动弹窗（T-FIX-2019555 唯一判定）：
/// 持久化清单（「忽略」无条件 /「先不管」同集合）或本会话抑制任一命中。
fn missing_sounds_suppressed(
    project_path: Option<&std::path::Path>,
    items: &[crate::missing_sounds::MissingSound],
) -> bool {
    let fingerprint = crate::missing_sounds::missing_set_fingerprint(items);
    if project_path
        .is_some_and(|path| crate::settings::is_missing_sounds_ignored_for(path, &fingerprint))
    {
        return true;
    }
    let key = (
        project_path
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        fingerprint,
    );
    MISSING_SOUNDS_SESSION_SUPPRESSED.with(|slot| slot.borrow().contains(&key))
}

/// 当前救援面板的工程路径与缺失行快照（关闭/忽略处理共用）。
fn rescue_sink_snapshot() -> (
    Option<std::path::PathBuf>,
    Vec<crate::missing_sounds::MissingSound>,
) {
    RESCUE_SINK.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|sink| (sink.project_path.clone(), sink.rows.borrow().clone()))
            })
            .unwrap_or_default()
    })
}

/// 记一次会话内抑制（「先不管」/「忽略」共用，T-FIX-2019555）。
fn suppress_missing_sounds_for_session(
    project_path: Option<&std::path::Path>,
    items: &[crate::missing_sounds::MissingSound],
) {
    let key = (
        project_path
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        crate::missing_sounds::missing_set_fingerprint(items),
    );
    MISSING_SOUNDS_SESSION_SUPPRESSED.with(|slot| {
        let mut suppressed = slot.borrow_mut();
        if !suppressed.contains(&key) {
            suppressed.push(key);
        }
    });
}

/// ⭐ **运行期换工程后重播缺失音源面板**（ISS-MWY4XSFK-71563F）。
pub(super) fn apply_missing_sounds_items(
    ui: &MainWindow,
    items: Vec<crate::missing_sounds::MissingSound>,
    project_path: Option<&std::path::Path>,
) -> bool {
    let rows = RESCUE_SINK.with(|slot| {
        let mut guard = ok_or_return!(slot.try_borrow_mut(), None);
        let sink = guard.as_mut()?;
        *sink.rows.borrow_mut() = items;
        sink.pending.clear();
        sink.project_path = project_path.map(std::path::Path::to_path_buf);
        Some(Rc::clone(&sink.rows))
    });
    let rows = some_or_return!(rows, false);
    publish_missing_rows(ui, &rows);
    let has_gaps = !rows.borrow().is_empty();
    let ignored = missing_sounds_suppressed(project_path, &rows.borrow());
    // T-FIX-2019563：demo 已走过音源补装面板引导时，打开后不再连弹
    // 智能下载+救援两层模态；缺失行照常发布、横幅照常亮，恢复路径
    // （横幅「去音源管理」）保留。同时记会话抑制，同一缺失集合的
    // 后续重扫也不再弹窗（与「先不管」同口径）。
    let demo_guided = MISSING_MODAL_DEMO_GUIDED_NEXT.with(|slot| slot.replace(false));
    if demo_guided && has_gaps {
        suppress_missing_sounds_for_session(project_path, &rows.borrow());
    }
    let plan = crate::demo_sounds::missing_modal_plan(
        has_gaps,
        should_auto_open_missing_sounds(has_gaps, ignored),
        demo_guided,
    );
    let smart_open = plan.smart_download && open_smart_download_if_possible(ui, &rows.borrow());
    if !plan.smart_download {
        ui.set_smart_download_open(false);
    }
    let open = plan.rescue_dialog && !smart_open;
    let was_open = ui.get_missing_sounds_open();
    ui.set_missing_sounds_open(open);
    if smart_open {
        ui.invoke_focus_smart_download_dialog();
    } else if open {
        ui.invoke_focus_missing_sounds_dialog();
    } else if was_open {
        ui.invoke_focus_shortcut_layer();
    }
    true
}

pub(super) static MISSING_SOUNDS_SCAN_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// 后台按轻量采样器轨规格扫描缺失音源，完成后在 UI 线程按代次防抖更新救援面板（零整工程克隆）。
pub fn spawn_missing_sounds_for_specs(
    ui: &MainWindow,
    specs: Vec<crate::missing_sounds::SamplerTrackSpec>,
    project_dir: Option<std::path::PathBuf>,
    project_path: Option<std::path::PathBuf>,
) {
    let generation = MISSING_SOUNDS_SCAN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let weak = ui.as_weak();
    let _ = std::thread::Builder::new()
        .name("yeban-missing-sounds".to_owned())
        .spawn(move || {
            let items = crate::missing_sounds::collect_from_specs(&specs, project_dir.as_deref());
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if MISSING_SOUNDS_SCAN_GEN.load(std::sync::atomic::Ordering::SeqCst) != generation {
                    return;
                }
                let _ = apply_missing_sounds_items(&ui, items, project_path.as_deref());
            });
        });
}

/// 后台扫描缺失音源，完成后在 UI 线程按代次防抖更新救援面板（避免切工程首帧阻塞于目录遍历）。
pub fn spawn_missing_sounds_for_project(
    ui: &MainWindow,
    project: yeban_model::YebanProjectV1,
    project_dir: Option<std::path::PathBuf>,
    project_path: Option<std::path::PathBuf>,
) {
    let specs = crate::missing_sounds::extract_sampler_tracks(&project);
    spawn_missing_sounds_for_specs(ui, specs, project_dir, project_path);
}

#[must_use]
/// 扫描并发布当前工程的缺失音色清单到 UI。
pub fn publish_missing_sounds_for_project(
    ui: &MainWindow,
    project: &yeban_model::YebanProjectV1,
    project_dir: Option<&std::path::Path>,
    project_path: Option<&std::path::Path>,
) -> bool {
    let items = crate::missing_sounds::collect(project, project_dir);
    apply_missing_sounds_items(ui, items, project_path)
}

/// 救援行已解决（换上/重试找回）：把行移出、重播，空了就关面板。
/// 返回 `true` = 列表已空（面板已关）；通知由调用方按解决方式自己报。
/// T-FIX-2016042：换上、选本地 SFZ、重试三条腿共用这一处收尾。
pub(super) fn resolve_missing_row(
    ui: &MainWindow,
    rows: &MissingRows,
    track_index: i32,
    focused_before: i32,
    removed_index: i32,
) -> bool {
    rows.borrow_mut()
        .retain(|item| item.track_index != track_index);
    let empty = rows.borrow().is_empty();
    publish_missing_rows(ui, rows);
    if !empty && focused_before >= 100 {
        let row = (focused_before - 100) / 10;
        let cell = (focused_before - 100) % 10;
        if row > removed_index {
            ui.invoke_rebase_missing_sounds_focused_row_slot(100 + (row - 1) * 10 + cell);
        }
    }
    if empty {
        ui.set_missing_sounds_open(false);
        ui.set_engine_error(SharedString::from(""));
        ui.invoke_focus_shortcut_layer();
    }
    empty
}

/// 接线：把"打开工程时发现的缺失"交给救援面板，并接管它的全部动作。
/// T-FIX-2016042：新增"选择本地 SFZ"与"重试"两条腿（文件选择走既有的
/// `FilePicker`，重试走既有的 `collect_from_specs` 轻量重扫）。
pub fn wire_missing_sounds_dialog(
    ui: &MainWindow,
    port: Rc<UndoPort>,
    items: Vec<crate::missing_sounds::MissingSound>,
    project_path: Option<&std::path::Path>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) {
    let rows: MissingRows = Rc::new(RefCell::new(items));
    publish_missing_rows(ui, &rows);
    let ignored = missing_sounds_suppressed(project_path, &rows.borrow());
    let should_open = should_auto_open_missing_sounds(!rows.borrow().is_empty(), ignored);
    ui.set_missing_sounds_open(should_open);
    if should_open {
        ui.invoke_focus_missing_sounds_dialog();
    }
    RESCUE_SINK.with(|slot| {
        *slot.borrow_mut() = Some(RescueSink {
            port: Rc::clone(&port),
            rows: Rc::clone(&rows),
            pending: Vec::new(),
            project_path: project_path.map(std::path::Path::to_path_buf),
        });
    });

    ui.on_missing_copy_reasons({
        let weak = ui.as_weak();
        let rows = Rc::clone(&rows);
        move |index| {
            let ui = upgrade_ui!(weak);
            let Some(row) = rows
                .borrow()
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .cloned()
            else {
                let text = MissingSoundsNotice::ReasonsCopyFailed {
                    reason: "这条救援行已不存在".to_owned(),
                }
                .text_in(current_language());
                report_notice(&ui, &text, true);
                return;
            };
            let lang = current_language();
            match copy_text_to_clipboard(&missing_reasons_text(&row)) {
                Ok(()) => {
                    let text = MissingSoundsNotice::ReasonsCopied {
                        count: row.missing_samples.len(),
                    }
                    .text_in(lang);
                    report_notice(&ui, &text, false);
                }
                Err(reason) => {
                    let text = MissingSoundsNotice::ReasonsCopyFailed { reason }.text_in(lang);
                    report_notice(&ui, &text, true);
                }
            }
        }
    });

    ui.on_missing_swap_suggested({
        let weak = ui.as_weak();
        let rows = Rc::clone(&rows);
        let port = Rc::clone(&port);
        move |index, path, name| {
            let ui = upgrade_ui!(weak);
            let row = some_or_return!(
                rows.borrow()
                    .get(usize::try_from(index).unwrap_or(usize::MAX))
                    .cloned()
            );
            if !swap_track_sampler(&ui, &port, row.track_index, path.as_str(), name.as_str()) {
                return;
            }
            if resolve_missing_row(
                &ui,
                &rows,
                row.track_index,
                ui.get_missing_sounds_focused_control(),
                index,
            ) {
                report_notice(
                    &ui,
                    &MissingSoundsNotice::AllSwapped.text_in(current_language()),
                    false,
                );
            }
        }
    });

    ui.on_missing_open_pack({
        let weak = ui.as_weak();
        let rows = Rc::clone(&rows);
        move |index, pack_id, pack_name| {
            let ui = try_upgrade_ui!(weak);
            if pack_id.is_empty() {
                return;
            }
            let row = some_or_return!(
                rows.borrow()
                    .get(usize::try_from(index).unwrap_or(usize::MAX))
                    .cloned()
            );
            remember_pending_bind(row.track_index, pack_id.as_str(), pack_name.as_str());
            let status = MissingSoundsOpenStatus::PackNotDownloaded {
                pack_name: pack_name.to_string(),
                track_name: row.track_name.clone(),
            }
            .text_in(current_language());
            open_library_for(&ui, pack_id.as_str(), status.as_str());
        }
    });

    ui.on_missing_download_original({
        let weak = ui.as_weak();
        let rows = Rc::clone(&rows);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            let row = some_or_return!(
                rows.borrow()
                    .get(usize::try_from(index).unwrap_or(usize::MAX))
                    .cloned()
            );
            let Some(pack_id) = row.pack_id.clone() else {
                report_notice(
                    &ui,
                    &MissingSoundsNotice::NotInCatalog.text_in(current_language()),
                    true,
                );
                return;
            };
            let name = row.pack_name.clone().unwrap_or_else(|| pack_id.clone());
            remember_pending_bind(row.track_index, pack_id.as_str(), name.as_str());
            let status = MissingSoundsOpenStatus::OriginalPack {
                name,
                track_name: row.track_name.clone(),
            }
            .text_in(current_language());
            open_library_for(&ui, pack_id.as_str(), status.as_str());
        }
    });

    ui.on_missing_browse_library({
        let weak = ui.as_weak();
        let rows = Rc::clone(&rows);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            if rows
                .borrow()
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .is_none()
            {
                return;
            }
            open_library_for_browse(&ui);
        }
    });

    ui.on_missing_pick_local_sfz({
        let weak = ui.as_weak();
        let rows = Rc::clone(&rows);
        let port = Rc::clone(&port);
        let picker = Rc::clone(&picker);
        move |index| {
            let ui = upgrade_ui!(weak);
            let row = some_or_return!(
                rows.borrow()
                    .get(usize::try_from(index).unwrap_or(usize::MAX))
                    .cloned()
            );
            let request = crate::file_picker::sfz_open_request();
            let picked = some_or_return!(picker.choose_open(&request));
            let picked = picked.to_string_lossy().into_owned();
            if let Err(reject) =
                crate::missing_sounds::validate_local_sfz(std::path::Path::new(&picked))
            {
                let lang = current_language();
                report_notice(
                    &ui,
                    &MissingSoundsNotice::LocalPickInvalid {
                        name: missing_file_label(picked.as_str()),
                        reason: reject.reason_in(lang),
                    }
                    .text_in(lang),
                    true,
                );
                return;
            }
            if !commit_sampler_binding(
                &ui,
                &port,
                row.track_index,
                Some(picked.as_str()),
                "pick local sfz for missing sound",
            ) {
                // 提交错已由 commit 侧报出；这里只补"选的就是原来那条路径"的情形。
                let same = track_id_at(&ui, row.track_index)
                    .and_then(|track_id| authoritative_sampler(&port, &track_id))
                    .is_some_and(|old| {
                        old.is_some_and(|binding| {
                            binding.path
                                == crate::samples::normalize_sampler_path_for_storage(
                                    picked.as_str(),
                                )
                        })
                    });
                if same {
                    report_notice(
                        &ui,
                        &MissingSoundsNotice::LocalPickSamePath {
                            name: missing_file_label(picked.as_str()),
                        }
                        .text_in(current_language()),
                        true,
                    );
                }
                return;
            }
            if resolve_missing_row(
                &ui,
                &rows,
                row.track_index,
                ui.get_missing_sounds_focused_control(),
                index,
            ) {
                report_notice(
                    &ui,
                    &MissingSoundsNotice::AllSwapped.text_in(current_language()),
                    false,
                );
            } else {
                report_notice(
                    &ui,
                    &MissingSoundsNotice::SwappedOne {
                        name: missing_file_label(picked.as_str()),
                    }
                    .text_in(current_language()),
                    false,
                );
            }
        }
    });

    ui.on_missing_retry({
        let weak = ui.as_weak();
        move |index| {
            let ui = upgrade_ui!(weak);
            let row = RESCUE_SINK.with(|slot| {
                slot.try_borrow()
                    .ok()
                    .and_then(|guard| guard.as_ref().map(|sink| Rc::clone(&sink.rows)))
            });
            let Some(rows) = row else {
                return;
            };
            let row = some_or_return!(
                rows.borrow()
                    .get(usize::try_from(index).unwrap_or(usize::MAX))
                    .cloned()
            );
            let project_dir = RESCUE_SINK.with(|slot| {
                slot.try_borrow().ok().and_then(|guard| {
                    guard.as_ref().and_then(|sink| {
                        sink.project_path
                            .as_deref()
                            .and_then(std::path::Path::parent)
                            .map(std::path::Path::to_path_buf)
                    })
                })
            });
            let spec = crate::missing_sounds::SamplerTrackSpec {
                track_index: row.track_index,
                track_name: row.track_name.clone(),
                sampler_path: row.path.clone(),
                embedded: None,
            };
            let weak_retry = ui.as_weak();
            let retry_track = row.track_name.clone();
            // 磁盘重扫放后台线程做；只把 `Send` 的结果带回 UI 线程再合入
            // （`MissingRows` 是 `Rc`，不能跨线程搬）。
            let spawn_result = std::thread::Builder::new()
                .name("yeban-missing-sounds-retry".to_owned())
                .spawn(move || {
                    let refreshed =
                        crate::missing_sounds::collect_from_specs(&[spec], project_dir.as_deref());
                    let _ = weak_retry.upgrade_in_event_loop(move |ui| {
                        let rows = RESCUE_SINK.with(|slot| {
                            slot.try_borrow()
                                .ok()
                                .and_then(|guard| guard.as_ref().map(|sink| Rc::clone(&sink.rows)))
                        });
                        let Some(rows) = rows else {
                            return;
                        };
                        // 期间行已被换走/删掉 ⇒ 这次重试的结果已过期，直接丢弃。
                        if !rows
                            .borrow()
                            .iter()
                            .any(|item| item.track_index == row.track_index)
                        {
                            return;
                        }
                        match refreshed.into_iter().next() {
                            None => {
                                let _ = resolve_missing_row(
                                    &ui,
                                    &rows,
                                    row.track_index,
                                    ui.get_missing_sounds_focused_control(),
                                    index,
                                );
                                report_notice(
                                    &ui,
                                    &MissingSoundsNotice::RetryResolved {
                                        track_name: row.track_name,
                                    }
                                    .text_in(current_language()),
                                    false,
                                );
                            }
                            Some(item) => {
                                if let Some(slot) = rows
                                    .borrow_mut()
                                    .iter_mut()
                                    .find(|slot| slot.track_index == row.track_index)
                                {
                                    *slot = item;
                                }
                                publish_missing_rows(&ui, &rows);
                                report_notice(
                                    &ui,
                                    &MissingSoundsNotice::RetryStillMissing {
                                        track_name: row.track_name,
                                    }
                                    .text_in(current_language()),
                                    true,
                                );
                            }
                        }
                    });
                });
            if let Err(error) = spawn_result {
                eprintln!("missing-sounds retry thread spawn failed: {error}");
                report_notice(
                    &ui,
                    &format!(
                        "{} ({error})",
                        MissingSoundsNotice::RetryStillMissing {
                            track_name: retry_track,
                        }
                        .text_in(current_language())
                    ),
                    true,
                );
            }
        }
    });

    ui.on_missing_dismiss({
        let weak = ui.as_weak();
        move || {
            let ui = try_upgrade_ui!(weak);
            let (project_path, items) = rescue_sink_snapshot();
            suppress_missing_sounds_for_session(project_path.as_deref(), &items);
            if let Some(path) = project_path.as_deref() {
                crate::settings::ignore_missing_sounds_for_project_async(path);
                report_notice(
                    &ui,
                    &MissingSoundsNotice::IgnoredForProject.text_in(current_language()),
                    false,
                );
            } else {
                report_notice(
                    &ui,
                    &MissingSoundsNotice::IgnoredForSessionOnly.text_in(current_language()),
                    false,
                );
            }
            let was_open = ui.get_missing_sounds_open();
            ui.set_missing_sounds_open(false);
            if was_open {
                ui.invoke_focus_shortcut_layer();
            }
        }
    });

    // 「先不管」/右上 X（T-FIX-2019555）：只关窗不够——同会话重开工程
    // 会重扫再弹。记会话抑制并按缺失集合指纹持久化，集合变化才再弹。
    ui.on_missing_close({
        let weak = ui.as_weak();
        move || {
            let ui = try_upgrade_ui!(weak);
            let (project_path, items) = rescue_sink_snapshot();
            suppress_missing_sounds_for_session(project_path.as_deref(), &items);
            if let Some(path) = project_path.as_deref() {
                let fingerprint = crate::missing_sounds::missing_set_fingerprint(&items);
                crate::settings::defer_missing_sounds_for_project_async(path, &fingerprint);
            }
            let was_open = ui.get_missing_sounds_open();
            ui.set_missing_sounds_open(false);
            if was_open {
                ui.invoke_focus_shortcut_layer();
            }
        }
    });
}

#[derive(Clone, Debug)]
pub(super) struct AraRowState {
    pub(super) id: String,
    pub(super) factory: String,
    pub(super) state: String,
    pub(super) detail: String,
}

pub(super) enum AraRenderMessage {
    Done {
        generation: u64,
        id: String,
        session: yeban_plugin_host::AraSession,
        summary: crate::plugin_panel::AraRenderSummary,
    },
    Failed {
        generation: u64,
        id: String,
        session: yeban_plugin_host::AraSession,
        error: String,
    },
}

impl AraRenderMessage {
    /// 发起渲染时的工程代际（T-FIX-349）。换工程后旧代际的消息一律作废。
    pub(super) fn generation(&self) -> u64 {
        match self {
            Self::Done { generation, .. } | Self::Failed { generation, .. } => *generation,
        }
    }
}

/// T-FIX-352：后台绑定腿交回 UI 线程的结果（会话单主持有，`Send`）。
pub(super) enum AraBindMessage {
    Done {
        generation: u64,
        id: String,
        session: Box<yeban_plugin_host::AraSession>,
        bytes: u64,
        summary: crate::plugin_panel::AraSummary,
    },
    Failed {
        generation: u64,
        error: String,
    },
    Cancelled {
        generation: u64,
    },
}

#[derive(Default)]
pub(super) struct PluginPanelState {
    /// ⭐ 工程代际（T-FIX-349）：打开 / 新建工程时 +1；ARA 会话与在飞渲染都绑定
    pub(super) generation: u64,
    pub(super) rows: Vec<crate::plugin_panel::PluginRow>,
    pub(super) selected: Option<usize>,
    /// ⭐ 后台装载插件的跨线程状态（T-FIX-340）：面板只持有一份 `Arc` 句柄；
    pub(super) load: PluginLoadState,
    pub(super) scan_rx: Option<std::sync::mpsc::Receiver<crate::plugin_panel::ScanReport>>,
    pub(super) ara: crate::plugin_panel::AraRegistry,
    pub(super) ara_rows: Vec<AraRowState>,
    pub(super) selected_ara: Option<usize>,
    pub(super) render_rx: Option<std::sync::mpsc::Receiver<AraRenderMessage>>,
    /// T-FIX-352：在飞绑定的回传通道与取消闸。
    pub(super) bind_rx: Option<std::sync::mpsc::Receiver<AraBindMessage>>,
    pub(super) bind_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// T-FIX-2016392：最近一次扫描汇总；切语言时重算状态行（否则状态行仍显示旧语言）。
    pub(super) last_scan: Option<crate::plugin_panel::ScanReport>,
}

thread_local! {
    /// 本线程最后一个插件 / ARA 面板状态（生产单窗口；判据每线程一个）。
    pub(super) static PLUGIN_PANEL_STATE: RefCell<Option<Rc<RefCell<PluginPanelState>>>> =
        const { RefCell::new(None) };
}

/// Debug fixture for the live callback matrix. Uses the same channel and cancel
#[cfg(debug_assertions)]
#[doc(hidden)]
pub struct AraBindCallbackProbe {
    pub(super) tx: std::sync::mpsc::Sender<AraBindMessage>,
    pub(super) state: Rc<RefCell<PluginPanelState>>,
    pub(super) previous: Option<Rc<RefCell<PluginPanelState>>>,
}

/// 通道发送的降级形态：接收端已 drop 时只记诊断日志并回 `false`，绝不 panic
/// （T-FIX-2019682 F2）。成功回 `true`。
#[cfg(debug_assertions)]
fn send_or_log<T>(tx: &std::sync::mpsc::Sender<T>, message: T, what: &str) -> bool {
    match tx.send(message) {
        Ok(()) => true,
        Err(_) => {
            eprintln!("yeban: {what} 通道接收端已关闭，消息丢弃（诊断）");
            false
        }
    }
}

#[cfg(debug_assertions)]
impl AraBindCallbackProbe {
    /// Install a pending bind in the current UI thread.
    #[must_use]
    pub fn install() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let state = Rc::new(RefCell::new(PluginPanelState {
            bind_rx: Some(rx),
            ..PluginPanelState::default()
        }));
        let previous = PLUGIN_PANEL_STATE.with(|slot| slot.replace(Some(Rc::clone(&state))));
        Self {
            tx,
            state,
            previous,
        }
    }

    /// Read the same cancellation flag that a binding worker observes.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.state
            .borrow()
            .bind_cancel
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Queue a worker failure for the real drain callback.
    pub fn fail(&self, error: &str) {
        // 接收端可能已随面板状态被替换 / 释放：只记诊断，不 panic（T-FIX-2019682 F2）。
        send_or_log(
            &self.tx,
            AraBindMessage::Failed {
                generation: self.state.borrow().generation,
                error: error.to_owned(),
            },
            "ara-bind-failure",
        );
    }
}

#[cfg(debug_assertions)]
impl Drop for AraBindCallbackProbe {
    fn drop(&mut self) {
        PLUGIN_PANEL_STATE.with(|slot| slot.replace(self.previous.take()));
    }
}

/// ⭐ **工程边界：作废全部 ARA 会话**（T-FIX-349）。
pub fn reset_plugin_panel_for_project_switch(ui: &MainWindow) {
    let state = some_or_return!(PLUGIN_PANEL_STATE.with(|slot| slot.borrow().clone()));
    {
        let mut state_borrow = state.borrow_mut();
        state_borrow.generation = state_borrow.generation.wrapping_add(1);
        state_borrow.ara.clear();
        state_borrow.ara_rows.clear();
        state_borrow.selected_ara = None;
        state_borrow.render_rx = None;
        state_borrow.bind_rx = None;
        state_borrow
            .bind_cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
        state_borrow.load.note_project_switched();
    }
    let empty: Vec<crate::ui::AraRowData> = Vec::new();
    ui.set_ara_rows(ModelRc::new(VecModel::from(empty)));
    ui.set_ara_selected_row(-1);
    ui.set_ara_status("".into());
    ui.set_ara_query_result("".into());
    ui.set_ara_result("".into());
    ui.set_ara_progress(0.0);
}

pub(super) fn plugin_ui_rows(
    rows: &[crate::plugin_panel::PluginRow],
    lang: Language,
) -> Vec<crate::ui::PluginRowData> {
    rows.iter()
        .map(|row| crate::ui::PluginRowData {
            name: row.title().into(),
            meta: row.meta_in(lang).into(),
            state: row.state_in(lang).into(),
            path: row.path.clone().into(),
            class_id: row.class_id.clone().into(),
            kind: row.kind.clone().into(),
            usable: row.usable,
            ara: row.ara,
            disabled: row.disabled,
            pending: row.pending_rescan,
        })
        .collect()
}

pub(super) fn ara_ui_rows(rows: &[AraRowState]) -> Vec<crate::ui::AraRowData> {
    rows.iter()
        .map(|row| crate::ui::AraRowData {
            id: row.id.clone().into(),
            factory: row.factory.clone().into(),
            state: row.state.clone().into(),
            detail: row.detail.clone().into(),
        })
        .collect()
}

pub(super) fn plugin_set_rows(
    ui: &MainWindow,
    state: &mut PluginPanelState,
    report: crate::plugin_panel::ScanReport,
) {
    let lang = current_language();
    let status = report.status_text_in(lang);
    let zero_hint = crate::plugin_panel::zero_result_hint_in(&report.scope, lang);
    // T-FIX-2016392：存最近一次扫描汇总，供切语言时重算状态行。
    state.last_scan = Some(report.clone());
    let previous = state
        .selected
        .and_then(|index| state.rows.get(index))
        .map(|row| (row.path.clone(), row.class_id.clone()));
    let mut rows = report.rows;
    crate::plugin_panel::prioritize_failed_rows(&mut rows);
    let first_usable = rows.iter().position(|row| row.usable && !row.disabled);
    let row_count = rows.len();
    state.rows = rows;
    let selected = previous
        .as_ref()
        .and_then(|(path, class_id)| {
            state
                .rows
                .iter()
                .position(|row| row.path == *path && row.class_id == *class_id)
        })
        .or(first_usable);
    state.selected = selected;
    ui.set_plugin_rows(ModelRc::new(VecModel::from(plugin_ui_rows(
        &state.rows,
        current_language(),
    ))));
    ui.set_plugin_selected_row(selected.map_or(-1, |index| index as i32));
    let status = match zero_hint {
        Some(hint) if row_count == 0 => format!("{status} {hint}"),
        _ => status,
    };
    ui.set_plugin_scan_status(status.into());
    if let Some(index) = selected {
        ui.set_ara_plugin_path(state.rows[index].path.clone().into());
    }
}

/// 扫描进行中的状态行（T-FIX-2016392：裁决 3424 G1 本地化；译文未经母语复核）。
fn plugin_scan_running_text(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "扫描中…（后台读取本机插件目录）"; "Scanning… (reading local plugin directories in the background)"; "Analyse… (lecture des répertoires de plug-ins locaux en arrière-plan)"; "Escaneando… (leyendo los directorios de plug-ins locales en segundo plano)"; "Escaneando… (lendo os diretórios de plug-ins locais em segundo plano)"; "スキャン中…（バックグラウンドでローカルのプラグインディレクトリを読み取り中）"; "스캔 중… (백그라운드에서 로컬 플러그인 디렉터리를 읽는 중)"; "Сканирование… (чтение локальных каталогов плагинов в фоновом режиме)"; "Scannen… (lokale Plug-in-Verzeichnisse werden im Hintergrund gelesen)")
}

/// 语言切换后重画插件列表并重写常驻说明；没有装配插件面板 ⇒ 不假装已刷新。
pub(super) fn refresh_plugin_panel_language(ui: &MainWindow) {
    // 面板没开就不重建行模型（T-FIX-2016014 切换耗时：此前每次切
    // 语言都克隆整表重投影，哪怕面板关着）；打开面板时按当前语言重建。
    if !ui.get_plugin_panel_open() {
        return;
    }
    let state = some_or_return!(PLUGIN_PANEL_STATE.with(|slot| slot.borrow().clone()));
    let lang = current_language();
    let rows = state.borrow().rows.clone();
    ui.set_plugin_rows(ModelRc::new(VecModel::from(plugin_ui_rows(&rows, lang))));
    ui.set_plugin_notice(crate::plugin_panel::plugin_registration_note_in(lang).into());
    // T-FIX-2016392：状态行也随语言重算，否则切语言后仍显示旧语言。
    // 扫描进行中时显示本地化后的进行中串；否则用存下的最近一次汇总重算。
    if state.borrow().scan_rx.is_some() {
        ui.set_plugin_scan_status(plugin_scan_running_text(lang).into());
    } else if let Some(report) = state.borrow().last_scan.clone() {
        let mut status = report.status_text_in(lang);
        if rows.is_empty()
            && let Some(hint) = crate::plugin_panel::zero_result_hint_in(&report.scope, lang)
        {
            status = format!("{status} {hint}");
        }
        ui.set_plugin_scan_status(status.into());
    }
}

/// 语言切换后重画缺声救援面板；面板没开或没有活引用 ⇒ 保持原样。
pub(super) fn refresh_missing_sounds_language(ui: &MainWindow) {
    if !ui.get_missing_sounds_open() {
        return;
    }
    let rows = RESCUE_SINK.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|guard| guard.as_ref().map(|sink| Rc::clone(&sink.rows)))
    });
    if let Some(rows) = rows {
        publish_missing_rows(ui, &rows);
    }
}

pub(super) fn plugin_target_label(ui: &MainWindow, port: Option<&UndoPort>) -> String {
    let port = some_or_return!(port, "（无活跃工程）".to_owned());
    port.with_project(|project| {
        display_track(ui, project)
            .map(|track| track.name.clone())
            .unwrap_or_else(|| "（没有选中音轨）".to_owned())
    })
    .unwrap_or_else(|| "（无活跃工程）".to_owned())
}

pub(super) fn ara_state_from_query(query: &str) -> String {
    if query.contains("分析 可用") {
        "分析可用".to_owned()
    } else if query.contains("分析 未完成") {
        "分析未完成".to_owned()
    } else {
        "已绑定".to_owned()
    }
}

/// 判据专用：把一组插件行直接写进面板状态（跳过扫描），并选中其中一行。
#[doc(hidden)]
pub fn seed_plugin_panel_rows(
    ui: &MainWindow,
    rows: Vec<crate::plugin_panel::PluginRow>,
    selected: Option<usize>,
) {
    let state = some_or_return!(PLUGIN_PANEL_STATE.with(|slot| slot.borrow().clone()));
    {
        let mut state_borrow = state.borrow_mut();
        state_borrow.rows = rows;
        state_borrow.selected = selected;
        // T-FIX-2016392：直接种行时无对应扫描汇总，清掉旧汇总，免得切语言时按旧汇总重算状态行。
        state_borrow.last_scan = None;
    }
    let rows_for_ui = state.borrow().rows.clone();
    ui.set_plugin_rows(ModelRc::new(VecModel::from(plugin_ui_rows(
        &rows_for_ui,
        current_language(),
    ))));
    if let Some(index) = selected {
        ui.set_plugin_selected_row(index as i32);
    }
}

/// 插件与 ARA 面板的唯一接线点（`main.rs::wire_callbacks` 调用）。
pub fn wire_plugin_panel(ui: &MainWindow, port: Option<Rc<UndoPort>>) -> PluginLoadState {
    let weak = ui.as_weak();
    let state = Rc::new(RefCell::new(PluginPanelState::default()));
    PLUGIN_PANEL_STATE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&state)));
    let load_state = PluginLoadState::default();
    state.borrow_mut().load = load_state.clone();

    ui.on_open_plugin_panel({
        let weak = weak.clone();
        let port = port.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            close_other_overlay_panels(&ui, OverlayPanel::PluginPanel);
            ui.set_plugin_panel_open(true);
            ui.invoke_focus_plugin_panel_dialog();
            {
                let rows = state.borrow().rows.clone();
                ui.set_plugin_rows(ModelRc::new(VecModel::from(plugin_ui_rows(
                    &rows,
                    current_language(),
                ))));
            }
            ui.set_plugin_target_label(plugin_target_label(&ui, port.as_deref()).into());
            ui.set_plugin_error("".into());
            ui.set_plugin_notice(
                crate::plugin_panel::plugin_registration_note_in(current_language()).into(),
            );
            if ui.get_ara_out_path().is_empty() {
                ui.set_ara_out_path(
                    std::env::temp_dir()
                        .join("yeban-ara-render.wav")
                        .to_string_lossy()
                        .to_string()
                        .into(),
                );
            }
            let state_borrow = state.borrow();
            if let Some(index) = state_borrow.selected
                && let Some(row) = state_borrow.rows.get(index)
            {
                ui.set_ara_plugin_path(row.path.clone().into());
            }
        }
    });

    on_ui!(ui, on_plugin_close, weak, move || {
        if let Some(ui) = weak.upgrade() {
            let was_open = ui.get_plugin_panel_open();
            ui.set_plugin_panel_open(false);
            if was_open {
                ui.invoke_focus_shortcut_layer();
            }
        }
    });

    ui.on_plugin_scan({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            if state.borrow().scan_rx.is_some() {
                ui.set_plugin_scan_status(
                    crate::l9!(current_language() => "扫描尚未结束…"; "Scan not finished yet…"; "Analyse pas encore terminée…"; "El escaneo aún no ha terminado…"; "A verificação ainda não terminou…"; "スキャンはまだ終わっていません…"; "스캔이 아직 끝나지 않았습니다…"; "Сканирование ещё не завершено…"; "Scan noch nicht beendet…")
                        .into(),
                );
                return;
            }
            let paths = ui.get_plugin_scan_paths().to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            state.borrow_mut().scan_rx = Some(rx);
            ui.set_plugin_scan_status(plugin_scan_running_text(current_language()).into());
            ui.set_plugin_error("".into());
            let worker_weak = weak.clone();
            std::thread::spawn(move || {
                let report = crate::plugin_panel::scan(&paths);
                let _ = tx.send(report);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_plugin_scan_drain_requested();
                });
            });
        }
    });

    ui.on_plugin_scan_drain_requested({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            let received = {
                let mut state = state.borrow_mut();
                let rx = some_or_return!(state.scan_rx.as_ref());
                match rx.try_recv() {
                    Ok(report) => {
                        state.scan_rx = None;
                        Some(Ok(report))
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        state.scan_rx = None;
                        Some(Err(()))
                    }
                }
            };
            match received {
                Some(Ok(report)) => {
                    plugin_set_rows(&ui, &mut state.borrow_mut(), report);
                }
                Some(Err(())) => {
                    ui.set_plugin_scan_status(
                        crate::tr!("扫描线程异常结束；没有结果可显示").into(),
                    );
                }
                None => {}
            }
        }
    });

    ui.on_plugin_select({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move |index: i32| {
            let ui = try_upgrade_ui!(weak);
            let index = ok_or_return!(usize::try_from(index));
            let state_borrow = state.borrow();
            let Some(row) = state_borrow.rows.get(index) else {
                return;
            };
            if row.disabled || row.pending_rescan || !row.usable {
                let reason = if row.disabled {
                    crate::tr!("该插件已禁用，不能选中或装载；先点「启用」再重扫").to_owned()
                } else if row.pending_rescan {
                    crate::tr!("该插件仍在扫描中，请等待结果").to_owned()
                } else {
                    crate::trf!("该插件不可用，不能选中或装载：{}", row.state())
                };
                let path = row.path.clone();
                drop(state_borrow);
                ui.set_plugin_notice(crate::trf!("未切换选中插件（{}）：{}", path, reason).into());
                ui.set_plugin_error(reason.into());
                return;
            }
            let path = row.path.clone();
            let title = row.title();
            drop(state_borrow);
            state.borrow_mut().selected = Some(index);
            ui.set_plugin_selected_row(index as i32);
            ui.set_ara_plugin_path(path.into());
            ui.set_plugin_error("".into());
            ui.set_plugin_notice(crate::trf!("已选中: {}", title).into());
        }
    });

    ui.on_plugin_toggle_disabled({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move |index| {
            let ui = try_upgrade_ui!(weak);
            let Some(row) = state
                .borrow()
                .rows
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .cloned()
            else {
                ui.set_plugin_error(crate::tr!("没有选中可切换的插件行").into());
                return;
            };
            let entry = crate::settings::PluginStatusEntry {
                path: row.path.clone(),
                class_id: row.class_id.clone(),
                class_name: row.class_name.clone(),
                vendor: row.vendor.clone(),
                kind: row.kind.clone(),
                disabled: !row.disabled,
            };
            let want_disabled = !row.disabled;
            if !crate::settings::set_plugin_disabled_async(&entry, want_disabled) {
                ui.set_plugin_error(
                    crate::tr!("插件禁用表写回设置失败：本次会话仍生效，但下次启动可能恢复旧状态")
                        .into(),
                );
            } else {
                ui.set_plugin_error("".into());
            }
            {
                let mut state = state.borrow_mut();
                if let Some(row) = state
                    .rows
                    .get_mut(usize::try_from(index).unwrap_or(usize::MAX))
                {
                    row.apply_toggle(want_disabled);
                }
                ui.set_plugin_rows(ModelRc::new(VecModel::from(plugin_ui_rows(
                    &state.rows,
                    current_language(),
                ))));
                ui.set_plugin_selected_row(index);
            }
            ui.invoke_plugin_scan();
        }
    });

    ui.on_plugin_load({
        let weak = weak.clone();
        let port = port.clone();
        let state = Rc::clone(&state);
        let load_state = load_state.clone();
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = port.as_deref() else {
                ui.set_plugin_error("没有撤销会话，插件装载未提交".into());
                return;
            };
            let row = {
                let state_borrow = state.borrow();
                state_borrow
                    .selected
                    .and_then(|index| state_borrow.rows.get(index))
                    .cloned()
            };
            let Some(row) = row else {
                ui.set_plugin_error("请先选择一个可用的插件".into());
                return;
            };
            if !row.usable {
                ui.set_plugin_error(
                    format!(
                        "{}: {}",
                        crate::l9!(current_language() => "插件不可用，拒绝装载"; "Plugin unavailable, load refused"; "Plug-in indisponible, chargement refusé"; "Plug-in no disponible, carga rechazada"; "Plug-in indisponível, carregamento recusado"; "プラグインは利用できません。ロードを拒否しました"; "플러그인을 사용할 수 없어 로드를 거부했습니다"; "Плагин недоступен, загрузка отклонена"; "Plug-in nicht verfügbar, Laden abgelehnt"),
                        row.state()
                    )
                    .into(),
                );
                return;
            }
            let Some(track_info) = port.with_project(|project| {
                let track = display_track(&ui, project)?;
                Some((track.id, track.name.clone(), track.devices.len()))
            }) else {
                ui.set_plugin_error("没有活跃工程，插件装载未提交".into());
                return;
            };
            let Some((track_id, track_name, slot_index)) = track_info else {
                ui.set_plugin_error("当前没有可装载的轨道".into());
                return;
            };
            let Some(epoch) = load_state.begin(track_id, slot_index, track_name) else {
                ui.set_plugin_error(PluginLoadText::Busy.text_in(current_language()).into());
                return;
            };
            ui.set_plugin_error("".into());
            ui.set_plugin_notice(PluginLoadText::Loading.text_in(current_language()).into());
            ui.set_plugin_loading(true);
            let jsfx_path = ui.get_plugin_jsfx_path().to_string();
            let extra_roots =
                crate::plugin_panel::parse_extra_scan_paths(&ui.get_plugin_scan_paths());
            let path = row.path.clone();
            let class_name = row.class_name.clone();
            let kind = row.kind.clone();
            let worker_state = load_state.clone();
            let worker_weak = weak.clone();
            let handle = std::thread::spawn(move || {
                let outcome = if jsfx_path.trim().is_empty() {
                    match crate::plugin_panel::load_device_with_extra_roots(
                        &path,
                        Some(class_name.as_str()),
                        &kind,
                        &extra_roots,
                    ) {
                        Ok(device) => PluginLoadOutcome::Loaded(device),
                        Err(error) => PluginLoadOutcome::Failed(error),
                    }
                } else {
                    match crate::plugin_panel::load_device_with_jsfx_and_extra_roots(
                        &path,
                        Some(class_name.as_str()),
                        &kind,
                        &jsfx_path,
                        &extra_roots,
                    ) {
                        Ok(device) => PluginLoadOutcome::Loaded(device),
                        Err(error) => PluginLoadOutcome::Failed(error),
                    }
                };
                let outcome = if worker_state.cancel_requested() {
                    PluginLoadOutcome::Cancelled
                } else {
                    outcome
                };
                worker_state.finish(epoch, outcome);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_plugin_load_drain_requested();
                });
            });
            load_state.set_worker(handle);
            let watchdog_state = load_state.clone();
            let watchdog_weak = weak.clone();
            let timeout = load_state.timeout();
            std::thread::spawn(move || {
                std::thread::sleep(timeout);
                if watchdog_state.finish(
                    epoch,
                    PluginLoadOutcome::TimedOut {
                        seconds: timeout.as_secs().max(1),
                    },
                ) {
                    let _ = watchdog_weak.upgrade_in_event_loop(|ui| {
                        ui.invoke_plugin_load_drain_requested();
                    });
                }
            });
        }
    });

    ui.on_plugin_load_drain_requested({
        let weak = weak.clone();
        let port = port.clone();
        let load_state = load_state.clone();
        move || {
            let ui = try_upgrade_ui!(weak);
            apply_pending_plugin_load(&ui, &load_state, port.as_deref());
        }
    });

    ui.on_cancel_plugin_load({
        let weak = weak.clone();
        let load_state = load_state.clone();
        move || {
            load_state.request_cancel();
            if let Some(ui) = weak.upgrade() {
                ui.set_plugin_notice(
                    PluginLoadText::Cancelling
                        .text_in(current_language())
                        .into(),
                );
            }
        }
    });

    ui.on_ara_select({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move |index: i32| {
            let ui = try_upgrade_ui!(weak);
            let index = ok_or_return!(usize::try_from(index));
            let state_borrow = state.borrow();
            let row = some_or_return!(state_borrow.ara_rows.get(index));
            ui.set_ara_selected_row(index as i32);
            ui.set_ara_status(format!("已选中会话 {}", row.id).into());
            ui.set_ara_result(row.detail.clone().into());
        }
    });

    ui.on_ara_bind({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            let plugin_path = ui.get_ara_plugin_path().to_string();
            let wav_path = ui.get_ara_wav_path().to_string();
            if plugin_path.trim().is_empty() {
                ui.set_ara_status("`pluginPath` 是必填实参".into());
                return;
            }
            if wav_path.trim().is_empty() {
                ui.set_ara_status("`wavPath` 是必填实参".into());
                return;
            }
            let tempo = match crate::plugin_panel::parse_tempo(ui.get_ara_tempo().as_str()) {
                Ok(value) => value,
                Err(error) => {
                    ui.set_ara_status(error.into());
                    return;
                }
            };
            let loops = match crate::plugin_panel::parse_loop_iterations(ui.get_ara_loop().as_str())
            {
                Ok(value) => value,
                Err(error) => {
                    ui.set_ara_status(error.into());
                    return;
                }
            };
            if state.borrow().bind_rx.is_some() {
                ui.set_ara_status("ARA 绑定尚未结束…（可取消后重试）".into());
                return;
            }
            let active_bytes = state.borrow().ara.active_bytes();
            let muted = ui.get_ara_muted();
            let generation = state.borrow().generation;
            let start_id = state.borrow().ara.next_id_value();
            let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::channel();
            {
                let mut state_borrow = state.borrow_mut();
                state_borrow.bind_rx = Some(rx);
                state_borrow.bind_cancel = cancel.clone();
            }
            ui.set_ara_progress(0.05);
            ui.set_ara_status("ARA 绑定中…（后台线程，可取消）".into());
            ui.set_ara_result("".into());
            let worker_weak = weak.clone();
            std::thread::spawn(move || {
                let message = if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    AraBindMessage::Cancelled { generation }
                } else if let Err(error) = crate::plugin_panel::ara_bind_preflight(
                    std::path::Path::new(&wav_path),
                    active_bytes,
                ) {
                    AraBindMessage::Failed { generation, error }
                } else {
                    let mut worker_registry =
                        crate::plugin_panel::AraRegistry::with_next_id(start_id);
                    match worker_registry.bind(
                        plugin_path.as_str(),
                        None,
                        wav_path.as_str(),
                        tempo,
                        loops,
                        muted,
                    ) {
                        Ok(summary) => {
                            let id = summary.id.clone();
                            let bytes = worker_registry.active_bytes();
                            match worker_registry.take(&id) {
                                Some(session) => AraBindMessage::Done {
                                    generation,
                                    id,
                                    session: Box::new(session),
                                    bytes,
                                    summary,
                                },
                                None => AraBindMessage::Failed {
                                    generation,
                                    error: format!("预备会话 `{id}` 不在临时 registry 中"),
                                },
                            }
                        }
                        Err(error) => AraBindMessage::Failed { generation, error },
                    }
                };
                let _ = tx.send(message);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_ara_bind_drain_requested();
                });
            });
        }
    });

    ui.on_ara_query({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            let id = {
                let state_borrow = state.borrow();
                state_borrow
                    .selected_ara
                    .and_then(|index| state_borrow.ara_rows.get(index))
                    .map(|row| row.id.clone())
            };
            let Some(id) = id else {
                ui.set_ara_status("请先选择一个 ARA 会话".into());
                return;
            };
            let query = {
                let state_borrow = state.borrow();
                match state_borrow.ara.query(&id) {
                    Ok(query) => query,
                    Err(error) => {
                        ui.set_ara_status(error.into());
                        ui.set_ara_result("".into());
                        return;
                    }
                }
            };
            let mut state_borrow = state.borrow_mut();
            let new_state = ara_state_from_query(&query);
            if let Some(index) = state_borrow.selected_ara
                && let Some(row) = state_borrow.ara_rows.get_mut(index)
            {
                row.state = new_state;
                row.detail = query.clone();
            }
            ui.set_ara_rows(ModelRc::new(VecModel::from(ara_ui_rows(
                &state_borrow.ara_rows,
            ))));
            ui.set_ara_status("查询完成".into());
            ui.set_ara_query_result(query.into());
        }
    });

    ui.on_ara_render({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            if state.borrow().render_rx.is_some() {
                ui.set_ara_status("ARA 渲染尚未结束…".into());
                return;
            }
            let (id, session) = {
                let mut state_borrow = state.borrow_mut();
                let Some(index) = state_borrow.selected_ara else {
                    ui.set_ara_status("请先选择一个 ARA 会话".into());
                    return;
                };
                let Some(row) = state_borrow.ara_rows.get(index) else {
                    ui.set_ara_status("请先选择一个 ARA 会话".into());
                    return;
                };
                let id = row.id.clone();
                match state_borrow.ara.take(&id) {
                    Some(session) => (id, session),
                    None => {
                        ui.set_ara_status(format!("没有 ARA 会话 `{id}`").into());
                        return;
                    }
                }
            };
            let block_frames =
                match crate::plugin_panel::parse_block_frames(ui.get_ara_block_frames().as_str()) {
                    Ok(value) => value,
                    Err(error) => {
                        let mut state_borrow = state.borrow_mut();
                        state_borrow.ara.restore(id, session);
                        ui.set_ara_status(error.into());
                        return;
                    }
                };
            let out_path = ui.get_ara_out_path().to_string();
            if out_path.trim().is_empty() {
                let mut state_borrow = state.borrow_mut();
                state_borrow.ara.restore(id, session);
                ui.set_ara_status("`outPath` 是必填实参".into());
                return;
            }
            let generation = state.borrow().generation;
            let (tx, rx) = std::sync::mpsc::channel();
            state.borrow_mut().render_rx = Some(rx);
            ui.set_ara_progress(0.05);
            ui.set_ara_status("ARA 渲染中…（后台线程）".into());
            ui.set_ara_result("".into());
            let worker_weak = weak.clone();
            let id_for_worker = id.clone();
            std::thread::spawn(move || {
                let mut session = session;
                let message = match crate::plugin_panel::render_taken(
                    &mut session,
                    &id_for_worker,
                    &out_path,
                    block_frames,
                ) {
                    Ok(summary) => AraRenderMessage::Done {
                        generation,
                        id: id_for_worker,
                        session,
                        summary,
                    },
                    Err(error) => AraRenderMessage::Failed {
                        generation,
                        id: id_for_worker,
                        session,
                        error,
                    },
                };
                let _ = tx.send(message);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_ara_render_drain_requested();
                });
            });
        }
    });

    ui.on_ara_render_drain_requested({
        let weak = weak.clone();
        let state = Rc::clone(&state);
        move || {
            let ui = try_upgrade_ui!(weak);
            let message = {
                let mut state_borrow = state.borrow_mut();
                let rx = some_or_return!(state_borrow.render_rx.as_ref());
                match rx.try_recv() {
                    Ok(message) => {
                        state_borrow.render_rx = None;
                        Some(Ok(message))
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => None,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        state_borrow.render_rx = None;
                        Some(Err(()))
                    }
                }
            };
            if let Some(Ok(message)) = &message
                && message.generation() != state.borrow().generation
            {
                return;
            }
            match message {
                Some(Ok(AraRenderMessage::Done {
                    id,
                    session,
                    summary,
                    ..
                })) => {
                    let mut state_borrow = state.borrow_mut();
                    state_borrow.ara.restore(id, session);
                    if let Some(index) = state_borrow.selected_ara
                        && let Some(row) = state_borrow.ara_rows.get_mut(index)
                    {
                        row.state = "渲染完成".to_owned();
                        row.detail = format!(
                            "{} · {} 帧 · {} 字节 · 峰值 {:.4} · 非零 {} 帧",
                            summary.out_path,
                            summary.frames,
                            summary.bytes,
                            summary.peak,
                            summary.nonzero_frames
                        );
                    }
                    ui.set_ara_rows(ModelRc::new(VecModel::from(ara_ui_rows(
                        &state_borrow.ara_rows,
                    ))));
                    ui.set_ara_progress(1.0);
                    ui.set_ara_status(format!("渲染完成：{}", summary.out_path).into());
                    ui.set_ara_result(
                        format!(
                            "{} · {} 帧 · {} 字节 · 峰值 {:.4} · 非零 {} 帧 · blob {} 字节 / {}",
                            summary.out_path,
                            summary.frames,
                            summary.bytes,
                            summary.peak,
                            summary.nonzero_frames,
                            summary.blob_bytes,
                            summary.blob_sha256
                        )
                        .into(),
                    );
                }
                Some(Ok(AraRenderMessage::Failed {
                    id, session, error, ..
                })) => {
                    let mut state_borrow = state.borrow_mut();
                    state_borrow.ara.restore(id, session);
                    if let Some(index) = state_borrow.selected_ara
                        && let Some(row) = state_borrow.ara_rows.get_mut(index)
                    {
                        row.state = "渲染失败".to_owned();
                    }
                    ui.set_ara_rows(ModelRc::new(VecModel::from(ara_ui_rows(
                        &state_borrow.ara_rows,
                    ))));
                    ui.set_ara_progress(0.0);
                    ui.set_ara_status(error.into());
                }
                Some(Err(())) => {
                    ui.set_ara_progress(0.0);
                    ui.set_ara_status("ARA 渲染线程异常结束；会话未恢复".into());
                }
                None => {}
            }
        }
    });
    load_state
}

/// 窗口关闭请求的处置（T-FIX-2019430 / 审计183 F1）。
///
/// Slint 的 `CloseRequestResponse::HideWindow` 只隐藏窗口、不退出事件循环，
/// 而本应用无系统托盘，隐藏后无还原入口：clean 关闭若只返回 `HideWindow`，
/// 进程便后台常驻。故 clean 必须先走 `quit_now` 真退出，再返回 `HideWindow`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseRequestAction {
    /// 录音未完成：保持窗口显示。
    KeepShown,
    /// 有未保存改动：保持窗口显示，另开「有未保存的改动」三选确认。
    ShowUnsavedConfirm,
    /// 后台保存/导出仍在进行：先响亮披露并给出等待/取消/放弃三选，绝不静默延迟或中止。
    ShowBusyConfirm(CloseBusyKind),
    /// clean：`quit_now` 真退出后隐藏窗口。
    QuitAndHide,
}

/// 关闭窗口时仍在后台运行的任务种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CloseBusyKind {
    /// 后台保存工程（`save-in-flight`）。
    Save,
    /// 后台离线渲染/导出（WAV 或分轨）。
    Render,
}

impl CloseBusyKind {
    const fn title(self) -> &'static str {
        match self {
            Self::Save => "正在后台保存工程",
            Self::Render => "导出/渲染仍在进行",
        }
    }

    const fn detail(self) -> &'static str {
        match self {
            Self::Save => {
                "保存尚未完成。关闭窗口前请选择：等待保存完成并退出、取消保存并继续留在应用，或放弃改动并退出。"
            }
            Self::Render => {
                "渲染尚未完成，当前输出不完整或尚未产出。关闭窗口前请选择：等待导出完成并退出、取消导出并继续留在应用，或放弃输出并退出。"
            }
        }
    }

    const fn wait_label(self) -> &'static str {
        match self {
            Self::Save => "等待保存完成并退出",
            Self::Render => "等待导出完成并退出",
        }
    }

    const fn cancel_label(self) -> &'static str {
        match self {
            Self::Save => "取消保存，继续留在应用",
            Self::Render => "取消导出，继续留在应用",
        }
    }

    const fn abandon_label(self) -> &'static str {
        match self {
            Self::Save => "放弃改动并退出",
            Self::Render => "放弃输出并退出",
        }
    }
}

/// 关闭处置纯判定：录音未收尾保持窗口；后台保存/渲染优先响亮披露；
/// 否则有未保存改动才弹未保存确认，clean 才退出。
fn close_request_action(
    recording_finished: bool,
    dirty: bool,
    busy: Option<CloseBusyKind>,
) -> CloseRequestAction {
    if !recording_finished {
        CloseRequestAction::KeepShown
    } else if let Some(kind) = busy {
        CloseRequestAction::ShowBusyConfirm(kind)
    } else if dirty {
        CloseRequestAction::ShowUnsavedConfirm
    } else {
        CloseRequestAction::QuitAndHide
    }
}

/// 把三个后台在途标志归一为关闭披露种类（保存优先于渲染）。
#[must_use]
fn close_busy_kind_from_flags(
    save_in_flight: bool,
    wav_export_in_flight: bool,
    stems_export_in_flight: bool,
) -> Option<CloseBusyKind> {
    if save_in_flight {
        Some(CloseBusyKind::Save)
    } else if wav_export_in_flight || stems_export_in_flight {
        Some(CloseBusyKind::Render)
    } else {
        None
    }
}

/// 当前窗口是否还有后台保存/渲染在途（与关闭判定共用同一口径）。
#[must_use]
pub(super) fn close_busy_kind_for_ui(ui: &MainWindow) -> Option<CloseBusyKind> {
    close_busy_kind_from_flags(
        ui.get_save_in_flight(),
        wav_export_in_flight(),
        stems_export_in_flight(),
    )
}

type CloseResumeHook = Rc<dyn Fn(&MainWindow)>;

thread_local! {
    /// 窗口关闭请求正等待后台任务收尾：完成回调必须按**最新** dirty 重新判定，
    /// 不得沿用点击关闭那一刻的旧状态弹假未保存警告。
    static CLOSE_PENDING_BUSY: Cell<bool> = const { Cell::new(false) };
    static CLOSE_BUSY_KIND_SLOT: Cell<Option<CloseBusyKind>> = const { Cell::new(None) };
    /// `wire_quit_guard` 装配的收尾续跑钩子（保存/导出完成回调经
    /// [`notify_close_busy_finished`] 触发）。
    static CLOSE_RESUME_HOOK: RefCell<Option<CloseResumeHook>> =
        const { RefCell::new(None) };
}

/// 弹出后台任务关闭披露三选（文案全部走 i18n 九语词表）。
pub(super) fn show_close_busy_dialog(ui: &MainWindow, kind: CloseBusyKind) {
    ui.set_close_busy_title(crate::i18n::tr(kind.title()).into());
    ui.set_close_busy_detail(crate::i18n::tr(kind.detail()).into());
    ui.set_close_busy_wait_label(crate::i18n::tr(kind.wait_label()).into());
    ui.set_close_busy_cancel_label(crate::i18n::tr(kind.cancel_label()).into());
    ui.set_close_busy_abandon_label(crate::i18n::tr(kind.abandon_label()).into());
    CLOSE_PENDING_BUSY.with(|slot| slot.set(true));
    CLOSE_BUSY_KIND_SLOT.with(|slot| slot.set(Some(kind)));
    ui.set_close_busy_open(true);
}

/// 保存（`finish_save_entry`）或渲染导出（WAV/分轨完成回调）收尾时调用：
/// 若窗口关闭正在等待后台任务，按**最新** dirty/占用状态继续关闭流程。
pub(super) fn notify_close_busy_finished(ui: &MainWindow) {
    if !CLOSE_PENDING_BUSY.with(Cell::get) {
        return;
    }
    if let Some(kind) = close_busy_kind_for_ui(ui) {
        // 仍另一个后台任务在跑：若当前模态还开着且任务种类变了，刷新披露文案。
        if ui.get_close_busy_open() && CLOSE_BUSY_KIND_SLOT.with(Cell::get) != Some(kind) {
            show_close_busy_dialog(ui, kind);
        }
        return;
    }
    let hook = CLOSE_RESUME_HOOK.with(|slot| slot.borrow().clone());
    if let Some(hook) = hook {
        hook(ui);
    }
}

/// 装配退出保护的保存点与三选出口（详见上方模块级说明）。
pub fn wire_quit_guard(ui: &MainWindow, port: &Rc<UndoPort>) {
    let saved = Rc::new(crate::dirty_guard::SavedHead::new());
    saved.mark_saved(port.display().head);
    saved.mark_saved_fingerprint(port.fingerprint());
    saved.mark_saved_proposals_digest(Some(port.proposals_digest()));
    if let Some(snapshot) = port.project_snapshot_arc() {
        remember_saved_project(snapshot);
    }
    crate::dirty_guard::install(Rc::clone(&saved));

    let weak = ui.as_weak();

    let quit_now: Rc<dyn Fn()> = Rc::new(move || {
        wait_for_in_flight_save();
        cancel_and_wait_wav_export(); // ⭐ T-FIX-2003176：三选退出与窗口关闭也必须先取消并 join 分轨 worker；
        let _ = cancel_and_wait_stems_export();
        if let Err(err) = slint::quit_event_loop() {
            // 窗口此时已隐藏（或正要隐藏），toast 不可见：与 app-quit 分支
            // 同措辞改走日志响亮，绝不静默后台常驻。
            eprintln!("[yeban-app] [退出] 事件循环未退出：{err}");
        }
    });

    // 关闭等待后台任务收尾后的续跑：按最新 dirty / 未保存提案重新判定，
    // 保存成功的 clean 状态直接退出（不弹旧「有未保存的改动」），
    // 保存失败/取消确实仍脏时才弹真实未保存确认。
    {
        let p = Rc::clone(port);
        let exit = Rc::clone(&quit_now);
        CLOSE_PENDING_BUSY.with(|slot| slot.set(false));
        CLOSE_BUSY_KIND_SLOT.with(|slot| slot.set(None));
        CLOSE_RESUME_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |ui: &MainWindow| {
                let _ = CLOSE_BUSY_KIND_SLOT.with(|kind| kind.replace(None));
                if !CLOSE_PENDING_BUSY.with(|pending| pending.replace(false)) {
                    return;
                }
                ui.set_close_busy_open(false);
                let proposals_unsaved = arm_unsaved_guard(ui, &p);
                let dirty =
                    crate::dirty_guard::current_is_dirty(p.display().head) || proposals_unsaved;
                match close_request_action(true, dirty, None) {
                    CloseRequestAction::QuitAndHide => {
                        let _ = ui.window().hide();
                        exit();
                    }
                    CloseRequestAction::ShowUnsavedConfirm => {
                        ui.set_quit_confirm_open(true);
                    }
                    CloseRequestAction::KeepShown => {}
                    CloseRequestAction::ShowBusyConfirm(kind) => {
                        show_close_busy_dialog(ui, kind);
                    }
                }
            }));
        });
    }

    {
        let w = weak.clone();
        let exit = Rc::clone(&quit_now);
        ui.on_quit_save_and_exit(move || {
            let Some(ui) = w.upgrade() else { return };
            ui.set_save_succeeded(false);
            ui.set_save_status(slint::SharedString::new());
            reset_save_entry();
            let exit_for_cb = Rc::clone(&exit);
            register_post_save(move |ui, signal| match signal {
                SaveEntrySignal::Saved if ui.get_save_succeeded() => {
                    ui.set_quit_confirm_open(false);
                    let _ = ui.window().hide();
                    exit_for_cb();
                }
                SaveEntrySignal::Cancelled => {
                    ui.set_save_status(
                        "用户取消了先保存（当前工程一位没动，也未退出）".into(),
                    );
                }
                _ => {
                    let status = ui.get_save_status().to_string();
                    ui.set_save_status(
                        format!("{status} · 下一步：先关掉占用工程文件的程序再试，或选「直接退出（放弃改动）」").into(),
                    );
                }
            });
            ui.invoke_save_project();
        });
    }

    {
        let w = weak.clone();
        let exit = Rc::clone(&quit_now);
        ui.on_quit_discard_and_exit(move || {
            let Some(ui) = w.upgrade() else { return };
            ui.set_quit_confirm_open(false);
            if let Some(kind) = close_busy_kind_for_ui(&ui) {
                show_close_busy_dialog(&ui, kind);
                return;
            }
            let _ = ui.window().hide();
            exit();
        });
    }

    {
        let w = weak.clone();
        ui.on_quit_cancel(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_quit_confirm_open(false);
            }
        });
    }

    // 后台保存/渲染关闭三选：等待完成自动退出 / 取消任务留在应用 / 放弃并退出。
    {
        let w = weak.clone();
        ui.on_close_busy_wait(move || {
            let Some(ui) = w.upgrade() else { return };
            ui.set_close_busy_open(false);
            crate::toast::notify(
                &ui,
                crate::i18n::tr("正在等待当前任务完成，完成后将自动退出"),
                false,
            );
            ui.set_show_floating_toast(true);
            // 任务若已收尾但收尾回调尚未跑，直接续跑；否则由收尾回调触发。
            notify_close_busy_finished(&ui);
        });
    }

    {
        let w = weak.clone();
        ui.on_close_busy_cancel(move || {
            let Some(ui) = w.upgrade() else { return };
            let kind = close_busy_kind_for_ui(&ui).or_else(|| CLOSE_BUSY_KIND_SLOT.with(Cell::get));
            CLOSE_PENDING_BUSY.with(|slot| slot.set(false));
            CLOSE_BUSY_KIND_SLOT.with(|slot| slot.set(None));
            ui.set_close_busy_open(false);
            match kind {
                Some(CloseBusyKind::Save) => {
                    ui.invoke_cancel_save_project();
                    crate::toast::notify(
                        &ui,
                        crate::i18n::tr("保存已取消：没有写盘，工程改动仍未保存"),
                        false,
                    );
                }
                Some(CloseBusyKind::Render) | None => {
                    if wav_export_in_flight() {
                        ui.invoke_cancel_export_wav();
                    }
                    if stems_export_in_flight() {
                        ui.invoke_command_execute("cancel-stems-export".into());
                    }
                    crate::toast::notify(
                        &ui,
                        crate::i18n::tr(
                            "已取消导出：输出不完整或不会产出（未写入目标文件或已清理半成品）。",
                        ),
                        false,
                    );
                }
            }
            ui.set_show_floating_toast(true);
        });
    }

    {
        let w = weak.clone();
        let exit = Rc::clone(&quit_now);
        ui.on_close_busy_abandon(move || {
            let Some(ui) = w.upgrade() else { return };
            let kind = close_busy_kind_for_ui(&ui).or_else(|| CLOSE_BUSY_KIND_SLOT.with(Cell::get));
            CLOSE_PENDING_BUSY.with(|slot| slot.set(false));
            CLOSE_BUSY_KIND_SLOT.with(|slot| slot.set(None));
            ui.set_close_busy_open(false);
            if ui.get_save_in_flight() {
                ui.invoke_cancel_save_project();
            }
            if wav_export_in_flight() {
                let _ = cancel_wav_export();
            }
            if stems_export_in_flight() {
                let _ = cancel_stems_export();
            }
            eprintln!(
                "[yeban-app] [退出] 用户选择放弃{}并退出：未完成的输出不完整或不会产出",
                match kind {
                    Some(CloseBusyKind::Save) => "后台保存",
                    Some(CloseBusyKind::Render) | None => "后台渲染/导出",
                }
            );
            let _ = ui.window().hide();
            exit();
        });
    }

    {
        let w = weak.clone();
        let p = Rc::clone(port);
        let exit = Rc::clone(&quit_now);
        ui.window().on_close_requested(move || {
            // 窗口已不存在时无可保留，按 clean 真退出处理。
            let action = match w.upgrade() {
                Some(ui) => {
                    if ui.get_recovery_prompt_open() {
                        crate::toast::notify(
                            &ui,
                            crate::i18n::tr(
                                "请先在恢复草稿对话框中选择恢复或放弃草稿，再关闭窗口。",
                            ),
                            true,
                        );
                        ui.set_show_floating_toast(true);
                        CloseRequestAction::KeepShown
                    } else if ui.get_close_busy_open() {
                        // 关闭披露三选已打开：再次点关闭不叠加/不越权退出。
                        CloseRequestAction::KeepShown
                    } else {
                        let recording_finished = finish_recording_before_exit(&ui);
                        let busy = if recording_finished {
                            close_busy_kind_for_ui(&ui)
                        } else {
                            None
                        };
                        let dirty = if recording_finished && busy.is_none() {
                            let proposals_unsaved = arm_unsaved_guard(&ui, &p);
                            crate::dirty_guard::current_is_dirty(p.display().head)
                                || proposals_unsaved
                        } else {
                            false
                        };
                        let action = close_request_action(recording_finished, dirty, busy);
                        match action {
                            CloseRequestAction::ShowUnsavedConfirm => {
                                ui.set_quit_confirm_open(true);
                            }
                            CloseRequestAction::ShowBusyConfirm(kind) => {
                                show_close_busy_dialog(&ui, kind);
                            }
                            CloseRequestAction::KeepShown | CloseRequestAction::QuitAndHide => {}
                        }
                        action
                    }
                }
                None => CloseRequestAction::QuitAndHide,
            };
            match action {
                CloseRequestAction::KeepShown
                | CloseRequestAction::ShowUnsavedConfirm
                | CloseRequestAction::ShowBusyConfirm(_) => {
                    slint::CloseRequestResponse::KeepWindowShown
                }
                CloseRequestAction::QuitAndHide => {
                    exit();
                    slint::CloseRequestResponse::HideWindow
                }
            }
        });
    }
}

pub(super) fn selected_ulids_vec(ui: &MainWindow) -> Vec<String> {
    use slint::Model as _;
    ui.get_selected_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect()
}

#[cfg(test)]
mod freeze_feedback_tests {
    use super::*;
    use crate::cli::Language;

    /// 八份目标语言词表（源语言中文不在其列）。
    const LANGS: [Language; 8] = [
        Language::DeDe,
        Language::EnUs,
        Language::EsEs,
        Language::FrFr,
        Language::JaJp,
        Language::KoKr,
        Language::PtBr,
        Language::RuRu,
    ];

    /// 冻结/解冻反馈的全部 msgid（与接线处一一对应）。
    const MSGIDS: [&str; 10] = [
        "已冻结当前轨（触发烘焙 WAV）",
        "已冻结当前轨（烘焙完成）",
        "已解冻当前轨（恢复实时渲染）",
        "请先选中一条要冻结/解冻的音轨",
        "没有可切换冻结状态的工程",
        "选中的音轨不在工程里",
        "冻结失败：{}",
        "解冻失败：{}",
        "该轨已经是冻结状态：不重复烘焙，也不改工程",
        "冻结烘焙跳过：轨道「{}」未烘焙，已回退实时声源；原因：{}",
    ];

    /// 八语词表都必须给出真译文（回退等于 msgid 的条目视为缺译）。
    #[test]
    fn every_freeze_msgid_is_translated_in_all_catalogs() {
        for lang in LANGS {
            for msgid in MSGIDS {
                let text = crate::i18n::tr_in(lang, msgid);
                assert_ne!(text, msgid, "{lang:?} 缺译：{msgid}");
                assert!(!text.trim().is_empty(), "{lang:?} 空译：{msgid}");
            }
        }
    }

    /// 成功提示只在烘焙完成后发出，措辞不得提前声称 WAV 已写出。
    #[test]
    fn freeze_success_text_reflects_completed_bake() {
        for lang in LANGS {
            let text = crate::i18n::tr_in(lang, "已冻结当前轨（烘焙完成）");
            assert!(
                !text.contains("写出")
                    && !text.contains("written")
                    && !text.contains("geschrieben"),
                "{lang:?} 成功提示仍声称 WAV 已写出：{text}"
            );
        }
    }

    /// 被拒提示必须当场给出具体原因，而不是「详见日志」。
    #[test]
    fn freeze_failure_carries_the_concrete_reason() {
        let reason = "轨道已被冻结：不允许改动内容（TrackFrozen）";
        let zh = crate::i18n::trf_in(Language::ZhCn, "冻结失败：{}", &[reason.to_owned()]);
        assert!(zh.contains(reason), "中文提示必须含原因：{zh}");
        let en = crate::i18n::trf_in(Language::EnUs, "冻结失败：{}", &[reason.to_owned()]);
        assert!(en.starts_with("Freeze failed: "), "英文提示前缀：{en}");
        assert!(en.contains(reason), "英文提示必须含原因：{en}");
        let ru = crate::i18n::trf_in(Language::RuRu, "解冻失败：{}", &[reason.to_owned()]);
        assert!(ru.contains(reason), "俄文提示必须含原因：{ru}");
    }

    /// Aether 冻结判定三路：无目标 / 已冻结 / 未冻结各走各的响亮处置，
    /// 已冻结绝不落到提交等值 op 冒充新冻结（审计 549 R3）。
    #[test]
    fn freeze_bounce_decision_covers_no_track_already_frozen_and_proceed() {
        assert_eq!(freeze_bounce_decision(None), FreezeBounceDecision::NoTrack);
        assert_eq!(
            freeze_bounce_decision(Some(true)),
            FreezeBounceDecision::AlreadyFrozen
        );
        assert_eq!(
            freeze_bounce_decision(Some(false)),
            FreezeBounceDecision::Proceed
        );
    }

    /// 重复冻结不静默：八语都有一条明确说明。
    #[test]
    fn repeat_freeze_notice_is_explicit() {
        let zh = crate::i18n::tr_in(Language::ZhCn, "该轨已经是冻结状态：不重复烘焙，也不改工程");
        assert!(zh.contains("已经是冻结状态"));
        for lang in LANGS {
            let text = crate::i18n::tr_in(lang, "该轨已经是冻结状态：不重复烘焙，也不改工程");
            assert!(
                text.chars().count() > 8,
                "{lang:?} 的重复冻结提示过短：{text}"
            );
        }
    }

    /// 烘焙跳过提示必须点名轨道并带原因（两个占位都替换）。
    #[test]
    fn bake_skip_notice_names_track_and_reason() {
        let text = crate::i18n::trf_in(
            Language::ZhCn,
            "冻结烘焙跳过：轨道「{}」未烘焙，已回退实时声源；原因：{}",
            &["Drums".to_owned(), "NoAudibleContent".to_owned()],
        );
        assert!(text.contains("Drums"), "必须点名轨道：{text}");
        assert!(text.contains("NoAudibleContent"), "必须带原因：{text}");
        assert!(!text.contains("{}"), "占位必须全部替换：{text}");
    }

    /// 轨道标签：轨名优先，空名回退 ULID（避免提示里出现空白引号）。
    #[test]
    fn track_label_falls_back_to_ulid() {
        let mut project = yeban_model::samples::demo_project();
        let track_id = project
            .tracks
            .keys()
            .copied()
            .find(|id| *id != project.master_bus_track_id)
            .expect("演示工程至少一条非 master 轨");
        if let Some(track) = project.tracks.get_mut(&track_id) {
            track.name = "   ".to_owned();
        }
        assert_eq!(
            freeze_track_label(&project, track_id),
            track_id.to_canonical_string()
        );
        if let Some(track) = project.tracks.get_mut(&track_id) {
            track.name = "Drums".to_owned();
        }
        assert_eq!(freeze_track_label(&project, track_id), "Drums");
    }

    /// T-FIX-2017402 I2：走带栏调式只认 key: 身份 token；教会调式文本与
    /// 未知文本响亮拒绝（None），不得折叠或静默落 C 大调。
    #[test]
    fn transport_key_signature_accepts_only_key_tokens() {
        assert_eq!(resolve_transport_key_signature("key:none"), Some(None));
        assert_eq!(
            resolve_transport_key_signature("key:2:0"),
            Some(Some(yeban_model::KeySignature {
                sharps_flats: 2,
                is_minor: false,
            }))
        );
        assert_eq!(
            resolve_transport_key_signature("key:-3:1"),
            Some(Some(yeban_model::KeySignature {
                sharps_flats: -3,
                is_minor: true,
            }))
        );
        for text in ["D dorian", "C major", "A minor", "nonsense", "", "key:9:0"] {
            assert_eq!(
                resolve_transport_key_signature(text),
                None,
                "非 key: token 必须响亮拒绝：{text:?}"
            );
        }
    }
}

#[cfg(test)]
mod close_request_tests {
    use super::*;

    /// T-FIX-2019430（审计183 F1）：clean 关闭必须走 quit 路径真退出，
    /// 只返回 HideWindow 会让无托盘的进程后台常驻。
    #[test]
    fn clean_close_request_quits_and_hides() {
        assert_eq!(
            close_request_action(true, false, None),
            CloseRequestAction::QuitAndHide
        );
    }

    /// 录音未完成保持窗口；无后台任务且脏才弹真实未保存确认。
    #[test]
    fn unfinished_recording_or_dirty_close_keeps_window_shown() {
        assert_eq!(
            close_request_action(false, false, None),
            CloseRequestAction::KeepShown
        );
        assert_eq!(
            close_request_action(false, true, None),
            CloseRequestAction::KeepShown
        );
        assert_eq!(
            close_request_action(true, true, None),
            CloseRequestAction::ShowUnsavedConfirm
        );
    }

    /// 保存/渲染在途时关闭优先走后台任务披露三选，绝不直接退出或弹旧脏警告。
    #[test]
    fn busy_close_requests_disclose_busy_dialog_before_quit_or_dirty_warning() {
        for dirty in [false, true] {
            assert_eq!(
                close_request_action(true, dirty, Some(CloseBusyKind::Save)),
                CloseRequestAction::ShowBusyConfirm(CloseBusyKind::Save)
            );
            assert_eq!(
                close_request_action(true, dirty, Some(CloseBusyKind::Render)),
                CloseRequestAction::ShowBusyConfirm(CloseBusyKind::Render)
            );
        }
        // 录音尚未收尾时仍先走录音收尾，不叠加关闭披露。
        assert_eq!(
            close_request_action(false, false, Some(CloseBusyKind::Save)),
            CloseRequestAction::KeepShown
        );
    }

    /// WAV/分轨在途都算后台渲染；保存与渲染同时在途时优先披露保存。
    #[test]
    fn busy_kind_detects_save_and_render_flags() {
        assert_eq!(
            close_busy_kind_from_flags(true, true, true),
            Some(CloseBusyKind::Save)
        );
        assert_eq!(
            close_busy_kind_from_flags(false, true, false),
            Some(CloseBusyKind::Render)
        );
        assert_eq!(
            close_busy_kind_from_flags(false, false, true),
            Some(CloseBusyKind::Render)
        );
        assert_eq!(close_busy_kind_from_flags(false, false, false), None);
    }

    /// 关闭披露/等待/取消文案必须在八份目标语言词表各有真译文。
    #[test]
    fn close_busy_msgids_translated_in_all_catalogs() {
        const LANGS: [Language; 8] = [
            Language::DeDe,
            Language::EnUs,
            Language::EsEs,
            Language::FrFr,
            Language::JaJp,
            Language::KoKr,
            Language::PtBr,
            Language::RuRu,
        ];
        const MSGIDS: [&str; 12] = [
            "正在后台保存工程",
            "保存尚未完成。关闭窗口前请选择：等待保存完成并退出、取消保存并继续留在应用，或放弃改动并退出。",
            "等待保存完成并退出",
            "取消保存，继续留在应用",
            "放弃改动并退出",
            "导出/渲染仍在进行",
            "渲染尚未完成，当前输出不完整或尚未产出。关闭窗口前请选择：等待导出完成并退出、取消导出并继续留在应用，或放弃输出并退出。",
            "等待导出完成并退出",
            "取消导出，继续留在应用",
            "放弃输出并退出",
            "正在等待当前任务完成，完成后将自动退出",
            "已取消导出：输出不完整或不会产出（未写入目标文件或已清理半成品）。",
        ];
        for lang in LANGS {
            for msgid in MSGIDS {
                let text = crate::i18n::tr_in(lang, msgid);
                assert_ne!(text, msgid, "{lang:?} 缺译：{msgid}");
                assert!(!text.trim().is_empty(), "{lang:?} 空译：{msgid}");
            }
        }
    }
}

/// T-FIX-2019682 F2：对端 drop 后发送只记诊断，不 panic。
#[cfg(all(test, debug_assertions))]
mod send_or_log_tests {
    use super::send_or_log;

    #[test]
    fn send_after_receiver_drop_is_diagnostic_not_panic() {
        let (tx, rx) = std::sync::mpsc::channel::<u32>();
        assert!(send_or_log(&tx, 1, "test-channel"));
        assert_eq!(rx.recv().expect("first message delivered"), 1);
        drop(rx);
        assert!(!send_or_log(&tx, 2, "test-channel"));
    }
}

#[cfg(test)]
mod file_association_tests {
    use super::*;

    #[test]
    fn association_entries_point_to_current_executable() {
        let exe = std::path::Path::new("C:\\Program Files\\Yeban\\yeban-app.exe");
        let entries = file_association_reg_entries(exe);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].0, "HKCU\\Software\\Classes\\.yeban");
        assert_eq!(entries[0].1, "Yeban.Project");
        assert_eq!(
            entries[3].1,
            "\"C:\\Program Files\\Yeban\\yeban-app.exe\" \"%1\""
        );
    }
}

/// Typed rejection reason for creating an empty clip from a clip-matrix "+" slot
/// (ISS-MY3DRXED-9861A3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EmptySlotCreateError {
    MissingTrack,
    MasterTrack,
    FrozenTrack,
    NonMidiTrack,
    BadTimeSignature,
}

/// Plan a bar-aligned 4-bar empty MIDI clip on `track_id` after existing clips.
pub(super) fn empty_clip_matrix_slot_ops(
    project: &yeban_model::YebanProjectV1,
    track_id: yeban_model::EntityId,
) -> Result<(Vec<yeban_model::Op>, yeban_model::EntityId, String, String), EmptySlotCreateError> {
    let track = project
        .tracks
        .get(&track_id)
        .ok_or(EmptySlotCreateError::MissingTrack)?;
    if track_id == project.master_bus_track_id {
        return Err(EmptySlotCreateError::MasterTrack);
    }
    if track.is_frozen() {
        return Err(EmptySlotCreateError::FrozenTrack);
    }
    if track.kind != yeban_model::TrackKind::Midi {
        return Err(EmptySlotCreateError::NonMidiTrack);
    }
    let bar_ticks = crate::bridge::bar_length_ticks(project.time_signature)
        .map_err(|_| EmptySlotCreateError::BadTimeSignature)?;
    let max_end = track
        .clips
        .values()
        .map(|p| p.start_tick.saturating_add(p.duration_ticks))
        .max()
        .unwrap_or(0);
    let next_start = if max_end > 0 && bar_ticks > 0 {
        let bars = max_end.saturating_add(bar_ticks - 1) / bar_ticks;
        bars.checked_mul(bar_ticks)
            .ok_or(EmptySlotCreateError::BadTimeSignature)?
    } else {
        0
    };
    let (mut ops, _clip_id, placement_id) = crate::bridge::empty_midi_clip_ops(project, track_id)
        .map_err(|_| EmptySlotCreateError::BadTimeSignature)?;
    let mut clip_name = String::new();
    for op in &mut ops {
        match op {
            yeban_model::Op::AddClip { clip } => {
                clip_name = clip.name.clone();
            }
            yeban_model::Op::AddClipPlacement { placement, .. } => {
                placement.start_tick = next_start;
            }
            _ => {}
        }
    }
    Ok((ops, placement_id, track.name.clone(), clip_name))
}

#[cfg(test)]
mod waveform_peak_model_tests {
    use super::*;

    static WAVEFORM_CACHE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn audio_clip(hash: &str) -> crate::bridge::ClipView {
        let mut view = ViewState::demo();
        let mut clip = view.clips.remove(0);
        clip.content = "audio";
        clip.asset_hash = Some(hash.to_owned());
        clip.width = 128.0;
        clip.source_start_samples = 0;
        clip.source_frames = 8_000;
        clip.audio_stretch_ratio = 1.0;
        clip.audio_pitch_shift_cents = 0.0;
        clip.audio_reverse = false;
        clip
    }

    #[test]
    fn pending_placeholder_is_not_cached_and_repaints_after_analysis() {
        let _guard = WAVEFORM_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let hash = "a".repeat(64);
        crate::waveform_cache::clear();
        let clip = audio_clip(&hash);
        let pending = waveform_peak_model_for(&clip);
        assert_eq!(pending.row_count(), 0, "分析前应显示占位");
        crate::waveform_cache::test_install_envelope(&hash, 0.5);
        let ready = waveform_peak_model_for(&clip);
        assert!(ready.row_count() > 0, "分析完成后必须重取峰值并重绘");
        crate::waveform_cache::clear();
    }

    #[test]
    fn deep_region_wrap_clip_repaints_after_analysis() {
        let _guard = WAVEFORM_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let hash = "c".repeat(64);
        crate::waveform_cache::clear();
        let mut clip = audio_clip(&hash);
        clip.source_start_samples = 30 * 60 * 48_000;
        clip.source_frames = 5 * 48_000;
        assert_eq!(waveform_peak_model_for(&clip).row_count(), 0);
        crate::waveform_cache::test_install_envelope_frames(
            &hash,
            0.75,
            clip.source_start_samples + clip.source_frames,
        );
        assert!(waveform_peak_model_for(&clip).row_count() > 0);
        crate::waveform_cache::clear();
    }

    #[test]
    fn clearing_waveform_cache_invalidates_peak_model_cache() {
        let _guard = WAVEFORM_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let hash = "b".repeat(64);
        crate::waveform_cache::clear();
        let clip = audio_clip(&hash);
        crate::waveform_cache::test_install_envelope(&hash, 0.25);
        assert!(waveform_peak_model_for(&clip).row_count() > 0);
        let before = crate::waveform_cache::revision();
        crate::waveform_cache::clear();
        assert!(crate::waveform_cache::revision() > before);
        assert_eq!(waveform_peak_model_for(&clip).row_count(), 0);
    }
    /// T-FIX-2020380：改 stretch 只重算受影响片段模型并产出新峰值；
    /// 同值重取命中缓存，无关片段不重算（投影计数不增）。
    #[test]
    fn stretch_edit_reprojects_only_affected_clip() {
        use slint::Model as _;
        let _guard = WAVEFORM_CACHE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let hash_a = "d1".repeat(32);
        let hash_b = "d2".repeat(32);
        crate::waveform_cache::clear();
        WAVEFORM_MODEL_CACHE.with(|cache| cache.borrow_mut().clear());
        WAVEFORM_MODEL_PROJECTIONS.with(|count| count.set(0));
        crate::waveform_cache::test_install_two_band_envelope(&hash_a, 0.2, 0.8, 16_384);
        crate::waveform_cache::test_install_envelope_frames(&hash_b, 0.5, 16_384);
        let mut clip_a = audio_clip(&hash_a);
        clip_a.width = 128.0;
        clip_a.source_frames = 10_000;
        let mut clip_b = audio_clip(&hash_b);
        clip_b.width = 128.0;
        clip_b.source_frames = 10_000;
        let before_a = waveform_peak_model_for(&clip_a);
        let before_b = waveform_peak_model_for(&clip_b);
        assert!(before_a.row_count() > 0 && before_b.row_count() > 0);
        assert_eq!(
            WAVEFORM_MODEL_PROJECTIONS.with(std::cell::Cell::get),
            2,
            "首轮两个片段各投影一次"
        );
        let _same = waveform_peak_model_for(&clip_a);
        let _same_b = waveform_peak_model_for(&clip_b);
        assert_eq!(
            WAVEFORM_MODEL_PROJECTIONS.with(std::cell::Cell::get),
            2,
            "同参数重取必须命中缓存（不再投影）"
        );
        clip_a.audio_stretch_ratio = 1.2;
        let after_a = waveform_peak_model_for(&clip_a);
        assert_eq!(
            WAVEFORM_MODEL_PROJECTIONS.with(std::cell::Cell::get),
            3,
            "改 stretch 后仅受影响片段重建模型"
        );
        let before_data: Vec<f32> = (0..before_a.row_count())
            .filter_map(|i| before_a.row_data(i))
            .collect();
        let after_data: Vec<f32> = (0..after_a.row_count())
            .filter_map(|i| after_a.row_data(i))
            .collect();
        assert_ne!(before_data, after_data, "拉伸后波形峰值必须可见变化");
        let _unrelated = waveform_peak_model_for(&clip_b);
        assert_eq!(
            WAVEFORM_MODEL_PROJECTIONS.with(std::cell::Cell::get),
            3,
            "无关片段必须命中旧缓存、不得重算"
        );
        clip_a.audio_reverse = true;
        let reversed_a = waveform_peak_model_for(&clip_a);
        assert_eq!(
            WAVEFORM_MODEL_PROJECTIONS.with(std::cell::Cell::get),
            4,
            "改 reverse 同样只重建受影响片段模型"
        );
        let reversed_data: Vec<f32> = (0..reversed_a.row_count())
            .filter_map(|i| reversed_a.row_data(i))
            .collect();
        assert_ne!(after_data, reversed_data, "reverse 后波形峰值必须可见变化");
        let _same_b_again = waveform_peak_model_for(&clip_b);
        assert_eq!(
            WAVEFORM_MODEL_PROJECTIONS.with(std::cell::Cell::get),
            4,
            "reverse 更新无关片段仍不重算"
        );
        crate::waveform_cache::clear();
    }
}

#[cfg(test)]
mod empty_clip_matrix_slot_tests {
    use super::{EmptySlotCreateError, empty_clip_matrix_slot_ops};
    use yeban_model::{ClipPlacement, EntityId, Op, TrackKind, TrackV3, YebanProjectV1};

    #[test]
    fn empty_midi_track_creates_four_bar_clip_at_tick_zero() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Synth".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
        let (ops, placement_id, track_name, clip_name) =
            empty_clip_matrix_slot_ops(&project, track_id).expect("create on empty MIDI track");
        assert_eq!(track_name, "Synth");
        assert!(!clip_name.is_empty());
        let bar_ticks = crate::bridge::bar_length_ticks(project.time_signature).unwrap();
        let placement = ops
            .iter()
            .find_map(|op| match op {
                Op::AddClipPlacement { placement, .. } => Some(placement),
                _ => None,
            })
            .expect("AddClipPlacement op");
        assert_eq!(placement.id, placement_id);
        assert_eq!(placement.start_tick, 0);
        assert_eq!(placement.duration_ticks, bar_ticks * 4);
    }

    #[test]
    fn midi_track_with_existing_clip_aligns_new_clip_to_next_bar() {
        let mut project = YebanProjectV1::default();
        let bar_ticks = crate::bridge::bar_length_ticks(project.time_signature).unwrap();
        let track_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "Keys".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        let existing_id = EntityId::new();
        track.clips.insert(
            existing_id,
            ClipPlacement {
                id: existing_id,
                start_tick: 0,
                duration_ticks: bar_ticks + 120,
                ..ClipPlacement::default()
            },
        );
        project.tracks.insert(track_id, track);
        let (ops, _, _, _) =
            empty_clip_matrix_slot_ops(&project, track_id).expect("bar-aligned clip");
        let placement = ops
            .iter()
            .find_map(|op| match op {
                Op::AddClipPlacement { placement, .. } => Some(placement),
                _ => None,
            })
            .expect("AddClipPlacement op");
        assert_eq!(placement.start_tick, bar_ticks * 2);
    }

    #[test]
    fn frozen_midi_track_is_rejected() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Pad".to_owned(),
                kind: TrackKind::Midi,
                frozen: Some(true),
                ..TrackV3::default()
            },
        );
        assert_eq!(
            empty_clip_matrix_slot_ops(&project, track_id),
            Err(EmptySlotCreateError::FrozenTrack)
        );
    }

    #[test]
    fn audio_track_is_rejected() {
        let mut project = YebanProjectV1::default();
        let track_id = EntityId::new();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "Vox".to_owned(),
                kind: TrackKind::Audio,
                ..TrackV3::default()
            },
        );
        assert_eq!(
            empty_clip_matrix_slot_ops(&project, track_id),
            Err(EmptySlotCreateError::NonMidiTrack)
        );
    }
}
