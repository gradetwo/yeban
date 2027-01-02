//! 设备机架、发送/路由/宏面板、走带录音、侧栏/提案/标记与快捷键接线。

#[allow(unused_imports)]
use super::*;

/// 启动一次采样库下载（全库或单库由 `options` 决定），进度经 drain 回调落界面。
fn start_sample_library_download(
    ui: &MainWindow,
    weak: &slint::Weak<MainWindow>,
    state: &SampleLibraryDownloadState,
    options: crate::samples::DownloadOptions,
) {
    let cancel = some_or_return!(state.begin());
    ui.set_sample_library_status(crate::samples::in_flight_status(&options.dest).into());
    ui.set_sample_library_downloading(true);
    let worker_state = state.clone();
    let worker_weak = weak.clone();
    std::thread::spawn(move || {
        let ping_state = worker_state.clone();
        let ping_weak = worker_weak.clone();
        let mut progress = |line: String| {
            ping_state.set_progress(line);
            let _ = ping_weak.upgrade_in_event_loop(|ui| {
                ui.invoke_sample_library_download_drain_requested();
            });
        };
        let outcome = crate::samples::run_download_with_progress(&options, &cancel, &mut progress);
        worker_state.finish(outcome);
        let _ = worker_weak.upgrade_in_event_loop(|ui| {
            ui.invoke_sample_library_download_drain_requested();
        });
    });
}

/// 设备机架（控制台 **Tab 3**）的**写入面** —— 任务单 `#157` 的"最小可编辑"。
pub fn wire_device_rack(ui: &MainWindow, port: &Rc<UndoPort>) -> InstrumentProbeState {
    let weak = ui.as_weak();
    let sample_download = SampleLibraryDownloadState::default();
    let instrument_probe = InstrumentProbeState::default();

    on_ui!(
        ui,
        on_device_bypass_toggle,
        weak,
        port,
        move |device_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                if let Some(ui) = weak.upgrade() {
                    report_rejected(&ui, "设备旁通");
                }
                eprintln!("[yeban-app] 展示轨设备旁通被拒绝：设备身份不是合法的 ULID 文本");
                return;
            };
            bypass_device(&ui, &port, DeviceTarget::DisplayTrack, device_id);
        }
    );
    on_ui!(ui, on_device_bypass_all, weak, port, move || {
        let ui = upgrade_ui!(weak);
        bypass_all_devices(&ui, &port);
    });
    on_ui!(
        ui,
        on_master_device_bypass_toggle,
        weak,
        port,
        move |device_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                if let Some(ui) = weak.upgrade() {
                    report_rejected(&ui, "设备旁通");
                }
                eprintln!("[yeban-app] 主总线设备旁通被拒绝：设备身份不是合法的 ULID 文本");
                return;
            };
            bypass_device(&ui, &port, DeviceTarget::Master, device_id);
        }
    );

    let display_eq = Rc::new(DeviceEqWiring::new(
        Rc::clone(port),
        DeviceTarget::DisplayTrack,
        MainWindow::set_device_eq_gain_db,
    ));
    ui.on_device_eq_grab({
        let weak = weak.clone();
        let wiring = Rc::clone(&display_eq);
        move |device_id: SharedString, fraction| {
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                if let Some(ui) = weak.upgrade() {
                    report_rejected(&ui, "EQ 调整");
                }
                eprintln!("[yeban-app] EQ 按下被拒绝：设备身份不是合法的 ULID 文本");
                return;
            };
            wiring.grab(&weak, device_id, fraction);
        }
    });
    ui.on_device_eq_drag({
        let weak = weak.clone();
        let wiring = Rc::clone(&display_eq);
        move |fraction| wiring.drag(&weak, fraction)
    });
    ui.on_device_eq_release({
        let weak = weak.clone();
        let wiring = Rc::clone(&display_eq);
        move || wiring.release(&weak)
    });

    let master_eq = Rc::new(DeviceEqWiring::new(
        Rc::clone(port),
        DeviceTarget::Master,
        MainWindow::set_master_device_eq_gain_db,
    ));
    ui.on_master_device_eq_grab({
        let weak = weak.clone();
        let wiring = Rc::clone(&master_eq);
        move |device_id: SharedString, fraction| {
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                if let Some(ui) = weak.upgrade() {
                    report_rejected(&ui, "EQ 调整");
                }
                eprintln!("[yeban-app] 主总线 EQ 按下被拒绝：设备身份不是合法的 ULID 文本");
                return;
            };
            wiring.grab(&weak, device_id, fraction);
        }
    });
    ui.on_master_device_eq_drag({
        let weak = weak.clone();
        let wiring = Rc::clone(&master_eq);
        move |fraction| wiring.drag(&weak, fraction)
    });
    ui.on_master_device_eq_release({
        let weak = weak.clone();
        let wiring = Rc::clone(&master_eq);
        move || wiring.release(&weak)
    });

    let eq_curve_wiring = Rc::new(EqCurveWiring::new(Rc::clone(port)));
    ui.on_eq_curve_drag({
        let weak = weak.clone();
        let wiring = Rc::clone(&eq_curve_wiring);
        move |norm_x, norm_y| wiring.drag(&weak, norm_x, norm_y)
    });
    ui.on_eq_curve_release({
        let weak = weak.clone();
        let wiring = Rc::clone(&eq_curve_wiring);
        move || wiring.release(&weak)
    });

    on_ui!(ui, on_sidechain_cycle, weak, port, move || {
        let ui = try_upgrade_ui!(weak);
        let ops = some_or_return!(
            port.with_project(|project| {
                let track = display_track(&ui, project)?;
                Some(crate::bridge::sidechain_cycle_ops(project, track.id))
            })
            .flatten()
        );
        if !ops.is_empty()
            && port
                .commit_ops(now_ms(), "cycle sidechain key source", ops)
                .is_err()
        {
            report_rejected(&ui, "侧链源切换");
        }
    });

    on_ui!(ui, on_compressor_cycle_ratio, weak, port, move || {
        let ui = try_upgrade_ui!(weak);
        let ops = some_or_return!(
            port.with_project(|project| {
                let track = display_track(&ui, project)?;
                Some(crate::bridge::compressor_cycle_ratio_ops(project, track.id))
            })
            .flatten()
        );
        if !ops.is_empty()
            && port
                .commit_ops(now_ms(), "cycle compressor ratio", ops)
                .is_err()
        {
            report_rejected(&ui, "压缩比切换");
        }
    });

    // T-FIX-2016086：回调名显式穷举（旧的下划线兜底会把新效果错接去混响）。
    // Compressor 不在此循环：它没有 device-insert 回调，走 fx:compressor 直调。
    for (effect, callback) in [
        (crate::bridge::BuiltinEffect::Eq, "eq"),
        (crate::bridge::BuiltinEffect::Reverb, "reverb"),
        (crate::bridge::BuiltinEffect::Delay, "delay"),
    ] {
        let weak = weak.clone();
        let port = Rc::clone(port);
        let handler = move || {
            let ui = upgrade_ui!(weak);
            insert_builtin_device(&ui, &port, effect, DeviceTarget::DisplayTrack);
        };
        match callback {
            "eq" => ui.on_device_insert_eq(handler),
            "reverb" => ui.on_device_insert_reverb(handler),
            "delay" => ui.on_device_insert_delay(handler),
            _ => unreachable!("builtin insert callback must be eq/reverb/delay"),
        }
    }

    on_ui!(
        ui,
        on_device_remove,
        weak,
        port,
        move |device_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                report_rejected_with_reason(&ui, "删除设备", "设备身份不是合法的 ULID 文本");
                return;
            };
            let Some(ops_res) = port.with_project(|project| {
                crate::bridge::device_remove_ops_on(display_track(&ui, project), device_id)
            }) else {
                report_rejected_with_reason(&ui, "删除设备", "权威会话此刻没有活跃工程");
                return;
            };
            let ops = unwrap_ops_or_reject!(ops_res, &ui, &port, "删除设备");
            if port.commit_ops(now_ms(), "remove device", ops).is_err() {
                report_rejected(&ui, "删除设备");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );

    on_ui!(
        ui,
        on_device_open_editor,
        weak,
        port,
        move |device_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                report_rejected_with_reason(
                    &ui,
                    &crate::tr!("打开插件界面"),
                    &crate::tr!("设备身份不是合法的 ULID 文本"),
                );
                return;
            };
            let found = port.with_project(|project| {
                project.tracks.iter().find_map(|(track_id, track)| {
                    track
                        .devices
                        .iter()
                        .find(|dev| dev.id == device_id)
                        .map(|dev| (*track_id, dev.name.clone(), dev.plugin.clone()))
                })
            });
            let Some(Some((_track_id, dev_name, Some(binding)))) = found else {
                report_notice(
                    &ui,
                    &crate::tr!("内置设备参数已在当前设备卡直接调节，无独立原生窗口"),
                    false,
                );
                return;
            };
            if std::env::var_os("YEBAN_HEADLESS").is_some() {
                report_notice(
                    &ui,
                    &crate::trf!("无头模式无法打开外部插件「{}」的原生窗口", dev_name),
                    false,
                );
                return;
            }
            #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
            {
                use yeban_plugin_host::clap::{ClapInstance, ClapModule};
                use yeban_plugin_host::{
                    PluginInstance as _, Vst3Instance, Vst3Module, resolve_bundle_binary,
                    resolve_clap_binary,
                };
                enum OpenPluginInstance {
                    #[allow(dead_code)]
                    Vst3(Box<Vst3Instance>),
                    #[allow(dead_code)]
                    Clap(ClapInstance),
                }
                thread_local! {
                    static OPEN_PLUGIN_EDITORS: std::cell::RefCell<
                        std::collections::BTreeMap<
                            yeban_model::EntityId,
                            (yeban_plugin_host::editor::PluginEditor, OpenPluginInstance),
                        >,
                    > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
                }
                let already_open = OPEN_PLUGIN_EDITORS.with(|slot| {
                    let map = slot.borrow();
                    if let Some((editor, _)) = map.get(&device_id) {
                        editor.show();
                        true
                    } else {
                        false
                    }
                });
                if already_open {
                    report_notice(
                        &ui,
                        &crate::trf!("已置顶「{}」原生编辑器窗口", dev_name),
                        false,
                    );
                    return;
                }
                let path = std::path::Path::new(&binding.path);
                let is_clap = yeban_plugin_host::is_clap_path(path);
                let open_res = (|| -> Result<
                    (yeban_plugin_host::editor::PluginEditor, OpenPluginInstance),
                    String,
                > {
                    if is_clap {
                        let binary = resolve_clap_binary(path)
                            .ok_or_else(|| "CLAP bundle has no binary for this platform".to_owned())?;
                        let module = ClapModule::load(&binary.to_string_lossy())
                            .map_err(|e| e.to_string())?;
                        let mut instance =
                            ClapInstance::open_any(&module, binding.class.as_deref())
                                .map_err(|e| e.to_string())?;
                        if !binding.state.is_empty()
                            && let Ok(state) =
                                yeban_plugin_host::types::PluginState::decode(&binding.state)
                        {
                            let _ = instance.restore_state(&state);
                        }
                        let editor = instance.open_editor().map_err(|e| e.to_string())?;
                        return Ok((editor, OpenPluginInstance::Clap(instance)));
                    }
                    let binary = resolve_bundle_binary(path)
                        .or_else(|| path.is_file().then(|| path.to_path_buf()))
                        .ok_or_else(|| "VST3 bundle has no binary for this platform".to_owned())?;
                    let module = Vst3Module::load(&binary.to_string_lossy())
                        .map_err(|e| e.to_string())?;
                    let classes = module.classes().map_err(|e| e.to_string())?;
                    let class = binding
                        .class
                        .as_deref()
                        .and_then(|want| classes.iter().find(|c| c.name == want))
                        .or_else(|| classes.first())
                        .ok_or_else(|| "plugin factory exported no usable class".to_owned())?;
                    let mut instance = Vst3Instance::open(&module, &class.id, &class.name)
                        .map_err(|e| e.to_string())?;
                    if !binding.state.is_empty()
                        && let Ok(state) =
                            yeban_plugin_host::types::PluginState::decode(&binding.state)
                    {
                        let _ = instance.restore_state(&state);
                    }
                    let editor = instance.open_editor().map_err(|e| e.to_string())?;
                    Ok((editor, OpenPluginInstance::Vst3(Box::new(instance))))
                })();
                match open_res {
                    Ok((editor, instance)) => {
                        editor.show();
                        OPEN_PLUGIN_EDITORS.with(|slot| {
                            slot.borrow_mut().insert(device_id, (editor, instance));
                        });
                        report_notice(
                            &ui,
                            &crate::trf!("已打开「{}」原生编辑器窗口", dev_name),
                            false,
                        );
                    }
                    Err(err) => {
                        report_notice(
                            &ui,
                            &crate::trf!("插件「{}」未提供可用原生界面：{}", dev_name, err),
                            true,
                        );
                    }
                }
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            {
                let _ = binding;
                report_notice(
                    &ui,
                    &crate::trf!(
                        "当前平台暂不支持嵌入「{}」原生编辑器窗口；可直接使用设备卡参数旋钮实时调参",
                        dev_name
                    ),
                    false,
                );
            }
        }
    );

    on_ui!(ui, on_insert_remove, weak, port, move |slot_index: i32| {
        let ui = upgrade_ui!(weak);
        if !port.has_project() {
            report_rejected_with_reason(&ui, "移除插槽", "权威会话此刻没有活跃工程");
            return;
        }
        let Ok(index) = usize::try_from(slot_index) else {
            report_rejected_with_reason(
                &ui,
                "移除插槽",
                crate::bridge::INSERT_REMOVE_OUT_OF_RANGE_REASON,
            );
            refresh_undo_window(&ui, &port, true);
            return;
        };
        let Some((slot_name, ops_res)) = port.with_project(|project| {
            let track = display_track(&ui, project);
            let slot_name = track
                .and_then(|track| track.devices.get(index))
                .map(|device| device.name.clone());
            (slot_name, crate::bridge::insert_remove_ops_on(track, index))
        }) else {
            report_rejected_with_reason(&ui, "移除插槽", "权威会话此刻没有活跃工程");
            return;
        };
        let ops = unwrap_ops_or_reject!(ops_res, &ui, &port, "移除插槽");
        if port.commit_ops(now_ms(), "remove insert", ops).is_err() {
            report_rejected(&ui, "移除插槽");
        } else {
            let undo_key = format!("{}Z", crate::cli::shortcut_modifier());
            report_notice(
                &ui,
                &format!(
                    "{}: {} ({undo_key})",
                    crate::tr!("已移除插槽"),
                    slot_name.unwrap_or_else(|| format!("#{}", index + 1)),
                ),
                false,
            );
        }
        refresh_undo_window(&ui, &port, true);
    });

    on_ui!(
        ui,
        on_device_move,
        weak,
        port,
        move |device_id: SharedString, direction: i32| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                report_rejected_with_reason(&ui, "调整设备顺序", "设备身份不是合法的 ULID 文本");
                return;
            };
            let Some(ops_res) = port.with_project(|project| {
                crate::bridge::device_move_ops_on(display_track(&ui, project), device_id, direction)
            }) else {
                report_rejected_with_reason(&ui, "调整设备顺序", "权威会话此刻没有活跃工程");
                return;
            };
            let ops = unwrap_ops_or_reject!(ops_res, &ui, &port, "调整设备顺序");
            if port.commit_ops(now_ms(), "move device", ops).is_err() {
                report_rejected(&ui, "调整设备顺序");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );

    for (effect, callback) in [
        (crate::bridge::BuiltinEffect::Eq, "eq"),
        (crate::bridge::BuiltinEffect::Reverb, "reverb"),
    ] {
        let weak = weak.clone();
        let port = Rc::clone(port);
        let handler = move || {
            let ui = upgrade_ui!(weak);
            insert_builtin_device(&ui, &port, effect, DeviceTarget::Master);
        };
        match callback {
            "eq" => ui.on_master_device_insert_eq(handler),
            _ => ui.on_master_device_insert_reverb(handler),
        }
    }

    on_ui!(
        ui,
        on_master_device_remove,
        weak,
        port,
        move |device_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                report_rejected_with_reason(&ui, "删除设备", "设备身份不是合法的 ULID 文本");
                return;
            };
            let Some(ops_res) = port.with_project(|project| {
                crate::bridge::master_device_remove_ops(project, device_id)
            }) else {
                report_rejected_with_reason(&ui, "删除设备", "权威会话此刻没有活跃工程");
                return;
            };
            let ops = unwrap_ops_or_reject!(ops_res, &ui, &port, "删除设备");
            if port
                .commit_ops(now_ms(), "remove master device", ops)
                .is_err()
            {
                report_rejected(&ui, "删除设备");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );

    on_ui!(
        ui,
        on_master_device_move,
        weak,
        port,
        move |device_id: SharedString, direction: i32| {
            let ui = upgrade_ui!(weak);
            let Ok(device_id) = device_id.parse::<yeban_model::EntityId>() else {
                report_rejected_with_reason(&ui, "调整设备顺序", "设备身份不是合法的 ULID 文本");
                return;
            };
            let Some(ops_res) = port.with_project(|project| {
                crate::bridge::master_device_move_ops(project, device_id, direction)
            }) else {
                report_rejected_with_reason(&ui, "调整设备顺序", "权威会话此刻没有活跃工程");
                return;
            };
            let ops = unwrap_ops_or_reject!(ops_res, &ui, &port, "调整设备顺序");
            if port
                .commit_ops(now_ms(), "move master device", ops)
                .is_err()
            {
                report_rejected(&ui, "调整设备顺序");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );

    {
        let weak_for_drain = weak.clone();
        let state = instrument_probe.clone();
        let port = Rc::clone(port);
        ui.on_instrument_probe_drain_requested(move || {
            let ui = upgrade_ui!(weak_for_drain);
            apply_pending_instrument_probe(&ui, &state, Some(&port));
        });
    }
    ui.on_instrument_install({
        let weak = weak.clone();
        let port = Rc::clone(port);
        let state = instrument_probe.clone();
        move |index| {
            let ui = upgrade_ui!(weak);
            apply_pending_instrument_probe(&ui, &state, Some(&port));
            let Some(instrument) = usize::try_from(index)
                .ok()
                .and_then(crate::bridge::library_instrument)
            else {
                let reason = if crate::bridge::library_instruments().is_empty() {
                    crate::bridge::INSTRUMENT_INSTALL_NO_BUILTIN_REASON
                } else {
                    "下标不在库内可装乐器清单里"
                };
                ui.set_instrument_install_status(format!("装不了：{reason}").into());
                eprintln!("[yeban-app] 装乐器被拒绝：{reason}（下标 {index}）");
                return;
            };
            let Some(track_id_opt) =
                port.with_project(|project| display_track(&ui, project).map(|track| track.id))
            else {
                ui.set_instrument_install_status(
                    crate::bridge::INSTRUMENT_INSTALL_NO_PROJECT_STATUS.into(),
                );
                eprintln!("[yeban-app] 装乐器：权威会话此刻没有活跃工程");
                return;
            };
            let Some(track_id) = track_id_opt else {
                let reason = crate::bridge::INSTRUMENT_INSTALL_NO_TRACK_REASON;
                ui.set_instrument_install_status(format!("装不了：{reason}").into());
                eprintln!("{INSTALL_REJECTED_STDERR_PREFIX}{reason}");
                return;
            };
            let request = InstrumentProbeRequest {
                track_id,
                name: instrument.name.clone(),
                path: instrument.path.clone(),
            };
            if !state.begin(request.clone()) {
                ui.set_instrument_install_status(
                    crate::bridge::INSTRUMENT_INSTALL_BUSY_STATUS.into(),
                );
                return;
            }
            ui.set_instrument_install_status(
                crate::bridge::instrument_checking_status(&request.name).into(),
            );
            let worker_state = state.clone();
            let worker_weak = weak.clone();
            let path = request.path.clone();
            let handle = std::thread::spawn(move || {
                let outcome = crate::bridge::probe_instrument_samples(&path);
                worker_state.finish(outcome);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_instrument_probe_drain_requested();
                });
            });
            state.set_worker(handle);
        }
    });

    {
        let weak_for_drain = weak.clone();
        let state = sample_download.clone();
        let port = Rc::clone(port);
        ui.on_sample_library_download_drain_requested(move || {
            let ui = upgrade_ui!(weak_for_drain);
            apply_pending_sample_library_download(&ui, &state, &port);
        });
    }
    ui.on_sample_library_download({
        let weak = weak.clone();
        let state = sample_download.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            apply_pending_sample_library_download(&ui, &state, &port);
            if state.is_in_flight() {
                ui.set_sample_library_status(
                    crate::l9!(current_language(); "采样库下载已在进行中⏳（⛔ 不并发、⛔ 不排队）".to_string(); "A sample library download is already running ⏳ (⛔ no concurrency, ⛔ no queueing)".to_string(); "Un téléchargement de bibliothèque d'échantillons est déjà en cours ⏳ (⛔ pas de concurrence, ⛔ pas de file d'attente)".to_string(); "Ya hay una descarga de biblioteca de muestras en curso ⏳ (⛔ sin concurrencia, ⛔ sin cola)".to_string(); "Já há um download da biblioteca de amostras em andamento ⏳ (⛔ sem concorrência, ⛔ sem fila)".to_string(); "サンプルライブラリのダウンロードがすでに進行中です ⏳（⛔ 同時実行なし、⛔ 待ち行列なし）".to_string(); "샘플 라이브러리 다운로드가 이미 진행 중입니다 ⏳(⛔ 동시 실행 없음, ⛔ 대기열 없음)".to_string(); "Загрузка библиотеки сэмплов уже идёт ⏳ (⛔ без параллельных загрузок, ⛔ без очереди)".to_string(); "Ein Sample-Bibliothek-Download läuft bereits ⏳ (⛔ keine Parallelität, ⛔ keine Warteschlange)".to_string()).into(),
                );
                return;
            }
            start_sample_library_download(
                &ui,
                &weak,
                &state,
                crate::samples::DownloadOptions::for_app(),
            );
        }
    });
    ui.on_download_acoustic_samples({
        let weak = weak.clone();
        let state = sample_download.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            apply_pending_sample_library_download(&ui, &state, &port);
            if state.is_in_flight() {
                ui.set_sample_library_status(
                    crate::l9!(current_language(); "采样库下载已在进行中⏳（⛔ 不并发、⛔ 不排队）".to_string(); "A sample library download is already running ⏳ (⛔ no concurrency, ⛔ no queueing)".to_string(); "Un téléchargement de bibliothèque d'échantillons est déjà en cours ⏳ (⛔ pas de concurrence, ⛔ pas de file d'attente)".to_string(); "Ya hay una descarga de biblioteca de muestras en curso ⏳ (⛔ sin concurrencia, ⛔ sin cola)".to_string(); "Já há um download da biblioteca de amostras em andamento ⏳ (⛔ sem concorrência, ⛔ sem fila)".to_string(); "サンプルライブラリのダウンロードがすでに進行中です ⏳（⛔ 同時実行なし、⛔ 待ち行列なし）".to_string(); "샘플 라이브러리 다운로드가 이미 진행 중입니다 ⏳(⛔ 동시 실행 없음, ⛔ 대기열 없음)".to_string(); "Загрузка библиотеки сэмплов уже идёт ⏳ (⛔ без параллельных загрузок, ⛔ без очереди)".to_string(); "Ein Sample-Bibliothek-Download läuft bereits ⏳ (⛔ keine Parallelität, ⛔ keine Warteschlange)".to_string()).into(),
                );
                return;
            }
            start_sample_library_download(
                &ui,
                &weak,
                &state,
                crate::samples::DownloadOptions::for_library(
                    crate::bridge::ACOUSTIC_SAMPLE_LIBRARY_ID,
                ),
            );
        }
    });

    {
        let weak = ui.as_weak();
        let state = sample_download.clone();
        ui.on_sample_library_cancel(move || {
            let ui = upgrade_ui!(weak);
            if state.cancel() {
                ui.set_sample_library_status(crate::l9!(current_language(); "正在取消采样库下载…".to_string(); "Cancelling the sample library download…".to_string(); "Annulation du téléchargement de la bibliothèque d'échantillons…".to_string(); "Cancelando la descarga de la biblioteca de muestras…".to_string(); "Cancelando o download da biblioteca de amostras…".to_string(); "サンプルライブラリのダウンロードをキャンセルしています…".to_string(); "샘플 라이브러리 다운로드를 취소하는 중…".to_string(); "Отмена загрузки библиотеки сэмплов…".to_string(); "Sample-Bibliothek-Download wird abgebrochen…".to_string()).into());
            } else {
                ui.set_sample_library_status(crate::l9!(current_language(); "当前没有可取消的采样库下载".to_string(); "There is no sample library download to cancel".to_string(); "Aucun téléchargement de bibliothèque d'échantillons à annuler".to_string(); "No hay ninguna descarga de biblioteca de muestras que cancelar".to_string(); "Não há download da biblioteca de amostras para cancelar".to_string(); "キャンセルできるサンプルライブラリのダウンロードはありません".to_string(); "취소할 샘플 라이브러리 다운로드가 없습니다".to_string(); "Нет загрузки библиотеки сэмплов, которую можно отменить".to_string(); "Es läuft kein Sample-Bibliothek-Download, der abgebrochen werden könnte".to_string()).into());
            }
        });
    }

    instrument_probe
}

/// 设备机架的**目标轨**（⭐ 任务单 `#180` 起：装 / 删；⭐ `#181` 起：旁通 / EQ 滑块）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceTarget {
    /// 设备架面板第一段（展示轨）。
    DisplayTrack,
    /// 设备架面板第二段（主总线）。
    Master,
}

impl DeviceTarget {
    /// 撤销标签 / 日志里的主语（⛔ 只是文案；寻址仍走 [`bypass_device`] /
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::DisplayTrack => "展示轨设备",
            Self::Master => "主总线设备",
        }
    }
}
/// 切换一台设备旁通的**唯一**实现体（展示轨与主总线共用；`target` ＋ `device_id` 是
pub(super) fn bypass_device(
    ui: &MainWindow,
    port: &UndoPort,
    target: DeviceTarget,
    device_id: EntityId,
) {
    let Some(ops) = port.with_project(|project| match target {
        DeviceTarget::DisplayTrack => {
            crate::bridge::device_bypass_ops_on(display_track(ui, project), device_id)
        }
        DeviceTarget::Master => crate::bridge::master_device_bypass_ops(project, device_id),
    }) else {
        eprintln!("[yeban-app] 设备旁通：权威会话此刻没有活跃工程");
        report_rejected(ui, "旁通切换");
        return;
    };
    let commit_label = match target {
        DeviceTarget::DisplayTrack => "toggle device bypass",
        DeviceTarget::Master => "toggle master device bypass",
    };
    let log_label = target.label();
    let ops = match ops {
        Ok(ops) => ops,
        Err(reason) => {
            eprintln!("[yeban-app] {log_label}旁通被拒绝：{reason}");
            report_rejected(ui, "旁通切换");
            refresh_undo_window(ui, port, true);
            return;
        }
    };
    if port.commit_ops(now_ms(), commit_label, ops).is_err() {
        report_rejected(ui, "旁通切换");
        return;
    }
    refresh_undo_window(ui, port, true);
}

/// ⭐ T-FIX-2005323：设备链「全部旁通」—— 一次点击只提交**一条** `Op::Batch`。
pub(super) fn bypass_all_devices(ui: &MainWindow, port: &UndoPort) {
    let Some(planned) = port.with_project(|project| {
        let track = display_track(ui, project)?;
        Some(crate::bridge::device_bypass_all_ops_on(project, track.id))
    }) else {
        eprintln!("[yeban-app] 全部旁通：权威会话此刻没有活跃工程");
        report_rejected(ui, "全部旁通");
        return;
    };
    let Some(op_res) = planned else {
        eprintln!(
            "[yeban-app] 全部旁通被拒绝：{}",
            crate::bridge::DEVICE_BYPASS_NO_TRACK_REASON
        );
        report_rejected(ui, "全部旁通");
        return;
    };
    let op = match op_res {
        Ok(op) => op,
        Err(reason) => {
            eprintln!("[yeban-app] 全部旁通被拒绝：{reason}");
            report_rejected(ui, "全部旁通");
            refresh_undo_window(ui, port, true);
            return;
        }
    };
    if port
        .commit_ops(now_ms(), "bypass all devices", vec![op])
        .is_err()
    {
        report_rejected(ui, "全部旁通");
        return;
    }
    refresh_undo_window(ui, port, true);
}

/// EQ 手势的**目标轨**（展示轨 / 主总线；`target` ＋ `selected` 是唯一自变量）。
pub(super) fn device_eq_track<'a>(
    project: &'a yeban_model::project::YebanProjectV1,
    target: DeviceTarget,
    selected: Option<&str>,
) -> Option<&'a yeban_model::project::TrackV3> {
    match target {
        DeviceTarget::DisplayTrack => crate::bridge::display_track(project, selected),
        DeviceTarget::Master => crate::bridge::master_device_track(project),
    }
}

/// ⭐ 任务单 `#182`：EQ 手势**按身份**解析不到目标时的逐字原因（按目标轨选主语）。
pub(super) fn eq_device_gone_reason(target: DeviceTarget) -> &'static str {
    match target {
        DeviceTarget::DisplayTrack => crate::bridge::DEVICE_EQ_DEVICE_GONE_REASON,
        DeviceTarget::Master => crate::bridge::MASTER_DEVICE_EQ_DEVICE_GONE_REASON,
    }
}

/// EQ 低架增益滑块的**唯一**手势实现（展示轨与主总线共用；`target` ＋ 预览落点是唯一
pub(super) struct DeviceEqWiring {
    /// 权威撤销端口（提交与重投影的唯一出口）。
    pub(super) port: Rc<UndoPort>,
    /// 目标轨（展示轨 / 主总线）。
    pub(super) target: DeviceTarget,
    /// 拖动期的预览写到哪个界面属性（`device-eq-gain-db` / `master-device-eq-gain-db`）。
    pub(super) set_gain: fn(&MainWindow, f32),
    /// 当前手势（每次拖动一份；`Idle` 之外的状态只在三条回调之间传递）。
    pub(super) gesture: RefCell<DeviceEqGesture>,
}

impl DeviceEqWiring {
    pub(super) fn new(
        port: Rc<UndoPort>,
        target: DeviceTarget,
        set_gain: fn(&MainWindow, f32),
    ) -> Self {
        Self {
            port,
            target,
            set_gain,
            gesture: RefCell::new(DeviceEqGesture::Idle),
        }
    }

    /// 提交成功时写进撤销栈的标签（按目标轨命名；⛔ 不含来源视图前缀）。
    pub(super) fn commit_label(&self) -> &'static str {
        match self.target {
            DeviceTarget::DisplayTrack => "set device eq low gain",
            DeviceTarget::Master => "set master device eq low gain",
        }
    }

    /// 日志里的主语（与撤销标签同一条口径，⛔ 不各写一套）。
    pub(super) fn log_label(&self) -> &'static str {
        match self.target {
            DeviceTarget::DisplayTrack => "EQ",
            DeviceTarget::Master => "主总线 EQ",
        }
    }

    /// 按下：用界面带回来的**设备身份**在权威链里解析 `slot_index` / 当前值 / 值域。
    pub(super) fn grab(
        &self,
        weak: &slint::Weak<MainWindow>,
        device_id: yeban_model::EntityId,
        fraction: f32,
    ) {
        let selected = weak.upgrade().and_then(|ui| selected_track_id(&ui));
        let Some(resolved) = self.port.with_project(|project| {
            device_eq_track(project, self.target, selected.as_deref()).and_then(|track| {
                crate::bridge::device_eq_low_gain_address_on_device(track, device_id)
            })
        }) else {
            *self.gesture.borrow_mut() = DeviceEqGesture::Idle;
            return;
        };
        let Some((_, _, value, min_db, max_db)) = resolved else {
            *self.gesture.borrow_mut() = DeviceEqGesture::Idle;
            let reason = eq_device_gone_reason(self.target);
            eprintln!("[yeban-app] {} 按下被拒绝：{reason}", self.log_label());
            if let Some(ui) = weak.upgrade() {
                report_rejected(&ui, "EQ 调整");
                refresh_undo_window(&ui, &self.port, true);
            }
            return;
        };
        let pressed_db = db_from_fraction(fraction, min_db, max_db);
        *self.gesture.borrow_mut() = DeviceEqGesture::Dragging {
            device_id,
            start_db: value,
            last_db: pressed_db,
            min_db,
            max_db,
            moved: pressed_db.to_bits() != value.to_bits(),
        };
        if pressed_db.to_bits() != value.to_bits()
            && let Some(ui) = weak.upgrade()
        {
            (self.set_gain)(&ui, pressed_db);
        }
    }

    pub(super) fn drag(&self, weak: &slint::Weak<MainWindow>, fraction: f32) {
        let ui = upgrade_ui!(weak);
        let next_db = {
            let mut state = self.gesture.borrow_mut();
            let DeviceEqGesture::Dragging {
                last_db,
                min_db,
                max_db,
                moved,
                ..
            } = &mut *state
            else {
                return;
            };
            let next_db = db_from_fraction(fraction, *min_db, *max_db);
            if next_db.to_bits() == last_db.to_bits() {
                return;
            }
            *last_db = next_db;
            *moved = true;
            next_db
        };
        (self.set_gain)(&ui, next_db);
    }

    /// 松手：用**同一个设备身份**重解析槽位 / 参数下标，再提交一次 `Op::SetParam`。
    pub(super) fn release(&self, weak: &slint::Weak<MainWindow>) {
        let ui = upgrade_ui!(weak);
        let taken = std::mem::replace(&mut *self.gesture.borrow_mut(), DeviceEqGesture::Idle);
        let DeviceEqGesture::Dragging {
            device_id,
            start_db,
            last_db,
            moved,
            ..
        } = taken
        else {
            return;
        };
        if !moved || last_db.to_bits() == start_db.to_bits() {
            return;
        }
        let log_label = self.log_label();
        let commit_label = self.commit_label();
        let selected = selected_track_id(&ui);
        let Some(resolved) = self.port.with_project(|project| {
            device_eq_track(project, self.target, selected.as_deref()).and_then(|track| {
                crate::bridge::device_eq_low_gain_address_on_device(track, device_id)
                    .map(|address| (track.id, address.0, address.1, address.2))
            })
        }) else {
            report_rejected(&ui, "EQ 调整");
            eprintln!("[yeban-app] {log_label} 提交：权威会话此刻没有活跃工程");
            refresh_undo_window(&ui, &self.port, true);
            return;
        };
        let Some((track_id, slot_index, param_index, current_db)) = resolved else {
            let reason = eq_device_gone_reason(self.target);
            report_rejected(&ui, "EQ 调整");
            eprintln!("[yeban-app] {log_label} 提交被拒绝：{reason}");
            refresh_undo_window(&ui, &self.port, true);
            return;
        };
        if current_db.to_bits() != start_db.to_bits() {
            report_rejected(&ui, "EQ 调整");
            eprintln!("[yeban-app] {log_label} 提交被放弃：拖动期间工程值已变（陈旧基线）");
            refresh_undo_window(&ui, &self.port, true);
            return;
        }
        let target = yeban_model::AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        };
        let op = yeban_model::Op::SetParam {
            target,
            old_val: start_db,
            new_val: last_db,
        };
        let mut ops = vec![op];
        let mut is_auto_record = false;
        if ui.get_playing() {
            let tick = playhead_tick(&ui);
            let auto_ops = self
                .port
                .with_project(|project| {
                    crate::bridge::record_automation_touch_ops(project, &target, tick, last_db)
                })
                .unwrap_or_default();
            if !auto_ops.is_empty() {
                ops.extend(auto_ops);
                is_auto_record = true;
            }
        }
        let res = if is_auto_record {
            self.port.commit_ops_with_origin(
                now_ms(),
                yeban_model::OpOrigin::AutomationRecord,
                commit_label,
                ops,
            )
        } else {
            self.port.commit_ops(now_ms(), commit_label, ops)
        };
        if res.is_err() {
            report_rejected(&ui, "插入设备");
        }
        refresh_undo_window(&ui, &self.port, true);
    }
}

/// EQ 频响曲线拖拽交互状态机（⭐ G-E1 / G-E2）。
pub(super) struct EqCurveWiring {
    pub(super) port: Rc<UndoPort>,
    pub(super) gesture: RefCell<EqCurveGesture>,
}

pub(super) enum EqCurveGesture {
    Idle,
    Dragging {
        track_id: yeban_model::EntityId,
        device_id: yeban_model::EntityId,
        primary_name: &'static str,
        primary_start: f32,
        primary_last: f32,
        secondary: Option<(&'static str, f32, f32)>,
    },
}

impl EqCurveWiring {
    pub(super) fn new(port: Rc<UndoPort>) -> Self {
        Self {
            port,
            gesture: RefCell::new(EqCurveGesture::Idle),
        }
    }

    pub(super) fn drag(&self, weak: &slint::Weak<MainWindow>, norm_x: f32, norm_y: f32) {
        let ui = try_upgrade_ui!(weak);
        let selected = selected_track_id(&ui);
        let (p_name, target_val, opt_sec) =
            crate::bridge::resolve_eq_curve_drag_params(norm_x, norm_y);
        let Some(Some((svg, fill, info, primary_last))) = self.port.with_project(|project| {
            let track = device_eq_track(project, DeviceTarget::DisplayTrack, selected.as_deref())?;
            let eq_device = crate::bridge::find_eq_device(track)?;
            let track_id = track.id;
            let device_id = eq_device.id;

            let mut gesture = self.gesture.borrow_mut();
            let (primary_last, secondary_last) = match &mut *gesture {
                EqCurveGesture::Idle => {
                    let (_, _, p_start, min_v, max_v) =
                        crate::bridge::find_device_param_address(track, device_id, p_name)?;
                    let p_last = target_val.clamp(min_v, max_v);
                    let sec_entry = if let Some((s_name, s_target)) = opt_sec {
                        crate::bridge::find_device_param_address(track, device_id, s_name).map(
                            |(_, _, s_start, s_min, s_max)| {
                                (s_name, s_start, s_target.clamp(s_min, s_max))
                            },
                        )
                    } else {
                        None
                    };
                    let s_last = sec_entry.as_ref().map(|(_, _, val)| *val);
                    *gesture = EqCurveGesture::Dragging {
                        track_id,
                        device_id,
                        primary_name: p_name,
                        primary_start: p_start,
                        primary_last: p_last,
                        secondary: sec_entry,
                    };
                    (p_last, s_last)
                }
                EqCurveGesture::Dragging {
                    primary_last,
                    secondary,
                    ..
                } => {
                    *primary_last = target_val.clamp(-18.0, 18.0);
                    if let (Some((_, _, s_last)), Some((_, s_target))) =
                        (secondary.as_mut(), opt_sec)
                    {
                        *s_last = s_target;
                    }
                    (*primary_last, secondary.as_ref().map(|(_, _, val)| *val))
                }
            };

            let (mut params, cutoff) =
                crate::bridge::extract_eq_params_from_device(Some(eq_device));
            match p_name {
                "eq_low_gain" => {
                    params.low_gain = primary_last;
                    if let Some(f) = secondary_last {
                        params.low_freq = f;
                    }
                }
                "eq_mid_gain" => {
                    params.mid_gain = primary_last;
                    if let Some(f) = secondary_last {
                        params.mid_freq = f;
                    }
                }
                "eq_high_gain" => {
                    params.high_gain = primary_last;
                    if let Some(f) = secondary_last {
                        params.high_freq = f;
                    }
                }
                _ => {}
            }
            let svg = crate::bridge::calculate_eq_curve_svg(&params, cutoff);
            let fill = crate::bridge::calculate_eq_curve_fill_svg(&svg);
            let info = crate::bridge::format_eq_curve_info(&params, cutoff);
            Some((svg, fill, info, primary_last))
        }) else {
            return;
        };
        ui.set_eq_curve_svg(svg.into());
        ui.set_eq_curve_fill_svg(fill.into());
        ui.set_eq_curve_info(info.into());
        if p_name == "eq_low_gain" {
            ui.set_device_eq_gain_db(primary_last);
        }
    }

    pub(super) fn release(&self, weak: &slint::Weak<MainWindow>) {
        let ui = try_upgrade_ui!(weak);
        let taken = std::mem::replace(&mut *self.gesture.borrow_mut(), EqCurveGesture::Idle);
        let EqCurveGesture::Dragging {
            track_id,
            device_id,
            primary_name,
            primary_start,
            primary_last,
            secondary,
        } = taken
        else {
            return;
        };

        let Some(Some(ops)) = self.port.with_project(|project| {
            let track = project.tracks.get(&track_id)?;
            let mut ops = Vec::new();
            if primary_start.to_bits() != primary_last.to_bits()
                && let Some((slot_index, param_index, cur_val, _, _)) =
                    crate::bridge::find_device_param_address(track, device_id, primary_name)
                && cur_val.to_bits() == primary_start.to_bits()
            {
                ops.push(yeban_model::Op::SetParam {
                    target: yeban_model::AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        param_index,
                    },
                    old_val: primary_start,
                    new_val: primary_last,
                });
            }
            if let Some((sec_name, sec_start, sec_last)) = secondary
                && sec_start.to_bits() != sec_last.to_bits()
                && let Some((slot_index, param_index, cur_val, _, _)) =
                    crate::bridge::find_device_param_address(track, device_id, sec_name)
                && cur_val.to_bits() == sec_start.to_bits()
            {
                ops.push(yeban_model::Op::SetParam {
                    target: yeban_model::AutomationTarget::DeviceParam {
                        track_id,
                        slot_index,
                        param_index,
                    },
                    old_val: sec_start,
                    new_val: sec_last,
                });
            }
            Some(ops)
        }) else {
            refresh_undo_window(&ui, &self.port, true);
            return;
        };

        if !ops.is_empty()
            && self
                .port
                .commit_ops(now_ms(), "set device eq curve", ops)
                .is_err()
        {
            report_rejected(&ui, "EQ 曲线");
        }
        refresh_undo_window(&ui, &self.port, true);
    }
}

/// 装一台内置效果器的唯一实现体（展示轨与主总线共用；`effect` ＋ `target` 是唯一自变量）。
pub(super) fn insert_builtin_device(
    ui: &MainWindow,
    port: &UndoPort,
    effect: crate::bridge::BuiltinEffect,
    target: DeviceTarget,
) {
    let (commit_label, log_label) = match target {
        DeviceTarget::DisplayTrack => ("insert device", "装设备"),
        DeviceTarget::Master => ("insert master device", "给主总线装设备"),
    };
    let Some(ops) = port.with_project(|project| match target {
        DeviceTarget::DisplayTrack => {
            crate::bridge::device_insert_ops_on(display_track(ui, project), effect)
        }
        DeviceTarget::Master => crate::bridge::master_device_insert_ops(project, effect),
    }) else {
        report_rejected_with_reason(ui, log_label, "此刻没有活跃工程");
        return;
    };
    let ops = match ops {
        Ok(ops) => ops,
        Err(reason) => {
            report_rejected_with_reason(ui, log_label, reason);
            refresh_undo_window(ui, port, true);
            return;
        }
    };
    if port.commit_ops(now_ms(), commit_label, ops).is_err() {
        report_rejected(ui, log_label);
    } else {
        let target_label = match target {
            DeviceTarget::DisplayTrack => crate::tr!("当前轨"),
            DeviceTarget::Master => crate::tr!("主总线"),
        };
        update_toast(
            ui,
            crate::trf!("[设备] 已装 {} 到{}", effect.display_name(), target_label),
        );
    }
    if matches!(target, DeviceTarget::Master) {
        // 主总线设备卡不在展示轨设备架里；整份投影虽慢但这条路径不常走。
        refresh_undo_window(ui, port, true);
        return;
    }
    refresh_undo_window(ui, port, false);
    refresh_display_device_rack(ui, port);
}

/// 建一个**空 MIDI 片段**（控制台 Tab 3 的同一面板，任务单 `#163`）的写入面。
pub fn wire_clip_create(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    on_ui!(ui, on_clip_create, weak, port, move || {
        // T-FIX-2016820：双击建片段首帧计时探针（弱机复测按此名归因）。
        let _timing = crate::ui_timing::TimingScope::new("clip.create");
        let ui = upgrade_ui!(weak);
        let Some(ops_res) = port.with_project(|project| {
            crate::bridge::clip_create_ops_on(project, display_track(&ui, project))
        }) else {
            report_rejected_with_reason(&ui, "新建片段", "此刻没有活跃工程");
            return;
        };
        let ops = unwrap_ops_or_reject!(ops_res, &ui, &port, "新建片段");
        let created_clip_ulid = ops.iter().find_map(|op| match op {
            yeban_model::Op::AddClipPlacement { placement, .. } => {
                Some(placement.clip_id.to_canonical_string())
            }
            yeban_model::Op::AddClip { clip, .. } => Some(clip.id.to_canonical_string()),
            _ => None,
        });
        if port.commit_ops(now_ms(), "create midi clip", ops).is_err() {
            report_rejected(&ui, "新建片段");
            return;
        }
        // T-FIX-2016820：建空片段只改片段/时间轴面，只刷这两域（与
        // `reproject_roll` 同口径）；全量刷新在弱机上拖慢首帧。
        refresh_undo_window_domains(
            &ui,
            &port,
            Some(
                ProjectionDirtyDomains::SESSION_CLIPS
                    .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
            ),
        );
        if let Some(ulid) = created_clip_ulid {
            ui.set_selected_clip_ulid(ulid.clone().into());
            ui.set_selected_clip_ulids(strings(&[ulid]));
            ui.set_show_lower_dock(true);
            ui.invoke_apply_dock_tab("pianoroll".into());
        }
    });
}

/// EQ 滑块手势的中间态（**会话运行态**，不进 `.yeban`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum DeviceEqGesture {
    /// 没有手势。
    Idle,
    /// 正在拖：身份 / 起点 / 最近值 / 值域（来自契约）/ 是否真的动过。
    Dragging {
        /// 目标设备的身份（`DeviceDefinition::id`）—— 松手时按它重解析槽位。
        device_id: yeban_model::EntityId,
        /// 按下时的工程值（`old_val`）。
        start_db: f32,
        /// 最近一次算出的值（`new_val`）。
        last_db: f32,
        /// 值域下界 (dB)。
        min_db: f32,
        /// 值域上界 (dB)。
        max_db: f32,
        /// 是否收到过至少一次**改变数值**的 move。
        moved: bool,
    },
}

/// 滑块位置（0.0–1.0 归一化）→ dB：在**模型给的** `[min_db, max_db]` 上线性映射并夹紧。
pub(super) fn db_from_fraction(fraction: f32, min_db: f32, max_db: f32) -> f32 {
    let fraction = if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.5
    };
    min_db + fraction * (max_db - min_db)
}

/// 发送条（控制台 **Tab 3** 设备机架面板里的"发送"区）的**写入面**。
pub fn wire_send_strip(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let gesture = Rc::new(RefCell::new(SendGainGesture::Idle));

    ui.on_send_gain_grab({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |edge_id: SharedString, fraction: f32| {
            let Ok(edge_id) = edge_id.parse::<yeban_model::EntityId>() else {
                *gesture.borrow_mut() = SendGainGesture::Idle;
                return;
            };
            let selected = weak.upgrade().and_then(|ui| selected_track_id(&ui));
            let Some(Some((current_db, min_db, max_db))) = port.with_project(|project| {
                let track = crate::bridge::display_track(project, selected.as_deref());
                crate::bridge::send_gain_target_on(project, track, edge_id)
            }) else {
                *gesture.borrow_mut() = SendGainGesture::Idle;
                return;
            };
            let pressed_db = db_from_fraction(fraction, min_db, max_db);
            let moved = pressed_db.to_bits() != current_db.unwrap_or(0.0).to_bits();
            *gesture.borrow_mut() = SendGainGesture::Dragging {
                edge_id,
                start_db: current_db,
                last_db: pressed_db,
                min_db,
                max_db,
                moved,
            };
            if moved && let Some(ui) = weak.upgrade() {
                preview_send_gain(&ui, edge_id, pressed_db);
            }
        }
    });
    ui.on_send_gain_drag({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |_edge_id: SharedString, fraction: f32| {
            let ui = upgrade_ui!(weak);
            let (edge_id, next_db) = {
                let mut state = gesture.borrow_mut();
                let SendGainGesture::Dragging {
                    edge_id,
                    last_db,
                    min_db,
                    max_db,
                    moved,
                    ..
                } = &mut *state
                else {
                    return;
                };
                let next_db = db_from_fraction(fraction, *min_db, *max_db);
                if next_db.to_bits() == last_db.to_bits() {
                    return;
                }
                *last_db = next_db;
                *moved = true;
                (*edge_id, next_db)
            };
            preview_send_gain(&ui, edge_id, next_db);
        }
    });
    ui.on_send_gain_release({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |_edge_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let taken = std::mem::replace(&mut *gesture.borrow_mut(), SendGainGesture::Idle);
            let SendGainGesture::Dragging {
                edge_id,
                start_db,
                last_db,
                moved,
                ..
            } = taken
            else {
                return;
            };
            if !moved || last_db.to_bits() == start_db.unwrap_or(0.0).to_bits() {
                return;
            }
            let Some(target_res) = port.with_project(|project| {
                crate::bridge::send_gain_target_on(project, display_track(&ui, project), edge_id)
            }) else {
                eprintln!("[yeban-app] 发送增益提交：权威会话此刻没有活跃工程");
                refresh_undo_window(&ui, &port, true);
                return;
            };
            let Some((current_db, _, _)) = target_res else {
                refresh_undo_window(&ui, &port, true);
                return;
            };
            if current_db.map(f32::to_bits) != start_db.map(f32::to_bits) {
                eprintln!("[yeban-app] 发送增益提交被放弃：拖动期间工程值已变（陈旧基线）");
                refresh_undo_window(&ui, &port, true);
                return;
            }
            let op = yeban_model::Op::SetRoutingGain {
                edge_id,
                old_gain_db: start_db,
                new_gain_db: Some(last_db),
            };
            if port
                .commit_ops(now_ms(), "set send gain", vec![op])
                .is_err()
            {
                report_rejected(&ui, "发送增益");
            }
            refresh_undo_window(&ui, &port, true);
        }
    });

    on_ui!(
        ui,
        on_send_aux_select,
        weak,
        port,
        move |destination: SharedString| {
            let ui = try_upgrade_ui!(weak);
            let Some(valid_aux) = port.with_project(|project| {
                !destination.is_empty()
                    && crate::bridge::send_aux_target_by_id(project, &destination).is_some()
            }) else {
                report_rejected_with_reason(&ui, "发送目的地", "此刻没有活跃工程");
                return;
            };
            if !valid_aux {
                report_rejected_with_reason(
                    &ui,
                    "发送目的地",
                    crate::bridge::SEND_CREATE_INVALID_AUX_REASON,
                );
                refresh_undo_window(&ui, &port, true);
                return;
            }
            ui.set_send_aux_selected_id(destination);
            refresh_undo_window(&ui, &port, true);
        }
    );

    on_ui!(ui, on_send_create, weak, port, move || {
        let ui = upgrade_ui!(weak);
        let destination = ui.get_send_aux_selected_id();
        let Some(planned) = port.with_project(|project| {
            let track = some_or_return!(
                display_track(&ui, project),
                Err((
                    crate::bridge::SEND_CREATE_NO_TRACK_REASON.to_owned(),
                    false,
                    false,
                ))
            );
            match crate::bridge::send_create_ops_for(project, track, &destination) {
                Ok(ops) => Ok(ops),
                Err(reason) => {
                    let clear_selected = reason == crate::bridge::SEND_CREATE_INVALID_AUX_REASON
                        && crate::bridge::send_aux_target(project).is_none();
                    Err((reason, clear_selected, true))
                }
            }
        }) else {
            report_rejected_with_reason(&ui, "新建发送", "此刻没有活跃工程");
            return;
        };
        let ops = match planned {
            Ok(ops) => ops,
            Err((reason, clear_selected, should_refresh)) => {
                report_rejected_with_reason(&ui, "新建发送", &reason);
                if clear_selected {
                    ui.set_send_aux_selected_id(SharedString::default());
                }
                if should_refresh {
                    refresh_undo_window(&ui, &port, true);
                }
                return;
            }
        };
        if port.commit_ops(now_ms(), "create send", ops).is_err() {
            report_rejected(&ui, "新建发送");
        } else {
            // 成功后清掉手选：视图刷新会自动改选下一个未连接返回；
            // 若已全部连接则保持未选，避免刚成功就显示“该发送已存在”的误报。
            ui.set_send_aux_selected_id(SharedString::default());
        }
        refresh_undo_window(&ui, &port, true);
    });

    on_ui!(
        ui,
        on_send_remove,
        weak,
        port,
        move |edge_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Ok(edge_id) = edge_id.parse::<yeban_model::EntityId>() else {
                report_rejected_with_reason(&ui, "删除发送", "边身份不是合法的 ULID 文本");
                return;
            };
            let Some(edge_res) = port.with_project(|project| {
                let track = some_or_return!(
                    display_track(&ui, project),
                    Err((crate::tr!("没有可显示的音轨"), false))
                );
                let edge = some_or_return!(
                    project.routing_graph.edges.get(&edge_id).copied(),
                    Err((crate::tr!("那条路由边已经不存在"), true))
                );
                if edge.kind != yeban_model::RoutingKind::SendToAux || edge.source_node != track.id
                {
                    return Err((crate::tr!("不是展示轨的发送边"), true));
                }
                Ok(edge)
            }) else {
                report_rejected_with_reason(&ui, "删除发送", "此刻没有活跃工程");
                return;
            };
            let edge = match edge_res {
                Ok(edge) => edge,
                Err((reason, should_refresh)) => {
                    report_rejected_with_reason(&ui, "删除发送", &reason);
                    if should_refresh {
                        refresh_undo_window(&ui, &port, true);
                    }
                    return;
                }
            };
            let op = yeban_model::Op::DisconnectRouting {
                edge_id,
                previous_edge: edge,
            };
            if port.commit_ops(now_ms(), "remove send", vec![op]).is_err() {
                report_rejected(&ui, "删除发送");
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// 路由图的三条手势：断开 / 改线 / 新建连接（`RoutingGraphView` 的回调）。
pub fn wire_routing_graph(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();

    on_ui!(
        ui,
        on_route_disconnect,
        weak,
        port,
        move |edge_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Some(ops_res) =
                port.with_project(|project| crate::bridge::route_disconnect_ops(project, &edge_id))
            else {
                set_routing_status(&ui, "断开连线没有生效：此刻没有活跃工程");
                report_rejected_with_reason(&ui, "断开连线", "此刻没有活跃工程");
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(reason) => {
                    set_routing_status(&ui, &format!("断开连线没有生效：{reason}"));
                    report_rejected_with_reason(&ui, "断开连线", &reason);
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            match port.commit_ops(now_ms(), "disconnect routing", ops) {
                Ok(_) => set_routing_status(&ui, "已断开连线"),
                Err(err) => {
                    let reason = err.to_string();
                    set_routing_status(&ui, &format!("断开连线没有生效：{reason}"));
                    report_rejected_with_reason(&ui, "断开连线", &reason);
                }
            }
            refresh_undo_window(&ui, &port, true);
        }
    );

    on_ui!(
        ui,
        on_route_rewire,
        weak,
        port,
        move |edge_id: SharedString, dest_id: SharedString| {
            let ui = upgrade_ui!(weak);
            let Some(ops_res) = port.with_project(|project| {
                crate::bridge::route_rewire_ops(project, &edge_id, &dest_id)
            }) else {
                set_routing_status(&ui, "改线没有生效：此刻没有活跃工程");
                report_rejected_with_reason(&ui, "改线", "此刻没有活跃工程");
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(reason) => {
                    set_routing_status(&ui, &format!("改线没有生效：{reason}"));
                    report_rejected_with_reason(&ui, "改线", &reason);
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            match port.commit_ops(now_ms(), "rewire routing", ops) {
                Ok(_) => set_routing_status(&ui, "已改线"),
                Err(err) => {
                    let reason = err.to_string();
                    set_routing_status(&ui, &format!("改线没有生效：{reason}"));
                    report_rejected_with_reason(&ui, "改线", &reason);
                }
            }
            refresh_undo_window(&ui, &port, true);
        }
    );

    on_ui!(
        ui,
        on_route_connect,
        weak,
        port,
        move |dest_id: SharedString, kind: SharedString| {
            let ui = upgrade_ui!(weak);
            let Some(planned) = port.with_project(|project| {
                let track = display_track(&ui, project)?;
                let source_id = track.id.to_canonical_string();
                Some(crate::bridge::route_connect_ops(
                    project, &source_id, &dest_id, &kind,
                ))
            }) else {
                set_routing_status(&ui, "新建连接没有生效：此刻没有活跃工程");
                report_rejected_with_reason(&ui, "新建连接", "此刻没有活跃工程");
                return;
            };
            let Some(ops_res) = planned else {
                set_routing_status(&ui, "新建连接没有生效：没有可显示的音轨");
                report_rejected_with_reason(&ui, "新建连接", "没有可显示的音轨");
                return;
            };
            let ops = match ops_res {
                Ok(ops) => ops,
                Err(reason) => {
                    set_routing_status(&ui, &format!("新建连接没有生效：{reason}"));
                    report_rejected_with_reason(&ui, "新建连接", &reason);
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            // T-FIX-2016736 F2: 先同步置中间态再提交——提交后的全量重投影
            // （`refresh_undo_window`）在实测机上可达数百毫秒，首反馈不得等它。
            // 中间态只报“正在”，不谎报成功；提交结果仍由下面的分支如实置位。
            set_routing_status(&ui, "正在添加连接…");
            match port.commit_ops(now_ms(), "connect routing", ops) {
                Ok(_) => set_routing_status(&ui, "已添加连接"),
                Err(err) => {
                    let reason = err.to_string();
                    set_routing_status(&ui, &format!("新建连接没有生效：{reason}"));
                    report_rejected_with_reason(&ui, "新建连接", &reason);
                }
            }
            refresh_undo_window(&ui, &port, true);
        }
    );
}

/// 只写路由图的状态行（`routing-status`）；投影不覆盖它（与 `roll-edit-status` 同口径）。
pub(super) fn set_routing_status(ui: &MainWindow, status: &str) {
    ui.set_routing_status(status.into());
}

/// 宏滑块手势的状态机。
pub(super) enum MacroGesture {
    /// 没有手势。
    Idle,
    /// 正在拖某一条宏。
    Dragging {
        /// 按下那一刻的展示轨身份（`Op::SetMacro::track_id`）。
        track_id: yeban_model::EntityId,
        /// 宏在 `TrackV3::macros` 里的下标（`Op::SetMacro::macro_index`）。
        macro_index: usize,
        /// 按下时的工程值（`old_val`）。
        start_value: f32,
        /// 最近一次算出的值（`new_val`）。
        last_value: f32,
        /// 是否收到过至少一次**改变数值**的 move / 按下。
        moved: bool,
    },
}

/// 滑块比例 → 宏位置 0.0..=1.0（纯函数，可判据）。
pub(super) fn macro_value_from_fraction(fraction: f32) -> f32 {
    if !fraction.is_finite() {
        return 0.0;
    }
    (fraction.clamp(0.0, 1.0) * 100.0).round() / 100.0
}

/// 拖动期的**视觉预览**：就地改 `macro-values` / `macro-value-labels` 里那一格，⛔ 不碰工程、不重建 VecModel。
pub(super) fn preview_macro_value(ui: &MainWindow, macro_index: usize, value: f32) {
    let values_model = ui.get_macro_values();
    if macro_index >= values_model.row_count() {
        return;
    }
    if let Some(vec_model) = values_model.as_any().downcast_ref::<VecModel<f32>>() {
        vec_model.set_row_data(macro_index, value);
    } else {
        let mut values = read_lengths(&values_model);
        values[macro_index] = value;
        ui.set_macro_values(lengths(&values));
    }
    let labels_model = ui.get_macro_value_labels();
    if macro_index < labels_model.row_count() {
        let display = crate::bridge::macro_value_display(value);
        if let Some(vec_model) = labels_model
            .as_any()
            .downcast_ref::<VecModel<slint::SharedString>>()
        {
            vec_model.set_row_data(macro_index, display.into());
        } else {
            let mut labels = read_strings(&labels_model);
            labels[macro_index] = display;
            ui.set_macro_value_labels(strings(&labels));
        }
    }
}

/// 调制矩阵面板的写入面（`Op::SetModRoute` / `Op::RemoveModRoute`）。
pub fn wire_mod_panel(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    ui.on_mod_panel_cycle_source({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_mod_draft_source_kind((ui.get_mod_draft_source_kind() + 1) % 6);
            }
        }
    });
    ui.on_mod_panel_cycle_target({
        let weak = weak.clone();
        move || {
            if let Some(ui) = weak.clone().upgrade() {
                let next = (ui.get_mod_draft_target_kind() + 1) % 2;
                ui.set_mod_draft_target_kind(next);
                ui.set_mod_draft_depth(if next == 0 { -6.0 } else { 0.5 });
            }
        }
    });
    ui.on_mod_panel_adjust_rate({
        let weak = weak.clone();
        move |delta: f32| {
            if let Some(ui) = weak.upgrade() {
                let next = (ui.get_mod_draft_rate_hz() + delta).clamp(0.1, 20.0);
                ui.set_mod_draft_rate_hz((next * 10.0).round() / 10.0);
            }
        }
    });
    ui.on_mod_panel_adjust_depth({
        let weak = weak.clone();
        move |delta: f32| {
            if let Some(ui) = weak.upgrade() {
                let (lo, hi) = if ui.get_mod_draft_target_kind() == 0 {
                    (-48.0, 24.0)
                } else {
                    (-1.0, 1.0)
                };
                let next = (ui.get_mod_draft_depth() + delta).clamp(lo, hi);
                ui.set_mod_draft_depth((next * 100.0).round() / 100.0);
            }
        }
    });
    ui.on_mod_panel_add_route({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let source_kind = ui.get_mod_draft_source_kind();
            let target_kind = ui.get_mod_draft_target_kind();
            let rate_hz = ui.get_mod_draft_rate_hz().clamp(0.1, 20.0);
            let depth = ui.get_mod_draft_depth();
            let op_opt = port.with_project(|project| {
                let track = display_track(&ui, project)?;
                let source = match source_kind {
                    0 => yeban_model::ModSource::Lfo {
                        waveform: yeban_model::ModWaveform::Sine,
                        rate_hz,
                        phase: 0.0,
                    },
                    1 => yeban_model::ModSource::Lfo {
                        waveform: yeban_model::ModWaveform::Triangle,
                        rate_hz,
                        phase: 0.0,
                    },
                    2 => yeban_model::ModSource::Lfo {
                        waveform: yeban_model::ModWaveform::Saw,
                        rate_hz,
                        phase: 0.0,
                    },
                    3 => yeban_model::ModSource::Lfo {
                        waveform: yeban_model::ModWaveform::Square,
                        rate_hz,
                        phase: 0.0,
                    },
                    4 => yeban_model::ModSource::RandomSnh { rate_hz, seed: 1 },
                    _ => yeban_model::ModSource::EnvFollower {
                        source_track_id: track.id,
                        attack_ms: 10.0,
                        release_ms: 120.0,
                    },
                };
                let target = if target_kind == 0 {
                    yeban_model::AutomationTarget::TrackVolume { track_id: track.id }
                } else {
                    yeban_model::AutomationTarget::TrackPan { track_id: track.id }
                };
                let route_id = yeban_model::EntityId::new();
                Some(yeban_model::Op::SetModRoute {
                    route_id,
                    old_route: None,
                    new_route: yeban_model::ModRoute {
                        id: route_id,
                        source,
                        target,
                        depth: if depth.abs() < 1e-4 { -6.0 } else { depth },
                        enabled: true,
                    },
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "add modulation route", vec![op])
                    .is_ok()
            {
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(super::ProjectionDirtyDomains::DEVICES_ROUTING),
                );
            } else {
                report_rejected(&ui, "添加调制路由");
            }
        }
    });
    ui.on_mod_panel_toggle_route({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |rid_str| {
            let ui = upgrade_ui!(weak);
            let Ok(route_id) = rid_str.as_str().parse::<yeban_model::EntityId>() else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let old_route = project
                    .mod_routes
                    .iter()
                    .find(|r| r.id == route_id)?
                    .clone();
                let mut new_route = old_route.clone();
                new_route.enabled = !old_route.enabled;
                Some(yeban_model::Op::SetModRoute {
                    route_id,
                    old_route: Some(old_route),
                    new_route,
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "toggle modulation route", vec![op])
                    .is_ok()
            {
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(super::ProjectionDirtyDomains::DEVICES_ROUTING),
                );
            }
        }
    });
    ui.on_mod_panel_adjust_route_depth({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |rid_str, dir: f32| {
            let ui = upgrade_ui!(weak);
            let Ok(route_id) = rid_str.as_str().parse::<yeban_model::EntityId>() else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let old_route = project
                    .mod_routes
                    .iter()
                    .find(|r| r.id == route_id)?
                    .clone();
                let mut new_route = old_route.clone();
                let (step, lo, hi) = match old_route.target {
                    yeban_model::AutomationTarget::TrackPan { .. } => (0.1, -1.0, 1.0),
                    _ => (1.0, -48.0, 24.0),
                };
                new_route.depth = (old_route.depth + dir * step).clamp(lo, hi);
                Some(yeban_model::Op::SetModRoute {
                    route_id,
                    old_route: Some(old_route),
                    new_route,
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "adjust modulation depth", vec![op])
                    .is_ok()
            {
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(super::ProjectionDirtyDomains::DEVICES_ROUTING),
                );
            }
        }
    });
    ui.on_mod_panel_remove_route({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |rid_str| {
            let ui = upgrade_ui!(weak);
            let Ok(route_id) = rid_str.as_str().parse::<yeban_model::EntityId>() else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let old_route = project
                    .mod_routes
                    .iter()
                    .find(|r| r.id == route_id)?
                    .clone();
                Some(yeban_model::Op::RemoveModRoute {
                    route_id,
                    old_route,
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "remove modulation route", vec![op])
                    .is_ok()
            {
                refresh_undo_window_domains(
                    &ui,
                    &port,
                    Some(super::ProjectionDirtyDomains::DEVICES_ROUTING),
                );
            }
        }
    });
}

/// 和弦轨道编辑器的写入面（`Op::SetChords` + MIDI 自动识别）。
pub fn wire_chord_panel(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    ui.on_chord_panel_add({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |sym_str, beats: i32| {
            let ui = upgrade_ui!(weak);
            let symbol = sym_str.trim().to_string();
            if symbol.is_empty() {
                report_notice(&ui, &crate::tr!("和弦记号不能为空"), true);
                return;
            }
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let dur_ticks = u64::try_from(beats.max(1))
                .unwrap_or(4)
                .saturating_mul(yeban_model::PPQ);
            let op_opt = port.with_project(|project| {
                let old_chords = project.chords.clone();
                let mut new_chords = old_chords.clone();
                new_chords.push(yeban_model::ChordMarker {
                    id: yeban_model::EntityId::new(),
                    tick,
                    duration_ticks: dur_ticks,
                    symbol: symbol.clone(),
                });
                yeban_model::Op::SetChords {
                    old_chords,
                    new_chords,
                }
            });
            if let Some(op) = op_opt
                && port
                    .commit_ops(now_ms(), "add chord marker", vec![op])
                    .is_ok()
            {
                refresh_undo_window(&ui, &port, true);
            } else {
                report_rejected(&ui, "添加和弦标记");
            }
        }
    });
    ui.on_chord_panel_auto_detect({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let res = port.with_project(|project| {
                let detected = crate::bridge::detect_chords_from_midi_project(project);
                if detected.is_empty() {
                    return None;
                }
                let count = detected.len();
                Some((
                    count,
                    yeban_model::Op::SetChords {
                        old_chords: project.chords.clone(),
                        new_chords: detected,
                    },
                ))
            });
            match res {
                Some(Some((count, op))) => {
                    if port
                        .commit_ops(now_ms(), "auto detect chords", vec![op])
                        .is_ok()
                    {
                        refresh_undo_window(&ui, &port, true);
                        report_notice(&ui, &crate::trf!("已自动识别 {} 个和弦标记", count), false);
                    } else {
                        report_rejected(&ui, "自动识别和弦");
                    }
                }
                _ => report_notice(&ui, &crate::tr!("未在 MIDI 轨道中检测到可识别和弦"), true),
            }
        }
    });
    ui.on_chord_panel_clear({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let op_opt = port.with_project(|project| {
                if project.chords.is_empty() {
                    return None;
                }
                Some(yeban_model::Op::SetChords {
                    old_chords: project.chords.clone(),
                    new_chords: Vec::new(),
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "clear chord markers", vec![op])
                    .is_ok()
            {
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_chord_panel_delete({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |cid_str| {
            let ui = upgrade_ui!(weak);
            let Ok(cid) = cid_str.as_str().parse::<yeban_model::EntityId>() else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let old_chords = project.chords.clone();
                let new_chords: Vec<_> =
                    old_chords.iter().filter(|c| c.id != cid).cloned().collect();
                if new_chords.len() == old_chords.len() {
                    return None;
                }
                Some(yeban_model::Op::SetChords {
                    old_chords,
                    new_chords,
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "delete chord marker", vec![op])
                    .is_ok()
            {
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_chord_panel_jump({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |cid_str| {
            let ui = upgrade_ui!(weak);
            let Ok(cid) = cid_str.as_str().parse::<yeban_model::EntityId>() else {
                return;
            };
            if let Some(Some((tick, symbol))) = port.with_project(|project| {
                let c = project.chords.iter().find(|c| c.id == cid)?;
                Some((c.tick, c.symbol.clone()))
            }) {
                ui.set_playhead_ticks(i32::try_from(tick).unwrap_or(i32::MAX));
                ui.set_status_chord(symbol.into());
            }
        }
    });
    ui.on_chord_panel_add_lyric({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |text_raw| {
            let ui = upgrade_ui!(weak);
            let text = text_raw.trim().to_string();
            if text.is_empty() {
                report_notice(&ui, &crate::tr!("歌词内容不能为空"), true);
                return;
            }
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let op_opt = port.with_project(|project| {
                let old_lines = project.lyrics.clone();
                let mut new_lines = old_lines.clone();
                if let Some(existing) = new_lines.iter_mut().find(|l| l.start_tick == tick) {
                    existing.text = text.clone();
                } else {
                    new_lines.push(yeban_model::lyrics::LyricLine {
                        start_tick: tick,
                        text: text.clone(),
                    });
                    new_lines.sort_by_key(|l| l.start_tick);
                }
                yeban_model::Op::SetLyrics {
                    old_lines,
                    new_lines,
                    lrc_text: None,
                }
            });
            if let Some(op) = op_opt
                && port
                    .commit_ops(now_ms(), "add lyric line", vec![op])
                    .is_ok()
            {
                sync_lyric_rows(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            } else {
                report_rejected(&ui, "添加歌词");
            }
        }
    });
    ui.on_chord_panel_jump_lyric({
        let weak = weak.clone();
        move |lid_str| {
            let ui = upgrade_ui!(weak);
            if let Ok(tick) = lid_str.as_str().parse::<u64>() {
                ui.set_playhead_ticks(i32::try_from(tick).unwrap_or(i32::MAX));
            }
        }
    });
    ui.on_chord_panel_delete_lyric({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |lid_str| {
            let ui = upgrade_ui!(weak);
            let Ok(tick) = lid_str.as_str().parse::<u64>() else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let old_lines = project.lyrics.clone();
                let new_lines: Vec<_> = old_lines
                    .iter()
                    .filter(|l| l.start_tick != tick)
                    .cloned()
                    .collect();
                if new_lines.len() == old_lines.len() {
                    return None;
                }
                Some(yeban_model::Op::SetLyrics {
                    old_lines,
                    new_lines,
                    lrc_text: None,
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "delete lyric line", vec![op])
                    .is_ok()
            {
                sync_lyric_rows(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_chord_panel_clear_lyrics({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let op_opt = port.with_project(|project| {
                if project.lyrics.is_empty() {
                    return None;
                }
                Some(yeban_model::Op::SetLyrics {
                    old_lines: project.lyrics.clone(),
                    new_lines: Vec::new(),
                    lrc_text: None,
                })
            });
            if let Some(Some(op)) = op_opt
                && port.commit_ops(now_ms(), "clear lyrics", vec![op]).is_ok()
            {
                sync_lyric_rows(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    sync_lyric_rows(ui, port);
}

/// Syncs `project.lyrics` rows into `chord_panel`'s lyrics tab.
pub fn sync_lyric_rows(ui: &MainWindow, port: &UndoPort) {
    let rows = port
        .with_project(|project| {
            let mut ids = Vec::with_capacity(project.lyrics.len());
            let mut texts = Vec::with_capacity(project.lyrics.len());
            let mut positions = Vec::with_capacity(project.lyrics.len());
            for line in &project.lyrics {
                let bar = line.start_tick / (yeban_model::PPQ * 4) + 1;
                let beat = (line.start_tick / yeban_model::PPQ) % 4 + 1;
                ids.push(SharedString::from(line.start_tick.to_string()));
                texts.push(SharedString::from(line.text.as_str()));
                positions.push(SharedString::from(format!("{bar}.{beat}")));
            }
            (ids, texts, positions)
        })
        .unwrap_or_default();
    ui.set_lyric_item_ids(ModelRc::new(VecModel::from(rows.0)));
    ui.set_lyric_item_texts(ModelRc::new(VecModel::from(rows.1)));
    ui.set_lyric_item_positions(ModelRc::new(VecModel::from(rows.2)));
}

/// Syncs the selected clip placement's `TakeGroup` into `takes_panel.slint`.
pub fn sync_takes_panel(ui: &MainWindow, port: &UndoPort) {
    let raw = ui.get_selected_clip_ulid().to_string();
    let placement_id = raw.parse::<yeban_model::EntityId>().ok();
    let data = port.with_project(|project| {
        let pid = placement_id?;
        let (_, placement) = project
            .tracks
            .values()
            .find_map(|t| t.clips.get(&pid).map(|p| (t.id, p)))?;
        let clip_name = project
            .clip_pool
            .get(&placement.clip_id)
            .map_or_else(String::new, |c| c.name.clone());
        if let Some(group) = project.take_groups.get(&pid) {
            let ids: Vec<SharedString> = group
                .takes
                .iter()
                .map(|id| SharedString::from(id.to_canonical_string()))
                .collect();
            let labels: Vec<SharedString> = group
                .takes
                .iter()
                .map(|id| {
                    project.clip_pool.get(id).map_or_else(
                        || SharedString::from("Take"),
                        |c| SharedString::from(c.name.as_str()),
                    )
                })
                .collect();
            let comp_labels: Vec<SharedString> = group
                .comp_regions
                .iter()
                .enumerate()
                .map(|(idx, r)| {
                    SharedString::from(format!(
                        "#{} · {}–{} tick → Take {}",
                        idx + 1,
                        r.start_tick,
                        r.end_tick,
                        r.take + 1
                    ))
                })
                .collect();
            Some((
                clip_name,
                ids,
                labels,
                i32::try_from(group.active_take).unwrap_or(0),
                i32::try_from(group.comp_regions.len()).unwrap_or(0),
                comp_labels,
                String::new(),
            ))
        } else {
            Some((
                clip_name,
                Vec::new(),
                Vec::new(),
                0,
                0,
                Vec::new(),
                crate::tr!("未建组（点击上方按钮复制新增候选 Take）"),
            ))
        }
    });
    match data {
        Some(Some((name, ids, labels, active, comp_count, comp_labels, status))) => {
            ui.set_takes_clip_name(name.into());
            ui.set_takes_ids(ModelRc::new(VecModel::from(ids)));
            ui.set_takes_labels(ModelRc::new(VecModel::from(labels)));
            ui.set_takes_active_index(active);
            ui.set_takes_comp_count(comp_count);
            ui.set_takes_comp_labels(ModelRc::new(VecModel::from(comp_labels)));
            ui.set_takes_status_text(status.into());
        }
        _ => {
            ui.set_takes_clip_name("".into());
            ui.set_takes_ids(ModelRc::default());
            ui.set_takes_labels(ModelRc::default());
            ui.set_takes_active_index(0);
            ui.set_takes_comp_count(0);
            ui.set_takes_comp_labels(ModelRc::default());
            ui.set_takes_status_text(crate::tr!("请先选中一条片段").into());
        }
    }
}

/// Wires `takes_panel.slint` callbacks to `Op::SetClipTakes`.
pub fn wire_takes_panel(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    ui.on_takes_panel_select({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |idx: i32| {
            let ui = upgrade_ui!(weak);
            let Ok(pid) = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
            else {
                return;
            };
            let take_idx = u32::try_from(idx.max(0)).unwrap_or(0);
            let op_opt = port.with_project(|project| {
                let (track_id, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let old_group = project.take_groups.get(&pid)?.clone();
                let new_clip_id = old_group.clip_of(take_idx)?;
                let mut new_group = old_group.clone();
                new_group.active_take = take_idx;
                Some(yeban_model::Op::SetClipTakes {
                    track_id,
                    placement_id: pid,
                    old_clip_id: placement.clip_id,
                    new_clip_id,
                    old_group: Some(old_group),
                    new_group: Some(new_group),
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "switch active take", vec![op])
                    .is_ok()
            {
                sync_takes_panel(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_takes_panel_duplicate({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let Ok(pid) = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
            else {
                ui.set_takes_status_text(crate::tr!("请先选中一条片段").into());
                return;
            };
            let precheck = port.with_project(|project| {
                let (_, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let source = project.clip_pool.get(&placement.clip_id)?;
                if !matches!(source.content, yeban_model::ClipContent::Audio { .. }) {
                    return Some(Err(crate::tr!("多录音条组目前仅支持音频片段")));
                }
                if placement.loop_repeat().is_some() {
                    return Some(Err(crate::tr!("循环片段暂不支持多录音条组，请先关闭循环")));
                }
                Some(Ok(()))
            });
            if let Some(Some(Err(msg))) = precheck {
                ui.set_takes_status_text(msg.into());
                return;
            }
            let ops_opt = port.with_project(|project| {
                let (track_id, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let source = project.clip_pool.get(&placement.clip_id)?;
                let new_clip_id = yeban_model::EntityId::new();
                let existing = project.take_groups.get(&pid).cloned();
                let next_num = existing.as_ref().map_or(2, |g| g.takes.len() + 1);
                let new_clip = yeban_model::ClipPoolEntry {
                    id: new_clip_id,
                    name: format!("{} (Take {next_num})", source.name),
                    content: source.content.clone(),
                };
                let (old_group, new_group) = match existing {
                    Some(g) => {
                        let mut next = g.clone();
                        next.takes.push(new_clip_id);
                        next.active_take = u32::try_from(next.takes.len() - 1).unwrap_or(0);
                        (Some(g), next)
                    }
                    None => (
                        None,
                        yeban_model::TakeGroup {
                            id: pid,
                            takes: vec![placement.clip_id, new_clip_id],
                            active_take: 1,
                            comp_regions: Vec::new(),
                        },
                    ),
                };
                Some(vec![
                    yeban_model::Op::AddClip { clip: new_clip },
                    yeban_model::Op::SetClipTakes {
                        track_id,
                        placement_id: pid,
                        old_clip_id: placement.clip_id,
                        new_clip_id,
                        old_group,
                        new_group: Some(new_group),
                    },
                ])
            });
            if let Some(Some(ops)) = ops_opt
                && port.commit_ops(now_ms(), "duplicate take", ops).is_ok()
            {
                sync_takes_panel(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            } else {
                report_rejected(&ui, "复制 Take");
            }
        }
    });
    ui.on_takes_panel_comp_at_playhead({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |idx: i32| {
            let ui = upgrade_ui!(weak);
            let Ok(pid) = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
            else {
                return;
            };
            let take_idx = u32::try_from(idx.max(0)).unwrap_or(0);
            let playhead_ticks = ui.get_playhead_ticks().max(0) as u64;
            let op_opt = port.with_project(|project| {
                let (track_id, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let old_group = project.take_groups.get(&pid)?.clone();
                if take_idx as usize >= old_group.takes.len() {
                    return None;
                }
                let clip_len = placement.duration_ticks;
                if clip_len == 0 {
                    return None;
                }
                let split = if playhead_ticks > placement.start_tick
                    && playhead_ticks < placement.start_tick.saturating_add(clip_len)
                {
                    playhead_ticks - placement.start_tick
                } else {
                    clip_len / 2
                };
                let mut next_regions: Vec<yeban_model::project::CompRegion> = Vec::new();
                if old_group.comp_regions.is_empty() && split > 0 {
                    next_regions.push(yeban_model::project::CompRegion {
                        start_tick: 0,
                        end_tick: split,
                        take: old_group.active_take,
                    });
                } else {
                    for r in &old_group.comp_regions {
                        if r.end_tick <= split {
                            next_regions.push(*r);
                        } else if r.start_tick < split {
                            next_regions.push(yeban_model::project::CompRegion {
                                start_tick: r.start_tick,
                                end_tick: split,
                                take: r.take,
                            });
                        }
                    }
                }
                if split < clip_len {
                    next_regions.push(yeban_model::project::CompRegion {
                        start_tick: split,
                        end_tick: clip_len,
                        take: take_idx,
                    });
                }
                let mut new_group = old_group.clone();
                new_group.comp_regions = next_regions;
                Some(yeban_model::Op::SetClipTakes {
                    track_id,
                    placement_id: pid,
                    old_clip_id: placement.clip_id,
                    new_clip_id: placement.clip_id,
                    old_group: Some(old_group),
                    new_group: Some(new_group),
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "add comp region at playhead", vec![op])
                    .is_ok()
            {
                sync_takes_panel(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_takes_panel_remove_comp({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move |region_idx: i32| {
            let ui = upgrade_ui!(weak);
            let Ok(pid) = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
            else {
                return;
            };
            let Ok(idx) = usize::try_from(region_idx) else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let (track_id, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let old_group = project.take_groups.get(&pid)?.clone();
                if idx >= old_group.comp_regions.len() {
                    return None;
                }
                let mut new_group = old_group.clone();
                new_group.comp_regions.remove(idx);
                Some(yeban_model::Op::SetClipTakes {
                    track_id,
                    placement_id: pid,
                    old_clip_id: placement.clip_id,
                    new_clip_id: placement.clip_id,
                    old_group: Some(old_group),
                    new_group: Some(new_group),
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "remove comp region", vec![op])
                    .is_ok()
            {
                sync_takes_panel(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_takes_panel_clear_comp({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let Ok(pid) = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
            else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let (track_id, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let old_group = project.take_groups.get(&pid)?.clone();
                if old_group.comp_regions.is_empty() {
                    return None;
                }
                let mut new_group = old_group.clone();
                new_group.comp_regions.clear();
                Some(yeban_model::Op::SetClipTakes {
                    track_id,
                    placement_id: pid,
                    old_clip_id: placement.clip_id,
                    new_clip_id: placement.clip_id,
                    old_group: Some(old_group),
                    new_group: Some(new_group),
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "clear comp regions", vec![op])
                    .is_ok()
            {
                sync_takes_panel(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
    ui.on_takes_panel_dissolve({
        let weak = weak.clone();
        let port = Rc::clone(port);
        move || {
            let ui = upgrade_ui!(weak);
            let Ok(pid) = ui
                .get_selected_clip_ulid()
                .as_str()
                .parse::<yeban_model::EntityId>()
            else {
                return;
            };
            let op_opt = port.with_project(|project| {
                let (track_id, placement) = project
                    .tracks
                    .values()
                    .find_map(|t| t.clips.get(&pid).map(|p| (t.id, *p)))?;
                let old_group = project.take_groups.get(&pid)?.clone();
                Some(yeban_model::Op::SetClipTakes {
                    track_id,
                    placement_id: pid,
                    old_clip_id: placement.clip_id,
                    new_clip_id: placement.clip_id,
                    old_group: Some(old_group),
                    new_group: None,
                })
            });
            if let Some(Some(op)) = op_opt
                && port
                    .commit_ops(now_ms(), "dissolve take group", vec![op])
                    .is_ok()
            {
                sync_takes_panel(&ui, &port);
                refresh_undo_window(&ui, &port, true);
            }
        }
    });
}

/// Wires `backup_restore_dialog.slint` row restore selection.
///
/// Restores the selected `.bak` / `.bak.<n>` file back to the main `.yeban`
/// project path (quarantining any corrupt main file first) so that subsequent
/// saves write to the main project rather than overwriting the backup itself.
pub fn wire_backup_restore(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_backup_restore_select(move |idx: i32| {
        let ui = upgrade_ui!(weak);
        let paths = ui.get_backup_restore_paths();
        let Ok(row_idx) = usize::try_from(idx) else {
            return;
        };
        let Some(selected) = slint::Model::row_data(&paths, row_idx) else {
            return;
        };
        let backup_path = std::path::PathBuf::from(selected.as_str());
        ui.set_backup_restore_open(false);
        let target_path = {
            let explicit = ui.get_backup_restore_project_path();
            let p = std::path::PathBuf::from(explicit.as_str());
            if !explicit.is_empty() && !crate::autosave::is_backup_path(&p) {
                p
            } else if let Some(derived) = crate::autosave::project_path_from_backup(&backup_path) {
                derived
            } else {
                update_toast(
                    &ui,
                    crate::trf!("无法推导主工程路径：{}", backup_path.display()),
                );
                return;
            }
        };
        if let Err(err) = crate::open::open_project_document_file(
            &backup_path,
            &crate::open::ProjectOpenOptions::default(),
        ) {
            update_toast(
                &ui,
                crate::trf!(
                    "备份文件损坏，无法恢复：{} ({})",
                    backup_path.display(),
                    err
                ),
            );
            return;
        }
        if target_path.exists() {
            let mut quarantine = target_path.with_extension("yeban.corrupt");
            let mut suffix = 1u32;
            while quarantine.exists() {
                quarantine = target_path.with_extension(format!("yeban.corrupt.{suffix}"));
                suffix += 1;
            }
            if let Err(err) = std::fs::copy(&target_path, &quarantine) {
                update_toast(
                    &ui,
                    crate::trf!("无法备份原工程文件：{} ({})", target_path.display(), err),
                );
                return;
            }
        }
        if let Err(err) = std::fs::copy(&backup_path, &target_path) {
            update_toast(
                &ui,
                crate::trf!(
                    "从备份恢复失败：{} → {} ({})",
                    backup_path.display(),
                    target_path.display(),
                    err
                ),
            );
            return;
        }
        if !super::project_io::reload_project_from_disk(&ui, &target_path) {
            update_toast(
                &ui,
                crate::trf!("从备份恢复失败：{}", target_path.display()),
            );
        } else {
            update_toast(
                &ui,
                crate::trf!(
                    "已从备份 {} 恢复至 {}",
                    backup_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("backup"),
                    target_path.display()
                ),
            );
        }
    });
}

/// 宏面板的**写入面**：一个滑块手势 = **恰好一次** [`UndoPort::commit_ops`]
pub fn wire_macro_panel(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let gesture = Rc::new(RefCell::new(MacroGesture::Idle));

    ui.on_macro_grab({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |macro_index: i32, fraction: f32| {
            *gesture.borrow_mut() = MacroGesture::Idle;
            let macro_index = ok_or_return!(usize::try_from(macro_index));
            let ui = upgrade_ui!(weak);
            let Some(Some((track_id, start_value))) = port.with_project(|project| {
                let track = display_track(&ui, project)?;
                let macro_parameter = track.macros.get(macro_index)?;
                Some((track.id, macro_parameter.value))
            }) else {
                return;
            };
            let pressed = macro_value_from_fraction(fraction);
            let moved = pressed.to_bits() != start_value.to_bits();
            *gesture.borrow_mut() = MacroGesture::Dragging {
                track_id,
                macro_index,
                start_value,
                last_value: pressed,
                moved,
            };
            if moved {
                preview_macro_value(&ui, macro_index, pressed);
            }
        }
    });
    ui.on_macro_drag({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        move |_macro_index: i32, fraction: f32| {
            let ui = upgrade_ui!(weak);
            let (index, next_value) = {
                let mut state = gesture.borrow_mut();
                let MacroGesture::Dragging {
                    macro_index,
                    last_value,
                    moved,
                    ..
                } = &mut *state
                else {
                    return;
                };
                let next_value = macro_value_from_fraction(fraction);
                if next_value.to_bits() == last_value.to_bits() {
                    return;
                }
                *last_value = next_value;
                *moved = true;
                (*macro_index, next_value)
            };
            preview_macro_value(&ui, index, next_value);
        }
    });
    ui.on_macro_release({
        let weak = weak.clone();
        let gesture = Rc::clone(&gesture);
        let port = Rc::clone(port);
        move |_macro_index: i32| {
            let ui = upgrade_ui!(weak);
            let taken = std::mem::replace(&mut *gesture.borrow_mut(), MacroGesture::Idle);
            let MacroGesture::Dragging {
                track_id,
                macro_index,
                start_value,
                last_value,
                moved,
            } = taken
            else {
                return;
            };
            if !moved || last_value.to_bits() == start_value.to_bits() {
                return;
            }
            let Some(checked) = port.with_project(|project| {
                let track = some_or_return!(
                    display_track(&ui, project),
                    Err(crate::tr!("[yeban-app] 宏位置提交被放弃：没有可显示的音轨"))
                );
                if track.id != track_id {
                    return Err(crate::tr!(
                        "[yeban-app] 宏位置提交被放弃：拖动期间展示轨已变"
                    ));
                }
                let current = some_or_return!(
                    track.macros.get(macro_index),
                    Err(crate::tr!("[yeban-app] 宏位置提交被放弃：宏已不存在"))
                );
                Ok(current.value)
            }) else {
                eprintln!("[yeban-app] 宏位置提交：权威会话此刻没有活跃工程");
                refresh_undo_window(&ui, &port, true);
                return;
            };
            let current_value = match checked {
                Ok(v) => v,
                Err(msg) => {
                    eprintln!("{msg}");
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            if current_value.to_bits() != start_value.to_bits() {
                eprintln!("[yeban-app] 宏位置提交被放弃：拖动期间工程值已变（陈旧基线）");
                refresh_undo_window(&ui, &port, true);
                return;
            }
            #[cfg(feature = "in-process-mcp")]
            let Some(plan_res) = port.with_project(|project| {
                yeban_mcp::domain::macros::plan(project, &track_id, macro_index, last_value)
            }) else {
                return;
            };
            #[cfg(feature = "in-process-mcp")]
            let ops = match plan_res {
                Ok(plan) => plan.ops,
                Err(error) => {
                    eprintln!("[yeban-app] 宏位置提交被放弃：级联规划失败 {error:?}");
                    report_rejected(&ui, "宏位置");
                    refresh_undo_window(&ui, &port, true);
                    return;
                }
            };
            #[cfg(not(feature = "in-process-mcp"))]
            let ops = {
                eprintln!("[yeban-app] 本构建没有 in-process-mcp：宏位置只写文档，不展开级联");
                vec![yeban_model::Op::SetMacro {
                    track_id,
                    macro_index,
                    old_val: start_value,
                    new_val: last_value,
                }]
            };
            if port.commit_ops(now_ms(), "set macro", ops).is_err() {
                report_rejected(&ui, "宏位置");
            }
            refresh_undo_window(&ui, &port, true);
        }
    });

    on_ui!(
        ui,
        on_macro_mapping_open,
        weak,
        port,
        move |macro_index: i32| {
            let ui = upgrade_ui!(weak);
            if macro_index < 0 {
                return;
            }
            ui.set_macro_mapping_edit_macro(macro_index);
            ui.set_macro_mapping_selected(-1);
            ui.set_macro_mapping_status(SharedString::from(""));
            refresh_macro_mapping_editor(&ui, &port);
        }
    );
    on_ui!(ui, on_macro_mapping_select, weak, move |selected: i32| {
        let ui = upgrade_ui!(weak);
        ui.set_macro_mapping_selected(if selected < 0 { -1 } else { selected });
    });
    on_ui!(
        ui,
        on_macro_mapping_remove,
        weak,
        port,
        move |mapping_index: i32| {
            let mapping_index = ok_or_return!(usize::try_from(mapping_index));
            let ui = upgrade_ui!(weak);
            commit_macro_mapping_edit(
                &ui,
                &port,
                "remove macro mapping",
                "已删除映射",
                |current| crate::bridge::remove_macro_mapping(current, mapping_index),
            );
        }
    );
    on_ui!(
        ui,
        on_macro_mapping_target,
        weak,
        port,
        move |key: SharedString| {
            let ui = upgrade_ui!(weak);
            let macro_index = ok_or_return!(usize::try_from(ui.get_macro_mapping_edit_macro()));
            let Some(Some(choice_opt)) = port.with_project(|project| {
                let track = display_track(&ui, project)?;
                Some(
                    crate::bridge::macro_mapping_choices_in(
                        project,
                        track,
                        macro_index,
                        current_language(),
                    )
                    .into_iter()
                    .find(|choice| choice.key == key.as_str()),
                )
            }) else {
                return;
            };
            let Some(choice) = choice_opt else {
                ui.set_macro_mapping_status(SharedString::from("该映射目标已不存在：工程未改"));
                refresh_macro_mapping_editor(&ui, &port);
                return;
            };
            let selected = ui.get_macro_mapping_selected();
            if selected < 0 {
                commit_macro_mapping_edit(
                    &ui,
                    &port,
                    "add macro mapping",
                    "已建立映射",
                    |current| crate::bridge::add_macro_mapping(current, choice.target),
                );
            } else {
                let index = ok_or_return!(usize::try_from(selected));
                commit_macro_mapping_edit(
                    &ui,
                    &port,
                    "rebind macro mapping",
                    "已改绑映射",
                    |current| crate::bridge::rebind_macro_mapping(current, index, choice.target),
                );
            }
        }
    );
    on_ui!(ui, on_macro_mapping_close, weak, move || {
        let ui = upgrade_ui!(weak);
        clear_macro_mapping_editor(&ui);
    });
}

/// 清空映射编辑器的三组数组并把编辑器关掉（工程 / 展示轨 / 宏下标失效时的唯一收尾）。
pub(super) fn clear_macro_mapping_editor(ui: &MainWindow) {
    ui.set_macro_mapping_edit_macro(-1);
    ui.set_macro_mapping_selected(-1);
    ui.set_macro_mapping_labels(strings(&[]));
    ui.set_macro_mapping_depth_labels(strings(&[]));
    ui.set_macro_mapping_target_keys(strings(&[]));
    ui.set_macro_mapping_target_labels(strings(&[]));
}

/// 把**当时**的工程投影进映射编辑器（打开 / 每次提交之后都走这一条）。
pub(super) fn refresh_macro_mapping_editor(ui: &MainWindow, port: &UndoPort) {
    let Ok(macro_index) = usize::try_from(ui.get_macro_mapping_edit_macro()) else {
        clear_macro_mapping_editor(ui);
        return;
    };
    let Some(data) = port.with_project(|project| {
        let track = display_track(ui, project)?;
        let macro_parameter = track.macros.get(macro_index)?;
        let mappings = &macro_parameter.mappings;
        let choice_rows = crate::bridge::macro_mapping_choices_in(
            project,
            track,
            macro_index,
            current_language(),
        );
        let labels = mappings
            .iter()
            .map(|mapping| {
                crate::bridge::automation_target_display_in(&mapping.target, current_language())
            })
            .collect::<Vec<_>>();
        let depth_labels = mappings
            .iter()
            .map(|mapping| crate::bridge::macro_depth_display(mapping.depth))
            .collect::<Vec<_>>();
        let target_keys = choice_rows
            .iter()
            .map(|choice| choice.key.clone())
            .collect::<Vec<_>>();
        let target_labels = choice_rows
            .iter()
            .map(|choice| choice.label.clone())
            .collect::<Vec<_>>();
        Some((
            labels,
            depth_labels,
            target_keys,
            target_labels,
            mappings.len(),
        ))
    }) else {
        eprintln!("[yeban-app] 映射编辑器没有可投影的工程：权威会话此刻没有活跃工程");
        clear_macro_mapping_editor(ui);
        return;
    };
    let Some((labels, depth_labels, target_keys, target_labels, mapping_count)) = data else {
        clear_macro_mapping_editor(ui);
        return;
    };
    ui.set_macro_mapping_labels(strings(&labels));
    ui.set_macro_mapping_depth_labels(strings(&depth_labels));
    ui.set_macro_mapping_target_keys(strings(&target_keys));
    ui.set_macro_mapping_target_labels(strings(&target_labels));
    if ui.get_macro_mapping_selected() >= i32::try_from(mapping_count).unwrap_or(i32::MAX) {
        ui.set_macro_mapping_selected(-1);
    }
}

/// 宏映射编辑的**唯一**提交口：一次手势 = 恰好一次 [`UndoPort::commit_ops`]，
pub(super) fn commit_macro_mapping_edit<F>(
    ui: &MainWindow,
    port: &UndoPort,
    label: &str,
    success: &str,
    mutation: F,
) where
    F: FnOnce(
        &[yeban_model::project::MacroMapping],
    ) -> Option<Vec<yeban_model::project::MacroMapping>>,
{
    let macro_index = ok_or_return!(usize::try_from(ui.get_macro_mapping_edit_macro()));
    let Some(extracted) = port.with_project(|project| {
        let track = display_track(ui, project)?;
        Some(
            track
                .macros
                .get(macro_index)
                .map(|macro_parameter| (track.id, macro_parameter.mappings.clone())),
        )
    }) else {
        return;
    };
    let macro_opt = some_or_return!(extracted);
    let Some((track_id, old_mappings)) = macro_opt else {
        clear_macro_mapping_editor(ui);
        return;
    };
    let Some(new_mappings) = mutation(&old_mappings) else {
        ui.set_macro_mapping_status(SharedString::from(
            "这一步没有改动：目标已存在、没有变化或下标已失效；工程未改",
        ));
        return;
    };
    let op = yeban_model::Op::SetMacroMappings {
        track_id,
        macro_index,
        old_mappings,
        new_mappings,
    };
    if port.commit_ops(now_ms(), label, vec![op]).is_err() {
        report_rejected(ui, "宏映射");
        ui.set_macro_mapping_status(SharedString::from("宏映射没有生效：模型拒绝了这次修改"));
    } else {
        ui.set_macro_mapping_status(SharedString::from(success));
    }
    refresh_undo_window(ui, port, true);
    refresh_macro_mapping_editor(ui, port);
}

/// 轨 / 路由段（控制台 **Tab 3** 里与发送条**同一面板**）的**写入面**。
pub fn wire_track_strip(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();

    on_ui!(ui, on_track_create_midi, weak, port, move || {
        let ui = upgrade_ui!(weak);
        create_track(&ui, &port, crate::bridge::NewTrackKind::Midi);
    });
    on_ui!(ui, on_track_create_audio, weak, port, move || {
        let ui = upgrade_ui!(weak);
        create_track(&ui, &port, crate::bridge::NewTrackKind::Audio);
    });
    on_ui!(ui, on_track_create_aux, weak, port, move || {
        let ui = upgrade_ui!(weak);
        create_track(&ui, &port, crate::bridge::NewTrackKind::AuxReturn);
    });

    on_ui!(ui, on_track_delete, weak, port, move || {
        let ui = upgrade_ui!(weak);
        if !port.has_project() {
            eprintln!("[yeban-app] 删除轨：权威会话此刻没有活跃工程");
            report_notice(
                &ui,
                &crate::tr!("删除轨道没有生效：当前没有打开工程。"),
                true,
            );
            return;
        }
        delete_current_track(&ui, &port);
    });

    on_ui!(ui, on_track_duplicate, weak, port, move || {
        let ui = upgrade_ui!(weak);
        if !port.has_project() {
            crate::etr!("[yeban-app] 复制轨：权威会话此刻没有活跃工程");
            report_notice(
                &ui,
                &crate::tr!("复制轨道没有生效：当前没有打开工程。"),
                true,
            );
            return;
        }
        duplicate_current_track(&ui, &port);
    });
}

/// 删除**当前展示轨**的唯一实现体（按钮 `track-delete` 与 `Del` 键共用）。
pub(super) fn delete_current_track(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    // T-FIX-2020528：多选轨道时菜单/Del 删除全部选中轨，不再静默只删聚焦轨。
    // T-FIX-2020976：与横幅批量删除共用同一入口与回执。
    let multi_ids = multi_selected_track_ids(ui);
    if multi_ids.len() > 1 {
        return delete_selected_tracks_batch(ui, port, &multi_ids);
    }
    let (ops_res, deleted) = some_or_return!(
        port.with_project(|project| {
            let target = display_track(ui, project);
            let name = target.map(|track| track.name.clone()).unwrap_or_default();
            (crate::bridge::track_delete_ops_on(project, target), name)
        }),
        false
    );
    let ops = match ops_res {
        Ok(ops) => ops,
        Err(reason) => {
            report_notice(ui, &crate::trf!("删除当前轨被拒绝：{}", reason), true);
            refresh_undo_window(ui, port, true);
            return false;
        }
    };
    if ops.is_empty() {
        report_notice(
            ui,
            &crate::tr!("删除当前轨没有生效：没有可删除的展示轨（主总线不可删除）。"),
            true,
        );
        refresh_undo_window(ui, port, true);
        return false;
    }
    if port.commit_ops(now_ms(), "delete track", ops).is_err() {
        report_rejected(ui, "删除轨道");
        return false;
    }
    report_notice(
        ui,
        &crate::trf!("已删除轨道「{}」（Ctrl+Z 可撤销）", deleted),
        false,
    );
    refresh_undo_window(ui, port, true);
    true
}

/// 复制**当前展示轨**的唯一实现体（右键菜单 / 轨道菜单 / 命令面板共用，
/// T-FIX-2019626 F1）：ops 构造在 `bridge::track_duplicate_ops`，成功与
/// 拒绝都响亮 toast，提交走 `commit_ops` 入撤销栈。
pub(super) fn duplicate_current_track(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    let planned = port.with_project(|project| {
        let target = display_track(ui, project);
        let Some(target) = target else {
            return Err(crate::tr!(
                "复制轨道被拒绝：没有可复制的展示轨（主总线不可复制）。"
            ));
        };
        let source_name = target.name.clone();
        crate::bridge::track_duplicate_ops(project, target.id)
            .map(|(new_id, new_name, ops)| (source_name, new_id, new_name, ops))
    });
    let (source_name, new_id, new_name, ops) = match planned {
        Some(Ok(planned)) => planned,
        Some(Err(reason)) => {
            report_notice(ui, &reason, true);
            refresh_undo_window(ui, port, true);
            return false;
        }
        None => {
            report_notice(
                ui,
                &crate::tr!("复制轨道没有生效：当前没有打开工程。"),
                true,
            );
            return false;
        }
    };
    if port.commit_ops(now_ms(), "duplicate track", ops).is_err() {
        report_rejected(ui, "复制轨道");
        return false;
    }
    ui.set_selected_track_id(new_id.to_string().into());
    ui.set_pending_reveal_track_id(new_id.to_string().into());
    report_notice(
        ui,
        &crate::trf!(
            "已复制轨道「{}」为「{}」（Ctrl+Z 可撤销）",
            source_name,
            new_name
        ),
        false,
    );
    refresh_undo_window(ui, port, true);
    true
}

/// 把指定轨头完整滚进编曲视口：新建/选中后必须能看见 M/S/R，而不是半截标题。
/// 只改运行时 `arrangement-scroll-y`，不写工程。
pub(super) fn reveal_arrangement_track(ui: &MainWindow, track_id: &str) -> bool {
    use slint::Model as _;
    let ids = ui.get_track_ids();
    let Some(row) = (0..ids.row_count())
        .find(|&row| ids.row_data(row).is_some_and(|id| id.as_str() == track_id))
    else {
        return false;
    };
    let ys = ui.get_track_ys();
    let heights = ui.get_track_heights();
    if row >= ys.row_count() || row >= heights.row_count() {
        return false;
    }
    let (Some(top), Some(height)) = (ys.row_data(row), heights.row_data(row)) else {
        return false;
    };
    let viewport = ui.get_arrangement_lanes_viewport_height();
    if !viewport.is_finite() || viewport <= 0.0 || !top.is_finite() || !height.is_finite() {
        return false;
    }
    let current = ui.get_arrangement_scroll_y().max(0.0);
    let bottom = top + height;
    let next = if bottom > current + viewport {
        bottom - viewport
    } else if top < current {
        top
    } else {
        return true;
    };
    ui.set_arrangement_scroll_y(next.max(0.0));
    true
}

/// 建轨手势的唯一实现体（三个按钮共用；`kind` 是唯一的自变量）。
pub(super) fn create_track(ui: &MainWindow, port: &UndoPort, kind: crate::bridge::NewTrackKind) {
    let Some((before, ops_res)) = port.with_project(|project| {
        let before: Vec<yeban_model::EntityId> = project.tracks.keys().cloned().collect();
        (before, crate::bridge::track_create_ops(project, kind))
    }) else {
        eprintln!("[yeban-app] 新建轨：权威会话此刻没有活跃工程");
        toast_track(ui, &crate::tr!("新建轨道被拒绝：会话里没有活跃工程"));
        return;
    };
    let ops = match ops_res {
        Ok(ops) => ops,
        Err(reason) => {
            eprintln!("[yeban-app] 新建轨被拒绝：{reason}");
            toast_track(ui, &crate::trf!("新建轨道被拒绝：{}", reason));
            refresh_undo_window(ui, port, true);
            return;
        }
    };
    // T-FIX-2016736 F3: 先同步置中间态再提交——提交后的全量重投影
    // （`refresh_undo_window`）在实测机上可达数百毫秒，首次可见变化不得等它。
    // 中间态只报“正在”，不谎报成功；成功 toast 仍由下面的分支如实置位。
    toast_track(ui, "正在新建轨道…");
    if port.commit_ops(now_ms(), "create track", ops).is_err() {
        report_rejected(ui, "新建轨道");
    } else {
        let created = port
            .with_project(|after| {
                let (id, track) = after.tracks.iter().find(|(id, _)| !before.contains(id))?;
                let id = *id;
                let index = after
                    .tracks
                    .values()
                    .filter(|track| track.id != after.master_bus_track_id)
                    .position(|track| track.id == id)
                    .and_then(|position| i32::try_from(position + 1).ok());
                Some((id, track.name.clone(), index))
            })
            .flatten();
        let mut reveal_id = None;
        match created {
            Some((id, name, index)) => {
                ui.set_selected_track_id(id.to_string().into());
                if let Some(index) = index {
                    ui.set_selected_track_index(index);
                }
                reveal_id = Some(id.to_string());
                toast_track(
                    ui,
                    &crate::trf!("已新建轨道：{}（Ctrl+Z 撤销，Del 删除当前轨）", name),
                );
            }
            None => toast_track(ui, &crate::tr!("已新建轨道（Ctrl+Z 撤销，Del 删除当前轨）")),
        }
        if let Some(id) = reveal_id {
            // 轨道几何由下一次 `apply_view` 给出；先把 id 挂起，几何到位后立刻滚。
            ui.set_pending_reveal_track_id(id.into());
        }
    }
    refresh_undo_window(ui, port, true);
}

/// 建轨的**回执**（唯一文案出口：成功与拒绝都经由这里，⛔ 不各写一份前缀）。
pub(super) fn toast_track(ui: &MainWindow, text: &str) {
    crate::toast::notify(ui, format!("{} {text}", crate::tr!("[轨道]")), false);
    ui.set_show_floating_toast(true);
}

/// 发送增益手势的中间态（**会话运行态**，不进 `.yeban`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SendGainGesture {
    /// 没有手势。
    Idle,
    /// 正在拖某一条发送边。
    Dragging {
        /// 被拖的边身份（三个回调的寻址单位）。
        edge_id: yeban_model::EntityId,
        /// 按下时的工程值（`old_gain_db`；`None` = 单位增益）。
        start_db: Option<f32>,
        /// 最近一次算出的值（`new_gain_db` 的 `Some` 部分）。
        last_db: f32,
        /// 值域下界 (dB)，来自模型。
        min_db: f32,
        /// 值域上界 (dB)，来自模型。
        max_db: f32,
        /// 是否收到过至少一次**改变数值**的 move / 按下。
        moved: bool,
    },
}

/// 拖动期的**视觉预览**：只改 `send-gain-dbs` 里那一格，⛔ 不碰工程。
pub(super) fn preview_send_gain(ui: &MainWindow, edge_id: yeban_model::EntityId, value_db: f32) {
    let edge_id = edge_id.to_canonical_string();
    let ids_model = ui.get_send_edge_ids();
    let Some(index) = (0..ids_model.row_count()).find(|&i| {
        ids_model
            .row_data(i)
            .is_some_and(|id| id.as_str() == edge_id)
    }) else {
        return;
    };
    let gains_model = ui.get_send_gain_dbs();
    if index >= gains_model.row_count() {
        return;
    }
    if let Some(vec_model) = gains_model.as_any().downcast_ref::<VecModel<f32>>() {
        vec_model.set_row_data(index, value_db);
    } else {
        let mut gains = read_lengths(&gains_model);
        gains[index] = value_db;
        ui.set_send_gain_dbs(lengths(&gains));
    }
}

/// `[string]` 属性 → `Vec<String>`（读回视图态；写方向是 [`strings`]）。
pub(super) fn read_strings(model: &ModelRc<SharedString>) -> Vec<String> {
    use slint::Model as _;
    model.iter().map(|value| value.to_string()).collect()
}

/// `[length]` 属性 → `Vec<f32>`（读回视图态；写方向是 [`lengths`]）。
pub(super) fn read_lengths(model: &ModelRc<f32>) -> Vec<f32> {
    use slint::Model as _;
    model.iter().collect()
}

/// 主控通道条的**投影**字段（名字 / 音量 / 声相 / 静音 / 独奏 / 色标）。
pub(super) fn apply_master(ui: &MainWindow, view: &ViewState) {
    let resolved_idx = selected_track_id(ui)
        .and_then(|sel| view.tracks.iter().find(|t| t.id == sel))
        .map_or(1, |t| (t.index + 1) as i32);
    if ui.get_selected_track_index() != resolved_idx {
        ui.set_selected_track_index(resolved_idx);
    }
    let Some(master) = view.master.as_ref() else {
        set_str_if_changed(ui.get_master_name(), "Master", |v| ui.set_master_name(v));
        set_str_if_changed(ui.get_master_volume_display(), "", |v| {
            ui.set_master_volume_display(v)
        });
        set_val_if_changed(
            ui.get_master_volume_fraction().to_bits(),
            0.0_f32.to_bits(),
            |_| ui.set_master_volume_fraction(0.0),
        );
        set_str_if_changed(ui.get_master_pan(), "C", |v| ui.set_master_pan(v));
        set_val_if_changed(
            ui.get_master_pan_value().to_bits(),
            0.0_f32.to_bits(),
            |_| ui.set_master_pan_value(0.0),
        );
        set_val_if_changed(ui.get_master_mute(), false, |v| ui.set_master_mute(v));
        set_val_if_changed(ui.get_master_solo(), false, |v| ui.set_master_solo(v));
        let default_color = to_color(DEFAULT_TRACK_COLOR);
        set_val_if_changed(ui.get_master_color(), default_color, |v| {
            ui.set_master_color(v)
        });
        set_str_if_changed(ui.get_master_color_label(), "", |v| {
            ui.set_master_color_label(v)
        });
        return;
    };
    set_str_if_changed(ui.get_master_name(), &master.name, |v| {
        ui.set_master_name(v)
    });
    set_str_if_changed(
        ui.get_master_volume_display(),
        &master.volume_display,
        |v| ui.set_master_volume_display(v),
    );
    set_val_if_changed(
        ui.get_master_volume_fraction().to_bits(),
        master.volume_fraction.to_bits(),
        |_| ui.set_master_volume_fraction(master.volume_fraction),
    );
    set_str_if_changed(ui.get_master_pan(), &master.pan_display, |v| {
        ui.set_master_pan(v)
    });
    let pan_val = (master.pan_millis as f32 / 1000.0).clamp(-1.0, 1.0);
    set_val_if_changed(
        ui.get_master_pan_value().to_bits(),
        pan_val.to_bits(),
        |_| ui.set_master_pan_value(pan_val),
    );
    set_val_if_changed(ui.get_master_mute(), master.mute, |v| ui.set_master_mute(v));
    set_val_if_changed(ui.get_master_solo(), master.solo, |v| ui.set_master_solo(v));
    let color = to_color(master.color_rgb);
    set_val_if_changed(ui.get_master_color(), color, |v| ui.set_master_color(v));
    set_str_if_changed(ui.get_master_color_label(), &master.color_hex, |v| {
        ui.set_master_color_label(v)
    });
}

/// 把一次电平抽帧的结果写进界面（`[ARCH-UI-002]` 的"更新 Slint Properties"）。
pub fn apply_meters(ui: &MainWindow, snapshot: &MeterSnapshot) {
    debug_assert_eq!(
        slint::Model::row_count(&ui.get_track_names()),
        snapshot.tracks.len(),
        "电平数组必须与轨道数组等长（否则 .slint 按下标取会串到别的轨道）"
    );
    let stale = snapshot.stale;
    if !update_model_in_place(
        &ui.get_track_meter_peaks(),
        &snapshot.tracks,
        |c, t| c.as_str() == if stale { "--" } else { t.peak_label.as_str() },
        |t| SharedString::from(if stale { "--" } else { t.peak_label.as_str() }),
    ) {
        ui.set_track_meter_peaks(strings(&snapshot.peak_labels()));
    }
    if !update_model_in_place(
        &ui.get_track_meter_rmss(),
        &snapshot.tracks,
        |c, t| c.as_str() == if stale { "--" } else { t.rms_label.as_str() },
        |t| SharedString::from(if stale { "--" } else { t.rms_label.as_str() }),
    ) {
        ui.set_track_meter_rmss(strings(&snapshot.rms_labels()));
    }
    if !update_model_in_place(
        &ui.get_track_meter_levels(),
        &snapshot.tracks,
        |c, t| c.to_bits() == t.level.to_bits(),
        |t| t.level,
    ) {
        ui.set_track_meter_levels(lengths(&snapshot.levels()));
    }
    if !update_model_in_place(
        &ui.get_track_meter_peak_holds(),
        &snapshot.tracks,
        |c, t| c.to_bits() == t.peak_hold_level.to_bits(),
        |t| t.peak_hold_level,
    ) {
        ui.set_track_meter_peak_holds(lengths(&snapshot.peak_hold_levels()));
    }
    if ui.get_meter_stale() != stale {
        ui.set_meter_stale(stale);
    }
    if !update_model_in_place(
        &ui.get_track_meter_overs(),
        &snapshot.tracks,
        |c, t| *c == t.over,
        |t| t.over,
    ) {
        ui.set_track_meter_overs(booleans(&snapshot.overs()));
    }
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static SEEN_NONZERO: AtomicBool = AtomicBool::new(false);
        if !SEEN_NONZERO.load(Ordering::Relaxed) {
            let non_zero = snapshot.tracks.iter().filter(|t| t.level > 0.001).count();
            if non_zero > 0 {
                let peak = snapshot
                    .tracks
                    .iter()
                    .map(|t| t.level)
                    .fold(0.0_f32, f32::max);
                SEEN_NONZERO.store(true, Ordering::Relaxed);
                eprintln!(
                    "[yeban-app] 电平：首次非零读数 {non_zero}/{} 条，最大 {peak:.3}",
                    snapshot.tracks.len()
                );
            }
        }
    }
    let master_peak = snapshot.master_peak_label();
    if ui.get_master_meter_peak().as_str() != master_peak {
        ui.set_master_meter_peak(master_peak.into());
    }
    let master_rms = snapshot.master_rms_label();
    if ui.get_master_meter_rms().as_str() != master_rms {
        ui.set_master_meter_rms(master_rms.into());
    }
    let master_lufs = snapshot.master_lufs_label();
    if ui.get_master_meter_lufs().as_str() != master_lufs {
        ui.set_master_meter_lufs(master_lufs.into());
    }
    let lufs_integrated = snapshot.master_integrated_lufs_label();
    if ui.get_lufs_integrated().as_str() != lufs_integrated {
        ui.set_lufs_integrated(lufs_integrated.into());
    }
    let lufs_short = snapshot.master_short_term_lufs_label();
    if ui.get_lufs_short().as_str() != lufs_short {
        ui.set_lufs_short(lufs_short.into());
    }
    let lufs_peak = snapshot.master_true_peak_label();
    if ui.get_lufs_peak().as_str() != lufs_peak {
        ui.set_lufs_peak(lufs_peak.into());
    }
    let master_level = snapshot.master_level();
    if ui.get_master_meter_level().to_bits() != master_level.to_bits() {
        ui.set_master_meter_level(master_level);
    }
    let master_l = snapshot.master_level_l();
    if ui.get_master_meter_l().to_bits() != master_l.to_bits() {
        ui.set_master_meter_l(master_l);
    }
    let master_r = snapshot.master_level_r();
    if ui.get_master_meter_r().to_bits() != master_r.to_bits() {
        ui.set_master_meter_r(master_r);
    }
    let master_over = snapshot.master_over();
    if ui.get_master_meter_over() != master_over {
        ui.set_master_meter_over(master_over);
    }
}

/// 就地同步 Slint `VecModel` 到 `values`：公共前后缀不动，中段逐行改写，
/// 长度差用行级 insert/remove 补齐。返回 `false` 仅当模型不是 `VecModel`
/// （调用方才整份替换）。
///
/// T-FIX-2017774：旧实现长度一变就返回 `false`，调用方整份换新模型 ——
/// 一次双击建片段（片段数 0→1）触发十余个模型 reset（clip 平行数组、
/// timeline-blocks、选中标志、资产池等），Slint 侧 repeater 委托全量重建、
/// 脏区扩到整棵绑定子树，首帧可见更新被拖到数百毫秒。行级 insert/remove
/// 只通知增删的那一行，失效范围收敛到新片段本身。
pub(super) fn update_model_in_place<T: Clone + 'static, V>(
    model: &ModelRc<T>,
    values: &[V],
    eq: impl Fn(&T, &V) -> bool,
    to_item: impl Fn(&V) -> T,
) -> bool {
    let vec = some_or_return!(
        slint::Model::as_any(model).downcast_ref::<VecModel<T>>(),
        false
    );
    let old_len = slint::Model::row_count(vec);
    let new_len = values.len();
    let row_eq = |old_index: usize, new_index: usize| {
        slint::Model::row_data(vec, old_index)
            .is_some_and(|current| eq(&current, &values[new_index]))
    };
    let mut start = 0;
    while start < old_len.min(new_len) && row_eq(start, start) {
        start += 1;
    }
    let (mut old_end, mut new_end) = (old_len, new_len);
    while old_end > start && new_end > start && row_eq(old_end - 1, new_end - 1) {
        old_end -= 1;
        new_end -= 1;
    }
    let overlap = (old_end - start).min(new_end - start);
    for offset in 0..overlap {
        if !row_eq(start + offset, start + offset) {
            vec.set_row_data(start + offset, to_item(&values[start + offset]));
        }
    }
    for _ in overlap..(old_end - start) {
        vec.remove(start + overlap);
    }
    for offset in overlap..(new_end - start) {
        vec.insert(start + offset, to_item(&values[start + offset]));
    }
    true
}

/// T-FIX-2021330：自动化泳道标签何时推送到界面模型——播放位置变化，或
/// 暂停时投影标签已与界面模型不一致（参数拖拽提交 / 预设切换改了
/// static 值或参数名）。纯判定，供回归测试钉住。
fn should_push_automation_lane_labels(position_changed: bool, labels_stale: bool) -> bool {
    position_changed || labels_stale
}

pub(super) fn update_string_model_in_place(
    model: &ModelRc<SharedString>,
    values: &[String],
) -> bool {
    update_model_in_place(
        model,
        values,
        |c, v| c.as_str() == v.as_str(),
        |v| SharedString::from(v.as_str()),
    )
}

pub(super) fn set_selected_ulids_in_place(ui: &MainWindow, next: Vec<SharedString>) {
    // 大选区（如 10k 总览框选 1941 音）逐行 insert/changed 会发出上千次模型通知；
    // 该模型没有 Slint 绑定消费者，整表替换一次 reset 即可，保留小选区原位更新。
    if next.len() > 32 {
        ui.set_selected_ulids(ModelRc::new(VecModel::from(next)));
        return;
    }
    if !update_model_in_place(&ui.get_selected_ulids(), &next, |c, v| c == v, Clone::clone) {
        ui.set_selected_ulids(ModelRc::new(VecModel::from(next)));
    }
}

pub(super) fn update_bool_model_in_place(model: &ModelRc<bool>, values: &[bool]) -> bool {
    update_model_in_place(model, values, |c, v| c == v, |&v| v)
}

/// 一次**生产心跳**的完整读数（`src/main.rs` 的 16 ms 定时器与判据**共用**这一处）。
#[derive(Debug)]
pub struct ProductionTick {
    /// ⭐ T-FIX-2004162：这一跳（停住时）播放头是否停在**工程内容末尾**。
    pub transport_at_end: bool,
    /// 这一跳增量发布的快照版本号；`None` = 没发布（标记没变 / 没有工程可发 / 发布失败）。
    pub published_revision: Option<u64>,
    /// ⭐ **这一跳发布失败**的错误原文（`EngineHostError` 的 `Display` 原文）；任务单 `#86` 甲。
    pub publish_error: Option<String>,
    /// 这一跳的回收读数；`None` = **没有引擎**（这一跳一位没动）。
    pub readings: Option<HeartbeatReadings>,
    /// 电平腿的结局。
    pub meters: MeterPump,
}

/// ⭐ **引擎发布腿的一次结局** ⇒ [`apply_engine_error`] 的唯一输入（任务单 `#86` 甲）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnginePublishOutcome<'a> {
    /// 这一跳真的发布了一份新快照。
    Published,
    /// 这一跳没有发布（标记没变 / 没有工程可发 / 没有引擎）。
    Unchanged,
    /// 这一跳发布了但失败（`EngineHostError` 的 `Display` 原文）。
    Failed(&'a str),
}

/// **「引擎错误横幅」的唯一写者**（任务单 `#86` 甲）—— 全仓只有这一处写
pub fn apply_engine_error(ui: &MainWindow, outcome: EnginePublishOutcome<'_>) {
    match outcome {
        EnginePublishOutcome::Published => {
            ui.set_engine_error(slint::SharedString::new());
            ui.set_engine_error_blocking(true);
            DEVICE_HINT_SHOWN.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        EnginePublishOutcome::Unchanged => {}
        EnginePublishOutcome::Failed(text) => {
            let device = is_device_unavailable(text);
            if device && DEVICE_HINT_SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            ui.set_engine_error_blocking(!device);
            ui.set_engine_error(humanize_engine_error(text).into());
        }
    }
}

/// 设备类提示是否**已经播过**（见 [`apply_engine_error`] 的说明）。
pub(super) static DEVICE_HINT_SHOWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// ⭐ **把引擎错误翻译成一句人话**（设计原则见 `docs/UX-错误与提醒设计原则.md`）。
pub(super) fn humanize_engine_error(raw: &str) -> String {
    if raw.contains("SFZ") || raw.contains("sfz") {
        return "有声轨道的音源没装好 · 打开「设置 › 音源管理」下载即可恢复声音".to_owned();
    }
    if is_device_unavailable(raw) {
        return "没有可用的音频输出设备（可能被其它程序占用）· 播放将静音；编辑、渲染与导出不受影响"
            .to_owned();
    }
    if raw.contains("引擎快照") || raw.contains("投影失败") {
        return "工程没能送进音频引擎 · 可在「诊断」里查看详情".to_owned();
    }
    const MAX: usize = 48;
    if raw.chars().count() <= MAX {
        return raw.to_owned();
    }
    let head: String = raw.chars().take(MAX).collect();
    format!("{head}…")
}

/// ⭐ **启动开设备失败的提示文案**（T-FIX-2014002，审计 476 F1/F5）。
#[must_use]
pub fn startup_device_open_failure_text(
    error: &yeban_engine::device::DeviceError,
    available_output_devices: &str,
) -> String {
    use yeban_engine::device::DeviceError;
    match error {
        DeviceError::SampleRateMismatch {
            want_rate,
            device_rate,
        } => format!(
            "音频设备采样率 {device_rate} Hz 与工程 {want_rate} Hz 不一致 · 已按设备率实时转换（不会静音）；\
             如需原生速率请换用支持 {want_rate} Hz 的输出设备"
        ),
        DeviceError::NamedOutputDeviceUnavailable { name } => {
            let available = if available_output_devices.is_empty() {
                "（枚举失败或当前无输出设备）".to_owned()
            } else {
                available_output_devices.to_owned()
            };
            format!(
                "点名输出设备「{name}」不在场 · 播放将静音；可用输出设备：{available}；\
                 请到「设置 → 音频」改选；编辑、渲染与导出不受影响"
            )
        }
        _ => startup_device_open_kind_text(error.open_failure_kind()),
    }
}

/// "忙 / 缺"二分的文案（[`yeban_engine::device::DeviceOpenFailureKind`] → 提示）。
#[must_use]
pub fn startup_device_open_kind_text(kind: yeban_engine::device::DeviceOpenFailureKind) -> String {
    use yeban_engine::device::DeviceOpenFailureKind::{Busy, Missing};
    match kind {
        Busy => "音频输出设备可能正被其它程序占用 · 播放将静音；请关闭占用该设备的程序，\
                 或到「设置 → 音频」改选其它设备；编辑、渲染与导出不受影响"
            .to_owned(),
        // T-FIX-2019638：完整文案（含行动指引）是单一 msgid，徽标无障碍标签
        // 与 main.rs 兜底共用同一条，不再各写一份。
        Missing => crate::tr!(
            "没有可用的音频输出设备 · 播放将静音；请插上音频设备或到「设置 → 音频」检查输出设备；编辑、渲染与导出不受影响"
        ),
        _ => "没有可用的音频输出设备 · 播放将静音；编辑、渲染与导出不受影响".to_owned(),
    }
}

/// 「没有可用的音频输出设备」这一类**环境降级**（不是用户操作错误）。
pub(super) fn is_device_unavailable(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    raw.contains("音频设备")
        || raw.contains("设备打开")
        || lower.contains("audio backend error")
        || lower.contains("no output device")
        || lower.contains("no audio device")
        || lower.contains("device not found")
        || lower.contains("requested audio device")
        || lower.contains("failed to open")
}

/// 电平腿（[`pump_meters`]）的三种结局 —— 三种都能被调用方与判据**分开**读。
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum MeterPump {
    /// 没有引擎（`reload` 从未成功过）⇒ 一位没写，电平表停在 [`apply_view`] 写的静音值。
    NoEngine,
    /// 这一轮的电平已经写进界面（经由 [`apply_meters`]）。
    Applied(MeterSnapshot),
    /// 界面**此刻**的轨道数与手里那份投影**不等长** ⇒ 只抽干、**不注入**。
    LengthMismatch {
        /// 界面此刻 `track-names` 的长度。
        rows: usize,
        /// 调用方手里那份投影的轨道数。
        projected: usize,
    },
}

/// 判断「用户手动滚开」的容差（逻辑像素）。小于它的差值视作同一偏移 ——
pub(super) const FOLLOW_SCROLL_EPSILON: f32 = 0.5;

/// **播放跟进的决策**（纯函数，无副作用、无窗口）——`Some(新偏移)` = 这一跳要翻页。
pub fn follow_scroll(
    playhead_px: f32,
    scroll_x: f32,
    viewport_px: f32,
    is_playing: bool,
    engaged: bool,
) -> Option<f32> {
    if !is_playing || !engaged {
        return None;
    }
    if !(viewport_px.is_finite() && viewport_px > 0.0) || !playhead_px.is_finite() {
        return None;
    }
    let scroll_x = if scroll_x.is_finite() {
        scroll_x.max(0.0)
    } else {
        0.0
    };
    if playhead_px > scroll_x + viewport_px || playhead_px < scroll_x {
        return Some(playhead_px.max(0.0));
    }
    None
}

/// Pure viewport width selection for playhead follow (ISS-MY5N658A-0608EA).
pub(crate) fn follow_viewport_px(
    arrangement_px: f32,
    piano_roll_px: f32,
    console_maximized: bool,
    dock_open_pianoroll: bool,
) -> f32 {
    if console_maximized || arrangement_px <= 1.0 {
        piano_roll_px.max(arrangement_px)
    } else if dock_open_pianoroll && piano_roll_px > 1.0 {
        arrangement_px.min(piano_roll_px)
    } else {
        arrangement_px
    }
}

/// Centered playhead-follow scroll target, when following is engaged.
pub fn follow_scroll_centered(
    playhead_px: f32,
    scroll_x: f32,
    viewport_px: f32,
    is_playing: bool,
    engaged: bool,
) -> Option<f32> {
    if !is_playing || !engaged {
        return None;
    }
    if !(viewport_px.is_finite() && viewport_px > 0.0) || !playhead_px.is_finite() {
        return None;
    }
    let scroll_x = if scroll_x.is_finite() {
        scroll_x.max(0.0)
    } else {
        0.0
    };
    let target = (playhead_px - viewport_px / 2.0).max(0.0);
    if (target - scroll_x).abs() > FOLLOW_SCROLL_EPSILON {
        Some(target)
    } else {
        None
    }
}

/// T-FIX-2020659: 标记跳转横向显现的最小滚动目标（纯函数）。
/// 目标已在视口内（含边界）⇒ `None`，不做无谓跳动；屏外时把目标放到
/// 视口内并保留上下文边距（约 8% 视口宽，夹在 16..64px，且不超过半屏）。
pub fn marker_reveal_scroll(
    target_px: f32,
    scroll_x: f32,
    viewport_px: f32,
    content_px: f32,
) -> Option<f32> {
    if !target_px.is_finite() || !(viewport_px.is_finite() && viewport_px > 0.0) {
        return None;
    }
    let scroll_x = if scroll_x.is_finite() {
        scroll_x.max(0.0)
    } else {
        0.0
    };
    if target_px >= scroll_x && target_px <= scroll_x + viewport_px {
        return None;
    }
    let margin = (viewport_px * 0.08)
        .clamp(16.0, 64.0)
        .min(viewport_px / 2.0);
    let mut target = if target_px < scroll_x {
        (target_px - margin).max(0.0)
    } else {
        (target_px + margin - viewport_px).max(0.0)
    };
    if content_px.is_finite() && content_px > viewport_px {
        target = target.min(content_px - viewport_px);
    }
    if (target - scroll_x).abs() <= FOLLOW_SCROLL_EPSILON {
        None
    } else {
        Some(target.max(0.0))
    }
}

/// 播放跟进的**状态机**（`ProductionLoop` 的字段）——把"这一跳该不该跟"从 `tick` 里
#[derive(Debug, Clone, Copy)]
pub struct ArrangementFollow {
    /// Whether playhead following is currently engaged.
    pub engaged: bool,
    /// Last scroll offset written by the follower itself.
    pub written: Option<f32>,
    /// Playback state observed on the previous tick.
    pub was_playing: bool,
    /// T-FIX-157：`false` = 经典 Catch（[`follow_scroll`]，播放头贴左缘）；
    pub centered: bool,
}

impl Default for ArrangementFollow {
    fn default() -> Self {
        Self::new()
    }
}

impl ArrangementFollow {
    /// 装配态：还没播过 ⇒ 未挂、没写过偏移；默认经典 Catch（左缘）。
    pub const fn new() -> Self {
        Self {
            engaged: false,
            written: None,
            was_playing: false,
            centered: false,
        }
    }

    /// 切换跟随模式（设置变化经宿主调用）。切换时**不**立刻改变偏移，
    pub fn set_centered(&mut self, centered: bool) {
        self.centered = centered;
    }

    /// 一跳的**决策**：返回"这一跳允许跟进吗"。
    pub fn observe(&mut self, is_playing: bool, current_scroll: f32) -> bool {
        if is_playing && !self.was_playing {
            self.engaged = true;
            self.written = None;
        }
        self.was_playing = is_playing;
        if !is_playing {
            return false;
        }
        if let Some(written) = self.written
            && (current_scroll - written).abs() > FOLLOW_SCROLL_EPSILON
        {
            self.engaged = false;
            self.written = None;
        }
        self.engaged
    }

    /// 记下这一跳**自己**写下的偏移（`observe` 返回 `true` 且真的翻了页时调）。
    pub fn commit(&mut self, next: f32) {
        self.written = Some(next);
    }
}

/// GUI 主线程的**生产心跳**：引擎与电平两条腿的装配，以及逐跳驱动。
pub struct ProductionLoop {
    /// 引擎宿主。`run_gui` 还要把它交给走带回调（[`wire_transport`]），
    pub(super) engine: Rc<RefCell<EngineHost>>,
    /// UI 线程持有的电平消费端（[`crate::meters::MeterRuntime`]）。
    pub(super) meters: MeterRuntime,
    /// 上一次把自动化泳道标签对齐到的**求值 tick**（= 当时引擎的 `position_ticks`）。
    pub(super) automation_cursor: u64,
    /// 上一次把**推子镜像**对齐到的走带状态（是否正在播放）。
    pub(super) fader_running: bool,
    /// ⭐ 用户选定的**输出设备名**（T-FIX-71）：「设置 → 音频」的**活值**，
    pub(super) audio_output_device: Option<String>,
    /// 播放跟进（T-FIX-110）的状态机：Logic 式 Catch，播放头越出可见区就翻页，
    pub(super) follow: ArrangementFollow,
    /// 上一次**成功**开设备腿时用的配置（T-FIX-225）：端点变更后重建流要按**同一份**
    pub(super) last_device_config: Option<yeban_engine::device::EngineConfig>,
    /// 上一次**尝试**开设备腿时用的配置（T-FIX-2003138）：首次失败也要留下期望，
    pub(super) last_device_attempt: Option<yeban_engine::device::EngineConfig>,
    /// 端点看护（T-FIX-225）：1 Hz 闸门 + 指数退避 + 失败次数。
    pub(super) device_watch: DeviceWatch,
    /// ⭐ `T-FIX-240`：上一次在这一跳报过的 `transport_dropped_total` 读数。
    pub(super) transport_dropped_seen: u64,
    /// ⭐ `T-FIX-837`：上一次在这一跳看到的 `scene_launches_applied` 读数。
    pub(super) scene_applied_seen: u64,
    /// ⭐ `T-FIX-1122`：本轮播放是否已因"越过工程结尾"自动停过 —— 防每跳重复发
    pub(super) end_stop_fired: bool,
    /// ⭐ `T-FIX-268`：最近一次**已经投到界面**（或已确认为空）的音频注入报告修订号。
    pub(super) last_audio_clip_report_revision: Option<u64>,
    /// 后台进行中的音频设备自动重连任务（避免 60Hz 心跳阻塞 UI 线程）。
    pub(super) pending_reopen: Option<(
        crate::engine_host::PendingDeviceCommit,
        std::sync::mpsc::Receiver<Result<crate::engine_host::OpenedDevice, EngineHostError>>,
    )>,
}

/// 端点看护状态（T-FIX-225）。全部是**控制面**数字，不进实时路径。
#[derive(Debug, Default)]
pub(super) struct DeviceWatch {
    /// 上一次真的去问端点健康的时刻（1 Hz 闸门的基准）。
    pub(super) last_check: Option<std::time::Instant>,
    /// 下一次允许尝试重建的时刻（退避窗口；`None` = 随时可以）。
    pub(super) next_attempt: Option<std::time::Instant>,
    /// **连续**失败次数（成功重建即归零）—— 退避时长与日志读数都看它。
    pub(super) failures: u32,
    /// **连续**读到 `Unknown` 的次数（端点状态读不出来）。
    pub(super) unknown_streak: u32,
    /// **连续**读到"端点变了、但流还活着"的次数（`DefaultChanged` / `DeviceGone`）。
    pub(super) change_streak: u32,
    /// **连续**读到 `Invalidated` 的次数（T-FIX-2019427）：后端流线程正在原地重建时
    /// 不抢着重开整条流，宽限用尽仍失效才由应用层接管。
    pub(super) invalidated_streak: u32,
    /// 上一次报给日志的状态行（只在**状态变化**时打，避免 1 Hz 刷屏）。
    pub(super) last_reported: Option<String>,
    /// 上一次已经投到界面（状态行 + toast）的看护提示对应的机器行
    /// （T-FIX-2019479）：确认拍门控后同一行会在确认拍才投递，靠它去重，
    /// 避免退避期间每拍重弹同一条 toast；端点恢复 `state=ok` 时清掉。
    pub(super) last_notice_line: Option<String>,
    /// 上一次读到的引擎量子累计数（活性判据的基准）。
    pub(super) last_quanta: Option<u64>,
    /// 上一次在看护心跳里看到的后端错误计数（T-FIX-2003133）。
    pub(super) backend_errors_seen: u64,
    /// 端点恢复（state=ok）时确认掉的累计后端错误数（T-FIX-2019920 O1）：
    /// 状态行只报超出它的增量，历史计数不再永久高亮。
    pub(super) backend_errors_acknowledged: u64,
    /// 连续多少次读到"量子数一动不动"。
    pub(super) stalled: u32,
    /// 上一次报过的回调实时优先级状态行（T-FIX-2014087）：只在状态变化时打，
    pub(super) last_rt_priority: Option<String>,
}

/// 第 `failures` 次连续失败之后的重试间隔（T-FIX-225）：1 s → 2 s → 4 s … 封顶 30 s。
pub(super) fn device_watch_backoff(failures: u32) -> std::time::Duration {
    let shift = failures.saturating_sub(1).min(5);
    DEVICE_WATCH_PERIOD
        .saturating_mul(1_u32 << shift)
        .min(DEVICE_WATCH_BACKOFF_MAX)
}

/// 端点看护的**纯判决**（`ISS-MX334F8K-07369C`）：给定本拍健康读数与看护状态，推进
pub(super) fn endpoint_watch_step(
    watch: &mut DeviceWatch,
    health: &yeban_engine::device::EndpointHealth,
    quanta: Option<u64>,
) -> (bool, String) {
    use yeban_engine::device::EndpointHealth::*;

    match (quanta, watch.last_quanta) {
        (Some(now_q), Some(previous)) if now_q == previous => {
            watch.stalled = watch.stalled.saturating_add(1);
        }
        (Some(_), _) => watch.stalled = 0,
        (None, _) => {}
    }
    watch.last_quanta = quanta;
    let stalled = watch.stalled >= DEVICE_WATCH_STALL_LIMIT;

    let change_pending = matches!(health, DefaultChanged { .. } | DeviceGone { .. });
    watch.change_streak = if change_pending {
        watch.change_streak.saturating_add(1)
    } else {
        0
    };
    watch.unknown_streak = if matches!(health, Unknown) {
        watch.unknown_streak.saturating_add(1)
    } else {
        0
    };
    watch.invalidated_streak = if matches!(health, Invalidated { .. }) {
        watch.invalidated_streak.saturating_add(1)
    } else {
        0
    };

    let rebuild = match health {
        Invalidated { .. } => watch.invalidated_streak >= DEVICE_WATCH_INVALIDATED_GRACE,
        DefaultChanged { .. } | DeviceGone { .. } => {
            watch.change_streak >= DEVICE_WATCH_CHANGE_LIMIT
        }
        Unknown => watch.unknown_streak >= DEVICE_WATCH_UNKNOWN_LIMIT,
        Ok => stalled,
    };

    if !rebuild && !matches!(health, Unknown) && !health.needs_rebuild() && !stalled {
        watch.failures = 0;
        watch.next_attempt = None;
    }

    let line = if stalled && !health.needs_rebuild() {
        "DEVICE-ENDPOINT state=stalled reason=quanta-not-advancing".to_owned()
    } else if rebuild && matches!(health, Invalidated { .. }) {
        // 接管那一拍单独留痕：自愈宽限用尽、应用层开始重开整条流。
        format!(
            "{} action=take-over ticks={}",
            health.machine_line(),
            watch.invalidated_streak
        )
    } else {
        health.machine_line()
    };

    (rebuild, line)
}

/// 本拍是否该把看护提示投到界面（T-FIX-2019479 B1/D2，纯判决）。
///
/// 手册口径是「先连续确认，再在状态行给出提示」：`default-changed` /
/// `device-gone`（2 拍）与 `unknown`（3 拍）的提示必须等重建判定成立那一拍，
/// 确认期只写机器行、不弹状态行/toast——此前首拍就提示、2 拍才重建，
/// 时序与手册相反。`invalidated` 例外：宽限期内后端流线程已在原地自愈，
/// 「正在自动恢复…」从首拍起为真，保持即时提示（两条恢复路径段同口径）。
/// `stalled` 机器行只在停滞限额命中后才出现，天然已确认。
/// 同一行只投一次（退避期间不重弹）；`state=ok` 清掉去重记录，
/// 下一轮同类事件重新提示。
pub(super) fn device_watch_notice_due(
    watch: &mut DeviceWatch,
    rebuild: bool,
    line: &str,
) -> Option<(String, bool)> {
    if line.contains("state=ok") {
        watch.last_notice_line = None;
        return None;
    }
    let confirm_gated = line.contains("state=default-changed")
        || line.contains("state=device-gone")
        || line.contains("state=unknown");
    if confirm_gated && !rebuild {
        return None;
    }
    if watch.last_notice_line.as_deref() == Some(line) {
        return None;
    }
    let notice = device_watch_user_notice(line)?;
    watch.last_notice_line = Some(line.to_owned());
    Some(notice)
}

/// 把一段文本压成**不含空白**的日志值（T-FIX-225）。
pub(super) fn device_log_token(text: &str) -> String {
    if text.is_empty() {
        return "none".to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        out.push(if ch.is_whitespace() { '_' } else { ch });
    }
    out
}

/// ⭐ T-FIX-2003137：自动重连**成功**那一行必须带本次真实打开的协商读数
pub(super) fn device_reopen_success_line(opening: &DeviceOpening, attempts: u32) -> String {
    format!(
        "DEVICE-ENDPOINT action=reopen ok=1 device={} attempts={} rate={} channels={} \
         source_rate={} resampling={} block_frames={} fixed_block={}",
        device_log_token(&opening.device_name),
        attempts,
        opening.sample_rate,
        opening.channels,
        opening.source_rate,
        opening.source_rate != opening.sample_rate,
        opening.block_frames,
        opening.fixed_block_accepted,
    )
}

/// 端点看护的节拍与退避（T-FIX-225）。
pub(super) const DEVICE_WATCH_PERIOD: std::time::Duration = std::time::Duration::from_secs(1);
pub(super) const DEVICE_WATCH_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(30);
/// 连续多少次读到 `Unknown` 才当失效（1 Hz ⇒ 约 3 s）。
pub(super) const DEVICE_WATCH_UNKNOWN_LIMIT: u32 = 3;
/// 连续多少拍读到 `Invalidated` 才由应用层接管重建（T-FIX-2019427）。
///
/// WASAPI 的流线程收到 `AUDCLNT_E_DEVICE_INVALIDATED` 后先**原地**重建，重试间隔从
/// 120 ms 起倍增到 1 s（`wasapi_output` 的 `RETRY_FIRST`/`RETRY_MAX`）；这段时间
/// 应用层重开整条流只会和它抢同一台设备。3 拍 = 3 s，覆盖整个自愈窗口并留一拍余量；
/// 流线程因格式变化放弃（`Retry::GiveUp`）或失效长期不消除时，第 3 拍照常接管，走
/// 与 `DefaultChanged` 相同的 `reopen_device` 路径和 1→2→4…30 s 退避。
pub(super) const DEVICE_WATCH_INVALIDATED_GRACE: u32 = 3;
/// 连续多少次读到 `DefaultChanged`/`DeviceGone` 才真的重建（1 Hz ⇒ 约 2 s）。
pub(super) const DEVICE_WATCH_CHANGE_LIMIT: u32 = 2;
/// 连续多少次读到"量子数没变"就当流已死（1 Hz ⇒ 约 2 s）。
pub(super) const DEVICE_WATCH_STALL_LIMIT: u32 = 2;

impl ProductionLoop {
    /// **生产方式**：真的建一代引擎，并把 `reload` 交出的电平**消费端**采纳进来。
    pub fn start(
        project: &yeban_model::YebanProjectV1,
        quanta: u64,
    ) -> Result<Self, EngineHostError> {
        Self::start_with_audio_source(project, quanta, None)
    }

    /// ⭐ **生产方式 ＋ 音频片段字节来源**（任务单 `#136`）：与 [`Self::start`] 逐字相同，
    pub fn start_with_audio_source(
        project: &yeban_model::YebanProjectV1,
        quanta: u64,
        audio_source: Option<crate::audio_inject::AudioAssetSource>,
    ) -> Result<Self, EngineHostError> {
        Self::start_with_audio_source_and_project_dir(project, quanta, audio_source, None)
    }

    /// ⭐ **生产方式 ＋ 音频片段字节来源 ＋ 工程文件所在目录**（任务单 `#168`）：
    pub fn start_with_audio_source_and_project_dir(
        project: &yeban_model::YebanProjectV1,
        quanta: u64,
        audio_source: Option<crate::audio_inject::AudioAssetSource>,
        project_dir: Option<&std::path::Path>,
    ) -> Result<Self, EngineHostError> {
        let mut engine = EngineHost::new();
        engine.set_quiet_diagnostics(true);
        if let Some(source) = audio_source {
            engine.set_audio_asset_source(source);
        }
        engine.set_project_dir(project_dir.map(std::path::Path::to_path_buf));
        let rebuild = engine.reload(project, quanta)?;
        engine.publish_automation(Some(project));
        let mut meters = MeterRuntime::empty();
        meters.adopt(rebuild.collector);
        Ok(Self {
            engine: Rc::new(RefCell::new(engine)),
            meters,
            automation_cursor: crate::automation::AUTOMATION_CURSOR_TICK,
            fader_running: false,
            audio_output_device: None,
            follow: ArrangementFollow::new(),
            last_device_config: None,
            last_device_attempt: None,
            device_watch: DeviceWatch::default(),
            transport_dropped_seen: 0,
            scene_applied_seen: 0,
            end_stop_fired: false,
            last_audio_clip_report_revision: None,
            pending_reopen: None,
        })
    }

    /// **没有引擎**的形态（`reload` 返回 `Err` 时用它）。
    #[must_use]
    pub fn without_engine() -> Self {
        Self {
            engine: Rc::new(RefCell::new(EngineHost::new())),
            meters: MeterRuntime::empty(),
            automation_cursor: crate::automation::AUTOMATION_CURSOR_TICK,
            fader_running: false,
            audio_output_device: None,
            follow: ArrangementFollow::new(),
            last_device_config: None,
            last_device_attempt: None,
            device_watch: DeviceWatch::default(),
            transport_dropped_seen: 0,
            scene_applied_seen: 0,
            end_stop_fired: false,
            last_audio_clip_report_revision: None,
            pending_reopen: None,
        }
    }

    /// **设备腿（阶段 1，UI 线程快速准备）**：准备新 `EngineRuntime`，返回可交由后台线程执行的
    /// [`crate::engine_host::DeviceOpenTask`] 与待提交的 [`crate::engine_host::PendingDeviceCommit`]。
    pub fn prepare_device_open(
        &mut self,
        config: yeban_engine::device::EngineConfig,
    ) -> Result<
        (
            crate::engine_host::DeviceOpenTask,
            crate::engine_host::PendingDeviceCommit,
        ),
        EngineHostError,
    > {
        self.last_device_attempt = Some(config);
        self.engine
            .borrow_mut()
            .prepare_device_open(config, self.audio_output_device.clone())
    }

    /// **设备腿（阶段 3，UI 线程快速提交）**：接管后台打开并启动的声卡流，并更新电平表与看护状态。
    pub fn commit_opened_device(
        &mut self,
        pending: crate::engine_host::PendingDeviceCommit,
        handle: crate::engine_host::OpenedDevice,
    ) -> DeviceOpening {
        let config = pending.config();
        let (opening, collector) = self
            .engine
            .borrow_mut()
            .commit_opened_device(pending, handle);
        self.meters.adopt(collector);
        self.last_device_config = Some(config);
        self.device_watch.failures = 0;
        self.device_watch.next_attempt = None;
        self.device_watch.last_rt_priority = None;
        self.pending_reopen = None;
        opening
    }

    /// **设备腿**：把这一代引擎真的交给声卡（[`EngineHost::open_device`]）。
    pub fn open_device(
        &mut self,
        config: yeban_engine::device::EngineConfig,
    ) -> Result<DeviceOpening, EngineHostError> {
        let (task, commit) = self.prepare_device_open(config)?;
        let handle = task.execute()?;
        Ok(self.commit_opened_device(commit, handle))
    }

    /// 当前的输出设备选择（T-FIX-71）：`None` = 系统默认输出设备。
    #[must_use]
    pub fn audio_output_device(&self) -> Option<&str> {
        self.audio_output_device.as_deref()
    }

    /// 更新输出设备选择（T-FIX-71）：只改**活值**（下一次 [`Self::open_device`]
    pub fn set_audio_output_device(&mut self, name: Option<String>) {
        self.audio_output_device = name;
    }

    /// 电平的 UI 代际号（见 [`MeterRuntime::ui_generation`]）：心跳用它判定空闲无变化。
    #[must_use]
    pub fn meter_ui_generation(&self) -> u64 {
        self.meters.ui_generation()
    }

    /// 引擎走带当前是否处于运行态（用于防止心跳空闲闸在 UI 播放灯尚未同步时死锁）。
    #[must_use]
    pub fn engine_is_running(&self) -> bool {
        self.engine.borrow().transport().state.is_running()
    }

    /// **端点看护**（T-FIX-225 / `ISS-MWTUUMJU-8BB641`）：每次心跳调一次，
    pub fn watch_device(&mut self, ui: &MainWindow, now: std::time::Instant) {
        self.poll_pending_reopen(ui, now);
        if self.pending_reopen.is_some() {
            return;
        }
        if self
            .device_watch
            .last_check
            .is_some_and(|last| now.duration_since(last) < DEVICE_WATCH_PERIOD)
        {
            return;
        }
        self.device_watch.last_check = Some(now);
        if !self.has_engine() {
            return;
        }
        if let Some(counts) = self.engine.borrow().device_backend_error_counts() {
            let current = counts.total();
            let seen = self.device_watch.backend_errors_seen;
            if current < seen {
                self.device_watch.backend_errors_seen = current;
            } else if current > seen {
                // T-FIX-2015992：首错种类与原始消息进调试输出（app.log）：提示里的
                // “详情见调试输出”至此才有真实落点；之前只打计数，查不到原文。
                eprintln!("{}", counts.machine_line("output"));
                let first = counts.first;
                let first_detail = first
                    .as_ref()
                    .map(|info| (info.kind_name(), info.message()));
                if let Some(notice) = backend_errors_growth_notice(seen, current, first_detail) {
                    self.device_watch.backend_errors_seen = current;
                    apply_device_watch_notice(
                        ui,
                        &self.engine,
                        Some(&notice),
                        self.device_watch.backend_errors_acknowledged,
                    );
                }
            }
        }
        let rt_priority = self.engine.borrow().device_rt_priority();
        if let Some(report) = rt_priority
            && !matches!(
                report.outcome,
                yeban_engine::rt_priority::RtPriorityOutcome::Pending
            )
        {
            let line = report.machine_line();
            if self.device_watch.last_rt_priority.as_deref() != Some(line.as_str()) {
                eprintln!("{line}");
                if let Some(failure) = &report.failure {
                    eprintln!("RT-PRIORITY detail: {failure}");
                }
                self.device_watch.last_rt_priority = Some(line);
            }
        }
        let config = some_or_return!(self.last_device_attempt.or(self.last_device_config));
        let health = self.engine.borrow().device_health();
        let Some(health) = health else {
            if self.last_device_config.is_some() {
                return;
            }
            self.reopen_device(ui, config, now);
            return;
        };
        let quanta = self
            .engine
            .borrow()
            .engine_stats()
            .map(|stats| stats.quanta);
        let (rebuild, line) = endpoint_watch_step(&mut self.device_watch, &health, quanta);
        if matches!(health, yeban_engine::device::EndpointHealth::Ok)
            && !self
                .device_watch
                .last_reported
                .as_deref()
                .is_some_and(|line| line.contains("state=ok"))
        {
            // T-FIX-2019920 O1：恢复跃迁那一拍确认历史错误计数，状态行不再
            // 高亮旧账；持续 ok 期间的新错误仍按增量报（不逐拍吞掉）。
            if let Some(counts) = self.engine.borrow().device_backend_error_counts() {
                self.device_watch.backend_errors_acknowledged = counts.total();
            }
        }

        // T-FIX-2019931：健康从非 ok 跃迁回 ok（后端流线程原地自愈成功、
        // 未走应用层重开）也要把新派生投到界面撤回静音徽标，并给恢复回执；
        // 此前 state=ok 只清去重记录、从不 apply，徽标会 stale 在静音态。
        // 重开成功路径已把 last_reported 清空，故不会与 reopen 回执重复投递。
        // 只在确有提示投出过（`last_notice_line` 未清）时才给恢复回执：
        // 确认期内自行 revert 的 default-changed 从未提示过，不得凭空弹恢复。
        let recovered = line.contains("state=ok")
            && self.device_watch.last_notice_line.is_some()
            && self
                .device_watch
                .last_reported
                .as_deref()
                .is_some_and(|previous| !previous.contains("state=ok"));
        if self.device_watch.last_reported.as_deref() != Some(line.as_str()) {
            eprintln!("{line}");
            self.device_watch.last_reported = Some(line.clone());
        }
        // T-FIX-2019479：用户提示与机器行解耦——确认拍门控在
        // `device_watch_notice_due` 一处，首拍只写机器行。
        if let Some(notice) = device_watch_notice_due(&mut self.device_watch, rebuild, &line) {
            apply_device_watch_notice(
                ui,
                &self.engine,
                Some(&notice),
                self.device_watch.backend_errors_acknowledged,
            );
        } else if recovered {
            let notice = device_watch_user_notice("DEVICE-ENDPOINT action=reopen ok=1");
            apply_device_watch_notice(
                ui,
                &self.engine,
                notice.as_ref(),
                self.device_watch.backend_errors_acknowledged,
            );
        }
        if !rebuild {
            return;
        }
        self.reopen_device(ui, config, now);
    }

    /// 非阻塞回收后台音频重连结果（60Hz 心跳顶部调用，避免 `open_device` 阻塞 UI）。
    pub(super) fn poll_pending_reopen(&mut self, ui: &MainWindow, now: std::time::Instant) {
        let Some((_, rx)) = self.pending_reopen.as_ref() else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(EngineHostError::NoEngine),
        };
        let Some((commit, _)) = self.pending_reopen.take() else {
            return;
        };
        match outcome {
            Ok(handle) => {
                let attempt = self.device_watch.failures + 1;
                let opening = self.commit_opened_device(commit, handle);
                let success_line = device_reopen_success_line(&opening, attempt);
                eprintln!("{success_line}");
                self.device_watch.unknown_streak = 0;
                self.device_watch.change_streak = 0;
                self.device_watch.stalled = 0;
                self.device_watch.last_quanta = None;
                let notice = device_watch_user_notice("DEVICE-ENDPOINT action=reopen ok=1");
                apply_device_watch_notice(
                    ui,
                    &self.engine,
                    notice.as_ref(),
                    self.device_watch.backend_errors_acknowledged,
                );
                self.device_watch.last_reported = None;
                self.device_watch.last_notice_line = None;
            }
            Err(error) => self.record_reopen_failure(ui, &error, now),
        }
    }

    pub(super) fn record_reopen_failure(
        &mut self,
        ui: &MainWindow,
        error: &EngineHostError,
        now: std::time::Instant,
    ) {
        self.device_watch.failures = self.device_watch.failures.saturating_add(1);
        let backoff = device_watch_backoff(self.device_watch.failures);
        eprintln!(
            "DEVICE-ENDPOINT action=reopen ok=0 failures={} retry_in_ms={} error={}",
            self.device_watch.failures,
            backoff.as_millis(),
            device_log_token(&error.to_string()),
        );
        let notice = device_watch_user_notice("DEVICE-ENDPOINT action=reopen ok=0");
        apply_device_watch_notice(
            ui,
            &self.engine,
            notice.as_ref(),
            self.device_watch.backend_errors_acknowledged,
        );
        self.device_watch.next_attempt = Some(now + backoff);
    }

    /// 端点看护的**重开一步**（T-FIX-2003138）：退避检查 + 后台线程异步重连声卡（不阻塞 UI 线程）。
    pub(super) fn reopen_device(
        &mut self,
        ui: &MainWindow,
        config: yeban_engine::device::EngineConfig,
        now: std::time::Instant,
    ) {
        if self.pending_reopen.is_some()
            || self.device_watch.next_attempt.is_some_and(|at| now < at)
        {
            return;
        }
        let (task, commit) = match self.prepare_device_open(config) {
            Ok(pair) => pair,
            Err(error) => {
                self.record_reopen_failure(ui, &error, now);
                return;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        if let Err(error) = std::thread::Builder::new()
            .name("yeban-audio-reopen".to_owned())
            .spawn(move || {
                let _ = tx.send(task.execute());
            })
        {
            let err =
                EngineHostError::ExternalPlugin(crate::trf!("无法启动音频重连线程：{}", error));
            self.record_reopen_failure(ui, &err, now);
            return;
        }
        self.pending_reopen = Some((commit, rx));
    }

    /// 端点看护的**只读**读数 `(连续失败次数, 下一次允许重试的时刻)`（判据用）。
    #[must_use]
    pub fn device_watch_state(&self) -> (u32, Option<std::time::Instant>) {
        (self.device_watch.failures, self.device_watch.next_attempt)
    }

    /// 引擎在这个进程里活没活着（`reload` 成功过）。
    #[must_use]
    pub fn has_engine(&self) -> bool {
        self.engine.borrow().has_engine()
    }

    /// 引擎宿主句柄 —— 与 [`wire_transport`] 共用**同一个** `EngineHost`
    #[must_use]
    pub fn engine_handle(&self) -> Rc<RefCell<EngineHost>> {
        Rc::clone(&self.engine)
    }

    /// UI 线程持有的电平消费端（判据读它的面板与计数器）。
    #[must_use]
    pub const fn meters(&self) -> &MeterRuntime {
        &self.meters
    }

    /// 电平消费端的**可写**入口。
    pub const fn meters_mut(&mut self) -> &mut MeterRuntime {
        &mut self.meters
    }

    /// 这一跳要不要读工程（`true` = 标记变了）。
    #[must_use]
    pub fn should_publish(&self, mark: EditMark) -> bool {
        self.engine.borrow().should_publish(mark)
    }

    /// 60Hz 心跳快路径：同 `mark` 仍在等后台 SFZ/音频/冻结任务且无新结果时返回 `false`，免每帧克隆工程。
    #[must_use]
    pub fn should_publish_now(&mut self, mark: EditMark) -> bool {
        self.engine.borrow_mut().should_publish_now(mark)
    }

    /// ⭐ `T-FIX-268`：把**最近一次**音频注入的跳过原因投到界面（同一份报告只投一次）。
    pub fn announce_audio_clip_skips(
        &mut self,
        ui: &MainWindow,
        project: &yeban_model::YebanProjectV1,
    ) -> bool {
        let report = self.engine.borrow().audio_clip_report().clone();
        if self.last_audio_clip_report_revision == Some(report.revision) {
            return false;
        }
        self.last_audio_clip_report_revision = Some(report.revision);
        let text = some_or_return!(audio_clip_skip_notice(project, &report), false);
        report_notice(ui, &text, true);
        true
    }

    /// ⭐ `T-FIX-268`：引擎被整体清空（0 轨 / 无主总线工程）时忘掉上一份注入报告。
    pub fn forget_audio_clip_report_tracking(&mut self) {
        self.last_audio_clip_report_revision = None;
    }

    /// 按 `CommitGraph` 计算从上次已发布标记到 `mark` 是否为纯混音标量过渡（O(1)，无全树扫描）。
    #[must_use]
    pub fn mixer_hint_for_transition(
        &self,
        graph: &yeban_model::CommitGraph,
        mark: EditMark,
    ) -> Option<Vec<yeban_model::EntityId>> {
        let prev = self.engine.borrow().last_published_mark()?;
        EngineHost::mixer_scalar_changed_tracks_between(graph, prev, mark)
    }

    /// **一跳**（`run_gui` 的 16 ms 定时器体）。
    #[must_use]
    pub fn tick(
        &mut self,
        ui: &MainWindow,
        view: &ViewState,
        mark: EditMark,
        project: Option<&yeban_model::YebanProjectV1>,
    ) -> ProductionTick {
        self.tick_impl(ui, view, mark, project, None, None)
    }

    /// 零二次克隆心跳一跳：调用方已持有 `Arc<YebanProjectV1>` 时直接复用为引擎差分基准。
    #[must_use]
    pub fn tick_arc(
        &mut self,
        ui: &MainWindow,
        view: &ViewState,
        mark: EditMark,
        project: Option<std::sync::Arc<yeban_model::YebanProjectV1>>,
    ) -> ProductionTick {
        self.tick_arc_with_hint(ui, view, mark, project, None)
    }

    /// 同 [`Self::tick_arc`]，并附带纯混音标量变更轨提示（跳过 `clip_pool` 深比较）。
    #[must_use]
    pub fn tick_arc_with_hint(
        &mut self,
        ui: &MainWindow,
        view: &ViewState,
        mark: EditMark,
        project: Option<std::sync::Arc<yeban_model::YebanProjectV1>>,
        mixer_tracks_hint: Option<&[yeban_model::EntityId]>,
    ) -> ProductionTick {
        let project_ref = project.as_ref().map(std::sync::Arc::clone);
        self.tick_impl(
            ui,
            view,
            mark,
            project_ref.as_deref(),
            project,
            mixer_tracks_hint,
        )
    }

    fn tick_impl(
        &mut self,
        ui: &MainWindow,
        view: &ViewState,
        mark: EditMark,
        project: Option<&yeban_model::YebanProjectV1>,
        project_arc: Option<std::sync::Arc<yeban_model::YebanProjectV1>>,
        mixer_tracks_hint: Option<&[yeban_model::EntityId]>,
    ) -> ProductionTick {
        let loop_plan = current_loop_plan(ui);
        let mut engine = self.engine.borrow_mut();
        if !engine.has_engine() {
            let _readings = engine.heartbeat();
            let dropped_now = engine.transport_dropped_total();
            let dropped_new = dropped_now.saturating_sub(self.transport_dropped_seen);
            if dropped_new > 0 {
                self.transport_dropped_seen = dropped_now;
            }
            drop(engine);
            apply_engine_error(ui, EnginePublishOutcome::Unchanged);
            report_dropped_transport(ui, dropped_new);
            if ui.get_transport_at_end() {
                ui.set_transport_at_end(false);
            }
            return ProductionTick {
                transport_at_end: false,
                published_revision: None,
                publish_error: None,
                readings: None,
                meters: MeterPump::NoEngine,
            };
        }
        let mut published_revision = None;
        let mut publish_error = None;
        let mut snapshot_metronome = None;
        let mut snapshot_metronome_volume = None;
        if engine.should_publish(mark)
            && let Some(project) = project
        {
            let publish_res = match project_arc {
                Some(arc) => engine.publish_project_arc_with_hint(arc, mark, mixer_tracks_hint),
                None => engine.publish_project(project, mark),
            };
            match publish_res {
                Ok(PublishOutcome::Published(revision)) => {
                    published_revision = Some(revision);
                    snapshot_metronome = Some(project.transport.metronome_enabled);
                    snapshot_metronome_volume = Some(project.transport.metronome_volume);
                }
                Ok(PublishOutcome::Deferred) => {}
                Err(error) => {
                    eprintln!("[yeban-app] 快照发布失败（播放侧仍是上一版）: {error}");
                    publish_error = Some(error.to_string());
                }
            }
        }
        engine.set_loop_plan(loop_plan);
        let readings = engine.heartbeat();
        let dropped_now = engine.transport_dropped_total();
        let dropped_new = dropped_now.saturating_sub(self.transport_dropped_seen);
        if dropped_new > 0 {
            self.transport_dropped_seen = dropped_now;
        }
        engine.publish_automation_for_mark(project, mark);
        let gui_transport = engine.gui_transport_frame();
        let transport = gui_transport.reading;
        let transport_timed_out = gui_transport.timed_out;
        let transport_waited = gui_transport.waited;
        let mut end_stop_at: Option<u64> = None;
        let running_now = transport.state.is_running();
        let mut transport_at_end =
            !running_now && playback_end_reached(transport.position_ticks, view.content_end_tick);
        if !running_now {
            self.end_stop_fired = false;
        } else if !self.end_stop_fired
            && !loop_plan.is_active()
            && playback_end_reached(transport.position_ticks, view.content_end_tick)
        {
            let _ = engine.stop_nonblocking();
            self.end_stop_fired = true;
            end_stop_at = Some(transport.position_ticks);
            transport_at_end = true;
        }
        let scene_applied = engine.scene_launches_applied();
        let position_changed = transport.position_ticks != self.automation_cursor;
        // T-FIX-2021330：暂停时设备参数拖拽提交 / 预设切换只更新内存投影，
        // 位置不变则旧条件永不推送标签，界面停留在旧 static 值 / 旧参数名
        // 直到额外点击整视图重投影。暂停且投影标签与界面模型不一致时同样
        // 推送（播放中位置变化本就每拍推送，不重复判定）。
        let view_labels = if view.automation_lanes.is_empty() || running_now {
            None
        } else {
            Some(view.automation_lane_labels_in(current_language()))
        };
        let labels_stale = view_labels.as_ref().is_some_and(|next| {
            let existing = ui.get_automation_lane_labels();
            existing.row_count() != next.len()
                || next.iter().enumerate().any(|(index, label)| {
                    existing
                        .row_data(index)
                        .is_none_or(|have| have.as_str() != label.as_str())
                })
        });
        let cursor_labels = if !view.automation_lanes.is_empty()
            && should_push_automation_lane_labels(position_changed, labels_stale)
        {
            self.automation_cursor = transport.position_ticks;
            engine
                .automation_cursor_labels(
                    &view.automation_lanes,
                    transport.position_ticks,
                    current_language(),
                )
                .or(view_labels)
        } else {
            None
        };
        let running_changed = running_now != self.fader_running;
        let fader_values = if !ui.get_mixer_drag_active()
            && !view.automation_lanes.is_empty()
            && (position_changed || running_changed)
        {
            self.fader_running = running_now;
            engine.track_volume_mirror_at_with_project(
                view,
                project,
                transport.position_ticks,
                running_now,
            )
        } else {
            None
        };
        let pan_values = if !ui.get_mixer_drag_active()
            && !view.automation_lanes.is_empty()
            && (position_changed || running_changed)
        {
            engine.track_pan_mirror_at_with_project(
                view,
                project,
                transport.position_ticks,
                running_now,
            )
        } else {
            None
        };
        let device_param_updates = if !ui.get_mixer_drag_active()
            && !view.automation_lanes.is_empty()
            && running_now
            && position_changed
        {
            let sel_track = ui.get_selected_track_id();
            engine.device_param_mirror_at(
                project,
                sel_track.as_str(),
                transport.position_ticks,
                running_now,
            )
        } else {
            None
        };
        let clip_launching = engine.is_clip_launching();
        let vst3_fault_notice = engine.take_new_vst3_fault();
        let freeze_bake_notices = if project.is_some() {
            engine.take_deferred_freeze_bake_notices()
        } else {
            Vec::new()
        };
        drop(engine);
        if let Some(project) = project {
            self.announce_audio_clip_skips(ui, project);
            announce_freeze_bake_notices(ui, project, freeze_bake_notices);
        }
        if let Some(applied) = scene_applied {
            if applied > self.scene_applied_seen {
                self.scene_applied_seen = applied;
                let status = ui.get_scene_launch_status();
                if status.starts_with("已排队") || status.starts_with("已开始") {
                    let name = scene_launch_name_from_status(status.as_str());
                    set_scene_launch_status(ui, &format!("已生效：{name}"));
                }
            } else if applied < self.scene_applied_seen {
                self.scene_applied_seen = applied;
            }
        }
        if let Some(clip_active) = clip_launching {
            let selected_track = ui.get_session_selected_track_index();
            let selected_scene = ui.get_session_selected_scene_index();
            if clip_active && selected_track >= 0 && selected_scene >= 0 {
                if ui.get_session_playing_track_index() < 0 {
                    ui.set_session_playing_track_index(selected_track);
                    ui.set_session_playing_scene_index(selected_scene);
                    let status = ui.get_session_clip_launch_status();
                    if status.starts_with("已排队") {
                        set_clip_launch_status(ui, "正在播放：该格片段");
                    }
                }
            } else if !clip_active && ui.get_session_playing_track_index() >= 0 {
                ui.set_session_playing_track_index(-1);
                ui.set_session_playing_scene_index(-1);
                ui.set_session_selected_track_index(-1);
                ui.set_session_selected_scene_index(-1);
                set_clip_launch_status(ui, "已结束：片段播完，回到主线");
            }
        }
        apply_engine_error(
            ui,
            match (&publish_error, published_revision) {
                (Some(error), _) => EnginePublishOutcome::Failed(error),
                (None, Some(_)) => EnginePublishOutcome::Published,
                (None, None) => EnginePublishOutcome::Unchanged,
            },
        );
        if let Some(notice) = vst3_fault_notice {
            report_notice(ui, notice, true);
        }
        apply_transport(ui, transport);
        if let Some(project) = project {
            if !ui.get_bpm_field_editing() {
                apply_active_tempo_display(ui, active_tempo_bpm(project, transport.position_ticks));
            }
            let live_chord =
                crate::bridge::project_chord_label_at(project, transport.position_ticks);
            if ui.get_status_chord().as_str() != live_chord.as_str() {
                ui.set_status_chord(live_chord.into());
            }
        }
        if transport_timed_out {
            let waited_ms = transport_waited.map_or(1_000, |waited| waited.as_millis());
            let message = crate::trf!(
                "走带命令 {} ms 未确认，已回弹到引擎实际读数（请检查音频设备是否卡住）",
                waited_ms
            );
            ui.set_status_selection(message.clone().into());
            emit_module_receipt(
                ui,
                "transport",
                &[
                    "outcome=optimistic-rollback".to_owned(),
                    "reason=confirmation-timeout".to_owned(),
                    format!("waited_ms={waited_ms}"),
                ],
                true,
            );
            // 瞬时走带回弹提示响亮弹出但走可自动消退通道（4s），避免常驻遮挡且阻塞后续信息 toast。
            report_notice(ui, &message, false);
        }
        // 只在真翻转时写：空闲心跳每拍重写同一布尔会白白触发一次整窗重绘。
        if ui.get_transport_at_end() != transport_at_end {
            ui.set_transport_at_end(transport_at_end);
        }
        if let Some(values) = fader_values {
            apply_track_volume_mirror(ui, &values);
        }
        if let Some(pans) = pan_values {
            apply_track_pan_mirror(ui, &pans);
        }
        if let Some(updates) = device_param_updates {
            apply_device_param_mirror(ui, &updates);
        }
        if let Some(at_tick) = end_stop_at {
            emit_module_receipt(
                ui,
                "transport",
                &[
                    "outcome=auto-stopped".to_owned(),
                    "reason=project-end".to_owned(),
                    format!("at_tick={at_tick}"),
                ],
                true,
            );
            report_notice(
                ui,
                &crate::tr!("已播放到工程结尾，自动停止（位置保留）"),
                false,
            );
        }
        report_dropped_transport(ui, dropped_new);
        let running = transport.state.is_running();
        let current = ui.get_roll_scroll_x();
        self.follow.set_centered(ui.get_scroll_in_play());
        if self.follow.observe(running, current) {
            let centered = self.follow.centered;
            let playhead = ui.get_playhead_px();
            let viewport = follow_viewport_px(
                ui.get_arrangement_timeline_px(),
                ui.get_piano_roll_grid_width(),
                ui.get_console_maximized(),
                ui.get_show_lower_dock() && ui.get_console_tab() == 0,
            );
            let next = if centered {
                follow_scroll_centered(playhead, current, viewport, running, true)
            } else {
                follow_scroll(playhead, current, viewport, running, true)
            };
            if let Some(next) = next {
                let width = slint::ComponentHandle::window(ui).size().width as f32;
                apply_scroll_view(ui, view, width, next);
                self.follow.commit(next);
            }
        }
        apply_metronome_mirror(ui, snapshot_metronome, snapshot_metronome_volume);
        if let Some(labels) = cursor_labels {
            let existing = ui.get_automation_lane_labels();
            if !update_string_model_in_place(&existing, &labels) {
                ui.set_automation_lane_labels(strings(&labels));
            }
        }
        ProductionTick {
            transport_at_end,
            published_revision,
            publish_error,
            readings: Some(readings),
            meters: pump_meters(ui, &mut self.meters, view),
        }
    }
}

/// 电平长度契约的提示口径（T-FIX-1126；纯函数、可判据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeterNotice {
    /// 界面行数与投影轨道数一致 —— 不提示。
    Silent,
    /// 接入中（旧投影 0 轨、界面已有行）—— 暂态，成功后撤销。
    Settling,
    /// 两边都已就绪却仍不等 —— 真实计数不一致，响亮提示。
    Mismatch,
}

/// 由 [`meter_pause_notice`] 的判定生成文案；`None` = 静默（一致）。
#[must_use]
pub fn meter_pause_notice_text(kind: MeterNotice, rows: usize, projected: usize) -> Option<String> {
    match kind {
        MeterNotice::Silent => None,
        MeterNotice::Settling => Some(crate::tr!(
            "混音台电平接入中：工程通道正在同步，完成后自动显示。"
        )),
        MeterNotice::Mismatch => Some(crate::trf!(
            "混音台电平暂停：界面 {} 条通道、电平投影 {} 条（非主总线轨）；换工程完成后自动恢复。",
            rows,
            projected
        )),
    }
}

/// 判定当前长度失配该显示什么（见 [`MeterNotice`] 的口径）。
#[must_use]
pub fn meter_pause_notice(rows: usize, projected: usize) -> MeterNotice {
    if rows == projected {
        MeterNotice::Silent
    } else if projected == 0 && rows > 0 {
        MeterNotice::Settling
    } else {
        MeterNotice::Mismatch
    }
}

/// 一条回执是否由电平长度契约写出（接入中 / 暂停两种文案）。
#[must_use]
pub fn is_meter_notice(text: &str) -> bool {
    text.starts_with(&crate::tr!("混音台电平接入中"))
        || text.starts_with(&crate::tr!("混音台电平暂停"))
}

/// 清除由长度失配写出的"电平暂停/接入中"提示（toast + 模块回执行 + 浮位）。
pub(super) fn clear_meter_pause_notice(ui: &MainWindow) {
    if is_meter_notice(&ui.get_module_status_text()) {
        ui.set_module_status("".into());
        ui.set_module_status_text("".into());
        ui.set_module_status_succeeded(false);
    }
    if is_meter_notice(&ui.get_toast_message()) {
        crate::toast::dismiss(ui);
        ui.set_show_floating_toast(false);
    }
}

/// **电平腿的一跳**：抽干队列 → 对齐投影 → 写进界面。
pub fn pump_meters(ui: &MainWindow, meters: &mut MeterRuntime, view: &ViewState) -> MeterPump {
    let clear_requested = METER_OVER_CLEAR_REQUESTED.with(|flag| flag.replace(false));
    if clear_requested || !ui.get_playing() {
        meters.clear_over_latches();
    }
    meters.poll(view.tracks.len() + 1);
    let snapshot = meters.snapshot(view);
    let rows = slint::Model::row_count(&ui.get_track_names());
    let projected = snapshot.tracks.len();
    let kind = meter_pause_notice(rows, projected);
    if kind != MeterNotice::Silent {
        if meters.note_length_mismatch()
            && let Some(notice) = meter_pause_notice_text(kind, rows, projected)
        {
            eprintln!("[yeban-app] 电平：{notice}");
            report_notice(ui, &notice, kind == MeterNotice::Mismatch);
        }
        return MeterPump::LengthMismatch { rows, projected };
    }
    clear_meter_pause_notice(ui);
    meters.clear_length_mismatch();
    if meters.needs_ui_apply(snapshot.tracks.len(), snapshot.stale) {
        apply_meters(ui, &snapshot);
        meters.mark_ui_applied(snapshot.tracks.len(), snapshot.stale);
    }
    MeterPump::Applied(snapshot)
}

/// 把**引擎的**走带读数注入界面（`playing` 显示态 + 时间码 + 走带光标位置）。
pub fn apply_transport(ui: &MainWindow, reading: TransportReading) {
    let running = reading.state.is_running();
    if ui.get_playing() != running {
        ui.set_playing(running);
    }
    if ui.get_is_playing() != running {
        ui.set_is_playing(running);
    }
    // 新的播放一旦开始，上一轮“工程末自动停止”的回执已不再代表当前状态：
    // 立即清掉，避免循环回绕/停止后底栏还滞留旧提示。
    if running && !ui.get_module_status_text().is_empty() {
        let stale_end = crate::tr!("已播放到工程结尾，自动停止（位置保留）");
        if ui.get_module_status_text().as_str() == stale_end {
            ui.set_module_status("".into());
            ui.set_module_status_text("".into());
            ui.set_module_status_succeeded(false);
            if ui.get_toast_message().as_str() == stale_end {
                crate::toast::dismiss(ui);
                ui.set_show_floating_toast(false);
            }
        }
    }
    let next_ticks = i32::try_from(reading.position_ticks).unwrap_or(i32::MAX);
    let ticks_changed = ui.get_playhead_ticks() != next_ticks;
    if ticks_changed {
        ui.set_playhead_ticks(next_ticks);
    }
    let tc_sig = (
        reading.position_ticks,
        ui.get_timecode_ticks_beat(),
        ui.get_timecode_ticks_bar(),
        ui.get_timecode_meter_map().row_count(),
    );
    thread_local! {
        static LAST_TC_SIG: std::cell::Cell<Option<(u64, i32, i32, usize)>> =
            const { std::cell::Cell::new(None) };
    }
    let sig_changed = LAST_TC_SIG.with(|cell| {
        if cell.get() == Some(tc_sig) {
            false
        } else {
            cell.set(Some(tc_sig));
            true
        }
    });
    if ticks_changed || sig_changed || ui.get_timecode().is_empty() {
        let tc = SharedString::from(transport_timecode(ui, reading.position_ticks));
        if ui.get_timecode() != tc {
            ui.set_timecode(tc.clone());
        }
        if ui.get_timecode_text() != tc {
            ui.set_timecode_text(tc);
        }
    }
}

/// ⭐ T-FIX-2012370：启动路径恢复保存的播放头。
pub fn restore_startup_playhead(
    ui: &MainWindow,
    engine: &mut EngineHost,
    saved: Option<u64>,
) -> bool {
    let saved = some_or_return!(saved.filter(|tick| *tick > 0), false);
    let reading = engine.seek_nonblocking(saved);
    apply_transport(ui, reading);
    true
}

/// 随窗口托管不可变拍号图，保留完整 tick 精度并避免每个走带心跳重建。
pub(super) struct TransportMeterMap(pub(super) std::sync::Arc<yeban_model::BarGrid>);

impl slint::Model for TransportMeterMap {
    type Data = SharedString;

    fn row_count(&self) -> usize {
        self.0.segments().len()
    }

    fn row_data(&self, row: usize) -> Option<Self::Data> {
        let segment = self.0.segments().get(row)?;
        let signature = segment.time_signature;
        Some(
            format!(
                "{} {}/{}",
                segment.start_tick, signature.numerator, signature.denominator
            )
            .into(),
        )
    }

    fn model_tracker(&self) -> &dyn slint::ModelTracker {
        &()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub(super) fn timecode_grid_of(ui: &MainWindow) -> Option<crate::bridge::TimecodeGrid> {
    crate::bridge::TimecodeGrid::from_injected(
        ui.get_timecode_ticks_beat(),
        ui.get_timecode_ticks_bar(),
    )
}

pub(super) fn transport_timecode(ui: &MainWindow, tick: u64) -> String {
    let meter_map = ui.get_timecode_meter_map();
    if let Some(projected) = meter_map.as_any().downcast_ref::<TransportMeterMap>() {
        projected.0.timecode_at(tick)
    } else if meter_map.row_count() == 0 {
        crate::bridge::timecode_for_ticks(timecode_grid_of(ui), tick)
    } else {
        format!("tick {tick}")
    }
}

/// ⭐ **走带切换的语义**（任务单 `#227`：负责人裁决"用 Logic 方案"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadCommand {
    /// 从**当前位置**起播（`EngineHost::play`，位置保留）。
    Play,
    /// 停住、**位置保留**（`EngineHost::stop`；引擎的 `Stop` 本就是暂停语义）。
    Stop,
    /// **回到起点**并保持停住（`EngineHost::seek(0)`）。
    RewindToStart,
    /// ⭐ T-FIX-2004162：**回到起点并立即起播**（结尾态的一键回头试听）。
    Restart,
}

/// Logic 的"连按 `Space` 回起点"时间窗：**500 ms**（含边界）。
pub const HEAD_DOUBLE_TAP_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

/// 一次 `Space`（或 `Shift+Space`）在给定走带状态 / 上一次停住时刻下**该做什么**。
#[must_use]
pub fn head_command(
    running: bool,
    last_space_stop: Option<std::time::Instant>,
    now: std::time::Instant,
) -> HeadCommand {
    head_command_at_end(running, last_space_stop, now, false)
}

/// ⭐ T-FIX-2004162：在 [`head_command`] 的同一套语义上，补上**结尾态**。
#[must_use]
pub fn head_command_at_end(
    running: bool,
    last_space_stop: Option<std::time::Instant>,
    now: std::time::Instant,
    at_end: bool,
) -> HeadCommand {
    if running {
        return HeadCommand::Stop;
    }
    if at_end {
        return HeadCommand::Restart;
    }
    if last_space_stop
        .is_some_and(|stopped| now.saturating_duration_since(stopped) <= HEAD_DOUBLE_TAP_WINDOW)
    {
        return HeadCommand::RewindToStart;
    }
    HeadCommand::Play
}

/// ⭐ T-FIX-1122：走带播放是否越过了**工程内容末尾**，该自动停住（Logic 口径）。
#[must_use]
pub const fn playback_end_reached(position_ticks: u64, content_end_tick: u64) -> bool {
    content_end_tick > 0 && position_ticks >= content_end_tick
}

/// 把 `MainWindow` 的**走带回调**接到引擎（[`crate::engine_host::EngineHost`]）。
pub fn wire_transport(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    project: Option<SharedProject>,
    undo: Option<Rc<UndoPort>>,
) {
    let _ = wire_transport_with_wiring(ui, engine, project, undo, None);
}

/// ⭐ T-FIX-348 的判据缝：走带装配 ＋ **可注入的录音器端口**。
pub fn wire_transport_with_record(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    project: Option<SharedProject>,
    undo: Option<Rc<UndoPort>>,
    wiring: RecordWiring,
) -> Rc<RefCell<crate::record_wav::Recorder>> {
    wire_transport_with_wiring(ui, engine, project, undo, Some(wiring))
}

/// 走带装配的**录音端口**（生产路径用 `None`，即产品 plan ＋ 真设备源）。
pub struct RecordWiring {
    /// 录音落盘路径与建环参数。
    pub plan: crate::record_wav::RecordPlan,
    /// 输入源工厂（生产 = 真设备；判据 = 脚本化源）。
    pub factory: Rc<dyn crate::record_device::InputSourceFactory>,
    /// 录音结果落点（生产 = 界面回执）。
    pub outcome: Rc<dyn RecordOutcomePort>,
    /// 起录时读一次的播放头（T-FIX-239：`toggle()` 在起录那一刻读它 ＋ 预备拍
    pub playhead_tick: Rc<dyn Fn() -> u64>,
    /// ⭐ T-FIX-748：预备拍发声的引擎端口（`None` ⇒ 无声预备拍，见 `CountInEnginePort`）。
    pub count_in_engine: Option<Rc<dyn CountInEnginePort>>,
}

pub(super) fn wire_transport_with_wiring(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    project: Option<SharedProject>,
    undo: Option<Rc<UndoPort>>,
    wiring: Option<RecordWiring>,
) -> Rc<RefCell<crate::record_wav::Recorder>> {
    let quantization_ui = slint::ComponentHandle::as_weak(ui);
    let quantization_undo = undo.clone();
    ui.on_transport_set_launch_quantization(move |index| {
        let ui = try_upgrade_ui!(quantization_ui);
        let Some(value) = launch_quantization_from_index(index) else {
            report_notice(&ui, &crate::trf!("启动量化档位无效（{}）", index), true);
            return;
        };
        let Some(port) = quantization_undo.as_deref() else {
            report_notice(&ui, &crate::tr!("没有活跃工程，无法设置启动量化"), true);
            return;
        };
        let Some(old) = port.with_project(|project| project.transport) else {
            report_notice(&ui, &crate::tr!("没有活跃工程，无法设置启动量化"), true);
            return;
        };
        if old.launch_quantization != value {
            let new = yeban_model::TransportConfig {
                launch_quantization: value,
                ..old
            };
            commit_transport_config(&ui, port, "set launch quantization", old, new);
        }
    });

    let head_stop = Rc::new(std::cell::Cell::new(None::<std::time::Instant>));

    wire_marker_actions(ui, Rc::clone(&engine), undo.clone());

    {
        let weak = slint::ComponentHandle::as_weak(ui);
        let locate_engine = Rc::clone(&engine);
        let locate_undo = undo.clone();
        ui.on_toast_locate_playhead(move || {
            let ui = upgrade_ui!(weak);
            let Some(port) = locate_undo.as_ref() else {
                report_notice(&ui, &crate::tr!("工程未就绪，无法定位播放头"), true);
                return;
            };
            let Some(located) = port.with_project(|project| note_paste_locate_tick(project, &ui))
            else {
                report_notice(&ui, &crate::tr!("工程未就绪，无法定位播放头"), true);
                return;
            };
            let Some(start) = located else {
                report_note_paste_failure(&ui, NotePasteFailure::NoTargetClip);
                return;
            };
            commit_seek(&ui, &locate_engine, start, "note-paste-locate");
            let count = clipboard_paste_notes_from_port(&ui, port);
            if count > 0 {
                report_note_clipboard(&ui, NoteClipboardVerb::Paste, count);
            } else if let Some(reason) =
                port.with_project(|project| note_paste_failure_reason(project, &ui))
            {
                report_note_paste_failure(&ui, reason);
            }
        });
    }
    {
        let weak = slint::ComponentHandle::as_weak(ui);
        ui.on_toast_copy_details(move || {
            let ui = upgrade_ui!(weak);
            let detail = ui.get_toast_detail_text().to_string();
            if detail.is_empty() {
                return;
            }
            match copy_text_to_clipboard(&detail) {
                Ok(()) => report_notice(&ui, &crate::tr!("已复制详情"), false),
                Err(error) => report_notice(&ui, &crate::trf!("复制详情失败：{}", error), true),
            }
        });
    }
    wire_timecode_commit(ui, Rc::clone(&engine), project.clone());

    let live_plugin_project = project.as_ref().cloned();
    let toggle = Rc::clone(&engine);
    let toggle_ui = slint::ComponentHandle::as_weak(ui);
    let toggle_head = Rc::clone(&head_stop);
    ui.on_toggle_play(move || {
        let _input_latency = crate::ui_latency::InputResponseGuard::start("transport-play");
        let stopped_recording = if toggle.try_borrow().is_ok() {
            stop_transport_recording()
        } else {
            false
        };
        if stopped_recording {
            if let Ok(mut engine) = toggle.try_borrow_mut() {
                let reading = engine.stop_nonblocking();
                toggle_head.set(Some(std::time::Instant::now()));
                let dispatch = engine.last_transport_dispatch();
                drop(engine);
                if let Some(ui) = toggle_ui.upgrade() {
                    apply_transport(&ui, reading);
                    report_transport_dispatch(&ui, dispatch);
                }
            }
            return;
        }
        let Ok(mut engine) = toggle.try_borrow_mut() else {
            eprintln!("[yeban-app] 忽略 toggle-play：引擎正被同一线程借用（重入）⇒ 本次按键无效");
            return;
        };
        if !engine.transport_ready() {
            drop(engine);
            if let Some(ui) = toggle_ui.upgrade() {
                report_notice(&ui, &crate::tr!("音频引擎未连接：无法播放。"), true);
            }
            return;
        }
        let at_end = toggle_ui
            .upgrade()
            .is_some_and(|ui| ui.get_transport_at_end());
        let now = std::time::Instant::now();
        let current_state = engine.gui_transport_frame().reading.state;
        let reading =
            match head_command_at_end(current_state.is_running(), toggle_head.get(), now, at_end) {
                HeadCommand::Stop => {
                    toggle_head.set(Some(now));
                    engine.stop_nonblocking()
                }
                HeadCommand::RewindToStart => {
                    toggle_head.set(None);
                    engine.seek_nonblocking(0)
                }
                HeadCommand::Restart => {
                    toggle_head.set(None);
                    engine.restart_from_start_nonblocking()
                }
                HeadCommand::Play => {
                    toggle_head.set(None);
                    engine.play_nonblocking()
                }
            };
        let dispatch = engine.last_transport_dispatch();
        drop(engine);
        if let Some(ui) = toggle_ui.upgrade() {
            apply_transport(&ui, reading);
            if reading.state.is_running() {
                announce_offline_only_plugins(&ui, live_plugin_project.as_ref());
            }
            report_transport_dispatch(&ui, dispatch);
        } else {
            debug_assert!(false, "MainWindow 在回调执行期间被销毁");
        }
    });

    let stop = Rc::clone(&engine);
    let stop_ui = slint::ComponentHandle::as_weak(ui);
    let stop_head = Rc::clone(&head_stop);
    let stop_undo = undo.clone();
    ui.on_stop(move || {
        let _input_latency = crate::ui_latency::InputResponseGuard::start("transport-stop");
        if stop.try_borrow().is_ok() {
            stop_transport_recording();
        }
        let Ok(mut engine) = stop.try_borrow_mut() else {
            eprintln!("[yeban-app] 忽略 stop：引擎正被同一线程借用（重入）⇒ 本次按键无效");
            return;
        };
        let pending_in_engine = engine.has_pending_scene_launch();
        let pending_status = stop_ui.upgrade().is_some_and(|ui| {
            let status = ui.get_scene_launch_status();
            status.starts_with("已排队") || status.starts_with("已开始")
        });
        let cancelled_pending =
            pending_in_engine == Some(true) || (pending_in_engine.is_none() && pending_status);
        let reading = engine.stop_and_rewind_nonblocking();
        stop_head.set(None);
        let dispatch = engine.last_transport_dispatch();
        drop(engine);
        if let Some(ui) = stop_ui.upgrade() {
            apply_transport(&ui, reading);
            report_transport_dispatch(&ui, dispatch);
            reset_horizontal_view_to_start(&ui, stop_undo.as_deref());
            if cancelled_pending {
                if dispatch.is_dropped() {
                    set_scene_launch_status(
                        &ui,
                        "停止命令没有送到引擎：场景启动未被取消（再按一次）",
                    );
                } else {
                    apply_current_scene(&ui, None);
                    set_scene_launch_status(&ui, "已取消：停止");
                }
            }
        } else {
            debug_assert!(false, "MainWindow 在回调执行期间被销毁");
        }
    });

    let jump_to_loop_start_engine = Rc::clone(&engine);
    let jump_to_loop_start_ui = slint::ComponentHandle::as_weak(ui);
    ui.on_jump_to_loop_start(move || {
        let ui = upgrade_ui!(jump_to_loop_start_ui);
        let start = u64::try_from(ui.get_cycle_start_ticks()).unwrap_or(0);
        let end = u64::try_from(ui.get_cycle_end_ticks()).unwrap_or(0);
        if !loop_range_is_valid(start, end) {
            report_notice(
                &ui,
                &crate::tr!(
                    "未设置循环区间：请先用「按选区设循环」设置循环区间，再跳转到循环起点。"
                ),
                true,
            );
            return;
        }
        commit_seek(&ui, &jump_to_loop_start_engine, start, "jump-to-loop-start");
        report_notice(
            &ui,
            &crate::trf!("[走带] 已跳转到循环起点：{} ticks。", start),
            false,
        );
    });

    if let Some(project) = project.as_ref() {
        ui.set_metronome_on(project.borrow().transport.metronome_enabled);
        ui.set_metronome_volume(i32::from(project.borrow().transport.metronome_volume));
    }
    let metronome_engine = Rc::clone(&engine);
    let metronome_project = project.as_ref().cloned();
    let metronome_undo = undo.clone();
    let metronome_ui = slint::ComponentHandle::as_weak(ui);
    ui.on_toggle_metronome(move || {
        let ui = upgrade_ui!(metronome_ui);
        if metronome_undo.is_some() {
            apply_action(&ui, metronome_undo.as_ref(), None, Action::ToggleMetronome);
            return;
        }
        let Some(project) = metronome_project.as_ref() else {
            eprintln!(
                "[yeban-app] 忽略 toggle-metronome：装配层既没有权威会话也没有工程 ⇒ 本次按键无效"
            );
            return;
        };
        let Ok(mut engine) = metronome_engine.try_borrow_mut() else {
            eprintln!(
                "[yeban-app] 忽略 toggle-metronome：引擎正被同一线程借用（重入）⇒ 本次按键无效"
            );
            return;
        };
        let project_guard = project.borrow();
        let mut context = EngineCommandContext {
            host: &mut engine,
            project: &project_guard,
            metronome_on: Some(ui.get_metronome_on()),
        };
        apply_action(&ui, None, Some(&mut context), Action::ToggleMetronome);
    });

    let monitor_engine = Rc::clone(&engine);
    let monitor_ui = slint::ComponentHandle::as_weak(ui);
    ui.on_toggle_input_monitor(move || {
        let ui = upgrade_ui!(monitor_ui);
        match toggle_input_monitor(&ui, Some(&monitor_engine)) {
            Ok(true) => {
                report_notice(
                    &ui,
                    &crate::tr!("输入监听已开启：武装一条音频轨后即可听到输入（监听中）"),
                    false,
                );
            }
            Ok(false) => report_notice(&ui, &crate::tr!("输入监听已关闭"), false),
            Err(error) => report_notice(&ui, &crate::trf!("输入监听未接通：{}", error), true),
        }
    });

    let metronome_volume_undo = undo.clone();
    let metronome_volume_ui = slint::ComponentHandle::as_weak(ui);
    ui.on_set_metronome_volume(move |value| {
        let ui = upgrade_ui!(metronome_volume_ui);
        let Some(port) = metronome_volume_undo.as_deref() else {
            eprintln!("[yeban-app] 忽略 set-metronome-volume：没有权威会话 ⇒ 音量无处落盘");
            return;
        };
        let Some(old_config) = port.with_project(|project| project.transport) else {
            eprintln!("[yeban-app] 忽略 set-metronome-volume：权威会话此刻没有活跃工程");
            return;
        };
        let mut new_config = old_config;
        new_config.metronome_volume =
            u8::try_from(value.clamp(0, i32::from(yeban_model::project::METRONOME_VOLUME_MAX)))
                .unwrap_or(yeban_model::project::METRONOME_VOLUME_MAX);
        if new_config == old_config {
            ui.set_metronome_volume(i32::from(old_config.metronome_volume));
            return;
        }
        if commit_transport_config(&ui, port, "set metronome volume", old_config, new_config) {
            ui.set_metronome_volume(i32::from(new_config.metronome_volume));
        }
    });

    let wiring_is_production = wiring.is_none();
    let wiring = match wiring {
        Some(wiring) => wiring,
        None => {
            let playhead_engine = Rc::clone(&engine);
            RecordWiring {
                plan: crate::record_wav::RecordPlan::production(),
                factory: match engine.borrow().input_monitor_tap() {
                    Some(tap) => crate::record_device::default_input_factory_with_tap(tap),
                    None => crate::record_device::default_input_factory(),
                },
                outcome: Rc::new(UiRecordOutcome),
                playhead_tick: Rc::new(move || playhead_engine.borrow().transport().position_ticks),
                count_in_engine: Some(Rc::new(EngineCountInPort::new(Rc::clone(&engine)))),
            }
        }
    };
    let (_recorder, control) =
        install_record_control(ui, project, undo, wiring, Some(Rc::clone(&engine)));
    if wiring_is_production && std::env::var_os("YEBAN_UI_RECORD_WAV_PATH").is_none() {
        control.unique_per_take.set(true);
    }
    _recorder
}

/// ⭐ **录音结果落到界面的端口**（任务单 `#88` 的可注入面之一）。
pub trait RecordOutcomePort {
    /// 落一次录音结果（`Some(文本)` ⇒ 失败**出声**；`None` ⇒ 无事）。
    fn report(&self, ui: &MainWindow, error: Option<String>);
}

/// **产品落点**：转调既有的 [`apply_record_outcome`]（`stderr` ＋ 读 `recording`）。
#[derive(Debug, Clone, Copy, Default)]
pub struct UiRecordOutcome;

impl RecordOutcomePort for UiRecordOutcome {
    fn report(&self, ui: &MainWindow, error: Option<String>) {
        apply_record_outcome(ui, error);
    }
}

pub(super) fn record_landing_warning(
    landing: Option<String>,
    capture: Option<String>,
) -> Option<String> {
    match (landing, capture) {
        (Some(landing), Some(capture)) => Some(format!("{landing}\n{capture}")),
        (landing, capture) => landing.or(capture),
    }
}

/// ⭐ 任务单 `#213`：录音器已被同一线程借用时的**一行**降级文案。
pub(super) const RECORD_REENTRY_STDERR: &str =
    "[yeban-app] 忽略 toggle-record：录音器正被同一线程借用（重入）⇒ 本次按键无效";

/// ⭐ T-FIX-348：停止 / 空格撞上录音器重入时的降级文案（与录音键分开，便于判据定位入口）。
pub(super) const RECORD_STOP_REENTRY_STDERR: &str =
    "[yeban-app] 忽略 stop：录音器正被同一线程借用（重入）⇒ 走带继续停止，但本次 take 未结束";

/// ⭐ **T-FIX-2019869**：录音键被残留态拦下时给用户看的**响亮**文案（⛔ 不静默）。
///
/// `still_starting`：上一次起录的「正在启动录音…」还没落地（16 ms 单帧延迟内二次按键）；
/// 否则是录音器正被同一线程借用。两句话都点明「本次按键无效」与「再按一次的时机」，
/// 避免 Windows nightly 上「第二次按录音毫无反应」的静默体验。
#[must_use]
pub(super) fn record_key_blocked_text(still_starting: bool) -> String {
    let lang = crate::host::current_language();
    let text = if still_starting {
        crate::l9!(lang;
            "录音正在启动中，本次按键无效；请等起录落地后再按一次";
            "Recording is still starting, so this key press did nothing; press again once it settles";
            "L'enregistrement démarre encore : cette pression n'a rien fait ; appuyez de nouveau une fois le démarrage terminé";
            "La grabación aún se está iniciando: esta pulsación no hizo nada; pulse otra vez cuando termine el arranque";
            "A gravação ainda está iniciando: esta tecla não fez nada; pressione de novo quando o início terminar";
            "録音の開始処理中です。今回のキー操作は無効でした。開始が終わってからもう一度押してください";
            "녹음 시작 중입니다. 이번 키 입력은 무효였습니다. 시작이 끝난 뒤 다시 눌러 주세요";
            "Запись ещё запускается: это нажатие ничего не сделало. Нажмите ещё раз после завершения запуска";
            "Die Aufnahme startet noch; dieser Tastendruck blieb wirkungslos — bitte erneut drücken, sobald der Start abgeschlossen ist"
        )
    } else {
        crate::l9!(lang;
            "录音器正被占用，本次录音键无效；请等当前操作结束后再按一次";
            "The recorder is busy, so this recording key press did nothing; press again once the current operation finishes";
            "L'enregistreur est occupé : cette touche d'enregistrement n'a rien fait ; appuyez de nouveau une fois l'opération en cours terminée";
            "El grabador está ocupado: esta tecla de grabación no hizo nada; pulse otra vez al terminar la operación actual";
            "O gravador está ocupado: esta tecla de gravação não fez nada; pressione de novo quando a operação atual terminar";
            "レコーダーが使用中です。今回の録音キーは無効でした。現在の操作が終わってからもう一度押してください";
            "레코더가 사용 중입니다. 이번 녹음 키는 무효였습니다. 현재 작업이 끝난 뒤 다시 눌러 주세요";
            "Рекордер занят: это нажатие клавиши записи ничего не сделало. Нажмите ещё раз после завершения текущей операции";
            "Der Rekorder ist belegt; dieser Aufnahmetastendruck blieb wirkungslos — bitte nach der laufenden Operation erneut drücken"
        )
    };
    text.to_owned()
}

/// ⭐ **预备拍长度（帧）的唯一取数口径**（`D-UI-23`）。
#[must_use]
pub fn record_count_in(
    undo: Option<&UndoPort>,
    frozen: Option<&YebanProjectV1>,
    sample_rate: u32,
) -> u64 {
    match undo {
        Some(port) => port
            .with_project(|live_project| {
                crate::record_wav::count_in_frames(live_project, sample_rate)
            })
            .unwrap_or(0),
        None => frozen.map_or(0, |project| {
            crate::record_wav::count_in_frames(project, sample_rate)
        }),
    }
}

/// ⭐ **预备拍长度（tick）的唯一取数口径**（T-FIX-239，[`record_count_in`] 的
#[must_use]
pub fn record_count_in_ticks(undo: Option<&UndoPort>, frozen: Option<&YebanProjectV1>) -> u64 {
    match undo {
        Some(port) => port
            .with_project(crate::record_wav::count_in_ticks)
            .unwrap_or(0),
        None => frozen.map_or(0, crate::record_wav::count_in_ticks),
    }
}

/// ⭐ T-FIX-748：预备拍发声要的音乐事实（拍号 ＋ 文档节拍器开关）。
pub(super) fn count_in_facts(
    undo: Option<&UndoPort>,
    frozen: Option<&YebanProjectV1>,
    sample_rate: u32,
) -> Option<(MetronomePlan, bool)> {
    let project_facts = |project: &YebanProjectV1| {
        let plan = MetronomePlan::from_project(
            sample_rate,
            project.time_signature,
            &project.time_signature_map,
        )?
        .with_volume(f32::from(project.transport.metronome_volume) / 100.0);
        Some((plan, project.transport.metronome_enabled))
    };
    match undo {
        Some(port) => port.with_project(project_facts).flatten(),
        None => frozen.and_then(project_facts),
    }
}

/// ⭐ **T-FIX-2005294：起录时一次算出 punch 门控 ＋ 循环轮换**（帧口径，见 [`crate::record_wav::RecordGate`]）。
pub fn resolve_record_gate(
    undo: Option<&UndoPort>,
    frozen: Option<&YebanProjectV1>,
    ui: Option<&MainWindow>,
    start_tick: u64,
    sample_rate: u32,
) -> Result<(crate::record_wav::RecordGate, u64), String> {
    let compute =
        |project: &YebanProjectV1| compute_record_gate(project, ui, start_tick, sample_rate);
    let resolved = match undo {
        Some(port) => port.with_project(compute).unwrap_or(Ok((
            crate::record_wav::RecordGate::default(),
            start_tick,
            None,
        ))),
        None => frozen.map_or(
            Ok((crate::record_wav::RecordGate::default(), start_tick, None)),
            compute,
        ),
    }?;
    let (gate, record_start_tick, degradation) = resolved;
    // 降级必须让用户看见：本遍只录一遍，界面不能一声不响。
    if let (Some(ui), Some(degradation)) = (ui, degradation) {
        report_notice(ui, &degradation.notice_text(), true);
    }
    Ok((gate, record_start_tick))
}

/// 起录闸门的**降级**：本遍只会录一遍的原因（界面必须说出来，不能只写 stderr）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecordGateDegradation {
    /// 捕获起点已在循环尾之后 ⇒ 多遍 take 的打点落不进循环。
    CaptureAfterLoopEnd {
        capture_start_tick: u64,
        loop_end_tick: u64,
    },
    /// 循环区间换算无解或零长 ⇒ 跨不出一个 take。
    LoopSpanUnresolved { start_tick: u64, end_tick: u64 },
}

impl RecordGateDegradation {
    /// 用户可见文案（状态栏与浮动提示共用这一句）。
    pub(super) fn notice_text(self) -> String {
        match self {
            Self::CaptureAfterLoopEnd {
                capture_start_tick,
                loop_end_tick,
            } => format!(
                "捕获起点（tick {capture_start_tick}）已在循环尾（tick {loop_end_tick}）之后 ⇒ 本遍单遍录制（多遍 take 需要打点落在循环内）"
            ),
            Self::LoopSpanUnresolved {
                start_tick,
                end_tick,
            } => format!("循环区间换算无解／零长（{start_tick} - {end_tick}）⇒ 本遍单遍录制"),
        }
    }
}

/// ⭐ **T-FIX-2005294：`resolve_record_gate` 的纯算一半**（见其文档）。
///
/// 第三个返回值是**降级原因**（`None` = 按循环多遍录，一切正常）：调用侧必须把它
/// 变成用户可见提示，stderr 只作诊断。
pub(super) fn compute_record_gate(
    project: &YebanProjectV1,
    ui: Option<&MainWindow>,
    start_tick: u64,
    sample_rate: u32,
) -> Result<
    (
        crate::record_wav::RecordGate,
        u64,
        Option<RecordGateDegradation>,
    ),
    String,
> {
    use yeban_model::PPQ;
    let mut gate = crate::record_wav::RecordGate::default();
    let mut degradation = None;
    let tempo = project.tempo();
    if let (Some(in_tick), Some(out_tick)) = (
        project.transport.punch_in_tick,
        project.transport.punch_out_tick,
    ) && out_tick <= in_tick
    {
        return Err(crate::trf!(
            "Punch 区间无效（IN tick {} 不早于 OUT tick {}）⇒ 拒绝起录；请先重设或清除 Punch 打点",
            in_tick,
            out_tick
        ));
    }
    let capture_start_tick = project
        .transport
        .punch_in_tick
        .map_or(start_tick, |in_tick| start_tick.max(in_tick));
    if let Some(in_tick) = project.transport.punch_in_tick {
        if in_tick <= start_tick {
            gate.punch_in_frames = Some(0);
        } else if let Some(frames) =
            tempo.frames_between_ticks(start_tick, in_tick, PPQ, sample_rate)
        {
            gate.punch_in_frames = Some(frames);
        } else {
            eprintln!(
                "[yeban-app] punch-in 打点换算无解（{start_tick} → {in_tick}）⇒ 本遍不设 punch 门控，落点仍按 punch 区间裁剪"
            );
        }
    }
    if let Some(out_tick) = project.transport.punch_out_tick {
        if out_tick <= start_tick {
            return Err(crate::trf!(
                "Punch-out（tick {}）已在起录点（tick {}）之前 ⇒ 一帧都录不到，拒绝起录；请先清除或重设 Punch 打点",
                out_tick,
                start_tick
            ));
        }
        match tempo.frames_between_ticks(start_tick, out_tick, PPQ, sample_rate) {
            Some(frames) => gate.punch_out_frames = Some(frames),
            None => eprintln!(
                "[yeban-app] punch-out 打点换算无解（{start_tick} → {out_tick}）⇒ 本遍不自动收尾，落点仍按 punch 区间裁剪"
            ),
        }
    }
    if let Some(ui) = ui {
        let plan = current_loop_plan(ui);
        if plan.enabled && loop_range_is_valid(plan.start_tick, plan.end_tick) {
            match tempo.frames_between_ticks(plan.start_tick, plan.end_tick, PPQ, sample_rate) {
                Some(span_frames) if span_frames > 0 => {
                    if capture_start_tick >= plan.end_tick {
                        degradation = Some(RecordGateDegradation::CaptureAfterLoopEnd {
                            capture_start_tick,
                            loop_end_tick: plan.end_tick,
                        });
                        eprintln!(
                            "[yeban-app] 捕获起点（tick {capture_start_tick}）已在循环尾（tick {}）之后 ⇒ 本遍单遍录制（多遍 take 需要打点落在循环内）",
                            plan.end_tick
                        );
                    } else {
                        gate.take_span_frames = Some(span_frames);
                        gate.loop_start_tick = Some(plan.start_tick);
                        gate.first_take_span_frames = Some(
                            tempo
                                .frames_between_ticks(
                                    capture_start_tick,
                                    plan.end_tick,
                                    PPQ,
                                    sample_rate,
                                )
                                .unwrap_or(span_frames),
                        );
                    }
                }
                _ => {
                    degradation = Some(RecordGateDegradation::LoopSpanUnresolved {
                        start_tick: plan.start_tick,
                        end_tick: plan.end_tick,
                    });
                    eprintln!(
                        "[yeban-app] 循环区间换算无解／零长（{} - {}）⇒ 本遍单遍录制",
                        plan.start_tick, plan.end_tick
                    );
                }
            }
        }
    }
    Ok((gate, capture_start_tick, degradation))
}

thread_local! {
    pub(super) static RECORDER_FOR_SWITCH: RefCell<Option<Rc<RefCell<crate::record_wav::Recorder>>>> =
        const { RefCell::new(None) };
    pub(super) static TRANSPORT_RECORD_CONTROL: RefCell<Option<Rc<RecordControl>>> =
        const { RefCell::new(None) };
}

/// ⭐ T-FIX-519：走带停止 / 空格在点击那一刻结束**当前**录音 take。
pub(super) fn stop_transport_recording() -> bool {
    TRANSPORT_RECORD_CONTROL
        .with(|slot| slot.borrow().clone())
        .is_some_and(|control| control.stop_if_recording())
}

/// ⭐ 当前是否真的在录音（读录音器本身，⛔ 不读界面属性）。
pub fn recording_in_progress() -> bool {
    RECORDER_FOR_SWITCH.with(|slot| {
        let recorder = slot.borrow();
        let recorder = some_or_return!(recorder.as_ref(), false);
        match recorder.try_borrow() {
            Ok(recorder) => recorder.is_recording(),
            Err(_) => true,
        }
    })
}

/// ⭐ T-FIX-408：**退出前的录音收尾**——菜单退出 / 窗口关闭共用这一条。
#[must_use]
pub fn finish_recording_before_exit(ui: &MainWindow) -> bool {
    let outcome = RECORDER_FOR_SWITCH.with(|slot| {
        let recorder = slot.borrow();
        let recorder = some_or_return!(recorder.as_ref(), Ok(None));
        let mut recorder = match recorder.try_borrow_mut() {
            Ok(recorder) => recorder,
            Err(_) => {
                return Err(crate::tr!("录音器正忙（停录/落地尚未结束）"));
            }
        };
        if !recorder.is_recording() {
            return Ok(None);
        }
        recorder.stop().map(Some).map_err(|error| error.to_string())
    });
    match outcome {
        Ok(Some(report)) => {
            eprintln!(
                "[yeban-app] 退出前录音已落盘：{}（{} 帧，{} 字节）",
                report.path.display(),
                report.frames,
                report.bytes
            );
            ui.set_is_recording(false);
            crate::toast::notify(
                ui,
                crate::trf!(
                    "[退出] 录音已保存：{}（{} 帧）",
                    report.path.display(),
                    report.frames
                ),
                false,
            );
            true
        }
        Ok(None) => true,
        Err(error) => {
            eprintln!("[yeban-app] 退出前录音未能落盘：{error} ⇒ 已取消退出");
            ui.set_is_recording(false);
            crate::toast::notify(
                ui,
                crate::trf!("[退出] 录音未能落盘：{} · 已取消退出", error),
                false,
            );
            false
        }
    }
}
/// ⭐⭐ **录音键的接线**（任务单 `#88`）：把"按下去"这件事接到**可注入的源工厂**上。
pub fn wire_record(
    ui: &MainWindow,
    project: Option<SharedProject>,
    undo: Option<Rc<UndoPort>>,
    plan: crate::record_wav::RecordPlan,
    factory: Rc<dyn crate::record_device::InputSourceFactory>,
    outcome: Rc<dyn RecordOutcomePort>,
) -> Rc<RefCell<crate::record_wav::Recorder>> {
    wire_record_at(ui, project, undo, plan, factory, outcome, Rc::new(|| 0))
}

/// [`wire_record`] 的**播放头形态**（任务单 `#134`；T-FIX-239 改了起点的语义）。
pub fn wire_record_at(
    ui: &MainWindow,
    project: Option<SharedProject>,
    undo: Option<Rc<UndoPort>>,
    plan: crate::record_wav::RecordPlan,
    factory: Rc<dyn crate::record_device::InputSourceFactory>,
    outcome: Rc<dyn RecordOutcomePort>,
    playhead_tick: Rc<dyn Fn() -> u64>,
) -> Rc<RefCell<crate::record_wav::Recorder>> {
    let (recorder, _control) = install_record_control(
        ui,
        project,
        undo,
        RecordWiring {
            plan,
            factory,
            outcome,
            playhead_tick,
            count_in_engine: None,
        },
        None,
    );
    recorder
}

/// ⭐ T-FIX-748：**预备拍发声的引擎端口**（`RecordControl` 与 `EngineHost` 之间的缝）。
pub trait CountInEnginePort {
    /// 预备拍开始：按需启动走带（此前停住才启动）＋ 按需强制节拍器计划
    fn begin_count_in(
        &self,
        plan: MetronomePlan,
        metronome_already_on: bool,
    ) -> Result<CountInPrior, String>;
    /// 预备拍结束：恢复起录前状态（只恢复 `begin` 动过的那两项；幂等）。
    fn end_count_in(&self, prior: CountInPrior);

    /// ⭐ T-ISS-MX6IZQJT：**零预备拍**起录时确保走带在跑（此前停住才启动，⛔ 不碰节拍器）。
    fn begin_record_transport(&self) -> Result<bool, String>;

    /// ⭐ T-ISS-MX6IZQJT：只停掉 [`Self::begin_record_transport`] 启动过的走带
    fn end_record_transport(&self);

    /// ⭐ T-ISS-MX6IZQJT：当前走带读数（`None` ⇒ 引擎被同线程占用，读不到）。
    fn transport_reading(&self) -> Option<TransportReading>;
}

/// ⭐ T-FIX-748：`begin_count_in` 读到的**起录前状态**（`end_count_in` 的恢复依据）。
pub struct CountInPrior {
    /// 起录前走带是否已在播放（是 ⇒ 结束时不碰走带）。
    pub(super) was_playing: bool,
    /// 起录前文档节拍器是否已开（是 ⇒ `begin` 没发强制计划，结束时不恢复）。
    pub(super) metronome_was_on: bool,
}

/// ⭐ T-FIX-748：生产用的 `CountInEnginePort`（`EngineHost` 上的两步操作）。
pub struct EngineCountInPort {
    pub(super) engine: Rc<RefCell<EngineHost>>,
}

impl EngineCountInPort {
    /// 造一个生产用的预备拍引擎端口（与调用方共享同一份 `EngineHost`）。
    pub fn new(engine: Rc<RefCell<EngineHost>>) -> Self {
        Self { engine }
    }
}

impl CountInEnginePort for EngineCountInPort {
    fn begin_count_in(
        &self,
        plan: MetronomePlan,
        metronome_already_on: bool,
    ) -> Result<CountInPrior, String> {
        let mut engine = self
            .engine
            .try_borrow_mut()
            .map_err(|_| crate::tr!("引擎正被同一线程借用，起录读不到走带状态"))?;
        let was_playing = engine.transport().state.is_running();
        if !metronome_already_on && let Err(err) = engine.publish_metronome_override(Some(plan)) {
            return Err(crate::trf!("预备拍强制节拍器计划失败：{}", err));
        }
        if !was_playing {
            let _ = engine.play_nonblocking();
            let dispatch = engine.last_transport_dispatch();
            if !dispatch.is_accepted() {
                if !metronome_already_on {
                    let _ = engine.publish_metronome_override(None);
                }
                return Err(format!(
                    "预备拍启动走带失败（channel:{} written:{}/{} confirmed:{}）",
                    dispatch.channel, dispatch.written, dispatch.requested, dispatch.confirmed
                ));
            }
        }
        Ok(CountInPrior {
            was_playing,
            metronome_was_on: metronome_already_on,
        })
    }

    fn end_count_in(&self, prior: CountInPrior) {
        let Ok(mut engine) = self.engine.try_borrow_mut() else {
            eprintln!(
                "[yeban-app] 预备拍结束恢复失败：引擎正被同一线程借用（走带/节拍器可能留在预备拍状态）"
            );
            return;
        };
        if !prior.metronome_was_on
            && let Err(err) = engine.publish_metronome_override(None)
        {
            eprintln!(
                "[yeban-app] 预备拍结束恢复节拍器失败：{err}（强制计划可能留在快照里，下一次 reload 会重建）"
            );
        }
        if !prior.was_playing {
            let _ = engine.stop_nonblocking();
            let dispatch = engine.last_transport_dispatch();
            if !dispatch.is_accepted() {
                eprintln!(
                    "[yeban-app] 预备拍结束停住走带失败（channel:{} written:{}/{} confirmed:{}）",
                    dispatch.channel, dispatch.written, dispatch.requested, dispatch.confirmed
                );
            }
        }
    }

    /// ⭐ T-ISS-MX6IZQJT：零预备拍起录时启动走带（先看现状，停住才启动）。
    fn begin_record_transport(&self) -> Result<bool, String> {
        let mut engine = self
            .engine
            .try_borrow_mut()
            .map_err(|_| crate::tr!("引擎正被同一线程借用，起录读不到走带状态"))?;
        if engine.transport().state.is_running() {
            return Ok(false);
        }
        let _ = engine.play_nonblocking();
        let dispatch = engine.last_transport_dispatch();
        if !dispatch.is_accepted() {
            return Err(format!(
                "起录启动走带失败（channel:{} written:{}/{} confirmed:{}）",
                dispatch.channel, dispatch.written, dispatch.requested, dispatch.confirmed
            ));
        }
        Ok(true)
    }

    /// ⭐ T-ISS-MX6IZQJT：停录还原——只停「本次起录启动的」走带（幂等）。
    fn end_record_transport(&self) {
        let Ok(mut engine) = self.engine.try_borrow_mut() else {
            eprintln!("[yeban-app] 停录还原走带失败：引擎正被同一线程借用（走带可能仍在跑）");
            return;
        };
        let _ = engine.stop_nonblocking();
        let dispatch = engine.last_transport_dispatch();
        if !dispatch.is_accepted() {
            eprintln!(
                "[yeban-app] 停录还原走带失败（channel:{} written:{}/{} confirmed:{}）",
                dispatch.channel, dispatch.written, dispatch.requested, dispatch.confirmed
            );
        }
    }

    /// ⭐ T-ISS-MX6IZQJT：当前走带读数（引擎被同线程占用 ⇒ `None`，⛔ 不编一份假的）。
    fn transport_reading(&self) -> Option<TransportReading> {
        let engine = self.engine.try_borrow().ok()?;
        Some(engine.transport())
    }
}

/// ⭐ T-FIX-748：进行中的预备拍会话（`RecordControl` 的私有记账；引擎端口只负责
pub(super) struct CountInSession {
    pub(super) prior: CountInPrior,
    /// 预备拍结束的 tick（起录播放头 + 预备拍 tick；与 `RecordReport::start_tick` 同值）。
    pub(super) end_tick: u64,
    /// 兜底期限（墙钟）：播放头读数停滞时也必须恢复，⛔ 不许把走带/节拍器留在强制态。
    pub(super) deadline: std::time::Instant,
}

thread_local! {
    /// T-FIX-331：承载当前录音控制的线程本地槽 —— Arm 切换先由此读宿主状态；
    pub(super) static RECORD_CONTROL_FOR_ARM: RefCell<Option<Rc<RecordControl>>> =
        const { RefCell::new(None) };
}

/// ⭐ T-FIX-2005295：一条 take 的输入延迟补偿读数（随落盘任务排队，⛔ 不读全局）。
#[derive(Clone, Copy, Debug)]
pub(super) struct TakeCompensation {
    /// 起录时读到的校准值（`None` = 未测量 ⇒ 未补偿）。
    pub(super) latency_samples: Option<u32>,
    /// 补偿前的起录 tick（播放头 + 预备拍）。
    pub(super) raw_start_tick: u64,
    /// 实际向前移动的 tick（工程开头会被饱和，如实只记真正应用的量）。
    pub(super) applied_ticks: u64,
}

/// 一条待落盘的停录任务：句柄 + 停录瞬间的目标轨 + 该 take 的延迟补偿读数。
pub(super) type PendingLanding = (
    crate::record_wav::RecordLanding,
    Option<crate::record_landing::RecordTarget>,
    Option<TakeCompensation>,
);

/// ⚠ T-FIX-2019796：**四态备用文案 —— 生产 GUI 不走这里**。
///
/// 常驻监听条有两套状态文案，用户看到的是六态那套：
/// - 六态（生产）：`tracks_mixer::input_monitor_view_text_in`，由
///   `refresh_input_monitor_view` 每拍驱动。六种读数 = 「监听关」/「输入设备不可用 · 原因」/
///   「输入设备丢失」/「监听开 · 引擎总线未接」/「监听开 · 等待音频轨 Arm」/
///   「监听开 · 引擎总线已接」，另带原因行、重试入口与总线徽标。
/// - 四态（本函数）：只把引擎的 `InputMonitorStatus`（Disabled/Idle/Active/DeviceLost）
///   直译成一句话，没有「设备不可用 · 原因」这类带原因的读数，也没有原因行与徽标。
///
/// 本函数**只在 `input_monitor_runtime_wired()` 为假**（常驻条运行态未接线）时被
/// `sync_input_monitor_view` 用到；生产 GUI 由 `wire_input_monitor` 接线，因此这条退化路径
/// 不产生用户可见文案。改用户可见措辞一律以六态那套为准，本函数跟着对齐即可，⛔ 不要反过来。
pub fn input_monitor_status_text(
    status: yeban_engine::input_monitor::InputMonitorStatus,
) -> String {
    use yeban_engine::input_monitor::InputMonitorStatus;
    match status {
        InputMonitorStatus::Disabled => crate::tr!("监听关"),
        InputMonitorStatus::Idle => crate::tr!("监听开 · 等待音频轨 Arm"),
        InputMonitorStatus::Active => crate::tr!("监听开 · 引擎总线已接"),
        InputMonitorStatus::DeviceLost => crate::tr!("输入设备丢失"),
    }
}

/// ⭐ T-FIX-2006051：输入监听开关＋状态文本的**唯一镜面写者**。
pub(super) fn sync_input_monitor_view(ui: &MainWindow, engine: &Rc<RefCell<EngineHost>>) {
    if input_monitor_runtime_wired() {
        refresh_input_monitor_view(ui, Some(engine));
        return;
    }
    // T-FIX-2019796：未接线的退化路径，只写四态文案（`input_monitor_status_text`）。
    // 生产 GUI 走上面 `refresh_input_monitor_view` 的六态文案；两套的关系与取舍见
    // `input_monitor_status_text` 的文档注释。
    let host = engine.borrow();
    let enabled = host.input_monitor_controls().enabled();
    let status = input_monitor_status_text(host.input_monitor_status());
    if ui.get_input_monitor_enabled() != enabled {
        ui.set_input_monitor_enabled(enabled);
    }
    if ui.get_input_monitor_status().as_str() != status {
        ui.set_input_monitor_status(status.into());
    }
}

pub(super) struct RecordControl {
    pub(super) recorder: Rc<RefCell<crate::record_wav::Recorder>>,
    pub(super) ui: slint::Weak<MainWindow>,
    pub(super) project: Option<SharedProject>,
    pub(super) undo: Option<Rc<UndoPort>>,
    pub(super) plan: crate::record_wav::RecordPlan,
    /// When true (interactive production DAW with no `YEBAN_UI_RECORD_WAV_PATH` override),
    /// each new take picks a unique path under `yeban_documents_dir()`.
    pub(super) unique_per_take: std::cell::Cell<bool>,
    /// Resolved output path of the most recently started take (for logging).
    pub(super) last_take_path: RefCell<std::path::PathBuf>,
    /// ⭐ T-FIX-2003599：**本次 take 的采样率**（起录时从当前工程现读）。
    pub(super) sample_rate: std::cell::Cell<u32>,
    pub(super) factory: Rc<dyn crate::record_device::InputSourceFactory>,
    pub(super) outcome: Rc<dyn RecordOutcomePort>,
    pub(super) playhead_tick: Rc<dyn Fn() -> u64>,
    /// ⭐ T-FIX-748：预备拍发声的引擎端口（`None` ⇒ 无声预备拍，见 `CountInEnginePort`）。
    pub(super) count_in_engine: Option<Rc<dyn CountInEnginePort>>,
    /// ⭐ T-FIX-2006051：输入监听的引擎端口（`None` ⇒ 直连接线没有引擎，
    pub(super) engine: Option<Rc<RefCell<EngineHost>>>,
    /// ⭐ T-FIX-748：进行中的预备拍会话（`None` ⇒ 不在预备拍里）。
    pub(super) count_in_session: RefCell<Option<CountInSession>>,
    /// ⭐ T-FIX-748：预备拍边界轮询（25 ms；只在会话进行中启动）。
    pub(super) count_in_watch: crate::ui_scheduler::UiTimer,
    /// ⭐ T-ISS-MX6IZQJT：**零预备拍**起录时由本组件启动的走带（`true` ⇒ 停录要还原）。
    pub(super) record_transport: std::cell::Cell<bool>,
    /// ⭐ 起录时解析的目标轨（T-FIX-239）：`apply_started` 在起录成功时从 UI
    pub(super) target_track: std::cell::Cell<Option<crate::record_landing::RecordTarget>>,
    /// ⭐ T-FIX-2005295：本次 take 的输入延迟补偿读数（停录时随任务取走）。
    pub(super) take_compensation: std::cell::Cell<Option<TakeCompensation>>,
    /// ⭐ T-FIX-331：当前待录的轨道（宿主状态，Arm 切换时写，落点解析时读）。
    pub(super) track_arms: std::cell::RefCell<Vec<yeban_model::EntityId>>,
    /// ⭐ T-FIX-430：**待落盘的后台任务队列**。停录那一刻 `Recorder::stop_async` 立即返回
    pub(super) pending_landing: std::cell::RefCell<std::collections::VecDeque<PendingLanding>>,
    /// ⭐ T-FIX-430：轮询 `pending_landing` 的 50 ms 定时器（只在有待落盘任务时启动）。
    pub(super) poll_timer: crate::ui_scheduler::UiTimer,
    /// ⭐ T-FIX-430：自身弱引用 —— 定时器回调需要在 `&self` 之外拿到 `Rc<RecordControl>`
    pub(super) self_weak: std::cell::RefCell<std::rc::Weak<RecordControl>>,
    /// ⭐ **T-FIX-508**：500 ms 输入看门狗。录音中轮询
    pub(super) input_watchdog: std::cell::RefCell<Option<crate::ui_scheduler::UiTimer>>,
    /// ⭐ **T-FIX-1909**：100 ms live 状态轮询。录音中读
    pub(super) live_timer: crate::ui_scheduler::UiTimer,
    /// live 状态当前是否已经写进界面（空闲时不重复刷 7 个属性）。
    pub(super) live_ui_active: std::cell::Cell<bool>,
    /// ⭐ T-FIX-2016001：起录已受理、设备尚未打开的中间态（防重复点击）。
    pub(super) record_starting: std::cell::Cell<bool>,
    /// ⭐ T-FIX-2016001：延一帧真正起录，让“正在启动录音…”先画出来。
    pub(super) record_start_timer: crate::ui_scheduler::UiTimer,
    /// ⭐ T-FIX-2019611：最近一次空闲 tick 读到的累计 xrun（点「忽略」时作静音锚点）。
    pub(super) record_risk_last_xrun: std::cell::Cell<u64>,
    /// ⭐ T-FIX-2019611：xrun 横幅本会话静音锚点（忽略时的累计读数；`None` 未忽略）。
    pub(super) record_risk_xrun_muted_at: std::cell::Cell<Option<u64>>,
    /// 最近一次已发布到界面的录音风险签名（风险状态 + 语言），未变时跳过格式化与属性读取。
    pub(super) record_risk_last_published: std::cell::Cell<
        Option<(
            Option<crate::record_quality::RecordRisk>,
            crate::cli::Language,
        )>,
    >,
}

/// 录音风险提示**只在内容真的变了**才写两个 Slint 属性。
/// 100 ms 的 `live_timer` 空闲时每拍都会重估风险，原来无条件写（`visible=false` + 空文本）
/// 会白白让整窗失效一次 ⇒ 约 10 Hz 的空闲自主重绘（`ISS-MXG2BLUQ-41D9CB`）。
pub(super) fn publish_record_risk_warning(
    ui: &MainWindow,
    warning: Option<slint::SharedString>,
    dismissible: bool,
) {
    let visible = warning.is_some();
    if ui.get_record_risk_warning_visible() != visible {
        ui.set_record_risk_warning_visible(visible);
    }
    let text = warning.unwrap_or_default();
    if ui.get_record_risk_warning_text() != text {
        ui.set_record_risk_warning_text(text);
    }
    // ⭐ T-FIX-2019611：「忽略」出口只挂 xrun 横幅（其余风险无静音语义）。
    let dismissible = visible && dismissible;
    if ui.get_record_risk_warning_dismissible() != dismissible {
        ui.set_record_risk_warning_dismissible(dismissible);
    }
}

type ExtraTrackPlans = std::collections::BTreeMap<
    yeban_model::EntityId,
    Vec<(
        std::path::PathBuf,
        Result<crate::record_landing::RecordingPlan, crate::record_landing::RecordLandingError>,
    )>,
>;

impl RecordControl {
    /// ⭐ T-FIX-2003599：**起录这一刻**读当前工程的采样率。
    pub(super) fn current_project_sample_rate(
        &self,
        frozen: Option<&YebanProjectV1>,
    ) -> Result<u32, String> {
        if let Some(rate) = self
            .undo
            .as_deref()
            .and_then(|undo| undo.with_project(|project| project.audio_config.sample_rate.hz()))
        {
            return Ok(rate);
        }
        if let Some(project) = frozen {
            return Ok(project.audio_config.sample_rate.hz());
        }
        Err(crate::tr!("读不到当前工程的采样率（当前没有打开的工程）"))
    }

    /// ⭐ **T-FIX-508**：500 ms 看门狗。只在输入源已报 `InputLost` 时动作；
    pub(super) fn stop_on_input_loss(&self) -> bool {
        let (failed, take_ended) = match self.recorder.try_borrow() {
            Ok(recorder) => (recorder.input_failure().is_some(), recorder.take_ended()),
            Err(_) => (false, false),
        };
        if failed || take_ended {
            self.stop_if_recording()
        } else {
            false
        }
    }

    /// ⭐ **T-FIX-1909**：读一次 live 快照并写进界面。⛔ 只读，绝不在这里停录。
    pub(super) fn refresh_record_live_status(&self) {
        let ui = try_upgrade_ui!(self.ui);
        if let Some(engine) = &self.engine {
            sync_input_monitor_view(&ui, engine);
        }
        let live = match self.recorder.try_borrow() {
            Ok(recorder) => recorder.live_status(),
            Err(_) => return,
        };
        let Some(live) = live else {
            if self.live_ui_active.replace(false) {
                self.clear_record_live_status(&ui);
            }
            // ⭐ T-FIX-2015994：空闲时每 tick 重估录音前风险（xrun 随时可能出现）。
            self.refresh_record_risk_warning(&ui);
            return;
        };
        self.live_ui_active.set(true);
        self.record_risk_last_published.set(None);
        // ⭐ T-FIX-2015994：录音中不显示录音前风险提示（起录即视为已接受当前风险）。
        set_val_if_changed(ui.get_record_risk_warning_visible(), false, |v| {
            ui.set_record_risk_warning_visible(v);
        });
        set_str_if_changed(ui.get_record_risk_warning_text(), "", |v| {
            ui.set_record_risk_warning_text(v);
        });
        set_val_if_changed(ui.get_record_risk_warning_dismissible(), false, |v| {
            ui.set_record_risk_warning_dismissible(v);
        });
        let count_in_visible = live.count_in_visible();
        set_val_if_changed(ui.get_record_count_in_visible(), count_in_visible, |v| {
            ui.set_record_count_in_visible(v);
        });
        let recording_visible = !count_in_visible && live.capture_open;
        set_val_if_changed(ui.get_recording(), recording_visible, |v| {
            ui.set_recording(v);
        });
        set_val_if_changed(ui.get_is_recording(), recording_visible, |v| {
            ui.set_is_recording(v);
        });
        if count_in_visible {
            let seconds = live.count_in_remaining_seconds(self.sample_rate.get());
            let formatted = format!("{seconds:.1}");
            set_str_if_changed(ui.get_record_count_in_seconds(), &formatted, |v| {
                ui.set_record_count_in_seconds(v);
            });
        } else {
            set_str_if_changed(ui.get_record_count_in_seconds(), "", |v| {
                ui.set_record_count_in_seconds(v);
            });
        }
        if let Some(gaps) = live.gap_warning() {
            let count = i32::try_from(gaps.count).unwrap_or(i32::MAX);
            let total_ms = i32::try_from(gaps.total_ms).unwrap_or(i32::MAX);
            let max_ms = i32::try_from(gaps.max_ms).unwrap_or(i32::MAX);
            let ratio = format!("{:.2}", gaps.ratio_percent());
            set_val_if_changed(ui.get_record_gap_warning_visible(), true, |v| {
                ui.set_record_gap_warning_visible(v);
            });
            set_val_if_changed(ui.get_record_gap_count(), count, |v| {
                ui.set_record_gap_count(v);
            });
            set_val_if_changed(ui.get_record_gap_total_ms(), total_ms, |v| {
                ui.set_record_gap_total_ms(v);
            });
            set_val_if_changed(ui.get_record_gap_max_ms(), max_ms, |v| {
                ui.set_record_gap_max_ms(v);
            });
            set_str_if_changed(ui.get_record_gap_ratio(), &ratio, |v| {
                ui.set_record_gap_ratio(v);
            });
        } else {
            set_val_if_changed(ui.get_record_gap_warning_visible(), false, |v| {
                ui.set_record_gap_warning_visible(v);
            });
            set_val_if_changed(ui.get_record_gap_count(), 0, |v| {
                ui.set_record_gap_count(v);
            });
            set_val_if_changed(ui.get_record_gap_total_ms(), 0, |v| {
                ui.set_record_gap_total_ms(v);
            });
            set_val_if_changed(ui.get_record_gap_max_ms(), 0, |v| {
                ui.set_record_gap_max_ms(v);
            });
            set_str_if_changed(ui.get_record_gap_ratio(), "", |v| {
                ui.set_record_gap_ratio(v);
            });
        }
    }

    /// ⭐ **T-FIX-2015994**：空闲时评估录音前风险并写进界面（100ms 定时器驱动）。
    /// 信号：引擎累计 xrun>0（本会话已欠载）/ cpal realtime 未开 / 实时探针失败。
    /// 引擎正忙时跳过本 tick（下 tick 再估），⛔ 不阻塞、不 panic。
    pub(super) fn refresh_record_risk_warning(&self, ui: &MainWindow) {
        let Some(engine) = &self.engine else {
            publish_record_risk_warning(ui, None, false);
            return;
        };
        let Ok(engine) = engine.try_borrow() else {
            return;
        };
        let cumulative_xrun = engine.engine_stats().map_or(0, |stats| stats.xrun_count);
        self.record_risk_last_xrun.set(cumulative_xrun);
        // 刚开机/刚切设备的空闲期里，输出流可能已经出现过无关录音的启动抖动；
        // 「录音前风险」只在本会话确实开始过播放或录音准备后才具参考意义，
        // 否则全新配置首屏就会挂着红色欠载横幅并随空闲计数上涨。
        let session_engaged = ui.get_is_playing() || ui.get_track_arms().iter().any(|armed| armed);
        let cumulative_xrun = if session_engaged { cumulative_xrun } else { 0 };
        let rt_probe_failed = matches!(
            engine.device_rt_priority().map(|report| report.outcome),
            Some(yeban_engine::rt_priority::RtPriorityOutcome::Failed)
        );
        // ⭐ T-FIX-2019611：xrun 横幅被本会话忽略且未显著增长时，只压这一条；
        // 计数照常累计、状态行照常可查，其余风险照常按优先级露出。
        let xrun_muted = crate::record_quality::xrun_banner_muted(
            self.record_risk_xrun_muted_at.get(),
            cumulative_xrun,
        );
        let risk = crate::record_quality::record_risk(crate::record_quality::RecordRiskSignals {
            cumulative_xrun: if xrun_muted { 0 } else { cumulative_xrun },
            cpal_realtime_enabled: yeban_engine::rt_priority::CPAL_REALTIME_ENABLED,
            rt_probe_failed,
        });
        let risk_key = (risk, current_language());
        if self.record_risk_last_published.get() == Some(risk_key) {
            return;
        }
        self.record_risk_last_published.set(Some(risk_key));
        match risk {
            Some(crate::record_quality::RecordRisk::PriorXrun { cumulative_xrun }) => {
                publish_record_risk_warning(
                    ui,
                    Some(
                        crate::trf!(
                            "录音风险：本会话已出现 {} 次回调欠载，录音可能出现缺口",
                            cumulative_xrun
                        )
                        .into(),
                    ),
                    true,
                );
            }
            Some(crate::record_quality::RecordRisk::RealtimeDisabled) => {
                publish_record_risk_warning(
                    ui,
                    Some(crate::tr!("录音风险：实时优先级未开启，录音可能出现缺口").into()),
                    false,
                );
            }
            Some(crate::record_quality::RecordRisk::RtProbeFailed) => {
                publish_record_risk_warning(
                    ui,
                    Some(crate::tr!("录音风险：实时优先级设置失败，录音可能出现缺口").into()),
                    false,
                );
            }
            None => publish_record_risk_warning(ui, None, false),
        }
    }

    /// ⭐ **T-FIX-2019611**：忽略 xrun 横幅（本会话静音）。锚点取最近一拍的
    /// 累计读数；显著增长后再提醒的口径见 `record_quality::xrun_banner_muted`。
    pub(super) fn dismiss_record_risk_warning(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        self.record_risk_xrun_muted_at
            .set(Some(self.record_risk_last_xrun.get()));
        self.refresh_record_risk_warning(&ui);
    }

    /// ⭐ **T-FIX-1909**：停录/起录失败时清掉 live 状态，⛔ 不让上一段的读数留在屏幕上。
    pub(super) fn clear_record_live_status(&self, ui: &MainWindow) {
        self.live_ui_active.set(false);
        self.record_risk_last_published.set(None);
        ui.set_record_count_in_visible(false);
        ui.set_record_count_in_seconds("".into());
        ui.set_record_gap_warning_visible(false);
        ui.set_record_gap_count(0);
        ui.set_record_gap_total_ms(0);
        ui.set_record_gap_max_ms(0);
        ui.set_record_gap_ratio("".into());
        // ⭐ T-FIX-2015994：风险提示也是 live 状态，随停录清掉（下一空闲 tick 重估）。
        ui.set_record_risk_warning_visible(false);
        ui.set_record_risk_warning_text("".into());
        ui.set_record_risk_warning_dismissible(false);
    }

    /// 录音中 ⇒ 停录并**启动后台落盘**；没在录 ⇒ 什么都不做。返回是否真的结束了一条 take。
    pub(super) fn stop_if_recording(&self) -> bool {
        if self.record_starting.get() {
            self.record_start_timer.stop();
            self.clear_record_starting();
            return true;
        }
        let landing = {
            let mut recorder = match self.recorder.try_borrow_mut() {
                Ok(recorder) => recorder,
                Err(_) => {
                    eprintln!("{RECORD_STOP_REENTRY_STDERR}");
                    return false;
                }
            };
            if !recorder.is_recording() {
                return false;
            }
            recorder.stop_async()
        };
        self.end_count_in_session();
        self.end_record_transport_for_take();
        self.begin_landing(landing);
        true
    }

    /// ⭐ T-FIX-430：把停录得到的后台落盘任务接上——成功则存槽 + 起轮询 + 显示
    pub(super) fn begin_landing(
        &self,
        landing: Result<crate::record_wav::RecordLanding, crate::record_wav::RecordError>,
    ) {
        match landing {
            Ok(landing) => {
                let target = self.target_track.take();
                let compensation = self.take_compensation.take();
                let (pending_count, first) = {
                    let mut queue = self.pending_landing.borrow_mut();
                    let first = queue.is_empty();
                    queue.push_back((landing, target, compensation));
                    (queue.len(), first)
                };
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_recording(false);
                    ui.set_is_recording(false);
                    self.clear_record_live_status(&ui);
                    if pending_count == 1 {
                        report_notice(&ui, &crate::tr!("正在保存录音…"), false);
                    } else {
                        report_notice(
                            &ui,
                            &crate::trf!(
                                "正在保存录音…（上一段仍在保存，共 {} 段待保存）",
                                pending_count
                            ),
                            false,
                        );
                    }
                }
                if first {
                    self.start_poll_timer();
                }
            }
            Err(error) => {
                self.apply_stopped(
                    Err(error),
                    self.target_track.take(),
                    self.take_compensation.take(),
                );
            }
        }
    }

    /// ⭐ T-FIX-430：启动 50 ms 轮询定时器（幂等：重复 start 会重置，但只在有待落盘时调）。
    pub(super) fn start_poll_timer(&self) {
        let weak = self.self_weak.borrow().clone();
        self.poll_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(50),
            move || {
                if let Some(control) = weak.upgrade() {
                    control.poll_landing();
                }
            },
        );
    }

    /// ⭐ T-FIX-430：轮询后台落盘是否完成；完成则落工程 + 刷界面 + 停定时器。
    pub(super) fn poll_landing(&self) {
        let taken = {
            let mut queue = self.pending_landing.borrow_mut();
            let Some((landing, _, _)) = queue.front_mut() else {
                return;
            };
            let done = some_or_return!(landing.try_take());
            let (_, target, compensation) = queue.pop_front().expect("刚读到的队首必然存在");
            Some((done, target, compensation, queue.is_empty()))
        };
        if let Some((done, target, compensation, drained)) = taken {
            if drained {
                self.poll_timer.stop();
            }
            self.apply_stopped(done, target, compensation);
        }
    }

    /// ⭐ T-FIX-2016001：清掉起录中间态（宿主标志 ＋ 界面属性同清）。
    pub(super) fn clear_record_starting(&self) {
        self.record_starting.set(false);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_record_starting(false);
        }
    }

    /// T-FIX-2019869：把「录音键被拦下」的理由同步到状态行与浮层提示（⛔ 不静默）。
    fn report_record_key_blocked(&self, still_starting: bool) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        crate::host::report_notice(&ui, &record_key_blocked_text(still_starting), true);
    }

    /// 录音键：在录 ⇒ 停录落地；没在录 ⇒ 先同步亮“正在启动录音…”并禁用
    /// 按钮，延一帧再真正起录（T-FIX-2016001：设备打开约 256 ms 阻塞
    /// UI 线程，若同帧起录，中间态根本画不出来）。
    pub(super) fn toggle(&self) {
        if self.record_starting.get() {
            self.report_record_key_blocked(true);
            return;
        }
        let recording = match self.recorder.try_borrow() {
            Ok(recorder) => recorder.is_recording(),
            Err(_) => {
                eprintln!("{RECORD_REENTRY_STDERR}");
                self.report_record_key_blocked(false);
                return;
            }
        };
        if recording {
            self.toggle_now();
            return;
        }
        self.record_starting.set(true);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_record_starting(true);
            ui.set_module_status("正在启动录音…".into());
            ui.set_module_status_text("正在启动录音…".into());
            ui.set_module_status_succeeded(false);
        }
        let weak = self.self_weak.borrow().clone();
        self.record_start_timer.start(
            slint::TimerMode::SingleShot,
            std::time::Duration::from_millis(16),
            move || {
                if let Some(control) = weak.upgrade() {
                    control.toggle_now();
                }
            },
        );
    }

    pub(super) fn toggle_now(&self) {
        let input_latency_ms = crate::settings::load().input_latency_ms;
        let toggle = 'toggle: {
            let mut recorder = match self.recorder.try_borrow_mut() {
                Ok(recorder) => recorder,
                Err(_) => {
                    eprintln!("{RECORD_REENTRY_STDERR}");
                    self.clear_record_starting();
                    self.report_record_key_blocked(false);
                    return;
                }
            };
            if recorder.is_recording() {
                RecordToggle::Stopped(recorder.stop_async())
            } else {
                let target = match record_preflight_target(self.resolve_target()) {
                    Ok(target) => target,
                    Err(error) => break 'toggle RecordToggle::TargetError(error),
                };
                let project_guard = self.project.as_ref().map(|shared| shared.borrow());
                let sample_rate = match self.current_project_sample_rate(project_guard.as_deref()) {
                    Ok(rate) => rate,
                    Err(error) => break 'toggle RecordToggle::RateError(error),
                };
                self.sample_rate.set(sample_rate);
                let mut options = self.plan.options.clone();
                options.sample_rate = sample_rate;
                options.capacity_frames = options.drain_batch.saturating_mul(50).max(1);
                let count_in =
                    record_count_in(self.undo.as_deref(), project_guard.as_deref(), sample_rate);
                let count_in_ticks =
                    record_count_in_ticks(self.undo.as_deref(), project_guard.as_deref());
                let raw_start_tick = (self.playhead_tick)().saturating_add(count_in_ticks);
                let latency_samples = input_latency_ms.map(|ms| {
                    (f64::from(ms) / 1000.0 * f64::from(sample_rate))
                        .round()
                        .clamp(0.0, f64::from(u32::MAX)) as u32
                });
                let Some(project) = project_guard.as_deref() else {
                    break 'toggle RecordToggle::RateError(crate::tr!(
                        "读不到当前工程的采样率（当前没有打开的工程）"
                    ));
                };
                let Some((start_tick, applied_ticks)) =
                    crate::record_landing::compensated_start_tick(
                        project,
                        raw_start_tick,
                        latency_samples,
                    )
                else {
                    break 'toggle RecordToggle::LatencyError(crate::trf!(
                        "输入延迟 {} 采样无法换算成 tick（工程速度/采样率病态）；⛔ 本次不录，避免落点错位",
                        latency_samples.unwrap_or(0)
                    ));
                };
                self.take_compensation.set(Some(TakeCompensation {
                    latency_samples,
                    raw_start_tick,
                    applied_ticks,
                }));
                let ui = self.ui.upgrade();
                let (gate, record_start_tick) = match resolve_record_gate(
                    self.undo.as_deref(),
                    project_guard.as_deref(),
                    ui.as_ref(),
                    start_tick,
                    sample_rate,
                ) {
                    Ok(resolved) => resolved,
                    Err(error) => break 'toggle RecordToggle::GateError(error),
                };
                if count_in_ticks > 0 {
                    self.arm_count_in(
                        count_in,
                        count_in_ticks,
                        start_tick,
                        project_guard.as_deref(),
                        sample_rate,
                    );
                } else {
                    let started = self.begin_record_transport_for_take();
                    self.record_transport.set(started);
                }
                let take_path = self.take_path_for_new_take();
                *self.last_take_path.borrow_mut() = take_path.clone();
                match &target {
                    crate::record_landing::RecordTarget::Track(track_id) => {
                        let routing = project_guard
                            .as_deref()
                            .and_then(|p| p.tracks.get(track_id))
                            .and_then(|t| t.input_channels);
                        options.input_route = routing.map(|r| {
                            crate::record_wav::ChannelRoute::from_track_routing(*track_id, r)
                        });
                        options.track_routes.clear();
                        if let Some(r) = options.input_route {
                            let needed = r.start_ch.saturating_add(r.width).max(2);
                            options.channels = options.channels.max(needed);
                        }
                    }
                    crate::record_landing::RecordTarget::Tracks(ids) if ids.len() > 1 => {
                        options.input_route = None;
                        let mut routes = Vec::with_capacity(ids.len());
                        let mut max_end_ch = 2u16;
                        for track_id in ids {
                            let routing = project_guard
                                .as_deref()
                                .and_then(|p| p.tracks.get(track_id))
                                .and_then(|t| t.input_channels)
                                .unwrap_or(yeban_model::project::TrackInputRouting::StereoPair {
                                    start_channel: 0,
                                });
                            let route = crate::record_wav::ChannelRoute::from_track_routing(
                                *track_id, routing,
                            );
                            max_end_ch = max_end_ch.max(route.start_ch.saturating_add(route.width));
                            routes.push(route);
                        }
                        options.channels = options.channels.max(max_end_ch);
                        options.track_routes = routes;
                    }
                    _ => {
                        options.input_route = None;
                        options.track_routes.clear();
                    }
                }
                RecordToggle::Started(
                    recorder.start_gated_with_factory(
                        &take_path,
                        &options,
                        self.factory.as_ref(),
                        count_in,
                        Some(record_start_tick),
                        gate,
                    ),
                    target,
                )
            }
        };
        match toggle {
            RecordToggle::Stopped(landing) => {
                self.end_count_in_session();
                self.end_record_transport_for_take();
                self.begin_landing(landing);
            }
            RecordToggle::Started(started, target) => {
                if started.is_err() {
                    self.end_count_in_session();
                    self.end_record_transport_for_take();
                    self.take_compensation.set(None);
                } else {
                    self.announce_input_latency(input_latency_ms, self.take_compensation.get());
                }
                self.apply_started(started, target);
            }
            RecordToggle::TargetError(error) => {
                self.clear_record_starting();
                self.take_compensation.set(None);
                if let Some(ui) = self.ui.upgrade() {
                    self.outcome.report(&ui, Some(error));
                }
            }
            RecordToggle::RateError(error) => {
                self.clear_record_starting();
                if let Some(ui) = self.ui.upgrade() {
                    self.outcome.report(&ui, Some(error));
                }
            }
            RecordToggle::LatencyError(error) => {
                self.clear_record_starting();
                self.take_compensation.set(None);
                if let Some(ui) = self.ui.upgrade() {
                    self.outcome.report(&ui, Some(error));
                }
            }
            RecordToggle::GateError(error) => {
                self.clear_record_starting();
                self.take_compensation.set(None);
                if let Some(ui) = self.ui.upgrade() {
                    self.outcome.report(&ui, Some(error));
                }
            }
        }
    }

    /// ⭐ T-FIX-2005295：起录成功时把输入延迟补偿读数**响亮**写进界面。
    pub(super) fn announce_input_latency(
        &self,
        latency_ms: Option<f32>,
        compensation: Option<TakeCompensation>,
    ) {
        let ui = try_upgrade_ui!(self.ui);
        let comp = some_or_return!(compensation);
        // T-FIX-2016391: 三条提示原先都是裸中文 —— 录音落点是用户最需要读懂的一句话。
        match latency_ms {
            None => report_notice(
                &ui,
                &crate::tr!(
                    "输入延迟未测量：本次录音未做输入延迟补偿，录进来的起点可能比走带晚。可在「设置 → 音频」手填延迟（毫秒）后重录。"
                ),
                true,
            ),
            Some(ms) if comp.latency_samples == Some(0) => report_notice(
                &ui,
                &crate::trf!(
                    "输入延迟 {} ms（已校准为零）：本次落点不偏移。",
                    format!("{ms:.2}")
                ),
                false,
            ),
            Some(ms) => report_notice(
                &ui,
                &crate::trf!(
                    "输入延迟补偿 {} ms（{} 采样）：落点 {} → {} tick（提前 {} tick）。",
                    format!("{ms:.2}"),
                    comp.latency_samples.unwrap_or(0),
                    comp.raw_start_tick,
                    comp.raw_start_tick.saturating_sub(comp.applied_ticks),
                    comp.applied_ticks
                ),
                false,
            ),
        }
    }

    /// ⭐ T-FIX-748：起录时武装预备拍发声（启动走带＋强制节拍器计划＋启动边界轮询）。
    pub(super) fn begin_record_transport_for_take(&self) -> bool {
        let Some(port) = self.count_in_engine.as_ref() else {
            return false;
        };
        match port.begin_record_transport() {
            Ok(started) => {
                if started {
                    eprintln!(
                        "[yeban-app] 起录启动走带：停止状态下起录 ⇒ 走带开始前进（停录时停回原处）"
                    );
                    self.publish_record_transport(port.as_ref());
                }
                started
            }
            Err(reason) => {
                eprintln!("[yeban-app] 起录启动走带失败：{reason}（落点仍固定为当前播放头）");
                if let Some(ui) = self.ui.upgrade() {
                    report_notice(
                        &ui,
                        &crate::tr!(
                            "起录没能启动走带：本次 take 的落点固定在当前播放头（录音照常进行）"
                        ),
                        true,
                    );
                }
                false
            }
        }
    }

    /// ⭐ T-ISS-MX6IZQJT：停录还原「本次起录启动的走带」（没启动过 ⇒ 什么都不做）。
    pub(super) fn end_record_transport_for_take(&self) {
        if !self.record_transport.replace(false) {
            return;
        }
        if let Some(port) = self.count_in_engine.as_ref() {
            port.end_record_transport();
            self.publish_record_transport(port.as_ref());
        }
    }

    /// ⭐ T-ISS-MX6IZQJT：把引擎当前走带读数推给界面（读不到就跳过，⛔ 不编读数）。
    pub(super) fn publish_record_transport(&self, port: &dyn CountInEnginePort) {
        let ui = try_upgrade_ui!(self.ui);
        if let Some(reading) = port.transport_reading() {
            apply_transport(&ui, reading);
        }
    }

    pub(super) fn arm_count_in(
        &self,
        count_in_frames: u64,
        count_in_ticks: u64,
        start_tick: u64,
        frozen: Option<&YebanProjectV1>,
        sample_rate: u32,
    ) {
        let Some(port) = self.count_in_engine.as_ref() else {
            eprintln!(
                "[yeban-app] 预备拍 {count_in_ticks} tick 没有发声：本次装配没有接引擎（无声预备拍；录音照常开始）"
            );
            return;
        };
        let Some((plan, metronome_on)) = count_in_facts(self.undo.as_deref(), frozen, sample_rate)
        else {
            eprintln!(
                "[yeban-app] 预备拍 {count_in_ticks} tick 没有发声：缺少工程拍号或拍号图无效（无声预备拍；录音照常开始）"
            );
            return;
        };
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_secs_f64(
                count_in_frames as f64 / sample_rate.max(1) as f64,
            )
            + std::time::Duration::from_secs(2);
        match port.begin_count_in(plan, metronome_on) {
            Ok(prior) => {
                self.end_count_in_session();
                *self.count_in_session.borrow_mut() = Some(CountInSession {
                    prior,
                    end_tick: start_tick,
                    deadline,
                });
                self.start_count_in_watch();
                self.publish_record_transport(port.as_ref());
            }
            Err(reason) => {
                eprintln!(
                    "[yeban-app] 预备拍 {count_in_ticks} tick 没有发声：{reason}（无声预备拍；录音照常开始）"
                );
                if let Some(ui) = self.ui.upgrade() {
                    report_notice(
                        &ui,
                        &crate::tr!(
                            "预备拍没有声音：引擎发声通路不可用，录音照常开始（这段预备拍是静音的）"
                        ),
                        true,
                    );
                }
            }
        }
    }

    /// ⭐ T-FIX-748：启动 25 ms 边界轮询（只在会话进行中跑；会话结束即停）。
    pub(super) fn start_count_in_watch(&self) {
        let weak = self.self_weak.borrow().clone();
        self.count_in_watch.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(25),
            move || {
                if let Some(control) = weak.upgrade() {
                    control.poll_count_in();
                }
            },
        );
    }

    /// ⭐ T-FIX-748：25 ms 边界轮询 —— 播放头到达预备拍终点（或兜底期限到）⇒ 结束会话。
    pub(super) fn poll_count_in(&self) {
        let (end_tick, deadline) = match self.count_in_session.borrow().as_ref() {
            Some(session) => (session.end_tick, session.deadline),
            None => {
                self.count_in_watch.stop();
                return;
            }
        };
        if (self.playhead_tick)() >= end_tick || std::time::Instant::now() >= deadline {
            self.finish_count_in_into_recording();
        }
    }

    /// ISS-MY4ZDP0X-71EBAE: When count-in ends while recording is still active,
    /// restore the temporary metronome override but keep transport rolling for
    /// the active recording take, transferring transport-stop ownership to
    /// `self.record_transport` so stop-recording stops it cleanly.
    pub(super) fn finish_count_in_into_recording(&self) {
        self.count_in_watch.stop();
        let session = some_or_return!(self.count_in_session.borrow_mut().take());
        if !session.prior.was_playing {
            self.record_transport.set(true);
        }
        let port = some_or_return!(self.count_in_engine.as_ref());
        port.end_count_in(CountInPrior {
            was_playing: true,
            metronome_was_on: session.prior.metronome_was_on,
        });
    }

    /// ⭐ T-FIX-748：结束进行中的预备拍会话（停轮询＋恢复起录前走带/节拍器）。幂等：
    pub(super) fn end_count_in_session(&self) {
        self.count_in_watch.stop();
        let session = some_or_return!(self.count_in_session.borrow_mut().take());
        let port = some_or_return!(self.count_in_engine.as_ref());
        port.end_count_in(session.prior);
    }

    /// 停录结果的产品落点：报告、0 帧响亮、`frames > 0` 才进工程、最后才碰界面。
    pub(super) fn apply_stopped(
        &self,
        stopped: Result<crate::record_wav::RecordReport, crate::record_wav::RecordError>,
        target: Option<crate::record_landing::RecordTarget>,
        compensation: Option<TakeCompensation>,
    ) {
        let empty_report = match &stopped {
            Ok(report) if report.frames == 0 => Some(crate::trf!(
                "录音写入 0 帧（pushed={} dropped={} source={}；墙钟 {} ms 里连续零帧 {} ms，输入流重建 {} 次、失败 {} 次{}）⇒ 输入设备没有送来任何帧；{} 是一条**空** WAV",
                report.pushed,
                report.dropped,
                report.source,
                report.capture.wall_ms,
                report.capture.stalled_ms,
                report.capture.rebuilds,
                report.capture.rebuild_failures,
                report.capture.last_rebuild_error.as_deref().map_or_else(
                    String::new,
                    |error| crate::trf!("（最后一次重建失败：{}）", error)
                ),
                report.path.display()
            )),
            _ => None,
        };
        let gap_report = match &stopped {
            Ok(report) if report.frames > 0 && report.gaps.is_loud() => Some(crate::trf!(
                "录音完成但检测到输入时长缺口：{} 段，共 {} ms（最大 {} ms，占 {}%）。WAV 已保留：{}；本条 take 不作为无缺口成功。",
                report.gaps.count,
                report.gaps.total_ms,
                report.gaps.max_ms,
                format!("{:.2}", report.gaps.ratio_percent()),
                report.path.display()
            )),
            _ => None,
        };
        let clip_skip_report = match &stopped {
            Ok(report) if !report.audio_clips_skipped.is_empty() => Some(crate::trf!(
                "录音完成，但有 {} 条音频片段被跳过：{}",
                report.audio_clips_skipped.len(),
                report.audio_clips_skipped.join(&crate::tr!("；"))
            )),
            _ => None,
        };
        let backend_report = match &stopped {
            Ok(report) => report.backend.ui_warning(&report.path),
            Err(_) => None,
        };
        // 停录后立刻恢复 UI 录音态，把重负载的 WAV 读盘/解码/SHA-256 下沉到后台线程，
        // 避免长录音或循环多轨 take 在 UI 线程造成百毫秒～数秒卡死。
        if let Ok(report) = &stopped {
            eprintln!("[yeban-app] {}", report.summary());
            if report.frames > 0
                && let Some(port) = self.undo.as_ref()
                && let Some(project) = port.try_project()
            {
                let start_tick = report.start_tick.unwrap_or_else(|| {
                    eprintln!("[yeban-app] 录音报告没有起录 tick（旧路）⇒ 按停录播放头回落");
                    (self.playhead_tick)()
                });
                let resolved_target = target.unwrap_or_else(|| self.resolve_target());
                let main_path = report.path.clone();
                let extra_paths: Vec<std::path::PathBuf> = report
                    .additional_takes
                    .iter()
                    .map(|take| take.path.clone())
                    .collect();
                let per_track_paths = report.per_track_paths.clone();
                let base_warning = backend_report.or(gap_report).or(clip_skip_report);
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_recording(false);
                    ui.set_is_recording(false);
                    self.clear_record_live_status(&ui);
                    report_notice(&ui, &crate::tr!("录音已停，正在后台分析并导入工程…"), false);
                }
                static NEXT_RECORD_LAND_JOB: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                thread_local! {
                    static PENDING_RECORD_LAND_CONTROLS: std::cell::RefCell<
                        std::collections::BTreeMap<u64, std::rc::Weak<RecordControl>>,
                    > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
                }
                let job_id =
                    NEXT_RECORD_LAND_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let control_weak = self.self_weak.borrow().clone();
                PENDING_RECORD_LAND_CONTROLS.with(|map| {
                    map.borrow_mut().insert(job_id, control_weak);
                });
                let ui_weak = self.ui.clone();
                let spawned = std::thread::Builder::new()
                    .name("yeban-record-land".to_owned())
                    .spawn(move || {
                        if per_track_paths.len() > 1 {
                            let mut main_track_plans = Vec::with_capacity(per_track_paths.len());
                            let mut extra_track_plans: ExtraTrackPlans =
                                std::collections::BTreeMap::new();
                            let mut first_err: Option<crate::record_landing::RecordLandingError> =
                                None;
                            for (track_id, paths) in per_track_paths {
                                let mut iter = paths.into_iter();
                                if let Some(track_main_path) = iter.next() {
                                    match crate::record_landing::plan_recording(
                                        &track_main_path,
                                        &project,
                                    )
                                    .map_err(crate::record_landing::RecordLandingError::from)
                                    {
                                        Ok(plan) => main_track_plans.push((track_id, plan)),
                                        Err(err) => {
                                            if first_err.is_none() {
                                                first_err = Some(err);
                                            }
                                        }
                                    }
                                }
                                let extras = iter
                                    .map(|path| {
                                        let res =
                                            crate::record_landing::plan_recording(&path, &project)
                                                .map_err(
                                                    crate::record_landing::RecordLandingError::from,
                                                );
                                        (path, res)
                                    })
                                    .collect::<Vec<_>>();
                                if !extras.is_empty() {
                                    extra_track_plans.insert(track_id, extras);
                                }
                            }
                            let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                                let control_weak = PENDING_RECORD_LAND_CONTROLS
                                    .with(|map| map.borrow_mut().remove(&job_id));
                                let Some(control) = control_weak.and_then(|weak| weak.upgrade())
                                else {
                                    return;
                                };
                                control.finish_landed_multitrack_recording(
                                    &ui,
                                    start_tick,
                                    compensation,
                                    base_warning,
                                    first_err,
                                    main_track_plans,
                                    extra_track_plans,
                                );
                            });
                            return;
                        }
                        let main_plan = crate::record_landing::plan_recording(&main_path, &project)
                            .map_err(crate::record_landing::RecordLandingError::from);
                        // 每遍额外 take 只读盘、解码、算哈希一次（多轨共享），避免 M×K 重复读盘。
                        let extra_plans: Vec<(
                            std::path::PathBuf,
                            Result<
                                crate::record_landing::RecordingPlan,
                                crate::record_landing::RecordLandingError,
                            >,
                        )> = extra_paths
                            .into_iter()
                            .map(|path| {
                                let res = crate::record_landing::plan_recording(&path, &project)
                                    .map_err(crate::record_landing::RecordLandingError::from);
                                (path, res)
                            })
                            .collect();
                        let _ = ui_weak.upgrade_in_event_loop(move |ui| {
                            let control_weak = PENDING_RECORD_LAND_CONTROLS
                                .with(|map| map.borrow_mut().remove(&job_id));
                            let Some(control) = control_weak.and_then(|weak| weak.upgrade()) else {
                                return;
                            };
                            control.finish_landed_recording(
                                &ui,
                                &main_path,
                                start_tick,
                                resolved_target,
                                compensation,
                                base_warning,
                                main_plan,
                                extra_plans,
                            );
                        });
                    });
                if let Err(err) = spawned {
                    PENDING_RECORD_LAND_CONTROLS.with(|map| {
                        map.borrow_mut().remove(&job_id);
                    });
                    eprintln!("[yeban-app] 启动录音后台导入线程失败: {err}");
                    if let Some(ui) = self.ui.upgrade() {
                        self.outcome.report(
                            &ui,
                            Some(crate::trf!("录音已落盘，但启动后台导入线程失败：{}", err)),
                        );
                    }
                }
                return;
            }
            if report.frames > 0 && self.undo.is_none() {
                eprintln!(
                    "[yeban-app] 录音落盘但未接入工程（这个装配没有 UndoPort）: {}",
                    report.path.display()
                );
            }
        } else if let Err(error) = &stopped {
            eprintln!("[yeban-app] 停录失败: {error}");
        }
        // ⭐ T-FIX-2015994：录音后质量摘要（缺口已由 gap_report 覆盖，这里只补
        // 引擎累计 xrun + 最大回调间隔 + 缓冲建议；无引擎读数时不编造）。
        let quality_report: Option<String> = match &stopped {
            Ok(report) if report.frames > 0 => {
                let mut result = None;
                if let Some(engine) = &self.engine
                    && let Ok(engine) = engine.try_borrow()
                    && let (Some(stats), Some(negotiated)) =
                        (engine.engine_stats(), engine.device_negotiated())
                {
                    // 当前缓冲帧数取自协商配置（`BufferSize::Default` 即后端
                    // 自选时为 `None`；此时不编造档位，推荐改用通用文案）。
                    let buffer_frames = negotiated.buffer_frames();
                    let summary = crate::record_quality::record_quality_summary(
                        crate::record_quality::RecordQualitySignals {
                            gap_count: u64::from(report.gaps.count),
                            cumulative_xrun: stats.xrun_count,
                            // 未知档位时传 u32::MAX：无更大档可推荐（推荐恒为 None）。
                            buffer_frames: buffer_frames.unwrap_or(u32::MAX),
                        },
                    );
                    if summary.has_issue {
                        let max_interval_ms = crate::record_quality::frames_to_ms(
                            stats.max_gap_frames,
                            self.sample_rate.get(),
                        );
                        result = Some(match (buffer_frames, summary.recommended_buffer_frames) {
                            (Some(_), Some(next)) => crate::trf!(
                                "录音质量：累计 xrun {} 次，最大回调间隔 {} ms；建议将音频缓冲区调至 {} 帧后重试。",
                                stats.xrun_count,
                                max_interval_ms,
                                next
                            ),
                            (Some(current), None) => crate::trf!(
                                "录音质量：累计 xrun {} 次，最大回调间隔 {} ms；已是最大缓冲（{} 帧），建议检查物理声卡或其他程序的独占占用。",
                                stats.xrun_count,
                                max_interval_ms,
                                current
                            ),
                            (None, _) => crate::trf!(
                                "录音质量：累计 xrun {} 次，最大回调间隔 {} ms；建议增大音频缓冲区后重试。",
                                stats.xrun_count,
                                max_interval_ms
                            ),
                        });
                    }
                }
                result
            }
            _ => None,
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.set_recording(false);
            ui.set_is_recording(false);
            self.clear_record_live_status(&ui);
            // ⭐ T-FIX-2015994：质量摘要追加到落点警告之后（保持 backend/gap/clip
            // 首个命中优先的原有顺序；三者皆无时质量摘要单独成行）。
            let capture = backend_report.or(gap_report).or(clip_skip_report);
            let capture = match (capture, quality_report) {
                (Some(capture), Some(quality)) => Some(format!("{capture}\n{quality}")),
                (capture, quality) => capture.or(quality),
            };
            let outcome_error = stopped
                .err()
                .map(|error| error.to_string())
                .or(empty_report)
                .or_else(|| record_landing_warning(None, capture));
            self.outcome.report(&ui, outcome_error);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_landed_multitrack_recording(
        &self,
        ui: &MainWindow,
        start_tick: u64,
        compensation: Option<TakeCompensation>,
        base_warning: Option<String>,
        first_err: Option<crate::record_landing::RecordLandingError>,
        main_track_plans: Vec<(yeban_model::EntityId, crate::record_landing::RecordingPlan)>,
        mut extra_track_plans: ExtraTrackPlans,
    ) {
        let mut landing_report: Option<String> = first_err.map(|e| e.to_string());
        let mut landing_success: Option<String> = None;
        let mut landed_in_project = false;
        if let Some(port) = self.undo.as_ref()
            && !main_track_plans.is_empty()
        {
            match crate::record_landing::land_multitrack_recording_plans_at(
                port,
                main_track_plans,
                now_ms(),
                start_tick,
            ) {
                Ok(landed) => {
                    landed_in_project = true;
                    eprintln!("[yeban-app] {}", landed.summary());
                    let track_names = port
                        .with_project(|project| {
                            landed
                                .placements
                                .iter()
                                .map(|placed| {
                                    project.tracks.get(&placed.track_id).map_or_else(
                                        || placed.track_id.to_canonical_string(),
                                        |track| track.name.clone(),
                                    )
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let landed_start_tick = landed
                        .placements
                        .first()
                        .map(|placed| placed.placement.start_tick)
                        .unwrap_or(0);
                    let latency_note = match compensation {
                        Some(comp) => match comp.latency_samples {
                            None => crate::tr!("输入延迟未测量（未补偿）"),
                            Some(samples) => crate::trf!(
                                "输入延迟 {} 采样，落点提前 {} tick",
                                samples,
                                comp.applied_ticks
                            ),
                        },
                        None => crate::tr!("输入延迟读数缺失（旧路，未补偿）"),
                    };
                    let mut extra_take_errors: Vec<String> = Vec::new();
                    for placed in &landed.placements {
                        if let Some(extras) = extra_track_plans.remove(&placed.track_id) {
                            for (extra_path, plan_res) in extras {
                                if let Ok(mut plan) = plan_res {
                                    let mut slot = Some(std::mem::take(&mut plan.bytes));
                                    if let Err(err) =
                                        crate::record_landing::land_recording_plan_as_take(
                                            port,
                                            &plan,
                                            &mut slot,
                                            now_ms(),
                                            placed.track_id,
                                            placed.placement.id,
                                        )
                                    {
                                        eprintln!(
                                            "[yeban-app] multi-track take attach failed ({}): {err}",
                                            extra_path.display()
                                        );
                                        extra_take_errors
                                            .push(format!("{}: {err}", extra_path.display()));
                                    }
                                }
                            }
                        }
                    }
                    landing_success = Some(crate::trf!(
                        "录音已落：{} 轨独立分轨资产（{}），起点 {} tick；{}。",
                        landed.placements.len(),
                        track_names.join(&crate::tr!("、")),
                        landed_start_tick,
                        latency_note
                    ));
                    // ⭐ T-FIX-2020511：被拒轨逐项披露，不与成功文案互相吞没。
                    let mut report_parts: Vec<String> = Vec::new();
                    if !landed.rejected.is_empty() {
                        report_parts.push(format!(
                            "部分轨未落轨：{}",
                            crate::record_landing::rejected_disclosure(&landed.rejected)
                        ));
                    }
                    if !extra_take_errors.is_empty() {
                        report_parts.push(format!(
                            "multi-track take attach failed: {}",
                            extra_take_errors.join("; ")
                        ));
                    }
                    if !report_parts.is_empty() {
                        landing_report = Some(report_parts.join(" | "));
                    }
                }
                Err(error) => {
                    landing_report = Some(error.to_string());
                }
            }
        }
        if landed_in_project && let Some(port) = self.undo.as_deref() {
            refresh_undo_window(ui, port, true);
        }
        let combined_warning = record_landing_warning(landing_report, base_warning);
        // ⭐ T-FIX-2020511：部分落轨时成功与被拒披露同时可见，不互相吞没。
        self.outcome.report(ui, combined_warning);
        if let Some(success) = landing_success {
            report_notice(ui, &success, false);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_landed_recording(
        &self,
        ui: &MainWindow,
        main_path: &std::path::Path,
        start_tick: u64,
        target: crate::record_landing::RecordTarget,
        compensation: Option<TakeCompensation>,
        base_warning: Option<String>,
        main_plan: Result<
            crate::record_landing::RecordingPlan,
            crate::record_landing::RecordLandingError,
        >,
        mut extra_plans: Vec<(
            std::path::PathBuf,
            Result<crate::record_landing::RecordingPlan, crate::record_landing::RecordLandingError>,
        )>,
    ) {
        let mut landing_report: Option<String> = None;
        let mut landing_success: Option<String> = None;
        let mut take_note: Option<String> = None;
        let mut landed_in_project = false;
        if let Some(port) = self.undo.as_ref() {
            let main_outcome = main_plan.and_then(|plan| {
                crate::record_landing::land_recording_plan_at(
                    port,
                    plan,
                    now_ms(),
                    start_tick,
                    target,
                )
            });
            match main_outcome {
                Ok(landed) => {
                    eprintln!("[yeban-app] {}", landed.summary());
                    let track_names = port
                        .with_project(|project| {
                            landed
                                .placements
                                .iter()
                                .map(|placed| {
                                    project.tracks.get(&placed.track_id).map_or_else(
                                        || placed.track_id.to_canonical_string(),
                                        |track| track.name.clone(),
                                    )
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let landed_start_tick = landed
                        .placements
                        .first()
                        .map(|placed| placed.placement.start_tick)
                        .unwrap_or(0);
                    let latency_note = match compensation {
                        Some(comp) => match comp.latency_samples {
                            None => crate::tr!("输入延迟未测量（未补偿）"),
                            Some(samples) => crate::trf!(
                                "输入延迟 {} 采样，落点提前 {} tick",
                                samples,
                                comp.applied_ticks
                            ),
                        },
                        None => crate::tr!("输入延迟读数缺失（旧路，未补偿）"),
                    };
                    landing_success = Some(crate::trf!(
                        "录音已落：{} 轨同步（{}），起点 {} tick；{}。",
                        landed.placements.len(),
                        track_names.join(&crate::tr!("、")),
                        landed_start_tick,
                        latency_note
                    ));
                    if !landed.rejected.is_empty() {
                        landing_report = Some(format!(
                            "部分轨未落轨：{}",
                            crate::record_landing::rejected_disclosure(&landed.rejected)
                        ));
                    }
                    landed_in_project = true;
                    if landed.placements.is_empty() {
                        if !extra_plans.is_empty() {
                            landing_report = Some(format!(
                                "录音完成，共 {} 遍 take，但主 take 没有摆放（工程里没有音频轨）⇒ 其余遍没有挂进工程；WAV 已在磁盘：{}",
                                extra_plans.len() + 1,
                                extra_plans
                                    .iter()
                                    .map(|(path, _)| path.display().to_string())
                                    .collect::<Vec<_>>()
                                    .join("、")
                            ));
                        }
                    } else if !extra_plans.is_empty() {
                        let mut failures: Vec<String> = Vec::new();
                        // T-FIX-2020121（审计 R1883-3 F5）：同内容去重是中性
                        // 结果，单独计数，不混入真失败遍数。
                        let mut deduped: Vec<String> = Vec::new();
                        let mut landed_takes = 0usize;
                        let mut extra_slots: Vec<Option<Vec<u8>>> = extra_plans
                            .iter_mut()
                            .map(|(_, res)| {
                                res.as_mut()
                                    .ok()
                                    .map(|plan| std::mem::take(&mut plan.bytes))
                            })
                            .collect();
                        for (placed_index, placed) in landed.placements.iter().enumerate() {
                            let track_label = track_names
                                .get(placed_index)
                                .cloned()
                                .unwrap_or_else(|| placed.track_id.to_canonical_string());
                            for (index, (extra_path, plan_res)) in extra_plans.iter().enumerate() {
                                let res = match plan_res {
                                    Ok(plan) => crate::record_landing::land_recording_plan_as_take(
                                        port,
                                        plan,
                                        &mut extra_slots[index],
                                        now_ms(),
                                        placed.track_id,
                                        placed.placement.id,
                                    ),
                                    Err(error) => {
                                        Err(crate::record_landing::RecordLandingError::Refused(
                                            error.to_string(),
                                        ))
                                    }
                                };
                                match res {
                                    Ok(extra_landed) => {
                                        eprintln!("[yeban-app] {}", extra_landed.summary());
                                        if extra_landed.committed {
                                            landed_takes += 1;
                                        } else {
                                            deduped.push(crate::trf!("第 {} 遍（轨 {}）与已有 take 内容相同，未重复加入（{}）", index + 2, track_label, extra_path.display()));
                                        }
                                    }
                                    Err(error) => {
                                        failures.push(crate::trf!(
                                            "第 {} 遍（轨 {}）没能挂进工程：{}。WAV：{}",
                                            index + 2,
                                            track_label,
                                            error,
                                            extra_path.display()
                                        ));
                                    }
                                }
                            }
                        }
                        let total = extra_plans.len() + 1;
                        let dedupe_note = if deduped.is_empty() {
                            String::new()
                        } else {
                            crate::trf!(
                                "；另有 {} 遍次与已有 take 内容相同，已去重未重复加入（不计失败）：{}",
                                deduped.len(),
                                deduped.join(&crate::tr!("；"))
                            )
                        };
                        if failures.is_empty() {
                            let base_note = if landed.placements.len() == 1 {
                                crate::trf!(
                                    "录音完成，共 {} 遍 take（第 1 遍已落地，另 {} 遍已挂到同一片段上）",
                                    total,
                                    landed_takes
                                )
                            } else {
                                crate::trf!(
                                    "录音完成，共 {} 遍 take（第 1 遍已落地 {} 轨，其余遍已挂到各轨片段上当 take）",
                                    total,
                                    landed.placements.len()
                                )
                            };
                            take_note = Some(format!("{base_note}{dedupe_note}"));
                        } else {
                            landing_report = Some(format!(
                                "{}{dedupe_note}",
                                crate::trf!(
                                    "录音完成，共 {} 遍 take，但有 {} 遍次没能挂进工程：{}",
                                    total,
                                    failures.len(),
                                    failures.join(&crate::tr!("；"))
                                )
                            ));
                        }
                    }
                }
                Err(error) => {
                    let overlap_label =
                        if let crate::record_landing::RecordLandingError::OverlappingPlacements {
                            track,
                            ..
                        } = &error
                        {
                            port.with_project(|project| {
                                project.tracks.get(track).map(|track| track.name.clone())
                            })
                            .flatten()
                        } else {
                            None
                        };
                    landing_report =
                        Some(match error.overlap_user_detail(overlap_label.as_deref()) {
                            Some(detail) => format!(
                                "{}{detail}。WAV：{}",
                                crate::record_landing::OVERLAP_REPORT_PREFIX,
                                main_path.display()
                            ),
                            None => format!(
                                "录音已落盘但没有进工程：{error}。WAV：{}",
                                main_path.display()
                            ),
                        });
                }
            }
        }
        if landed_in_project && let Some(port) = self.undo.as_deref() {
            refresh_undo_window(ui, port, true);
        }
        let outcome_error = record_landing_warning(landing_report, base_warning);
        let clean = outcome_error.is_none();
        self.outcome.report(ui, outcome_error);
        let mut success_note = landing_success;
        if clean && let Some(note) = take_note {
            success_note = Some(match success_note {
                Some(message) => format!("{message}\n{note}"),
                None => note,
            });
        }
        if let Some(message) = success_note {
            report_notice(ui, &message, false);
        }
    }

    /// ⭐ **本次 take 的目标轨**（T-FIX-239）：从 UI 的待录状态 ＋ 选中轨解析。
    pub(super) fn resolve_target(&self) -> crate::record_landing::RecordTarget {
        use crate::record_landing::RecordTarget;
        let ui = try_upgrade_ui!(self.ui, RecordTarget::NoSelection);
        let arms: Vec<bool> = ui.get_track_arms().iter().collect();
        let rows: Vec<_> = ui.get_tracks().iter().collect();
        let selected = selected_track_id(&ui)
            .and_then(|id| <yeban_model::EntityId as std::str::FromStr>::from_str(&id).ok());
        if let Some(port) = self.undo.as_ref()
            && let Some(target) =
                port.with_project(|project| resolve_target_from(project, &arms, &rows, selected))
        {
            return target;
        }
        if let Some(shared) = self.project.as_ref() {
            return resolve_target_from(&shared.borrow(), &arms, &rows, selected);
        }
        RecordTarget::NoSelection
    }

    /// ⭐ **T-FIX-2005076**：翻转第 `index` 行的 Arm —— **写模型**（`Op::SetTrackArmed`），
    pub(super) fn toggle_track_arm(&self, ui: &MainWindow, index: usize) {
        let from_port = self.undo.as_ref().and_then(|port| {
            port.with_project(|project| {
                let id = project.display_track_ids().get(index).copied()?;
                let track = project.tracks.get(&id)?;
                Some((
                    id,
                    track.kind,
                    track.name.clone(),
                    track.is_armed(),
                    track.is_frozen(),
                ))
            })
        });
        let from_frozen = || -> Option<(
            yeban_model::EntityId,
            yeban_model::TrackKind,
            String,
            bool,
            bool,
        )> {
            let project = self.project.as_ref().map(|shared| shared.borrow())?;
            let id = project.display_track_ids().get(index).copied()?;
            let track = project.tracks.get(&id)?;
            Some((
                id,
                track.kind,
                track.name.clone(),
                track.is_armed(),
                track.is_frozen(),
            ))
        };
        let Some((id, kind, name, was_armed, is_frozen)) = from_port.flatten().or_else(from_frozen)
        else {
            return;
        };
        if kind != yeban_model::TrackKind::Audio {
            let rows = ui.get_tracks();
            if let Some(mut row) = rows.row_data(index) {
                row.armed = was_armed;
                rows.set_row_data(index, row);
            }
            report_rejected_with_reason(ui, "录音准备", "仅音频轨支持录音准备");
            return;
        }
        // ⭐ T-FIX-2020511：录音进行中 arm 集合已在起录时锁定——中途 arm
        // 不进当前 take、中途 disarm 也不停采集，静默改模型只会让 UI 与
        // 实际采集不一致。响亮拒绝并恢复行状态，停录后再改。
        if recording_in_progress() {
            let rows = ui.get_tracks();
            if let Some(mut row) = rows.row_data(index) {
                row.armed = was_armed;
                rows.set_row_data(index, row);
            }
            report_rejected_with_reason(
                ui,
                "录音准备",
                &crate::trf!(
                    "正在录音，{}的录音准备不能中途更改（当前 take 的轨道已在起录时锁定）；停录后再改",
                    name
                ),
            );
            return;
        }
        if let Some(port) = self.undo.as_ref() {
            let op = yeban_model::Op::SetTrackArmed {
                track_id: id,
                old_armed: was_armed,
                new_armed: !was_armed,
            };
            let message = if was_armed {
                format!("取消录音准备 {name}")
            } else {
                format!("录音准备 {name}")
            };
            if port.commit_ops(now_ms(), &message, vec![op]).is_err() {
                report_rejected(ui, "录音准备");
                return;
            }
            self.publish_track_arms(ui);
            refresh_undo_window(ui, port, true);
            report_notice(
                ui,
                &if was_armed {
                    crate::trf!("{}：已取消录音准备", name)
                } else if is_frozen {
                    // T-FIX-2020121（审计 R1883-3 F3）：冻结轨可 Arm，
                    // 但落地会被拒绝——Arm 当下就响亮点明，不等录完。
                    crate::trf!(
                        "{}：录音就绪，但该轨已冻结，录音落地会被拒绝；请先解冻或取消待录",
                        name
                    )
                } else {
                    crate::trf!("{}：录音就绪", name)
                },
                false,
            );
            return;
        }
        {
            let mut track_arms = self.track_arms.borrow_mut();
            if let Some(position) = track_arms.iter().position(|armed| *armed == id) {
                track_arms.remove(position);
            } else {
                track_arms.push(id);
            }
        }
        self.publish_track_arms(ui);
        report_notice(
            ui,
            &if was_armed {
                crate::trf!("{}：已取消录音准备", name)
            } else if is_frozen {
                crate::trf!(
                    "{}：录音就绪，但该轨已冻结，录音落地会被拒绝；请先解冻或取消待录",
                    name
                )
            } else {
                crate::trf!("{}：录音就绪", name)
            },
            false,
        );
    }

    /// ⭐ T-FIX-331 / **T-FIX-2005076**：把**模型**的待录状态投影回 Slint 的
    pub(super) fn publish_track_arms(&self, ui: &MainWindow) {
        fn snapshot(project: &YebanProjectV1) -> (Vec<yeban_model::EntityId>, Vec<bool>) {
            let ids = project.display_track_ids();
            let arms = ids
                .iter()
                .map(|id| project.tracks.get(id).is_some_and(|track| track.is_armed()))
                .collect();
            (ids, arms)
        }
        let from_port = self
            .undo
            .as_ref()
            .and_then(|port| port.with_project(snapshot));
        let from_frozen = || -> Option<(Vec<yeban_model::EntityId>, Vec<bool>)> {
            self.project
                .as_ref()
                .map(|shared| snapshot(&shared.borrow()))
        };
        let Some((ids, arms)) = from_port.or_else(from_frozen) else {
            return;
        };
        self.write_track_arms(ui, &ids, &arms);
    }

    /// 把一对"显示顺序的 id ＋ 待录"同时写进缓存与 Slint 数组。
    pub(super) fn write_track_arms(
        &self,
        ui: &MainWindow,
        ids: &[yeban_model::EntityId],
        arms: &[bool],
    ) {
        {
            let mut cache = self.track_arms.borrow_mut();
            cache.clear();
            for (id, armed) in ids.iter().zip(arms.iter()) {
                if *armed {
                    cache.push(*id);
                }
            }
        }
        ui.set_track_arms(booleans(arms));
        if let Some(engine) = &self.engine {
            engine
                .borrow()
                .set_input_monitor_armed(self.any_armed_audio_track(ids, arms));
            sync_input_monitor_view(ui, engine);
        }
    }

    /// ⭐ T-FIX-2006051：按模型算"有已武装音频轨"（监听出声的武装条件）。
    pub(super) fn any_armed_audio_track(
        &self,
        ids: &[yeban_model::EntityId],
        arms: &[bool],
    ) -> bool {
        if let Some(any) = self.undo.as_ref().and_then(|port| {
            port.with_project(|project| {
                ids.iter().zip(arms.iter()).any(|(id, armed)| {
                    *armed
                        && project
                            .tracks
                            .get(id)
                            .is_some_and(|track| track.kind == yeban_model::TrackKind::Audio)
                        && project.track_is_audible(*id)
                })
            })
        }) {
            return any;
        }
        arms.iter().any(|armed| *armed)
    }

    pub(super) fn take_path_for_new_take(&self) -> std::path::PathBuf {
        if self.unique_per_take.get() {
            let base_dir =
                crate::host::project_io::yeban_documents_dir().unwrap_or_else(std::env::temp_dir);
            let _ = std::fs::create_dir_all(&base_dir);
            crate::record_wav::unique_record_take_path(&base_dir)
        } else {
            self.plan.path.clone()
        }
    }

    /// 起录结果的产品落点：失败 ⇒ `recording` 保持 false，错误照常上报。
    pub(super) fn apply_started(
        &self,
        started: Result<(), crate::record_wav::RecordError>,
        target: crate::record_landing::RecordTarget,
    ) {
        match &started {
            Ok(()) => {
                eprintln!(
                    "[yeban-app] 开始录音 ⇒ {}（源={}）",
                    self.last_take_path.borrow().display(),
                    self.factory.label()
                );
                self.target_track.set(Some(target));
            }
            Err(error) => {
                eprintln!("[yeban-app] 起录失败: {error}");
                self.target_track.set(None);
            }
        }
        self.clear_record_starting();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_recording(started.is_ok());
            ui.set_is_recording(started.is_ok());
            if started.is_ok() {
                ui.set_module_status("录音中：停止后才会把这条 take 写进工程".into());
                ui.set_module_status_text("录音中".into());
                ui.set_module_status_succeeded(true);
                self.refresh_record_live_status();
            } else {
                self.clear_record_live_status(&ui);
            }
            self.outcome
                .report(&ui, started.err().map(|error| error.to_string()));
        }
    }
}

/// ⭐ **T-FIX-2008092：起录前目标预检**。
pub(super) fn record_preflight_target(
    target: crate::record_landing::RecordTarget,
) -> Result<crate::record_landing::RecordTarget, String> {
    use crate::record_landing::RecordTarget;
    match target {
        RecordTarget::NoSelection => Err(crate::tr!(
            "没有录音目标：请先 Arm 一条音频轨，或在编曲视图选中一条音频轨，再开始录音。"
        )),
        RecordTarget::NoAudioTrack => Err(crate::tr!(
            "没有录音目标：这个工程没有可落录音的音频轨。请先添加一条音频轨并 Arm，再开始录音。"
        )),
        other => Ok(other),
    }
}

/// ⭐ **纯算**（T-FIX-459）：从**借来的**工程里算出待录音频轨，解析目标轨。
pub(super) fn resolve_target_from(
    project: &YebanProjectV1,
    arms: &[bool],
    rows: &[crate::ui::TrackData],
    selected: Option<yeban_model::EntityId>,
) -> crate::record_landing::RecordTarget {
    use crate::record_landing::resolve_record_target;
    let display_ids = project.display_track_ids();
    let armed: Vec<yeban_model::EntityId> = display_ids
        .iter()
        .enumerate()
        .filter(|(index, id)| {
            let is_audio = project
                .tracks
                .get(id)
                .is_some_and(|track| track.kind == yeban_model::TrackKind::Audio);
            if !is_audio {
                return false;
            }
            let by_arms_array = arms.get(*index).copied().unwrap_or(false);
            let by_row = rows.get(*index).is_some_and(|row| row.armed);
            let by_model = project.tracks.get(id).is_some_and(|track| track.is_armed());
            let by_host = RECORD_CONTROL_FOR_ARM.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|control| control.track_arms.borrow().contains(id))
            });
            by_model || by_host || by_arms_array || by_row
        })
        .map(|(_, id)| *id)
        .collect();
    resolve_record_target(project, &armed, selected)
}

/// 建录音器 ＋ 注册录音键；返回录音器句柄（判据读借用状态）与控制端口（走带停止也要用）。
pub(super) fn install_record_control(
    ui: &MainWindow,
    project: Option<SharedProject>,
    undo: Option<Rc<UndoPort>>,
    wiring: RecordWiring,
    engine: Option<Rc<RefCell<EngineHost>>>,
) -> (Rc<RefCell<crate::record_wav::Recorder>>, Rc<RecordControl>) {
    let recorder = Rc::new(RefCell::new(crate::record_wav::Recorder::new()));
    RECORDER_FOR_SWITCH.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&recorder)));
    let (seed_ids, seed_arms): (Vec<yeban_model::EntityId>, Vec<bool>) =
        project.as_ref().map(|shared| shared.borrow()).map_or_else(
            || (Vec::new(), Vec::new()),
            |project| {
                let arms: Vec<bool> = ui.get_track_arms().iter().collect();
                let rows: Vec<_> = ui.get_tracks().iter().collect();
                let ids = project.display_track_ids();
                let seed: Vec<bool> = ids
                    .iter()
                    .enumerate()
                    .map(|(index, id)| {
                        let track = some_or_return!(project.tracks.get(id), false);
                        track.kind == yeban_model::TrackKind::Audio
                            && (track.is_armed()
                                || arms.get(index).copied().unwrap_or(false)
                                || rows.get(index).is_some_and(|row| row.armed))
                    })
                    .collect();
                (ids, seed)
            },
        );
    let track_arms: Vec<yeban_model::EntityId> = seed_ids
        .iter()
        .zip(seed_arms.iter())
        .filter(|(_, armed)| **armed)
        .map(|(id, _)| *id)
        .collect();
    let control = Rc::new(RecordControl {
        recorder: Rc::clone(&recorder),
        ui: slint::ComponentHandle::as_weak(ui),
        project,
        undo,
        sample_rate: std::cell::Cell::new(wiring.plan.options.sample_rate),
        unique_per_take: std::cell::Cell::new(false),
        last_take_path: RefCell::new(wiring.plan.path.clone()),
        plan: wiring.plan,
        factory: wiring.factory,
        outcome: wiring.outcome,
        playhead_tick: wiring.playhead_tick,
        count_in_engine: wiring.count_in_engine,
        engine,
        count_in_session: RefCell::new(None),
        count_in_watch: crate::ui_scheduler::UiTimer::default(),
        record_transport: std::cell::Cell::new(false),
        target_track: std::cell::Cell::new(None),
        take_compensation: std::cell::Cell::new(None),
        track_arms: std::cell::RefCell::new(track_arms),
        pending_landing: std::cell::RefCell::new(std::collections::VecDeque::new()),
        poll_timer: crate::ui_scheduler::UiTimer::default(),
        self_weak: std::cell::RefCell::new(std::rc::Weak::new()),
        input_watchdog: std::cell::RefCell::new(None),
        live_timer: crate::ui_scheduler::UiTimer::default(),
        live_ui_active: std::cell::Cell::new(false),
        record_starting: std::cell::Cell::new(false),
        record_start_timer: crate::ui_scheduler::UiTimer::default(),
        record_risk_last_xrun: std::cell::Cell::new(0),
        record_risk_xrun_muted_at: std::cell::Cell::new(None),
        record_risk_last_published: std::cell::Cell::new(None),
    });
    *control.self_weak.borrow_mut() = Rc::downgrade(&control);
    RECORD_CONTROL_FOR_ARM.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&control)));
    control.write_track_arms(ui, &seed_ids, &seed_arms);
    let watchdog = crate::ui_scheduler::UiTimer::default();
    let weak_control = Rc::downgrade(&control);
    watchdog.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(500),
        move || {
            if let Some(control) = weak_control.upgrade() {
                control.stop_on_input_loss();
            }
        },
    );
    *control.input_watchdog.borrow_mut() = Some(watchdog);
    let weak_live_control = Rc::downgrade(&control);
    control.live_timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(100),
        move || {
            if let Some(control) = weak_live_control.upgrade() {
                control.refresh_record_live_status();
            }
        },
    );
    let toggle = Rc::clone(&control);
    ui.on_toggle_record(move || toggle.toggle());
    let dismiss = Rc::clone(&control);
    ui.on_dismiss_record_risk_warning(move || dismiss.dismiss_record_risk_warning());
    TRANSPORT_RECORD_CONTROL.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&control)));
    (recorder, control)
}

/// ⭐ 任务单 `#213`：**一次按录音键的结果** —— 借用作用域里只算出这个值。
#[derive(Debug)]
pub(super) enum RecordToggle {
    /// 本次是**停录**：`Recorder::stop_async` 返回的后台落盘句柄（T-FIX-430）。
    Stopped(Result<crate::record_wav::RecordLanding, crate::record_wav::RecordError>),
    /// 本次是**起录**：`Recorder::start_with_factory` 的返回值 ＋ 起录前预检通过的
    Started(
        Result<(), crate::record_wav::RecordError>,
        crate::record_landing::RecordTarget,
    ),
    /// ⭐ T-FIX-2008092：起录前目标轨预检失败（没有目标／没有音频轨）
    TargetError(String),
    /// ⭐ T-FIX-2003599：起录前读不到工程采样率（⛔ 不建会话、不落盘）。
    RateError(String),
    /// ⭐ T-FIX-2005295：输入延迟换算失败（⛔ 不建会话、⛔ 不把延迟当成 0）。
    LatencyError(String),
    /// ⭐ T-FIX-2005294：起录前门控算不出／区间已过（⛔ 不建会话、不落盘）。
    GateError(String),
}

/// ⭐ 把录音结果写进界面（⭐ 失败**出声**：⛔ 不静默）。
pub(super) fn apply_record_outcome(ui: &MainWindow, error: Option<String>) {
    if let Some(reason) = error {
        eprintln!("[yeban-app] 录音: {reason}");
        let human = record_failure_human(&reason);
        report_notice(ui, &human, true);
        return;
    }
    if ui.get_recording() {
        ui.set_module_status("录音中：停止后才会把这条 take 写进工程".into());
        ui.set_module_status_text("录音中".into());
        ui.set_module_status_succeeded(true);
        return;
    }
    ui.set_module_status("录音已经完成，文件已写进工程".into());
    ui.set_module_status_text("录音完成".into());
    ui.set_module_status_succeeded(true);
}

/// 把录音失败原因翻成**用户可见的原因类别 ＋ 下一步**。
pub(super) fn record_failure_human(reason: &str) -> String {
    if reason.starts_with("没有录音目标") || reason.starts_with(&crate::tr!("没有录音目标"))
    {
        return reason.to_owned();
    }
    if reason.contains("没有一条被选中／待录") || reason.contains("选中或待录一条音频轨后再录")
    {
        return crate::tr!(
            "录音已经存成 WAV，但工程里没有选中的音频轨可放。请在编曲视图选中一条音频轨，或先 Arm 一条音频轨，再按一次「录音」重录；刚录的文件仍在磁盘上，不会丢。"
        );
    }
    if let Some(rest) = reason.strip_prefix(crate::record_landing::OVERLAP_REPORT_PREFIX) {
        let detail = rest
            .split("。WAV：")
            .next()
            .unwrap_or(rest)
            .trim_end_matches('。');
        return crate::trf!(
            "录音已经存成 WAV，但{}；为避免两条素材同时响，这次没能放进这个工程。请换一段空白时间，或先移开重叠片段，再按一次「录音」重录；文件仍在磁盘上，不会丢。",
            detail
        );
    }
    if reason.contains("会发声的摆放") || reason.contains("静默叠加会让两条素材同时响")
    {
        return crate::tr!(
            "录音已经存成 WAV，但目标音频轨在这段时间已有会发声的片段；为避免两条素材同时响，这次没有放进工程。请换一段空白时间，或先移开重叠片段，再按一次「录音」重录；文件仍在磁盘上，不会丢。"
        );
    }
    if reason.contains("没有音频轨") {
        return crate::tr!(
            "这个工程里没有音频轨，录音没有进工程。先加一条音频轨，再按一次「录音」重试；刚录的文件仍在磁盘上，不会丢。"
        );
    }
    if reason.contains("没有进工程") {
        return crate::tr!(
            "录音已经存成文件，但没能放进这个工程。文件仍在磁盘上，不会丢；再按一次「录音」会重新录一遍。"
        );
    }
    if reason.contains("录音输入中断") {
        return crate::tr!(
            "录音已停止：输入设备连续没有送来帧（可能被拔掉，或音频服务重启了）。这条 take 没有保存，检查设备后再按一次「录音」重试。"
        );
    }
    if reason.contains("后端报告端点失效") {
        return crate::tr!(
            "录音已停止：输入设备的音频后端报告端点失效，这条 take 没有保存。检查输入设备是否仍在，然后按一次「录音」重试。"
        );
    }
    if reason.contains("输入后端报告") {
        return crate::tr!(
            "录音已经保存，但输入设备的音频后端报告了错误；这条 take 已留在磁盘上，请检查输入设备或音频服务后再继续录音。"
        );
    }
    // T-FIX-2019438：权限拒绝（Windows 麦克风隐私开关）给可执行指引，
    // 判定走引擎单份特征表；非权限错误维持下方既有文案，不误报。
    if yeban_engine::device::is_permission_denied_error_text(reason) {
        return crate::tr!(
            "录音没能开始：系统拒绝了麦克风访问。打开 Windows「设置 → 隐私和安全性 → 麦克风」，开启「麦克风访问」与「让桌面应用访问你的麦克风」两个开关，然后点「刷新设备」或再按一次「录音」重试；无需重启夜半。"
        );
    }
    if reason.contains("重入") {
        return crate::tr!("录音已经在进行中，不用再按一次。等这一条录完再看结果。");
    }
    crate::trf!(
        "录音没能开始：{}。检查一下录音设备是否可用，然后按一次「录音」重试。",
        reason
    )
}

/// 左侧资源栏的分类数（3；旧 `ui/sidebar.slint`
pub(super) const SIDEBAR_CATEGORY_COUNT: i32 = 3;

/// splitter 拖拽档位（`console-height-px`）的硬限 —— `[UI-GRID-002]`（规范 §1.1
pub(super) const CONSOLE_HEIGHT_MIN_PX: i32 = 220;
pub(super) const CONSOLE_HEIGHT_MAX_PX: i32 = 600;

/// 把**纯视图态**的界面回调接到宿主上（`ADR-0004` 同款口径：视图态、零 schema、重启即失）。
pub fn wire_view_callbacks(ui: &MainWindow) {
    let weak = ui.as_weak();
    on_ui!(ui, on_toggle_view, weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_arrangement_view(!ui.get_arrangement_view());
    });
    on_ui!(ui, on_console_maximize_toggle, weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_console_maximized(!ui.get_console_maximized());
    });
    on_ui!(ui, on_console_height_requested, weak, move |px| {
        let ui = upgrade_ui!(weak);
        ui.set_console_height_px(px.clamp(CONSOLE_HEIGHT_MIN_PX, CONSOLE_HEIGHT_MAX_PX));
    });
    on_ui!(ui, on_console_height_reset, weak, move || {
        let ui = upgrade_ui!(weak);
        ui.set_console_height_px(0);
    });
}

/// ⭐ 左侧资源栏的**取数**接线：分类点击 ⇒ 重注入该分类的条目数组 ＋ 空态理由；
pub fn wire_sidebar_contents(ui: &MainWindow, view: Rc<RefCell<ViewState>>) {
    // T-FIX-2016616：音源库三份冷缓存（8.5MB manifest 两处解析 +
    // 可用包 SFZ 完整性扫描）此前在首次打开选择器/敲筛选字时同步
    // 在 UI 线程付清（实测打开 767ms / 筛选 684ms 的大头）；接线时
    // 后台预热一次，首次点击只剩投影与绘制。失败不静默：缓存层
    // 自身的错误口径不变（空清单 + 界面空态理由），这里只记日志。
    {
        use std::sync::Once;
        static PREWARM: Once = Once::new();
        PREWARM.call_once(|| {
            let spawned = std::thread::Builder::new()
                .name("yeban-library-prewarm".to_owned())
                .spawn(|| {
                    let _ = crate::bridge::library_instruments();
                    if let Err(error) = crate::builtin_sounds::builtin_sounds_cached() {
                        eprintln!("[yeban-app] 音源清单预热失败：{error}");
                    }
                    let _ = crate::missing_sounds::usable_builtin_pack_ids_shared(
                        crate::sfz_load::SfzRoots::none(),
                    );
                });
            if let Err(error) = spawned {
                eprintln!("[yeban-app] 音源库预热线程启动失败：{error}");
            }
        });
    }
    let weak = ui.as_weak();
    ui.on_select_sidebar_category({
        let weak = weak.clone();
        let view = Rc::clone(&view);
        move |category| {
            let ui = upgrade_ui!(weak);
            let clamped = category.clamp(0, SIDEBAR_CATEGORY_COUNT - 1);
            ui.set_sidebar_category(clamped);
            inject_sidebar(&ui, &view.borrow(), &ui.get_sidebar_search());
        }
    });
    ui.on_select_sidebar_item({
        let weak = weak.clone();
        let view = Rc::clone(&view);
        move |item| {
            let ui = upgrade_ui!(weak);
            let shown = sidebar_shown(&ui, &view.borrow());
            if shown.is_empty() {
                ui.set_sidebar_item(0);
                return;
            }
            ui.set_sidebar_item(item.clamp(0, sidebar_last_index(&shown) as i32));
        }
    });
    ui.on_sidebar_search_changed({
        let weak = weak.clone();
        let view = Rc::clone(&view);
        move |query| {
            let ui = upgrade_ui!(weak);
            inject_sidebar(&ui, &view.borrow(), &query);
        }
    });
    ui.on_browser_tag_changed({
        let weak = weak.clone();
        let view = Rc::clone(&view);
        move |_tag| {
            let ui = upgrade_ui!(weak);
            inject_browser_projection(&ui, &view.borrow(), &ui.get_sidebar_search());
        }
    });
}

/// 第 `category` 类的侧栏投影（**过滤前**的全量；越界由取数口兜底，这里只再钳一次负数）。
pub(super) fn sidebar_category_at(
    view: &ViewState,
    category: i32,
) -> crate::bridge::SidebarCategoryContent {
    crate::bridge::sidebar_category_content(view, category.max(0) as usize)
}

/// 画面**此刻**该看到的那一份（当前分类 ∩ 当前搜索串）—— 读侧的口径。
pub(super) fn sidebar_shown(
    ui: &MainWindow,
    view: &ViewState,
) -> crate::bridge::SidebarCategoryContent {
    crate::bridge::filter_sidebar_content(
        &sidebar_category_at(view, ui.get_sidebar_category()),
        &ui.get_sidebar_search(),
    )
}

/// 当前投影的**最后一条**条目下标（⚠ 调用方须先判空：`len == 0` 时会下溢）。
pub(super) fn sidebar_last_index(content: &crate::bridge::SidebarCategoryContent) -> usize {
    content.len() - 1
}

/// ⭐ 左栏的**唯一注入点**：全量分类投影 ＋ 搜索串 ⇒ 过滤 ⇒ 写数组 + 写空态理由 +
pub(super) fn inject_sidebar(ui: &MainWindow, view: &ViewState, query: &str) {
    let content = sidebar_category_at(view, ui.get_sidebar_category());
    let shown = crate::bridge::filter_sidebar_content(&content, query);
    write_strings_if_changed(ui.get_sidebar_items(), &shown.items, |model| {
        ui.set_sidebar_items(model)
    });
    ui.set_sidebar_empty_reason(shown.empty_reason.clone().into());
    ui.set_sidebar_item(if shown.is_empty() {
        0
    } else {
        ui.get_sidebar_item()
            .clamp(0, sidebar_last_index(&shown) as i32)
    });
    inject_browser_projection(ui, view, query);
}

/// 左栏**统一浏览器**的条目注入：唯一事实源 = [`crate::bridge::browser_projection`]，
pub(super) fn inject_browser_projection(ui: &MainWindow, view: &ViewState, query: &str) {
    let projection = crate::bridge::browser_projection(view, query);
    let active_tag = ui.get_browser_active_tag();
    let rows: Vec<BrowserItemData> = projection
        .rows
        .iter()
        .filter(|row| {
            active_tag.is_empty() || active_tag.as_str() == "all" || row.tag == active_tag.as_str()
        })
        .map(|row| BrowserItemData {
            name: row.name.as_str().into(),
            desc: row.desc.as_str().into(),
            tag: row.tag.as_str().into(),
            format: row.format.as_str().into(),
        })
        .collect();
    if !update_model_in_place(&ui.get_browser_items(), &rows, |c, v| c == v, Clone::clone) {
        ui.set_browser_items(ModelRc::new(VecModel::from(rows)));
    }
    set_val_if_changed(
        ui.get_browser_count_all(),
        projection.rows.len() as i32,
        |v| ui.set_browser_count_all(v),
    );
    set_val_if_changed(
        ui.get_browser_count_instrument(),
        projection.counts[0] as i32,
        |v| ui.set_browser_count_instrument(v),
    );
    set_val_if_changed(
        ui.get_browser_count_effect(),
        projection.counts[1] as i32,
        |v| ui.set_browser_count_effect(v),
    );
    set_val_if_changed(
        ui.get_browser_count_sample(),
        projection.counts[2] as i32,
        |v| ui.set_browser_count_sample(v),
    );
    set_val_if_changed(
        ui.get_browser_count_preset(),
        projection.counts[3] as i32,
        |v| ui.set_browser_count_preset(v),
    );
    set_str_if_changed(ui.get_browser_empty_all(), &projection.empty_all, |v| {
        ui.set_browser_empty_all(v)
    });
    set_str_if_changed(
        ui.get_browser_empty_instrument(),
        &projection.empty_instrument,
        |v| ui.set_browser_empty_instrument(v),
    );
    set_str_if_changed(
        ui.get_browser_empty_effect(),
        &projection.empty_effect,
        |v| ui.set_browser_empty_effect(v),
    );
    set_str_if_changed(
        ui.get_browser_empty_sample(),
        &projection.empty_sample,
        |v| ui.set_browser_empty_sample(v),
    );
    set_str_if_changed(
        ui.get_browser_empty_preset(),
        &projection.empty_preset,
        |v| ui.set_browser_empty_preset(v),
    );
}

/// 开始成功的那一句（ Started 的上屏文案；结构化结果 [`crate::engine_host::AuditionOutcome::Started`] 的转写）。
pub const AUDITION_TOAST_STARTED: &str = "A/B 盲听开始：主线 vs 提案分支（等功率瞬切在下一拍对齐）";
/// 结束回主线的那一句（`Stopped` 的上屏文案）。
pub const AUDITION_TOAST_STOPPED: &str = "盲听结束，已回主线";
/// 设备腿接管中 / 没有引擎时的不可用声明（`Unavailable` 的上屏文案；另一分片的登记见
pub const AUDITION_TOAST_UNAVAILABLE: &str = "A/B 盲听暂不可用：设备腿接管音频中";

/// 幂等提示①：`[` 按在已经"没有盲听"的时候。
pub const AUDITION_TOAST_ALREADY_MAIN: &str = "已在试听主线：按 ] 进入 A/B 盲听";
/// 幂等提示②：`]` 按在已经"在盲听里"的时候（不重排切换帧）。
pub const AUDITION_TOAST_ALREADY_PROPOSAL: &str = "已在 A/B 盲听：提案侧在下一拍交叉淡化后进来";

thread_local! {
    /// ⭐ T-FIX-287：**上次保存那一刻**的工程副本（Logic Compare 口径的参考侧）。
    pub(super) static SAVED_PROJECT_SNAPSHOT: RefCell<
        Option<std::sync::Arc<yeban_model::project::YebanProjectV1>>,
    > =
        const { RefCell::new(None) };
}

/// 记下"上次保存/打开时"的工程快照（T-FIX-287）。
/// T-FIX-2019839：移动语义收 `Arc`，登记不再整份克隆工程。
pub fn remember_saved_project(project: std::sync::Arc<yeban_model::project::YebanProjectV1>) {
    SAVED_PROJECT_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(project));
}

/// 读回保存点副本（判据与 [`default_proposal_for`] 共用；⛔ 不就地改）。
#[must_use]
pub fn saved_project_snapshot() -> Option<std::sync::Arc<yeban_model::project::YebanProjectV1>> {
    SAVED_PROJECT_SNAPSHOT.with(|slot| slot.borrow().clone())
}

/// 丢掉保存点副本（换工程但**没有**新保存点时用；空工程 / 新建未存）。
pub fn forget_saved_project() {
    SAVED_PROJECT_SNAPSHOT.with(|slot| *slot.borrow_mut() = None);
}

/// 默认提案来源的判定结果（T-FIX-287；**纯**结构，⛔ 不碰引擎/界面）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultProposal {
    /// 主线与保存点**有差异** ⇒ 保存点就是提案分支。
    Ready,
    /// 还没有保存点（从未保存 / 新工程）⇒ 出声，⛔ 不静默开始。
    NoSavedState,
    /// 与保存点**无差异** ⇒ Logic 口径的 Compare 不可用，出声说明。
    SameAsSaved,
}

/// 判定默认提案来源（T-FIX-287，纯函数 ⇒ 可单测）。
#[must_use]
pub fn default_proposal_for(main: &yeban_model::project::YebanProjectV1) -> DefaultProposal {
    let saved = some_or_return!(saved_project_snapshot(), DefaultProposal::NoSavedState);
    if *main == *saved {
        DefaultProposal::SameAsSaved
    } else {
        DefaultProposal::Ready
    }
}

/// 把盲听结果转写成气泡（**唯一**的转写点；`reason` 非空 = 错误色）。
pub(super) fn apply_audition_toast(ui: &MainWindow, message: &str, reason: Option<&str>) {
    let message = match reason {
        Some(reason) => format!("{message}：{reason}"),
        None => message.to_owned(),
    };
    crate::toast::notify(ui, message, reason.is_some());
    ui.set_show_floating_toast(true);
}

/// 盲听回调的**本体**（[`wire_audition_toggle`] 的注册者闭包逐字走它；判据也从这里对账）。
/// 盲听两段工程的**唯一解析点**：成功给 `(主线, 提案, 提案标题)`；失败已经弹过气泡。
fn resolve_audition_projects(
    ui: &MainWindow,
    source: &crate::proposals::ProposalSource,
) -> Option<(
    yeban_model::project::YebanProjectV1,
    yeban_model::project::YebanProjectV1,
    String,
)> {
    let selected = ui.get_musical_pr_selected_id().to_string();
    match source.audition_branch(&selected) {
        crate::proposals::AuditionBranchSource::Ready {
            main,
            proposal,
            title,
        } => Some((*main, *proposal, title)),
        crate::proposals::AuditionBranchSource::Empty => {
            let Some(main) = source.current_project() else {
                apply_audition_toast(
                    ui,
                    &crate::tr!("暂无 AI 提案：打开提案抽屉点选一条，再按 ] 试听"),
                    None,
                );
                return None;
            };
            match default_proposal_for(&main) {
                DefaultProposal::Ready => {}
                DefaultProposal::SameAsSaved => {
                    apply_audition_toast(
                        ui,
                        &crate::tr!("与上次保存无差异，没有可试听的内容"),
                        None,
                    );
                    return None;
                }
                DefaultProposal::NoSavedState => {
                    apply_audition_toast(
                        ui,
                        &crate::tr!("还没有保存点：先保存工程，再按 [ 或 ] 做 A/B 对比"),
                        None,
                    );
                    return None;
                }
            }
            let Some(saved) = saved_project_snapshot() else {
                apply_audition_toast(
                    ui,
                    &crate::tr!("还没有保存点：先保存工程，再按 [ 或 ] 做 A/B 对比"),
                    None,
                );
                return None;
            };
            Some((main, (*saved).clone(), crate::tr!("上次保存的工程")))
        }
        crate::proposals::AuditionBranchSource::Fault(reason) => {
            apply_audition_toast(
                ui,
                &crate::tr!("暂无 AI 提案：打开提案抽屉点选一条，再按 ] 试听"),
                Some(&reason),
            );
            None
        }
    }
}

/// 盲听回调的**本体**（[`wire_audition_toggle`] 的注册者闭包逐字走它；判据也从这里对账）。
pub(super) fn audition_toggle_for(
    ui: &MainWindow,
    engine: &Rc<RefCell<EngineHost>>,
    source: &crate::proposals::ProposalSource,
) -> bool {
    let Some((main, proposal, title)) = resolve_audition_projects(ui, source) else {
        return false;
    };
    let Ok(mut engine) = engine.try_borrow_mut() else {
        eprintln!("[yeban-app] 忽略盲听键：引擎正被同一线程借用（重入）⇒ 本次按键无效");
        return false;
    };
    let outcome = engine.toggle_audition(&main, &proposal);
    drop(engine);
    report_audition_toggle(ui, &outcome, &title)
}

/// 翻转结果 ⇒ 气泡 + 返回值（`toggle` 与方向性入口共用同一张人话表）。
fn report_audition_toggle(ui: &MainWindow, outcome: &AuditionOutcome, title: &str) -> bool {
    match outcome {
        AuditionOutcome::Started => {
            apply_audition_toast(
                ui,
                &crate::tr!("A/B 盲听开始：主线 vs 提案分支（等功率瞬切在下一拍对齐）"),
                Some(title),
            );
            true
        }
        AuditionOutcome::Stopped => {
            apply_audition_toast(ui, &crate::tr!("盲听结束，已回主线"), None);
            true
        }
        AuditionOutcome::Refused(mismatch) => {
            apply_audition_toast(
                ui,
                &crate::tr!("A/B 盲听被引擎拒绝"),
                Some(mismatch.as_str()),
            );
            false
        }
        AuditionOutcome::ProjectionError(reason) => {
            apply_audition_toast(ui, &crate::tr!("A/B 盲听投影失败"), Some(reason));

            false
        }
        AuditionOutcome::Unavailable => {
            apply_audition_toast(ui, &crate::tr!("A/B 盲听暂不可用：设备腿接管音频中"), None);
            false
        }
    }
}

/// ⭐ **方向性盲听键的落点**（T-FIX-2016519，裁决 3591 F-02）：
/// `[` 恒听主线、`]` 恒听提案侧；重复按同一键幂等（不重排切换帧、不开第二次盲听）。
pub(super) fn audition_switch_for(
    ui: &MainWindow,
    engine: &Rc<RefCell<EngineHost>>,
    source: &crate::proposals::ProposalSource,
    target: crate::engine_host::AuditionTarget,
) -> bool {
    use crate::engine_host::{AuditionSwitchOutcome, AuditionTarget};
    match target {
        AuditionTarget::Main => {
            let Ok(mut engine) = engine.try_borrow_mut() else {
                eprintln!("[yeban-app] 忽略盲听键：引擎正被同一线程借用（重入）⇒ 本次按键无效");
                return false;
            };
            let outcome = engine.switch_audition_to(AuditionTarget::Main, None, None);
            report_audition_switch(ui, outcome, None)
        }
        AuditionTarget::Proposal => {
            let running = engine
                .try_borrow()
                .map(|engine| engine.is_auditioning())
                .unwrap_or(true);
            if running {
                return report_audition_switch(ui, AuditionSwitchOutcome::AlreadyProposal, None);
            }
            let Some((main, proposal, title)) = resolve_audition_projects(ui, source) else {
                return false;
            };
            let Ok(mut engine) = engine.try_borrow_mut() else {
                eprintln!("[yeban-app] 忽略盲听键：引擎正被同一线程借用（重入）⇒ 本次按键无效");
                return false;
            };
            let outcome =
                engine.switch_audition_to(AuditionTarget::Proposal, Some(&main), Some(&proposal));
            drop(engine);
            report_audition_switch(ui, outcome, Some(&title))
        }
    }
}

/// 方向性入口的结果 ⇒ 气泡 + 返回值（幂等两态单独出人话，不谎报"开始了"）。
fn report_audition_switch(
    ui: &MainWindow,
    outcome: crate::engine_host::AuditionSwitchOutcome,
    title: Option<&str>,
) -> bool {
    use crate::engine_host::AuditionSwitchOutcome;
    match outcome {
        AuditionSwitchOutcome::Started => {
            apply_audition_toast(ui, AUDITION_TOAST_STARTED, title);
            true
        }
        AuditionSwitchOutcome::Stopped => {
            apply_audition_toast(ui, AUDITION_TOAST_STOPPED, None);
            true
        }
        AuditionSwitchOutcome::AlreadyMain => {
            apply_audition_toast(ui, AUDITION_TOAST_ALREADY_MAIN, None);
            true
        }
        AuditionSwitchOutcome::AlreadyProposal => {
            apply_audition_toast(ui, AUDITION_TOAST_ALREADY_PROPOSAL, None);
            true
        }
        AuditionSwitchOutcome::Refused(mismatch) => {
            apply_audition_toast(ui, "A/B 盲听被引擎拒绝", Some(mismatch.as_str()));
            false
        }
        AuditionSwitchOutcome::ProjectionError(reason) => {
            apply_audition_toast(ui, "A/B 盲听投影失败", Some(&reason));
            false
        }
        AuditionSwitchOutcome::Unavailable => {
            apply_audition_toast(ui, AUDITION_TOAST_UNAVAILABLE, None);
            false
        }
    }
}

/// ⭐ 盲听键的**唯一**接线（T-FIX-259）：把 app.slint 的 `audition-toggle` 回调接到
pub fn wire_audition_toggle(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    source: crate::proposals::ProposalSource,
) {
    let weak = slint::ComponentHandle::as_weak(ui);
    ui.on_audition_toggle({
        let engine = Rc::clone(&engine);
        let source = source.clone();
        let weak = weak.clone();
        move || {
            let ui = upgrade_ui!(weak, false);
            audition_toggle_for(&ui, &engine, &source)
        }
    });
    // ⭐ 方向性键 `[` / `]`（T-FIX-2016519）：`0` = 主线、其余 = 提案侧。
    ui.on_audition_select(move |target| {
        let ui = upgrade_ui!(weak, false);
        let target = if target == 0 {
            crate::engine_host::AuditionTarget::Main
        } else {
            crate::engine_host::AuditionTarget::Proposal
        };
        audition_switch_for(&ui, &engine, &source, target)
    });
}

thread_local! {
    /// 最近一次注入抽屉的数据来源（仅 UI 线程）：语言切换时据此按新语言重渲染
    /// 宿主侧本地化标题与指导语（不触碰领域状态）。
    static PROPOSAL_DRAWER_SOURCE: std::cell::RefCell<Option<crate::proposals::ProposalSource>> =
        const { std::cell::RefCell::new(None) };
}

/// 语言切换后按新语言重注入已打开的 Musical PR 抽屉（关闭时打开路径自会重读）。
pub(super) fn refresh_proposal_drawer_language(ui: &MainWindow) {
    let Some(source) = PROPOSAL_DRAWER_SOURCE.with(|slot| slot.borrow().clone()) else {
        return;
    };
    let selected = ui.get_musical_pr_selected_id().to_string();
    apply_proposal_drawer(
        ui,
        &source,
        DrawerIntent {
            select: if selected.is_empty() {
                None
            } else {
                Some(selected.as_str())
            },
            refusal: None,
        },
    );
}

/// AI 提案抽屉：**四个回调的唯一注册者** ＋ **数据面的唯一写者**。
pub fn wire_proposal_drawer(ui: &MainWindow, source: crate::proposals::ProposalSource) {
    apply_proposal_drawer(ui, &source, DrawerIntent::default());
    let weak = ui.as_weak();

    ui.on_toggle_ai_drawer({
        let source = source.clone();
        let weak = weak.clone();
        move || {
            let ui = upgrade_ui!(weak);
            let opening = !ui.get_ai_drawer_open();
            if opening {
                // 打开旧 AI 提案小抽屉前现读权威 pending 清单：MCP 刚建提案时
                // 事件循环里的修订回调可能尚未执行，不得展示陈旧 0。
                apply_proposal_drawer(&ui, &source, DrawerIntent::default());
            }
            ui.set_ai_drawer_open(opening);
        }
    });

    ui.on_open_musical_pr({
        let source = source.clone();
        let weak = weak.clone();
        move || {
            let ui = upgrade_ui!(weak);
            apply_proposal_drawer(&ui, &source, DrawerIntent::default());
            ui.set_musical_pr_open(true);
        }
    });

    ui.on_select_ai_proposal({
        let source = source.clone();
        let weak = weak.clone();
        move |id| {
            let ui = upgrade_ui!(weak);
            apply_proposal_drawer(
                &ui,
                &source,
                DrawerIntent {
                    select: Some(id.as_str()),
                    ..DrawerIntent::default()
                },
            );
        }
    });

    ui.on_accept_ai_proposal({
        let source = source.clone();
        let weak = weak.clone();
        move || {
            let ui = upgrade_ui!(weak);
            resolve_proposal(
                &ui,
                &source,
                crate::proposals::ProposalDecision::Merge {
                    id: ui.get_musical_pr_selected_id().to_string(),
                },
            );
        }
    });

    ui.on_reject_ai_proposal(move || {
        let ui = upgrade_ui!(weak);
        resolve_proposal(
            &ui,
            &source,
            crate::proposals::ProposalDecision::Reject {
                id: ui.get_musical_pr_selected_id().to_string(),
            },
        );
    });
}

/// 抽屉「采纳 / 放弃」的**唯一**落地（按钮回调与 `Shift+Enter` 共用同一条）。
pub(super) fn resolve_proposal(
    ui: &MainWindow,
    source: &crate::proposals::ProposalSource,
    decision: crate::proposals::ProposalDecision,
) {
    match source.resolve(&decision) {
        Ok(()) => {
            apply_proposal_drawer(ui, source, DrawerIntent::default());
            // T-FIX-2021184：处置已保存提案（拒绝/采纳）改变提案段 ⇒ 工程变脏，
            // 状态栏必须当场按账本刷新；只刷抽屉会停在「已保存」假成功，
            // 直到下一次编辑/撤销才翻正。
            // T-FIX-2020794：采纳 setParam 等提案后主线文档已变；必须与
            // undo/redo 共用同一全量重投影路径，立即刷新设备卡参数控件
            // （旋钮数值/读数）及状态栏，不能只刷保存状态、等用户手动
            // Ctrl+Z→Ctrl+Shift+Z 才重画。
            #[cfg(feature = "in-process-mcp")]
            if let Some(authority) = source.authority() {
                let port = crate::undo::UndoPort::from_authority(authority.clone());
                super::roll_editing::refresh_undo_window(ui, &port, true);
            }
        }
        Err(message) => {
            apply_proposal_drawer(
                ui,
                source,
                DrawerIntent {
                    refusal: Some(message.as_str()),
                    ..DrawerIntent::default()
                },
            );
        }
    }
}

/// 一次重注入的**来意**（[`apply_proposal_drawer`] 的第三个参数）。
#[derive(Clone, Copy, Default)]
pub struct DrawerIntent<'a> {
    /// 用户刚点选的那一行的 `proposalId`；`None` = 不改，沿用窗口属性里已有的那一条。
    pub select: Option<&'a str>,
    /// 权威刚刚**逐字**拒绝的话；`None` = 没有刚发生的拒绝（任何常规重注入都会清掉上一句）。
    pub refusal: Option<&'a str>,
}

/// 抽屉数据面的**唯一**注入点（幂等：同一个来源 + 同一个选中重复调用得到同一个界面）。
pub fn apply_proposal_drawer(
    ui: &MainWindow,
    source: &crate::proposals::ProposalSource,
    intent: DrawerIntent<'_>,
) {
    PROPOSAL_DRAWER_SOURCE.with(|slot| *slot.borrow_mut() = Some(source.clone()));
    let current = ui.get_musical_pr_selected_id();
    let values = crate::proposals::drawer_values(
        &source.rows(),
        source.has_source(),
        intent.select.unwrap_or(current.as_str()),
        intent.refusal,
    );
    ui.set_musical_pr_proposal_count(values.count);
    super::project_io::set_pending_proposal_count(ui, values.count);
    ui.set_musical_pr_proposal_ids(strings(&values.ids));
    ui.set_musical_pr_proposal_kinds(strings(&values.kinds));
    ui.set_musical_pr_proposal_titles(strings(&values.titles));
    ui.set_musical_pr_proposal_op_counts(integers(&values.op_counts));
    ui.set_musical_pr_selected_id(SharedString::from(values.selected.as_str()));
    ui.set_musical_pr_empty_reason(SharedString::from(values.empty_reason.as_str()));
    ui.set_musical_pr_resolve_available(values.resolve_available);
    ui.set_musical_pr_resolve_reason(SharedString::from(values.resolve_reason.as_str()));
}

/// ⭐ 框选命中判定（line/blank-drag-selection，纯函数 ⇒ 可单测）：橡皮筋矩形
#[must_use]
pub fn clip_marquee_hits(view: &ViewState, x1: f32, y1: f32, x2: f32, y2: f32) -> Vec<String> {
    let (rx0, rx1) = (x1.min(x2), x1.max(x2));
    let (ry0, ry1) = (y1.min(y2), y1.max(y2));
    view.clips
        .iter()
        .filter(|clip| {
            let Some(track) = view.tracks.get(clip.track_index) else {
                return false;
            };
            let bx0 = clip.x.max(0.0);
            let bx1 = bx0 + clip.width.max(12.0);
            let by0 = track.y + 4.0;
            let by1 = by0 + (track.height - 8.0).max(52.0);
            bx0 < rx1 && rx0 < bx1 && by0 < ry1 && ry0 < by1
        })
        .map(|clip| clip.placement_id.clone())
        .collect()
}

/// 按界面上的选区集重算 `timeline-block-selected` 与 `timeline-block-primary`
pub fn refresh_timeline_block_selected(ui: &MainWindow) {
    use slint::Model as _;
    let selected_model = ui.get_selected_clip_ulids();
    let selected_count = selected_model.row_count();
    let primary = ui.get_selected_clip_ulid();
    let primary_str = primary.as_str();
    let blocks = ui.get_timeline_blocks();
    let block_count = blocks.row_count();
    let cur_sel = ui.get_timeline_block_selected();
    let cur_pri = ui.get_timeline_block_primary();

    if selected_count == 0 && primary_str.is_empty() {
        // T-FIX-2017774：长度变化也走行级 insert/remove，不整份换模型。
        let cleared = vec![false; block_count];
        if !update_bool_model_in_place(&cur_sel, &cleared) {
            ui.set_timeline_block_selected(ModelRc::new(VecModel::from(cleared.clone())));
        }
        if !update_bool_model_in_place(&cur_pri, &cleared) {
            ui.set_timeline_block_primary(ModelRc::new(VecModel::from(cleared)));
        }
        return;
    }

    let sel_vec = cur_sel
        .as_any()
        .downcast_ref::<VecModel<bool>>()
        .filter(|vec| vec.row_count() == block_count);
    let pri_vec = cur_pri
        .as_any()
        .downcast_ref::<VecModel<bool>>()
        .filter(|vec| vec.row_count() == block_count);

    enum SelectedMatcher {
        Empty,
        Single(slint::SharedString),
        Small(Vec<slint::SharedString>),
        Set(std::collections::HashSet<slint::SharedString>),
    }
    impl SelectedMatcher {
        fn contains(&self, id: &slint::SharedString) -> bool {
            match self {
                Self::Empty => false,
                Self::Single(only) => only.as_str() == id.as_str(),
                Self::Small(list) => list
                    .iter()
                    .any(|candidate| candidate.as_str() == id.as_str()),
                Self::Set(set) => set.contains(id),
            }
        }
    }

    let matcher = if selected_count == 0 {
        SelectedMatcher::Empty
    } else if selected_count == 1 {
        selected_model
            .row_data(0)
            .map_or(SelectedMatcher::Empty, SelectedMatcher::Single)
    } else if selected_count > 16 {
        SelectedMatcher::Set(selected_model.iter().collect())
    } else {
        SelectedMatcher::Small(selected_model.iter().collect())
    };

    if let (Some(sel_vec), Some(pri_vec)) = (sel_vec, pri_vec) {
        for (i, block) in blocks.iter().enumerate() {
            let next_sel = matcher.contains(&block.clip_ulid);
            if sel_vec.row_data(i) != Some(next_sel) {
                sel_vec.set_row_data(i, next_sel);
            }
            let next_pri = !primary_str.is_empty() && block.clip_ulid.as_str() == primary_str;
            if pri_vec.row_data(i) != Some(next_pri) {
                pri_vec.set_row_data(i, next_pri);
            }
        }
        return;
    }

    let mut flags = Vec::with_capacity(block_count);
    let mut primary_flags = Vec::with_capacity(block_count);
    for block in blocks.iter() {
        flags.push(matcher.contains(&block.clip_ulid));
        primary_flags.push(!primary_str.is_empty() && block.clip_ulid.as_str() == primary_str);
    }
    write_slice_if_changed(cur_sel, &flags, |model| {
        ui.set_timeline_block_selected(model)
    });
    write_slice_if_changed(cur_pri, &primary_flags, |model| {
        ui.set_timeline_block_primary(model)
    });
}

/// T-FIX-765：卷帘作用域切换时**清空音符选区**。
pub(super) fn clear_note_selection_for_scope_change(ui: &MainWindow) {
    let empty: Vec<slint::SharedString> = Vec::new();
    ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(empty)));
    ui.set_selected_note_count(0);
}

/// ⭐ 剪辑选区的**唯一写者**（line/blank-drag-selection）：单击与框选两条臂
pub fn apply_clip_selection(ui: &MainWindow, selected: &[String], primary: &str) {
    apply_clip_selection_with_region(ui, selected, primary, None);
}

/// T-FIX-1054：与 [`apply_clip_selection`] 同源，但**同时重算 REGION 检查器卡片**。
pub fn apply_clip_selection_with_region(
    ui: &MainWindow,
    selected: &[String],
    primary: &str,
    project: Option<&yeban_model::YebanProjectV1>,
) {
    clear_selected_placement_cue(ui);
    ui.set_selected_clip_ulids(strings(selected));
    ui.set_selected_clip_ulid(primary.into());
    clear_note_selection_for_scope_change(ui);
    refresh_timeline_block_selected(ui);
    if let Some(project) = project {
        if !primary.is_empty()
            && let Some(owner_track) = project.tracks.iter().find_map(|(tid, track)| {
                track
                    .clips
                    .keys()
                    .any(|pid| pid.to_canonical_string() == primary)
                    .then_some(*tid)
            })
        {
            let owner_str = owner_track.to_canonical_string();
            if let Some(pos) = project.tracks.keys().position(|tid| *tid == owner_track) {
                ui.set_selected_track_id(owner_str.into());
                ui.set_selected_track_index((pos + 1) as i32);
            }
        }
        sync_selected_track_has_automation(ui, project);
        if primary.is_empty() {
            clear_region_card(ui);
        } else if selected.len() > 1 {
            fill_region_card_multi(ui, selected.len());
        } else {
            fill_region_card(ui, project, primary);
        }
        // T-FIX-2020755：片段选集落点即时刷新状态栏选区格（音符选区刚被
        // 清空，状态栏改报片段选区个数/跨度，不残留旧音符选区或「选区 无」）。
        publish_selection_status_from_project(ui, project, &[]);
        // 音频片段选集即切换「编辑器」页签到波形面；MIDI/空选集回钢琴卷帘。
        let _ = super::waveform_editor::sync_selection_editor(ui, project, primary);
    }
}

/// 各编辑臂的**统一读点**：框选 / 加选落下的 `selected-clip-ulids` 集；
pub(super) fn selected_clip_ulids_or_primary(ui: &MainWindow) -> Vec<String> {
    use slint::Model as _;
    let mut ids: Vec<String> = ui
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    if ids.is_empty() {
        let primary = ui.get_selected_clip_ulid();
        if !primary.is_empty() {
            ids.push(primary.to_string());
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// ⭐ **T-FIX-2005315**：从界面现读循环计划（`cycle-enabled` + `cycle-start/end-ticks`）。
#[must_use]
pub fn current_loop_plan(ui: &MainWindow) -> crate::engine_host::LoopPlan {
    let start = u64::try_from(ui.get_cycle_start_ticks()).unwrap_or(0);
    let end = u64::try_from(ui.get_cycle_end_ticks()).unwrap_or(0);
    crate::engine_host::LoopPlan {
        enabled: ui.get_cycle_enabled() && ui.get_is_looping(),
        start_tick: start,
        end_tick: end,
    }
}

/// 循环区间合法性（纯函数）：结束 tick 必须**严格**大于开始 tick.
#[must_use]
pub fn loop_range_is_valid(start: u64, end: u64) -> bool {
    end > start
}

/// T-FIX-2006392：循环带拖动的端点身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CycleRangeEdge {
    Start,
    End,
}

pub(super) fn cycle_range_edge(raw: &str) -> Option<CycleRangeEdge> {
    match raw {
        "start" => Some(CycleRangeEdge::Start),
        "end" => Some(CycleRangeEdge::End),
        _ => None,
    }
}

/// 循环带拖动的一次手势现场：只记按下时的端点与指针，不在视图里存 tick 草稿。
#[derive(Clone, Copy, Debug)]
pub(super) struct CycleRangeDrag {
    pub(super) edge: CycleRangeEdge,
    pub(super) origin_x: f32,
    pub(super) origin_start: u64,
    pub(super) origin_end: u64,
    pub(super) span: u64,
    pub(super) warned_clamp: bool,
}

/// 像素位移 ⇒ tick 位移（纯函数）。非有限值按 0 处理；饱和到 `i64` 范围，
#[must_use]
pub(super) fn cycle_drag_delta_ticks(delta_px: f32, ticks_per_pixel: u64) -> i64 {
    if !delta_px.is_finite() {
        return 0;
    }
    let value = f64::from(delta_px) * (ticks_per_pixel.max(1) as f64);
    value.round() as i64
}

/// 按拖动的端点把 tick 移位并夹在合法区间内（纯函数）。
#[must_use]
pub(super) fn cycle_range_drag_ticks(
    origin_start: u64,
    origin_end: u64,
    edge: CycleRangeEdge,
    delta_ticks: i64,
    span: u64,
) -> (u64, u64, bool) {
    if !loop_range_is_valid(origin_start, origin_end) {
        return (origin_start, origin_end, false);
    }
    let delta = i128::from(delta_ticks);
    match edge {
        CycleRangeEdge::Start => {
            let max_start = origin_end.saturating_sub(1);
            let raw = i128::from(origin_start) + delta;
            let target = raw.clamp(0, i128::from(max_start)) as u64;
            (target, origin_end, i128::from(target) != raw)
        }
        CycleRangeEdge::End => {
            let min_end = origin_start.saturating_add(1);
            if min_end > span {
                return (origin_start, origin_end, false);
            }
            let raw = i128::from(origin_end) + delta;
            let target = raw.clamp(i128::from(min_end), i128::from(span)) as u64;
            (origin_start, target, i128::from(target) != raw)
        }
    }
}

/// 投影网格右缘；拍号图无效时返回 `None`（拖动不落一个假上限）。
pub(super) fn view_cycle_span(state: &ViewState) -> Option<u64> {
    if state.has_meter_changes {
        state
            .bar_grid
            .as_ref()
            .map(|grid| ruler_span_ticks_grid(state.bar_positions.len(), grid))
    } else {
        Some(ruler_span_ticks(
            state.bar_positions.len(),
            state.bar_length_ticks,
        ))
    }
}

/// 读数盒宽：12px 等宽字体单字符约 7.2px，按 8px 留余量，最小 48px
pub(super) fn cycle_range_readout_width(text: &str) -> f32 {
    (text.chars().count() as f32 * 8.0 + 12.0).max(48.0)
}

/// 把一组 tick 写进界面（起点/终点/开关/读数/读数宽一次完成；不碰工程）。
pub(super) fn apply_cycle_ticks(ui: &MainWindow, start: u64, end: u64) {
    ui.set_cycle_start_ticks(i32::try_from(start).unwrap_or(i32::MAX));
    ui.set_cycle_end_ticks(i32::try_from(end).unwrap_or(i32::MAX));
    ui.set_cycle_enabled(true);
    sync_aether_display(ui);
    let readout = format!("{start} - {end}");
    ui.set_cycle_range_readout_width(cycle_range_readout_width(&readout));
    ui.set_cycle_range_readout(readout.into());
}

/// cycle 区间随工程持久化（与界面镜像同源的一次提交）。
/// T-FIX-2020705：开关与区间同事务落盘，调用点须先把界面开关置到目标态。
pub(super) fn persist_cycle_range(
    ui: &MainWindow,
    port: Option<&UndoPort>,
    start: u64,
    end: u64,
    source: &str,
) {
    if let Some(port) = port
        && let Some(old) = port.with_project(|project| project.transport)
    {
        let mut new = old;
        new.cycle_start_tick = Some(start);
        new.cycle_end_tick = Some(end);
        new.cycle_enabled = ui.get_cycle_enabled();
        if new != old {
            commit_transport_config(ui, port, source, old, new);
        }
    }
}

/// 只翻循环开关时把开关落盘（T-FIX-2020705；区间不变）。
pub(super) fn persist_cycle_enabled(
    ui: &MainWindow,
    port: Option<&UndoPort>,
    enabled: bool,
    source: &str,
) {
    if let Some(port) = port
        && let Some(old) = port.with_project(|project| project.transport)
        && old.cycle_enabled != enabled
    {
        let mut new = old;
        new.cycle_enabled = enabled;
        commit_transport_config(ui, port, source, old, new);
    }
}

/// 零 `ViewState` 重建计算选中剪辑摆放的 tick 跨度（与 `ViewState::clip_selection_tick_span()` 逐字一致）。
fn project_clip_selection_tick_span(
    project: &yeban_model::YebanProjectV1,
    selected_placement_ids: &[String],
) -> Option<(u64, u64)> {
    if selected_placement_ids.is_empty() {
        return None;
    }
    let wanted: std::collections::HashSet<yeban_model::EntityId> = selected_placement_ids
        .iter()
        .filter_map(|id| id.parse::<yeban_model::EntityId>().ok())
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let mut span: Option<(u64, u64)> = None;
    for track in project.tracks.values() {
        if wanted.len() * 4 < track.clips.len() {
            for &pid in &wanted {
                if let Some(placement) = track.clips.get(&pid) {
                    let s = placement.start_tick;
                    let e = s.saturating_add(placement.duration_ticks);
                    span = Some(match span {
                        None => (s, e),
                        Some((lo, hi)) => (lo.min(s), hi.max(e)),
                    });
                }
            }
        } else {
            for (&pid, placement) in &track.clips {
                if !wanted.contains(&pid) {
                    continue;
                }
                let s = placement.start_tick;
                let e = s.saturating_add(placement.duration_ticks);
                span = Some(match span {
                    None => (s, e),
                    Some((lo, hi)) => (lo.min(s), hi.max(e)),
                });
            }
        }
    }
    span
}

/// 「按选区设循环」的落点：把选中剪辑的 tick 跨度写进 `cycle-start/end-ticks`。
pub(super) fn apply_loop_range_from_selection(
    ui: &MainWindow,
    fallback_view: &ViewState,
    port: Option<&UndoPort>,
) {
    use slint::Model as _;
    let selected: Vec<String> = ui
        .get_selected_clip_ulids()
        .iter()
        .map(|id| id.to_string())
        .collect();
    let span = port
        .and_then(|p| {
            p.with_project(|project| project_clip_selection_tick_span(project, &selected))
        })
        .unwrap_or_else(|| fallback_view.clip_selection_tick_span(&selected));
    let Some((start, end)) = span else {
        report_notice(
            ui,
            &crate::tr!("未选中任何片段：请先在编曲区选中一个片段，再点「按选区设循环」。"),
            true,
        );
        return;
    };
    if !loop_range_is_valid(start, end) {
        report_notice(
            ui,
            &crate::trf!(
                "循环区间无效：结束 tick 必须大于开始 tick（{} - {}），请换一个片段再试。",
                start,
                end
            ),
            true,
        );
        return;
    }
    apply_cycle_ticks(ui, start, end);
    persist_cycle_range(ui, port, start, end, "set cycle range");
    report_notice(
        ui,
        &crate::trf!(
            "[循环区间] 已按选区设置循环区间：{} - {} ticks。",
            start,
            end
        ),
        false,
    );
}
/// 严格匹配 `^Marker (\d+)$` 的标签编号；其它标签返回 `None`。
fn marker_label_number(label: &str) -> Option<u64> {
    let digits = label.strip_prefix("Marker ")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// T-FIX-2016787：新标记默认名 `Marker N` 的单一命名口径。
///
/// N 取现存 `Marker <数字>` 后缀最大值与本会话已发高水位
/// `issued_high_water` 二者较大者 + 1；无此类标签且高水位为 0 时为 1；
/// 若该编号已被占用则顺延到未用编号。删除后不重名，也不复用已删名字
/// （含删掉最大号：高水位保证不回退）。
fn next_marker_label(existing_labels: &[&str], issued_high_water: u64) -> String {
    let mut next = existing_labels
        .iter()
        .filter_map(|label| marker_label_number(label))
        .max()
        .unwrap_or(0)
        .max(issued_high_water)
        .saturating_add(1);
    while existing_labels
        .iter()
        .any(|label| marker_label_number(label) == Some(next))
    {
        next = next.saturating_add(1);
    }
    format!("Marker {next}")
}

/// T-FIX-2020635：删除标记后，默认名 `Marker N` 按 tick 顺序重编号为
/// 连续 1..=k（自定义名不动）。返回 (id, old, new) 列表，调用方与删除
/// 同批提交；升序重命名保证每一步目标名已被删除/前一步腾出，不与模型
/// 重名校验冲突。返回重编号后的默认名个数（供高水位复位，新增不跳号）。
fn marker_renumber_plan(
    markers: &[yeban_model::PlaybackMarker],
    deleted_id: yeban_model::EntityId,
) -> (Vec<(yeban_model::EntityId, String, String)>, u64) {
    let mut defaults: Vec<&yeban_model::PlaybackMarker> = markers
        .iter()
        .filter(|m| m.id != deleted_id && marker_label_number(&m.label).is_some())
        .collect();
    defaults.sort_by_key(|m| (m.tick, m.id));
    let count = defaults.len() as u64;
    let plan = defaults
        .into_iter()
        .enumerate()
        .filter_map(|(index, marker)| {
            let new_label = format!("Marker {}", index + 1);
            (marker.label != new_label).then(|| (marker.id, marker.label.clone(), new_label))
        })
        .collect();
    (plan, count)
}

/// T-FIX-2021355：打开重命名编辑时按当时播放头解析目标标记身份
/// （播放头精确标记优先，否则播放头之前最近一颗），供提交时锁定
/// 使用。播放中播放头越过下一标记后提交，不得改到后一标记。
fn marker_rename_target_id(
    markers: &[yeban_model::PlaybackMarker],
    playhead_tick: u64,
) -> Option<yeban_model::EntityId> {
    markers
        .iter()
        .find(|marker| marker.tick == playhead_tick)
        .or_else(|| {
            markers
                .iter()
                .rev()
                .find(|marker| marker.tick <= playhead_tick)
        })
        .map(|marker| marker.id)
}

/// T-FIX-2021355：提交重命名时解析目标。`locked` 为打开编辑时锁定
/// 的身份（外层 `Some` 表示编辑经 UI 打开过，内层为当时目标，可能
/// 为空）：只认锁定标记，锁定目标已删或打开时无目标都返回 `None`
/// 响亮拒绝，绝不回退到提交时播放头附近的标记。外层 `None` 表示
/// 未经打开编辑直接提交（自动化直调回调），维持按播放头解析的
/// 停止态路径。
fn marker_rename_submit_id(
    markers: &[yeban_model::PlaybackMarker],
    locked: Option<Option<yeban_model::EntityId>>,
    playhead_tick: u64,
) -> Option<yeban_model::EntityId> {
    match locked {
        Some(locked_id) => locked_id.filter(|id| markers.iter().any(|marker| marker.id == *id)),
        None => marker_rename_target_id(markers, playhead_tick),
    }
}

/// T-FIX-2020875：播放标记改名草稿的字符数超限判定（输入框变更校验与
/// Ctrl+V 剪贴板预检共用）。按 Unicode 字符计，与模型/提交校验同口径。
fn marker_rename_overlong_chars(text: &str) -> Option<usize> {
    let count = text.chars().count();
    (count > yeban_model::ops::MARKER_LABEL_MAX_CHARS).then_some(count)
}

fn marker_rename_clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn report_marker_rename_too_long(ui: &MainWindow, chars: usize) {
    report_notice(
        ui,
        &crate::trf!(
            "标记名称过长（{} 字符，上限 {}），未改名。",
            chars,
            yeban_model::ops::MARKER_LABEL_MAX_CHARS
        ),
        true,
    );
}

#[cfg(test)]
mod placement_cue_gui_tests {
    use super::{
        next_placement_cue_number, placement_cue_add_target, placement_cue_location,
        placement_cue_rename_overlong_chars, placement_cue_target_id,
    };
    use yeban_model::{ClipPlacement, EntityId, Op, PlacementCue, TrackV3, YebanProjectV1};

    fn project_with_placements() -> (YebanProjectV1, EntityId, EntityId, EntityId) {
        let track_id = EntityId::new();
        let cued_id = EntityId::new();
        let free_id = EntityId::new();
        let mut track = TrackV3 {
            id: track_id,
            name: "Cue track".to_owned(),
            ..TrackV3::default()
        };
        track.clips.insert(
            cued_id,
            ClipPlacement {
                id: cued_id,
                clip_id: EntityId::new(),
                start_tick: 240,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        track.clips.insert(
            free_id,
            ClipPlacement {
                id: free_id,
                clip_id: EntityId::new(),
                start_tick: 2400,
                duration_ticks: 960,
                ..ClipPlacement::default()
            },
        );
        let mut project = YebanProjectV1::default();
        project.tracks.insert(track_id, track);
        project.placement_cues.insert(
            cued_id,
            PlacementCue {
                name: "Opening".to_owned(),
                number: "C-01".to_owned(),
                ..PlacementCue::default()
            },
        );
        (project, track_id, cued_id, free_id)
    }

    #[test]
    fn add_target_picks_nearest_free_placement_and_rejects_when_all_cued() {
        let (mut project, track_id, cued_id, free_id) = project_with_placements();
        assert_eq!(
            placement_cue_add_target(&project, 0),
            Some((track_id, free_id))
        );
        project.placement_cues.insert(
            free_id,
            PlacementCue {
                name: "Later".to_owned(),
                number: "C-02".to_owned(),
                ..PlacementCue::default()
            },
        );
        assert_eq!(placement_cue_add_target(&project, 0), None);
        assert!(placement_cue_target_id(&project, None, 100).is_none());
        assert_eq!(placement_cue_target_id(&project, None, 240), Some(cued_id));
        assert_eq!(
            placement_cue_target_id(&project, Some(cued_id), 0),
            Some(cued_id)
        );
    }

    #[test]
    fn next_number_continues_after_existing_c_serial_ignoring_case() {
        let (mut project, _, cued_id, free_id) = project_with_placements();
        assert_eq!(next_placement_cue_number(&project), "C-02");
        project.placement_cues.insert(
            free_id,
            PlacementCue {
                name: "Later".to_owned(),
                number: "c-04".to_owned(),
                ..PlacementCue::default()
            },
        );
        assert_eq!(next_placement_cue_number(&project), "C-05");
        project.placement_cues.remove(&cued_id);
        project.placement_cues.remove(&free_id);
        assert_eq!(next_placement_cue_number(&project), "C-01");
    }

    #[test]
    fn rename_limit_and_op_round_trip_write_placement_cue() {
        assert_eq!(placement_cue_rename_overlong_chars(&"名".repeat(200)), None);
        assert_eq!(
            placement_cue_rename_overlong_chars(&"名".repeat(201)),
            Some(201)
        );
        let (mut project, track_id, cued_id, _) = project_with_placements();
        let old = project.placement_cues.get(&cued_id).cloned().expect("cued");
        let mut new = old.clone();
        new.name = "Renamed".to_owned();
        let op = Op::SetClipPlacementCue {
            track_id,
            placement_id: cued_id,
            old_cue: Some(old),
            new_cue: Some(new),
        };
        op.apply(&mut project).expect("apply rename");
        assert_eq!(
            project
                .placement_cues
                .get(&cued_id)
                .map(|cue| cue.name.as_str()),
            Some("Renamed")
        );
        op.apply_inverse(&mut project).expect("undo rename");
        assert_eq!(
            project
                .placement_cues
                .get(&cued_id)
                .map(|cue| cue.name.as_str()),
            Some("Opening")
        );
        assert_eq!(
            placement_cue_location(&project, cued_id).map(|(_, start)| start),
            Some(240)
        );
        let delete = Op::SetClipPlacementCue {
            track_id,
            placement_id: cued_id,
            old_cue: project.placement_cues.get(&cued_id).cloned(),
            new_cue: None,
        };
        delete.apply(&mut project).expect("delete cue");
        assert!(!project.placement_cues.contains_key(&cued_id));
    }
}

#[cfg(test)]
mod marker_naming_tests {
    use super::next_marker_label;

    /// T-FIX-2020875：粘贴 4000/5000 字符草稿须被输入预检拦截，64 字符内
    /// （含多字节中文按字符计数）放行，保证超长文本不进入 TextInput 崩溃路径。
    #[test]
    fn marker_rename_paste_4000_and_5000_chars_rejected_with_limit() {
        for chars in [4000usize, 5000] {
            let pasted = "M".repeat(chars);
            assert_eq!(super::marker_rename_overlong_chars(&pasted), Some(chars));
        }
        let at_limit = "标记".repeat(32);
        assert_eq!(
            at_limit.chars().count(),
            yeban_model::ops::MARKER_LABEL_MAX_CHARS
        );
        assert_eq!(super::marker_rename_overlong_chars(&at_limit), None);
        let over = format!("{at_limit}标");
        assert_eq!(super::marker_rename_overlong_chars(&over), Some(65));
    }

    /// 加 3 颗、删其中 1 颗、再加 1 颗：现存 3 颗标签互不相同。
    #[test]
    fn marker_label_after_delete_does_not_collide() {
        let mut labels: Vec<String> = Vec::new();
        let mut issued = 0_u64;
        for _ in 0..3 {
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            let label = next_marker_label(&refs, issued);
            issued = issued.max(super::marker_label_number(&label).unwrap_or(0));
            labels.push(label);
        }
        assert_eq!(labels, ["Marker 1", "Marker 2", "Marker 3"]);
        labels.remove(0);
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let label = next_marker_label(&refs, issued);
        labels.push(label);
        let mut sorted = labels.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), labels.len(), "labels collide: {labels:?}");
    }

    /// 删掉最大号后新加不复用该号。
    #[test]
    fn marker_label_after_deleting_max_does_not_reuse_it() {
        let labels = ["Marker 1", "Marker 2"];
        // 本会话曾发出 Marker 3（已删），高水位为 3。
        assert_eq!(next_marker_label(&labels, 3), "Marker 4");
        // 无高水位时按现存最大值 + 1；无此类标签时为 1。
        assert_eq!(next_marker_label(&labels, 0), "Marker 3");
        assert_eq!(next_marker_label(&[], 0), "Marker 1");
        assert_eq!(next_marker_label(&["Intro", "Marker x"], 0), "Marker 1");
    }

    /// T-FIX-2020635：删中间默认名后按 tick 重编号连续，自定义名不动。
    #[test]
    fn marker_renumber_after_delete_is_contiguous() {
        use yeban_model::{EntityId, PlaybackMarker};
        let mk = |tick: u64, label: &str| PlaybackMarker {
            id: EntityId::new(),
            tick,
            label: label.to_owned(),
        };
        let markers = vec![
            mk(88, "Marker 1"),
            mk(288, "Marker 2"),
            mk(400, "Intro"),
            mk(555, "Marker 3"),
        ];
        let (plan, count) = super::marker_renumber_plan(&markers, markers[1].id);
        assert_eq!(count, 2);
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].0, markers[3].id);
        assert_eq!(plan[0].1, "Marker 3");
        assert_eq!(plan[0].2, "Marker 2");
        // 删第一个：其余依次前移。
        let (plan, count) = super::marker_renumber_plan(&markers, markers[0].id);
        assert_eq!(count, 2);
        assert_eq!(
            plan.iter()
                .map(|(_, _, new)| new.as_str())
                .collect::<Vec<_>>(),
            ["Marker 1", "Marker 2"]
        );
        // 删自定义名：默认名已连续则无重命名。
        let (plan, count) = super::marker_renumber_plan(&markers, markers[2].id);
        assert_eq!(count, 3);
        assert!(plan.is_empty());
    }

    /// T-FIX-2021355：播放中打开重命名后播放头越过下一标记，提交
    /// 仍只改打开时锁定的标记，不漂移到后一标记。
    #[test]
    fn marker_rename_submit_keeps_locked_target_across_next_marker() {
        use yeban_model::{EntityId, PlaybackMarker};
        let mk = |tick: u64, label: &str| PlaybackMarker {
            id: EntityId::new(),
            tick,
            label: label.to_owned(),
        };
        let markers = vec![mk(100, "Intro"), mk(500, "Chorus")];
        // 播放头在 Intro 之后、Chorus 之前打开编辑，锁定 Intro。
        let locked = super::marker_rename_target_id(&markers, 150);
        assert_eq!(locked, Some(markers[0].id));
        // 提交前播放头越过 Chorus（tick 600）：仍提交到 Intro。
        assert_eq!(
            super::marker_rename_submit_id(&markers, Some(locked), 600),
            Some(markers[0].id)
        );
        // 锁定目标在提交前被删：响亮拒绝（None），不改 Chorus。
        assert_eq!(
            super::marker_rename_submit_id(&markers[1..], Some(locked), 600),
            None
        );
        // 打开编辑时播放头之前无标记：提交时播放头已越过标记也
        // 不得凭空锁定后一标记。
        assert_eq!(super::marker_rename_target_id(&markers, 50), None);
        assert_eq!(
            super::marker_rename_submit_id(&markers, Some(None), 600),
            None
        );
    }

    /// T-FIX-2021355：停止态改名两条路径——经 UI 打开编辑锁定后
    /// 提交、以及未经打开直接提交按播放头解析——都命中同一标记。
    #[test]
    fn marker_rename_stopped_paths_hit_playhead_marker() {
        use yeban_model::{EntityId, PlaybackMarker};
        let mk = |tick: u64, label: &str| PlaybackMarker {
            id: EntityId::new(),
            tick,
            label: label.to_owned(),
        };
        let markers = vec![mk(100, "Intro"), mk(500, "Chorus")];
        // 停止在 Chorus 精确 tick 打开编辑并提交。
        let locked = super::marker_rename_target_id(&markers, 500);
        assert_eq!(locked, Some(markers[1].id));
        assert_eq!(
            super::marker_rename_submit_id(&markers, Some(locked), 500),
            Some(markers[1].id)
        );
        // 未经打开直接提交：按播放头解析，精确标记优先，其次
        // 播放头之前最近一颗；首颗之前无目标。
        assert_eq!(
            super::marker_rename_submit_id(&markers, None, 500),
            Some(markers[1].id)
        );
        assert_eq!(
            super::marker_rename_submit_id(&markers, None, 300),
            Some(markers[0].id)
        );
        assert_eq!(super::marker_rename_submit_id(&markers, None, 50), None);
    }
}

/// T-FIX-2017166：标记动作被模型拒绝时的九语回执。动作名与整句模板都走
/// `tr!`/`trf!` 词表（动作名复用既有词条），不再经 `report_rejected`
/// 的硬编码中文模板，避免非中文界面静默回退中文。
fn report_marker_rejected(ui: &MainWindow, action: String) {
    crate::etr!("[yeban-app] {} 提交被拒绝（工程未改）", action);
    report_notice(
        ui,
        &crate::trf!(
            "{}没有生效：这一步被模型拒绝了，工程没有变化。再试一次；如果仍然不行，说明这个操作当前不适用。",
            action
        ),
        true,
    );
}

/// T-FIX-2021354：同 tick 已有标记时点名冲突标记并给可操作指引，
/// 不再只报「被模型拒绝了」的泛化黑话（新增与移动共用）。
fn report_marker_tick_occupied(ui: &MainWindow, action: String, label: &str, tick: u64) {
    report_notice(
        ui,
        &crate::trf!(
            "{}未生效：此处已有标记「{}」（tick {}）。请换一个位置，或先重命名/删除已有标记。",
            action,
            label,
            tick
        ),
        true,
    );
}

/// T-FIX-2020659: 标记跳转后把目标 tick 横向显现（屏内不动；屏外带边距滚入）。
fn reveal_marker_tick(ui: &MainWindow, tick: u64) {
    let viewport_px = arrangement_viewport_px(ui);
    if !(viewport_px.is_finite() && viewport_px > 0.0) {
        return;
    }
    let tpp = roll_ticks_per_pixel(ui).max(1);
    let target_px = (tick as f64 / tpp as f64).min(f64::from(f32::MAX)) as f32;
    if let Some(target) = marker_reveal_scroll(
        target_px,
        ui.get_roll_scroll_x(),
        viewport_px,
        ui.get_arrangement_content_px(),
    ) {
        ui.set_roll_scroll_x(target);
    }
}

/// 标记跳转共用提交口：定位走带并把目标滚进视口。
fn commit_marker_jump(ui: &MainWindow, engine: &Rc<RefCell<EngineHost>>, tick: u64, source: &str) {
    commit_seek(ui, engine, tick, source);
    reveal_marker_tick(ui, tick);
}

const PLACEMENT_CUE_NAME_MAX_CHARS: usize = 200;

fn placement_cue_location(
    project: &YebanProjectV1,
    placement_id: EntityId,
) -> Option<(EntityId, u64)> {
    project.tracks.iter().find_map(|(track_id, track)| {
        track
            .clips
            .get(&placement_id)
            .map(|placement| (*track_id, placement.start_tick))
    })
}

/// 解析当前可编辑的 placement cue：优先标记列表点选（`selected`），
/// 否则按播放头精确 tick / 之前最近摆放起点定位。
fn placement_cue_target_id(
    project: &YebanProjectV1,
    selected: Option<EntityId>,
    playhead_tick: u64,
) -> Option<EntityId> {
    if let Some(id) = selected
        && project.placement_cues.contains_key(&id)
        && placement_cue_location(project, id).is_some()
    {
        return Some(id);
    }
    let mut best: Option<(u64, EntityId)> = None;
    for id in project.placement_cues.keys() {
        let Some((_, start)) = placement_cue_location(project, *id) else {
            continue;
        };
        if start <= playhead_tick && best.is_none_or(|(best_start, _)| start > best_start) {
            best = Some((start, *id));
        }
    }
    best.map(|(_, id)| id)
}

/// 新增 cue 的落点：离播放头最近的**尚无 cue** 的摆放；没有则响亮拒绝。
fn placement_cue_add_target(
    project: &YebanProjectV1,
    playhead_tick: u64,
) -> Option<(EntityId, EntityId)> {
    let mut best: Option<(u64, EntityId, EntityId)> = None;
    for (track_id, track) in &project.tracks {
        for (placement_id, placement) in &track.clips {
            if project.placement_cues.contains_key(placement_id) {
                continue;
            }
            let end = placement
                .start_tick
                .saturating_add(placement.duration_ticks);
            let distance = if playhead_tick < placement.start_tick {
                placement.start_tick - playhead_tick
            } else {
                playhead_tick.saturating_sub(end)
            };
            if best.is_none_or(|(best_distance, _, _)| distance < best_distance) {
                best = Some((distance, *track_id, *placement_id));
            }
        }
    }
    best.map(|(_, track_id, placement_id)| (track_id, placement_id))
}

fn next_placement_cue_number(project: &YebanProjectV1) -> String {
    let existing: std::collections::HashSet<String> = project
        .placement_cues
        .values()
        .filter_map(|cue| yeban_model::PlacementCue::number_uniqueness_key(&cue.number))
        .collect();
    let mut max_serial = 0_u64;
    for key in &existing {
        if let Some(rest) = key.strip_prefix("c-")
            && let Ok(n) = rest.parse::<u64>()
        {
            max_serial = max_serial.max(n);
        }
    }
    loop {
        max_serial += 1;
        let candidate = format!("C-{max_serial:02}");
        if !existing.contains(&candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
}

fn placement_cue_rename_overlong_chars(text: &str) -> Option<usize> {
    let count = text.chars().count();
    (count > PLACEMENT_CUE_NAME_MAX_CHARS).then_some(count)
}

/// T-FIX-2020935：placement cue 的 GUI 添加 / 重命名 / 删除入口。
fn wire_placement_cue_actions(
    ui: &MainWindow,
    undo_for_cue: Option<Rc<UndoPort>>,
    cue_selection: Rc<RefCell<Option<EntityId>>>,
) {
    let cue_add_undo = undo_for_cue.clone();
    ui.on_cue_add({
        let weak = ui.as_weak();
        let undo = cue_add_undo;
        let selection = Rc::clone(&cue_selection);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let result = port.with_project(|project| {
                let (track_id, placement_id) =
                    placement_cue_add_target(project, tick).ok_or("no_free_placement")?;
                let number = next_placement_cue_number(project);
                let serial = number
                    .strip_prefix("C-")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(1);
                let cue = yeban_model::PlacementCue {
                    name: format!("提示 {serial}"),
                    number: number.clone(),
                    notes: String::new(),
                    standby: false,
                };
                let op = yeban_model::Op::SetClipPlacementCue {
                    track_id,
                    placement_id,
                    old_cue: None,
                    new_cue: Some(cue),
                };
                Ok::<_, &'static str>((op, placement_id, number))
            });
            let Some(result) = result else { return };
            let Ok((op, placement_id, number)) = result else {
                report_notice(
                    &ui,
                    "没有可添加 Cue 的摆放：已有摆放均已带 Cue；请先添加或腾出未标记摆放。",
                    true,
                );
                return;
            };
            if port
                .commit_ops(now_ms(), "add placement cue", vec![op])
                .is_ok()
            {
                *selection.borrow_mut() = Some(placement_id);
                refresh_marker_list(&ui, port);
                refresh_undo_window(&ui, port, true);
                report_notice(&ui, &format!("已添加 Cue：{number}"), false);
            } else {
                report_notice(&ui, "添加 Cue 被模型拒绝，未写入。", true);
            }
        }
    });

    let cue_rename_lock: Rc<RefCell<Option<Option<EntityId>>>> = Rc::new(RefCell::new(None));
    let cue_rename_begin_undo = undo_for_cue.clone();
    ui.on_cue_rename_begin({
        let weak = ui.as_weak();
        let undo = cue_rename_begin_undo;
        let selection = Rc::clone(&cue_selection);
        let lock = Rc::clone(&cue_rename_lock);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let selected = *selection.borrow();
            let target = port
                .with_project(|project| placement_cue_target_id(project, selected, tick))
                .flatten();
            *lock.borrow_mut() = Some(target);
        }
    });
    ui.on_cue_rename_validate({
        let weak = ui.as_weak();
        move |draft: slint::SharedString| -> bool {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let Some(chars) = placement_cue_rename_overlong_chars(draft.as_str()) else {
                return true;
            };
            report_notice(
                &ui,
                &format!(
                    "Cue 名称过长（{chars} 字符，上限 {PLACEMENT_CUE_NAME_MAX_CHARS}），未改名。"
                ),
                true,
            );
            false
        }
    });
    ui.on_cue_rename_paste_check({
        let weak = ui.as_weak();
        move || -> bool {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let Some(text) = marker_rename_clipboard_text() else {
                return false;
            };
            let Some(chars) = placement_cue_rename_overlong_chars(&text) else {
                return false;
            };
            report_notice(
                &ui,
                &format!(
                    "Cue 名称过长（{chars} 字符，上限 {PLACEMENT_CUE_NAME_MAX_CHARS}），未改名。"
                ),
                true,
            );
            true
        }
    });
    let cue_rename_undo = undo_for_cue.clone();
    ui.on_cue_rename({
        let weak = ui.as_weak();
        let undo = cue_rename_undo;
        let selection = Rc::clone(&cue_selection);
        let lock = Rc::clone(&cue_rename_lock);
        move |new_name: slint::SharedString| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let locked = lock.borrow_mut().take();
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let selected = *selection.borrow();
            let resolved = match locked {
                Some(locked_id) => locked_id.filter(|id| {
                    port.with_project(|project| {
                        project.placement_cues.contains_key(id)
                            && placement_cue_location(project, *id).is_some()
                    })
                    .unwrap_or(false)
                }),
                None => port
                    .with_project(|project| {
                        placement_cue_target_id(project, selected, tick)
                    })
                    .flatten(),
            };
            let Some(cue_id) = resolved else {
                if matches!(locked, Some(Some(_))) {
                    report_notice(&ui, "要重命名的 Cue 已不存在，未改名。", true);
                } else {
                    report_notice(
                        &ui,
                        "未选中 Cue，且播放头位置及之前没有 Cue；请先在标记列表点选 Cue 行。",
                        true,
                    );
                }
                ui.invoke_focus_shortcut_layer();
                return;
            };
            let Some((track_id, old_cue)) = port
                .with_project(|project| {
                    let location = placement_cue_location(project, cue_id)?;
                    let cue = project.placement_cues.get(&cue_id)?.clone();
                    Some((location.0, cue))
                })
                .flatten()
            else {
                report_notice(&ui, "要重命名的 Cue 已不存在，未改名。", true);
                ui.invoke_focus_shortcut_layer();
                return;
            };
            let new_label = new_name.to_string();
            if new_label.trim().is_empty() {
                report_notice(&ui, "Cue 名称不能为空，未改名。", true);
                ui.invoke_focus_shortcut_layer();
                return;
            }
            if !yeban_model::display_name::has_visible_base(&new_label)
                || new_label
                    .chars()
                    .any(yeban_model::display_name::is_invisible_or_control)
            {
                report_notice(
                    &ui,
                    "Cue 名称须含可见文字，且不得含零宽或不可见字符，未改名。请改用可见文字。",
                    true,
                );
                ui.invoke_focus_shortcut_layer();
                return;
            }
            if let Some(chars) = placement_cue_rename_overlong_chars(&new_label) {
                report_notice(
                    &ui,
                    &format!(
                        "Cue 名称过长（{chars} 字符，上限 {PLACEMENT_CUE_NAME_MAX_CHARS}），未改名。"
                    ),
                    true,
                );
                ui.invoke_focus_shortcut_layer();
                return;
            }
            if new_label.trim() != new_label {
                report_notice(
                    &ui,
                    "Cue 名称首尾不能有空格，未改名。请删掉首尾空格后重试。",
                    true,
                );
                ui.invoke_focus_shortcut_layer();
                return;
            }
            if old_cue.name == new_label {
                ui.invoke_focus_shortcut_layer();
                return;
            }
            let mut new_cue = old_cue.clone();
            new_cue.name = new_label.clone();
            let op = yeban_model::Op::SetClipPlacementCue {
                track_id,
                placement_id: cue_id,
                old_cue: Some(old_cue.clone()),
                new_cue: Some(new_cue),
            };
            if port
                .commit_ops(now_ms(), "rename placement cue", vec![op])
                .is_ok()
            {
                refresh_marker_list(&ui, port);
                refresh_undo_window(&ui, port, true);
                report_notice(
                    &ui,
                    &format!(
                        "已重命名 Cue：{} → {}",
                        old_cue.name.trim(),
                        new_label.trim()
                    ),
                    false,
                );
            } else {
                report_notice(&ui, "重命名 Cue 被模型拒绝，未改名。", true);
            }
            ui.invoke_focus_shortcut_layer();
        }
    });

    let cue_delete_undo = undo_for_cue;
    ui.on_cue_delete({
        let weak = ui.as_weak();
        let undo = cue_delete_undo;
        let selection = Rc::clone(&cue_selection);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let selected = *selection.borrow();
            let Some((track_id, cue_id, old_cue)) = port
                .with_project(|project| {
                    let cue_id = placement_cue_target_id(project, selected, tick)?;
                    let (track_id, _) = placement_cue_location(project, cue_id)?;
                    let cue = project.placement_cues.get(&cue_id)?.clone();
                    Some((track_id, cue_id, cue))
                })
                .flatten()
            else {
                report_notice(
                    &ui,
                    "未选中 Cue，且播放头位置及之前没有 Cue；请先在标记列表点选 Cue 行。",
                    true,
                );
                return;
            };
            let label = if !old_cue.number.trim().is_empty() {
                old_cue.number.clone()
            } else if !old_cue.name.trim().is_empty() {
                old_cue.name.clone()
            } else {
                "未命名 Cue".to_owned()
            };
            let op = yeban_model::Op::SetClipPlacementCue {
                track_id,
                placement_id: cue_id,
                old_cue: Some(old_cue),
                new_cue: None,
            };
            if port
                .commit_ops(now_ms(), "delete placement cue", vec![op])
                .is_ok()
            {
                let mut guard = selection.borrow_mut();
                if *guard == Some(cue_id) {
                    *guard = None;
                }
                drop(guard);
                refresh_marker_list(&ui, port);
                refresh_undo_window(&ui, port, true);
                report_notice(&ui, &format!("已删除 Cue：{label}"), false);
            } else {
                report_notice(&ui, "删除 Cue 被模型拒绝，未写入。", true);
            }
        }
    });
}

/// T-FIX-2006665：播放标记动作的接线（添加 / 跳转 / 重命名 / 删除）。
pub fn wire_marker_actions(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    undo: Option<Rc<UndoPort>>,
) {
    if let Some(live) = undo.as_ref() {
        super::roll_editing::remember_active_undo_port(live);
    }
    let undo_for_marker = undo.clone();
    let marker_seek_engine = Rc::clone(&engine);
    // T-FIX-2016787：本会话已发出的 Marker 编号高水位。纯现存标签口径下
    // 删掉最大号后 max+1 会复用该号，故命名同时参考高水位，删除不复用。
    let marker_issued_high_water = Rc::new(Cell::new(0_u64));
    // T-FIX-2021355：重命名目标在打开编辑时锁定标记身份，提交只改
    // 该标记；播放中播放头越过下一标记不得漂移。外层 None 表示
    // 未经打开编辑直接提交，内层为打开时目标（可能为空）。
    let marker_rename_lock: Rc<RefCell<Option<Option<yeban_model::EntityId>>>> =
        Rc::new(RefCell::new(None));
    let cue_selection: Rc<RefCell<Option<yeban_model::EntityId>>> = Rc::new(RefCell::new(None));
    ui.on_marker_add({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let issued_high_water = Rc::clone(&marker_issued_high_water);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let tick = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            // T-FIX-2021354：同 tick 已有标记在提交前点名冲突标记
            // （模型层 PlaybackMarkerTickOccupied 同一校验兜底）。
            let occupied_label = port
                .with_project(|p| {
                    p.markers
                        .iter()
                        .find(|m| m.tick == tick)
                        .map(|m| m.label.clone())
                })
                .flatten();
            if let Some(existing_label) = occupied_label {
                report_marker_tick_occupied(&ui, crate::tr!("添加标记"), &existing_label, tick);
                return;
            }
            let label = port
                .with_project(|p| {
                    let labels: Vec<&str> = p.markers.iter().map(|m| m.label.as_str()).collect();
                    next_marker_label(&labels, issued_high_water.get())
                })
                .unwrap_or_else(|| "Marker".to_owned());
            if let Some(number) = marker_label_number(&label) {
                issued_high_water.set(issued_high_water.get().max(number));
            }
            let op = yeban_model::Op::AddPlaybackMarker {
                marker: yeban_model::PlaybackMarker {
                    id: yeban_model::EntityId::new(),
                    tick,
                    label,
                },
            };
            if port
                .commit_ops(now_ms(), "add playback marker", vec![op])
                .is_ok()
            {
                refresh_undo_window(&ui, port, true);
            } else {
                report_marker_rejected(&ui, crate::tr!("添加标记"));
            }
        }
    });
    ui.on_marker_jump_to({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let engine = Rc::clone(&marker_seek_engine);
        let selection = Rc::clone(&cue_selection);
        move |id| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            // T-FIX-2020535: cue 行跳到 placement start_tick 并从 cue 启动
            // 播放（舞台 cue 语义）；playback marker 维持只定位。
            let is_cue = id.as_str().starts_with(PLACEMENT_CUE_LIST_ID_PREFIX);
            *selection.borrow_mut() = if is_cue {
                id.as_str()
                    .strip_prefix(PLACEMENT_CUE_LIST_ID_PREFIX)
                    .and_then(|raw| raw.parse::<yeban_model::EntityId>().ok())
            } else {
                None
            };
            // T-FIX-2020997: 单击 cue 行建立 cue 选中态（高亮 + 回执），
            // Delete 只作用于该 cue；单击 playback marker 清除 cue 选中态。
            let selected_cue_label = if is_cue {
                port.with_project(|project| select_placement_cue(&ui, project, id.as_str()))
                    .flatten()
            } else {
                clear_selected_placement_cue(&ui);
                None
            };
            let Some(tick) = port
                .with_project(|project| {
                    if is_cue {
                        placement_cue_jump_tick(project, id.as_str())
                    } else {
                        id.as_str()
                            .parse::<yeban_model::EntityId>()
                            .ok()
                            .and_then(|target_id| {
                                project
                                    .markers
                                    .iter()
                                    .find(|marker| marker.id == target_id)
                                    .map(|marker| marker.tick)
                            })
                    }
                })
                .flatten()
            else {
                eprintln!("[yeban-app] 跳转标记：找不到 id={id} 的标记（工程已变？）");
                return;
            };
            commit_marker_jump(&ui, &engine, tick, "marker-jump-to");
            if let Some(label) = selected_cue_label {
                report_notice(
                    &ui,
                    &format!(
                        "已选中 placement cue「{label}」：按 Delete 删除该 cue（轨道与片段保留）。"
                    ),
                    false,
                );
            }
            if is_cue
                && !ui.get_is_recording()
                && let Ok(mut engine) = engine.try_borrow_mut()
                && engine.transport_ready()
                && !engine.gui_transport_frame().reading.state.is_running()
            {
                let reading = engine.play_nonblocking();
                let dispatch = engine.last_transport_dispatch();
                drop(engine);
                apply_transport(&ui, reading);
                report_transport_dispatch(&ui, dispatch);
            }
        }
    });
    ui.on_marker_jump_next({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let engine = Rc::clone(&marker_seek_engine);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let from = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let target = port
                .with_project(|p| marker_or_cue_jump_tick(p, from, true))
                .flatten();
            if let Some(tick) = target {
                commit_marker_jump(&ui, &engine, tick, "marker-jump-next");
            }
        }
    });
    ui.on_marker_jump_prev({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let engine = Rc::clone(&marker_seek_engine);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let from = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let target = port
                .with_project(|p| marker_or_cue_jump_tick(p, from, false))
                .flatten();
            if let Some(tick) = target {
                commit_marker_jump(&ui, &engine, tick, "marker-jump-prev");
            }
        }
    });
    ui.on_marker_rename_begin({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let rename_lock = Rc::clone(&marker_rename_lock);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let from = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let target = port
                .with_project(|project| marker_rename_target_id(&project.markers, from))
                .flatten();
            *rename_lock.borrow_mut() = Some(target);
        }
    });
    ui.on_marker_rename_validate({
        let weak = ui.as_weak();
        move |draft: slint::SharedString| -> bool {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let Some(chars) = marker_rename_overlong_chars(draft.as_str()) else {
                return true;
            };
            report_marker_rename_too_long(&ui, chars);
            false
        }
    });
    ui.on_marker_rename_paste_check({
        let weak = ui.as_weak();
        move || -> bool {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let Some(text) = marker_rename_clipboard_text() else {
                // 非文本/不可读剪贴板：内置粘贴同样无可插入文本，不会进入超长路径。
                return false;
            };
            let Some(chars) = marker_rename_overlong_chars(&text) else {
                return false;
            };
            report_marker_rename_too_long(&ui, chars);
            true
        }
    });
    ui.on_marker_rename({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let rename_lock = Rc::clone(&marker_rename_lock);
        move |new_name: slint::SharedString| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            // T-FIX-2021355：消费打开编辑时锁定的目标身份，不按
            // 提交时播放头重算，播放中跨过下一标记也不漂移。
            let locked = rename_lock.borrow_mut().take();
            let from = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let Some(Some(marker)) = port.with_project(|project| {
                marker_rename_submit_id(&project.markers, locked, from)
                    .and_then(|id| project.markers.iter().find(|m| m.id == id).cloned())
            }) else {
                if matches!(locked, Some(Some(_))) {
                    report_notice(&ui, &crate::tr!("要重命名的标记已不存在，未改名。"), true);
                } else {
                    report_notice(
                        &ui,
                        &crate::tr!("当前播放头位置及之前没有可重命名的标记"),
                        true,
                    );
                }
                ui.invoke_focus_shortcut_layer();
                return;
            };
            let old_label = marker.label.clone();
            let new_label = new_name.to_string();
            if new_label.trim().is_empty() {
                report_notice(&ui, &crate::tr!("标记名称不能为空"), true);
                ui.invoke_focus_shortcut_layer();
                return;
            }
            // T-FIX-2021354：零宽/不可见字符名与纯组合标记名在提交前
            // 给具体原因（与模型层 validate_display_name 同一口径），
            // 不再落到「被模型拒绝了」的泛化提示。
            if !yeban_model::display_name::has_visible_base(&new_label)
                || new_label
                    .chars()
                    .any(yeban_model::display_name::is_invisible_or_control)
            {
                report_notice(
                    &ui,
                    &crate::tr!(
                        "标记名称须含可见文字，且不得含零宽或不可见字符，未改名。请改用可见文字。"
                    ),
                    true,
                );
                ui.invoke_focus_shortcut_layer();
                return;
            }
            // T-FIX-2020635：超长/重名在提交前响亮拒绝并指明上限/冲突
            // tick（模型层同一校验兜底，见 validate_marker_label）。
            if let Some(new_chars) = marker_rename_overlong_chars(&new_label) {
                report_marker_rename_too_long(&ui, new_chars);
                ui.invoke_focus_shortcut_layer();
                return;
            }
            let duplicate_tick = port
                .with_project(|project| {
                    project
                        .markers
                        .iter()
                        // T-FIX-2021353：与模型层同口径，trim 后比较，
                        // 首尾空格重名在提交前就响亮点名冲突 tick。
                        .find(|m| m.id != marker.id && m.label.trim() == new_label.trim())
                        .map(|m| m.tick)
                })
                .flatten();
            if let Some(tick) = duplicate_tick {
                report_notice(
                    &ui,
                    &crate::trf!("已有同名标记「{}」（tick {}），未改名。", new_label, tick),
                    true,
                );
                ui.invoke_focus_shortcut_layer();
                return;
            }
            // T-FIX-2021354：首尾空格名（非重名）模型层同样拒绝，
            // 提交前点明原因与改法，不落泛化提示。
            if new_label.trim() != new_label {
                report_notice(
                    &ui,
                    &crate::tr!("标记名称首尾不能有空格，未改名。请删掉首尾空格后重试。"),
                    true,
                );
                ui.invoke_focus_shortcut_layer();
                return;
            }
            if old_label == new_label {
                ui.invoke_focus_shortcut_layer();
                return;
            }
            let op = yeban_model::Op::RenamePlaybackMarker {
                id: marker.id,
                old_label,
                new_label,
            };
            if port
                .commit_ops(now_ms(), "rename playback marker", vec![op])
                .is_ok()
            {
                refresh_undo_window(&ui, port, true);
                ui.invoke_focus_shortcut_layer();
            } else {
                report_marker_rejected(&ui, crate::tr!("重命名标记"));
            }
        }
    });
    ui.on_marker_delete({
        let weak = ui.as_weak();
        let undo = undo_for_marker.clone();
        let issued_high_water = Rc::clone(&marker_issued_high_water);
        move || {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let from = u64::try_from(ui.get_playhead_ticks().max(0)).unwrap_or(0);
            let Some(marker) = port
                .with_project(|p| marker_target_for_delete(&p.markers, from).cloned())
                .flatten()
            else {
                report_notice(&ui, &crate::trf!("播放头处没有标记（tick {}）；删除只作用于播放头精确标记，请先定位到要删的标记。", from), true);
                return;
            };
            let deleted_label = if marker.label.trim().is_empty() {
                crate::tr!("未命名标记")
            } else {
                marker.label.clone()
            };
            let deleted_tick = marker.tick;
            // T-FIX-2020635：删除与默认名重编号同批提交（一步 undo），
            // 高水位复位到重编号后个数，新增不跳号。
            let (renumber_plan, default_count) = port
                .with_project(|p| marker_renumber_plan(&p.markers, marker.id))
                .unwrap_or_default();
            let mut ops = vec![yeban_model::Op::DeletePlaybackMarker { marker }];
            ops.extend(renumber_plan.into_iter().map(|(id, old_label, new_label)| {
                yeban_model::Op::RenamePlaybackMarker {
                    id,
                    old_label,
                    new_label,
                }
            }));
            if port
                .commit_ops(now_ms(), "delete playback marker", ops)
                .is_ok()
            {
                issued_high_water.set(default_count);
                refresh_undo_window(&ui, port, true);
                report_notice(
                    &ui,
                    &crate::trf!("已删除标记：{}（tick {}）", deleted_label, deleted_tick),
                    false,
                );
            } else {
                report_marker_rejected(&ui, crate::tr!("删除标记"));
            }
        }
    });
    wire_placement_cue_actions(ui, undo_for_marker.clone(), Rc::clone(&cue_selection));
    ui.on_marker_moved({
        let weak = ui.as_weak();
        let undo = undo_for_marker;
        move |marker_id, new_tick_i32| {
            let ui = try_upgrade_ui!(weak);
            let Some(port) = undo.as_ref() else { return };
            let Ok(id) = marker_id.as_str().parse::<yeban_model::EntityId>() else {
                return;
            };
            let new_tick = u64::try_from(new_tick_i32.max(0)).unwrap_or(0);
            let Some(old_marker) = port
                .with_project(|p| p.markers.iter().find(|m| m.id == id).cloned())
                .flatten()
            else {
                return;
            };
            if old_marker.tick == new_tick {
                return;
            }
            // T-FIX-2021354：移动到已有标记的 tick 同样点名冲突标记。
            let occupied_label = port
                .with_project(|p| {
                    p.markers
                        .iter()
                        .find(|m| m.id != id && m.tick == new_tick)
                        .map(|m| m.label.clone())
                })
                .flatten();
            if let Some(existing_label) = occupied_label {
                report_marker_tick_occupied(&ui, crate::tr!("移动标记"), &existing_label, new_tick);
                return;
            }
            let mut moved = old_marker.clone();
            moved.tick = new_tick;
            let ops = vec![
                yeban_model::Op::DeletePlaybackMarker { marker: old_marker },
                yeban_model::Op::AddPlaybackMarker { marker: moved },
            ];
            if port
                .commit_ops(now_ms(), "move playback marker", ops)
                .is_ok()
            {
                refresh_undo_window(&ui, port, true);
            } else {
                report_marker_rejected(&ui, crate::tr!("移动标记"));
            }
        }
    });
}

/// ⭐ 剪辑选中态**及其作用面**（`[UI-NOTE-001]` 的"当前编辑片段"）。
pub fn wire_clip_scope(ui: &MainWindow, view: Rc<RefCell<ViewState>>, undo: Option<Rc<UndoPort>>) {
    let weak = ui.as_weak();
    let undo_for_select = undo.clone();
    let view_for_loop = view.clone();
    on_ui!(ui, on_confirm_export_stems_overwrite, as_weak weak, move || {
        let ui = try_upgrade_ui!(weak);
        ui.set_export_stems_overwrite_prompt(false);
        if let Ok(mut gate) = STEMS_OVERWRITE_GATE.lock() {
            gate.confirm();
        }
        ui.invoke_command_execute("export-stems".into());
    });
    on_ui!(ui, on_cancel_export_stems_overwrite, as_weak weak, move || {
        let ui = try_upgrade_ui!(weak);
        ui.set_export_stems_overwrite_prompt(false);
        if let Ok(mut gate) = STEMS_OVERWRITE_GATE.lock() {
            gate.cancel();
        }
        ui.set_export_stems_exporting(false);
        let line = stems_overwrite_cancelled_message(current_language());
        report_notice(&ui, line, false);
        ui.set_module_status_progress(-1);
        ui.set_module_receipt_open_folder_visible(false);
    });
    let undo_for_loop = undo.clone();
    let cycle_drag = Rc::new(RefCell::new(None::<CycleRangeDrag>));
    let view_for_cycle = view.clone();
    let undo_for_cycle = undo.clone();
    let view_for_marquee = view.clone();
    let undo_for_marquee = undo.clone();
    let view_for_toggle = view.clone();
    let undo_for_toggle = undo.clone();
    #[allow(clippy::type_complexity)]
    type ClipSelectViewCache = Rc<
        RefCell<
            Option<(
                Option<String>,
                u64,
                TrackHeightLayout,
                std::collections::HashSet<String>,
                Rc<ViewState>,
            )>,
        >,
    >;
    // T-FIX-2020961：`key` 必须由调用方在进入 `with_project` 之前算好传入。
    // 权威后端下 `with_project` 全程持有 `Mutex<Dispatcher>`，而
    // `revision_key()` 要再取同一把非重入锁；在闭包内现算会永久死锁
    // （自动化泳道空白拖动松手、修饰键点选 toggle 均由此挂死主线程）。
    fn resolve_clip_select_cached_view(
        cache: &ClipSelectViewCache,
        ui: &MainWindow,
        port: Option<&Rc<UndoPort>>,
        key: Option<String>,
        project: Option<&yeban_model::YebanProjectV1>,
    ) -> Option<Rc<ViewState>> {
        let tpp = roll_ticks_per_pixel(ui);
        let layout = track_height_layout(ui);
        let folded = super::tracks_mixer::automation_folded_element_ids(ui);
        if let Some((ck, ct, cl, cf, v)) = cache.borrow().as_ref()
            && *ck == key
            && *ct == tpp
            && *cl == layout
            && *cf == folded
        {
            return Some(Rc::clone(v));
        }
        let fresh = match project {
            Some(p) => project_with_view_state(p, ui).ok(),
            None => port
                .and_then(|p| p.with_project(|proj| project_with_view_state(proj, ui).ok()))
                .flatten(),
        }?;
        let fresh = Rc::new(fresh);
        *cache.borrow_mut() = Some((key, tpp, layout, folded, Rc::clone(&fresh)));
        Some(fresh)
    }
    let clip_select_cache: ClipSelectViewCache = Rc::new(RefCell::new(None));
    let cache_for_select = Rc::clone(&clip_select_cache);
    let cache_for_toggle = Rc::clone(&clip_select_cache);
    let cache_for_marquee = Rc::clone(&clip_select_cache);
    ui.on_clip_select(move |clip_ulid| {
        use slint::Model as _;
        let ui = upgrade_ui!(weak);
        ui.set_last_edit_surface("arrangement".into());
        let known = ui.get_clip_ulids();
        if !known.iter().any(|id| id.as_str() == clip_ulid.as_str()) {
            return;
        }
        let track_target = undo_for_select.as_ref().and_then(|port| {
            port.with_project(|project| {
                clip_placement_for(project, clip_ulid.as_str()).map(|(track_id, _, _)| track_id)
            })
            .flatten()
        });
        let scroll_before_track_focus = ui.get_roll_scroll_x();
        if let Some(track_id) = track_target {
            let track_str = track_id.to_string();
            if ui.get_selected_track_id().as_str() != track_str.as_str() {
                let track_ids = ui.get_track_ids();
                if let Some(pos) = track_ids
                    .iter()
                    .position(|id| id.as_str() == track_str.as_str())
                {
                    ui.invoke_track_select(pos as i32);
                }
            }
        }
        ui.set_roll_scroll_x(scroll_before_track_focus);
        if ui.get_selected_clip_ulid().as_str() == clip_ulid.as_str()
            && ui.get_selected_clip_ulids().row_count() == 1
        {
            return;
        }
        clear_note_selection_for_scope_change(&ui);
        if let Some(port) = undo_for_select.as_ref() {
            let _ = port.with_project(|project| {
                let _ = roll_focus_on_clip(&ui, project, clip_ulid.as_str());
                fill_region_card(&ui, project, clip_ulid.as_str());
                let _ =
                    super::waveform_editor::sync_selection_editor(&ui, project, clip_ulid.as_str());
            });
        }
        ui.set_selected_clip_ulids(strings(&[clip_ulid.to_string()]));
        ui.set_selected_clip_ulid(clip_ulid);
        let scroll = ui.get_roll_scroll_x();
        let width = slint::ComponentHandle::window(&ui).size().width as f32;
        let fresh = resolve_clip_select_cached_view(
            &cache_for_select,
            &ui,
            undo_for_select.as_ref(),
            undo_for_select.as_ref().and_then(|p| p.revision_key()),
            None,
        );
        let fallback_guard = fresh.is_none().then(|| view.borrow());
        let state: &ViewState = fresh
            .as_deref()
            .or(fallback_guard.as_deref())
            .expect("fresh or borrowed view state");
        apply_view_domains(
            &ui,
            state,
            width,
            scroll,
            ProjectionDirtyDomains::SESSION_CLIPS
                .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
        );
        publish_status_bar(&ui, state);
    });
    // T-FIX-2020709：右键菜单打开前按权威选区集判定是否切换单选。多选集合内
    // 任一成员（含非主选中、跨轨、首/尾成员）保持整组选择；只有右键未选片段
    // 才走既有的单选路径，绝不依赖可能陈旧的 timeline-block-selected 平行数组。
    {
        let weak_context = ui.as_weak();
        ui.on_clip_context_select(move |clip_ulid| {
            use slint::Model as _;
            let ui = upgrade_ui!(weak_context);
            let already_selected = ui.get_selected_clip_ulid().as_str() == clip_ulid.as_str()
                || ui
                    .get_selected_clip_ulids()
                    .iter()
                    .any(|id| id.as_str() == clip_ulid.as_str());
            if !already_selected {
                ui.invoke_clip_select(clip_ulid);
            }
        });
    }
    // Batch 15 #28：Shift/Ctrl/Cmd+点击片段切换加入/移出多选集合，不丢失已选片段。
    {
        let weak_toggle = ui.as_weak();
        ui.on_clip_select_toggle(move |clip_ulid| {
            use slint::Model as _;
            let ui = upgrade_ui!(weak_toggle);
            ui.set_last_edit_surface("arrangement".into());
            let known = ui.get_clip_ulids();
            if !known.iter().any(|id| id.as_str() == clip_ulid.as_str()) {
                return;
            }
            let mut selected = selected_clip_ulids_or_primary(&ui);
            let clicked = clip_ulid.to_string();
            let added = if let Some(pos) = selected.iter().position(|id| id == &clicked) {
                selected.remove(pos);
                false
            } else {
                selected.push(clicked.clone());
                true
            };
            let current_primary = ui.get_selected_clip_ulid().to_string();
            let primary = if added {
                clicked
            } else if selected.contains(&current_primary) {
                current_primary
            } else {
                selected.first().cloned().unwrap_or_default()
            };
            // T-FIX-2020961：修订键在进入 with_project 前算好（见
            // resolve_clip_select_cached_view 的死锁说明）。
            let toggle_key = undo_for_toggle.as_ref().and_then(|p| p.revision_key());
            let apply_toggle = |project: Option<&yeban_model::YebanProjectV1>| {
                apply_clip_selection_with_region(&ui, &selected, &primary, project);
                let scroll = ui.get_roll_scroll_x();
                let width = slint::ComponentHandle::window(&ui).size().width as f32;
                let fresh = resolve_clip_select_cached_view(
                    &cache_for_toggle,
                    &ui,
                    undo_for_toggle.as_ref(),
                    toggle_key.clone(),
                    project,
                );
                let fallback_guard = fresh.is_none().then(|| view_for_toggle.borrow());
                let state: &ViewState = fresh
                    .as_deref()
                    .or(fallback_guard.as_deref())
                    .expect("fresh or borrowed view state");
                apply_view_domains(
                    &ui,
                    state,
                    width,
                    scroll,
                    ProjectionDirtyDomains::SESSION_CLIPS
                        .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION),
                );
                publish_status_bar(&ui, state);
            };
            if let Some(port) = undo_for_toggle.as_ref() {
                if port
                    .with_project(|project| apply_toggle(Some(project)))
                    .is_none()
                {
                    apply_toggle(None);
                }
            } else {
                apply_toggle(None);
            }
        });
    }
    ui.on_clip_marquee_select({
        let weak = ui.as_weak();
        move |x1, y1, x2, y2, additive, subtractive| {
            use slint::Model as _;
            let ui = try_upgrade_ui!(weak);
            ui.set_last_edit_surface("arrangement".into());
            // T-FIX-2020961：修订键在进入 with_project 前算好（见
            // resolve_clip_select_cached_view 的死锁说明）。
            let marquee_key = undo_for_marquee.as_ref().and_then(|p| p.revision_key());
            let compute_marquee = |project: Option<&yeban_model::YebanProjectV1>| {
                let fresh = resolve_clip_select_cached_view(
                    &cache_for_marquee,
                    &ui,
                    undo_for_marquee.as_ref(),
                    marquee_key.clone(),
                    project,
                );
                let fallback_guard = fresh.is_none().then(|| view_for_marquee.borrow());
                let state: &ViewState = fresh
                    .as_deref()
                    .or(fallback_guard.as_deref())
                    .expect("fresh or borrowed view state");
                let hits = clip_marquee_hits(state, x1, y1, x2, y2);
                let mut selected: Vec<String> = if additive || subtractive {
                    ui.get_selected_clip_ulids()
                        .iter()
                        .map(|id| id.to_string())
                        .collect()
                } else {
                    Vec::new()
                };
                if subtractive {
                    let hit_set: std::collections::HashSet<&str> =
                        hits.iter().map(String::as_str).collect();
                    selected.retain(|id| !hit_set.contains(id.as_str()));
                } else {
                    for hit in hits.iter() {
                        if !selected.contains(hit) {
                            selected.push(hit.clone());
                        }
                    }
                }
                let primary = if additive || subtractive {
                    let current = ui.get_selected_clip_ulid().to_string();
                    if selected.contains(&current) {
                        current
                    } else {
                        selected.first().cloned().unwrap_or_default()
                    }
                } else {
                    selected.first().cloned().unwrap_or_default()
                };
                apply_clip_selection_with_region(&ui, &selected, &primary, project);
            };
            if let Some(port) = undo_for_marquee.as_ref() {
                if port
                    .with_project(|project| compute_marquee(Some(project)))
                    .is_none()
                {
                    compute_marquee(None);
                }
            } else {
                compute_marquee(None);
            }
        }
    });
    ui.on_clip_double_click({
        let weak = ui.as_weak();
        let undo = undo.clone();
        move |clip_ulid| {
            let ui = try_upgrade_ui!(weak);
            ui.invoke_clip_select(clip_ulid.clone());
            let kind = undo.as_deref().and_then(|port| {
                port.with_project(|project| {
                    super::waveform_editor::clip_entry_kind(project, clip_ulid.as_str())
                })
            });
            if matches!(kind, Some(super::waveform_editor::WaveformClipKind::Audio)) {
                let _ = undo.as_deref().and_then(|port| {
                    port.with_project(|project| {
                        super::waveform_editor::open_waveform_editor_in_project(
                            &ui,
                            project,
                            clip_ulid.as_str(),
                        )
                    })
                });
                return;
            }
            // MIDI 片段保持既有行为：打开底部钢琴卷帘。
            ui.set_last_edit_surface("roll".into());
            ui.set_show_lower_dock(true);
            ui.set_console_tab(-1);
            ui.set_console_tab(0);
        }
    });
    ui.on_set_loop_from_selection({
        let weak = ui.as_weak();
        move || {
            let ui = try_upgrade_ui!(weak);
            let fallback = view_for_loop.borrow();
            apply_loop_range_from_selection(&ui, &fallback, undo_for_loop.as_deref());
        }
    });
    ui.on_cycle_range_grab({
        let weak = ui.as_weak();
        let drag_state = Rc::clone(&cycle_drag);
        let view = Rc::clone(&view_for_cycle);
        move |edge: SharedString, x: f32| {
            let ui = upgrade_ui!(weak);
            if !x.is_finite() {
                return;
            }
            let edge = some_or_return!(cycle_range_edge(edge.as_str()));
            let start = u64::try_from(ui.get_cycle_start_ticks()).unwrap_or(0);
            let end = u64::try_from(ui.get_cycle_end_ticks()).unwrap_or(0);
            if !loop_range_is_valid(start, end) {
                return;
            }
            let Some(span) = view_cycle_span(&view.borrow()) else {
                report_notice(
                    &ui,
                    &crate::tr!("拍号图无效，无法拖动循环区间；请先修复拍号设置。"),
                    true,
                );
                return;
            };
            *drag_state.borrow_mut() = Some(CycleRangeDrag {
                edge,
                origin_x: x,
                origin_start: start,
                origin_end: end,
                span,
                warned_clamp: false,
            });
        }
    });
    ui.on_cycle_range_move({
        let weak = ui.as_weak();
        let drag_state = Rc::clone(&cycle_drag);
        move |x: f32| {
            let ui = upgrade_ui!(weak);
            let mut drag = some_or_return!(*drag_state.borrow());
            if !x.is_finite() {
                return;
            }
            let delta = cycle_drag_delta_ticks(x - drag.origin_x, roll_ticks_per_pixel(&ui));
            let (start, end, clamped) = cycle_range_drag_ticks(
                drag.origin_start,
                drag.origin_end,
                drag.edge,
                delta,
                drag.span,
            );
            apply_cycle_ticks(&ui, start, end);
            if clamped && !drag.warned_clamp {
                drag.warned_clamp = true;
                *drag_state.borrow_mut() = Some(drag);
                report_notice(
                    &ui,
                    &crate::tr!("循环区间至少保留 1 tick：已把端点夹在合法边界内。"),
                    true,
                );
            }
        }
    });
    ui.on_cycle_range_release({
        let weak = ui.as_weak();
        let drag_state = Rc::clone(&cycle_drag);
        let port = undo_for_cycle.clone();
        move |x: f32| {
            let ui = upgrade_ui!(weak);
            let drag = some_or_return!(drag_state.borrow_mut().take());
            if !x.is_finite() {
                apply_cycle_ticks(&ui, drag.origin_start, drag.origin_end);
                return;
            }
            let delta = cycle_drag_delta_ticks(x - drag.origin_x, roll_ticks_per_pixel(&ui));
            let (start, end, clamped) = cycle_range_drag_ticks(
                drag.origin_start,
                drag.origin_end,
                drag.edge,
                delta,
                drag.span,
            );
            if start == drag.origin_start && end == drag.origin_end {
                apply_cycle_ticks(&ui, drag.origin_start, drag.origin_end);
                return;
            }
            apply_cycle_ticks(&ui, start, end);
            persist_cycle_range(&ui, port.as_deref(), start, end, "drag cycle range");
            // T-FIX-2020649: final receipt discloses a reverse-drag clamp
            // (the move-time toast alone is easy to miss before export).
            let receipt = if clamped {
                crate::trf!(
                    "[循环区间] 已更新循环区间：{} - {} ticks（端点越过对侧，已钳位到至少 1 tick）。",
                    start,
                    end
                )
            } else {
                crate::trf!("[循环区间] 已更新循环区间：{} - {} ticks。", start, end)
            };
            report_notice(&ui, &receipt, clamped);
        }
    });
    ui.on_cycle_range_cancel({
        let weak = ui.as_weak();
        let drag_state = Rc::clone(&cycle_drag);
        move || {
            let ui = upgrade_ui!(weak);
            if let Some(drag) = drag_state.borrow_mut().take() {
                apply_cycle_ticks(&ui, drag.origin_start, drag.origin_end);
            }
        }
    });
}

/// 标尺点击的**目标 tick**（纯函数）：标尺带的局部 x ⇒ 走带位置。
#[must_use]
pub fn ruler_seek_tick(
    px: f32,
    ticks_per_pixel: u64,
    span_ticks: u64,
    _bar_length_ticks: u64,
) -> Option<u64> {
    if !px.is_finite() {
        return None;
    }
    let column = px.max(0.0) as u32;
    let tick = crate::bridge::px_to_tick(column, ticks_per_pixel.max(1)).unwrap_or(u64::MAX);
    Some(tick.min(span_ticks))
}

/// 标尺点击/拖动定位到**像素对应的精确 tick**（不再吸附整小节）。
///
/// `bar_ticks` 仍保留在签名里以兼容旧调用；拍号图只影响显示刻度，不把走带
/// 定位粗糙成小节边界，否则 120 BPM 下鼠标只能按 2 秒步进、拍内位置不可达。
#[must_use]
pub fn ruler_seek_tick_on_grid(
    px: f32,
    ticks_per_pixel: u64,
    span_ticks: u64,
    _bar_ticks: &[u64],
) -> Option<u64> {
    if !px.is_finite() {
        return None;
    }
    let column = px.max(0.0) as u32;
    let tick = crate::bridge::px_to_tick(column, ticks_per_pixel.max(1)).unwrap_or(u64::MAX);
    Some(tick.min(span_ticks))
}

/// 横向滚动后的标尺定位 tick（纯函数）：标尺带的局部 x ＋ 当前横向偏移。
#[must_use]
pub fn ruler_seek_tick_with_scroll(
    px: f32,
    scroll_x: f32,
    ticks_per_pixel: u64,
    span_ticks: u64,
    bar_length_ticks: u64,
) -> Option<u64> {
    ruler_seek_tick(
        px + scroll_x.max(0.0),
        ticks_per_pixel,
        span_ticks,
        bar_length_ticks,
    )
}

/// 无障碍「上一 / 下一小节」的目标 tick（纯函数）：`current ± steps × bar_length_ticks`，
#[must_use]
pub fn ruler_step_tick(current: u64, steps: i32, bar_length_ticks: u64, span_ticks: u64) -> u64 {
    if bar_length_ticks == 0 {
        return current.min(span_ticks);
    }
    let target = i128::from(current) + i128::from(steps) * i128::from(bar_length_ticks);
    if target <= 0 {
        return 0;
    }
    let target = ok_or_return!(u64::try_from(target), span_ticks);
    target.min(span_ticks)
}

/// 无障碍 `SetValue`（"定位到第 N 小节"）的目标 tick（纯函数）。
#[must_use]
pub fn ruler_bar_tick(bar_number: u64, bar_length_ticks: u64, span_ticks: u64) -> u64 {
    bar_number
        .saturating_sub(1)
        .checked_mul(bar_length_ticks)
        .map_or(span_ticks, |tick| tick.min(span_ticks))
}

/// 无障碍 `SetValue` 的**统一文本入口**（纯函数）：既收旧口径的**小节号**
#[must_use]
pub fn ruler_seek_tick_from_text(
    text: &str,
    grid: Option<crate::bridge::TimecodeGrid>,
    bar_length_ticks: u64,
    span_ticks: u64,
) -> Option<u64> {
    let text = text.trim();
    let tick = if let Ok(bar_number) = text.parse::<u64>() {
        ruler_bar_tick(bar_number, bar_length_ticks, span_ticks)
    } else {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        let bar = parts[0].parse::<u64>().ok()?;
        let beat = parts[1].parse::<u64>().ok()?;
        let in_beat = parts[2].parse::<u64>().ok()?;
        if bar == 0 || beat == 0 {
            return None;
        }
        let grid = grid?;
        let bar_part = (bar - 1).checked_mul(bar_length_ticks)?;
        let beat_part = (beat - 1).checked_mul(grid.ticks_per_beat())?;
        bar_part.checked_add(beat_part)?.checked_add(in_beat)?
    };
    Some(tick.min(span_ticks))
}

/// ⭐ T-FIX-2006184：顶栏时间码点击输入的**纯解析入口**。接受四种语法：
#[must_use]
pub fn timecode_commit_tick_from_text(
    text: &str,
    grid: Option<crate::bridge::TimecodeGrid>,
    bar_length_ticks: u64,
    span_ticks: u64,
    bpm: f64,
) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let ticks_per_beat = grid.map_or(yeban_model::PPQ, |g| g.ticks_per_beat());
    let tick = if let Ok(bar_number) = text.parse::<u64>() {
        ruler_bar_tick(bar_number, bar_length_ticks, span_ticks)
    } else if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();
        match parts.len() {
            2 => {
                let bar = parts[0].parse::<u64>().ok()?;
                let beat = parts[1].parse::<u64>().ok()?;
                if bar == 0 || beat == 0 {
                    return None;
                }
                let bar_part = (bar - 1).checked_mul(bar_length_ticks)?;
                let beat_part = (beat - 1).checked_mul(ticks_per_beat)?;
                bar_part.checked_add(beat_part)?
            }
            3 => {
                let a = parts[0].parse::<u64>().ok()?;
                let b = parts[1].parse::<u64>().ok()?;
                let c = parts[2].parse::<u64>().ok()?;
                if c >= 60 || parts[2].len() >= 3 {
                    if a == 0 || b == 0 {
                        return None;
                    }
                    let bar_part = (a - 1).checked_mul(bar_length_ticks)?;
                    let beat_part = (b - 1).checked_mul(ticks_per_beat)?;
                    bar_part.checked_add(beat_part)?.checked_add(c)?
                } else {
                    if b >= 60 || c >= 60 || !bpm.is_finite() || bpm <= 0.0 {
                        return None;
                    }
                    let seconds = a
                        .checked_mul(3_600)?
                        .checked_add(b.checked_mul(60)?)?
                        .checked_add(c)?;
                    let ticks = (seconds as f64) * bpm / 60.0 * (ticks_per_beat as f64);
                    if !ticks.is_finite() {
                        return None;
                    }
                    ticks.round() as u64
                }
            }
            _ => return None,
        }
    } else {
        let parts: Vec<&str> = text.split('.').collect();
        if parts.len() != 3 {
            return None;
        }
        let bar = parts[0].parse::<u64>().ok()?;
        let beat = parts[1].parse::<u64>().ok()?;
        let in_beat = parts[2].parse::<u64>().ok()?;
        if bar == 0 || beat == 0 {
            return None;
        }
        let bar_part = (bar - 1).checked_mul(bar_length_ticks)?;
        let beat_part = (beat - 1).checked_mul(ticks_per_beat)?;
        bar_part.checked_add(beat_part)?.checked_add(in_beat)?
    };
    Some(tick.min(span_ticks))
}

/// 投影网格的**右缘** tick（纯函数）：`bar_positions.len()` × 一小节的 tick。
#[must_use]
pub fn ruler_span_ticks(bar_lines: usize, bar_length_ticks: u64) -> u64 {
    u64::try_from(bar_lines)
        .ok()
        .and_then(|lines| lines.checked_mul(bar_length_ticks))
        .unwrap_or(u64::MAX)
}

pub(super) fn ruler_step_tick_grid(
    current: u64,
    steps: i32,
    grid: &yeban_model::BarGrid,
    span: u64,
) -> u64 {
    if steps == 0 {
        return current.min(span);
    }
    let bar = grid
        .position_at(current)
        .bar
        .saturating_add_signed(i64::from(steps));
    grid.bar_start_tick(bar).unwrap_or(span).min(span)
}

pub(super) fn ruler_seek_tick_from_meter_map(
    text: &str,
    grid: &yeban_model::BarGrid,
    span: u64,
) -> Option<u64> {
    let text = text.trim();
    if let Ok(bar) = text.parse::<u64>() {
        return Some(
            grid.bar_start_tick(bar.saturating_sub(1))
                .unwrap_or(span)
                .min(span),
        );
    }
    let mut parts = text.split('.');
    let bar = parts.next()?.parse().ok()?;
    let beat = parts.next()?.parse().ok()?;
    let in_beat = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    grid.tick_at(bar, beat, in_beat).map(|tick| tick.min(span))
}

pub(super) fn ruler_span_ticks_grid(bar_lines: usize, bar_grid: &yeban_model::BarGrid) -> u64 {
    bar_grid
        .bar_start_tick(bar_lines as u64)
        .unwrap_or(u64::MAX)
}

/// 当前播放头处的生效 BPM（速度图为空时用工程基准速度）。
#[must_use]
pub(super) fn active_tempo_bpm(project: &yeban_model::YebanProjectV1, tick: u64) -> f64 {
    let effective = if project.tempo_map.is_empty() {
        project.bpm
    } else {
        project.tempo().bpm_at_tick(tick)
    };
    if effective.is_finite() && effective > 0.0 {
        effective
    } else if project.bpm.is_finite() && project.bpm > 0.0 {
        project.bpm
    } else {
        yeban_model::project::DEFAULT_BPM
    }
}

/// 顶栏速度读数跟随当前播放头处的生效速度（编辑中不抢草稿）。
fn apply_active_tempo_display(ui: &MainWindow, bpm: f64) {
    let display = format!("{bpm:.2}");
    set_str_if_changed(ui.get_bpm_display(), &display, |v| ui.set_bpm_display(v));
    let millis = (bpm * 1000.0).round().max(0.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = ((millis + 500.0) / 1000.0) as i32;
    set_val_if_changed(ui.get_bpm_val(), rounded, |v| ui.set_bpm_val(v));
}

/// 走带定位的**唯一提交口**（标尺点击 / 无障碍步进 / 章节跳转共用）。
pub(super) fn commit_seek(
    ui: &MainWindow,
    engine: &Rc<RefCell<EngineHost>>,
    tick: u64,
    source: &str,
) {
    let _input_latency = crate::ui_latency::InputResponseGuard::start("transport-seek");
    let Ok(mut engine) = engine.try_borrow_mut() else {
        eprintln!("[yeban-app] 忽略 {source}：引擎正被同一线程借用（重入）⇒ 本次定位无效");
        return;
    };
    let reading = engine.seek_nonblocking(tick);
    let dispatch = engine.last_transport_dispatch();
    drop(engine);
    apply_transport(ui, reading);
    report_transport_dispatch(ui, dispatch);
}

/// ⭐ `T-FIX-240`：pending 队列**超期**丢掉的走带命令 ⇒ 界面可见回执。
pub(super) fn report_dropped_transport(ui: &MainWindow, dropped: u64) {
    if dropped == 0 {
        return;
    }
    eprintln!("[yeban-app] 走带命令超时仍未进环：{dropped} 条");
    report_notice(
        ui,
        &crate::trf!(
            "{} 条走带命令在事件环上排了队但超时没有生效，引擎仍停在原状态。请再按一次；如果仍然没有反应，说明环正被别的写者占满。",
            dropped
        ),
        true,
    );
}

/// ⭐ `T-FIX-240`：**走带命令的可见回执**（`report_notice` 是唯一出口）。
pub(super) fn report_transport_dispatch(ui: &MainWindow, dispatch: TransportDispatch) {
    if dispatch.is_hard_dropped() {
        eprintln!(
            "[yeban-app] 走带命令没有进环：requested={} written={} pending={}",
            dispatch.requested, dispatch.written, dispatch.pending
        );
        report_notice(
            ui,
            &crate::tr!(
                "走带命令没有生效：引擎事件环已满，命令没能送进去。请再按一次；如果仍然没有反应，说明环正被别的写者占满。"
            ),
            true,
        );
    }
}

/// 把**标尺点击 / 无障碍定位**接到引擎的走带定位上（`arrangement-ruler` 的全部入口）。
pub fn wire_ruler_seek(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
) {
    let weak = ui.as_weak();
    let click_engine = Rc::clone(&engine);
    let click_view = Rc::clone(&view);
    ui.on_ruler_seek(move |x: f32| {
        let ui = upgrade_ui!(weak);
        let tick = {
            let state = click_view.borrow();
            let absolute_x = x + ui.get_roll_scroll_x().max(0.0);
            let span = state.bar_grid.as_ref().map_or_else(
                || ruler_span_ticks(state.bar_positions.len(), state.bar_length_ticks),
                |grid| ruler_span_ticks_grid(state.bar_positions.len(), grid),
            );
            if state.has_meter_changes && state.bar_grid.is_none() {
                report_notice(&ui, &crate::tr!("拍号图无效，无法按小节定位"), true);
                return;
            }
            ruler_seek_tick_on_grid(
                absolute_x,
                roll_ticks_per_pixel(&ui),
                span,
                &state.bar_ticks,
            )
        };
        let tick = some_or_return!(tick);
        commit_seek(&ui, &click_engine, tick, "ruler-seek");
    });

    let weak = ui.as_weak();
    let step_engine = Rc::clone(&engine);
    let step_view = Rc::clone(&view);
    ui.on_ruler_step(move |steps: i32| {
        let ui = upgrade_ui!(weak);
        let current = step_engine.borrow().transport().position_ticks;
        let tick = {
            let state = step_view.borrow();
            let lines = state.bar_positions.len();
            match (state.has_meter_changes, state.bar_grid.as_deref()) {
                (true, Some(grid)) => {
                    ruler_step_tick_grid(current, steps, grid, ruler_span_ticks_grid(lines, grid))
                }
                (true, None) => {
                    report_notice(&ui, &crate::tr!("拍号图无效，无法按小节定位"), true);
                    return;
                }
                (false, _) => {
                    let bar = state.bar_length_ticks;
                    ruler_step_tick(current, steps, bar, ruler_span_ticks(lines, bar))
                }
            }
        };
        commit_seek(&ui, &step_engine, tick, "ruler-step");
    });

    let weak = ui.as_weak();
    let bar_engine = Rc::clone(&engine);
    let bar_view = Rc::clone(&view);
    ui.on_ruler_seek_bar(move |value: SharedString| {
        let ui = upgrade_ui!(weak);
        let tick = {
            let state = bar_view.borrow();
            let lines = state.bar_positions.len();
            match (state.has_meter_changes, state.bar_grid.as_deref()) {
                (true, Some(grid)) => {
                    ruler_seek_tick_from_meter_map(&value, grid, ruler_span_ticks_grid(lines, grid))
                }
                (true, None) => None,
                (false, _) => {
                    let bar = state.bar_length_ticks;
                    ruler_seek_tick_from_text(
                        &value,
                        timecode_grid_of(&ui),
                        bar,
                        ruler_span_ticks(lines, bar),
                    )
                }
            }
        };
        let Some(tick) = tick else {
            report_notice(&ui, &crate::tr!("无法定位：小节号或时间码无效"), true);
            return;
        };
        commit_seek(&ui, &bar_engine, tick, "ruler-seek-bar");
    });
}

/// 章节卡片 ⇒ 走带定位到该段起点（`~/zimmer-ui-mode-report.md` 的 `U-05`）。
pub fn wire_section_seek(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    view: Rc<RefCell<ViewState>>,
) {
    let weak = ui.as_weak();
    ui.on_section_seek(move |index: i32| {
        let ui = upgrade_ui!(weak);
        let index = ok_or_return!(usize::try_from(index));
        let Some(tick) = ({
            let state = view.borrow();
            state.sections.get(index).map(|section| section.start_tick)
        }) else {
            return;
        };
        commit_seek(&ui, &engine, tick, "section-seek");
    });
}

/// 把界面的**输入法事件源**接到 `[UI-A11Y-002]` 的状态机上（§7.2）。
pub fn wire_input(ui: &MainWindow, context: Rc<RefCell<InputContext>>) {
    let composing = Rc::clone(&context);
    ui.on_ime_composition_changed(move |composing_now| {
        let mut context = composing.borrow_mut();
        if composing_now {
            context.begin_composition();
        } else {
            context.end_composition();
        }
    });
    let composition_ui = ui.as_weak();
    ui.global::<ImeState<'_>>()
        .on_composition_changed(move |composing_now| {
            if let Some(ui) = composition_ui.upgrade() {
                ui.invoke_ime_composition_changed(composing_now);
            }
        });
    let text_focus = Rc::clone(&context);
    ui.global::<ImeState<'_>>()
        .on_focus_changed(move |focused_now| {
            let mut context = text_focus.borrow_mut();
            context.set_focus(if focused_now {
                Focus::TextInput
            } else {
                Focus::MainCanvas
            });
        });
    let focused = context;
    let focused_window = ui.as_weak();
    ui.on_ime_focus_changed(move |focused_now| {
        let mut context = focused.borrow_mut();
        context.set_focus(if focused_now {
            Focus::TextInput
        } else {
            Focus::MainCanvas
        });
        if let Some(window) = focused_window.upgrade() {
            window.set_bpm_field_editing(focused_now);
        }
    });
}

/// BPM 敲入被拒的两类原因：非数字 / 越出模型区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BpmRejectText {
    NotANumber,
    OutOfRange,
}

pub(super) const BPM_REJECT_TEXTS: [[&str; 9]; 2] = [
    [
        "BPM 输入无效：{input} 不是数字；合法区间 {min} 至 {max}，工程值保持 {old}",
        "Invalid BPM input: {input} is not a number; valid range is {min} to {max}; project value remains {old}",
        "Entrée BPM invalide : {input} n’est pas un nombre ; plage valide {min} à {max} ; la valeur du projet reste {old}",
        "Entrada de BPM no válida: {input} no es un número; el rango válido es {min} a {max}; el valor del proyecto sigue siendo {old}",
        "Entrada de BPM inválida: {input} não é um número; o intervalo válido é {min} a {max}; o valor do projeto permanece {old}",
        "BPM 入力が無効です：{input} は数値ではありません。有効範囲は {min}～{max}、プロジェクト値は {old} のままです",
        "BPM 입력이 잘못되었습니다: {input}은(는) 숫자가 아닙니다. 유효 범위는 {min}~{max}이며 프로젝트 값은 {old}로 유지됩니다",
        "Недопустимый ввод BPM: {input} не является числом; допустимый диапазон — от {min} до {max}; значение проекта остаётся {old}",
        "Ungültige BPM-Eingabe: {input} ist keine Zahl; gültiger Bereich {min} bis {max}; Projektwert bleibt {old}",
    ],
    [
        "BPM {input} 超出合法区间 {min} 至 {max}；工程值保持 {old}",
        "BPM {input} is outside the valid range {min} to {max}; project value remains {old}",
        "BPM {input} dépasse la plage valide {min} à {max} ; la valeur du projet reste {old}",
        "El BPM {input} está fuera del rango válido {min} a {max}; el valor del proyecto sigue siendo {old}",
        "O BPM {input} está fora do intervalo válido {min} a {max}; o valor do projeto permanece {old}",
        "BPM {input} は有効範囲 {min}～{max} を外れています。プロジェクト値は {old} のままです",
        "BPM {input}은(는) 유효 범위 {min}~{max}를 벗어났습니다. 프로젝트 값은 {old}로 유지됩니다",
        "BPM {input} вне допустимого диапазона {min}–{max}; значение проекта остаётся {old}",
        "BPM {input} liegt außerhalb des gültigen Bereichs {min} bis {max}; Projektwert bleibt {old}",
    ],
];

impl BpmRejectText {
    pub(super) fn message(self, lang: crate::cli::Language, input: &str, old_bpm: f64) -> String {
        let lang_index = crate::l9!(lang; 0; 1; 2; 3; 4; 5; 6; 7; 8);
        let shown_input = if self == Self::NotANumber {
            format!("{input:?}")
        } else {
            input.to_owned()
        };
        let template = BPM_REJECT_TEXTS[self as usize][lang_index];
        template
            .replace("{min}", &yeban_model::project::MIN_BPM.to_string())
            .replace("{max}", &yeban_model::project::MAX_BPM.to_string())
            .replace(
                "{old}",
                &crate::i18n::localize_decimal_in(lang, &format!("{old_bpm:.2}")),
            )
            .replace("{input}", &shown_input)
    }
}

/// BPM 敲入的**唯一**提交实现（`ui/transport.slint` 的 `bpm-input.accepted`）。
pub fn wire_bpm_commit(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_bpm_commit(move |text| {
        let ui = upgrade_ui!(weak);
        ui.set_bpm_field_editing(false);
        ui.invoke_focus_shortcut_layer();
        let Some(old_bpm) = port.with_project(|project| project.bpm) else {
            eprintln!("[yeban-app] BPM 敲入没有可投影的工程: 权威会话此刻没有活跃工程");
            return;
        };
        let Ok(new_bpm) = crate::i18n::parse_number(text.trim()) else {
            eprintln!("[yeban-app] BPM 敲入的不是数字（{text:?}）⇒ 没有提交");
            let notice =
                BpmRejectText::NotANumber.message(current_language(), text.trim(), old_bpm);
            report_notice(&ui, &notice, true);
            refresh_undo_window(&ui, &port, true);
            return;
        };
        if !new_bpm.is_finite()
            || !(yeban_model::project::MIN_BPM..=yeban_model::project::MAX_BPM).contains(&new_bpm)
        {
            eprintln!(
                "[yeban-app] BPM 必须在 {}..={} 之间（实得 {new_bpm}）⇒ 没有提交",
                yeban_model::project::MIN_BPM,
                yeban_model::project::MAX_BPM
            );
            let notice =
                BpmRejectText::OutOfRange.message(current_language(), text.trim(), old_bpm);
            report_notice(&ui, &notice, true);
            refresh_undo_window(&ui, &port, true);
            return;
        }
        if new_bpm.to_bits() == old_bpm.to_bits() {
            refresh_undo_window(&ui, &port, true);
            return;
        }
        let op = yeban_model::Op::SetTempo { old_bpm, new_bpm };
        if port.commit_ops(now_ms(), "set tempo", vec![op]).is_err() {
            report_rejected(&ui, "速度");
        }
        refresh_undo_window(&ui, &port, true);
    });
}

/// ⭐ T-FIX-2006184：顶栏时间码敲入提交。界面只回送文本；本函数负责解析、
pub fn wire_timecode_commit(
    ui: &MainWindow,
    engine: Rc<RefCell<EngineHost>>,
    project: Option<SharedProject>,
) {
    let weak = ui.as_weak();
    let commit_engine = Rc::clone(&engine);
    ui.on_timecode_commit(move |text: SharedString| {
        let ui = upgrade_ui!(weak);
        ui.invoke_focus_shortcut_layer();
        let bar_ticks = u64::try_from(ui.get_roll_grid_bar_ticks().max(0)).unwrap_or(0);
        let grid = timecode_grid_of(&ui);
        let bpm = project.as_ref().map_or(f64::NAN, |p| p.borrow().bpm);
        let tick = timecode_commit_tick_from_text(&text, grid, bar_ticks, u64::MAX, bpm);
        let Some(tick) = tick else {
            eprintln!("[yeban-app] 时间码敲入无效（{text:?}）⇒ 未跳转，权威读数保持原值");
            report_notice(
                &ui,
                &crate::tr!("时间码无效：请用 小节:拍 或 时:分:秒（或 001.01.000）"),
                true,
            );
            let reading = commit_engine.borrow().transport();
            apply_transport(&ui, reading);
            return;
        };
        commit_seek(&ui, &commit_engine, tick, "timecode-commit");
    });
}

/// T-FIX-2005381：把界面回送的 "分子/分母" 文本解析成模型拍号。
pub fn parse_time_signature_text(text: &str) -> Option<yeban_model::TimeSignature> {
    let (numerator, denominator) = text.trim().split_once('/')?;
    let time_signature = yeban_model::TimeSignature {
        numerator: numerator.trim().parse().ok()?,
        denominator: denominator.trim().parse().ok()?,
    };
    time_signature.validate().ok()?;
    Some(time_signature)
}

/// T-FIX-2005381：从权威工程构造"改拍号"的 Op 序列（无界面依赖，供判据直测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeSignatureCommitError {
    /// 文本不是合法拍号（格式错，或分子不在 1..=32、分母不在 1/2/4/8/16/32）。
    Invalid,
    /// 与权威拍号同值且无拍号图落点，没有可提交的改动。
    SameValue,
    /// 新拍号网格算不出下一个小节落点。
    NoLanding,
}

/// 由拍号敲入文本构造提交 op（非法、同值或无落点时返回错误）。
pub fn time_signature_commit_ops_for(
    project: &yeban_model::YebanProjectV1,
    text: &str,
    playhead: u64,
) -> Result<Vec<yeban_model::Op>, TimeSignatureCommitError> {
    let new_time_signature =
        parse_time_signature_text(text).ok_or(TimeSignatureCommitError::Invalid)?;
    let old_time_signature = project.time_signature;
    if old_time_signature == new_time_signature && project.time_signature_map.is_empty() {
        return Err(TimeSignatureCommitError::SameValue);
    }
    // 走带在 0 处改拍号 = 改工程起始拍号；走带在非零位置改拍号 = 从**下一小节**
    // 起插入拍号映射点，保留此前小节的旧拍号（ISS-MXWCMHU7-B66DED：旧实现同时改全局
    // 拍号会把全工程从 tick 0 重排成单一新拍号）。
    if playhead == 0 {
        return Ok(vec![yeban_model::Op::SetTimeSignature {
            old_time_signature,
            new_time_signature,
        }]);
    }
    let current_grid =
        yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map)
            .ok_or(TimeSignatureCommitError::NoLanding)?;
    let current_bar = current_grid.position_at(playhead).bar;
    let change_tick = current_grid
        .bar_start_tick(current_bar.saturating_add(1))
        .filter(|tick| *tick > 0)
        .ok_or(TimeSignatureCommitError::NoLanding)?;
    let old_point = project.time_signature_map.get(&change_tick).copied();
    if old_point == Some(new_time_signature) {
        return Err(TimeSignatureCommitError::SameValue);
    }
    Ok(vec![yeban_model::Op::SetTimeSignaturePoint {
        tick: change_tick,
        old_time_signature: old_point,
        new_time_signature: Some(new_time_signature),
    }])
}

/// ⭐ 拍号敲入的**唯一**提交实现（`ui/transport_bar.slint` 的 `time-signature-commit`）。
pub fn wire_time_signature_commit(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_time_signature_commit(move |text| {
        let ui = try_upgrade_ui!(weak);
        let playhead = playhead_tick(&ui);
        let ops_res = some_or_return!(
            port.with_project(|project| time_signature_commit_ops_for(project, &text, playhead))
        );
        let ops = match ops_res {
            Ok(ops) => ops,
            Err(error) => {
                eprintln!("[yeban-app] 拍号敲入被拒绝（{text:?}，{error:?}）⇒ 没有提交");
                let notice = match error {
                    TimeSignatureCommitError::Invalid => crate::trf!(
                        "拍号无效：{}（请用 分子/分母，分子 1–32，分母 1/2/4/8/16/32）",
                        text.trim()
                    ),
                    TimeSignatureCommitError::SameValue => {
                        crate::trf!("拍号未改变：已经是 {}", text.trim())
                    }
                    TimeSignatureCommitError::NoLanding => {
                        crate::trf!("拍号无法落点：{}（新网格算不出下一小节）", text.trim())
                    }
                };
                report_notice(&ui, &notice, true);
                refresh_undo_window(&ui, &port, true);
                return;
            }
        };
        let map_point = ops.iter().find_map(|op| match op {
            yeban_model::Op::SetTimeSignaturePoint {
                tick,
                new_time_signature: Some(ts),
                ..
            } => Some((*tick, *ts)),
            _ => None,
        });
        if aether_commit(&ui, &port, ops, "aether: 拍号") {
            let notice = if let Some((tick, ts)) = map_point {
                let bar = port
                    .with_project(|project| {
                        yeban_model::BarGrid::new(
                            project.time_signature,
                            &project.time_signature_map,
                        )
                        .map(|grid| grid.position_at(tick).bar.saturating_add(1))
                    })
                    .flatten()
                    .unwrap_or(1);
                crate::trf!(
                    "已在第 {} 小节插入拍号 {}（起始拍号不变）",
                    bar,
                    format!("{}/{}", ts.numerator, ts.denominator)
                )
            } else {
                crate::tr!(
                    "拍号已修改：小节线按新拍号重排；已有片段的绝对 tick 不变，不会自动搬移。"
                )
            };
            report_notice(&ui, &notice, false);
        }
    });
}

/// ⭐ **这个动作要不要动引擎**（⭐ 任务单 `#212`：`wire_keys` **借不借宿主**的唯一判据）。
#[must_use]
pub fn action_needs_engine(action: Action) -> bool {
    matches!(action, Action::ToggleMetronome)
}

/// 把界面的**键盘事件源**接到动作上（`N2` 裁决 **(1)**：GUI 绑**逻辑键**）。
pub fn wire_keys(
    ui: &MainWindow,
    context: Rc<RefCell<InputContext>>,
    undo: Option<Rc<UndoPort>>,
    engine: Option<Rc<RefCell<EngineHost>>>,
    project: Option<SharedProject>,
) {
    let weak = slint::ComponentHandle::as_weak(ui);
    let track_header_focus_context = Rc::clone(&context);
    ui.on_track_header_keyboard_focus(move |index| {
        if index >= 0 {
            track_header_focus_context
                .borrow_mut()
                .set_focus(Focus::MainCanvas);
        }
    });
    ui.on_key_action(move |text, shift, ctrl, alt, meta| -> bool {
        let ui = upgrade_ui!(weak, false);
        // T-FIX-2015988：键盘输入派发入口的 RAII 计时。按键解析与动作执行都在主线程，
        // 长任务此前只以心跳样本出现、无法归属；此后整段派发留一条 `main_task` 样本。
        let _input_scope = crate::ui_timing::TimingScope::new("input.key_action");
        let modifiers = Modifiers {
            ctrl,
            shift,
            alt,
            meta,
        };
        // T-FIX-2019371：合成态与 Ctrl 字母控制字符形态都在 input.rs 的
        // 事件文本入口一次判清，这里不再先解析逻辑键（非 ASCII 合成键
        // 解不出逻辑键，先解析会绕过 ConsumedByIme）。
        let resolution = some_or_return!(
            context.borrow().resolve_event_text(text.as_str(), modifiers),
            false
        );
        match resolution {
            Resolution::PassThrough => false,
            Resolution::ConsumedByIme => true,
            Resolution::Action(action) => {
                if !action_needs_engine(action) {
                    return apply_action(&ui, undo.as_ref(), None, action);
                }
                if undo.is_some() {
                    return apply_action(&ui, undo.as_ref(), None, action);
                }
                match (engine.as_ref(), project.as_ref()) {
                    (Some(host), Some(project)) => match host.try_borrow_mut() {
                        Ok(mut host) => {
                            let project_guard = project.borrow();
                            let mut context = EngineCommandContext {
                                host: &mut host,
                                project: &project_guard,
                                metronome_on: None,
                            };
                            apply_action(&ui, undo.as_ref(), Some(&mut context), action)
                        }
                        Err(_) => {
                            report_notice(&ui, &crate::tr!("这一步暂时没执行：音频引擎正忙（可能在渲染或导出）。等它停下再点一次。"), true);
                            false
                        }
                    },
                    _ => apply_action(&ui, undo.as_ref(), None, action),
                }
            }
        }
    });
}

/// T-FIX-738：录音进行中的保存**一律拒绝**，并把原因留在 `save-status` 上。
pub(super) fn refuse_save_while_recording(ui: &MainWindow) -> bool {
    if !recording_in_progress() {
        return false;
    }
    ui.set_save_status("保存被拒绝：正在录音，请先停止录音再保存（本次没有写入任何内容）".into());
    true
}

/// T-FIX-2016205：保存对话框返回后，先还原 8.3 短名/补长名前缀，再进入覆盖
/// 判断与后台写盘。失败必须当场响亮报出，不能带着短名继续写。
pub(super) fn normalize_save_target_with_notice(
    ui: &MainWindow,
    path: std::path::PathBuf,
) -> Option<std::path::PathBuf> {
    match crate::path_normalize::normalize_save_target(&path) {
        Ok(path) => Some(path),
        Err(error) => {
            let message = crate::trf!("保存落点不可用：{}", error);
            ui.set_save_status(message.as_str().into());
            ui.set_save_succeeded(false);
            report_notice(ui, &message, true);
            None
        }
    }
}

/// 另存为 / 未命名工程保存的**默认文件名**：取工程标题，清洗成跨平台可用的文件名。
#[must_use]
pub fn default_project_file_name(title: &str) -> String {
    let mut cleaned = String::with_capacity(title.len());
    for ch in title.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push(' ');
        } else {
            cleaned.push(ch);
        }
    }
    let mut stem: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if stem.to_ascii_lowercase().ends_with(".yeban") {
        stem.truncate(stem.len() - 6);
    }
    let stem = stem.trim().trim_end_matches('.').trim();
    let mut stem: String = stem.chars().take(100).collect();
    while stem.ends_with(' ') || stem.ends_with('.') {
        stem.pop();
    }
    if stem.is_empty() {
        return "project.yeban".to_owned();
    }
    // T-FIX-2016002：新建空工程的模型标题是 `Untitled`，直接拿它当文件名会让
    // 用户看到一个英文占位名；与界面里的“未命名工程”口径对齐。
    if stem.eq_ignore_ascii_case("untitled") {
        stem = crate::tr!("未命名工程");
    }
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        stem.insert(0, '_');
    }
    format!("{stem}.yeban")
}

/// **保存对话框的起始目录**：已有落点用工程所在目录；未命名工程回落到文档目录，
/// **不能**沿用上一次“导入素材”留下的目录（T-FIX-2016002：ISS-MXFMER7J-867EF6）。
pub(super) fn project_save_start_dir(
    current_target: Option<&std::path::Path>,
    documents: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    current_target
        .and_then(std::path::Path::parent)
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(std::path::Path::to_path_buf)
        .or_else(|| default_project_save_dir_from(documents))
}

/// 文档目录下已有 `Yeban` 子目录时优先用它，否则用文档目录本身。
pub(super) fn default_project_save_dir_from(
    documents: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let documents = documents?;
    let yeban = documents.join("Yeban");
    Some(if yeban.is_dir() { yeban } else { documents })
}

/// 保存未落盘（取消 / 无可用对话框）时的当场可见反馈：保存格 + toast + 日志。
/// 信号终结（`finish_save_entry`）留调用方——Save As 无等待其信号的调用方，
/// 不得抢先终结异步「先保存再打开/退出」挂起的 `PENDING_POST_SAVE` 回调。
pub(super) fn report_save_not_saved(ui: &MainWindow, message: &str, log: &str) {
    ui.set_save_status(message.into());
    ui.set_save_succeeded(false);
    report_notice(ui, message, false);
    eprintln!("[yeban-app] {log}");
}

/// 端点看护判决的判据（T-FIX-2019427）：`Invalidated` 必须先给后端流线程的原地
/// 自愈留出宽限，宽限用尽才由应用层接管；其余判决口径一个不变。
#[cfg(test)]
mod endpoint_watch_tests {
    use super::*;
    use yeban_engine::device::EndpointHealth;

    fn invalidated() -> EndpointHealth {
        EndpointHealth::Invalidated {
            kind: "device-invalidated",
        }
    }

    #[test]
    fn invalidated_waits_out_the_backend_self_heal_then_the_app_takes_over() {
        let mut watch = DeviceWatch::default();
        for tick in 1..DEVICE_WATCH_INVALIDATED_GRACE {
            let (rebuild, line) = endpoint_watch_step(&mut watch, &invalidated(), None);
            assert!(
                !rebuild,
                "tick {tick} must stay inside the grace window: {line}"
            );
            assert!(!line.contains("action=take-over"), "{line}");
        }
        let (rebuild, line) = endpoint_watch_step(&mut watch, &invalidated(), None);
        assert!(rebuild, "the app must take over after the grace: {line}");
        assert!(
            line.contains("state=invalidated") && line.contains("action=take-over"),
            "{line}"
        );
        assert!(
            line.contains(&format!("ticks={DEVICE_WATCH_INVALIDATED_GRACE}")),
            "{line}"
        );
    }

    #[test]
    fn a_recovered_endpoint_resets_the_invalidated_streak_and_backoff() {
        let mut watch = DeviceWatch::default();
        for _ in 0..DEVICE_WATCH_INVALIDATED_GRACE {
            endpoint_watch_step(&mut watch, &invalidated(), None);
        }
        assert_eq!(watch.invalidated_streak, DEVICE_WATCH_INVALIDATED_GRACE);
        watch.failures = 4;
        watch.next_attempt = Some(std::time::Instant::now());
        let (rebuild, _) = endpoint_watch_step(&mut watch, &EndpointHealth::Ok, None);
        assert!(!rebuild);
        assert_eq!(watch.invalidated_streak, 0);
        assert_eq!(
            watch.failures, 0,
            "a healthy tick clears the backoff counter"
        );
        assert!(watch.next_attempt.is_none());

        let (rebuild, _) = endpoint_watch_step(&mut watch, &invalidated(), None);
        assert!(
            !rebuild,
            "a fresh invalidation must start a fresh grace, not rebuild at once"
        );
    }

    #[test]
    fn the_other_watch_limits_keep_their_ticks() {
        let mut watch = DeviceWatch::default();
        let changed = EndpointHealth::DefaultChanged {
            from: "a".to_owned(),
            to: "b".to_owned(),
        };
        assert!(!endpoint_watch_step(&mut watch, &changed, None).0);
        assert!(endpoint_watch_step(&mut watch, &changed, None).0);

        let mut watch = DeviceWatch::default();
        for _ in 0..DEVICE_WATCH_UNKNOWN_LIMIT - 1 {
            assert!(!endpoint_watch_step(&mut watch, &EndpointHealth::Unknown, None).0);
        }
        assert!(endpoint_watch_step(&mut watch, &EndpointHealth::Unknown, None).0);

        let gone = EndpointHealth::DeviceGone {
            id: "wasapi:x".to_owned(),
        };
        let mut watch = DeviceWatch::default();
        assert!(!endpoint_watch_step(&mut watch, &gone, None).0);
        assert!(endpoint_watch_step(&mut watch, &gone, None).0);
    }

    /// T-FIX-2019479 B1/D2：default-changed / device-gone / unknown 的用户提示
    /// 必须等确认拍（重建判定成立）才投，首拍只写机器行；同一行只投一次；
    /// unknown 与 invalidated/stalled 同句；invalidated 自愈宽限内即时提示。
    #[test]
    fn confirm_gated_notices_wait_for_the_rebuild_tick() {
        let changed = EndpointHealth::DefaultChanged {
            from: "a".to_owned(),
            to: "b".to_owned(),
        };
        let gone = EndpointHealth::DeviceGone {
            id: "wasapi:x".to_owned(),
        };
        for health in [changed, gone] {
            let mut watch = DeviceWatch::default();
            let (rebuild, line) = endpoint_watch_step(&mut watch, &health, None);
            assert!(!rebuild, "{line}");
            assert!(
                device_watch_notice_due(&mut watch, rebuild, &line).is_none(),
                "first beat must not notify: {line}"
            );
            let (rebuild, line) = endpoint_watch_step(&mut watch, &health, None);
            assert!(rebuild, "{line}");
            assert!(
                device_watch_notice_due(&mut watch, rebuild, &line).is_some(),
                "confirm beat must notify: {line}"
            );
            assert!(
                device_watch_notice_due(&mut watch, rebuild, &line).is_none(),
                "same line must not re-notify during backoff: {line}"
            );
            // 恢复后清去重：下一轮同类事件重新提示。
            let (rebuild, line) = endpoint_watch_step(&mut watch, &EndpointHealth::Ok, None);
            assert!(device_watch_notice_due(&mut watch, rebuild, &line).is_none());
            let (rebuild, line) = endpoint_watch_step(&mut watch, &health, None);
            assert!(device_watch_notice_due(&mut watch, rebuild, &line).is_none());
            let (rebuild, line) = endpoint_watch_step(&mut watch, &health, None);
            assert!(device_watch_notice_due(&mut watch, rebuild, &line).is_some());
        }

        // Unknown：3 拍确认前无提示，确认拍给出与 invalidated 逐字同句。
        let mut watch = DeviceWatch::default();
        for _ in 0..DEVICE_WATCH_UNKNOWN_LIMIT - 1 {
            let (rebuild, line) = endpoint_watch_step(&mut watch, &EndpointHealth::Unknown, None);
            assert!(!rebuild, "{line}");
            assert!(device_watch_notice_due(&mut watch, rebuild, &line).is_none());
        }
        let (rebuild, line) = endpoint_watch_step(&mut watch, &EndpointHealth::Unknown, None);
        assert!(rebuild, "{line}");
        let unknown_notice = device_watch_notice_due(&mut watch, rebuild, &line)
            .expect("unknown confirm beat must notify");
        let invalidated_notice = device_watch_user_notice("DEVICE-ENDPOINT state=invalidated")
            .expect("invalidated notice exists");
        let stalled_notice = device_watch_user_notice("DEVICE-ENDPOINT state=stalled")
            .expect("stalled notice exists");
        assert_eq!(unknown_notice, invalidated_notice);
        assert_eq!(stalled_notice, invalidated_notice);

        // Invalidated 宽限内即时提示（后端已在原地自愈），不被确认门控延迟。
        let mut watch = DeviceWatch::default();
        let (rebuild, line) = endpoint_watch_step(&mut watch, &invalidated(), None);
        assert!(!rebuild, "{line}");
        assert!(
            device_watch_notice_due(&mut watch, rebuild, &line).is_some(),
            "invalidated self-heal notice is immediate: {line}"
        );
    }

    #[test]
    fn the_backoff_still_grows_to_the_thirty_second_cap() {
        let steps: Vec<u64> = (1..=7)
            .map(|failures| device_watch_backoff(failures).as_secs())
            .collect();
        assert_eq!(steps, vec![1, 2, 4, 8, 16, 30, 30]);
    }
}

#[cfg(test)]
mod record_key_blocked_tests {
    use super::record_key_blocked_text;

    /// T-FIX-2019869 红对照：文案被清空或两态合并时必红。
    ///
    /// 守三件事：两种拦截理由各自给出非空文案；两态文案可区分（用户能看出是
    /// 「还在启动」还是「录音器被占用」）；文案点明「本次按键无效」，不是普通提示。
    #[test]
    fn blocked_record_key_reports_two_distinct_loud_texts() {
        let starting = record_key_blocked_text(true);
        let busy = record_key_blocked_text(false);
        assert!(!starting.trim().is_empty(), "起录中途拦截必须有文案");
        assert!(!busy.trim().is_empty(), "录音器占用拦截必须有文案");
        assert_ne!(starting, busy, "两种拦截理由不能共用一句话");
        for text in [&starting, &busy] {
            assert!(
                text.contains("无效")
                    || text.contains("did nothing")
                    || text.contains("無効")
                    || text.contains("무효")
                    || text.contains("ничего не сделало")
                    || text.contains("wirkungslos")
                    || text.contains("n'a rien fait")
                    || text.contains("no hizo nada")
                    || text.contains("não fez nada"),
                "文案必须说明本次按键无效：{text}"
            );
        }
    }
}

#[cfg(test)]
mod active_tempo_display_tests {
    use super::active_tempo_bpm;
    use yeban_model::YebanProjectV1;

    #[test]
    fn active_bpm_follows_tempo_map_at_playhead() {
        let mut project = YebanProjectV1 {
            bpm: 100.0,
            ..YebanProjectV1::default()
        };
        project.tempo_map.insert(3_840, 140.0);
        project.tempo_map.insert(7_680, 90.0);
        assert_eq!(active_tempo_bpm(&project, 0), 100.0);
        assert_eq!(active_tempo_bpm(&project, 3_839), 100.0);
        assert_eq!(active_tempo_bpm(&project, 3_840), 140.0);
        assert_eq!(active_tempo_bpm(&project, 7_680), 90.0);
    }

    #[test]
    fn active_bpm_uses_base_when_map_empty_and_sanitises_invalid() {
        let project = YebanProjectV1 {
            bpm: 132.0,
            ..YebanProjectV1::default()
        };
        assert_eq!(active_tempo_bpm(&project, 12_345), 132.0);
        let mut bad = project.clone();
        bad.bpm = f64::NAN;
        assert_eq!(active_tempo_bpm(&bad, 0), yeban_model::project::DEFAULT_BPM);
    }
}

#[cfg(test)]
mod follow_viewport_tests {
    use super::follow_viewport_px;

    #[test]
    fn selects_viewport_width_for_split_and_maximized_piano_roll() {
        assert_eq!(follow_viewport_px(800.0, 1200.0, false, false), 800.0);
        assert_eq!(follow_viewport_px(800.0, 1200.0, false, true), 800.0);
        assert_eq!(follow_viewport_px(1200.0, 900.0, false, true), 900.0);
        assert_eq!(follow_viewport_px(0.0, 1112.0, false, true), 1112.0);
        assert_eq!(follow_viewport_px(800.0, 1280.0, true, true), 1280.0);
    }
}

#[cfg(test)]
mod ruler_seek_fine_tests {
    use super::{ruler_seek_tick, ruler_seek_tick_on_grid};

    #[test]
    fn ruler_seek_reaches_sub_beat_ticks_instead_of_snapping_to_bars() {
        // 1 tick/px：x=1200 位于第 1 小节内（4/4 下小节长 3840 tick）。
        let tick = ruler_seek_tick(1200.0, 1, 16_000, 3840).expect("finite seek");
        assert_eq!(tick, 1200, "鼠标应落在精确 tick，而不是吸附到小节边界");
        let on_grid =
            ruler_seek_tick_on_grid(2400.0, 1, 16_000, &[0, 3840, 7680]).expect("finite seek");
        assert_eq!(on_grid, 2400, "拍号图模式也必须能定位到拍内位置");
    }

    #[test]
    fn ruler_seek_clamps_to_span_and_ignores_non_finite_x() {
        assert_eq!(ruler_seek_tick(99_999.0, 1, 3840, 3840), Some(3840));
        assert_eq!(
            ruler_seek_tick_on_grid(99_999.0, 1, 3840, &[0, 3840]),
            Some(3840)
        );
        assert_eq!(ruler_seek_tick(f32::NAN, 1, 3840, 3840), None);
        assert_eq!(ruler_seek_tick_on_grid(f32::INFINITY, 1, 3840, &[0]), None);
    }
}

#[cfg(test)]
mod count_in_transition_tests {
    use super::{
        CountInEnginePort, CountInPrior, CountInSession, MetronomePlan, RecordControl,
        TransportReading, UiRecordOutcome,
    };
    use std::cell::{Cell, RefCell};
    use std::rc::{Rc, Weak};

    struct MockCountInPort {
        ended_priors: RefCell<Vec<(bool, bool)>>,
        transport_ends: Cell<usize>,
    }

    impl MockCountInPort {
        fn new() -> Self {
            Self {
                ended_priors: RefCell::new(Vec::new()),
                transport_ends: Cell::new(0),
            }
        }
    }

    impl CountInEnginePort for MockCountInPort {
        fn begin_count_in(
            &self,
            _plan: MetronomePlan,
            metronome_already_on: bool,
        ) -> Result<CountInPrior, String> {
            Ok(CountInPrior {
                was_playing: false,
                metronome_was_on: metronome_already_on,
            })
        }

        fn end_count_in(&self, prior: CountInPrior) {
            self.ended_priors
                .borrow_mut()
                .push((prior.was_playing, prior.metronome_was_on));
        }

        fn begin_record_transport(&self) -> Result<bool, String> {
            Ok(true)
        }

        fn end_record_transport(&self) {
            self.transport_ends.set(self.transport_ends.get() + 1);
        }

        fn transport_reading(&self) -> Option<TransportReading> {
            None
        }
    }

    fn make_control(port: Rc<MockCountInPort>) -> RecordControl {
        RecordControl {
            recorder: Rc::new(RefCell::new(crate::record_wav::Recorder::new())),
            ui: slint::Weak::default(),
            project: None,
            undo: None,
            plan: crate::record_wav::RecordPlan::production(),
            unique_per_take: Cell::new(false),
            last_take_path: RefCell::new(std::path::PathBuf::new()),
            sample_rate: Cell::new(48_000),
            factory: Rc::new(crate::record_device::SilenceFactory),
            outcome: Rc::new(UiRecordOutcome),
            playhead_tick: Rc::new(|| 0),
            count_in_engine: Some(port),
            engine: None,
            count_in_session: RefCell::new(Some(CountInSession {
                prior: CountInPrior {
                    was_playing: false,
                    metronome_was_on: false,
                },
                end_tick: 3840,
                deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
            })),
            count_in_watch: crate::ui_scheduler::UiTimer::default(),
            record_transport: Cell::new(false),
            target_track: Cell::new(None),
            take_compensation: Cell::new(None),
            track_arms: RefCell::new(Vec::new()),
            pending_landing: RefCell::new(std::collections::VecDeque::new()),
            poll_timer: crate::ui_scheduler::UiTimer::default(),
            self_weak: RefCell::new(Weak::new()),
            input_watchdog: RefCell::new(None),
            live_timer: crate::ui_scheduler::UiTimer::default(),
            live_ui_active: Cell::new(false),
            record_starting: Cell::new(false),
            record_start_timer: crate::ui_scheduler::UiTimer::default(),
            record_risk_last_xrun: Cell::new(0),
            record_risk_xrun_muted_at: Cell::new(None),
            record_risk_last_published: Cell::new(None),
        }
    }

    /// ISS-MY4ZDP0X-71EBAE：倒数结束后继续录音不得停住走带，停止责任移交 record_transport。
    #[test]
    fn finish_count_in_keeps_transport_running_and_transfers_stop_ownership() {
        let port = Rc::new(MockCountInPort::new());
        let control = make_control(Rc::clone(&port));
        control.finish_count_in_into_recording();
        assert_eq!(*port.ended_priors.borrow(), vec![(true, false)]);
        assert!(control.record_transport.get());
        assert_eq!(port.transport_ends.get(), 0);
        control.end_record_transport_for_take();
        assert_eq!(port.transport_ends.get(), 1);
        assert!(!control.record_transport.get());
    }

    /// 倒数期间取消录音：仍应按原始 prior（was_playing=false）立即停住走带。
    #[test]
    fn abort_count_in_restores_original_stopped_transport() {
        let port = Rc::new(MockCountInPort::new());
        let control = make_control(Rc::clone(&port));
        control.end_count_in_session();
        assert_eq!(*port.ended_priors.borrow(), vec![(false, false)]);
        assert!(!control.record_transport.get());
        assert_eq!(port.transport_ends.get(), 0);
    }
}

/// T-FIX-2020659: 标记跳转显现滚动（屏外滚入、屏内不动、内容边界夹紧）。
#[cfg(test)]
mod marker_reveal_scroll_tests {
    use super::marker_reveal_scroll;

    #[test]
    fn offscreen_target_scrolls_into_viewport_with_context_margin() {
        let target_px = 8_000.0;
        let scroll = marker_reveal_scroll(target_px, 1_000.0, 800.0, 10_000.0)
            .expect("屏外目标必须产生滚动");
        assert!(
            target_px >= scroll && target_px <= scroll + 800.0,
            "target={target_px} must be inside [{scroll}, {}]",
            scroll + 800.0
        );
        assert!(
            scroll <= target_px - 16.0,
            "target must retain context margin, scroll={scroll}"
        );
    }

    #[test]
    fn onscreen_target_does_not_scroll() {
        assert_eq!(
            marker_reveal_scroll(1_200.0, 1_000.0, 800.0, 10_000.0),
            None
        );
        assert_eq!(
            marker_reveal_scroll(1_800.0, 1_000.0, 800.0, 10_000.0),
            None,
            "视口边界上的目标也不得无谓跳动"
        );
    }

    #[test]
    fn right_offscreen_target_scrolls_left_and_clamps_to_content_end() {
        let scroll =
            marker_reveal_scroll(2_000.0, 1_000.0, 800.0, 10_000.0).expect("右侧屏外必须滚动");
        assert!(2_000.0 >= scroll && 2_000.0 <= scroll + 800.0);
        let clamped =
            marker_reveal_scroll(9_990.0, 1_000.0, 800.0, 10_000.0).expect("末尾目标必须滚动");
        assert_eq!(clamped, 9_200.0);
        assert!(9_990.0 >= clamped && 9_990.0 <= clamped + 800.0);
    }
}

#[cfg(test)]
mod t20270102_automation_lane_label_refresh_tests {
    use super::should_push_automation_lane_labels;

    /// 暂停编辑（位置不变）但投影标签已变（旧 static 值 / 旧参数名）必须
    /// 推送；位置变化照常推送；两者皆无不推送，避免空闲心跳白写模型。
    #[test]
    fn stale_labels_push_without_position_change() {
        assert!(should_push_automation_lane_labels(false, true));
        assert!(should_push_automation_lane_labels(true, false));
        assert!(should_push_automation_lane_labels(true, true));
        assert!(!should_push_automation_lane_labels(false, false));
    }
}
