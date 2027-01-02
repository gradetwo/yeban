//! 工程保存、打开/新建、模板、启动选择器、拖放导入与音频素材池接线。

#[allow(unused_imports)]
use super::*;

/// 保存 worker 把共享快照变成自有工程（T-FIX-2019839）：快照已独占
/// 时零拷贝取走，仍与会话共享时在 worker 线程深拷贝——UI 线程的
/// 保存入口只搬 Arc 计数，不再整份克隆大工程。
fn owned_from_snapshot(
    snapshot: std::sync::Arc<yeban_model::project::YebanProjectV1>,
) -> yeban_model::project::YebanProjectV1 {
    std::sync::Arc::try_unwrap(snapshot).unwrap_or_else(|shared| (*shared).clone())
}

/// **用户按"保存"的接线**（`ROAD-M4-008` 选项 (a) 剩下的"保存 UI"缺口）。
pub fn wire_save(
    ui: &MainWindow,
    port: SaveStatus,
    live_port: Option<Rc<UndoPort>>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    #[cfg(feature = "in-process-mcp")] authority: Option<crate::mcp_mount::ProjectAuthorityHandle>,
    #[cfg(not(feature = "in-process-mcp"))]
    #[cfg_attr(not(feature = "in-process-mcp"), allow(unused_variables))]
    authority: Option<crate::save_action::AuthorityHandle>,
) {
    wire_save_with_engine(ui, port, live_port, picker, authority, None);
}

/// 与 [`wire_save`] 相同，但**知道这一代的引擎**：落盘成功后把
pub fn wire_save_with_engine(
    ui: &MainWindow,
    port: SaveStatus,
    live_port: Option<Rc<UndoPort>>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    #[cfg(feature = "in-process-mcp")] authority: Option<crate::mcp_mount::ProjectAuthorityHandle>,
    #[cfg(not(feature = "in-process-mcp"))]
    #[cfg_attr(not(feature = "in-process-mcp"), allow(unused_variables))]
    authority: Option<crate::save_action::AuthorityHandle>,
    engine: Option<Rc<RefCell<EngineHost>>>,
) {
    crate::autosave::set_current_target(port.target.clone());
    // T-FIX-2016749：装配时已有磁盘落点（`--open` 打开 / 换工程后重接线）⇒
    // 窗口标题立刻指向该文件，不等下一次投影；用户显式重命名过的标题不覆盖。
    if let Some(target) = port.target.as_deref() {
        let current = ui.get_window_title_base();
        let title = window_title_for(
            ui.get_project_title_explicit(),
            Some(target),
            current.as_str(),
        );
        set_window_title_base(ui, &title);
    }
    let chosen: std::rc::Rc<std::cell::RefCell<Option<std::path::PathBuf>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let picker_save_as = std::rc::Rc::clone(&picker);
    let chosen_save_as = std::rc::Rc::clone(&chosen);
    let title_project_save_as = port.project.clone();
    let title_live_save_as = live_port.clone();
    // T-FIX-2019631：保存取消入口——只置标志，worker 在安全点停下后
    // 经完成闭包响亮报已取消；没有在飞保存时点击无事发生（按钮本就隐藏）。
    let cancel_weak = ui.as_weak();
    ui.on_cancel_save_project(move || {
        let flagged = SAVE_CANCEL_SLOT.with(|slot| {
            slot.borrow().as_ref().is_some_and(|flag| {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                true
            })
        });
        if flagged && let Some(ui) = cancel_weak.upgrade() {
            ui.set_save_cancelling(true);
            ui.set_save_status(crate::tr!("正在取消…").into());
        }
    });
    let weak = ui.as_weak();
    ui.on_save_project(move || {
        let ui = upgrade_ui!(weak);
        mark_save_entry(SaveEntrySignal::Started);
        if refuse_save_while_recording(&ui) {
            finish_save_entry(&ui, SaveEntrySignal::Failed);
            return;
        }
        #[cfg(feature = "in-process-mcp")]
        let authority = authority.clone();
        #[cfg(not(feature = "in-process-mcp"))]
        let authority: Option<crate::save_action::AuthorityHandle> = None;
        let remembered = chosen.borrow().clone();
        let active_target = crate::autosave::current_target();
        let was_unnamed =
            active_target.is_none() && remembered.is_none() && port.target.is_none();
        let previous_target = active_target.clone().or_else(|| port.target.clone());
        let start_dir = project_save_start_dir(active_target.as_deref(), document_dir());
        let target = match remembered.or(active_target).or_else(|| port.target.clone()) {
            Some(path) => Some(path),
            None => {
                if !picker.can_prompt() {
                    apply_save_outcome(
                        &ui,
                        &crate::save_action::SaveOutcome::Failed {
                            stage: crate::save_action::SaveStage::NoTarget,
                            kind: crate::save_action::SaveFailureKind::Other,
                            message: "这个工程还没有磁盘落点，而本装配没有可用的文件对话框；\
                                      请在带对话框的窗口操作，或先用 `--save-as <path>` 指定落点"
                                .to_owned(),
                        },
                    );
                    finish_save_entry(&ui, SaveEntrySignal::Failed);
                    return;
                }
                let title = live_port
                    .as_ref()
                    .and_then(|live| live.with_project(|project| project.title.clone()))
                    .unwrap_or_else(|| port.project.borrow().title.clone());
                let mut request = crate::file_picker::PickerRequest::save(
                    crate::file_picker::PickerTitle::SaveProjectAs.text(),
                    default_project_file_name(&title),
                )
                .with_extensions(["yeban"]);
                if let Some(dir) = start_dir.clone() {
                    request = request.in_directory(dir);
                }
                let picked = picker.choose_save(&request);
                match picked {
                    Some(path) => {
                        let path = crate::file_picker::with_default_extension(path, "yeban");
                        let Some(path) = normalize_save_target_with_notice(&ui, path) else {
                            finish_save_entry(&ui, SaveEntrySignal::Failed);
                            return;
                        };
                        if !crate::file_picker::confirm_replacing(
                            picker.as_ref(),
                            crate::file_picker::OverwriteTarget::Project,
                            port.target.as_deref(),
                            &path,
                        ) {
                            finish_save_entry(&ui, SaveEntrySignal::Cancelled);
                            return;
                        }
                        *chosen.borrow_mut() = Some(path.clone());
                        Some(path)
                    }
                    None => None,
                }
            }
        };
        let Some(target) = target else {
            // T-FIX-2016081：无磁盘落点 + 对话框未返回路径时，旧代码只记一条
            // 线程局部 `Cancelled` 就静默返回——无 toast、无日志、保存格不动。
            // `None` 既可能是用户取消，也可能是当前环境根本没有可用的文件
            // 对话框（无头 Linux 上 rfd 的 portal/zenity 双后端都不可用，
            // `save_file()` 毫秒级直接返回 `None`，对话框从未出现）；两种
            // 情况都必须当场给出可见反馈，不能让用户以为 Ctrl+S 没被收到。
            let message = crate::tr!("保存已取消：没有选择保存位置，工程仍未保存到磁盘");
            report_save_not_saved(
                &ui,
                &message,
                "保存已取消：保存对话框未返回路径（用户取消，或当前环境没有可用的文件对话框）；工程仍未保存到磁盘",
            );
            finish_save_entry(&ui, SaveEntrySignal::Cancelled);
            return;
        };
        // T-FIX-2016749：落点变了（另存为到新文件）与首次保存一样要换标题；
        // 原地保存落点不变，不动标题（显式重命名标题靠下面的 explicit 守卫）。
        let target_changed = previous_target.as_deref() != Some(target.as_path());
        static SAVE_IN_FLIGHT: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if SAVE_IN_FLIGHT
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            announce_save_in_progress(&ui, "正在后台保存工程，请稍候…");
            return;
        }
        // T-FIX-2016750：先把“保存中…”亮到界面上，再做快照/图/资产等预取。
        // 真机上一版 105KB 工程在 live.try_project() 的权威域锁/拷贝上阻塞约
        // 605ms，而提示排在其后；现在 UI 线程只做廉价 Arc 搬运，工程快照改到
        // worker 里从权威句柄取，点击后 100ms 内就能看到忙碌提示。完成/失败时
        // 由 apply_save_outcome 切回“已保存 …”/“保存失败 …”并清进度条。
        ui.set_save_status(crate::tr!("保存中…").into());
        ui.set_module_status_progress(0);
        // T-FIX-2019631：登记本次保存的取消标志并亮出回执行取消入口。
        let save_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        SAVE_CANCEL_SLOT.with(|slot| *slot.borrow_mut() = Some(std::sync::Arc::clone(&save_cancel)));
        ui.set_save_cancelling(false);
        ui.set_save_in_flight(true);
        // T-FIX-2019608/T-FIX-2019839：保存入口 UI 回调不再整份克隆工程。
        // 权威会话在 worker 里供工程；本地路径只搬一份 Arc 快照计数，
        // 深拷贝（若快照仍被会话共享）改到 worker 里发生，提示先重绘。
        #[cfg(feature = "in-process-mcp")]
        let fallback_snapshot = authority.is_none().then(|| port.project.snapshot());
        #[cfg(not(feature = "in-process-mcp"))]
        let fallback_snapshot = Some(port.project.snapshot());
        let worker_graph = live_port.as_ref().map(|live| live.graph_arc());
        let worker_assets = live_port
            .as_ref()
            .map_or_else(Vec::new, |live| live.assets_for_save_shared());
        let proposals = live_port.as_ref().and_then(|live| live.proposals());
        let recovery_missing_proposals_guard_flag = live_port
            .as_ref()
            .map(|live| live.recovery_missing_proposals_guard_flag());
        let (head, saved_undone_for_worker, saved_effective) = match live_port.as_ref() {
            Some(live) => {
                let (display, graph) = live.display_and_graph();
                let effective = crate::dirty_guard::effective_undo_position(
                    &graph,
                    display.head,
                    display.undone,
                );
                (display.head, Some(display.undone), effective)
            }
            None => (None, None, (None, 0)),
        };
        // T-FIX-2019608：指纹（序列化 + SHA-256）改到 worker 里对保存快照
        // 计算，UI 线程点击后只做廉价搬运，忙碌提示能先画出来。
        // T-FIX-2019863：未显式重命名过的工程首次落盘 / 另存为到新落点时，
        // 内部 title 同步为新文件 stem（与窗口标题同一口径、同一判定）；
        // 显式标题不覆盖。活工程的同步等保存成功后在 UI 线程提交（见
        // PENDING_SAVE_TITLE_SYNC），失败/取消不动活工程。
        let adopt_title = save_adopted_title(
            ui.get_project_title_explicit(),
            was_unnamed,
            target_changed,
            &target,
        );
        if let Some(title) = &adopt_title {
            PENDING_SAVE_TITLE_SYNC.with(|slot| {
                *slot.borrow_mut() = Some(PendingSaveTitleSync {
                    live: live_port.clone(),
                    shared: port.project.clone(),
                    title: title.clone(),
                });
            });
        }
        let saved_at = yeban_model::project::now_unix_ms();
        let worker_authority = authority.clone();
        let authority_for_worker = authority;
        #[cfg(not(feature = "in-process-mcp"))]
        let _ = &authority_for_worker;
        let playhead_ticks = playhead_tick(&ui);
        #[cfg(feature = "in-process-mcp")]
        let raw_embedded_entries = live_port
            .as_ref()
            .map_or_else(Vec::new, |live| live.embedded_presets());
        #[cfg(not(feature = "in-process-mcp"))]
        let embedded_presets: Vec<(String, Vec<u8>)> = {
            eprintln!(
                "[yeban-app] 内嵌预设需要 in-process-mcp feature；本次构建未启用，保存不携带内嵌预设"
            );
            Vec::new()
        };
        let save_weak = weak.clone();
        if let Some(eng) = engine.as_ref() {
            PENDING_SAVE_ENGINE.with(|slot| *slot.borrow_mut() = Some(Rc::clone(eng)));
        }
        announce_save_in_progress(
            &ui,
            &format!("正在后台保存工程：{}…", target.display()),
        );
        // T-FIX-2015927：保存进度钩子——worker 线程上的阶段百分比经
        // upgrade_in_event_loop 发回 UI 线程，驱动底栏进度条。
        let save_progress_weak = save_weak.clone();
        let save_progress_hook = move |percent: u8| {
            let weak = save_progress_weak.clone();
            if let Err(error) = weak.upgrade_in_event_loop(move |ui| {
                ui.set_module_status_progress(i32::from(percent));
            }) {
                eprintln!("保存进度上报失败（{percent}%）: {error}");
            }
        };
        let prev_save_worker = take_previous_save_worker();
        let worker_cancel = std::sync::Arc::clone(&save_cancel);
        // T-FIX-2020960：本地保存写盘前会把 worker 副本的 playhead 规范化成 UI 走带值，
        // 但活工程与提交图仍保留原 playhead；保存点快照按活工程基线登记（仅还原该字段），
        // 否则保存后再新增→删除回基线会被内容比较误判为脏。权威路径的保存点另取权威工程。
        let saved_playhead_ticks = live_port
            .as_ref()
            .and_then(|live| live.project_shared())
            .map(|shared| shared.borrow().transport.playhead_ticks)
            .unwrap_or_else(|| port.project.borrow().transport.playhead_ticks);
        let save_handle = std::thread::spawn(move || {
            if let Some(prev) = prev_save_worker {
                let _ = prev.join();
            }
            #[cfg(feature = "in-process-mcp")]
            let (mut worker_project, worker_graph) = match authority_for_worker.as_ref() {
                Some(authority) => match authority.project() {
                    Some(project) => (project, Some(authority.graph_arc())),
                    // 权威会话此刻无活跃工程：没有可保存的快照，如实失败，
                    // 不拿 UI 线程的旧克隆冒充（T-FIX-2019608 起不再预克隆）。
                    None => {
                        SAVE_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
                        let outcome = crate::save_action::SaveOutcome::Failed {
                            stage: crate::save_action::SaveStage::Authority,
                            kind: crate::save_action::SaveFailureKind::Other,
                            message: "保存被拒：控制面会话此刻没有活跃工程，一个字节都没写"
                                .to_owned(),
                        };
                        let early_cancel = std::sync::Arc::clone(&worker_cancel);
                        let _ = save_weak.upgrade_in_event_loop(move |ui| {
                            clear_save_cancel_slot(&early_cancel);
                            PENDING_SAVE_TITLE_SYNC.with(|slot| {
                                let _ = slot.borrow_mut().take();
                            });
                            apply_save_outcome(&ui, &outcome);
                            finish_save_entry(&ui, SaveEntrySignal::Failed);
                        });
                        return;
                    }
                },
                None => (
                    owned_from_snapshot(
                        fallback_snapshot.expect("本地保存路径必有 fallback 快照"),
                    ),
                    worker_graph,
                ),
            };
            #[cfg(not(feature = "in-process-mcp"))]
            let (mut worker_project, worker_graph) = (
                owned_from_snapshot(fallback_snapshot.expect("本地保存路径必有 fallback 快照")),
                worker_graph,
            );
            // T-FIX-2019863：采纳新 stem 的保存把 title 写进落盘快照，
            // 文件内元数据标题即新 stem；指纹按新 title 算，与保存成功后
            // 同步过的活工程同值，刚保存的工程不立刻变脏。
            if let Some(title) = &adopt_title {
                worker_project.title.clone_from(title);
            }
            // T-FIX-2019608：保存点指纹在 worker 里算（改 playhead 之前，
            // 与旧 UI 线程口径同值），完成回执在 UI 线程登记。
            // T-FIX-2020616：保存点指纹与当前文档指纹同口径（折叠提案段），
            // 并记账提案摘要；保存后纯 pending 不再误报脏、未保存提案不漏报。
            let fingerprint = crate::undo::project_fingerprint(&worker_project)
                .ok()
                .map(|fp| crate::undo::document_fingerprint(&fp, proposals.as_deref()));
            let saved_proposals_digest =
                crate::undo::proposals_segment_digest(proposals.as_deref());
            let audible_end = crate::bridge::project_audible_end_tick(&worker_project);
            worker_project.transport.playhead_ticks = Some(if audible_end > 0 {
                playhead_ticks.min(audible_end)
            } else {
                playhead_ticks
            });
            // 插件活实例登记表是 UI 线程 thread-local；当前产品里恒空，
            // 这里保留保存前重抓的调用点，等编辑器真正登记活实例后再改
            // 成“UI 收集状态、worker 应用”的两段式。
            let refresh = crate::plugin_live::refresh_plugin_states_before_save(&mut worker_project);
            if refresh.refreshed > 0 {
                let notice_weak = save_weak.clone();
                let message = format!("已重抓 {} 台插件的最新状态", refresh.refreshed);
                let _ = notice_weak.upgrade_in_event_loop(move |ui| {
                    report_notice(&ui, &message, false);
                });
            }
            if !refresh.failures.is_empty() {
                let notice_weak = save_weak.clone();
                let message = refresh
                    .failures
                    .iter()
                    .map(|(device_name, error)| {
                        format!(
                            "插件状态重抓失败（{device_name}）：{error}。该设备按装载时旧快照保存，工程其余部分不受影响。"
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let _ = notice_weak.upgrade_in_event_loop(move |ui| {
                    report_notice(&ui, &message, true);
                });
            }
            #[cfg(feature = "in-process-mcp")]
            let embedded_presets = {
                fn preset_fault_text(error: &yeban_mcp::domain::error::Fault) -> String {
                    match error {
                        yeban_mcp::domain::error::Fault::Domain { message, .. } => message.clone(),
                        yeban_mcp::domain::error::Fault::Impl { error } => error.message.clone(),
                    }
                }
                let collected = (|| -> Result<Vec<(String, Vec<u8>)>, String> {
                    let embedded = if raw_embedded_entries.is_empty() {
                        std::collections::BTreeMap::new()
                    } else {
                        yeban_mcp::domain::preset::parse_embedded_presets(&raw_embedded_entries)
                            .map_err(|error| preset_fault_text(&error))?
                    };
                    yeban_mcp::domain::preset::collect_embedded_presets(
                        &embedded,
                        &worker_project,
                        true,
                    )
                    .map_err(|error| preset_fault_text(&error))
                })();
                match collected {
                    Ok(presets) => Ok(presets),
                    Err(message) => Err(crate::save_action::SaveOutcome::Failed {
                        stage: crate::save_action::SaveStage::EmbeddedPresets,
                        kind: crate::save_action::SaveFailureKind::Other,
                        message: format!("保存被拒：收集内嵌用户预设失败: {message}"),
                    }),
                }
            };
            #[cfg(not(feature = "in-process-mcp"))]
            let embedded_presets: Result<Vec<(String, Vec<u8>)>, crate::save_action::SaveOutcome> =
                Ok(embedded_presets);
            let (outcome, saved_snapshot) = match embedded_presets {
                Ok(embedded_presets) => {
                    let history_dag = worker_graph.as_ref().map_or_else(Vec::new, |g| {
                        yeban_model::commit::encode_history_dag_with_undone(
                            g,
                            saved_undone_for_worker,
                        )
                    });
                    let request =
                        crate::save_action::SaveRequest::with_history_dag_and_shared_assets(
                            target,
                            worker_project,
                            history_dag,
                            worker_assets,
                        )
                    .with_proposals(proposals)
                    .with_embedded_presets(embedded_presets)
                    .with_recovery_missing_proposals_guard_flag(
                        recovery_missing_proposals_guard_flag,
                    );
                    let outcome = crate::save_action::dispatch_save_cancellable(
                        &request,
                        worker_authority.as_ref(),
                        Some(&save_progress_hook),
                        &worker_cancel,
                    );
                    let saved_snapshot = match &outcome {
                        crate::save_action::SaveOutcome::Saved { .. } => {
                            #[cfg(feature = "in-process-mcp")]
                            let authority_snapshot = worker_authority
                                .as_ref()
                                .and_then(|authority| authority.project())
                                .map(std::sync::Arc::new);
                            #[cfg(not(feature = "in-process-mcp"))]
                            let authority_snapshot: Option<
                                std::sync::Arc<yeban_model::project::YebanProjectV1>,
                            > = None;
                            Some(authority_snapshot.unwrap_or_else(|| {
                                let mut snapshot = request.into_saved_snapshot();
                                std::sync::Arc::make_mut(&mut snapshot)
                                    .transport
                                    .playhead_ticks = saved_playhead_ticks;
                                snapshot
                            }))
                        }
                        crate::save_action::SaveOutcome::Cancelled { .. }
                        | crate::save_action::SaveOutcome::Failed { .. } => None,
                    };
                    (outcome, saved_snapshot)
                }
                Err(failed) => (failed, None),
            };
            let mut warnings = Vec::new();
            if let crate::save_action::SaveOutcome::Saved { path, .. } = &outcome {
                if let Err(message) = crate::autosave::note_saved(path) {
                    warnings.push(format!(
                        "工程已保存，但{message}。下次启动恢复面板仍会列出这份旧草稿；请手动删除它或检查目录权限。"
                    ));
                }
                if let Err(message) = crate::recovery::discard(path) {
                    warnings.push(format!(
                        "工程已保存，但{message}。下次启动会显示恢复副本过期提示；请手动删除它或检查目录权限。"
                    ));
                }
                if let Err(message) = crate::autosave::discard_for_project(path) {
                    warnings.push(format!(
                        "工程已保存，但{message}；下次启动会按主文件时间忽略这份草稿。"
                    ));
                }
                if let Err(message) = crate::autosave::discard_recovered_draft() {
                    warnings.push(format!(
                        "工程已保存，但恢复草稿清理失败：{message}；下次启动可能会再次提示该草稿。"
                    ));
                }
                crate::settings::record_recent_project(path, saved_at);
            }
            SAVE_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
            let completion_cancel = std::sync::Arc::clone(&worker_cancel);
            let _ = save_weak.upgrade_in_event_loop(move |ui| {
                clear_save_cancel_slot(&completion_cancel);
                let signal = match &outcome {
                    crate::save_action::SaveOutcome::Saved { .. } => SaveEntrySignal::Saved,
                    crate::save_action::SaveOutcome::Cancelled { .. } => {
                        SaveEntrySignal::Cancelled
                    }
                    crate::save_action::SaveOutcome::Failed { .. } => SaveEntrySignal::Failed,
                };
                if let crate::save_action::SaveOutcome::Saved { path, .. } = &outcome {
                    super::tracks_mixer::cancel_pending_recovery_scan(&ui);
                    PENDING_SAVE_ENGINE.with(|slot| {
                        if let Some(eng) = slot.borrow_mut().take() {
                            eng.borrow_mut().set_project_path(Some(path.clone()));
                        }
                    });
                    if let Some(previous_target) = crate::autosave::current_target()
                        && previous_target != *path
                    {
                        let _ = crate::autosave::discard_for_project(&previous_target);
                        let _ = crate::recovery::discard(&previous_target);
                    }
                    crate::autosave::set_current_target(Some(path.clone()));
                    if let Err(lock_err) = crate::project_lock::acquire_session_lock(path) {
                        eprintln!(
                            "warning: failed to hold session lock after save {}: {lock_err}",
                            path.display()
                        );
                    }
                    if let Some(snapshot) = saved_snapshot {
                        remember_saved_project(snapshot);
                    }
                    // T-FIX-2019863 + #8：先提交标题同步但不急着刷新脏状态，
                    // 等 `dirty_guard::mark_saved(saved_head)` 落地后再刷新 UI 与绿色已保存状态，
                    // 避免 `refresh_save_status_after_edit` 用旧 saved_head 把状态栏覆写回红字「有未保存改动」。
                    let title_sync = PENDING_SAVE_TITLE_SYNC
                        .with(|slot| slot.borrow_mut().take())
                        .and_then(|pending| commit_pending_save_title_sync(&ui, pending));
                    let (saved_head, saved_eff, synced_live) = match title_sync {
                        Some((new_head, live)) => (Some(new_head), (Some(new_head), 0), Some(live)),
                        None => (head, saved_effective, None),
                    };
                    crate::dirty_guard::mark_saved_at(saved_head, saved_eff);
                    crate::dirty_guard::mark_saved_fingerprint(fingerprint);
                    crate::dirty_guard::mark_saved_proposals_digest(Some(
                        saved_proposals_digest,
                    ));
                    if let Some(live) = synced_live.as_ref() {
                        refresh_undo_window(&ui, live, true);
                    }
                    apply_save_outcome(&ui, &outcome);
                    if let Some(live) = synced_live.as_ref()
                        && live.display().head != saved_head
                    {
                        refresh_save_status_after_edit(&ui, live);
                    }
                    for warning in warnings {
                        report_notice(&ui, &warning, true);
                    }
                } else {
                    apply_save_outcome(&ui, &outcome);
                    PENDING_SAVE_ENGINE.with(|slot| {
                        let _ = slot.borrow_mut().take();
                    });
                    // T-FIX-2019863：保存失败/取消，活工程 title 不动。
                    PENDING_SAVE_TITLE_SYNC.with(|slot| {
                        let _ = slot.borrow_mut().take();
                    });
                }
                finish_save_entry(&ui, signal);
            });
        });
        record_save_worker(save_handle);
    });

    on_ui!(ui, on_save_project_as, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        if refuse_save_while_recording(&ui) {
            return;
        }
        let title = title_live_save_as
            .as_ref()
            .and_then(|live| live.with_project(|project| project.title.clone()))
            .unwrap_or_else(|| title_project_save_as.borrow().title.clone());
        let current_target = crate::autosave::current_target();
        // T-FIX-2016162：本装配没有可用的文件对话框时，`choose_save` 不会弹框、
        // 直接返回 `None`——旧代码经 `some_or_return!` 静默返回，与 T-FIX-2016081
        // 修过的 Ctrl+S 臂相反，这里无 toast、无日志、保存格不动，用户以为
        // “另存为”根本没被收到。先判 `can_prompt`，把“没对话框”与“用户取消”
        // 区分开，两种情况都当场给出可见反馈。
        if !picker_save_as.can_prompt() {
            let message =
                crate::tr!("另存为失败：当前环境没有可用的文件对话框，工程仍未保存到磁盘");
            report_save_not_saved(
                &ui,
                &message,
                "另存为失败：当前环境没有可用的文件对话框；工程仍未保存到磁盘",
            );
            return;
        }
        let request = save_as_picker_request(current_target.as_deref(), &title);
        let picked = picker_save_as.choose_save(&request);
        let Some(path) = picked else {
            // T-FIX-2016162：对话框未返回路径（用户取消，或 rfd 后端在当前环境
            // 静默返回 `None`）时，旧代码只 `some_or_return!` 就静默返回——无
            // toast、无日志、保存格不动。两种情况都必须当场给出可见反馈，不能
            // 让用户以为“另存为”没被收到（与 T-FIX-2016081 的 Ctrl+S 臂同款）。
            let message = crate::tr!("另存为已取消：没有选择保存位置，工程仍未保存到磁盘");
            report_save_not_saved(
                &ui,
                &message,
                "另存为已取消：保存对话框未返回路径（用户取消，或当前环境没有可用的文件对话框）；工程仍未保存到磁盘",
            );
            return;
        };
        let path = crate::file_picker::with_default_extension(path, "yeban");
        let Some(path) = normalize_save_target_with_notice(&ui, path) else {
            return;
        };
        if !crate::file_picker::confirm_replacing(
            picker_save_as.as_ref(),
            crate::file_picker::OverwriteTarget::Project,
            current_target.as_deref(),
            &path,
        ) {
            return;
        }
        *chosen_save_as.borrow_mut() = Some(path);
        ui.invoke_save_project();
    });
}

/// ⭐ T-FIX-2006516：构造「另存为」保存对话框请求（纯函数，单测与生产共用）。
pub(super) fn save_as_picker_request(
    current_target: Option<&std::path::Path>,
    project_title: &str,
) -> crate::file_picker::PickerRequest {
    let raw_name = current_target
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| default_project_file_name(project_title));
    let file_name = raw_name
        .strip_suffix(".yeban")
        .filter(|stem| !stem.is_empty())
        .unwrap_or(&raw_name)
        .to_owned();
    let mut request = crate::file_picker::PickerRequest::save(
        crate::file_picker::PickerTitle::SaveProjectAs.text(),
        file_name,
    )
    .with_extensions(["yeban"]);
    if let Some(dir) = project_save_start_dir(current_target, document_dir()) {
        request = request.in_directory(dir);
    }
    request
}

/// T-FIX-2019564 P8：构造「新建工程」保存对话框请求（纯函数，单测与生产共用）。
/// 起始目录与预填名与另存为同口径：文档目录（`Yeban` 子目录优先）+
/// 未命名工程名；旧接线无目录、硬编码 `project.yeban`，对话框默认落到
/// 程序包目录。
pub(super) fn new_project_picker_request() -> crate::file_picker::PickerRequest {
    let mut request = crate::file_picker::PickerRequest::save(
        crate::file_picker::PickerTitle::NewProject.text(),
        default_project_file_name("Untitled"),
    )
    .with_extensions(["yeban"]);
    if let Some(dir) = project_save_start_dir(None, document_dir()) {
        request = request.in_directory(dir);
    }
    request
}

#[cfg(test)]
mod save_picker_tests {
    use super::{
        default_project_file_name, default_project_save_dir_from, new_project_picker_request,
        project_save_start_dir, save_as_picker_request,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn untitled_project_prefills_localized_file_name() {
        assert_eq!(default_project_file_name("Untitled"), "未命名工程.yeban");
        assert_eq!(
            default_project_file_name("untitled.yeban"),
            "未命名工程.yeban"
        );
    }

    #[test]
    fn untitled_project_save_starts_in_documents_not_import_dir() {
        let request = save_as_picker_request(None, "Untitled");
        assert_eq!(
            request.file_name.as_deref(),
            Some("未命名工程"),
            "未命名工程必须预填中文文件名"
        );
        let directory = request
            .directory
            .expect("未命名工程保存必须显式给起始目录，不能沿用上一次导入目录");
        assert!(
            !directory
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("fixtures"),
            "保存起始目录不得落到导入 fixtures：{}",
            directory.display()
        );
    }

    #[test]
    fn new_project_dialog_starts_in_documents_with_untitled_name() {
        let request = new_project_picker_request();
        assert_eq!(
            request.file_name.as_deref(),
            Some("未命名工程.yeban"),
            "新建工程必须预填未命名工程名，不得硬编码 project.yeban"
        );
        let directory = request
            .directory
            .expect("新建工程保存必须显式给起始目录，不能落到程序包目录");
        let shown = directory.to_string_lossy().to_ascii_lowercase();
        assert!(
            !shown.contains("assets") && !shown.contains("fixtures"),
            "新建工程起始目录不得落到程序包 assets：{}",
            directory.display()
        );
    }

    #[test]
    fn existing_target_keeps_its_project_directory() {
        let target = PathBuf::from("work").join("MyProject.yeban");
        let request = save_as_picker_request(Some(&target), "Untitled");
        assert_eq!(request.file_name.as_deref(), Some("MyProject"));
        assert_eq!(request.directory.as_deref(), Some(Path::new("work")));
    }

    #[test]
    fn save_start_dir_prefers_existing_target_then_documents() {
        let root = std::env::temp_dir().join(format!(
            "yeban-save-default-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let documents = root.join("Documents");
        std::fs::create_dir_all(&documents).unwrap();

        assert_eq!(
            project_save_start_dir(None, Some(documents.clone())),
            Some(documents.clone())
        );

        let yeban_dir = documents.join("Yeban");
        std::fs::create_dir_all(&yeban_dir).unwrap();
        assert_eq!(
            default_project_save_dir_from(Some(documents.clone())),
            Some(yeban_dir)
        );

        let target = root.join("Work").join("Project.yeban");
        assert_eq!(
            project_save_start_dir(Some(&target), Some(documents)),
            Some(root.join("Work"))
        );

        std::fs::remove_dir_all(root).unwrap();
    }
}

/// 一次保存的**界面回执**（T-FIX-2020587：按 `lang` 查表，不再写死中文）。
pub(super) fn saved_status_text_in(
    lang: Language,
    path: &std::path::Path,
    bytes: usize,
    by_authority: bool,
    missing: &[String],
    warning: Option<&str>,
) -> String {
    let writer = if by_authority {
        crate::i18n::tr_in(lang, "经控制面会话写盘（唯一写者）")
    } else {
        crate::i18n::tr_in(lang, "本地原子写")
    };
    let path_text = path.display().to_string();
    let bytes_text = bytes.to_string();
    if missing.is_empty() {
        if let Some(warning) = warning {
            return crate::i18n::trf_in(
                lang,
                "已保存（持久化警告：{}）· {} 字节 → {}（{}）",
                &[warning.to_owned(), bytes_text, path_text, writer],
            );
        }
        return crate::i18n::trf_in(
            lang,
            "已保存 {} 字节 → {}（{}）",
            &[bytes_text, path_text, writer],
        );
    }
    crate::i18n::trf_in(
        lang,
        "缺失 {} 件样本，首条原因：{} · 已保存 {} 字节 → {}（{}）",
        &[
            missing.len().to_string(),
            missing.first().cloned().unwrap_or_default(),
            bytes_text,
            path_text,
            writer,
        ],
    )
}

/// [`crate::save_action::SaveOutcome`] → 状态栏保存格文本（指定语言）。
pub(super) fn save_outcome_status_text(
    lang: Language,
    outcome: &crate::save_action::SaveOutcome,
) -> String {
    match outcome {
        crate::save_action::SaveOutcome::Saved {
            path,
            bytes,
            by_authority,
            missing,
            warning,
        } => saved_status_text_in(
            lang,
            path,
            *bytes,
            *by_authority,
            missing,
            warning.as_deref(),
        ),
        crate::save_action::SaveOutcome::Cancelled { .. } => {
            crate::i18n::tr_in(lang, "保存已取消：没有写盘，工程改动仍未保存")
        }
        crate::save_action::SaveOutcome::Failed { kind, message, .. } => {
            save_failure_status_text(message, *kind, lang)
        }
    }
}

/// 状态栏保存格的**事实快照**（T-FIX-2020587）：只存事实，渲染时按当前语言查表；
/// 切换界面语言只重渲染，不改变保存态。
#[derive(Clone)]
pub(super) enum SaveStatusFact {
    Opened { path: String },
    Saved { path: String },
    Dirty,
    Unsaved,
    RecoveredDraft,
    RecoveredDraftNoTarget,
    Outcome(Box<crate::save_action::SaveOutcome>),
}

impl SaveStatusFact {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match self {
            Self::Opened { path } => {
                crate::i18n::trf_in(lang, "已打开：{}", std::slice::from_ref(path))
            }
            Self::Saved { path } => {
                crate::i18n::trf_in(lang, "已保存：{}", std::slice::from_ref(path))
            }
            Self::Dirty => crate::i18n::tr_in(lang, "有未保存改动（尚未写盘）"),
            Self::Unsaved => crate::i18n::tr_in(lang, "未保存（当前工程尚未保存到磁盘）"),
            Self::RecoveredDraft => crate::i18n::tr_in(lang, "已恢复未保存草稿（请立即保存）"),
            Self::RecoveredDraftNoTarget => crate::i18n::tr_in(
                lang,
                "当前会话是从草稿恢复的，还没有磁盘落点，请先「保存」或「另存为」",
            ),
            Self::Outcome(outcome) => save_outcome_status_text(lang, outcome),
        }
    }
}

thread_local! {
    /// 状态栏保存格最近一次落下的保存态事实（UI 线程读写）。
    static SAVE_STATUS_FACT: std::cell::RefCell<Option<SaveStatusFact>> =
        const { std::cell::RefCell::new(None) };
    /// 待审提案条数（状态栏保存格附带披露；与 Musical PR 抽屉同源）。
    static SAVE_STATUS_PENDING_PROPOSALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 待审提案计数的**唯一**文案入口（状态栏保存格与 AI 抽屉读同一串）：
/// 数量 1 用单数词条，其余用复数词条；中文/日文/韩文与复数同形。
#[must_use]
pub(crate) fn pending_proposal_count_text_in(lang: Language, count: usize) -> String {
    if count == 1 {
        crate::i18n::tr_in(lang, "待审提案 1 条")
    } else {
        crate::i18n::trf_in(lang, "待审提案 {} 条", &[count.to_string()])
    }
}

/// 保存格渲染：事实文本 + 有待审提案时附带同词表的 pending 计数。
fn render_save_status(fact: &SaveStatusFact, lang: Language) -> String {
    let base = fact.render(lang);
    let pending = SAVE_STATUS_PENDING_PROPOSALS.with(std::cell::Cell::get);
    if pending == 0 {
        base
    } else {
        format!("{base} · {}", pending_proposal_count_text_in(lang, pending))
    }
}

/// 写保存格：落事实快照并按当前语言渲染。
pub(super) fn set_save_status_fact(ui: &MainWindow, fact: SaveStatusFact, succeeded: bool) {
    let text = render_save_status(&fact, current_language());
    let title_dirty = match &fact {
        SaveStatusFact::Dirty
        | SaveStatusFact::RecoveredDraft
        | SaveStatusFact::RecoveredDraftNoTarget => Some(true),
        SaveStatusFact::Opened { .. } | SaveStatusFact::Saved { .. } | SaveStatusFact::Unsaved => {
            Some(false)
        }
        SaveStatusFact::Outcome(outcome) => matches!(
            outcome.as_ref(),
            crate::save_action::SaveOutcome::Saved { .. }
        )
        .then_some(false),
    };
    SAVE_STATUS_FACT.with(|slot| *slot.borrow_mut() = Some(fact));
    ui.set_save_status(text.into());
    ui.set_save_succeeded(succeeded);
    if let Some(dirty) = title_dirty {
        set_window_title_dirty(ui, dirty);
    }
}

/// 语言切换时按新语言重渲染状态栏保存格与 AI 抽屉的待审计数。
pub(super) fn refresh_save_status_language(ui: &MainWindow) {
    let lang = current_language();
    let pending = SAVE_STATUS_PENDING_PROPOSALS.with(std::cell::Cell::get);
    ui.set_pending_proposal_count_text(pending_proposal_count_text_in(lang, pending).into());
    SAVE_STATUS_FACT.with(|slot| {
        if let Some(fact) = slot.borrow().as_ref() {
            ui.set_save_status(render_save_status(fact, lang).into());
        }
    });
}

/// 语言切换时重投影底栏的保存状态与常驻提示（单一入口，供 `apply_language`
/// 统一调用，避免各状态面各写一份重渲染逻辑）：
/// - 保存格：按保存事实（`SaveStatusFact`）重渲染；
/// - 结构化模块回执：按当前语言重新 humanize，仅当回执仍是当前底栏内容；
/// - 自动保存常驻提示：按 `tracks_mixer::AutosaveNoticeFact` 重渲染。
pub(super) fn refresh_bottom_status_language(ui: &MainWindow) {
    refresh_save_status_language(ui);
    refresh_module_receipt_language(ui);
    super::tracks_mixer::refresh_autosave_notice_language(ui);
}

struct ModuleReceiptFact {
    receipt: String,
    rendered: String,
}

thread_local! {
    /// 最近一次写入底栏的结构化回执与当时渲染文本；仅 UI 线程读写。
    static MODULE_RECEIPT_FACT: std::cell::RefCell<Option<ModuleReceiptFact>> =
        const { std::cell::RefCell::new(None) };
}

/// 语言切换时按当前语言重 humanize 仍留在底栏的结构化回执；若期间已被别的
/// 文案覆盖或用户已收起（`module-status-text` 不再等于当时渲染文本），丢弃旧事实。
fn refresh_module_receipt_language(ui: &MainWindow) {
    MODULE_RECEIPT_FACT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some((receipt, rendered)) = slot
            .as_ref()
            .map(|fact| (fact.receipt.clone(), fact.rendered.clone()))
        else {
            return;
        };
        if ui.get_module_status().as_str() != receipt.as_str()
            || ui.get_module_status_text().as_str() != rendered.as_str()
        {
            *slot = None;
            return;
        }
        let next = humanize_module_receipt(&receipt);
        if next != rendered {
            ui.set_module_status_text(next.clone().into());
            if let Some(fact) = slot.as_mut() {
                fact.rendered = next;
            }
        }
    });
}

/// 刷新状态栏 pending 提案计数（提案抽屉数据面注入时同步；变化即重渲染保存格）。
pub(super) fn set_pending_proposal_count(ui: &MainWindow, count: i32) {
    let count = usize::try_from(count).unwrap_or(0);
    let changed = SAVE_STATUS_PENDING_PROPOSALS.with(|slot| slot.replace(count) != count);
    if changed {
        refresh_save_status_language(ui);
    } else {
        ui.set_pending_proposal_count_text(
            pending_proposal_count_text_in(current_language(), count).into(),
        );
    }
}

thread_local! {
    /// T-FIX-2019631：在飞保存的取消标志（UI 线程登记、worker 读）。
    /// 重接线（换工程）不换槽，取消回调永远指向当前那次保存。
    pub(super) static SAVE_CANCEL_SLOT: std::cell::RefCell<
        Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    > = const { std::cell::RefCell::new(None) };
}

/// T-FIX-2019631：保存收尾时清取消槽——只清自己那面旗（`Arc::ptr_eq`），
/// 免得旧保存的收尾误清新保存刚登记的标志。
pub(super) fn clear_save_cancel_slot(flag: &std::sync::Arc<std::sync::atomic::AtomicBool>) {
    SAVE_CANCEL_SLOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|current| std::sync::Arc::ptr_eq(current, flag))
        {
            *slot = None;
        }
    });
}

thread_local! {
    /// T-FIX-2016207：本次保存**自己**写进模块回执行的那条「正在后台保存…」原文。
    /// 收尾时只换逐字相同的那条，保存期间由别的流程写的新回执一律不动。
    pub(super) static SAVE_IN_PROGRESS_RECEIPT: std::cell::RefCell<Option<slint::SharedString>> =
        const { std::cell::RefCell::new(None) };
}

/// 保存开始时把「正在后台保存…」写进模块回执行，并登记原文（[`SAVE_IN_PROGRESS_RECEIPT`]）。
pub fn announce_save_in_progress(ui: &MainWindow, text: &str) {
    report_notice(ui, text, false);
    SAVE_IN_PROGRESS_RECEIPT
        .with(|slot| *slot.borrow_mut() = Some(slint::SharedString::from(text)));
}

/// 保存结束时的回执行结果行（与状态栏同口径：字节数与落点都在）。
#[must_use]
pub(super) fn save_receipt_result_line(outcome: &crate::save_action::SaveOutcome) -> String {
    match outcome {
        crate::save_action::SaveOutcome::Saved { path, bytes, .. } => {
            crate::trf!("保存工程 完成：已写出 {} 字节 → {}", bytes, path.display())
        }
        crate::save_action::SaveOutcome::Cancelled { .. } => {
            crate::tr!("保存工程 已取消：没有写盘，改动仍未保存")
        }
        crate::save_action::SaveOutcome::Failed { message, .. } => {
            crate::trf!("保存工程 失败：{} · 工程仍在内存中，未写盘", message)
        }
    }
}

/// T-FIX-2016749：窗口标题取工程文件名的 stem（`save-02.yeban` ⇒ `save-02`）；
/// 无 stem 的怪路径回落整条路径，绝不给出空标题误认当前文件。
#[must_use]
pub(super) fn window_title_for_path(path: &std::path::Path) -> String {
    path.file_stem().map_or_else(
        || path.to_string_lossy().into_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    )
}

/// T-FIX-2019868：窗口标题的唯一规则，打开 / 重命名 / 另存为 / 投影四条
/// 路径共用。用户显式重命名过 ⇒ 工程标题（另存为不作废显式标记，与
/// T-FIX-2019863 落地口径一致）；否则已有正式磁盘落点 ⇒ 该文件 stem；
/// 无落点（未保存）或无法还原原路径的恢复文件 ⇒ 工程标题。
#[must_use]
pub(super) fn window_title_for(
    title_explicit: bool,
    target: Option<&std::path::Path>,
    project_title: &str,
) -> String {
    if title_explicit {
        return project_title.to_owned();
    }
    match target {
        Some(path) if !crate::autosave::is_recovery_session_path(path) => {
            window_title_for_path(path)
        }
        _ => project_title.to_owned(),
    }
}

/// 投影期窗口标题：当前显式标记与落点代入 [`window_title_for`]。
#[must_use]
pub fn window_title_for_projection(ui: &MainWindow, project_title: &str) -> String {
    window_title_for(
        ui.get_project_title_explicit(),
        crate::autosave::current_target().as_deref(),
        project_title,
    )
}

/// 窗口标题的未保存标记前缀：与 locale 无关，脏态在原始标题前加 `*`。
const WINDOW_TITLE_UNSAVED_PREFIX: char = '*';

/// 按脏态渲染窗口标题（纯规则，判据与 UI 共用）。
#[must_use]
pub(super) fn window_title_with_dirty_marker(base: &str, dirty: bool) -> String {
    if dirty {
        let mut marked = String::with_capacity(base.len() + 1);
        marked.push(WINDOW_TITLE_UNSAVED_PREFIX);
        marked.push_str(base);
        marked
    } else {
        base.to_owned()
    }
}

fn refresh_window_title(ui: &MainWindow) {
    let title = window_title_with_dirty_marker(
        ui.get_window_title_base().as_str(),
        ui.get_window_title_dirty(),
    );
    set_str_if_changed(ui.get_window_title(), &title, |v| ui.set_window_title(v));
}

/// 更新未标记的窗口标题基名，并按当前脏态刷新实际窗口标题。
pub(super) fn set_window_title_base(ui: &MainWindow, base: &str) {
    if ui.get_window_title_base().as_str() != base {
        ui.set_window_title_base(base.into());
    }
    refresh_window_title(ui);
}

/// 更新窗口标题的未保存标记（不改变基名）。
fn set_window_title_dirty(ui: &MainWindow, dirty: bool) {
    if ui.get_window_title_dirty() != dirty {
        ui.set_window_title_dirty(dirty);
    }
    refresh_window_title(ui);
}

/// T-FIX-2019863：本次保存是否把内部 title 采纳为落点文件 stem——与窗口
/// 标题采纳同一判定（首次落盘 / 落点变化、且未显式重命名过）。显式标题
/// 返回 `None`，另存为不覆盖用户改过的标题。
#[must_use]
pub(super) fn save_adopted_title(
    title_explicit: bool,
    was_unnamed: bool,
    target_changed: bool,
    target: &std::path::Path,
) -> Option<String> {
    ((was_unnamed || target_changed) && !title_explicit).then(|| window_title_for_path(target))
}

/// T-FIX-2019863：一次在飞保存待同步的活工程 title。`Rc` 不能进 worker
/// 线程，仿 `PENDING_SAVE_ENGINE` 在 UI 线程登记、完成回执在 UI 线程取走。
pub(super) struct PendingSaveTitleSync {
    live: Option<Rc<UndoPort>>,
    shared: SharedProject,
    title: String,
}

thread_local! {
    pub(super) static PENDING_SAVE_TITLE_SYNC: std::cell::RefCell<Option<PendingSaveTitleSync>> =
        const { std::cell::RefCell::new(None) };
}

/// T-FIX-2019863：保存成功后把活工程 title 同步为新 stem。
///
/// ⚠ 另存为的标题同步**不是编辑**：直接改内存工程 title，⛔ 不追加
/// `Op::SetTitle` 历史步骤（否则「另存为同步工程标题」会在撤销树里成为伪历史，
/// 保存后按 Ctrl+Z 把刚保存的工程标脏且界面无可见变化）。
fn commit_pending_save_title_sync(
    _ui: &MainWindow,
    pending: PendingSaveTitleSync,
) -> Option<(yeban_model::EntityId, Rc<UndoPort>)> {
    let Some(live) = pending.live.as_ref() else {
        pending.shared.borrow_mut().title.clone_from(&pending.title);
        return None;
    };
    let old_title = live.with_project(|project| project.title.clone())?;
    if old_title == pending.title {
        return live.display().head.map(|head| (head, Rc::clone(live)));
    }
    if let Some(shared) = live.project_shared() {
        shared.borrow_mut().title.clone_from(&pending.title);
    } else {
        pending.shared.borrow_mut().title.clone_from(&pending.title);
    }
    live.display().head.map(|head| (head, Rc::clone(live)))
}

/// 提交头（供保存点记账）。有活会话时经 `Op::SetTitle` 提交——与重命名
/// 对话框同一条权威路径、可撤销；无活会话时写共享 fallback 工程。
/// 提交被拒响亮上报（文件内已是新 stem，活工程仍旧标题），绝不静默。
#[allow(dead_code)]
pub(super) fn apply_pending_save_title_sync(
    ui: &MainWindow,
    pending: PendingSaveTitleSync,
) -> Option<yeban_model::EntityId> {
    let (head, live) = commit_pending_save_title_sync(ui, pending)?;
    refresh_undo_window(ui, &live, true);
    Some(head)
}

/// 保存失败的状态栏文案（T-FIX-2019363）：原因原样带出，下一步按失败种类分流。
/// `PermissionDenied` 只给目录可写指引（绝不误导成文件占用）；其余失败保留
/// 关占用程序指引并补目录可写检查。九语与 `SaveError::PermissionDenied`
/// 的 `Display` 同口径（`l9!` 内联词表）。
#[must_use]
pub(super) fn save_failure_status_text(
    message: &str,
    kind: crate::save_action::SaveFailureKind,
    lang: crate::cli::Language,
) -> String {
    let template = match kind {
        crate::save_action::SaveFailureKind::PermissionDenied => crate::l9!(
            lang;
            "保存失败：{} · 下一步：检查目标目录是否可写（受保护目录如 Program Files 无法写入），或用「另存为」换到用户可写目录（如「文档」或「下载」）再保存。";
            "Save failed: {} · Next step: check that the target directory is writable (protected folders such as Program Files cannot be written to), or use Save As to switch to a user-writable folder (such as Documents or Downloads) and save again.";
            "Échec de l’enregistrement : {} · Étape suivante : vérifiez que le dossier cible est inscriptible (les dossiers protégés comme Program Files ne le sont pas), ou utilisez Enregistrer sous pour choisir un dossier utilisateur inscriptible (Documents ou Téléchargements) et réessayez.";
            "Error al guardar: {} · Siguiente paso: compruebe que la carpeta de destino sea escribible (las carpetas protegidas como Program Files no lo son) o use Guardar como para cambiar a una carpeta de usuario escribible (Documentos o Descargas) e inténtelo de nuevo.";
            "Falha ao salvar: {} · Próximo passo: verifique se a pasta de destino permite gravação (pastas protegidas como Program Files não permitem) ou use Salvar como para trocar para uma pasta do usuário gravável (Documentos ou Downloads) e tente novamente.";
            "保存に失敗しました：{} · 次の手順：保存先フォルダーが書き込み可能か確認してください（Program Files のような保護フォルダーには書き込めません）。または「名前を付けて保存」でユーザーが書き込めるフォルダー（ドキュメントやダウンロード）に変えて再保存してください。";
            "저장에 실패했습니다: {} · 다음 단계: 대상 폴더에 쓰기 권한이 있는지 확인하세요(Program Files 같은 보호 폴더에는 쓸 수 없습니다). 또는 다른 이름으로 저장을 사용해 사용자가 쓸 수 있는 폴더(문서 또는 다운로드)로 바꿔 다시 저장하세요.";
            "Не удалось сохранить: {} · Следующий шаг: проверьте, что целевая папка доступна для записи (в защищённые папки, например Program Files, записывать нельзя), или через «Сохранить как» выберите пользовательскую папку с правом записи (Документы или Загрузки) и повторите.";
            "Speichern fehlgeschlagen: {} · Nächster Schritt: Prüfen Sie, ob der Zielordner beschreibbar ist (geschützte Ordner wie Program Files sind es nicht), oder wechseln Sie über Speichern unter in einen beschreibbaren Benutzerordner (Dokumente oder Downloads) und speichern Sie erneut."
        ),
        crate::save_action::SaveFailureKind::Other => crate::l9!(
            lang;
            "保存失败：{} · 下一步：先关掉可能占用这个文件的程序（同名工程/网盘同步）再按一次保存；如果还不行，检查目标目录是否可写，或用「另存为」换个名字、换到用户可写目录存。";
            "Save failed: {} · Next step: close any program that may be holding this file (same-name project or cloud sync) and save again; if it still fails, check that the target directory is writable, or use Save As with a new name in a user-writable folder.";
            "Échec de l’enregistrement : {} · Étape suivante : fermez tout programme susceptible d’utiliser ce fichier (projet homonyme ou synchronisation cloud) et réessayez ; si cela échoue encore, vérifiez que le dossier cible est inscriptible, ou utilisez Enregistrer sous avec un nouveau nom dans un dossier utilisateur inscriptible.";
            "Error al guardar: {} · Siguiente paso: cierre cualquier programa que pueda estar usando este archivo (proyecto homónimo o sincronización en la nube) e inténtelo de nuevo; si sigue fallando, compruebe que la carpeta de destino sea escribible o use Guardar como con un nombre nuevo en una carpeta de usuario escribible.";
            "Falha ao salvar: {} · Próximo passo: feche qualquer programa que possa estar usando este arquivo (projeto homônimo ou sincronização na nuvem) e tente de novo; se continuar falhando, verifique se a pasta de destino permite gravação ou use Salvar como com um novo nome em uma pasta do usuário gravável.";
            "保存に失敗しました：{} · 次の手順：このファイルを使っている可能性のあるプログラム（同名プロジェクトやクラウド同期）を閉じて再保存してください。それでも失敗する場合は、保存先フォルダーが書き込み可能か確認するか、「名前を付けて保存」で名前を変えてユーザーが書き込めるフォルダーに保存してください。";
            "저장에 실패했습니다: {} · 다음 단계: 이 파일을 사용 중일 수 있는 프로그램(같은 이름의 프로젝트나 클라우드 동기화)을 닫고 다시 저장하세요. 그래도 실패하면 대상 폴더에 쓰기 권한이 있는지 확인하거나, 다른 이름으로 저장을 사용해 사용자가 쓸 수 있는 폴더에 새 이름으로 저장하세요.";
            "Не удалось сохранить: {} · Следующий шаг: закройте программы, которые могут держать этот файл (одноимённый проект или облачная синхронизация), и сохраните снова; если не поможет, проверьте, что целевая папка доступна для записи, или через «Сохранить как» сохраните под новым именем в пользовательскую папку с правом записи.";
            "Speichern fehlgeschlagen: {} · Nächster Schritt: Schließen Sie Programme, die diese Datei möglicherweise belegen (gleichnamiges Projekt oder Cloud-Synchronisierung), und speichern Sie erneut; falls es weiter fehlschlägt, prüfen Sie, ob der Zielordner beschreibbar ist, oder speichern Sie über Speichern unter mit neuem Namen in einen beschreibbaren Benutzerordner."
        ),
    };
    crate::i18n::render(template, &[message.to_owned()])
}

#[cfg(test)]
mod save_failure_status_tests {
    use super::save_failure_status_text;
    use crate::cli::Language;
    use crate::save_action::SaveFailureKind;

    /// 每语「目录可写」指引的特征词（与模板逐字对应，缺一即红）。
    fn writable_marker(lang: Language) -> &'static str {
        match lang {
            Language::ZhCn => "目标目录是否可写",
            Language::EnUs => "target directory is writable",
            Language::FrFr => "dossier cible est inscriptible",
            Language::EsEs => "carpeta de destino sea escribible",
            Language::PtBr => "pasta de destino permite gravação",
            Language::JaJp => "保存先フォルダーが書き込み可能か",
            Language::KoKr => "대상 폴더에 쓰기 권한이 있는지",
            Language::RuRu => "целевая папка доступна для записи",
            Language::DeDe => "Zielordner beschreibbar ist",
        }
    }

    #[test]
    fn recovery_session_paths_never_become_save_targets() {
        use super::save_target_after_open;
        use std::path::{Path, PathBuf};
        assert_eq!(
            save_target_after_open(false, Path::new("/tmp/song.yeban")),
            Some(PathBuf::from("/tmp/song.yeban")),
            "正式工程文件保留为保存落点"
        );
        assert_eq!(
            save_target_after_open(true, Path::new("/tmp/song.yeban")),
            None,
            "未命名工程没有落点"
        );
        assert_eq!(
            save_target_after_open(false, Path::new("/tmp/song.yeban.autosave")),
            Some(PathBuf::from("/tmp/song.yeban")),
            "草稿恢复会话写回原工程，不得把 .autosave 当保存目标"
        );
        assert_eq!(
            save_target_after_open(false, Path::new("/tmp/song.yeban.recover")),
            Some(PathBuf::from("/tmp/song.yeban")),
            ".recover 恢复写回原工程"
        );
        assert_eq!(
            save_target_after_open(false, Path::new("/tmp/song.yeban.bak")),
            Some(PathBuf::from("/tmp/song.yeban")),
            "备份恢复写回原工程"
        );
        assert_eq!(
            save_target_after_open(false, Path::new("/tmp/song.yeban.tmp-bad")),
            None,
            "无法还原原工程的恢复路径不得绑定落点"
        );
    }

    #[test]
    fn permission_denied_next_step_guides_to_writable_directory_in_nine_languages() {
        for lang in Language::ALL {
            let text = save_failure_status_text(
                "Access is denied (os error 5)",
                SaveFailureKind::PermissionDenied,
                lang,
            );
            assert!(
                text.contains("Access is denied (os error 5)"),
                "{lang:?} 原因必须原样带出: {text}"
            );
            assert!(
                text.contains(writable_marker(lang)),
                "{lang:?} 权限失败下一步必须含目录可写指引: {text}"
            );
            assert!(
                text.contains("Program Files"),
                "{lang:?} 权限失败下一步必须点名受保护目录: {text}"
            );
        }
    }

    #[test]
    fn generic_next_step_keeps_lock_guidance_and_adds_writable_check() {
        for lang in Language::ALL {
            let text = save_failure_status_text("disk full", SaveFailureKind::Other, lang);
            assert!(text.contains("disk full"), "{lang:?} 原因原样带出: {text}");
            assert!(
                text.contains(writable_marker(lang)),
                "{lang:?} 通用下一步必须补目录可写检查: {text}"
            );
        }
        let zh = save_failure_status_text("x", SaveFailureKind::Other, Language::ZhCn);
        assert!(
            zh.contains("关掉可能占用这个文件的程序"),
            "通用指引保留关占用程序: {zh}"
        );
        let zh_denied =
            save_failure_status_text("x", SaveFailureKind::PermissionDenied, Language::ZhCn);
        assert!(
            !zh_denied.contains("占用"),
            "权限失败不得误导成文件占用: {zh_denied}"
        );
    }
}

/// 保存结束的**唯一**收尾点（状态栏保存格 + 进度条 + 模块回执行三处）。
pub fn apply_save_outcome(ui: &MainWindow, outcome: &crate::save_action::SaveOutcome) {
    let ok = matches!(outcome, crate::save_action::SaveOutcome::Saved { .. });
    // T-FIX-2019631：保存收尾一律收起取消入口（成功/取消/失败同口径）。
    ui.set_save_in_flight(false);
    ui.set_save_cancelling(false);
    set_save_status_fact(ui, SaveStatusFact::Outcome(Box::new(outcome.clone())), ok);
    // T-FIX-2015927：保存结束，清掉保存进行期间的进度条（-1 = 隐藏）。
    ui.set_module_status_progress(-1);
    // T-FIX-2016207：保存开始时那条「正在后台保存工程…」是**这次保存自己**写的，收尾必须
    // 由它自己换掉；内容已不是它（保存期间别的流程写了更新的回执）就原样留着，不覆盖。
    let own = SAVE_IN_PROGRESS_RECEIPT.with(|slot| slot.borrow_mut().take());
    if let Some(own) = own {
        let result_line = save_receipt_result_line(outcome);
        if ui.get_module_status_text() == own {
            ui.set_module_status(result_line.clone().into());
            ui.set_module_status_text(result_line.clone().into());
            ui.set_module_status_succeeded(ok);
        }
        // T-FIX-2020683：toast 槽同口径收尾——可见的「正在后台保存…」
        // 换成结果行；被错误挡下在待补显槽的进行中提示直接清掉，
        // 保存已结束后不得再补显回放过期 pending。别的流程的提示不动。
        match crate::toast::pending_outcome_toast(
            ui.get_toast_message().as_str(),
            ui.get_toast_pending_info().as_str(),
            &[own.as_str()],
        ) {
            crate::toast::PendingOutcomeToast::ReplaceVisible => {
                let failed = matches!(outcome, crate::save_action::SaveOutcome::Failed { .. });
                crate::toast::notify(ui, result_line, failed);
                ui.set_show_floating_toast(true);
            }
            crate::toast::PendingOutcomeToast::ClearPending => {
                ui.set_toast_pending_info(slint::SharedString::default());
            }
            crate::toast::PendingOutcomeToast::Leave => {}
        }
    }
    // T-FIX-2019868：保存成功后标题走唯一规则——未显式重命名 ⇒ 新落点
    // stem；显式重命名 ⇒ 保留工程标题（当前窗口标题即是，投影随后同值）。
    if ok && let crate::save_action::SaveOutcome::Saved { path, .. } = outcome {
        let current = ui.get_window_title_base();
        let title = window_title_for(
            ui.get_project_title_explicit(),
            Some(path),
            current.as_str(),
        );
        set_window_title_base(ui, &title);
    }
}

/// ⭐ T-FIX-798：打开/新建工程成功后刷新状态栏的保存格，让它指向**当前**工程。
#[inline]
pub fn apply_opened_project_save_status(ui: &MainWindow, path: Option<&std::path::Path>) {
    // T-FIX-2021001：恢复草稿在权威后端会绑定回原工程 active_path，心跳若以
    // 原路径刷新状态仍须按恢复会话口径处理，不得误显示成“已保存/已打开”。
    let recovered_override = path.and_then(crate::autosave::recovered_draft_for_project);
    let path = recovered_override.as_deref().or(path);
    // T-FIX-2016749：换了工程 ⇒ 上一工程的显式标题标记作废，标题/落点与保存格
    // 一起指向新工程；落点先行更新，紧随其后的全量投影才不会拿旧文件 stem
    // 覆盖新标题（多工程切换不误认）。恢复会话解析出的原工程路径与
    // `retarget_autosave_target` 同口径绑定（无法还原才置空并响亮提示）。
    ui.set_project_title_explicit(false);
    match path {
        Some(path) => {
            let recovery_original = crate::autosave::is_recovery_session_path(path)
                .then(|| crate::autosave::recovery_original_project_path(path))
                .flatten();
            if crate::autosave::is_recovery_session_path(path) {
                ui.set_save_succeeded(false);
                if let Some(original) = recovery_original.as_ref() {
                    // T-FIX-2020264：恢复会话绑定回原工程落点，恢复后 Ctrl+S
                    // 直写原文件；草稿在成功保存前继续保留。
                    crate::autosave::set_current_target(Some(original.clone()));
                    if let Err(lock_err) = crate::project_lock::acquire_session_lock(original) {
                        eprintln!(
                            "[yeban-app] session lock warning for recovered target {}: {lock_err}",
                            original.display()
                        );
                    }
                    set_save_status_fact(ui, SaveStatusFact::RecoveredDraft, false);
                } else {
                    // 无原路径可还原时才退回另存，并给出响亮提示。
                    crate::autosave::set_current_target(None);
                    crate::project_lock::release_session_lock();
                    set_save_status_fact(ui, SaveStatusFact::RecoveredDraftNoTarget, false);
                }
            } else {
                record_failed_open_path(None);
                set_save_status_fact(
                    ui,
                    SaveStatusFact::Opened {
                        path: path.display().to_string(),
                    },
                    true,
                );
                crate::autosave::set_current_target(Some(path.to_path_buf()));
                if let Err(lock_err) = crate::project_lock::acquire_session_lock(path) {
                    let msg = match lock_err {
                        crate::project_lock::lock::LockError::WouldBlock { snapshot } => {
                            format!(
                                "警告：工程已被其他进程占用（{}），保存前请先确认避免覆盖",
                                snapshot.holder_text()
                            )
                        }
                        other => format!("警告：未能取得工程文件会话锁（{other}）"),
                    };
                    report_notice(ui, &msg, true);
                }
            }
            // T-FIX-2019868：打开路径同样走唯一规则（显式标记刚作废 ⇒
            // 正式落点取 stem；草稿回落当前标题、等投影写工程标题）。
            let title_path = recovery_original.as_deref().unwrap_or(path);
            let current = ui.get_window_title_base();
            let title = window_title_for(false, Some(title_path), current.as_str());
            set_window_title_base(ui, &title);
        }
        None => {
            super::tracks_mixer::cancel_pending_recovery_scan(ui);
            crate::autosave::set_current_target(None);
            crate::project_lock::release_session_lock();
            set_save_status_fact(ui, SaveStatusFact::Unsaved, false);
        }
    }
}

/// 打开 / 恢复之后的默认保存落点：未命名工程没有磁盘落点；草稿、
/// 旧版 `.recover`、残留临时文件与备份等恢复会话还原到它们对应的原工程
/// 路径（T-FIX-2020264），绝不把恢复文件自身当保存目标；无法还原原路径时
/// 才返回 `None`，由保存入口退回另存为并响亮提示。
#[must_use]
pub fn save_target_after_open(
    untitled: bool,
    path: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if untitled {
        None
    } else if crate::autosave::is_recovery_session_path(path) {
        crate::autosave::recovery_original_project_path(path)
    } else {
        Some(path.to_path_buf())
    }
}

/// 当前工程内容是否仍等于上次保存/打开时的快照（与 MCP `is_dirty` 同口径）。
/// 没有保存点快照时保守判为不相等，仍由有效提交位置判脏。
fn document_content_matches_saved(port: &UndoPort) -> bool {
    let Some(saved) = super::saved_project_snapshot() else {
        return false;
    };
    port.with_project(|current| saved.content_eq(current))
        .unwrap_or(false)
}

/// T-FIX-2005212：工程编辑后把保存格从“已保存/已打开”翻成“有未保存改动”。
///
/// 热路径优化（#14）：通过 `effective_undo_position(&graph, head, undone)` 在 O(undone_commits)
/// 内精确判脏（保存点后做改动再 Ctrl+Z 回到保存点立即判净），不再在每次撤销/重做时同步做整工程
/// JSON+ZIP+SHA-256 指纹计算；关窗/退出/切换工程守卫仍会计算完整内容指纹（T-FIX-736）。
/// T-FIX-2020960：位置不等于保存点时再与保存点快照做零分配内容比较（与 MCP `is_dirty`
/// 同口径，忽略易变盖戳字段），覆盖「新增后删除 / 重做回基线」等有效提交不同但内容回基线的路径。
pub fn refresh_save_status_after_edit(ui: &MainWindow, port: &UndoPort) {
    if !crate::dirty_guard::is_installed() {
        return;
    }
    let (display, graph) = port.display_and_graph();
    let effective =
        crate::dirty_guard::effective_undo_position(&graph, display.head, display.undone);
    let document_dirty = if crate::dirty_guard::current_is_dirty_effective(effective) {
        !document_content_matches_saved(port)
    } else {
        false
    };
    // 纯 pending 提案不推进头节点，必须走提案摘要账本一起判脏；文档已脏时免去摘要计算。
    let proposals_dirty = if document_dirty {
        false
    } else {
        crate::dirty_guard::set_current_proposals_digest(Some(port.proposals_digest()));
        crate::dirty_guard::current_proposals_unsaved()
    };
    if document_dirty || proposals_dirty {
        set_save_status_fact(ui, SaveStatusFact::Dirty, false);
        return;
    }
    match crate::autosave::current_target() {
        Some(path) => set_save_status_fact(
            ui,
            SaveStatusFact::Saved {
                path: path.display().to_string(),
            },
            true,
        ),
        None => set_save_status_fact(ui, SaveStatusFact::Unsaved, false),
    }
}

/// T-FIX-2020977：权威（含 Host MCP 提交/合并/pending）已判脏时，保存状态栏
/// 必须以权威 dirty 为准立刻切「有未保存改动」，不得被本地保存点推导覆写回「已保存」。
pub fn refresh_save_status_from_authority(ui: &MainWindow, port: &UndoPort, authority_dirty: bool) {
    if authority_dirty {
        set_save_status_fact(ui, SaveStatusFact::Dirty, false);
        return;
    }
    refresh_save_status_after_edit(ui, port);
}

/// 未保存守卫装配（T-FIX-2020616）：判定前现读文档指纹与提案段摘要，
/// 并把 pending 披露写进确认对话框。返回提案段是否有未保存改动——
/// 纯 pending 关闭/切换必须据此提示，不得静默丢失提案。
pub fn arm_unsaved_guard(ui: &MainWindow, port: &UndoPort) -> bool {
    crate::dirty_guard::set_current_fingerprint(port.fingerprint());
    crate::dirty_guard::set_current_proposals_digest(Some(port.proposals_digest()));
    let proposals_unsaved = crate::dirty_guard::current_proposals_unsaved();
    let detail = if proposals_unsaved {
        crate::open::pending_proposals_guard_detail(port.proposals().as_deref(), current_language())
            .unwrap_or_else(
                || crate::open::proposals_disposition_unsaved_detail(current_language()),
            )
    } else {
        String::new()
    };
    ui.set_unsaved_pending_detail(detail.into());
    proposals_unsaved
}

/// ⭐ **「打开一个已经挑好的路径」的能力面**（[`wire_open_project`] 的装配输入）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenArchiveFacts {
    /// 归档里带没带 `history.dag`（撤销栈能否继续）；`None` ⇒ 读不到（如实写 unknown）。
    pub history_restored: Option<bool>,
    /// 归档里有没有内嵌资产字节；`None` ⇒ 读不到（如实写 unknown）。
    pub assets_included: Option<bool>,
}

impl OpenArchiveFacts {
    /// 事实不可得（测试替身 / 非产品实现）：回执如实写 `unknown`。
    pub const UNKNOWN: Self = Self {
        history_restored: None,
        assets_included: None,
    };

    /// 回执行：`history=restored` / `history=absent` / `history=unknown`。
    #[must_use]
    pub const fn history_status(self) -> &'static str {
        match self.history_restored {
            Some(true) => "history=restored",
            Some(false) => "history=absent",
            None => "history=unknown",
        }
    }

    /// 回执行：`assets=included` / `assets=absent` / `assets=unknown`。
    #[must_use]
    pub const fn assets_status(self) -> &'static str {
        match self.assets_included {
            Some(true) => "assets=included",
            Some(false) => "assets=absent",
            None => "assets=unknown",
        }
    }
}

/// 「打开一个工程」的可替换入口。
pub trait OpenProjectRuntime {
    /// 打开**已经挑好**的那个路径。
    fn open_runtime(&self, ui: &MainWindow, path: &std::path::Path) -> Result<(), String>;

    /// 与 [`Self::open_runtime`] 同一动作，另外**带回**回执要用的归档事实（LAT-B09）。
    fn open_runtime_facts(
        &self,
        ui: &MainWindow,
        path: &std::path::Path,
    ) -> Result<OpenArchiveFacts, String> {
        self.open_runtime(ui, path)?;
        Ok(OpenArchiveFacts::UNKNOWN)
    }

    /// 把一份**已经在手里的归档**换进界面（T-FIX-428：后台加载的排空腿）。
    /// 默认实现把三步同步连跑（既有同步调用方行为不变）；分段驱动方
    /// （`stage_open_switch`）逐步调用下面三步、步间画进度与复查取消。
    fn open_archive(
        &self,
        ui: &MainWindow,
        label: &str,
        archive: yeban_model::container::ProjectArchive,
        project_dir: Option<&std::path::Path>,
        source_path: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let prepared = self.prepare_archive_switch(ui, label, archive, project_dir, source_path)?;
        let committed = self.commit_archive_switch(ui, prepared)?;
        self.finish_archive_switch(ui, committed)
    }

    /// T-FIX-2019646 步骤一：守卫 + 视图投影。**不换会话**；失败或随后
    /// 取消（经 [`Self::abort_archive_switch`]）时当前工程一位不动。
    fn prepare_archive_switch(
        &self,
        ui: &MainWindow,
        label: &str,
        archive: yeban_model::container::ProjectArchive,
        project_dir: Option<&std::path::Path>,
        source_path: Option<&std::path::Path>,
    ) -> Result<PreparedArchiveSwitch, String>;

    /// T-FIX-2019646 步骤二：会话切换 + 界面投影落点。**提交点**——
    /// 取消只在此步之前算数（与保存重命名提交点同口径，T-FIX-2019631）。
    fn commit_archive_switch(
        &self,
        ui: &MainWindow,
        prepared: PreparedArchiveSwitch,
    ) -> Result<CommittedArchiveSwitch, String>;

    /// T-FIX-2019646 步骤三：引擎 reload + 装配收尾。失败响亮回执，
    /// 界面已换语义（`OPEN_PROJECT_UI_SWAPPED_PREFIX`）不变。
    fn finish_archive_switch(
        &self,
        ui: &MainWindow,
        committed: CommittedArchiveSwitch,
    ) -> Result<(), String>;

    /// 准备后、提交前取消：把准备步写过的选中轨恢复原值，当前工程不动。
    fn abort_archive_switch(&self, ui: &MainWindow, prepared: PreparedArchiveSwitch) {
        ui.set_selected_track_id(prepared.previous_selected_track_id.into());
    }

    /// 在 `open_archive` 之前灌入后台线程预解码好的 SFZ / 音频素材，避免 UI 线程阻塞。
    fn install_prewarmed_assets(&self, _prewarmed: crate::engine_host::PrewarmedProjectAssets) {}
}

/// 换工程之后**装配方最后一跳**的签名：`(ui, 新落点, 新投影)`。
pub type OpenProjectAfter =
    Rc<dyn Fn(&MainWindow, &std::path::Path, &ViewState) -> Result<(), String>>;

/// ⭐ T-FIX-193 D3：新工程打开时的**默认选中轨** —— 身份序第一条**有 MIDI 音符**
pub(super) fn default_selected_track_id(
    project: &yeban_model::YebanProjectV1,
) -> Option<yeban_model::EntityId> {
    let has_notes = |track: &yeban_model::project::TrackV3| {
        track.clips.values().any(|placement| {
            project
                .clip_pool
                .get(&placement.clip_id)
                .is_some_and(|entry| {
                    matches!(&entry.content, yeban_model::project::ClipContent::Midi { notes } if !notes.is_empty())
                })
        })
    };
    project
        .tracks
        .values()
        .filter(|track| track.id != project.master_bus_track_id)
        .find(|track| has_notes(track))
        .map(|track| track.id)
        // T-FIX-2021370：无 MIDI 音符的工程（如冻结的音频轨工程）重开后
        // 选中态不得为空——空选中让 File 菜单文案读行号投影轨、点击却按
        // ULID 选中态落空。回退到显示序第一条非主总线轨，使菜单文案、
        // 行号投影与命令目标三者同指一条「当前轨」。
        .or_else(|| project.display_track_ids().first().copied())
}

/// 自动保存草稿的归档（T-FIX-1485）：工程 + **活会话的 `history.dag`**。
#[must_use]
pub fn autosave_archive(
    project: yeban_model::YebanProjectV1,
    graph: &yeban_model::CommitGraph,
    assets: Vec<(yeban_model::AssetHash, Vec<u8>)>,
) -> yeban_model::container::ProjectArchive {
    yeban_model::container::ProjectArchive {
        project,
        history_dag: yeban_model::commit::encode_history_dag(graph),
        proposals: None,
        assets,
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

/// 恢复回执里的历史状态行（T-FIX-1485）：草稿究竟带没带 `history.dag`。
#[must_use]
pub fn recovery_history_status(archive: &yeban_model::container::ProjectArchive) -> &'static str {
    if archive.history_dag.is_empty() {
        "history=absent"
    } else {
        "history=restored"
    }
}

/// T-FIX-2019646：打开最终切换步骤一的产物（投影已备、会话未换）。
pub struct PreparedArchiveSwitch {
    label: String,
    project: yeban_model::YebanProjectV1,
    assets: Vec<(yeban_model::AssetHash, Vec<u8>)>,
    history_dag: Vec<u8>,
    embedded_presets: Vec<(String, Vec<u8>)>,
    proposals: Option<Vec<u8>>,
    view: ViewState,
    scroll_x: f32,
    facts: OpenArchiveFacts,
    project_dir: Option<std::path::PathBuf>,
    source_path: Option<std::path::PathBuf>,
    previous_selected_track_id: String,
}

/// T-FIX-2019646：打开最终切换步骤二的产物（会话已换、引擎未 reload）。
pub struct CommittedArchiveSwitch {
    label: String,
    view: ViewState,
    project_dir: Option<std::path::PathBuf>,
    source_path: Option<std::path::PathBuf>,
}

/// **产品形态**的「打开工程」：工程的权威是那个 [`UndoPort`]（打开 = 换掉它里面的会话）。
pub struct PortOpenProject {
    /// 工程的**唯一可变权威**（`run_gui` 那个 `Rc<UndoPort>` 的**同一份**，不是克隆出来的第二份）。
    pub port: Rc<UndoPort>,
    /// 产品心跳那一代（`None` ⇒ 这个装配没有产品心跳；只重投影界面）。
    pub production: Option<Rc<RefCell<ProductionLoop>>>,
    /// `reload` 的量子数（与装配时给 [`ProductionLoop::start`] 的那一个同源）。
    pub quanta: u64,
    /// **装配方自己的最后一跳**（`(ui, 新落点, 新投影)`；新工程由它自己从端口里
    pub after: OpenProjectAfter,
}

impl OpenProjectRuntime for PortOpenProject {
    fn open_runtime(&self, ui: &MainWindow, path: &std::path::Path) -> Result<(), String> {
        self.open_runtime_facts(ui, path).map(|_| ())
    }

    fn open_runtime_facts(
        &self,
        ui: &MainWindow,
        path: &std::path::Path,
    ) -> Result<OpenArchiveFacts, String> {
        let document =
            crate::open::open_project_document_file(path, &crate::open::gui_open_options())
                .map_err(|error| {
                    super::tracks_mixer::spawn_recovery_scan_after_open_failure(ui, path);
                    crate::open::open_failure_message_in(path, &error, current_language())
                })?;
        let label = path.display().to_string();
        let missing_notice =
            crate::open::missing_assets_notice(&document.asset_audit.missing, current_language());
        let result =
            self.open_archive_runtime(ui, &label, document.archive, path.parent(), Some(path));
        if result.is_ok()
            && let Some(notice) = missing_notice
        {
            // T-FIX-2020526：缺失项披露进日志与可见提示，不再通用错误收场。
            eprintln!("[yeban-app] open-project missing-assets path={label} {notice}");
            crate::toast::notify(ui, notice, true);
            ui.set_show_floating_toast(true);
        }
        result
    }

    fn prepare_archive_switch(
        &self,
        ui: &MainWindow,
        label: &str,
        archive: yeban_model::container::ProjectArchive,
        project_dir: Option<&std::path::Path>,
        source_path: Option<&std::path::Path>,
    ) -> Result<PreparedArchiveSwitch, String> {
        self.prepare_switch(ui, label, archive, project_dir, source_path)
    }

    fn commit_archive_switch(
        &self,
        ui: &MainWindow,
        prepared: PreparedArchiveSwitch,
    ) -> Result<CommittedArchiveSwitch, String> {
        self.commit_switch(ui, prepared)
    }

    fn finish_archive_switch(
        &self,
        ui: &MainWindow,
        committed: CommittedArchiveSwitch,
    ) -> Result<(), String> {
        self.finish_switch(ui, committed)
    }

    fn install_prewarmed_assets(&self, prewarmed: crate::engine_host::PrewarmedProjectAssets) {
        PortOpenProject::install_prewarmed_assets(self, prewarmed);
    }
}

impl PortOpenProject {
    /// 将后台线程预解码好的 SFZ 摊平表与音频素材灌入生产引擎缓存，使 `reload` 直接命中。
    pub fn install_prewarmed_assets(&self, prewarmed: crate::engine_host::PrewarmedProjectAssets) {
        if prewarmed.is_empty() {
            return;
        }
        if let Some(production) = self.production.as_ref() {
            let engine = production.borrow().engine_handle();
            engine.borrow_mut().install_prewarmed_assets(prewarmed);
        }
    }

    /// ⭐ **「打开一份已经在手里的归档」**（line/startup-chooser 补的
    pub fn open_archive_runtime(
        &self,
        ui: &MainWindow,
        label: &str,
        archive: yeban_model::container::ProjectArchive,
        project_dir: Option<&std::path::Path>,
        source_path: Option<&std::path::Path>,
    ) -> Result<OpenArchiveFacts, String> {
        let prepared = self.prepare_switch(ui, label, archive, project_dir, source_path)?;
        let facts = prepared.facts;
        let committed = self.commit_switch(ui, prepared)?;
        self.finish_switch(ui, committed)?;
        Ok(facts)
    }

    /// T-FIX-2019646 步骤一：录音守卫 + 视图投影，不换会话。投影需要
    /// 新工程默认选中轨先写进界面（与拆分前同序）；原选中轨留档，
    /// 投影失败就地恢复、提交前取消经 `abort_archive_switch` 恢复。
    pub fn prepare_switch(
        &self,
        ui: &MainWindow,
        label: &str,
        archive: yeban_model::container::ProjectArchive,
        project_dir: Option<&std::path::Path>,
        source_path: Option<&std::path::Path>,
    ) -> Result<PreparedArchiveSwitch, String> {
        if crate::host::recording_in_progress() {
            let message = "录音进行中，已拒绝切换工程（当前工程与录音都未动）。请先按录音键停录，让这条 take 落到当前工程后再打开/新建工程。";
            ui.set_module_status(message.into());
            ui.set_module_status_text(message.into());
            ui.set_module_status_succeeded(false);
            crate::toast::notify(ui, message, true);
            ui.set_show_floating_toast(true);
            return Err(message.to_owned());
        }
        let facts = OpenArchiveFacts {
            history_restored: Some(!archive.history_dag.is_empty()),
            assets_included: Some(!archive.assets.is_empty()),
        };
        let yeban_model::container::ProjectArchive {
            project,
            assets,
            history_dag,
            embedded_presets,
            proposals,
            ..
        } = archive;
        let selected_track = default_selected_track_id(&project);
        let scroll_x = selected_track
            .and_then(|track_id| first_note_tick_on_track(&project, track_id))
            .map_or(0.0, |tick| roll_scroll_for_tick(ui, tick));
        let previous_selected_track_id = ui.get_selected_track_id().to_string();
        ui.set_selected_track_id(
            selected_track
                .map_or_else(String::new, |id| id.to_canonical_string())
                .into(),
        );
        let view = match project_with_view_state(&project, ui) {
            Ok(view) => view,
            Err(error) => {
                ui.set_selected_track_id(previous_selected_track_id.into());
                return Err(format!("`{label}` 投影失败（当前工程一位没动）: {error}"));
            }
        };
        Ok(PreparedArchiveSwitch {
            label: label.to_owned(),
            project,
            assets,
            history_dag,
            embedded_presets,
            proposals,
            view,
            scroll_x,
            facts,
            project_dir: project_dir.map(std::path::Path::to_path_buf),
            source_path: source_path.map(std::path::Path::to_path_buf),
            previous_selected_track_id,
        })
    }

    /// T-FIX-2019646 步骤二（提交点）：会话切换 + 投影落点 + 缺失音源
    /// 派发。此步开始后取消不再算数——工程已经换了，如实走完收尾。
    pub fn commit_switch(
        &self,
        ui: &MainWindow,
        prepared: PreparedArchiveSwitch,
    ) -> Result<CommittedArchiveSwitch, String> {
        let PreparedArchiveSwitch {
            label,
            project,
            assets,
            history_dag,
            embedded_presets,
            proposals,
            view,
            scroll_x,
            facts: _,
            project_dir,
            source_path,
            previous_selected_track_id: _,
        } = prepared;
        let label = label.as_str();
        // label 是裸来源（路径），动词 `open` 由 genesis 唯一添加一次
        // （T-FIX-2016755：这里再加一次会得到 `open open <路径>`）。
        let session_source = label.strip_prefix("file:").unwrap_or(label);
        self.port.open_project_session(
            session_source,
            source_path.as_deref(),
            project,
            assets,
            &history_dag,
            proposals.as_deref(),
            now_ms(),
        )?;
        // 冷重开带历史工程时工具栏撤销/重做按钮必须立刻反映新会话读数；
        // 否则初始禁用、只剩 Ctrl+Z 可用（ISS-MXYE6IMU-708FCE）。
        crate::host::apply_undo(ui, &self.port);
        crate::host::sync_audio_buffer_readout(ui, &self.port);
        self.port.replace_embedded_presets(embedded_presets);
        // T-FIX-2020564 (ISS-MY9WKISS-CA22C5): 重开含 pending 提案的工程
        // 必须可见披露个数与处置入口，不再让 GUI 用户以为已全部生效。
        let pending_notice =
            crate::open::pending_proposals_notice(proposals.as_deref(), current_language());
        let proposals_missing = proposals.is_none();
        self.port.replace_proposals(proposals);
        if let Some(notice) = pending_notice {
            eprintln!("[yeban-app] open-project pending-proposals {notice}");
            crate::toast::notify(ui, notice, true);
            ui.set_show_floating_toast(true);
        }
        let is_recovery = source_path
            .as_deref()
            .is_some_and(crate::autosave::is_recovery_session_path);
        // T-FIX-2021002：从缺 proposals.json 的旧格式草稿打开的恢复会话，
        // 保存入口必须在覆盖原工程前核对目标是否仍有 open 提案（后台线程做）。
        self.port
            .set_recovery_missing_proposals_guard(is_recovery && proposals_missing);
        if !is_recovery {
            let (opened_display, opened_graph) = self.port.display_and_graph();
            let opened_effective = crate::dirty_guard::effective_undo_position(
                &opened_graph,
                opened_display.head,
                opened_display.undone,
            );
            crate::dirty_guard::mark_saved_at(opened_display.head, opened_effective);
            if let Some(snapshot) = self.port.project_snapshot_arc() {
                remember_saved_project(snapshot);
            }
            crate::dirty_guard::mark_saved_fingerprint(self.port.fingerprint());
            crate::dirty_guard::mark_saved_proposals_digest(Some(self.port.proposals_digest()));
        }
        if !is_recovery {
            crate::autosave::clear_recovered_draft_tracking();
        }
        apply_opened_project_save_status(ui, source_path.as_deref());
        reset_plugin_panel_for_project_switch(ui);
        reset_session_view_state_for_project_switch(ui);
        // 换工程时把**保存的** punch 打点、循环区间与循环开关一起投影回界面
        // （T-FIX-2020705：开关随工程落盘，开启态保存重开仍开启、可见带与
        // 走带回绕一致，Loop 导出不再用隐藏区间）。
        let saved_transport = self
            .port
            .with_project(|project| project.transport)
            .unwrap_or_default();
        sync_transport_range_views(ui, saved_transport, CycleSwitch::RestoreSaved);
        // ISS-MXX2M0RK 不复活：旧工程没有 `cycle_enabled` 字段时缺省关，
        // 绝不凭区间存在推断开启。
        ui.set_roll_framed_scope("".into());
        let width = slint::ComponentHandle::window(ui).size().width as f32;
        ui.set_roll_scroll_x(scroll_x);
        apply_view(ui, &view, width, scroll_x);
        let cache_key = self.port.revision_key();
        let zoom = ui.get_roll_ticks_per_pixel() as f32;
        let view_rc = std::rc::Rc::new(view.clone());
        seed_scroll_projection_cache(ui, cache_key, width, zoom, view_rc);
        let port = &self.port;
        if let Some(missing_specs) = self.port.with_project(|project| {
            let snapshot = crate::sfz_load::EmbeddedSfzSnapshot::from_project_and_assets(
                &project.embedded_samples,
                |hash| port.asset_bytes_shared(hash),
            );
            crate::missing_sounds::extract_sampler_tracks_with_snapshot(project, Some(&snapshot))
        }) {
            spawn_missing_sounds_for_specs(
                ui,
                missing_specs,
                project_dir.clone(),
                source_path.clone(),
            );
        }
        Ok(CommittedArchiveSwitch {
            label: label.to_owned(),
            view,
            project_dir,
            source_path,
        })
    }

    /// T-FIX-2019646 步骤三：引擎 reload（`Rc<RefCell>` UI 线程所有，
    /// 设备打开本就异步）+ 装配收尾。失败走既有响亮回执口径。
    pub fn finish_switch(
        &self,
        ui: &MainWindow,
        committed: CommittedArchiveSwitch,
    ) -> Result<(), String> {
        let CommittedArchiveSwitch {
            label,
            view,
            project_dir,
            source_path,
        } = committed;
        let label = label.as_str();
        // T-FIX-2016038：换工程是否刷新了引擎状态（reload 成功，或无主总线
        // 时重置了引擎）。只在这两种情形下清上一工程的引擎错误横幅——
        // 引擎缺席未动时（如启动即无引擎），旧横幅仍指向真实故障，不得清。
        let engine_refreshed = std::cell::Cell::new(false);
        let reload_outcome = self.port.with_project(|project| {
            let mut reload_error = None;
            if let Some(production) = self.production.as_ref() {
                let engine = production.borrow().engine_handle();
                engine
                    .borrow_mut()
                    .set_project_path(source_path.clone());
                engine
                    .borrow_mut()
                    .set_project_dir(project_dir.clone());
                let has_engine = engine.borrow().has_engine();
                if view.master.is_none() {
                    if has_engine {
                        let _ = engine.borrow_mut().close_device();
                        *engine.borrow_mut() = EngineHost::new();
                        engine.borrow_mut().set_quiet_diagnostics(true);
                        engine_refreshed.set(true);
                    }
                    production.borrow_mut().forget_audio_clip_report_tracking();
                    let reading = engine.borrow().transport();
                    apply_transport(ui, reading);
                } else if has_engine {
                    {
                        let audio_port = Rc::clone(&self.port);
                        engine
                            .borrow_mut()
                            .set_audio_asset_source(Box::new(move |hash| {
                                audio_port.asset_bytes(hash)
                            }));
                    }
                    let device_was_active = engine.borrow().device_active();
                    let rebuild = engine.borrow_mut().reload(project, self.quanta);
                    match rebuild {
                        Ok(rebuild) => {
                            engine_refreshed.set(true);
                            production
                                .borrow_mut()
                                .meters_mut()
                                .adopt(rebuild.collector);
                            engine.borrow_mut().stop_nonblocking();
                            let audible_end = crate::bridge::project_audible_end_tick(project);
                            let restored_reading = project
                                .transport
                                .playhead_ticks
                                .filter(|tick| *tick > 0)
                                .map(|saved| {
                                    let clamped = if audible_end > 0 {
                                        saved.min(audible_end)
                                    } else {
                                        saved
                                    };
                                    engine.borrow_mut().seek_nonblocking(clamped)
                                });
                            production
                                .borrow_mut()
                                .announce_audio_clip_skips(ui, project);
                            if device_was_active {
                                thread_local! {
                                    static PROJECT_OPEN_AUDIO_GEN: std::cell::Cell<u64> =
                                        const { std::cell::Cell::new(0) };
                                    static PROJECT_OPEN_AUDIO_TIMER: RefCell<Option<slint::Timer>> =
                                        const { RefCell::new(None) };
                                }
                                let config = apply_stored_sample_rate(apply_stored_buffer_size(
                                    yeban_engine::device::EngineConfig::from_project(project),
                                ));
                                let audible_end =
                                    crate::bridge::project_audible_end_tick(project);
                                let saved_tick =
                                    project.transport.playhead_ticks.filter(|tick| *tick > 0).map(|tick| {
                                        if audible_end > 0 { tick.min(audible_end) } else { tick }
                                    });
                                let next_gen = PROJECT_OPEN_AUDIO_GEN.with(|cell| {
                                    let g = cell.get().wrapping_add(1);
                                    cell.set(g);
                                    g
                                });
                                let prepared = production.borrow_mut().prepare_device_open(config);
                                match prepared {
                                    Ok((task, commit)) => {
                                        let (tx, rx) = std::sync::mpsc::channel();
                                        let spawned = std::thread::Builder::new()
                                            .name("yeban-audio-open".to_owned())
                                            .spawn(move || {
                                                let _ = tx.send(task.execute());
                                            });
                                        if let Err(error) = spawned {
                                            ui.set_audio_output_silent(true);
                                            let text = format!(
                                                "已打开 `{label}`，但无法启动音频设备线程（{error}）：                                                 播放将无声；编辑与导出不受影响"
                                            );
                                            eprintln!("[yeban-app] {text}");
                                            crate::toast::notify(ui, text, false);
                                            ui.set_show_floating_toast(true);
                                        } else {
                                            let commit_slot = Rc::new(RefCell::new(Some(commit)));
                                            let prod_cb = Rc::clone(production);
                                            let eng_cb = Rc::clone(&engine);
                                            let weak_ui = ui.as_weak();
                                            let label_owned = label.to_owned();
                                            let timer = slint::Timer::default();
                                            timer.start(
                                                slint::TimerMode::Repeated,
                                                std::time::Duration::from_millis(16),
                                                move || {
                                                    let stale = PROJECT_OPEN_AUDIO_GEN
                                                        .with(|cell| cell.get() != next_gen);
                                                    match rx.try_recv() {
                                                        Ok(Ok(handle)) => {
                                                            PROJECT_OPEN_AUDIO_TIMER.with(|slot| {
                                                                *slot.borrow_mut() = None;
                                                            });
                                                            if stale {
                                                                let _ = std::thread::Builder::new()
                                                                    .name("yeban-audio-close".to_owned())
                                                                    .spawn(move || drop(handle));
                                                                return;
                                                            }
                                                            if let Some(commit) =
                                                                commit_slot.borrow_mut().take()
                                                            {
                                                                let opening = prod_cb
                                                                    .borrow_mut()
                                                                    .commit_opened_device(
                                                                        commit, handle,
                                                                    );
                                                                crate::cli::emit(&[
                                                                    opening.status_line(),
                                                                ]);
                                                                if let Some(saved) = saved_tick {
                                                                    let _ = eng_cb
                                                                        .borrow_mut()
                                                                        .seek_nonblocking(saved);
                                                                }
                                                                if let Some(ui) = weak_ui.upgrade() {
                                                                    ui.set_audio_output_silent(
                                                                        false,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                        Ok(Err(error)) => {
                                                            PROJECT_OPEN_AUDIO_TIMER.with(|slot| {
                                                                *slot.borrow_mut() = None;
                                                            });
                                                            if stale {
                                                                return;
                                                            }
                                                            if let Some(ui) = weak_ui.upgrade() {
                                                                ui.set_audio_output_silent(true);
                                                                let text = format!(
                                                                    "已打开 `{label_owned}`，但音频设备未接线（{error}）：                                                                     播放将无声；编辑与导出不受影响"
                                                                );
                                                                eprintln!("[yeban-app] {text}");
                                                                crate::toast::notify(&ui, text, false);
                                                                ui.set_show_floating_toast(true);
                                                            }
                                                        }
                                                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                                                            if stale {
                                                                PROJECT_OPEN_AUDIO_TIMER.with(
                                                                    |slot| {
                                                                        *slot.borrow_mut() = None;
                                                                    },
                                                                );
                                                            }
                                                        }
                                                        Err(
                                                            std::sync::mpsc::TryRecvError::Disconnected,
                                                        ) => {
                                                            PROJECT_OPEN_AUDIO_TIMER.with(|slot| {
                                                                *slot.borrow_mut() = None;
                                                            });
                                                        }
                                                    }
                                                },
                                            );
                                            PROJECT_OPEN_AUDIO_TIMER.with(|slot| {
                                                *slot.borrow_mut() = Some(timer);
                                            });
                                        }
                                    }
                                    Err(error) => {
                                        ui.set_audio_output_silent(true);
                                        let text = format!(
                                            "已打开 `{label}`，但音频设备未接线（{error}）：                                             播放将无声；编辑与导出不受影响"
                                        );
                                        eprintln!("[yeban-app] {text}");
                                        crate::toast::notify(ui, text, false);
                                        ui.set_show_floating_toast(true);
                                    }
                                }
                            }
                            let reading = restored_reading
                                .unwrap_or_else(|| engine.borrow().transport());
                            apply_transport(ui, reading);
                        }
                        Err(error) => reload_error = Some(error.to_string()),
                    }
                }
            }
            reload_error
        });
        let reload_error = match reload_outcome {
            Some(error) => error,
            None => {
                return Err(format!(
                    "`{label}` 换会话后端口没有活工程（引擎换代无法进行）"
                ));
            }
        };
        if let Err(error) = (self.after)(
            ui,
            source_path
                .as_deref()
                .unwrap_or_else(|| std::path::Path::new(label)),
            &view,
        ) {
            let message = format!(
                "{OPEN_PROJECT_UI_SWAPPED_PREFIX}{label}`，但装配收尾失败（界面已是新工程，保存落点 / 走带 / 按键快照可能仍是上一版）：{error}。请重新打开这个工程；若仍失败，请打开「诊断」查看详情。"
            );
            crate::toast::notify(ui, message.clone(), true);
            ui.set_show_floating_toast(true);
            return Err(message);
        }
        if let Some(error) = reload_error {
            let recovery = if error.contains("SFZ") || error.contains("sfz") {
                "请先在缺失音源面板里「换成…」或「下载原音源」，装好 / 换好后重新打开这个工程。"
            } else {
                "请打开「诊断」查看详情并重新打开工程；若仍失败，请换回上一个工程。"
            };
            let message = format!(
                "{OPEN_PROJECT_UI_SWAPPED_PREFIX}{label}`，但引擎换代失败（播放侧仍是上一版）。{recovery}错误：{error}"
            );
            apply_engine_error(ui, EnginePublishOutcome::Failed(&error));
            crate::toast::notify(ui, message.clone(), true);
            ui.set_show_floating_toast(true);
            return Err(message);
        }
        if engine_refreshed.get() {
            // T-FIX-2016038：换工程成功后清掉上一工程残留的引擎错误横幅。
            // reload 已把新快照装进引擎，但 `after` 的 mark_applied 会让
            // 下一跳判定“已应用”而不发布，横幅若只靠 Published 清理就会
            // 永远残留；新工程若真有问题，后续发布失败会重新置横幅。
            apply_engine_error(ui, EnginePublishOutcome::Published);
        }
        if let Some(path) = source_path.as_deref() {
            retarget_autosave_target(ui, path);
        }
        Ok(())
    }
}

/// T-FIX-917：`OpenProjectRuntime` 在「界面已换、播放侧未换」时写出的错误前缀。
pub(super) const OPEN_PROJECT_UI_SWAPPED_PREFIX: &str = "界面已换成 `";

/// T-FIX-917：打开工程的错误是否属于「界面已经换了、只有播放引擎换代失败」。
pub(super) fn open_project_error_left_ui_swapped(message: &str) -> bool {
    message.starts_with(OPEN_PROJECT_UI_SWAPPED_PREFIX) && message.contains("但引擎换代失败")
}

/// 关掉「启动工程选择器」（幂等）。**唯一**关闭路径：直写
/// `set_startup_chooser_open(false)` 会把键盘焦点留在已隐藏的选择器控件上，
/// 新建工程后按 2 / Ctrl+S 无人接收（T-FIX-2019564 P6/P7）。
pub fn close_startup_chooser(ui: &MainWindow) {
    let was_open = ui.get_startup_chooser_open();
    ui.set_startup_chooser_open(false);
    ui.invoke_focus_shortcut_layer();
    // Only consider showing first-launch onboarding when closing an actually-open startup chooser
    // (never pop up over the piano roll on explicit `--open` or programmatic project switch).
    if was_open {
        let _ = crate::help::show_onboarding_if_first_launch(ui);
    }
}

/// 打开启动选择器，并把焦点送进面板的第一个动作（T-FIX-1480）。
pub fn open_startup_chooser(ui: &MainWindow) {
    if ui.get_onboarding_open() {
        ui.set_onboarding_open(false);
    }
    ui.set_startup_chooser_open(true);
    ui.invoke_focus_startup_chooser();
}

/// ⭐ **后台打开一次工程的结果**（T-FIX-428：工作线程交回、UI 线程排空）。
pub enum OpenProjectLoadOutcome {
    /// 读盘 / 解码 / 资产核对全过：归档在手里，等 UI 线程一次换入。
    Loaded(Box<crate::open::OpenedProject>),
    /// 打开失败：给用户看的完整原因（**非空**）。三处 GUI 拼装统一走
    Failed(String),
    /// 用户在加载中途点了取消：⛔ 不是失败（当前工程一位不动）。
    Cancelled,
}

/// **后台打开的进度读数**（T-FIX-428：判据与界面共读的一份快照）。
#[derive(Debug, Clone, PartialEq)]
pub struct OpenProjectLoadProgress {
    /// 当前阶段（读盘 / 解码 / 核对）。
    pub phase: crate::open::OpenLoadPhase,
    /// 0.0..=1.0 —— **阶段锚点**，不是实测字节比（解码 / 核对是单次不透明调用，
    pub fraction: f32,
    /// 这一轮读到的文件字节数（`read_capped` 回来的）；`None` = 还没开始读。
    pub file_bytes: Option<u64>,
    /// 读盘 / 解码跑在哪条线程上（工作线程在第一个阶段回调里写下；判据用它
    pub load_thread: Option<std::thread::ThreadId>,
}

impl Default for OpenProjectLoadProgress {
    fn default() -> Self {
        Self {
            phase: crate::open::OpenLoadPhase::Reading,
            fraction: 0.0,
            file_bytes: None,
            load_thread: None,
        }
    }
}

/// 一次加载的**上下文**（UI 线程在 `begin` 里写下，排空时读出 —— 回执与
#[derive(Debug, Clone, Default)]
pub(super) struct OpenProjectLoadContext {
    pub(super) path: Option<std::path::PathBuf>,
    pub(super) started: Option<std::time::Instant>,
    pub(super) save_first: bool,
}

/// ⭐ **后台打开工程的跨线程状态**（T-FIX-428）—— 与 [`MidiInState`] 同一条形状：
#[derive(Clone, Default)]
pub struct OpenProjectLoadState {
    pub(super) in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) slot: std::sync::Arc<std::sync::Mutex<Option<OpenProjectLoadOutcome>>>,
    pub(super) prewarmed:
        std::sync::Arc<std::sync::Mutex<Option<crate::engine_host::PrewarmedProjectAssets>>>,
    pub(super) worker: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
    pub(super) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) progress: std::sync::Arc<std::sync::Mutex<OpenProjectLoadProgress>>,
    pub(super) context: std::sync::Arc<std::sync::Mutex<OpenProjectLoadContext>>,
}

impl OpenProjectLoadState {
    /// 开始一次加载：占住单飞位、记下路径 / 开始时刻 / `save_first`、清掉上一轮
    pub fn begin(&self, path: std::path::PathBuf, save_first: bool) -> bool {
        if self
            .in_flight
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return false;
        }
        if let Ok(mut slot) = self.slot.lock() {
            *slot = None;
        }
        if let Ok(mut prewarmed) = self.prewarmed.lock() {
            *prewarmed = None;
        }
        if let Ok(mut progress) = self.progress.lock() {
            *progress = OpenProjectLoadProgress::default();
        }
        self.cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut context) = self.context.lock() {
            *context = OpenProjectLoadContext {
                path: Some(path),
                started: Some(std::time::Instant::now()),
                save_first,
            };
        }
        true
    }

    /// 这一刻有没有加载在飞。
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 用户点了取消（加载行的按钮）：只置标志 —— 工作线程在阶段之间检查它，
    pub fn request_cancel(&self) {
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 取消标志此刻是不是已置（工作线程在交回前最后再看一眼 —— 见
    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 取消标志的句柄（传给 `open_project_document_file_stepwise`）。
    pub(crate) fn cancel_flag(&self) -> &std::sync::atomic::AtomicBool {
        &self.cancel
    }

    /// 写一格进度（**工作线程**调）：阶段 + 锚点分数 + 文件字节数；同时记下
    pub fn set_progress(
        &self,
        phase: crate::open::OpenLoadPhase,
        fraction: f32,
        file_bytes: Option<u64>,
    ) {
        if let Ok(mut progress) = self.progress.lock() {
            progress.phase = phase;
            progress.fraction = fraction;
            progress.file_bytes = file_bytes;
            progress.load_thread = Some(std::thread::current().id());
        }
    }

    /// 进度快照（判据与 UI 线程共读）。
    pub fn progress(&self) -> OpenProjectLoadProgress {
        self.progress
            .lock()
            .ok()
            .map(|progress| progress.clone())
            .unwrap_or_default()
    }

    /// 存入后台线程预解码好的 SFZ / 音频资产（**工作线程**调，须在 `finish` 之前）。
    pub(crate) fn set_prewarmed(&self, assets: crate::engine_host::PrewarmedProjectAssets) {
        if let Ok(mut slot) = self.prewarmed.lock() {
            *slot = Some(assets);
        }
    }

    /// 取出后台线程预解码好的资产（UI 线程排空时调）。
    pub(crate) fn take_prewarmed(&self) -> Option<crate::engine_host::PrewarmedProjectAssets> {
        self.prewarmed.lock().ok().and_then(|mut slot| slot.take())
    }

    /// 交回一次结果（**工作线程**调）：放进槽、松开单飞位。
    pub fn finish(&self, outcome: OpenProjectLoadOutcome) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some(outcome);
        }
        self.in_flight
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// 记下工作线程的句柄（UI 线程调；判据用它 join —— 见
    pub fn set_worker(&self, handle: std::thread::JoinHandle<()>) {
        if let Ok(mut worker) = self.worker.lock() {
            *worker = Some(handle);
        }
    }

    /// 取出本次加载的上下文（排空时读回执字段用）。
    pub(super) fn load_context(&self) -> OpenProjectLoadContext {
        self.context
            .lock()
            .ok()
            .map(|context| context.clone())
            .unwrap_or_default()
    }
}

/// ⭐ **确定性等待**：等当前工作线程**真的结束**（join），⛔ 不用 sleep、⛔ 不用轮询。
pub fn wait_for_pending_open_project(state: &OpenProjectLoadState) -> bool {
    let handle = state
        .worker
        .lock()
        .ok()
        .and_then(|mut worker| worker.take());
    handle.is_some_and(|handle| handle.join().is_ok())
}

/// 插件装载超时阈值（T-FIX-340）。
pub const PLUGIN_LOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 一次插件装载的结局（工作线程算好，UI 线程只排空）。
#[derive(Debug)]
pub enum PluginLoadOutcome {
    /// 验证加载成功：落进工程的设备定义（实例已在工作线程内丢弃）。
    Loaded(yeban_model::DeviceDefinition),
    /// 验证加载失败：`load_device`／`load_device_with_jsfx` 的错误原文。
    Failed(String),
    /// 用户取消：⛔ 不是失败（当前工程一位不动）。
    Cancelled,
    /// 超时：阈值内未完成，标记失败。
    TimedOut {
        /// 超时阈值秒数。
        seconds: u64,
    },
}

/// 一次插件装载的上下文（UI 线程在 `begin` 里写下，排空时读出）。
#[derive(Debug, Clone, Default)]
pub(super) struct PluginLoadContext {
    pub(super) track_id: Option<yeban_model::EntityId>,
    pub(super) slot_index: usize,
    pub(super) track_name: String,
    pub(super) generation: u64,
}

/// ⭐ 后台装载插件的跨线程状态（T-FIX-340）。
#[derive(Clone)]
pub struct PluginLoadState {
    pub(super) in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) slot: std::sync::Arc<(
        std::sync::Mutex<Option<PluginLoadOutcome>>,
        std::sync::Condvar,
    )>,
    pub(super) worker: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
    pub(super) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) timeout_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(super) context: std::sync::Arc<std::sync::Mutex<PluginLoadContext>>,
}

impl Default for PluginLoadState {
    fn default() -> Self {
        Self {
            in_flight: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            epoch: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            generation: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            slot: std::sync::Arc::new((std::sync::Mutex::new(None), std::sync::Condvar::new())),
            worker: std::sync::Arc::new(std::sync::Mutex::new(None)),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            timeout_ms: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
                PLUGIN_LOAD_TIMEOUT.as_millis() as u64,
            )),
            context: std::sync::Arc::new(std::sync::Mutex::new(PluginLoadContext::default())),
        }
    }
}

impl PluginLoadState {
    /// 开始一次装载：占住单飞位、记下目标轨／槽位／代际、清掉上一轮结果；
    pub fn begin(
        &self,
        track_id: yeban_model::EntityId,
        slot_index: usize,
        track_name: String,
    ) -> Option<u64> {
        use std::sync::atomic::Ordering;
        let mut slot = self.slot.0.lock().ok()?;
        if self.in_flight.load(Ordering::SeqCst) || slot.is_some() {
            return None;
        }
        self.in_flight.store(true, Ordering::SeqCst);
        *slot = None;
        self.cancel.store(false, Ordering::SeqCst);
        if let Ok(mut context) = self.context.lock() {
            *context = PluginLoadContext {
                track_id: Some(track_id),
                slot_index,
                track_name,
                generation: self.generation.load(Ordering::SeqCst),
            };
        }
        Some(self.epoch.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// 交回一次结局；只认自己那一轮的 epoch，且只在在飞时收。
    pub fn finish(&self, epoch: u64, outcome: PluginLoadOutcome) -> bool {
        use std::sync::atomic::Ordering;
        let mut slot = ok_or_return!(self.slot.0.lock(), false);
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return false;
        }
        if !self.in_flight.swap(false, Ordering::SeqCst) {
            return false;
        }
        *slot = Some(outcome);
        self.slot.1.notify_all();
        true
    }

    /// 是否在飞。
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 置取消标志。
    pub fn request_cancel(&self) {
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// 取消标志是否已置。
    #[must_use]
    pub fn cancel_requested(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 工程已切换：代际 +1 并置取消。
    pub fn note_project_switched(&self) {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.request_cancel();
    }

    /// 当前工程代际。
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// 超时阈值。
    #[must_use]
    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.timeout_ms.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// 改超时阈值（只给判据改短；生产不动）。
    pub fn set_timeout(&self, timeout: std::time::Duration) {
        self.timeout_ms.store(
            timeout.as_millis() as u64,
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    /// 记下工作线程句柄（判据 join 用）。
    pub fn set_worker(&self, handle: std::thread::JoinHandle<()>) {
        if let Ok(mut worker) = self.worker.lock() {
            *worker = Some(handle);
        }
    }

    pub(super) fn take_outcome(&self) -> Option<PluginLoadOutcome> {
        self.slot.0.lock().ok().and_then(|mut slot| slot.take())
    }

    pub(super) fn load_context(&self) -> PluginLoadContext {
        self.context
            .lock()
            .map(|context| context.clone())
            .unwrap_or_default()
    }

    /// 确定性等结局进槽（Condvar，⛔ 不用 sleep 轮询）。
    pub fn wait_for_plugin_load_outcome(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut slot = ok_or_return!(self.slot.0.lock(), false);
        loop {
            if slot.is_some() {
                return true;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            slot = match self.slot.1.wait_timeout(slot, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }
}

/// 确定性等待：等当前工作线程真的结束（join）。
pub fn wait_for_pending_plugin_load(state: &PluginLoadState) -> bool {
    let handle = state
        .worker
        .lock()
        .ok()
        .and_then(|mut worker| worker.take());
    handle.is_some_and(|handle| handle.join().is_ok())
}

/// ⭐ 把已交回的装载结果落到界面上 —— 唯一提交 `Op::InsertDevice` 的地方。
pub fn apply_pending_plugin_load(
    ui: &MainWindow,
    state: &PluginLoadState,
    port: Option<&UndoPort>,
) -> bool {
    let outcome = some_or_return!(state.take_outcome(), false);
    let context = state.load_context();
    ui.set_plugin_loading(false);
    if context.generation != state.generation() {
        ui.set_plugin_notice("".into());
        return false;
    }
    let track_id = some_or_return!(context.track_id, false);
    let lang = current_language();
    match outcome {
        PluginLoadOutcome::Loaded(device) => {
            let Some(port) = port else {
                ui.set_plugin_error("没有撤销会话，插件装载未提交".into());
                ui.set_plugin_notice("".into());
                return false;
            };
            let device_name = device.name.clone();
            let ops = vec![yeban_model::Op::InsertDevice {
                track_id,
                slot_index: context.slot_index,
                device,
            }];
            let commit_label = format!("load plugin: {device_name} -> {}", context.track_name);
            match port.commit_ops(now_ms(), &commit_label, ops) {
                Ok(_) => {
                    ui.set_plugin_error("".into());
                    ui.set_plugin_notice(
                        format!(
                            "已装载 {device_name} → {}（{}）",
                            context.track_name,
                            crate::plugin_panel::PLUGIN_REGISTRATION_NOTE
                        )
                        .into(),
                    );
                    ui.set_plugin_target_label(context.track_name.clone().into());
                    refresh_undo_window(ui, port, true);
                }
                Err(error) => {
                    ui.set_plugin_error(format!("插件装载提交被拒绝: {error}").into());
                    ui.set_plugin_notice("".into());
                }
            }
        }
        PluginLoadOutcome::Failed(message) => {
            ui.set_plugin_error(message.into());
            ui.set_plugin_notice("".into());
        }
        PluginLoadOutcome::Cancelled => {
            ui.set_plugin_error("".into());
            ui.set_plugin_notice(PluginLoadText::Cancelled.text_in(lang).into());
        }
        PluginLoadOutcome::TimedOut { seconds } => {
            ui.set_plugin_error(PluginLoadText::TimedOut { seconds }.text_in(lang).into());
            ui.set_plugin_notice("".into());
        }
    }
    true
}

/// 插件后台装载的文案闭集；九语模板表由单测逐语看守。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PluginLoadText {
    Loading,
    Cancelling,
    Busy,
    TimedOut { seconds: u64 },
    Cancelled,
}

impl PluginLoadText {
    #[must_use]
    pub(super) fn text_in(self, lang: crate::cli::Language) -> String {
        use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match self {
            Self::Loading => crate::l9!(lang; "正在验证加载插件…".to_string(); "Verifying and loading plugin…".to_string(); "Vérification et chargement du plugin…".to_string(); "Verificando y cargando el plugin…".to_string(); "Verificando e carregando o plugin…".to_string(); "プラグインを検証して読み込んでいます…".to_string(); "플러그인을 확인하고 불러오는 중…".to_string(); "Проверка и загрузка плагина…".to_string(); "Plugin wird geprüft und geladen…".to_string()),
            Self::Cancelling => crate::l9!(lang; "正在取消…".to_string(); "Cancelling…".to_string(); "Annulation…".to_string(); "Cancelando…".to_string(); "Cancelando…".to_string(); "キャンセル中…".to_string(); "취소하는 중…".to_string(); "Отмена…".to_string(); "Wird abgebrochen…".to_string()),
            Self::Busy => match lang {
                ZhCn => "已有插件正在装载，请等它完成或取消".to_string(),
                EnUs => {
                    "A plugin is already loading; please wait for it to finish or cancel it"
                        .to_string()
                }
                FrFr => {
                    "Un plugin est déjà en cours de chargement ; attendez la fin ou annulez"
                        .to_string()
                }
                EsEs => {
                    "Ya se está cargando un plugin; espere a que termine o cancélelo".to_string()
                }
                PtBr => "Já há um plugin carregando; aguarde o término ou cancele".to_string(),
                JaJp => {
                    "すでにプラグインを読み込み中です。完了するまで待つか、キャンセルしてください"
                        .to_string()
                }
                KoKr => {
                    "이미 플러그인을 불러오는 중입니다. 완료될 때까지 기다리거나 취소하세요"
                        .to_string()
                }
                RuRu => {
                    "Плагин уже загружается; дождитесь завершения или отмените загрузку"
                        .to_string()
                }
                DeDe => {
                    "Ein Plugin wird bereits geladen; bitte warten Sie bis zum Abschluss oder brechen Sie ab"
                        .to_string()
                }
            },
            Self::TimedOut { seconds } => crate::l9!(lang; format!("插件装载超时（{seconds} 秒未完成），已取消（当前工程一位不动）"); format!( "Plugin load timed out (not finished within {seconds} seconds); cancelled (the current project is untouched)" ); format!( "Délai de chargement du plugin dépassé (non terminé en {seconds} secondes) ; annulé (le projet actuel est intact)" ); format!( "Se agotó el tiempo de carga del plugin (no terminó en {seconds} segundos); cancelado (el proyecto actual no se ha modificado)" ); format!( "Tempo de carregamento do plugin esgotado (não concluído em {seconds} segundos); cancelado (o projeto atual não foi alterado)" ); format!( "プラグインの読み込みがタイムアウトしました（{seconds} 秒以内に完了しませんでした）。キャンセルしました（現在のプロジェクトは変更されていません）" ); format!( "플러그인 불러오기 시간 초과({seconds}초 안에 완료되지 않음). 취소했습니다(현재 프로젝트는 변경되지 않았습니다)" ); format!( "Время загрузки плагина истекло (не завершено за {seconds} с); отменено (текущий проект не изменён)" ); format!( "Zeitüberschreitung beim Laden des Plugins (nicht innerhalb von {seconds} Sekunden abgeschlossen); abgebrochen (das aktuelle Projekt ist unverändert)" )),
            Self::Cancelled => match lang {
                ZhCn => "已取消插件装载（当前工程一位不动）".to_string(),
                EnUs => "Plugin load cancelled (the current project is untouched)".to_string(),
                FrFr => "Chargement du plugin annulé (le projet actuel est intact)".to_string(),
                EsEs => {
                    "Carga del plugin cancelada (el proyecto actual no se ha modificado)"
                        .to_string()
                }
                PtBr => {
                    "Carregamento do plugin cancelado (o projeto atual não foi alterado)"
                        .to_string()
                }
                JaJp => {
                    "プラグインの読み込みをキャンセルしました（現在のプロジェクトは変更されていません）"
                        .to_string()
                }
                KoKr => {
                    "플러그인 불러오기를 취소했습니다(현재 프로젝트는 변경되지 않았습니다)"
                        .to_string()
                }
                RuRu => "Загрузка плагина отменена (текущий проект не изменён)".to_string(),
                DeDe => {
                    "Laden des Plugins abgebrochen (das aktuelle Projekt ist unverändert)"
                        .to_string()
                }
            },
        }
    }
}

/// 阶段的人话（加载行与判据共读的一份文案；与 [`crate::open::OpenLoadPhase`] 的
pub(super) fn open_load_phase_label(phase: crate::open::OpenLoadPhase) -> String {
    match phase {
        crate::open::OpenLoadPhase::Reading => crate::tr!("正在读取工程文件…"),
        crate::open::OpenLoadPhase::Decoding => crate::tr!("正在解码工程容器…"),
        crate::open::OpenLoadPhase::Auditing => crate::tr!("正在核对资产…"),
        crate::open::OpenLoadPhase::BuildingView => crate::tr!("正在准备界面…"),
    }
}

/// ⭐ **把状态里的进度写进 Slint 属性**（⛔ 只能在 UI 线程上调）。
pub(super) fn apply_open_project_progress(ui: &MainWindow, state: &OpenProjectLoadState) {
    let progress = state.progress();
    ui.set_open_project_loading(true);
    ui.set_open_project_progress(progress.fraction);
    ui.set_open_project_status(
        format!(
            "{} {:.0}%",
            open_load_phase_label(progress.phase),
            progress.fraction * 100.0
        )
        .into(),
    );
}

/// ⭐ **把已交回的加载结果落到界面上** —— 唯一写 `module-status` 回执的地方。
pub fn apply_pending_open_project(
    ui: &MainWindow,
    state: &OpenProjectLoadState,
    runtime: &std::rc::Rc<dyn OpenProjectRuntime>,
) -> bool {
    let context = state.load_context();
    let (Some(path), Some(started)) = (context.path.clone(), context.started) else {
        return false;
    };
    let outcome = some_or_return!(
        state.slot.lock().ok().and_then(|mut slot| slot.take()),
        false
    );
    // T-FIX-2019608：取消在排空前一刻也要算数——加载/预热期间点了取消，
    // 即使结果已交回也不换工程，当前工程一位不动。
    let outcome = match outcome {
        OpenProjectLoadOutcome::Loaded(_) if state.cancel_requested() => {
            let _ = state.take_prewarmed();
            OpenProjectLoadOutcome::Cancelled
        }
        other => other,
    };
    // T-FIX-2019631：最终切换分段——Loaded 不再在排空这一拍同步换入，
    // 经 stage_open_switch 的定时器阶段推进（进度先画、阶段间复查取消）。
    if let OpenProjectLoadOutcome::Loaded(document) = outcome {
        stage_open_switch(
            ui,
            state,
            runtime,
            path,
            started,
            context.save_first,
            document,
        );
        return true;
    }
    let (receipt, ok) = match outcome {
        OpenProjectLoadOutcome::Loaded(_) => unreachable!("Loaded 已走分段切换"),
        OpenProjectLoadOutcome::Failed(message) => {
            // T-FIX-2020117 F1：打开失败也扫一遍同目录草稿——完好草稿
            // 进恢复面板，不让用户对着损坏主文件无路可走。
            super::tracks_mixer::spawn_recovery_scan_after_open_failure(ui, &path);
            (
                module_receipt(
                    "open-project",
                    &module_error_fields("open-project", &message),
                ),
                false,
            )
        }
        OpenProjectLoadOutcome::Cancelled => (cancelled_open_receipt(&path), false),
    };
    finish_open_switch(ui, started, &receipt, ok, false, None);
    true
}

/// T-FIX-2019631：取消打开的回执（排空取消与分段间取消共用一份口径）。
pub(super) fn cancelled_open_receipt(path: &std::path::Path) -> String {
    module_receipt(
        "open-project",
        &[
            "outcome=cancelled".to_owned(),
            format!("path={}", path.display()),
            "error=cancelled".to_owned(),
            "message=\"用户取消了打开（当前工程一位没动）\"".to_owned(),
        ],
    )
}

/// T-FIX-2019631：打开收尾的唯一出口（清遮罩、回执、兼容提示、设置警告）。
pub(super) fn finish_open_switch(
    ui: &MainWindow,
    started: std::time::Instant,
    receipt: &str,
    ok: bool,
    ui_swapped: bool,
    compatibility_notice: Option<String>,
) {
    ui.set_open_project_loading(false);
    ui.set_open_project_progress(if ok { 1.0 } else { 0.0 });
    ui.set_open_project_status(String::new().into());
    if ok || ui_swapped {
        close_startup_chooser(ui);
    }
    apply_module_receipt(ui, receipt, ok);
    module_trace("open-project", started, receipt);
    if ok && let Some(text) = compatibility_notice {
        crate::toast::notify(ui, text, false);
        ui.set_show_floating_toast(true);
    }
    report_pending_settings_warnings(ui);
}

thread_local! {
    static LAST_FAILED_OPEN_PATH: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Returns the path of the most recent failed project open (for backup restore
/// when `current_target()` is `None` or still pointing at a previous project).
#[must_use]
pub fn last_failed_open_path() -> Option<std::path::PathBuf> {
    LAST_FAILED_OPEN_PATH.with(|slot| slot.borrow().clone())
}

/// Records a failed project open path (or clears it with `None`).
pub fn record_failed_open_path(path: Option<std::path::PathBuf>) {
    LAST_FAILED_OPEN_PATH.with(|slot| *slot.borrow_mut() = path);
}

/// T-FIX-2019646：切换结果 → 回执三元组（成功记最近工程；失败走既有
/// `module_error_fields` 响亮回执，界面已换语义不变）。
pub(super) fn open_switch_receipt(
    ui: &MainWindow,
    path: &std::path::Path,
    save_first: bool,
    result: Result<(), String>,
) -> (String, bool, bool) {
    match result {
        Ok(()) => {
            record_failed_open_path(None);
            crate::settings::record_recent_project_async(path, yeban_model::project::now_unix_ms());
            (
                module_receipt(
                    "open-project",
                    &[
                        "outcome=ok".to_owned(),
                        format!("path={}", path.display()),
                        format!("tracks={}", slint::Model::row_count(&ui.get_track_names())),
                        format!("savedFirst={save_first}"),
                    ],
                ),
                true,
                true,
            )
        }
        Err(message) => {
            if !crate::autosave::is_backup_path(path) {
                record_failed_open_path(Some(path.to_path_buf()));
            }
            let swapped = open_project_error_left_ui_swapped(&message);
            (
                module_receipt(
                    "open-project",
                    &module_error_fields("open-project", &message),
                ),
                false,
                swapped,
            )
        }
    }
}

/// T-FIX-2019631 + T-FIX-2019646：最终切换分段。0.90 画 BuildingView；
/// 拍间复查取消、灌预热资产、画 0.95；再分三拍——prepare（投影，
/// 画 0.97）→ 复查取消（最后可取消点，取消经 abort 恢复选中轨、
/// 当前工程一位不动）→ commit（会话切换+投影落点，提交点，画
/// 0.99）→ finish（引擎 reload+收尾）。引擎仍是 UI 线程
/// `Rc<RefCell>`，移出需所有权重构；分段后每拍只剩单步耗时，
/// 三步毫秒数落日志供大工程实机测量。失败走既有响亮回执。
pub(super) fn stage_open_switch(
    ui: &MainWindow,
    state: &OpenProjectLoadState,
    runtime: &std::rc::Rc<dyn OpenProjectRuntime>,
    path: std::path::PathBuf,
    started: std::time::Instant,
    save_first: bool,
    document: Box<crate::open::OpenedProject>,
) {
    state.set_progress(
        crate::open::OpenLoadPhase::BuildingView,
        0.90,
        state.progress().file_bytes,
    );
    apply_open_project_progress(ui, state);
    let weak = ui.as_weak();
    let stage_state = state.clone();
    let stage_runtime = std::rc::Rc::clone(runtime);
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        if stage_state.cancel_requested() {
            let _ = stage_state.take_prewarmed();
            let receipt = cancelled_open_receipt(&path);
            finish_open_switch(&ui, started, &receipt, false, false, None);
            return;
        }
        if let Some(prewarmed) = stage_state.take_prewarmed() {
            stage_runtime.install_prewarmed_assets(prewarmed);
        }
        stage_state.set_progress(
            crate::open::OpenLoadPhase::BuildingView,
            0.95,
            stage_state.progress().file_bytes,
        );
        apply_open_project_progress(&ui, &stage_state);
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            if stage_state.cancel_requested() {
                let receipt = cancelled_open_receipt(&path);
                finish_open_switch(&ui, started, &receipt, false, false, None);
                return;
            }
            let label = path.display().to_string();
            let compatibility_notice = crate::open::open_compatibility_notice(
                &document.archive.project,
                &document.archive.load_notes,
                current_language(),
            );
            // T-FIX-2020526：缺失资产披露与装载提示同出口（toast），
            // 明细同时进日志，不再只给通用 open-project 错误。
            let missing_notice = crate::open::missing_assets_notice(
                &document.asset_audit.missing,
                current_language(),
            );
            if let Some(notice) = &missing_notice {
                eprintln!("[yeban-app] open-project missing-assets path={label} {notice}");
            }
            let compatibility_notice = match (compatibility_notice, missing_notice) {
                (Some(base), Some(missing)) => Some(format!("{base} {missing}")),
                (base, missing) => base.or(missing),
            };
            // T-FIX-2019646 拍一：prepare（投影）。失败 = 当前工程不动。
            let prepare_started = std::time::Instant::now();
            let prepared = match stage_runtime.prepare_archive_switch(
                &ui,
                &label,
                document.archive,
                path.parent(),
                Some(&path),
            ) {
                Ok(prepared) => prepared,
                Err(message) => {
                    let (receipt, ok, ui_swapped) =
                        open_switch_receipt(&ui, &path, save_first, Err(message));
                    finish_open_switch(
                        &ui,
                        started,
                        &receipt,
                        ok,
                        ui_swapped,
                        compatibility_notice,
                    );
                    return;
                }
            };
            let prepare_ms = prepare_started.elapsed().as_millis();
            stage_state.set_progress(
                crate::open::OpenLoadPhase::BuildingView,
                0.97,
                stage_state.progress().file_bytes,
            );
            apply_open_project_progress(&ui, &stage_state);
            let weak = ui.as_weak();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                // 最后可取消点：commit 之前取消，恢复选中轨、工程不动。
                if stage_state.cancel_requested() {
                    stage_runtime.abort_archive_switch(&ui, prepared);
                    let receipt = cancelled_open_receipt(&path);
                    finish_open_switch(&ui, started, &receipt, false, false, None);
                    return;
                }
                // T-FIX-2019646 拍二：commit（提交点，会话已换）。
                let commit_started = std::time::Instant::now();
                let committed = match stage_runtime.commit_archive_switch(&ui, prepared) {
                    Ok(committed) => committed,
                    Err(message) => {
                        let (receipt, ok, ui_swapped) =
                            open_switch_receipt(&ui, &path, save_first, Err(message));
                        finish_open_switch(
                            &ui,
                            started,
                            &receipt,
                            ok,
                            ui_swapped,
                            compatibility_notice,
                        );
                        return;
                    }
                };
                let commit_ms = commit_started.elapsed().as_millis();
                stage_state.set_progress(
                    crate::open::OpenLoadPhase::BuildingView,
                    0.99,
                    stage_state.progress().file_bytes,
                );
                apply_open_project_progress(&ui, &stage_state);
                let weak = ui.as_weak();
                slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                    let Some(ui) = weak.upgrade() else {
                        return;
                    };
                    // T-FIX-2019646 拍三：finish（引擎 reload + 收尾）。
                    let finish_started = std::time::Instant::now();
                    let result = stage_runtime.finish_archive_switch(&ui, committed);
                    eprintln!(
                        "[yeban-app] open switch stages prepare_ms={prepare_ms} \
                         commit_ms={commit_ms} finish_ms={}",
                        finish_started.elapsed().as_millis()
                    );
                    let (receipt, ok, ui_swapped) =
                        open_switch_receipt(&ui, &path, save_first, result);
                    finish_open_switch(
                        &ui,
                        started,
                        &receipt,
                        ok,
                        ui_swapped,
                        compatibility_notice,
                    );
                });
            });
        });
    });
}

/// 启动选择器三条打开路径的**去向**：决定成功后用哪个换入入口、写哪条回执。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StartupOpenVia {
    /// 「最近工程」：命名工程，成功后记最近清单。
    Recent,
    /// 「工程模板 / 我的模板」：未命名副本，不回写模板、不记最近。
    Template,
    /// 「打开已有工程…」文件选择器：命名工程，成功后记最近清单。
    File,
    /// 演示工程：未命名副本，排空时走音源预检（T-FIX-2005006）。
    Demo,
}

impl StartupOpenVia {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Template => "template",
            Self::File => "file",
            Self::Demo => "demo",
        }
    }

    pub(super) fn error_code(self) -> &'static str {
        match self {
            Self::Recent => "open-recent",
            Self::Template => "open-template",
            Self::File => "open-file",
            Self::Demo => "load-demo",
        }
    }

    /// 命名工程（会记最近清单、走 `titled` 的换入路径）。
    pub(super) fn is_titled(self) -> bool {
        matches!(self, Self::Recent | Self::File)
    }

    /// T-FIX-2019840：打开后登记的保存落点（唯一口径）。命名工程落点
    /// 即原文件；模板 / 演示是未命名副本，落点为空——标题不指向源
    /// 文件、首次保存走另存选择器、绝不覆写模板 / 演示文件本身。
    /// 相对资产解析仍由调用方的 `project_dir` 承担，不受此影响。
    pub(super) fn save_source_path(self, path: &std::path::Path) -> Option<&std::path::Path> {
        self.is_titled().then_some(path)
    }
}

#[cfg(test)]
mod startup_open_save_target_tests {
    use super::StartupOpenVia;
    use std::path::Path;

    /// T-FIX-2019840（审计 R1762-2 F1）：从模板新建 / 打开演示后保存
    /// 落点必须为空。落点为空 ⇒ `apply_opened_project_save_status`
    /// 置空 autosave 目标、标题回落工程标题、Ctrl+S 走另存选择器，
    /// 保存不覆写模板 / 演示文件。命名工程落点仍是原文件，不回归。
    #[test]
    fn template_and_demo_open_with_no_save_target() {
        let template = Path::new("/factory/templates/band.yeban");
        assert_eq!(
            StartupOpenVia::Template.save_source_path(template),
            None,
            "模板打开不得把模板文件登记为保存落点"
        );
        let demo = Path::new("/factory/demos/song.yeban");
        assert_eq!(
            StartupOpenVia::Demo.save_source_path(demo),
            None,
            "演示打开不得把演示文件登记为保存落点"
        );
        let project = Path::new("/home/user/song.yeban");
        assert_eq!(
            StartupOpenVia::Recent.save_source_path(project),
            Some(project),
            "最近工程落点仍是原文件"
        );
        assert_eq!(
            StartupOpenVia::File.save_source_path(project),
            Some(project),
            "文件打开落点仍是原文件"
        );
    }
}

/// 一次启动器后台打开的身份：去向 + 原路径（原字节，⛔ 不 lossy） + 开始时刻。
pub(super) struct StartupOpenRequest {
    pub(super) via: StartupOpenVia,
    pub(super) path: std::path::PathBuf,
    pub(super) started: std::time::Instant,
}

/// 启动选择器的**后台打开状态**（T-FIX-428 同一套 `OpenProjectLoadState`）。
#[derive(Clone)]
pub struct StartupOpenLoad {
    pub(super) state: OpenProjectLoadState,
    pub(super) pending: Rc<RefCell<Option<StartupOpenRequest>>>,
    pub(super) titled: Rc<dyn OpenProjectRuntime>,
    pub(super) untitled: Rc<PortOpenProject>,
    pub(super) demo_sound: Rc<RefCell<Option<Rc<DemoSoundWire>>>>,
}

impl StartupOpenLoad {
    /// 等当前工作线程真的结束（判据用；生产路径不调用）。
    pub fn wait(&self) -> bool {
        wait_for_pending_open_project(&self.state)
    }

    /// 这一刻有没有加载在飞。
    pub fn is_in_flight(&self) -> bool {
        self.state.is_in_flight()
    }

    /// 状态句柄克隆（`--open` 主遮罩取消按钮与运行期打开共用同一取消入口时用）。
    pub fn cancel_state(&self) -> OpenProjectLoadState {
        self.state.clone()
    }

    /// 进度快照（判据断言读盘线程不是 UI 线程）。
    pub fn progress(&self) -> OpenProjectLoadProgress {
        self.state.progress()
    }

    /// `--open` 首窗后异步打开指定工程文件（T-FIX-2016290）：与选择器「打开已有
    /// 工程…」同一条 `begin_startup_open` 管线（`via=File`，成功记最近、失败响亮
    /// 回执、取消不动当前工程），不新造第二套打开逻辑。调用前窗口必须已建成，
    /// 进度经 `startup-open-progress` 与主遮罩 `open-project-progress` 双写可见。
    pub fn begin_file(&self, ui: &MainWindow, path: std::path::PathBuf) -> bool {
        begin_startup_open(ui, &self.state, &self.pending, StartupOpenVia::File, path)
    }

    /// 在 UI 线程落一次已交回的结果（判据用；生产路径由排空回调调同一段）。
    pub fn apply(&self, ui: &MainWindow) -> bool {
        apply_startup_open_result(
            ui,
            &self.state,
            &self.pending,
            &self.titled,
            &self.untitled,
            &self.demo_sound,
        )
    }
}

/// 把启动器后台加载的进度写进启动选择器自己的三格（对话框盖住主界面时也可见）。
pub(super) fn apply_startup_open_progress(ui: &MainWindow, state: &OpenProjectLoadState) {
    let progress = state.progress();
    let status = format!(
        "{} {:.0}%",
        open_load_phase_label(progress.phase),
        progress.fraction * 100.0
    );
    ui.set_startup_open_loading(true);
    ui.set_startup_open_progress(progress.fraction);
    ui.set_startup_open_status(status.clone().into());
    // T-FIX-2016290：`--open` 不开选择器，同一份真实进度同步写主遮罩才看得见；
    // 选择器开着时主遮罩在选择器（z 9700）之下，双写无可见副作用。
    ui.set_open_project_loading(true);
    ui.set_open_project_progress(progress.fraction);
    ui.set_open_project_status(status.into());
}

/// 起一次启动器后台打开：单飞检查 ⇒ 写下三格中间态 ⇒ 工作线程读盘 / 解码 / 核对。
pub(super) fn begin_startup_open(
    ui: &MainWindow,
    state: &OpenProjectLoadState,
    pending: &Rc<RefCell<Option<StartupOpenRequest>>>,
    via: StartupOpenVia,
    path: std::path::PathBuf,
) -> bool {
    if !state.begin(path.clone(), false) {
        report_module_failure(
            ui,
            "startup-chooser",
            "busy",
            "已有工程正在打开（不并发、不排队），请等它完成或取消。",
            None,
        );
        return false;
    }
    *pending.borrow_mut() = Some(StartupOpenRequest {
        via,
        path: path.clone(),
        started: std::time::Instant::now(),
    });
    ui.set_startup_open_loading(true);
    ui.set_startup_open_progress(0.0);
    ui.set_startup_open_status(
        format!(
            "{} 0%",
            open_load_phase_label(crate::open::OpenLoadPhase::Reading)
        )
        .into(),
    );
    ui.set_startup_open_notice("".into());
    ui.set_open_project_loading(true);
    ui.set_open_project_progress(0.0);
    ui.set_open_project_status(
        format!(
            "{} 0%",
            open_load_phase_label(crate::open::OpenLoadPhase::Reading)
        )
        .into(),
    );
    let worker_state = state.clone();
    let worker_weak = ui.as_weak();
    let options = crate::open::gui_open_options();
    let handle = std::thread::spawn(move || {
        let mut on_phase =
            |phase: crate::open::OpenLoadPhase, fraction: f32, file_bytes: Option<u64>| {
                worker_state.set_progress(phase, fraction, file_bytes);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_startup_open_progress_requested();
                });
            };
        let loaded = crate::open::open_project_document_file_stepwise(
            &path,
            &options,
            worker_state.cancel_flag(),
            &mut on_phase,
        );
        let outcome =
            if worker_state.cancel_requested() {
                OpenProjectLoadOutcome::Cancelled
            } else {
                match loaded {
                    Ok(Some(document)) => {
                        // #20：资产核对完成后立即把进度推进到 88%（进入预加载阶段），
                        // 避免 15–45s 音源解码期间一直停在「正在核对资产… 85%」。
                        on_phase(crate::open::OpenLoadPhase::BuildingView, 0.88, None);
                        if matches!(via, StartupOpenVia::Demo) {
                            let _ = crate::builtin_sounds::load_builtin_sounds();
                        }
                        if worker_state.cancel_requested() {
                            OpenProjectLoadOutcome::Cancelled
                        } else {
                            let prewarmed = crate::engine_host::EngineHost::prewarm_project_assets(
                                &document.archive.project,
                                &document.archive.assets,
                                path.parent(),
                                &|| worker_state.cancel_requested(),
                            );
                            if worker_state.cancel_requested() {
                                OpenProjectLoadOutcome::Cancelled
                            } else {
                                on_phase(crate::open::OpenLoadPhase::BuildingView, 0.96, None);
                                worker_state.set_prewarmed(prewarmed);
                                OpenProjectLoadOutcome::Loaded(Box::new(document))
                            }
                        }
                    }
                    Ok(None) => OpenProjectLoadOutcome::Cancelled,
                    Err(error) => OpenProjectLoadOutcome::Failed(
                        crate::open::open_failure_message_in(&path, &error, current_language()),
                    ),
                }
            };
        worker_state.finish(outcome);
        let _ = worker_weak.upgrade_in_event_loop(|ui| {
            ui.invoke_startup_open_drain_requested();
        });
    });
    state.set_worker(handle);
    true
}

/// 落一次启动器后台打开的结果（生产排空与判据共用这一段）。
pub(super) fn apply_startup_open_result(
    ui: &MainWindow,
    state: &OpenProjectLoadState,
    pending: &Rc<RefCell<Option<StartupOpenRequest>>>,
    titled: &Rc<dyn OpenProjectRuntime>,
    untitled: &Rc<PortOpenProject>,
    demo_sound: &Rc<RefCell<Option<Rc<DemoSoundWire>>>>,
) -> bool {
    let outcome = some_or_return!(
        state.slot.lock().ok().and_then(|mut slot| slot.take()),
        false
    );
    let request = some_or_return!(pending.borrow_mut().take(), false);
    if matches!(outcome, OpenProjectLoadOutcome::Loaded(_)) {
        // 建视图阶段（换入/投影在 UI 线程同步做）：先把阶段锚点写上再动手，
        // 进度单调推进到 0.95，成功后由下方清遮罩收尾，不用定时假进度。
        let file_bytes = state.progress().file_bytes;
        state.set_progress(crate::open::OpenLoadPhase::BuildingView, 0.95, file_bytes);
        apply_startup_open_progress(ui, state);
    } else {
        ui.set_startup_open_loading(false);
        ui.set_startup_open_progress(0.0);
        ui.set_startup_open_status(String::new().into());
        ui.set_open_project_loading(false);
        ui.set_open_project_progress(0.0);
        ui.set_open_project_status(String::new().into());
    }
    let path = request.path;
    let display = path.display().to_string();
    let fail = |ui: &MainWindow, message: &str, via: StartupOpenVia| {
        let ui_swapped = open_project_error_left_ui_swapped(message);
        if ui_swapped {
            close_startup_chooser(ui);
            // 失败不写「最近」：这条路径虽然已经把画面换成了新工程，但引擎没换成新工程，
            // 用户看到的是失败提示；把失败工程写进最近会让下次启动再次踩同一个坑。
            apply_engine_error(ui, EnginePublishOutcome::Failed(message));
            crate::toast::notify(
                ui,
                format!(
                    "工程已打开，但播放引擎没换成新工程：{message}；编辑与导出不受影响。请在「音源管理」或「诊断」里修复后重新打开。"
                ),
                true,
            );
            ui.set_show_floating_toast(true);
        }
        // T-FIX-2015991：失败遗留缺音源弹窗——记下“未打开”，取消时凭此回选择器。
        if ui.get_smart_download_open() {
            ui.set_startup_open_notice(
                crate::tr!("未打开：本次打开失败（缺失音源下载已取消）").into(),
            );
        }
        let receipt = module_receipt(
            "startup-chooser",
            &module_error_fields(via.error_code(), message),
        );
        apply_module_receipt(ui, &receipt, false);
        module_trace("startup-chooser", request.started, &receipt);
        if ui_swapped {
            report_pending_settings_warnings(ui);
        }
    };
    let prewarmed = state.take_prewarmed();
    match outcome {
        OpenProjectLoadOutcome::Loaded(document) => {
            let missing_notice = crate::open::missing_assets_notice(
                &document.asset_audit.missing,
                current_language(),
            );
            let missing_count = document.asset_audit.missing.len();
            let archive = document.archive;
            let label = display.clone();
            let result = match request.via {
                StartupOpenVia::Template => {
                    if let Some(prewarmed) = prewarmed {
                        untitled.install_prewarmed_assets(prewarmed);
                    }
                    untitled
                        .open_archive_runtime(
                            ui,
                            &label,
                            archive,
                            path.parent(),
                            StartupOpenVia::Template.save_source_path(&path),
                        )
                        .map(|_| DemoOpenOutcome::Opened)
                }
                StartupOpenVia::Recent | StartupOpenVia::File => {
                    if let Some(prewarmed) = prewarmed {
                        titled.install_prewarmed_assets(prewarmed);
                    }
                    titled
                        .open_archive(ui, &label, archive, path.parent(), Some(&path))
                        .map(|()| DemoOpenOutcome::Opened)
                }
                StartupOpenVia::Demo => {
                    let mut archive = archive;
                    archive
                        .project
                        .record_creation_time(yeban_model::project::now_unix_ms());
                    open_demo_with_sound_precheck(
                        ui,
                        untitled,
                        demo_sound,
                        format!("file:{}", path.display()),
                        archive,
                        path.parent().map(std::path::Path::to_path_buf),
                        StartupOpenVia::Demo
                            .save_source_path(&path)
                            .map(std::path::Path::to_path_buf),
                        prewarmed,
                    )
                }
            };
            match result {
                Ok(DemoOpenOutcome::Opened) => {
                    if request.via.is_titled() {
                        crate::settings::record_recent_project_async(
                            &path,
                            yeban_model::project::now_unix_ms(),
                        );
                    }
                    close_startup_chooser(ui);
                    if let Some(notice) = &missing_notice {
                        // T-FIX-2020526：启动器/`--open` 打开缺失资产工程
                        // 须披露缺失项并给重定位入口，明细进日志。
                        eprintln!(
                            "[yeban-app] startup-chooser missing-assets path={display} {notice}"
                        );
                        crate::toast::notify(ui, notice.clone(), true);
                        ui.set_show_floating_toast(true);
                    }
                    let receipt = emit_module_receipt(
                        ui,
                        "startup-chooser",
                        &[
                            "outcome=ok".to_owned(),
                            format!("via={}", request.via.label()),
                            format!("path={display}"),
                            format!("tracks={}", slint::Model::row_count(&ui.get_track_names())),
                            format!("missingAssets={missing_count}"),
                        ],
                        true,
                    );
                    module_trace("startup-chooser", request.started, &receipt);
                    if request.via.is_titled() {
                        report_pending_settings_warnings(ui);
                    }
                }
                Ok(DemoOpenOutcome::DownloadingSounds) => {
                    // 缺内置音源正在弹窗补装：保持启动器打开让 `demo-sound-open` 面板可见，
                    // 等音源全部下完再由 `apply_demo_sound_event` 收尾并关闭启动器。
                }
                Err(message) => fail(ui, &message, request.via),
            }
        }
        OpenProjectLoadOutcome::Failed(message) => {
            super::tracks_mixer::spawn_recovery_scan_after_open_failure(ui, &path);
            fail(ui, &message, request.via)
        }
        OpenProjectLoadOutcome::Cancelled => {
            let receipt = emit_module_receipt(
                ui,
                "startup-chooser",
                &[
                    "outcome=cancelled".to_owned(),
                    format!("via={}", request.via.label()),
                    format!("path={display}"),
                    "error=cancelled".to_owned(),
                    "message=\"用户取消了打开（当前工程一位没动）\"".to_owned(),
                ],
                false,
            );
            module_trace("startup-chooser", request.started, &receipt);
        }
    }
    ui.set_startup_open_loading(false);
    ui.set_startup_open_progress(0.0);
    ui.set_startup_open_status(String::new().into());
    ui.set_open_project_loading(false);
    ui.set_open_project_progress(0.0);
    ui.set_open_project_status(String::new().into());
    true
}

/// 第二个进程转交的打开处理器（UI 线程执行；返回是否受理）。
type ForwardedOpenHandler = Rc<dyn Fn(&MainWindow, std::path::PathBuf) -> bool>;

/// ⭐ **运行期「打开工程」的唯一接线**：`.slint` 的 `open-project` 回调 ⇒ 对话框 ⇒
pub fn wire_open_project(
    ui: &MainWindow,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    runtime: Rc<dyn OpenProjectRuntime>,
    save_first: bool,
    port: Option<&Rc<UndoPort>>,
) -> OpenProjectLoadState {
    let state = OpenProjectLoadState::default();
    let drain_state = state.clone();
    let drain_runtime = Rc::clone(&runtime);
    let drain_weak = ui.as_weak();
    ui.on_open_project_drain_requested(move || {
        let weak = drain_weak.clone();
        let state = drain_state.clone();
        let runtime = Rc::clone(&drain_runtime);
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let ui = try_upgrade_ui!(weak);
            apply_pending_open_project(&ui, &state, &runtime);
        });
    });
    let progress_state = state.clone();
    let progress_weak = ui.as_weak();
    ui.on_open_project_progress_requested(move || {
        let ui = try_upgrade_ui!(progress_weak);
        apply_open_project_progress(&ui, &progress_state);
    });
    let cancel_state = state.clone();
    let cancel_weak = ui.as_weak();
    ui.on_cancel_open_project(move || {
        cancel_state.request_cancel();
        if let Some(ui) = cancel_weak.upgrade() {
            ui.set_open_project_status("正在取消…".into());
        }
    });
    let pending = Rc::new(Cell::new(false));
    let open_state = state.clone();
    let open_picker = Rc::clone(&picker);
    let weak = ui.as_weak();
    let save_first_for_load = port.is_none() && save_first;
    let start_open: Rc<dyn Fn()> = Rc::new({
        let weak = weak.clone();
        let open_state = open_state.clone();
        let open_picker = Rc::clone(&open_picker);
        let pending = Rc::clone(&pending);
        move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            if pending.get() || open_state.is_in_flight() {
                let receipt = module_receipt(
                    "open-project",
                    &module_error_fields(
                        "busy",
                        &crate::tr!("已有工程正在打开（⛔ 不并发、⛔ 不排队），请等它完成或取消"),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "open-project", started);
                return;
            }
            pending.set(true);
            let guard = Rc::clone(&pending);
            let state = open_state.clone();
            let picker = Rc::clone(&open_picker);
            let weak = weak.clone();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    begin_open_project(&ui, picker, &state, save_first_for_load);
                }
                guard.set(false);
            });
        }
    });

    // 第二个进程转来的路径：和菜单打开共用同一个 `OpenProjectLoadState`（不并发、不排队），
    // 但不经过文件选择器；当前工程有未保存改动时由下面的确认框分支接住。
    let start_forwarded: ForwardedOpenHandler = Rc::new({
        let weak = weak.clone();
        let open_state = open_state.clone();
        let pending = Rc::clone(&pending);
        move |_source_ui, path| {
            let Some(ui) = weak.upgrade() else {
                return false;
            };
            let started = std::time::Instant::now();
            if pending.get() || open_state.is_in_flight() || startup_open_in_flight() {
                let receipt = module_receipt(
                    "open-project",
                    &module_error_fields(
                        "busy",
                        crate::l9!(crate::host::current_language();
                            "已有工程正在打开，另一个窗口转来的工程本次没有打开；请等当前打开完成后再试";
                            "A project is already opening; the project forwarded by the other window was not opened this time. Wait for the current open to finish and retry";
                            "Un projet est déjà en cours d'ouverture ; le projet transmis par l'autre fenêtre n'a pas été ouvert. Attendez la fin de l'ouverture en cours puis réessayez";
                            "Ya se está abriendo un proyecto; el proyecto enviado por la otra ventana no se abrió esta vez. Espera a que termine la apertura actual y vuelve a intentarlo";
                            "Já há um projeto sendo aberto; o projeto encaminhado pela outra janela não foi aberto desta vez. Aguarde a abertura atual terminar e tente novamente";
                            "すでにプロジェクトを開いています。別のウィンドウから転送されたプロジェクトは今回は開きませんでした。現在の読み込みが終わってから再試行してください";
                            "이미 프로젝트를 여는 중입니다. 다른 창에서 전달한 프로젝트는 이번에 열지 않았습니다. 현재 열기가 끝난 뒤 다시 시도하세요";
                            "Проект уже открывается; проект, переданный другим окном, на этот раз не открыт. Дождитесь завершения текущего открытия и повторите";
                            "Ein Projekt wird bereits geöffnet; das von einem anderen Fenster übergebene Projekt wurde diesmal nicht geöffnet. Warten Sie, bis der aktuelle Vorgang abgeschlossen ist, und versuchen Sie es erneut"
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "open-project", started);
                return false;
            }
            pending.set(true);
            let guard = Rc::clone(&pending);
            let state = open_state.clone();
            let weak = weak.clone();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    begin_open_project_path(&ui, &state, save_first_for_load, path);
                }
                guard.set(false);
            });
            true
        }
    });

    {
        let start_forwarded = Rc::clone(&start_forwarded);
        let port = port.map(Rc::clone);
        install_forwarded_open_handler(Rc::new(move |ui, path| {
            if let Some(port) = &port {
                let proposals_unsaved = arm_unsaved_guard(ui, port);
                if crate::dirty_guard::current_is_dirty(port.display().head) || proposals_unsaved {
                    FORWARDED_OPEN_PATH.with(|slot| *slot.borrow_mut() = Some(path.clone()));
                    ui.set_open_project_confirm_detail(
                        crate::l9!(crate::host::current_language();
                            format!("另一个窗口请求打开：{}", path.display());
                            format!("Another window requested to open: {}", path.display());
                            format!("Une autre fenêtre demande d'ouvrir : {}", path.display());
                            format!("Otra ventana solicita abrir: {}", path.display());
                            format!("Outra janela solicitou abrir: {}", path.display());
                            format!("別のウィンドウから開く要求：{}", path.display());
                            format!("다른 창에서 열기 요청: {}", path.display());
                            format!("Другое окно запросило открыть: {}", path.display());
                            format!("Ein anderes Fenster möchte öffnen: {}", path.display())
                        )
                        .into(),
                    );
                    ui.set_open_project_confirm_open(true);
                    report_notice(
                        ui,
                        crate::l9!(crate::host::current_language();
                            format!("另一个窗口转来工程：{}；当前工程有未保存改动，请先选择保存并打开/放弃并打开/取消", path.display());
                            format!("Another window forwarded a project: {}; the current project has unsaved changes. Choose Save and Open, Discard and Open, or Cancel", path.display());
                            format!("Une autre fenêtre a transmis un projet : {} ; le projet actuel a des modifications non enregistrées. Choisissez Enregistrer et ouvrir, Ignorer et ouvrir, ou Annuler", path.display());
                            format!("Otra ventana envió un proyecto: {}; el proyecto actual tiene cambios sin guardar. Elige Guardar y abrir, Descartar y abrir, o Cancelar", path.display());
                            format!("Outra janela encaminhou um projeto: {}; o projeto atual tem alterações não salvas. Escolha Salvar e abrir, Descartar e abrir ou Cancelar", path.display());
                            format!("別のウィンドウからプロジェクトが転送されました：{}；現在のプロジェクトには未保存の変更があります。「保存して開く」「破棄して開く」「キャンセル」を選んでください", path.display());
                            format!("다른 창에서 프로젝트를 전달했습니다: {}; 현재 프로젝트에 저장하지 않은 변경이 있습니다. ‘저장하고 열기’, ‘버리고 열기’, ‘취소’ 중에서 선택하세요", path.display());
                            format!("Другое окно передало проект: {}; в текущем проекте есть несохранённые изменения. Выберите «Сохранить и открыть», «Отменить изменения и открыть» или «Отмена»", path.display());
                            format!("Ein anderes Fenster hat ein Projekt übergeben: {}; das aktuelle Projekt hat ungespeicherte Änderungen. Wählen Sie „Speichern und öffnen“, „Verwerfen und öffnen“ oder „Abbrechen“", path.display())
                        )
                        .as_str(),
                        false,
                    );
                    return true;
                }
            }
            start_forwarded(ui, path)
        }));
    }

    {
        let start_open = Rc::clone(&start_open);
        let port = port.map(Rc::clone);
        let weak = weak.clone();
        ui.on_open_project(move || {
            let ui = upgrade_ui!(weak);
            clear_forwarded_open_path();
            ui.set_open_project_confirm_detail(slint::SharedString::new());
            if let Some(port) = &port {
                let (display, graph) = port.display_and_graph();
                let effective = crate::dirty_guard::effective_undo_position(
                    &graph,
                    display.head,
                    display.undone,
                );
                let proposals_unsaved = arm_unsaved_guard(&ui, port);
                if (crate::dirty_guard::current_is_dirty_effective(effective)
                    && crate::dirty_guard::current_is_dirty(display.head))
                    || proposals_unsaved
                {
                    ui.set_open_project_confirm_open(true);
                    return;
                }
            }
            start_open();
        });
    }

    {
        let start_open = Rc::clone(&start_open);
        let start_forwarded = Rc::clone(&start_forwarded);
        let w = ui.as_weak();
        ui.on_open_project_save_and_continue(move || {
            let ui = try_upgrade_ui!(w);
            ui.set_save_succeeded(false);
            ui.set_save_status(slint::SharedString::new());
            reset_save_entry();
            let start_open = Rc::clone(&start_open);
            let start_forwarded = Rc::clone(&start_forwarded);
            let forwarded = peek_forwarded_open_path();
            register_post_save(move |ui, signal| match signal {
                SaveEntrySignal::Saved if ui.get_save_succeeded() => {
                    ui.set_open_project_confirm_open(false);
                    ui.set_open_project_confirm_detail(slint::SharedString::new());
                    let _ = take_forwarded_open_path();
                    match forwarded {
                        Some(path) => {
                            let _ = start_forwarded(ui, path);
                        }
                        None => start_open(),
                    }
                }
                SaveEntrySignal::Cancelled => {
                    ui.set_save_status(
                        "用户取消了先保存（当前工程一位没动，也未打开新工程）".into(),
                    );
                }
                _ => {
                    let status = ui.get_save_status().to_string();
                    ui.set_save_status(
                        format!(
                            "{status} · 下一步：先关掉占用工程文件的程序再试，或选「放弃并打开」"
                        )
                        .into(),
                    );
                }
            });
            ui.invoke_save_project();
        });
    }

    {
        let start_open = Rc::clone(&start_open);
        let start_forwarded = Rc::clone(&start_forwarded);
        let weak = weak.clone();
        ui.on_open_project_discard_and_continue(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_open_project_confirm_open(false);
                ui.set_open_project_confirm_detail(slint::SharedString::new());
                match take_forwarded_open_path() {
                    Some(path) => {
                        let _ = start_forwarded(&ui, path);
                    }
                    None => start_open(),
                }
            }
        });
    }

    {
        let weak = weak.clone();
        ui.on_open_project_cancel(move || {
            clear_forwarded_open_path();
            if let Some(ui) = weak.upgrade() {
                ui.set_open_project_confirm_open(false);
                ui.set_open_project_confirm_detail(slint::SharedString::new());
            }
        });
    }
    state
}

/// [`wire_open_project`] 的 Timer 一跳：对话框 ⇒ 单飞检查 ⇒ 先保存 ⇒ 起工作线程。
pub(super) fn begin_open_project(
    ui: &MainWindow,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    open_state: &OpenProjectLoadState,
    save_first: bool,
) {
    let started = std::time::Instant::now();
    let picked = picker.choose_open(
        &crate::file_picker::PickerRequest::open(
            crate::file_picker::PickerTitle::OpenProject.text(),
        )
        .with_extensions(["yeban"]),
    );
    let Some(path) = picked else {
        return;
    };
    let path = match crate::path_normalize::normalize_picked_path(&path) {
        Ok(path) => path,
        Err(error) => {
            let receipt = module_receipt(
                "open-project",
                &module_error_fields("path", &error.to_string()),
            );
            finish_module_receipt(ui, &receipt, false, "open-project", started);
            return;
        }
    };
    begin_open_project_path_at(ui, open_state, save_first, path, started);
}

/// 已经拿到路径的打开入口：菜单文件对话框与第二个实例转交共用。
pub(super) fn begin_open_project_path(
    ui: &MainWindow,
    open_state: &OpenProjectLoadState,
    save_first: bool,
    path: std::path::PathBuf,
) {
    begin_open_project_path_at(ui, open_state, save_first, path, std::time::Instant::now());
}

fn same_project_as_active(path: &std::path::Path) -> bool {
    if crate::autosave::current_recovered_draft().is_some() {
        return false;
    }
    let Some(active) = crate::autosave::current_target() else {
        return false;
    };
    if active == path {
        return true;
    }
    match (std::fs::canonicalize(&active), std::fs::canonicalize(path)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn focus_active_project_notice(ui: &MainWindow) {
    let _ = ui.window().show();
    report_notice(ui, &crate::tr!("该工程已在当前窗口打开"), false);
}

fn begin_open_project_path_at(
    ui: &MainWindow,
    open_state: &OpenProjectLoadState,
    save_first: bool,
    path: std::path::PathBuf,
    started: std::time::Instant,
) {
    if !save_first && same_project_as_active(&path) {
        focus_active_project_notice(ui);
        return;
    }
    if open_state.is_in_flight() {
        let receipt = module_receipt(
            "open-project",
            &module_error_fields(
                "busy",
                &crate::tr!("已有工程正在打开（⛔ 不并发、⛔ 不排队），请等它完成或取消"),
            ),
        );
        finish_module_receipt(ui, &receipt, false, "open-project", started);
        return;
    }
    if save_first {
        match save_first_through_the_existing_entry(ui) {
            SaveFirstOutcome::Saved => {}
            SaveFirstOutcome::Cancelled => {
                let receipt = module_receipt(
                    "open-project",
                    &[
                        "outcome=cancelled".to_owned(),
                        "error=cancelled".to_owned(),
                        "message=\"用户取消了先保存（当前工程一位没动，也未打开新工程）\""
                            .to_owned(),
                    ],
                );
                finish_module_receipt(ui, &receipt, true, "open-project", started);
                return;
            }
            SaveFirstOutcome::Failed(message) => {
                let receipt =
                    module_receipt("open-project", &module_error_fields("save-first", &message));
                finish_module_receipt(ui, &receipt, false, "open-project", started);
                return;
            }
        }
    }
    if !spawn_open_project_worker(ui, open_state, path, save_first) {
        let receipt = module_receipt(
            "open-project",
            &module_error_fields(
                "busy",
                &crate::tr!("已有工程正在打开（⛔ 不并发、⛔ 不排队），请等它完成或取消"),
            ),
        );
        finish_module_receipt(ui, &receipt, false, "open-project", started);
    }
}

/// Spawn the shared asynchronous project-open worker (stepwise read + prewarm + drain).
/// Returns `false` if another open is already in flight.
fn spawn_open_project_worker(
    ui: &MainWindow,
    open_state: &OpenProjectLoadState,
    path: std::path::PathBuf,
    save_first: bool,
) -> bool {
    if !open_state.begin(path.clone(), save_first) {
        return false;
    }
    ui.set_open_project_loading(true);
    ui.set_open_project_progress(0.0);
    ui.set_open_project_status(
        format!(
            "{} 0%",
            open_load_phase_label(crate::open::OpenLoadPhase::Reading)
        )
        .into(),
    );
    let worker_state = open_state.clone();
    let worker_weak = ui.as_weak();
    let options = crate::open::gui_open_options();
    let handle = std::thread::spawn(move || {
        let mut on_phase =
            |phase: crate::open::OpenLoadPhase, fraction: f32, file_bytes: Option<u64>| {
                worker_state.set_progress(phase, fraction, file_bytes);
                let _ = worker_weak.upgrade_in_event_loop(|ui| {
                    ui.invoke_open_project_progress_requested();
                });
            };
        let loaded = crate::open::open_project_document_file_stepwise(
            &path,
            &options,
            worker_state.cancel_flag(),
            &mut on_phase,
        );
        let outcome = if worker_state.cancel_requested() {
            OpenProjectLoadOutcome::Cancelled
        } else {
            match loaded {
                Ok(Some(document)) => {
                    // T-FIX-2019608：预热（解码/烘焙/插件装载）是打开的
                    // 长尾，旧代码整段无进度上报，进度行一停就是十几秒。
                    // 先切到「准备界面」阶段，再起 100ms 心跳重发进度
                    // 请求，进度行按长操作标准持续刷新；取消仍由预热
                    // 内部的 is_cancelled 检查与排空守卫共同生效。
                    worker_state.set_progress(crate::open::OpenLoadPhase::BuildingView, 0.9, None);
                    let heartbeat_done =
                        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let heartbeat = {
                        let done = std::sync::Arc::clone(&heartbeat_done);
                        let weak = worker_weak.clone();
                        std::thread::spawn(move || {
                            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                                std::thread::sleep(std::time::Duration::from_millis(100));
                                if done.load(std::sync::atomic::Ordering::SeqCst) {
                                    break;
                                }
                                let _ = weak.upgrade_in_event_loop(|ui| {
                                    ui.invoke_open_project_progress_requested();
                                });
                            }
                        })
                    };
                    let prewarmed = crate::engine_host::EngineHost::prewarm_project_assets(
                        &document.archive.project,
                        &document.archive.assets,
                        path.parent(),
                        &|| worker_state.cancel_requested(),
                    );
                    heartbeat_done.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = heartbeat.join();
                    if worker_state.cancel_requested() {
                        OpenProjectLoadOutcome::Cancelled
                    } else {
                        worker_state.set_prewarmed(prewarmed);
                        OpenProjectLoadOutcome::Loaded(Box::new(document))
                    }
                }
                Ok(None) => OpenProjectLoadOutcome::Cancelled,
                Err(error) => OpenProjectLoadOutcome::Failed(crate::open::open_failure_message_in(
                    &path,
                    &error,
                    current_language(),
                )),
            }
        };
        worker_state.finish(outcome);
        let _ = worker_weak.upgrade_in_event_loop(|ui| {
            ui.invoke_open_project_drain_requested();
        });
    });
    open_state.set_worker(handle);
    true
}

/// ⭐ **一份"新建工程"的归档**（任务单 `#129`）= 模型侧的规范空工程 + 空图谱 + 空资产池。
#[must_use]
pub fn new_project_archive() -> yeban_model::container::ProjectArchive {
    new_project_archive_with_clock(yeban_model::project::now_unix_ms)
}

/// [`new_project_archive`] 的**可注入时钟**形态：新建工程的创建时刻从 `clock` 取
#[must_use]
pub fn new_project_archive_with_clock(
    clock: impl FnOnce() -> u64,
) -> yeban_model::container::ProjectArchive {
    let mut project = yeban_model::samples::default_project();
    project.id = yeban_model::EntityId::new();
    project.record_creation_time(clock());
    yeban_model::container::ProjectArchive {
        project,
        history_dag: Vec::new(),
        proposals: None,
        assets: Vec::new(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    }
}

/// ⭐ **新建工程落盘的分类型错误**（T-FIX-308）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewProjectError {
    /// 目标路径已存在；**一个字节都没写**。
    Exists {
        /// 已存在的目标路径。
        path: std::path::PathBuf,
    },
    /// 其它失败（容器被拒 / `.yeban.lock` 被占 / I/O）；原文给用户看。
    Refused(String),
}

impl core::fmt::Display for NewProjectError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Exists { path } => write!(
                formatter,
                "目标工程已存在 `{}` ⇒ 新建工程不会覆盖它（请换一个文件名，或在确认后显式覆盖）",
                path.display()
            ),
            Self::Refused(message) => formatter.write_str(message),
        }
    }
}

impl core::error::Error for NewProjectError {}

/// ⭐ **「把一个空工程写到 `path`」的纯函数部分**（任务单 `#129`）—— 无界面、无对话框。
pub fn create_new_project_file(
    path: impl AsRef<std::path::Path>,
) -> Result<crate::save::SaveReport, NewProjectError> {
    crate::save::save_new_archive_file(&new_project_archive(), path).map_err(|error| match error {
        crate::save::SaveError::TargetExists { path } => NewProjectError::Exists { path },
        other => NewProjectError::Refused(format!("新建工程落盘失败: {other}")),
    })
}

/// ⭐ **覆盖写一个空白工程**（T-FIX-308）：**只**在用户对"目标已存在"做过显式确认后调用。
pub fn overwrite_new_project_file(
    path: impl AsRef<std::path::Path>,
) -> Result<crate::save::SaveReport, String> {
    crate::save::save_archive_file(&new_project_archive(), path)
        .map_err(|error| format!("覆盖工程落盘失败: {error}"))
}

/// ⭐ **新建落点的裁决**（T-FIX-308；纯函数、无对话框）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewProjectTarget {
    /// 目标不存在 ⇒ 走新建（不覆盖）路径。
    Create,
    /// 目标存在且用户确认 ⇒ 走显式覆盖路径。
    Overwrite,
    /// 目标存在但用户取消 ⇒ 什么都不做。
    Cancelled,
}

/// 见 [`NewProjectTarget`]：`confirm` 只在目标已存在时被调用一次。
pub fn new_project_target(
    path: &std::path::Path,
    confirm: impl FnOnce(&std::path::Path) -> bool,
) -> NewProjectTarget {
    // T-FIX-2019422：Windows 上超长 / UNC 路径要先补扩展长度前缀，否则 exists() 假阴性。
    if !crate::path_normalize::probe(path).exists() {
        return NewProjectTarget::Create;
    }
    if confirm(path) {
        NewProjectTarget::Overwrite
    } else {
        NewProjectTarget::Cancelled
    }
}

/// ⭐ **运行期「新建工程」的唯一接线**（任务单 `#129`）：`.slint` 的 `new-project` 回调 ⇒
pub fn wire_new_project(
    ui: &MainWindow,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    runtime: Rc<dyn OpenProjectRuntime>,
    port: Option<&Rc<UndoPort>>,
) {
    let weak = ui.as_weak();
    let port = port.map(Rc::clone);
    let proceed: Rc<dyn Fn()> = Rc::new({
        let weak = weak.clone();
        let picker = Rc::clone(&picker);
        let runtime = Rc::clone(&runtime);
        move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            if !picker.can_prompt() {
                let receipt = module_receipt(
                    "new-project",
                    &module_error_fields(
                        "no-picker",
                        &crate::tr!(
                            "新建工程需要先问『新工程存到哪里』，但本装配没有可用的文件对话框\
                     （`FilePicker::can_prompt() = false`）⇒ 拒绝创建（⛔ 不静默、\
                     ⛔ 不猜一个文件名，当前工程一位没动）"
                        ),
                    ),
                );
                apply_module_receipt(&ui, &receipt, false);
                raise_new_project_error_toast(
                    &ui,
                    "新建空白工程失败：没有可用的文件对话框，当前工程一位没动。",
                );
                module_trace("new-project", started, &receipt);
                return;
            }
            let picked = picker.choose_save(&new_project_picker_request());
            let Some(path) = picked else {
                return;
            };
            let path = crate::file_picker::with_default_extension(path, "yeban");
            let target_mode = new_project_target(&path, |target| {
                crate::file_picker::confirm_replacing(
                    picker.as_ref(),
                    crate::file_picker::OverwriteTarget::NewBlankProject,
                    None,
                    target,
                )
            });
            let overwritten = match target_mode {
                NewProjectTarget::Cancelled => return,
                NewProjectTarget::Create => false,
                NewProjectTarget::Overwrite => true,
            };
            static NEW_PROJECT_GEN: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            thread_local! {
                static PENDING_NEW_PROJECT: RefCell<Option<(u64, Rc<dyn OpenProjectRuntime>)>> =
                    const { RefCell::new(None) };
            }
            let gen_id = NEW_PROJECT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            PENDING_NEW_PROJECT.with(|slot| {
                *slot.borrow_mut() = Some((gen_id, Rc::clone(&runtime)));
            });
            report_notice(
                &ui,
                &format!("正在后台创建工程：{}…", path.display()),
                false,
            );
            let weak_done = weak.clone();
            let now_ms = yeban_model::project::now_unix_ms();
            std::thread::spawn(move || {
                let archive = new_project_archive();
                let write = if overwritten {
                    crate::save::save_archive_file(&archive, &path)
                        .map_err(|error| format!("覆盖工程落盘失败: {error}"))
                } else {
                    crate::save::save_new_archive_file(&archive, &path).map_err(|error| match error
                    {
                        crate::save::SaveError::TargetExists { path } => {
                            NewProjectError::Exists { path }.to_string()
                        }
                        other => NewProjectError::Refused(format!("新建工程落盘失败: {other}"))
                            .to_string(),
                    })
                };
                let outcome = match write {
                    Ok(report) => {
                        crate::settings::record_recent_project(&path, now_ms);
                        Ok((report.bytes, archive))
                    }
                    Err(message) => Err(message),
                };
                let _ = weak_done.upgrade_in_event_loop(move |ui| {
                    if NEW_PROJECT_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id {
                        return;
                    }
                    let Some((_, runtime)) =
                        PENDING_NEW_PROJECT.with(|slot| slot.borrow_mut().take())
                    else {
                        return;
                    };
                    let (bytes, archive) = match outcome {
                        Ok(pair) => pair,
                        Err(message) => {
                            let receipt = module_receipt(
                                "new-project",
                                &module_error_fields(
                                    "create",
                                    &crate::trf!("{}（当前工程一位没动）", message),
                                ),
                            );
                            apply_module_receipt(&ui, &receipt, false);
                            raise_new_project_error_toast(
                                &ui,
                                &format!("新建空白工程失败：{message}。当前工程一位没动。"),
                            );
                            module_trace("new-project", started, &receipt);
                            return;
                        }
                    };
                    let label = path.display().to_string();
                    let (receipt, ok) = match runtime.open_archive(
                        &ui,
                        &label,
                        archive,
                        path.parent(),
                        Some(&path),
                    ) {
                        Ok(()) => {
                            let mut fields = vec![
                                "outcome=ok".to_owned(),
                                format!("path={}", path.display()),
                                format!("bytes={bytes}"),
                                format!(
                                    "tracks={}",
                                    slint::Model::row_count(&ui.get_track_names())
                                ),
                            ];
                            if overwritten {
                                fields.push("overwrite=true".to_owned());
                            }
                            (module_receipt("new-project", &fields), true)
                        }
                        Err(message) => (
                            module_receipt(
                                "new-project",
                                &module_error_fields(
                                    "swap",
                                    &crate::trf!(
                                        "已写出 `{}`（{} 字节），但换成新工程失败: {}",
                                        path.display(),
                                        bytes,
                                        message
                                    ),
                                ),
                            ),
                            false,
                        ),
                    };
                    if !ok {
                        raise_new_project_error_toast(
                            &ui,
                            &format!(
                                "新建空白工程失败：文件已写出（{bytes} 字节），但换成新工程失败，当前工程仍在窗口里。"
                            ),
                        );
                    }
                    if ok {
                        close_startup_chooser(&ui);
                    }
                    apply_module_receipt(&ui, &receipt, ok);
                    module_trace("new-project", started, &receipt);
                    report_pending_settings_warnings(&ui);
                });
            });
        }
    });

    {
        let proceed = Rc::clone(&proceed);
        let port = port.clone();
        let weak = weak.clone();
        ui.on_new_project(move || {
            let ui = upgrade_ui!(weak);
            if let Some(port) = &port {
                let proposals_unsaved = arm_unsaved_guard(&ui, port);
                if crate::dirty_guard::current_is_dirty(port.display().head) || proposals_unsaved {
                    ui.set_new_project_confirm_open(true);
                    return;
                }
            }
            proceed();
        });
    }

    {
        let w = weak.clone();
        let proceed = Rc::clone(&proceed);
        ui.on_new_project_save_and_continue(move || {
            let Some(ui) = w.upgrade() else { return };
            ui.set_save_succeeded(false);
            ui.set_save_status(slint::SharedString::new());
            reset_save_entry();
            let proceed = Rc::clone(&proceed);
            register_post_save(move |ui, signal| match signal {
                SaveEntrySignal::Saved if ui.get_save_succeeded() => {
                    ui.set_new_project_confirm_open(false);
                    proceed();
                }
                SaveEntrySignal::Cancelled => {
                    ui.set_save_status("用户取消了先保存（当前工程一位没动，也未新建工程）".into());
                }
                _ => {
                    let status = ui.get_save_status().to_string();
                    ui.set_save_status(
                        format!(
                            "{status} · 下一步：先关掉占用工程文件的程序再试，或选「放弃并新建」"
                        )
                        .into(),
                    );
                }
            });
            ui.invoke_save_project();
        });
    }

    {
        let w = weak.clone();
        let proceed = Rc::clone(&proceed);
        ui.on_new_project_discard_and_continue(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_new_project_confirm_open(false);
            }
            proceed();
        });
    }

    {
        let w = weak.clone();
        ui.on_new_project_cancel(move || {
            if let Some(ui) = w.upgrade() {
                ui.set_new_project_confirm_open(false);
            }
        });
    }
}

/// 新建失败的浮动 toast（T-FIX-927：失败也要被看见）。
pub(super) fn raise_new_project_error_toast(ui: &MainWindow, text: &str) {
    crate::toast::notify(ui, text, true);
    ui.set_show_floating_toast(true);
}

/// 把模板选择器的行模型写进窗口（T-FIX-293：全量写入 + 搜索过滤）。
pub(super) fn apply_template_chooser_rows(
    ui: &MainWindow,
    listing: &crate::templates::TemplateListing,
    query: &str,
) {
    let rows =
        crate::templates::build_chooser_rows_matching(&listing.entries, current_language(), query);
    let model: Vec<crate::ui::TemplateChooserRow> = rows
        .iter()
        .map(|row| crate::ui::TemplateChooserRow {
            kind: row.kind.code(),
            label: row.label.clone().into(),
            entry_index: row.entry_index.map(|index| index as i32).unwrap_or(-1),
            enabled: row.enabled,
            invalid_reason: row.invalid_reason.clone().into(),
            manageable: row.manageable,
        })
        .collect();
    if !update_model_in_place(
        &ui.get_template_chooser_rows(),
        &model,
        |c, v| c == v,
        Clone::clone,
    ) {
        ui.set_template_chooser_rows(ModelRc::new(VecModel::from(model)));
    }
    let scan_summary = if listing.diagnostics.is_empty() {
        String::new()
    } else {
        format!(
            "[模板] 扫描诊断 {} 条：{}",
            listing.diagnostics.len(),
            listing.diagnostics.join("；")
        )
    };
    ui.set_template_chooser_scan_summary(scan_summary.into());
    ui.set_template_chooser_hidden_rows(0);
}

/// ⭐ **工程模板的运行期接线**（照 Logic Pro 的模板机制，Wang 2026-11-17 定案）：
pub fn wire_project_templates(
    ui: &MainWindow,
    live_port: Option<Rc<UndoPort>>,
    runtime: Rc<dyn OpenProjectRuntime>,
    roots: crate::templates::TemplateRoots,
) {
    let entries: std::sync::Arc<std::sync::Mutex<crate::templates::TemplateListing>> =
        std::sync::Arc::new(std::sync::Mutex::new(crate::templates::TemplateListing {
            entries: Vec::new(),
            diagnostics: Vec::new(),
        }));
    let last_category: std::sync::Arc<std::sync::Mutex<(String, String)>> =
        std::sync::Arc::new(std::sync::Mutex::new((String::new(), String::new())));
    let search_query: std::sync::Arc<std::sync::Mutex<String>> =
        std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let scan_gen: std::sync::Arc<std::sync::atomic::AtomicU64> =
        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let save_in_flight: std::sync::Arc<std::sync::atomic::AtomicBool> =
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    let proceed_from_template: Rc<dyn Fn()> = Rc::new({
        let weak = ui.as_weak();
        let entries_open = std::sync::Arc::clone(&entries);
        let roots_open = roots.clone();
        let search_open = std::sync::Arc::clone(&search_query);
        let scan_gen_open = std::sync::Arc::clone(&scan_gen);
        move || {
            let ui = upgrade_ui!(weak);
            {
                let cached = entries_open.lock().unwrap_or_else(|e| e.into_inner());
                let query = search_open.lock().unwrap_or_else(|e| e.into_inner());
                apply_template_chooser_rows(&ui, &cached, &query);
            }
            ui.set_template_chooser_open(true);
            let generation = scan_gen_open.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let weak_bg = weak.clone();
            let entries_bg = std::sync::Arc::clone(&entries_open);
            let search_bg = std::sync::Arc::clone(&search_open);
            let scan_gen_bg = std::sync::Arc::clone(&scan_gen_open);
            let roots_bg = roots_open.clone();
            std::thread::spawn(move || {
                let listing = crate::templates::list_templates(&roots_bg);
                let _ = weak_bg.upgrade_in_event_loop(move |ui| {
                    if scan_gen_bg.load(std::sync::atomic::Ordering::SeqCst) != generation {
                        return;
                    }
                    if !listing.diagnostics.is_empty() {
                        crate::toast::notify(
                            &ui,
                            format!(
                                "[模板] 扫描诊断 {} 条：{}",
                                listing.diagnostics.len(),
                                listing.diagnostics.join("；")
                            ),
                            false,
                        );
                    }
                    let query = search_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    apply_template_chooser_rows(&ui, &listing, &query);
                    *entries_bg.lock().unwrap_or_else(|e| e.into_inner()) = listing;
                });
            });
        }
    });

    {
        let weak = ui.as_weak();
        let port = live_port.clone();
        let proceed = Rc::clone(&proceed_from_template);
        ui.on_new_from_template(move || {
            let ui = upgrade_ui!(weak);
            if let Some(port) = &port {
                let proposals_unsaved = arm_unsaved_guard(&ui, port);
                if crate::dirty_guard::current_is_dirty(port.display().head) || proposals_unsaved {
                    ui.set_new_from_template_confirm_open(true);
                    return;
                }
            }
            proceed();
        });
    }

    {
        let weak = ui.as_weak();
        let proceed = Rc::clone(&proceed_from_template);
        ui.on_new_from_template_save_and_continue(move || {
            let ui = try_upgrade_ui!(weak);
            ui.set_save_succeeded(false);
            ui.set_save_status(slint::SharedString::new());
            reset_save_entry();
            let proceed = Rc::clone(&proceed);
            register_post_save(move |ui, signal| match signal {
                SaveEntrySignal::Saved if ui.get_save_succeeded() => {
                    ui.set_new_from_template_confirm_open(false);
                    proceed();
                }
                SaveEntrySignal::Cancelled => {
                    ui.set_save_status(
                        "用户取消了先保存（当前工程一位没动，也未从模板新建）".into(),
                    );
                }
                _ => {
                    let status = ui.get_save_status().to_string();
                    ui.set_save_status(
                        format!("{status} · 下一步：先关掉占用工程文件的程序再试，或选「直接继续（放弃改动）」")
                            .into(),
                    );
                }
            });
            ui.invoke_save_project();
        });
    }

    {
        let weak = ui.as_weak();
        let proceed = Rc::clone(&proceed_from_template);
        ui.on_new_from_template_discard_and_continue(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_new_from_template_confirm_open(false);
            }
            proceed();
        });
    }

    on_ui!(ui, on_new_from_template_cancel, as_weak weak, move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_new_from_template_confirm_open(false);
        }
    });

    {
        let weak = ui.as_weak();
        let entries_search = std::sync::Arc::clone(&entries);
        let search_search = std::sync::Arc::clone(&search_query);
        ui.on_template_search_changed(move |query| {
            let ui = upgrade_ui!(weak);
            *search_search.lock().unwrap_or_else(|e| e.into_inner()) = query.to_string();
            let listing = entries_search.lock().unwrap_or_else(|e| e.into_inner());
            apply_template_chooser_rows(&ui, &listing, &query);
        });
    }

    {
        let weak = ui.as_weak();
        let entries_pick = std::sync::Arc::clone(&entries);
        ui.on_template_selected(move |index| {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let entry = entries_pick
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .cloned();
            let Some(entry) = entry else {
                let receipt = module_receipt(
                    "new-from-template",
                    &module_error_fields(
                        "template-index",
                        &crate::trf!(
                            "选择器给的下标 {} 在当前模板清单里不存在（当前工程一位没动）",
                            index
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "new-from-template", started);
                return;
            };
            if !entry.valid {
                let reason = entry
                    .invalid_reason
                    .clone()
                    .unwrap_or_else(|| "工程容器预检未通过".to_owned());
                let receipt = module_receipt(
                    "new-from-template",
                    &module_error_fields(
                        "template-preflight",
                        &crate::trf!(
                            "模板 `{}` 未通过工程容器预检：{}（当前工程一位没动）",
                            entry.name,
                            reason
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "new-from-template", started);
                return;
            }
            ui.set_template_chooser_open(false);
            let path = entry.path.clone();
            static TEMPLATE_OPEN_GEN: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            thread_local! {
                static PENDING_TEMPLATE_OPEN: RefCell<Option<(u64, Rc<dyn OpenProjectRuntime>)>> =
                    const { RefCell::new(None) };
            }
            let gen_id = TEMPLATE_OPEN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            PENDING_TEMPLATE_OPEN.with(|slot| {
                *slot.borrow_mut() = Some((gen_id, Rc::clone(&runtime)));
            });
            report_notice(&ui, &format!("正在后台加载模板：{}…", entry.name), false);
            let lang = current_language();
            let weak_done = weak.clone();
            std::thread::spawn(move || {
                let loaded = if let Some(archive) =
                    crate::templates::builtin_template_archive(&path)
                {
                    let prewarmed = EngineHost::prewarm_project_assets(
                        &archive.project,
                        &archive.assets,
                        None,
                        &|| TEMPLATE_OPEN_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id,
                    );
                    let missing_notice = crate::open::missing_assets_notice(
                        &crate::open::audit_project_assets(&archive).missing,
                        lang,
                    );
                    Ok((archive, prewarmed, true, missing_notice))
                } else {
                    crate::open::open_project_document_file(&path, &crate::open::gui_open_options())
                        .map_err(|error| crate::open::open_failure_message_in(&path, &error, lang))
                        .map(|document| {
                            let prewarmed = EngineHost::prewarm_project_assets(
                                &document.archive.project,
                                &document.archive.assets,
                                path.parent(),
                                &|| {
                                    TEMPLATE_OPEN_GEN.load(std::sync::atomic::Ordering::SeqCst)
                                        != gen_id
                                },
                            );
                            let missing_notice = crate::open::missing_assets_notice(
                                &document.asset_audit.missing,
                                lang,
                            );
                            (document.archive, prewarmed, false, missing_notice)
                        })
                };
                let _ = weak_done.upgrade_in_event_loop(move |ui| {
                    if TEMPLATE_OPEN_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id {
                        return;
                    }
                    let Some((_, runtime)) =
                        PENDING_TEMPLATE_OPEN.with(|slot| slot.borrow_mut().take())
                    else {
                        return;
                    };
                    let label = path.display().to_string();
                    let mut missing_notice = None;
                    let open_result = match loaded {
                        Ok((archive, prewarmed, is_builtin, notice)) => {
                            missing_notice = notice;
                            runtime.install_prewarmed_assets(prewarmed);
                            let base_dir = if is_builtin { None } else { path.parent() };
                            runtime.open_archive(
                                &ui,
                                &label,
                                archive,
                                base_dir,
                                // T-FIX-2019840：文件菜单模板与启动选择器同口径，
                                // 未命名副本落点为空，不覆写模板文件。
                                StartupOpenVia::Template.save_source_path(&path),
                            )
                        }
                        Err(message) => Err(message),
                    };
                    let (receipt, ok) = match open_result {
                        Ok(()) => (
                            module_receipt(
                                "new-from-template",
                                &[
                                    "outcome=ok".to_owned(),
                                    format!(
                                        "source={}",
                                        match entry.source {
                                            crate::templates::TemplateSource::Factory => "factory",
                                            crate::templates::TemplateSource::User => "user",
                                        }
                                    ),
                                    format!("style={}", entry.style),
                                    format!("substyle={}", entry.substyle),
                                    format!("name={}", entry.name),
                                    format!("path={}", path.display()),
                                    format!(
                                        "tracks={}",
                                        slint::Model::row_count(&ui.get_track_names())
                                    ),
                                ],
                            ),
                            true,
                        ),
                        Err(message) => (
                            module_receipt(
                                "new-from-template",
                                &module_error_fields("open-template", &message),
                            ),
                            false,
                        ),
                    };
                    if ok {
                        close_startup_chooser(&ui);
                        if let Some(notice) = &missing_notice {
                            eprintln!(
                                "[yeban-app] new-from-template missing-assets path={} {notice}",
                                path.display()
                            );
                            crate::toast::notify(&ui, notice.clone(), true);
                            ui.set_show_floating_toast(true);
                        }
                    }
                    apply_module_receipt(&ui, &receipt, ok);
                    module_trace("new-from-template", started, &receipt);
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let entries_manage = std::sync::Arc::clone(&entries);
        let roots_manage = roots.clone();
        let search_manage = std::sync::Arc::clone(&search_query);
        let scan_gen_del = std::sync::Arc::clone(&scan_gen);
        ui.on_template_manage_delete(move |index| {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let entry = entries_manage
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .cloned();
            let Some(entry) = entry else {
                let receipt = module_receipt(
                    "template-manage",
                    &module_error_fields(
                        "template-index",
                        &format!("删除用户模板：选择器下标 {index} 不在当前清单里"),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "template-manage", started);
                return;
            };
            let generation = scan_gen_del.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let weak_bg = weak.clone();
            let entries_bg = std::sync::Arc::clone(&entries_manage);
            let search_bg = std::sync::Arc::clone(&search_manage);
            let scan_gen_bg = std::sync::Arc::clone(&scan_gen_del);
            let roots_bg = roots_manage.clone();
            std::thread::spawn(move || {
                let outcome = crate::templates::delete_user_template(&roots_bg.user, &entry)
                    .map(|()| crate::templates::list_templates(&roots_bg));
                let _ = weak_bg.upgrade_in_event_loop(move |ui| match outcome {
                    Ok(listing) => {
                        if scan_gen_bg.load(std::sync::atomic::Ordering::SeqCst) == generation {
                            let query = search_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            apply_template_chooser_rows(&ui, &listing, &query);
                            *entries_bg.lock().unwrap_or_else(|e| e.into_inner()) = listing;
                        }
                        crate::toast::notify(
                            &ui,
                            format!("[模板] 已删除用户模板 `{}`", entry.name),
                            false,
                        );
                    }
                    Err(message) => {
                        let receipt = module_receipt(
                            "template-manage",
                            &module_error_fields("delete-template", &message),
                        );
                        finish_module_receipt(&ui, &receipt, false, "template-manage", started);
                    }
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        let entries_manage = std::sync::Arc::clone(&entries);
        let roots_manage = roots.clone();
        let search_manage = std::sync::Arc::clone(&search_query);
        let scan_gen_ren = std::sync::Arc::clone(&scan_gen);
        ui.on_template_manage_rename(move |index, new_name| {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let entry = entries_manage
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entries
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .cloned();
            let Some(entry) = entry else {
                let receipt = module_receipt(
                    "template-manage",
                    &module_error_fields(
                        "template-index",
                        &format!("重命名用户模板：选择器下标 {index} 不在当前清单里"),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "template-manage", started);
                return;
            };
            let generation = scan_gen_ren.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let weak_bg = weak.clone();
            let entries_bg = std::sync::Arc::clone(&entries_manage);
            let search_bg = std::sync::Arc::clone(&search_manage);
            let scan_gen_bg = std::sync::Arc::clone(&scan_gen_ren);
            let roots_bg = roots_manage.clone();
            let new_name_owned = new_name.to_string();
            std::thread::spawn(move || {
                let outcome =
                    crate::templates::rename_user_template(&roots_bg.user, &entry, &new_name_owned)
                        .map(|path| (path, crate::templates::list_templates(&roots_bg)));
                let _ = weak_bg.upgrade_in_event_loop(move |ui| match outcome {
                    Ok((path, listing)) => {
                        if scan_gen_bg.load(std::sync::atomic::Ordering::SeqCst) == generation {
                            let query = search_bg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                            apply_template_chooser_rows(&ui, &listing, &query);
                            *entries_bg.lock().unwrap_or_else(|e| e.into_inner()) = listing;
                        }
                        crate::toast::notify(
                            &ui,
                            format!(
                                "[模板] 已把用户模板 `{}` 改名为 `{}`（{}）",
                                entry.name,
                                path.file_stem()
                                    .and_then(std::ffi::OsStr::to_str)
                                    .unwrap_or("?"),
                                path.display()
                            ),
                            false,
                        );
                    }
                    Err(message) => {
                        let receipt = module_receipt(
                            "template-manage",
                            &module_error_fields("rename-template", &message),
                        );
                        finish_module_receipt(&ui, &receipt, false, "template-manage", started);
                    }
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let roots_save = roots.clone();
        let last_open = std::sync::Arc::clone(&last_category);
        let scan_gen_save = std::sync::Arc::clone(&scan_gen);
        ui.on_save_as_template(move || {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let (style, substyle) = last_open.lock().unwrap_or_else(|e| e.into_inner()).clone();
            ui.set_template_save_hint("正在扫描已有分类…".into());
            ui.set_template_save_style(style.into());
            ui.set_template_save_substyle(substyle.into());
            ui.set_template_save_name(String::new().into());
            ui.set_template_save_error(String::new().into());
            ui.set_template_save_exists(false);
            ui.set_template_save_open(true);
            ui.invoke_focus_template_save_dialog();
            let generation = scan_gen_save.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let weak_bg = weak.clone();
            let roots_bg = roots_save.clone();
            let scan_gen_bg = std::sync::Arc::clone(&scan_gen_save);
            std::thread::spawn(move || {
                let outcome = crate::templates::ensure_user_template_root(&roots_bg.user)
                    .map(|()| crate::templates::list_templates(&roots_bg));
                let _ = weak_bg.upgrade_in_event_loop(move |ui| {
                    if scan_gen_bg.load(std::sync::atomic::Ordering::SeqCst) != generation {
                        return;
                    }
                    match outcome {
                        Ok(listing) => {
                            let pairs = crate::templates::user_category_hint(&listing.entries);
                            let scan_warning = if listing.diagnostics.is_empty() {
                                String::new()
                            } else {
                                format!(
                                    "模板扫描警告（{} 条诊断）：{}",
                                    listing.diagnostics.len(),
                                    listing.diagnostics.join("；")
                                )
                            };
                            let hint = if pairs.is_empty() {
                                "已有分类：无（填入的名字将新建分类）".to_owned()
                            } else {
                                format!("已有分类：{}", pairs.join("、"))
                            };
                            ui.set_template_save_hint(hint.into());
                            ui.set_template_save_error(scan_warning.into());
                        }
                        Err(message) => {
                            ui.set_template_save_open(false);
                            let receipt = module_receipt(
                                "save-as-template",
                                &module_error_fields("template-dir", &message),
                            );
                            finish_module_receipt(
                                &ui,
                                &receipt,
                                false,
                                "save-as-template",
                                started,
                            );
                        }
                    }
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let port_confirm = live_port.clone();
        let roots_confirm = roots.clone();
        let last_confirm = std::sync::Arc::clone(&last_category);
        let in_flight_confirm = std::sync::Arc::clone(&save_in_flight);
        ui.on_confirm_save_as_template(move || {
            let ui = upgrade_ui!(weak);
            save_template_from_dialog(
                &ui,
                &port_confirm,
                &roots_confirm.user,
                &last_confirm,
                &in_flight_confirm,
                false,
            );
        });
    }
    {
        let weak = ui.as_weak();
        let port_overwrite = live_port;
        let roots_overwrite = roots;
        let last_overwrite = last_category;
        let in_flight_overwrite = save_in_flight;
        ui.on_confirm_template_overwrite(move || {
            let ui = upgrade_ui!(weak);
            save_template_from_dialog(
                &ui,
                &port_overwrite,
                &roots_overwrite.user,
                &last_overwrite,
                &in_flight_overwrite,
                true,
            );
        });
    }
}

/// 启动选择器的分类编码（与 `ui/dialogs/startup_chooser.slint`
pub(super) const STARTUP_CATEGORY_NEW: i32 = 0;
/// 「最近」分类编码。
pub(super) const STARTUP_CATEGORY_RECENT: i32 = 1;
/// 「演示工程」分类编码。
pub(super) const STARTUP_CATEGORY_DEMOS: i32 = 2;
/// 「工程模板」（工厂目录）分类编码。
pub(super) const STARTUP_CATEGORY_FACTORY: i32 = 3;
/// 「我的模板」（用户目录）分类编码。
pub(super) const STARTUP_CATEGORY_USER: i32 = 4;

/// 拍号分母的步进表（模型合法集 {1,2,4,8,16,32}，界面按下标步进）。
pub(super) const STARTUP_TIME_DENOMINATORS: [u8; 6] = [1, 2, 4, 8, 16, 32];

/// 后台演示扫描 → 界面的搬运上下文（线程本地：只有 UI 线程读它）。
pub(super) struct DemoScanCtx {
    pub(super) queue: std::sync::Arc<std::sync::Mutex<Vec<crate::startup_chooser::DemoScan>>>,
    pub(super) data: Rc<RefCell<crate::startup_chooser::ChooserData>>,
    pub(super) search: Rc<RefCell<String>>,
}

thread_local! {
    pub(super) static DEMO_SCAN_CTX: RefCell<Option<DemoScanCtx>> = const { RefCell::new(None) };
}

/// T-FIX-553：模板扫描的 UI 侧取件槽。工作线程只交 [`TemplateListing`]
pub(super) struct TemplateScanCtx {
    pub(super) queue: std::sync::Arc<std::sync::Mutex<Vec<crate::templates::TemplateListing>>>,
    pub(super) data: Rc<RefCell<crate::startup_chooser::ChooserData>>,
    pub(super) search: Rc<RefCell<String>>,
}

thread_local! {
    pub(super) static TEMPLATE_SCAN_CTX: RefCell<Option<TemplateScanCtx>> = const { RefCell::new(None) };
}

/// 把后台线程已经交回来的扫描结果搬进界面（没有结果 ⇒ `false`，不动界面）。
pub(super) fn apply_pending_demo_scan(ui: &MainWindow) -> bool {
    let scanned = DEMO_SCAN_CTX.with(|slot| {
        let borrowed = slot.borrow();
        let ctx = borrowed.as_ref()?;
        match ctx.queue.lock() {
            Ok(mut queue) => queue
                .pop()
                .map(|scan| (scan, Rc::clone(&ctx.data), Rc::clone(&ctx.search))),
            Err(_) => None,
        }
    });
    let Some((scan, data, search)) = scanned else {
        return false;
    };
    {
        let mut borrowed = data.borrow_mut();
        crate::startup_chooser::apply_scanned_demos(&mut borrowed, scan);
        resolve_demo_cover_states(&mut borrowed);
        if let Some(first) = borrowed.blocked_demos.first() {
            let message = format!(
                "{} 条演示未进清单；首条 `{}`: {}",
                borrowed.blocked_demos.len(),
                first.path.display(),
                first.reason
            );
            let receipt = module_receipt(
                "startup-chooser",
                &module_error_fields("demo-scan", &message),
            );
            module_trace("startup-chooser", std::time::Instant::now(), &receipt);
        }
    }
    let error_texts: Vec<slint::SharedString> = data
        .borrow()
        .blocked_demos
        .iter()
        .map(|blocked| format!("{} · {}", blocked.reason, blocked.path.display()).into())
        .collect();
    ui.set_startup_errors(ModelRc::new(VecModel::from(error_texts)));
    let warning_texts: Vec<slint::SharedString> = data
        .borrow()
        .warnings
        .iter()
        .cloned()
        .map(slint::SharedString::from)
        .collect();
    ui.set_startup_warnings(ModelRc::new(VecModel::from(warning_texts)));
    if ui.get_startup_category() == STARTUP_CATEGORY_DEMOS {
        apply_startup_category(ui, &data.borrow(), STARTUP_CATEGORY_DEMOS, &search.borrow());
    }
    true
}

/// 判据用：手动把一次后台扫描结果搬进界面（无事件循环的集成测试里代替心跳）。
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn poll_startup_demo_scan_for_test(ui: &MainWindow) -> bool {
    apply_pending_demo_scan(ui)
}

/// 模板扫描警告的 `--log-file` 行（纯函数，判据钉死）：含状态条同文
/// message 与首条诊断，单行落盘便于回传日志里 grep 点名。
#[must_use]
pub(super) fn template_scan_warning_log_line(message: &str, first_warning: &str) -> String {
    format!("[yeban-app] 模板扫描警告：{message}；首条 {first_warning}")
}

/// 把后台模板扫描结果搬进界面（生产由 100 ms 心跳调用，判据手动排空）。
pub(super) fn apply_pending_template_scan(ui: &MainWindow) -> bool {
    let scanned = TEMPLATE_SCAN_CTX.with(|slot| {
        let borrowed = slot.borrow();
        let ctx = borrowed.as_ref()?;
        match ctx.queue.lock() {
            Ok(mut queue) => queue
                .pop()
                .map(|listing| (listing, Rc::clone(&ctx.data), Rc::clone(&ctx.search))),
            Err(_) => None,
        }
    });
    let Some((listing, data, search)) = scanned else {
        return false;
    };
    let entries = listing.entries.len();
    let warnings = listing.diagnostics.len();
    let first_warning = listing.diagnostics.first().cloned();
    {
        let mut borrowed = data.borrow_mut();
        borrowed.templates = listing.entries;
        borrowed.template_diagnostics = listing.diagnostics;
    }
    ui.set_startup_scan_in_flight(false);
    if let Some(first) = first_warning {
        let message = crate::trf!(
            "模板扫描完成：{} 条，{} 处警告（原因见「工程模板 / 我的模板」列表上方）",
            entries,
            warnings
        );
        let receipt = module_receipt(
            "startup-chooser",
            &module_error_fields("template-scan", &format!("{message}；首条 {first}")),
        );
        module_trace("startup-chooser", std::time::Instant::now(), &receipt);
        // T-FIX-2019798 F-07：警告此前只在 UI/AX 可见，--log-file 里
        // 0 条 warning，回传日志查不到模板根缺失。经既有 debug_out
        // 通道同行落盘（不打控制台、不另造日志系统）；无警告不写。
        crate::debug_out::append_to_log(&[template_scan_warning_log_line(&message, &first)]);
        ui.set_startup_scan_status(message.into());
        ui.set_startup_scan_warning(true);
    } else {
        let message = crate::trf!("模板扫描完成：{} 条", entries);
        let receipt = module_receipt(
            "startup-chooser",
            &["outcome=ok".to_owned(), format!("templates={entries}")],
        );
        module_trace("startup-chooser", std::time::Instant::now(), &receipt);
        ui.set_startup_scan_status(message.into());
        ui.set_startup_scan_warning(false);
    }
    let category = ui.get_startup_category();
    if category == STARTUP_CATEGORY_FACTORY || category == STARTUP_CATEGORY_USER {
        apply_startup_category(ui, &data.borrow(), category, &search.borrow());
    }
    true
}

/// 判据用：手动把一次后台模板扫描结果搬进界面（无事件循环的集成测试里
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn poll_startup_template_scan_for_test(ui: &MainWindow) -> bool {
    apply_pending_template_scan(ui)
}

#[cfg(test)]
mod template_scan_warning_log_tests {
    use super::template_scan_warning_log_line;

    /// T-FIX-2019798 F-07：--log-file 警告行必须单行且同时点名
    /// 状态条 message 与首条诊断（模板根缺失场景回传日志可 grep）。
    #[test]
    fn warning_log_line_names_message_and_first_diagnostic() {
        let line = template_scan_warning_log_line(
            "模板扫描完成：0 条，1 处警告（原因见「工程模板 / 我的模板」列表上方）",
            "模板根不存在 C:\\Program Files\\Yeban\\assets\\templates",
        );
        assert!(!line.contains('\n'), "警告行必须单行: {line}");
        assert!(line.contains("模板扫描警告"), "须可 grep 点名: {line}");
        assert!(
            line.contains("0 条，1 处警告"),
            "须含状态条 message: {line}"
        );
        assert!(line.contains("模板根不存在"), "须含首条诊断: {line}");
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static DEMO_COVER_STAMP_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// 封面解码缓存：路径 ⇒ (mtime 纳秒, 已解码图像)。
    pub(super) static DEMO_COVER_CACHE: RefCell<std::collections::HashMap<std::path::PathBuf, (u64, slint::Image)>> =
        RefCell::new(std::collections::HashMap::new());
    /// 本次启动首次解析时冻结的封面 mtime 快照：搜索与分类切换不再碰文件系统。
    pub(super) static DEMO_COVER_STAMPS: RefCell<std::collections::HashMap<std::path::PathBuf, u64>> =
        RefCell::new(std::collections::HashMap::new());
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub(super) static DEMO_COVER_DECODES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// 判据用：本线程累计的**真实**封面解码次数（缓存命中不计）。
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn demo_cover_decode_count_for_test() -> u64 {
    DEMO_COVER_DECODES.with(std::cell::Cell::get)
}

/// 判据用：把封面解码计数清零（每条判据开头调一次）。
#[cfg(any(test, feature = "test-support"))]
pub fn reset_demo_cover_decode_count_for_test() {
    DEMO_COVER_DECODES.with(|count| count.set(0));
}

pub(super) fn demo_cover_stamp(path: &std::path::Path) -> u64 {
    #[cfg(test)]
    DEMO_COVER_STAMP_READS.with(|reads| reads.set(reads.get() + 1));
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| u64::try_from(since.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// 首次见到某封面时记录 mtime，此后只读快照；同一次启动内文件改动不再触发逐键探测。
pub(super) fn demo_cover_stamp_snapshot(path: &std::path::Path) -> u64 {
    DEMO_COVER_STAMPS.with(|stamps| {
        if let Some(stamp) = stamps.borrow().get(path).copied() {
            return stamp;
        }
        let stamp = demo_cover_stamp(path);
        stamps.borrow_mut().insert(path.to_path_buf(), stamp);
        stamp
    })
}

pub(super) fn demo_cover_image(path: &std::path::Path) -> Result<slint::Image, String> {
    let stamp = demo_cover_stamp_snapshot(path);
    if let Some((cached_stamp, image)) =
        DEMO_COVER_CACHE.with(|cache| cache.borrow().get(path).cloned())
        && cached_stamp == stamp
    {
        return Ok(image);
    }
    let image = slint::Image::load_from_path(path).map_err(|error| error.to_string())?;
    #[cfg(any(test, feature = "test-support"))]
    DEMO_COVER_DECODES.with(|count| count.set(count.get() + 1));
    DEMO_COVER_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(path.to_path_buf(), (stamp, image.clone()));
    });
    Ok(image)
}

thread_local! {
    /// 本次重灌前刚解码成功的封面（路径 ⇒ 图像）。`resolve_demo_cover_states`
    pub(super) static DEMO_COVER_IMAGES: RefCell<std::collections::HashMap<std::path::PathBuf, slint::Image>> =
        RefCell::new(std::collections::HashMap::new());
}

/// 把「封面解码成功 / 失败」落进数据本身（T-FIX-541）：成功 ⇒ 图像进
pub(super) fn resolve_demo_cover_states(data: &mut crate::startup_chooser::ChooserData) {
    use crate::startup_chooser::DemoCover;
    DEMO_COVER_IMAGES.with(|images| images.borrow_mut().clear());
    for entry in &mut data.demos {
        let DemoCover::Ready(path) = &entry.cover else {
            continue;
        };
        let path = path.clone();
        match demo_cover_image(&path) {
            Ok(image) => {
                DEMO_COVER_IMAGES.with(|images| {
                    images.borrow_mut().insert(path, image);
                });
            }
            Err(error) => {
                let message = format!("演示封面 `{}` 加载失败: {error}", path.display());
                eprintln!("startup-chooser: {message}");
                let receipt = module_receipt(
                    "startup-chooser",
                    &module_error_fields("cover-load", &message),
                );
                module_trace("startup-chooser", std::time::Instant::now(), &receipt);
                entry.cover = DemoCover::Failed {
                    path,
                    reason: error.to_string(),
                };
            }
        }
    }
}

/// ⭐ T-FIX-1097：把一条演示条目的下载态写进下载条三格（唯一写者口径）。
pub(super) fn apply_demo_download_panel(
    ui: &MainWindow,
    entry: Option<&crate::startup_chooser::DemoEntry>,
) {
    let download = entry.and_then(|entry| entry.download.as_ref());
    ui.set_startup_demo_download_state(
        download.map_or(0, crate::startup_chooser::DemoDownloadState::code),
    );
    ui.set_startup_demo_download_progress(
        download
            .map_or_else(String::new, |state| state.progress_text())
            .into(),
    );
    ui.set_startup_demo_download_fraction(
        download.map_or(0.0, crate::startup_chooser::DemoDownloadState::fraction),
    );
    ui.set_startup_demo_download_title(
        entry
            .map_or_else(String::new, |entry| entry.title.clone())
            .into(),
    );
}

/// 分类重建后是否保留选中项（T-FIX-1097 返工）。
#[must_use]
pub(super) fn startup_selection_survives_rebuild(
    previous_category: i32,
    category: i32,
    chosen: bool,
) -> bool {
    previous_category == category && chosen
}

/// 把某个分类的行模型写进窗口（行构造的纯逻辑在
pub(super) fn apply_startup_category(
    ui: &MainWindow,
    data: &crate::startup_chooser::ChooserData,
    category: i32,
    query: &str,
) {
    // 每个分类只展示自己的扫描警告：演示读取警告进演示页，模板诊断进模板页，
    // 「最近」和「新建」不背别的分类的警告。
    let warnings: Vec<slint::SharedString> = match category {
        STARTUP_CATEGORY_DEMOS => data.warnings.iter().cloned().map(Into::into).collect(),
        STARTUP_CATEGORY_FACTORY | STARTUP_CATEGORY_USER => data
            .template_diagnostics
            .iter()
            .cloned()
            .map(Into::into)
            .collect(),
        _ => Vec::new(),
    };
    ui.set_startup_warnings(ModelRc::new(VecModel::from(warnings)));
    let lang = current_language();
    let rows = match category {
        STARTUP_CATEGORY_RECENT => crate::startup_chooser::recent_rows_matching(
            &data.recent,
            lang,
            yeban_model::project::now_unix_ms(),
            query,
        ),
        STARTUP_CATEGORY_DEMOS => crate::startup_chooser::demo_rows_matching_with_blocked(
            &data.demos,
            &data.blocked_demos,
            data.demos_loading,
            lang,
            query,
        ),
        STARTUP_CATEGORY_FACTORY => crate::startup_chooser::template_rows_matching(
            &data.templates,
            crate::templates::TemplateSource::Factory,
            lang,
            query,
        ),
        STARTUP_CATEGORY_USER => crate::startup_chooser::template_rows_matching(
            &data.templates,
            crate::templates::TemplateSource::User,
            lang,
            query,
        ),
        _ => Vec::new(),
    };
    let model: Vec<crate::ui::StartupChooserRow> = rows
        .iter()
        .map(|row| {
            let cover = match &row.cover {
                Some(path) => DEMO_COVER_IMAGES.with(|images| images.borrow().get(path).cloned()),
                None => None,
            };
            let has_cover = cover.is_some();
            let cover = cover.unwrap_or_default();
            crate::ui::StartupChooserRow {
                kind: row.kind.code(),
                label: row.label.clone().into(),
                detail: row.detail.clone().into(),
                genre: row.genre.clone().into(),
                bpm_label: row.bpm_label.clone().into(),
                size_label: row.size_label.clone().into(),
                details: row.details.clone().into(),
                detail_rows: ModelRc::new(VecModel::from(
                    row.detail_rows
                        .iter()
                        .map(|detail_row| crate::ui::StartupChooserDetailRow {
                            label: detail_row.label.clone().into(),
                            value: detail_row.value.clone().into(),
                        })
                        .collect::<Vec<_>>(),
                )),
                details_height: row.details_height_px as f32,
                details_height_compact: row.details_height_compact_px as f32,
                details_enabled: row.details_available,
                entry_index: row.entry_index.map(|index| index as i32).unwrap_or(-1),
                enabled: row.enabled,
                backup_available: row.backup_available,
                has_cover,
                cover,
                cover_tint: demo_cover_tint(&row.label),
                cover_initial: demo_cover_initial(&row.label).into(),
                cover_error: row.cover_error.clone().unwrap_or_default().into(),
                download_state: row
                    .download
                    .as_ref()
                    .map_or(0, crate::startup_chooser::DemoDownloadState::code),
                download_progress: row
                    .download
                    .as_ref()
                    .map_or_else(String::new, |state| state.progress_text())
                    .into(),
            }
        })
        .collect();
    ui.set_startup_rows(ModelRc::new(VecModel::from(model)));
    ui.set_startup_hidden_rows(0);
    let previous_category = ui.get_startup_category();
    ui.set_startup_category(category);
    let selected = ui.get_startup_selected_entry();
    let chosen = rows
        .iter()
        .find(|row| row.entry_index == Some(usize::try_from(selected).unwrap_or(usize::MAX)));
    let chosen_entry = chosen
        .and_then(|row| row.entry_index)
        .and_then(|index| data.demos.get(index));
    apply_demo_download_panel(ui, chosen_entry);
    if !startup_selection_survives_rebuild(previous_category, category, chosen.is_some()) {
        ui.set_startup_selected_entry(-1);
    }
    ui.set_startup_empty_selected(false);
}

/// 速度文本的规范写法（整数不带小数尾巴，其余一位小数）。
pub(super) fn format_startup_bpm(bpm: f64) -> String {
    let text = if bpm.fract().abs() < f64::EPSILON {
        format!("{bpm:.0}")
    } else {
        format!("{bpm:.1}")
    };
    crate::i18n::localize_decimal_in(current_language(), &text)
}

/// T-FIX-951：工作线程交给 UI 线程的一条 demo 下载事件。
#[derive(Debug, Clone)]
pub(super) struct DemoDownloadUiEvent {
    pub(super) entry_index: usize,
    pub(super) event: crate::demo_download::DownloadEvent,
}

/// T-FIX-951：在 UI 线程把一条下载事件落进演示卡片与常驻回执。
pub(super) fn apply_demo_download_event(
    ui: &MainWindow,
    data: &Rc<RefCell<crate::startup_chooser::ChooserData>>,
    search: &Rc<RefCell<String>>,
    flags: &Rc<RefCell<std::collections::HashMap<usize, crate::demo_download::CancelFlag>>>,
    open_after_download: &Rc<RefCell<Option<usize>>>,
    incoming: DemoDownloadUiEvent,
) {
    use crate::demo_download::DownloadEvent;
    use crate::startup_chooser::DemoDownloadState;

    let started = std::time::Instant::now();
    let entry_index = incoming.entry_index;
    let demo_title = data
        .borrow()
        .demos
        .get(entry_index)
        .map_or_else(String::new, |entry| entry.title.clone());
    let mut finished_size = None;
    let (state, terminal_fields): (DemoDownloadState, Option<Vec<String>>) = match incoming.event {
        DownloadEvent::Progress {
            received,
            total,
            bytes_per_sec,
            eta_secs,
        } => (
            DemoDownloadState::Downloading {
                received,
                total,
                bytes_per_sec,
                eta_secs,
            },
            None,
        ),
        DownloadEvent::Finished(path) => {
            finished_size = std::fs::metadata(&path).ok().map(|metadata| metadata.len());
            (
                DemoDownloadState::Downloaded,
                Some(vec![
                    "outcome=ok".to_owned(),
                    format!("path={}", path.display()),
                    "demo-download=finished".to_owned(),
                ]),
            )
        }
        DownloadEvent::Failed(message) => (
            DemoDownloadState::Failed(message.clone()),
            Some(module_error_fields("demo-download", &message)),
        ),
        DownloadEvent::Cancelled => {
            // 取消保留 .part（T-FIX-2016164）：回执须如实写断点已保留，不再写 no-part-file。
            let kept = match data
                .borrow()
                .demos
                .get(entry_index)
                .and_then(|entry| entry.download.as_ref())
            {
                Some(DemoDownloadState::Downloading { received, .. }) => *received,
                _ => 0,
            };
            (
                DemoDownloadState::NotDownloaded,
                Some(vec![
                    "outcome=cancelled".to_owned(),
                    format!("demo-download=part-kept-bytes={kept}"),
                ]),
            )
        }
    };
    let progress = match &state {
        DemoDownloadState::Downloading {
            received, total, ..
        } => Some((*received, *total)),
        _ => None,
    };
    {
        let mut guard = data.borrow_mut();
        let Some(entry) = guard.demos.get_mut(entry_index) else {
            let message = format!("下载回执指向不存在的演示条目 #{entry_index}");
            let receipt = module_receipt(
                "startup-chooser",
                &module_error_fields("demo-download", &message),
            );
            finish_module_receipt(ui, &receipt, false, "startup-chooser", started);
            return;
        };
        entry.download = Some(state);
        if let Some(size) = finished_size {
            entry.size_bytes = Some(size);
        }
    }
    if let Some((received, total)) = progress {
        let (receipt, human) = demo_download_in_progress_status(&demo_title, received, total);
        if ui.get_module_status_text().as_str() != human {
            ui.set_module_status(receipt.into());
            ui.set_module_status_text(human.into());
            ui.set_module_status_succeeded(true);
        }
    }
    if terminal_fields.is_some() {
        flags.borrow_mut().remove(&entry_index);
    }
    let selected = ui.get_startup_selected_entry();
    apply_startup_category(
        ui,
        &data.borrow(),
        ui.get_startup_category(),
        &search.borrow(),
    );
    ui.set_startup_selected_entry(selected);
    if let Some(fields) = terminal_fields {
        let ok = fields.iter().any(|field| field == "outcome=ok");
        if !ok && open_after_download.borrow().as_ref() == Some(&entry_index) {
            *open_after_download.borrow_mut() = None;
        }
        let receipt = module_receipt("startup-chooser", &fields);
        apply_module_receipt(ui, &receipt, ok);
        module_trace("startup-chooser", started, &receipt);
        if crate::startup_chooser::download_settles_open(
            *open_after_download.borrow(),
            entry_index,
            ok,
        ) {
            *open_after_download.borrow_mut() = None;
            ui.set_startup_open_status("demo 已下载，正在打开…".into());
            ui.invoke_startup_entry_activated(entry_index as i32);
        }
    }
}

/// T-FIX-2016003：把下载队列里的事件一次性排空。UI 线程回调与心跳定时器共用，
/// 避免工作线程的唤醒失败时失败态永远停在“下载中”。
pub(super) fn drain_demo_download_events(
    ui: &MainWindow,
    data: &Rc<RefCell<crate::startup_chooser::ChooserData>>,
    search: &Rc<RefCell<String>>,
    flags: &Rc<RefCell<std::collections::HashMap<usize, crate::demo_download::CancelFlag>>>,
    open_after_download: &Rc<RefCell<Option<usize>>>,
    events: &std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<DemoDownloadUiEvent>>>,
) {
    let batch: Vec<DemoDownloadUiEvent> = {
        let mut queue = events.lock().unwrap_or_else(|error| error.into_inner());
        queue.drain(..).collect()
    };
    for event in batch {
        apply_demo_download_event(ui, data, search, flags, open_after_download, event);
    }
}

/// T-FIX-2016003：下载在飞时由 16 ms 主心跳驱动排空；下载结束（flags 空）即停。
/// 工作线程仍会尝试 `upgrade_in_event_loop`，这里只是保证失败/进度一定有 UI 出口。
pub(super) fn start_demo_download_drain_timer(
    ui: &MainWindow,
    data: Rc<RefCell<crate::startup_chooser::ChooserData>>,
    search: Rc<RefCell<String>>,
    flags: Rc<RefCell<std::collections::HashMap<usize, crate::demo_download::CancelFlag>>>,
    open_after_download: Rc<RefCell<Option<usize>>>,
    events: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<DemoDownloadUiEvent>>>,
    timer: &Rc<crate::ui_scheduler::UiTimer>,
) {
    let weak = ui.as_weak();
    let timer_weak = Rc::downgrade(timer);
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(50),
        move || {
            let Some(ui) = weak.upgrade() else {
                if let Some(timer) = timer_weak.upgrade() {
                    timer.stop();
                }
                return;
            };
            drain_demo_download_events(&ui, &data, &search, &flags, &open_after_download, &events);
            if flags.borrow().is_empty()
                && let Some(timer) = timer_weak.upgrade()
            {
                timer.stop();
            }
        },
    );
}

/// demo 打开预检的结果：立即打开了工程，还是留驻启动器等待缺音源补装。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DemoOpenOutcome {
    Opened,
    DownloadingSounds,
}

/// ⭐ T-FIX-2005006：demo 工程打开前补装音源时，工作线程交回 UI 线程的一条事件。
#[derive(Debug, Clone)]
pub(super) enum DemoSoundEvent {
    /// 当前包已下字节（`total` 未知时只报已下）。
    Progress {
        pack_index: usize,
        received: u64,
        total: Option<u64>,
    },
    /// 下载完成后的本地安装阶段（T-FIX-2015989）。
    Install {
        pack_index: usize,
        progress: crate::sound_library::InstallProgress,
    },
    /// 全部音源包已装完，工作线程正在后台预解码 SFZ 采样。
    Prewarming,
    /// 当前包装好了，可以进下一件。
    PackDone { pack_index: usize },
    /// 网络读超时 / 连接中断（`.part` 已保留，面板留在原地可重试续传）。
    Retryable { message: String },
    /// 下载 / 安装失败（响亮，不许静默跳过）。
    Failed(String),
    /// 用户取消（`.part` 已由下载腿清理，不留半成品）。
    Cancelled,
}

/// 一件「工程已就位、等音源下完再打开」的挂起请求。
pub(super) struct DemoPendingOpen {
    pub(super) label: String,
    pub(super) archive: Option<yeban_model::container::ProjectArchive>,
    pub(super) project_dir: Option<std::path::PathBuf>,
    pub(super) source_path: Option<std::path::PathBuf>,
    pub(super) prewarmed: Option<crate::engine_host::PrewarmedProjectAssets>,
    pub(super) packs: Vec<crate::demo_sounds::NeededPack>,
    pub(super) next: usize,
}

/// 下载速率读数（滑动窗口；ETA 由剩余字节 / 速率算，⛔ 不编百分比）。
#[derive(Default)]
pub(super) struct DemoProgressMeter {
    pub(super) last: Option<(std::time::Instant, u64)>,
    pub(super) bytes_per_sec: Option<u64>,
}

impl DemoProgressMeter {
    pub(super) fn reset(&mut self) {
        self.last = None;
        self.bytes_per_sec = None;
    }

    pub(super) fn observe(&mut self, received: u64) -> Option<u64> {
        let now = std::time::Instant::now();
        if let Some((at, bytes)) = self.last {
            if received < bytes {
                self.last = Some((now, received));
                self.bytes_per_sec = None;
                return None;
            }
            let elapsed = now.duration_since(at).as_secs_f64();
            if elapsed >= 0.25 {
                let instantaneous = ((received - bytes) as f64 / elapsed) as u64;
                self.bytes_per_sec = Some(match self.bytes_per_sec {
                    Some(previous) => {
                        (previous.saturating_mul(3).saturating_add(instantaneous)) / 4
                    }
                    None => instantaneous,
                });
                self.last = Some((now, received));
            }
        } else {
            self.last = Some((now, received));
        }
        self.bytes_per_sec
    }
}

/// 音源补装的共享状态（UI 线程持有；工作线程只碰队列、预热槽与控制句柄）。
pub(super) struct DemoSoundWire {
    pub(super) pending: Rc<RefCell<Option<DemoPendingOpen>>>,
    /// 当前包的取消句柄（跨线程）；无下载在跑时为 `None`。
    pub(super) control: Rc<RefCell<Option<crate::sound_library::DownloadControl>>>,
    pub(super) events: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<DemoSoundEvent>>>,
    pub(super) prewarmed:
        std::sync::Arc<std::sync::Mutex<Option<crate::engine_host::PrewarmedProjectAssets>>>,
    pub(super) catalog: Rc<Vec<crate::builtin_sounds::BuiltinSound>>,
    pub(super) roots: crate::sound_library::SoundRoots,
    pub(super) progress_meter: std::cell::RefCell<DemoProgressMeter>,
}

/// 懒建 [`DemoSoundWire`]：清单 8.7 MB，没点 demo 就不该付解析成本（demo 路径已在后台预热进 OnceLock）。
pub(super) fn demo_sound_wire(
    cell: &Rc<RefCell<Option<Rc<DemoSoundWire>>>>,
) -> Result<Rc<DemoSoundWire>, String> {
    if let Some(wire) = cell.borrow().clone() {
        return Ok(wire);
    }
    let catalog = crate::builtin_sounds::load_builtin_sounds()
        .map_err(|reason| format!("内置音源清单读不出来（{}）", reason.trim()))?;
    let wire = Rc::new(DemoSoundWire {
        pending: Rc::new(RefCell::new(None)),
        control: Rc::new(RefCell::new(None)),
        events: std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
        prewarmed: std::sync::Arc::new(std::sync::Mutex::new(None)),
        catalog: Rc::new(catalog),
        roots: crate::sound_library::SoundRoots::production(),
        progress_meter: std::cell::RefCell::new(DemoProgressMeter::default()),
    });
    *cell.borrow_mut() = Some(Rc::clone(&wire));
    Ok(wire)
}

/// 把「当前第几件」写成面板上的进度行（第几件 / 包名 / 已下 / 总量）。
pub(super) fn demo_sound_progress_line(
    wire: &DemoSoundWire,
    pack_index: usize,
    received: u64,
    total: Option<u64>,
) -> String {
    let rate = wire.progress_meter.borrow_mut().observe(received);
    let pending = wire.pending.borrow();
    let pending = some_or_return!(pending.as_ref(), String::new());
    let pack = some_or_return!(pending.packs.get(pack_index), String::new());
    let total = total.or(Some(pack.bytes).filter(|bytes| *bytes > 0));
    let eta = total.filter(|total| *total > received).and_then(|total| {
        rate.filter(|rate| *rate > 0)
            .map(|rate| (total - received) / rate)
    });
    crate::demo_sounds::progress_text(
        current_language(),
        pack_index + 1,
        pending.packs.len(),
        &pack.name,
        crate::demo_sounds::DownloadReadout {
            received,
            total,
            bytes_per_sec: rate,
            eta_secs: eta,
        },
    )
}

/// 安装阶段的进度行（T-FIX-2015989）：阶段 + 计数在前，包名在后。
pub(super) fn demo_sound_install_line(
    wire: &DemoSoundWire,
    pack_index: usize,
    progress: crate::sound_library::InstallProgress,
) -> String {
    let pending = wire.pending.borrow();
    let pending = some_or_return!(pending.as_ref(), String::new());
    let pack = some_or_return!(pending.packs.get(pack_index), String::new());
    crate::demo_sounds::install_text(
        current_language(),
        pack_index + 1,
        pending.packs.len(),
        &pack.name,
        progress,
    )
}

/// 起下一件（或发现全部完成时请求排空去收尾）。
pub(super) fn demo_sound_start_next(ui: &MainWindow, wire: &Rc<DemoSoundWire>) {
    let (index, pack, control, final_prewarm) = {
        let pending = wire.pending.borrow();
        let pending = some_or_return!(pending.as_ref());
        let Some(pack) = pending.packs.get(pending.next).cloned() else {
            ui.invoke_startup_demo_sound_drain_requested();
            return;
        };
        let is_last = pending.next + 1 >= pending.packs.len();
        let final_prewarm = if is_last {
            pending.archive.as_ref().map(|archive| {
                let (engine_hz, specs) =
                    crate::engine_host::EngineHost::extract_sfz_prewarm_specs(&archive.project);
                (engine_hz, specs, pending.project_dir.clone())
            })
        } else {
            None
        };
        (
            pending.next,
            pack,
            crate::sound_library::DownloadControl::new(),
            final_prewarm,
        )
    };
    if crate::builtin_sounds::is_installed(&wire.roots, &pack.id) {
        // 「重试」会把 next 归零；前面已经装好的包必须跳过，
        // 否则 prepare_builtin_pack 会以「已经装过了」失败，重试反而打不开。
        if let Some(pending) = wire.pending.borrow_mut().as_mut() {
            pending.next = pending.next.saturating_add(1);
        }
        demo_sound_start_next(ui, wire);
        return;
    }
    let Some(sound) = wire.catalog.iter().find(|s| s.id == pack.id).cloned() else {
        // 事件队列锁毒化后恢复守卫继续推送：队列状态至多丢/重一条事件，
        // 在此 panic 反而会把 demo 音源启动流程整个打断；恢复须响亮。
        let mut events = match wire.events.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                eprintln!(
                    "[yeban-app] demo sound 事件队列锁已被毒化（持锁线程 panic 过）—— 已恢复守卫继续推送失败事件"
                );
                poisoned.into_inner()
            }
        };
        events.push_back(DemoSoundEvent::Failed(format!(
            "内置音源清单里找不到「{}」（{}），无法继续自动下载",
            pack.name, pack.id
        )));
        ui.invoke_startup_demo_sound_drain_requested();
        return;
    };
    *wire.control.borrow_mut() = Some(control.clone());
    if let Ok(mut slot) = wire.prewarmed.lock() {
        *slot = None;
    }
    ui.set_startup_demo_sound_failed(false);
    ui.set_startup_demo_sound_error("".into());
    wire.progress_meter.borrow_mut().reset();
    ui.set_startup_demo_sound_progress(demo_sound_progress_line(wire, index, 0, None).into());

    let roots = wire.roots.clone();
    let events = std::sync::Arc::clone(&wire.events);
    let prewarmed_slot = std::sync::Arc::clone(&wire.prewarmed);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let mut notes = crate::sound_library::DownloadNotes::default();
        let mut last_reported = 0u64;
        let mut last_install_kind = None;
        let mut last_install_at = std::time::Instant::now();
        let result = crate::builtin_sounds::download_builtin_controlled_with(
            &sound,
            &roots,
            &control,
            &mut notes,
            &mut |received, total| {
                let at_end = total.is_some_and(|total| received >= total);
                if received == 0 || at_end || received.saturating_sub(last_reported) >= 128 * 1024 {
                    last_reported = received;
                    if let Ok(mut queue) = events.lock() {
                        queue.push_back(DemoSoundEvent::Progress {
                            pack_index: index,
                            received,
                            total,
                        });
                    }
                    let _ = weak.upgrade_in_event_loop(|ui| {
                        ui.invoke_startup_demo_sound_drain_requested();
                    });
                }
            },
            &mut |progress| {
                let kind = progress.kind();
                if last_install_kind != Some(kind)
                    || last_install_at.elapsed() >= std::time::Duration::from_millis(250)
                {
                    last_install_kind = Some(kind);
                    last_install_at = std::time::Instant::now();
                    if let Ok(mut queue) = events.lock() {
                        queue.push_back(DemoSoundEvent::Install {
                            pack_index: index,
                            progress,
                        });
                    }
                    let _ = weak.upgrade_in_event_loop(|ui| {
                        ui.invoke_startup_demo_sound_drain_requested();
                    });
                }
            },
        );
        let event = match result {
            Ok(_) => {
                if let Some((engine_hz, specs, project_dir)) = final_prewarm
                    && !specs.is_empty()
                {
                    if let Ok(mut queue) = events.lock() {
                        queue.push_back(DemoSoundEvent::Prewarming);
                    }
                    let _ = weak.upgrade_in_event_loop(|ui| {
                        ui.invoke_startup_demo_sound_drain_requested();
                    });
                    let prewarmed = crate::engine_host::EngineHost::prewarm_sfz_specs(
                        &specs,
                        engine_hz,
                        project_dir.as_deref(),
                        &|| control.signal() == crate::sound_library::DownloadSignal::Cancel,
                    );
                    if control.signal() == crate::sound_library::DownloadSignal::Cancel {
                        DemoSoundEvent::Cancelled
                    } else {
                        if let Ok(mut slot) = prewarmed_slot.lock() {
                            *slot = Some(prewarmed);
                        }
                        DemoSoundEvent::PackDone { pack_index: index }
                    }
                } else {
                    DemoSoundEvent::PackDone { pack_index: index }
                }
            }
            Err(crate::sound_library::SoundError::Cancelled) => DemoSoundEvent::Cancelled,
            Err(error @ crate::sound_library::SoundError::Download(_)) => {
                DemoSoundEvent::Retryable {
                    message: error.message(),
                }
            }
            Err(error) => DemoSoundEvent::Failed(error.message()),
        };
        if let Ok(mut queue) = events.lock() {
            queue.push_back(event);
        }
        let _ = weak.upgrade_in_event_loop(|ui| {
            ui.invoke_startup_demo_sound_drain_requested();
        });
    });
}

/// demo 工程打开的唯一入口（T-FIX-2019563）：打开前置「已走过音源
/// 引导」标记，打开后的缺音源扫描只留横幅、不连弹智能下载+救援模态；
/// 打开失败且画面未换成新工程时清标记，不误抑制下一次普通打开。
pub(super) fn open_demo_archive(
    ui: &MainWindow,
    untitled: &Rc<PortOpenProject>,
    label: &str,
    archive: yeban_model::container::ProjectArchive,
    project_dir: Option<&std::path::Path>,
    source_path: Option<&std::path::Path>,
) -> Result<(), String> {
    mark_demo_guided_missing_open(true);
    let result = untitled
        .open_archive_runtime(ui, label, archive, project_dir, source_path)
        .map(|_| ());
    if let Err(message) = &result
        && !open_project_error_left_ui_swapped(message)
    {
        mark_demo_guided_missing_open(false);
    }
    result
}

/// 打开一份挂起的 demo 归档（成功 / 手动两条腿共用）。
pub(super) fn demo_sound_open_pending(
    ui: &MainWindow,
    untitled: &Rc<PortOpenProject>,
    pending: DemoPendingOpen,
) -> Result<(), String> {
    let archive = some_or_return!(
        pending.archive,
        Err("这次打开的归档已经被取走，无法再次打开".to_owned())
    );
    open_demo_archive(
        ui,
        untitled,
        &pending.label,
        archive,
        pending.project_dir.as_deref(),
        pending.source_path.as_deref(),
    )
}

/// demo 打开报错的统一收尾（T-FIX-2019563）：画面已换成新工程时关
/// 选择器（不得盖在工程上等用户再点取消）并响亮提示引擎未换代；
/// 画面没换时留选择器重试，同样响亮提示。两条腿都不静默。
pub(super) fn report_demo_open_error(ui: &MainWindow, message: &str) {
    let ui_swapped = open_project_error_left_ui_swapped(message);
    if crate::demo_sounds::chooser_closes_after_demo_open(false, ui_swapped) {
        close_startup_chooser(ui);
        crate::toast::notify(
            ui,
            format!(
                "工程已打开，但播放引擎没换成新工程：{message}；编辑与导出不受影响。请在「音源管理」或「诊断」里修复后重新打开。"
            ),
            true,
        );
    } else {
        crate::toast::notify(ui, format!("演示工程仍未打开：{message}"), true);
    }
    ui.set_show_floating_toast(true);
}

/// 写一条 `startup-chooser` 回执（成功 / 失败都走同一个通道）。
pub(super) fn demo_sound_receipt(
    ui: &MainWindow,
    started: std::time::Instant,
    fields: &[String],
    ok: bool,
) {
    let receipt = module_receipt("startup-chooser", fields);
    apply_module_receipt(ui, &receipt, ok);
    module_trace("startup-chooser", started, &receipt);
}

/// ⭐ T-FIX-2005006：demo 打开前的音源预检。
#[allow(clippy::too_many_arguments)]
pub(super) fn open_demo_with_sound_precheck(
    ui: &MainWindow,
    untitled: &Rc<PortOpenProject>,
    cell: &Rc<RefCell<Option<Rc<DemoSoundWire>>>>,
    label: String,
    archive: yeban_model::container::ProjectArchive,
    project_dir: Option<std::path::PathBuf>,
    source_path: Option<std::path::PathBuf>,
    prewarmed: Option<crate::engine_host::PrewarmedProjectAssets>,
) -> Result<DemoOpenOutcome, String> {
    let started = std::time::Instant::now();
    let wire = match demo_sound_wire(cell) {
        Ok(wire) => wire,
        Err(reason) => {
            if let Some(prewarmed) = prewarmed {
                untitled.install_prewarmed_assets(prewarmed);
            }
            open_demo_archive(
                ui,
                untitled,
                &label,
                archive,
                project_dir.as_deref(),
                source_path.as_deref(),
            )?;
            close_startup_chooser(ui);
            let fields = vec![
                "outcome=degraded".to_owned(),
                "via=demo".to_owned(),
                format!("source={label}"),
                format!("demo-sound-download=unavailable reason={reason}"),
                // T-FIX-2016008：此前无 message，失败条无对象；补上原因。
                format!(
                    "message=\"演示音源不可用：{}，工程仍会打开\"",
                    reason.replace('"', "'").replace('\n', " ")
                ),
            ];
            demo_sound_receipt(ui, started, &fields, false);
            return Ok(DemoOpenOutcome::Opened);
        }
    };
    let packs = crate::demo_sounds::plan_for_project(
        &archive.project,
        project_dir.as_deref(),
        &wire.catalog,
        &wire.roots,
    );
    if packs.is_empty() {
        if let Some(prewarmed) = prewarmed {
            untitled.install_prewarmed_assets(prewarmed);
        }
        open_demo_archive(
            ui,
            untitled,
            &label,
            archive,
            project_dir.as_deref(),
            source_path.as_deref(),
        )?;
        close_startup_chooser(ui);
        let fields = vec![
            "outcome=ok".to_owned(),
            "via=demo".to_owned(),
            format!("source={label}"),
            "demo-sound-download=not-needed".to_owned(),
            format!("tracks={}", slint::Model::row_count(&ui.get_track_names())),
        ];
        demo_sound_receipt(ui, started, &fields, true);
        return Ok(DemoOpenOutcome::Opened);
    }
    let pack_count = packs.len();
    let known_bytes: u64 = packs.iter().map(|pack| pack.bytes).sum();
    let unknown_bytes = packs.iter().filter(|pack| pack.bytes == 0).count();
    *wire.pending.borrow_mut() = Some(DemoPendingOpen {
        label: label.clone(),
        archive: Some(archive),
        project_dir,
        source_path,
        prewarmed,
        packs,
        next: 0,
    });
    ui.set_startup_demo_confirm_open(false);
    ui.set_startup_demo_sound_failed(false);
    ui.set_startup_demo_sound_error("".into());
    ui.set_startup_demo_sound_open(true);
    demo_sound_start_next(ui, &wire);
    let fields = vec![
        "outcome=ok".to_owned(),
        "via=demo".to_owned(),
        "demo-sound-download=started".to_owned(),
        format!("packs={pack_count}"),
        format!("bytes_known={known_bytes}"),
        format!("bytes_unknown={unknown_bytes}"),
        format!("source={label}"),
    ];
    demo_sound_receipt(ui, started, &fields, true);
    Ok(DemoOpenOutcome::DownloadingSounds)
}

/// 在 UI 线程消化一条音源补装事件（终态才换工程 / 收面板）。
pub(super) fn apply_demo_sound_event(
    ui: &MainWindow,
    untitled: &Rc<PortOpenProject>,
    wire: &Rc<DemoSoundWire>,
    event: DemoSoundEvent,
) {
    let started = std::time::Instant::now();
    match event {
        DemoSoundEvent::Progress {
            pack_index,
            received,
            total,
        } => {
            let line = demo_sound_progress_line(wire, pack_index, received, total);
            if !line.is_empty() {
                ui.set_startup_demo_sound_progress(line.into());
            }
        }
        DemoSoundEvent::Install {
            pack_index,
            progress,
        } => {
            let line = demo_sound_install_line(wire, pack_index, progress);
            if !line.is_empty() {
                ui.set_startup_demo_sound_progress(line.into());
            }
        }
        DemoSoundEvent::Prewarming => {
            ui.set_startup_demo_sound_progress("音源已就绪，正在预加载采样…".into());
        }
        DemoSoundEvent::PackDone { pack_index } => {
            *wire.control.borrow_mut() = None;
            let finished = {
                let mut pending = wire.pending.borrow_mut();
                let pending = some_or_return!(pending.as_mut());
                if pending.next != pack_index {
                    return;
                }
                pending.next += 1;
                pending.next >= pending.packs.len()
            };
            if !finished {
                demo_sound_start_next(ui, wire);
                return;
            }
            let mut pending = some_or_return!(wire.pending.borrow_mut().take());
            let mut merged = pending.prewarmed.take().unwrap_or_default();
            if let Some(fresh) = wire.prewarmed.lock().ok().and_then(|mut slot| slot.take()) {
                merged.merge(fresh);
            }
            if !merged.is_empty() {
                untitled.install_prewarmed_assets(merged);
            }
            ui.set_startup_demo_sound_open(false);
            let pack_count = pending.packs.len();
            let label = pending.label.clone();
            match demo_sound_open_pending(ui, untitled, pending) {
                Ok(()) => {
                    close_startup_chooser(ui);
                    let fields = vec![
                        "outcome=ok".to_owned(),
                        "via=demo".to_owned(),
                        "demo-sound-download=finished".to_owned(),
                        format!("packs={pack_count}"),
                        format!("source={label}"),
                        format!("tracks={}", slint::Model::row_count(&ui.get_track_names())),
                    ];
                    demo_sound_receipt(ui, started, &fields, true);
                }
                Err(message) => {
                    // T-FIX-2019563：画面已换成新工程时关选择器，不盖工程。
                    report_demo_open_error(ui, &message);
                    let fields = module_error_fields("open-demo", &message);
                    demo_sound_receipt(ui, started, &fields, false);
                }
            }
        }
        DemoSoundEvent::Retryable { message } => {
            *wire.control.borrow_mut() = None;
            let pack_count = wire
                .pending
                .borrow()
                .as_ref()
                .map_or(0, |pending| pending.packs.len());
            // 网络读超时（45 s 无数据）/ 连接断开：保留 .part，面板留在原地，
            // 用户可以点「重试」续传，也可以手动打开工程（缺音源轨道暂时静音）。
            ui.set_startup_demo_sound_open(true);
            ui.set_startup_demo_sound_failed(true);
            ui.set_startup_demo_sound_error(
                format!(
                    "音源下载中断：{message}；已保留断点，可点「重试」续传，\
                     或手动打开工程（缺音源轨道暂时静音）。"
                )
                .into(),
            );
            let fields = vec![
                "outcome=retryable".to_owned(),
                "demo-sound-download=interrupted".to_owned(),
                format!("packs={pack_count}"),
                // T-FIX-2016008：此前无 message/next，失败条只剩无对象的
                // “上一步操作没做成”；把面板同款原因与下一步写进回执。
                format!(
                    "message=\"音源下载中断：{}\"",
                    message.replace('"', "'").replace('\n', " ")
                ),
                "next=\"可点「重试」续传，或手动打开工程\"".to_owned(),
            ];
            demo_sound_receipt(ui, started, &fields, false);
        }
        DemoSoundEvent::Failed(message) => {
            *wire.control.borrow_mut() = None;
            ui.set_startup_demo_sound_failed(true);
            ui.set_startup_demo_sound_error(
                format!("音源下载失败：{message}；工程仍会打开，缺音源的轨道暂时静音，可在「音源管理」补装。")
                    .into(),
            );
            // 音源补装失败不是「工程打不开」：归档已经在手里，先让工程进得去，
            // 缺的音色按现有缺音源路径静音并亮面板。否则用户会在 55% 后回到内置工程。
            let pending = wire.pending.borrow_mut().take();
            let Some(pending) = pending else {
                let fields = module_error_fields("demo-sound-download", &message);
                demo_sound_receipt(ui, started, &fields, false);
                return;
            };
            ui.set_startup_demo_sound_open(false);
            let pack_count = pending.packs.len();
            let label = pending.label.clone();
            let warning = format!(
                "音源下载失败，已继续打开工程：{message}；缺音源的轨道暂时静音，可在「音源管理」补装。"
            );
            match demo_sound_open_pending(ui, untitled, pending) {
                Ok(()) => {
                    close_startup_chooser(ui);
                    crate::toast::notify(ui, warning, true);
                    ui.set_show_floating_toast(true);
                    let mut fields = vec![
                        "outcome=degraded".to_owned(),
                        "via=demo".to_owned(),
                        "open=ok".to_owned(),
                        "demo-sound-download=failed".to_owned(),
                        format!("packs={pack_count}"),
                        format!("source={label}"),
                    ];
                    fields.push(format!(
                        "message=\"{}\"",
                        message.replace('"', "'").replace('\n', " ")
                    ));
                    demo_sound_receipt(ui, started, &fields, false);
                }
                Err(open_error) => {
                    let swapped = open_project_error_left_ui_swapped(&open_error);
                    if swapped {
                        close_startup_chooser(ui);
                        crate::toast::notify(
                            ui,
                            format!(
                                "音源下载失败；工程已打开，但播放引擎没换成新工程：{open_error}；编辑与导出不受影响。"
                            ),
                            true,
                        );
                    } else {
                        crate::toast::notify(
                            ui,
                            format!("音源下载失败，且工程仍未打开：{message}；{open_error}"),
                            true,
                        );
                    }
                    // T-FIX-2015991：失败遗留缺音源弹窗——记下“未打开”，取消时凭此回选择器。
                    if ui.get_smart_download_open() {
                        ui.set_startup_open_notice(
                            crate::tr!("未打开：本次打开失败（缺失音源下载已取消）").into(),
                        );
                    }
                    ui.set_show_floating_toast(true);
                    let fields = module_error_fields("open-demo", &open_error);
                    demo_sound_receipt(ui, started, &fields, false);
                }
            }
        }
        DemoSoundEvent::Cancelled => {
            *wire.control.borrow_mut() = None;
            let cancelled = wire.pending.borrow_mut().take();
            ui.set_startup_demo_sound_open(false);
            ui.set_startup_demo_sound_failed(false);
            ui.set_startup_demo_sound_error("".into());
            let fields = vec![
                "outcome=cancelled".to_owned(),
                "demo-sound-download=cancelled".to_owned(),
                format!(
                    "packs={}",
                    cancelled.map_or(0, |pending| pending.packs.len())
                ),
            ];
            demo_sound_receipt(ui, started, &fields, false);
        }
    }
}

/// ⭐ **运行期「启动工程选择器」的唯一接线**（line/startup-chooser）：
pub fn wire_startup_chooser(
    ui: &MainWindow,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    titled: Rc<dyn OpenProjectRuntime>,
    untitled: Rc<PortOpenProject>,
    roots: crate::templates::TemplateRoots,
    initial_details: crate::startup_chooser::NewProjectDetails,
) -> StartupOpenLoad {
    wire_startup_chooser_with_scan(ui, picker, titled, untitled, roots, initial_details, false)
}

/// T-FIX-2015999：空工程构建/换会话的实际重活。调用方先落 `startup-creating`，
/// 让 UI 画出进度态后再在下一拍进入这里，避免 1 秒级同步工作把反馈一起吞掉。
pub(super) fn open_new_startup_project(
    ui: &MainWindow,
    untitled: Rc<PortOpenProject>,
    details: crate::startup_chooser::NewProjectDetails,
    started: std::time::Instant,
) {
    static NEW_PROJECT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    thread_local! {
        static PENDING_NEW_PROJECT: RefCell<Option<(u64, Rc<PortOpenProject>)>> =
            const { RefCell::new(None) };
    }
    let gen_id = NEW_PROJECT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    PENDING_NEW_PROJECT.with(|slot| {
        *slot.borrow_mut() = Some((gen_id, untitled));
    });
    let weak = ui.as_weak();
    let _ = std::thread::Builder::new()
        .name("yeban-new-project".to_owned())
        .spawn(move || {
            let project = details.build_project(yeban_model::project::now_unix_ms());
            let prewarmed = crate::engine_host::EngineHost::prewarm_project_assets(
                &project,
                &[],
                None,
                &|| NEW_PROJECT_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id,
            );
            let archive = yeban_model::container::ProjectArchive {
                project,
                history_dag: Vec::new(),
                proposals: None,
                assets: Vec::new(),
                embedded_presets: Vec::new(),
                load_notes: Vec::new(),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if NEW_PROJECT_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen_id {
                    return;
                }
                let Some((_, untitled)) = PENDING_NEW_PROJECT.with(|slot| slot.borrow_mut().take())
                else {
                    ui.set_startup_creating(false);
                    return;
                };
                if !ui.get_startup_chooser_open() {
                    ui.set_startup_creating(false);
                    return;
                }
                untitled.install_prewarmed_assets(prewarmed);
                match untitled.open_archive_runtime(&ui, "new-project", archive, None, None) {
                    Ok(_) => {
                        ui.set_startup_creating(false);
                        ui.set_startup_empty_selected(false);
                        close_startup_chooser(&ui);
                        let receipt = module_receipt(
                            "startup-chooser",
                            &[
                                "outcome=ok".to_owned(),
                                "via=new".to_owned(),
                                format!("bpm={}", details.sanitized().bpm),
                                format!(
                                    "tracks={}",
                                    slint::Model::row_count(&ui.get_track_names())
                                ),
                            ],
                        );
                        finish_module_receipt(&ui, &receipt, true, "startup-chooser", started);
                    }
                    Err(message) => {
                        ui.set_startup_creating(false);
                        let receipt = module_receipt(
                            "startup-chooser",
                            &module_error_fields("open-new", &message),
                        );
                        finish_module_receipt(&ui, &receipt, false, "startup-chooser", started);
                    }
                }
            });
        });
}

/// T-FIX-553：生产装配入口 —— 模板扫描在工作线程完成，接线返回时
pub fn wire_startup_chooser_async(
    ui: &MainWindow,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    titled: Rc<dyn OpenProjectRuntime>,
    untitled: Rc<PortOpenProject>,
    roots: crate::templates::TemplateRoots,
    initial_details: crate::startup_chooser::NewProjectDetails,
) -> StartupOpenLoad {
    wire_startup_chooser_with_scan(ui, picker, titled, untitled, roots, initial_details, true)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn wire_startup_chooser_with_scan(
    ui: &MainWindow,
    picker: Rc<dyn crate::file_picker::FilePicker>,
    titled: Rc<dyn OpenProjectRuntime>,
    untitled: Rc<PortOpenProject>,
    roots: crate::templates::TemplateRoots,
    initial_details: crate::startup_chooser::NewProjectDetails,
    async_template_scan: bool,
) -> StartupOpenLoad {
    let load = wire_startup_open_load(ui, Rc::clone(&titled), Rc::clone(&untitled));
    let open_load = load.state.clone();
    let open_pending = Rc::clone(&load.pending);
    let demo_sound_state = Rc::clone(&load.demo_sound);
    let load_for_cancel = open_load.clone();

    let data: Rc<RefCell<crate::startup_chooser::ChooserData>> =
        Rc::new(RefCell::new(if async_template_scan {
            ui.set_startup_scan_in_flight(true);
            ui.set_startup_scan_warning(false);
            ui.set_startup_scan_status("正在扫描模板…".into());
            crate::startup_chooser::gather_static_shell(&crate::settings::load())
        } else {
            crate::startup_chooser::gather_static(&crate::settings::load(), &roots)
        }));
    ui.set_startup_errors(ModelRc::default());
    let taps: Rc<RefCell<Vec<u64>>> = Rc::new(RefCell::new(Vec::new()));
    let search_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

    {
        let demos_dir = std::env::var_os(crate::startup_chooser::DEMOS_DIR_ENV)
            .filter(|dir| !dir.is_empty())
            .map(std::path::PathBuf::from);
        if let Some(dir) = demos_dir {
            let queue: std::sync::Arc<std::sync::Mutex<Vec<crate::startup_chooser::DemoScan>>> =
                std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let queue_push = std::sync::Arc::clone(&queue);
            crate::startup_chooser::spawn_demo_scan(dir, move |scan| {
                if let Ok(mut slot) = queue_push.lock() {
                    slot.push(scan);
                }
            });
            DEMO_SCAN_CTX.with(|slot| {
                *slot.borrow_mut() = Some(DemoScanCtx {
                    queue,
                    data: Rc::clone(&data),
                    search: Rc::clone(&search_query),
                });
            });
            let weak = ui.as_weak();
            let timer_slot: Rc<RefCell<Option<crate::ui_scheduler::UiTimer>>> =
                Rc::new(RefCell::new(Some(crate::ui_scheduler::UiTimer::default())));
            let timer_for_tick = Rc::clone(&timer_slot);
            if let Some(timer) = timer_slot.borrow().as_ref() {
                timer.start(
                    slint::TimerMode::Repeated,
                    std::time::Duration::from_millis(100),
                    move || {
                        let Some(ui) = weak.upgrade() else {
                            if let Some(timer) = timer_for_tick.borrow_mut().take() {
                                timer.stop();
                            }
                            return;
                        };
                        if apply_pending_demo_scan(&ui)
                            && let Some(timer) = timer_for_tick.borrow_mut().take()
                        {
                            timer.stop();
                        }
                    },
                );
            }
        }
    }

    if async_template_scan {
        let queue: std::sync::Arc<std::sync::Mutex<Vec<crate::templates::TemplateListing>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let queue_push = std::sync::Arc::clone(&queue);
        crate::templates::spawn_template_scan(roots, move |listing| {
            if let Ok(mut slot) = queue_push.lock() {
                slot.push(listing);
            }
        });
        TEMPLATE_SCAN_CTX.with(|slot| {
            *slot.borrow_mut() = Some(TemplateScanCtx {
                queue,
                data: Rc::clone(&data),
                search: Rc::clone(&search_query),
            });
        });
        let weak = ui.as_weak();
        let timer_slot: Rc<RefCell<Option<crate::ui_scheduler::UiTimer>>> =
            Rc::new(RefCell::new(Some(crate::ui_scheduler::UiTimer::default())));
        let timer_for_tick = Rc::clone(&timer_slot);
        if let Some(timer) = timer_slot.borrow().as_ref() {
            timer.start(
                slint::TimerMode::Repeated,
                std::time::Duration::from_millis(100),
                move || {
                    let Some(ui) = weak.upgrade() else {
                        if let Some(timer) = timer_for_tick.borrow_mut().take() {
                            timer.stop();
                        }
                        return;
                    };
                    if apply_pending_template_scan(&ui)
                        && let Some(timer) = timer_for_tick.borrow_mut().take()
                    {
                        timer.stop();
                    }
                },
            );
        }
    }

    {
        let weak = ui.as_weak();
        let data_selection = Rc::clone(&data);
        ui.on_startup_demo_selection_changed(move |index| {
            let ui = try_upgrade_ui!(weak);
            let idx = usize::try_from(index).unwrap_or(usize::MAX);
            let entry = data_selection.borrow().demos.get(idx).cloned();
            apply_demo_download_panel(&ui, entry.as_ref());
        });
    }

    let download_flags: Rc<
        RefCell<std::collections::HashMap<usize, crate::demo_download::CancelFlag>>,
    > = Rc::new(RefCell::new(std::collections::HashMap::new()));
    let download_events: std::sync::Arc<
        std::sync::Mutex<std::collections::VecDeque<DemoDownloadUiEvent>>,
    > = std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
    let open_after_download: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
    // T-FIX-2016003：下载事件由主心跳定时器兜底排空，保证失败态不依赖工作线程唤醒。
    let download_drain_timer = Rc::new(crate::ui_scheduler::UiTimer::default());
    let untitled_for_sound = Rc::clone(&untitled);
    {
        let weak = ui.as_weak();
        let state_drain = Rc::clone(&demo_sound_state);
        let untitled_drain = Rc::clone(&untitled_for_sound);
        ui.on_startup_demo_sound_drain_requested(move || {
            let ui = try_upgrade_ui!(weak);
            let wire = some_or_return!(state_drain.borrow().clone());
            loop {
                let next = wire
                    .events
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .pop_front();
                let Some(event) = next else { break };
                apply_demo_sound_event(&ui, &untitled_drain, &wire, event);
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state_cancel = Rc::clone(&demo_sound_state);
        ui.on_startup_demo_sound_cancel(move || {
            let ui = try_upgrade_ui!(weak);
            let wire = some_or_return!(state_cancel.borrow().clone());
            let control = wire.control.borrow().clone();
            match control {
                Some(control) => {
                    control.cancel();
                    ui.set_startup_demo_sound_progress(
                        crate::demo_sounds::cancelling_text(current_language()).into(),
                    );
                }
                None => {
                    let cancelled = wire.pending.borrow_mut().take();
                    ui.set_startup_demo_sound_open(false);
                    ui.set_startup_demo_sound_failed(false);
                    ui.set_startup_demo_sound_error("".into());
                    let fields = vec![
                        "outcome=cancelled".to_owned(),
                        "demo-sound-download=aborted".to_owned(),
                        format!(
                            "packs={}",
                            cancelled.map_or(0, |pending| pending.packs.len())
                        ),
                    ];
                    demo_sound_receipt(&ui, std::time::Instant::now(), &fields, false);
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        let state_retry = Rc::clone(&demo_sound_state);
        ui.on_startup_demo_sound_retry(move || {
            let ui = try_upgrade_ui!(weak);
            let wire = some_or_return!(state_retry.borrow().clone());
            {
                let mut pending = wire.pending.borrow_mut();
                let pending = some_or_return!(pending.as_mut());
                pending.next = 0;
            }
            ui.set_startup_demo_sound_failed(false);
            ui.set_startup_demo_sound_error("".into());
            demo_sound_start_next(&ui, &wire);
        });
    }
    {
        let weak = ui.as_weak();
        let state_manual = Rc::clone(&demo_sound_state);
        let untitled_manual = Rc::clone(&untitled_for_sound);
        ui.on_startup_demo_sound_manual(move || {
            let ui = try_upgrade_ui!(weak);
            let wire = some_or_return!(state_manual.borrow().clone());
            let mut pending = some_or_return!(wire.pending.borrow_mut().take());
            if let Some(prewarmed) = pending.prewarmed.take() {
                untitled_manual.install_prewarmed_assets(prewarmed);
            }
            ui.set_startup_demo_sound_open(false);
            ui.set_startup_demo_sound_failed(false);
            ui.set_startup_demo_sound_error("".into());
            let label = pending.label.clone();
            match demo_sound_open_pending(&ui, &untitled_manual, pending) {
                Ok(()) => {
                    close_startup_chooser(&ui);
                    let fields = vec![
                        "outcome=ok".to_owned(),
                        "via=demo-sound-manual".to_owned(),
                        format!("source={label}"),
                        "demo-sound-download=skipped".to_owned(),
                    ];
                    demo_sound_receipt(&ui, std::time::Instant::now(), &fields, true);
                }
                Err(message) => {
                    // T-FIX-2019563：手动打开报错但画面已换成新工程时，
                    // 选择器自动关闭（此前只写回执、选择器盖在工程上）。
                    report_demo_open_error(&ui, &message);
                    let fields = module_error_fields("open-demo", &message);
                    demo_sound_receipt(&ui, std::time::Instant::now(), &fields, false);
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        let data_drain = Rc::clone(&data);
        let search_drain = Rc::clone(&search_query);
        let flags_drain = Rc::clone(&download_flags);
        let events_drain = std::sync::Arc::clone(&download_events);
        let open_drain = Rc::clone(&open_after_download);
        ui.on_startup_demo_download_drain_requested(move || {
            let ui = try_upgrade_ui!(weak);
            drain_demo_download_events(
                &ui,
                &data_drain,
                &search_drain,
                &flags_drain,
                &open_drain,
                &events_drain,
            );
        });
    }

    {
        let weak = ui.as_weak();
        let data_dl = Rc::clone(&data);
        let search_dl = Rc::clone(&search_query);
        let flags_dl = Rc::clone(&download_flags);
        let events_dl = std::sync::Arc::clone(&download_events);
        let open_dl = Rc::clone(&open_after_download);
        let timer_dl = Rc::clone(&download_drain_timer);
        ui.on_startup_demo_download(move |index| {
            let ui = try_upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let fail = |ui: &MainWindow, message: &str| {
                let receipt = module_receipt(
                    "startup-chooser",
                    &module_error_fields("demo-download", message),
                );
                finish_module_receipt(ui, &receipt, false, "startup-chooser", started);
            };
            let idx = usize::try_from(index).unwrap_or(usize::MAX);
            let Some(entry) = data_dl.borrow().demos.get(idx).cloned() else {
                fail(&ui, "演示条目下标越界");
                return;
            };
            let Some(state) = &entry.download else {
                fail(&ui, "这条不是官方 demo，没有下载入口");
                return;
            };
            if matches!(
                *state,
                crate::startup_chooser::DemoDownloadState::Downloading { .. }
            ) {
                fail(&ui, "这首 demo 正在下载中");
                return;
            }
            if flags_dl.borrow().contains_key(&idx) {
                fail(&ui, "已有下载在进行，请先等它结束或取消");
                return;
            }
            let target = &entry.path;
            let root = crate::demo_download::cache_root();
            let Some(spec) = crate::demo_download::DEMOS
                .iter()
                .find(|spec| crate::demo_download::cached_project(&root, spec) == *target)
            else {
                fail(&ui, "固定清单里找不到这首 demo");
                return;
            };
            let url = crate::demo_download::project_url(&crate::demo_download::remote_base(), spec);
            let cancel = crate::demo_download::CancelFlag::new();
            *open_dl.borrow_mut() = Some(idx);
            flags_dl.borrow_mut().insert(idx, cancel.clone());

            {
                let mut guard = data_dl.borrow_mut();
                if let Some(entry) = guard.demos.get_mut(idx) {
                    let existing_bytes = std::fs::metadata(crate::demo_download::part_path(target))
                        .map_or(0, |m| m.len());
                    entry.download = Some(crate::startup_chooser::DemoDownloadState::Downloading {
                        received: existing_bytes,
                        total: Some(spec.size_bytes),
                        bytes_per_sec: None,
                        eta_secs: None,
                    });
                }
            }
            apply_startup_category(
                &ui,
                &data_dl.borrow(),
                ui.get_startup_category(),
                &search_dl.borrow(),
            );
            ui.set_startup_selected_entry(index);
            start_demo_download_drain_timer(
                &ui,
                Rc::clone(&data_dl),
                Rc::clone(&search_dl),
                Rc::clone(&flags_dl),
                Rc::clone(&open_dl),
                std::sync::Arc::clone(&events_dl),
                &timer_dl,
            );

            let worker_weak = weak.clone();
            let worker_events = std::sync::Arc::clone(&events_dl);
            let worker_cancel = cancel.clone();
            let worker_target = target.clone();
            let _ = std::thread::spawn(move || {
                let mut last_emit = std::time::Instant::now();
                let mut last_emitted_bytes: u64 = 0;
                let _ = crate::demo_download::download_to(
                    &url,
                    spec,
                    &worker_target,
                    &worker_cancel,
                    |event| {
                        if let crate::demo_download::DownloadEvent::Progress {
                            received,
                            total,
                            ..
                        } = event
                        {
                            // Throttle GUI row-model rebuilds (200ms or 512 KiB delta, or
                            // completion) without delaying core download_to progress callbacks.
                            let hit_end = total.is_some_and(|t| received >= t);
                            if !hit_end
                                && received.saturating_sub(last_emitted_bytes) < 512 * 1024
                                && last_emit.elapsed() < std::time::Duration::from_millis(200)
                            {
                                return;
                            }
                            last_emit = std::time::Instant::now();
                            last_emitted_bytes = received;
                        }
                        let mut queue = worker_events
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        queue.push_back(DemoDownloadUiEvent {
                            entry_index: idx,
                            event,
                        });
                        drop(queue);
                        let _ = worker_weak.upgrade_in_event_loop(|ui| {
                            ui.invoke_startup_demo_download_drain_requested();
                        });
                    },
                );
            });
        });
    }

    on_ui!(ui, on_startup_demo_confirm_download, as_weak weak, move |index| {
        let ui = try_upgrade_ui!(weak);
        let idx = usize::try_from(index).unwrap_or(usize::MAX);
        ui.set_startup_demo_confirm_open(false);
        ui.set_startup_selected_entry(index);
        ui.invoke_startup_demo_download(index);
        let title = slint::Model::row_data(&ui.get_startup_rows(), idx)
            .map_or_else(String::new, |row| row.label.to_string());
        emit_module_receipt(&ui, "startup-chooser", &[
                "outcome=ok".to_owned(),
                "demo-confirm=download".to_owned(),
                format!("demo={title}"),
                "demo-download=started".to_owned(),
            ], true);
    });
    on_ui!(ui, on_startup_demo_confirm_cancel, as_weak weak, move || {
        let ui = try_upgrade_ui!(weak);
        ui.set_startup_demo_confirm_open(false);
        emit_module_receipt(&ui, "startup-chooser", &[
                "outcome=ok".to_owned(),
                "demo-confirm=declined".to_owned(),
                "demo-download=not-started".to_owned(),
            ], true);
    });

    {
        let weak = ui.as_weak();
        let flags_cancel = Rc::clone(&download_flags);
        ui.on_startup_demo_cancel_download(move |index| {
            let ui = try_upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let idx = usize::try_from(index).unwrap_or(usize::MAX);
            let Some(flag) = flags_cancel.borrow().get(&idx).cloned() else {
                let receipt = module_receipt(
                    "startup-chooser",
                    &module_error_fields(
                        "demo-download",
                        ModuleFailureText::DownloadCancelNoInFlight.message(current_language()),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "startup-chooser", started);
                return;
            };
            flag.cancel();
            ui.set_startup_demo_download_progress("正在取消下载…".into());
            let receipt = module_receipt(
                "startup-chooser",
                &[
                    "outcome=cancelled".to_owned(),
                    "demo-download=cancel-requested".to_owned(),
                ],
            );
            finish_module_receipt(&ui, &receipt, true, "startup-chooser", started);
        });
    }

    ui.set_startup_tempo_text(format_startup_bpm(initial_details.bpm).into());
    ui.set_startup_key_index(crate::startup_chooser::key_choice_index(
        initial_details.key_signature,
    ));
    ui.set_startup_key_label(
        crate::startup_chooser::key_signature_label(
            initial_details.key_signature,
            current_language(),
        )
        .into(),
    );
    ui.set_startup_time_num(initial_details.time_signature.numerator as i32);
    ui.set_startup_time_den_index(
        STARTUP_TIME_DENOMINATORS
            .iter()
            .position(|den| *den == initial_details.time_signature.denominator)
            .unwrap_or(2) as i32,
    );
    ui.set_startup_rate_index(
        yeban_model::project::SampleRate::ALL
            .iter()
            .position(|rate| *rate == initial_details.sample_rate)
            .unwrap_or(1) as i32,
    );
    resolve_demo_cover_states(&mut data.borrow_mut());
    apply_startup_category(ui, &data.borrow(), STARTUP_CATEGORY_NEW, "");

    {
        let weak = ui.as_weak();
        let data_nav = Rc::clone(&data);
        let search_nav = Rc::clone(&search_query);
        ui.on_startup_category_selected(move |category| {
            let ui = upgrade_ui!(weak);
            resolve_demo_cover_states(&mut data_nav.borrow_mut());
            apply_startup_category(&ui, &data_nav.borrow(), category, &search_nav.borrow());
        });
    }

    {
        let weak = ui.as_weak();
        let data_search = Rc::clone(&data);
        let search_search = Rc::clone(&search_query);
        ui.on_startup_search_changed(move |query| {
            let ui = upgrade_ui!(weak);
            *search_search.borrow_mut() = query.to_string();
            apply_startup_category(
                &ui,
                &data_search.borrow(),
                ui.get_startup_category(),
                &query,
            );
        });
    }

    let untitled_for_new = Rc::clone(&untitled);
    {
        let weak = ui.as_weak();
        let data_open = Rc::clone(&data);
        let search_open = Rc::clone(&search_query);
        let open_load_entry = open_load.clone();
        let open_pending_entry = Rc::clone(&open_pending);
        ui.on_startup_entry_activated(move |index| {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let category = ui.get_startup_category();
            let fail = |ui: &MainWindow, code: &str, message: &str| {
                if open_project_error_left_ui_swapped(message) {
                    close_startup_chooser(ui);
                }
                let receipt =
                    module_receipt("startup-chooser", &module_error_fields(code, message));
                finish_module_receipt(ui, &receipt, false, "startup-chooser", started);
            };
            let idx = usize::try_from(index).unwrap_or(usize::MAX);
            match category {
                STARTUP_CATEGORY_RECENT => {
                    let entry = data_open.borrow().recent.get(idx).cloned();
                    let Some(entry) = entry else {
                        fail(
                            &ui,
                            "recent-index",
                            &format!("最近清单里没有下标 {index}（当前工程一位没动）"),
                        );
                        return;
                    };
                    if !entry.exists || !entry.path.is_file() {
                        match crate::settings::forget_recent_project(&entry.path) {
                            Ok(()) => {
                                data_open.borrow_mut().recent.retain(|e| e.path != entry.path);
                                apply_startup_category(
                                    &ui,
                                    &data_open.borrow(),
                                    ui.get_startup_category(),
                                    &search_open.borrow(),
                                );
                                ui.set_startup_open_notice(
                                    format!(
                                        "recent project not found and removed: {}",
                                        entry.path.display()
                                    )
                                    .into(),
                                );
                                fail(
                                    &ui,
                                    "recent-missing",
                                    &format!(
                                        "`{}` 已不存在，不能打开（当前工程一位没动）；已从最近清单移除",
                                        entry.path.display()
                                    ),
                                );
                            }
                            Err(reason) => fail(
                                &ui,
                                "recent-remove-failed",
                                &format!(
                                    "`{}` 已不存在，不能打开（当前工程一位没动）；从最近清单移除失败（清单未变）：{reason}",
                                    entry.path.display()
                                ),
                            ),
                        }
                        return;
                    }
                    let path = entry.path.clone();
                    let open_load_recent = open_load_entry.clone();
                    let open_pending_recent = Rc::clone(&open_pending_entry);
                    if !begin_startup_open(
                        &ui,
                        &open_load_recent,
                        &open_pending_recent,
                        StartupOpenVia::Recent,
                        path,
                    ) {}
                }
                STARTUP_CATEGORY_DEMOS => {
                    let demo = data_open.borrow().demos.get(idx).cloned();
                    let Some(demo) = demo else {
                        fail(
                            &ui,
                            "demo-index",
                            &format!("演示清单里没有下标 {index}（当前工程一位没动）"),
                        );
                        return;
                    };
                    let file_present = match demo.download.as_ref() {
                        Some(
                            crate::startup_chooser::DemoDownloadState::NotDownloaded
                            | crate::startup_chooser::DemoDownloadState::Downloading { .. }
                            | crate::startup_chooser::DemoDownloadState::Failed(_),
                        ) => false,
                        None | Some(crate::startup_chooser::DemoDownloadState::Downloaded) => {
                            if let Some(spec) =
                                crate::startup_chooser::official_demo_spec(&demo.path)
                            {
                                let valid =
                                    crate::demo_download::verify_cached_file(&demo.path, spec);
                                if !valid
                                    && let Some(entry) = data_open.borrow_mut().demos.get_mut(idx)
                                {
                                    entry.download = Some(
                                        crate::startup_chooser::DemoDownloadState::NotDownloaded,
                                    );
                                    entry.size_bytes = Some(spec.size_bytes);
                                }
                                valid
                            } else {
                                demo.path.exists()
                            }
                        }
                    };
                    match crate::startup_chooser::demo_open_gate(
                        demo.download.as_ref(),
                        file_present,
                    ) {
                        crate::startup_chooser::DemoOpenGate::ConfirmDownload => {
                            ui.set_startup_demo_confirm_index(index);
                            ui.set_startup_demo_confirm_open(true);
                            ui.set_startup_selected_entry(index);
                            let receipt = module_receipt(
                                "startup-chooser",
                                &[
                                    "outcome=ok".to_owned(),
                                    "demo-open=confirm-download".to_owned(),
                                    "demo-download=not-started".to_owned(),
                                ],
                            );
                            finish_module_receipt(&ui, &receipt, true, "startup-chooser", started);
                            return;
                        }
                        crate::startup_chooser::DemoOpenGate::Downloading => {
                            let msg = "这首 demo 正在下载，进度与取消在底部下载条；完成会自动打开工程";
                            ui.set_startup_open_notice(
                                crate::tr!(
                                    "这首 demo 正在下载，进度与取消在底部下载条；完成会自动打开工程"
                                )
                                .into(),
                            );
                            fail(&ui, "demo-downloading", msg);
                            return;
                        }
                        crate::startup_chooser::DemoOpenGate::Open => {}
                    }
                    let path = demo.path.clone();
                    if !begin_startup_open(
                        &ui,
                        &open_load_entry,
                        &open_pending_entry,
                        StartupOpenVia::Demo,
                        path,
                    ) {}
                }
                STARTUP_CATEGORY_FACTORY | STARTUP_CATEGORY_USER => {
                    let entry = data_open.borrow().templates.get(idx).cloned();
                    let Some(entry) = entry else {
                        fail(
                            &ui,
                            "template-index",
                            &format!("模板清单里没有下标 {index}（当前工程一位没动）"),
                        );
                        return;
                    };
                    let path = entry.path.clone();
                    let open_load_template = open_load_entry.clone();
                    let open_pending_template = Rc::clone(&open_pending_entry);
                    if !begin_startup_open(
                        &ui,
                        &open_load_template,
                        &open_pending_template,
                        StartupOpenVia::Template,
                        path,
                    ) {}
                }
                _ => {
                    fail(
                        &ui,
                        "category",
                        "当前分类没有可打开的条目（新建工程走「创建新工程」）",
                    );
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        let untitled = untitled_for_new;
        ui.on_startup_new_project(move || {
            let ui = upgrade_ui!(weak);
            if ui.get_startup_creating() {
                return;
            }
            let started = std::time::Instant::now();
            let tempo_text = ui.get_startup_tempo_text();
            let Ok(bpm) = crate::i18n::parse_number(tempo_text.trim()) else {
                let receipt = module_receipt(
                    "startup-chooser",
                    &module_error_fields(
                        "tempo",
                        &crate::trf!(
                            "速度「{}」不是数字，新工程没有创建（当前工程一位没动）",
                            tempo_text
                        ),
                    ),
                );
                finish_module_receipt(&ui, &receipt, false, "startup-chooser", started);
                return;
            };
            let den_index = usize::try_from(ui.get_startup_time_den_index()).unwrap_or(2);
            let rate_index = usize::try_from(ui.get_startup_rate_index()).unwrap_or(1);
            let details = crate::startup_chooser::NewProjectDetails {
                bpm,
                key_signature: crate::startup_chooser::key_choice(ui.get_startup_key_index()),
                time_signature: yeban_model::project::TimeSignature {
                    numerator: ui.get_startup_time_num().clamp(1, 32) as u8,
                    denominator: STARTUP_TIME_DENOMINATORS
                        .get(den_index)
                        .copied()
                        .unwrap_or(4),
                },
                sample_rate: yeban_model::project::SampleRate::ALL
                    .get(rate_index)
                    .copied()
                    .unwrap_or(yeban_model::project::SampleRate::Hz48000),
            };
            let details = match details.validate() {
                Ok(valid) => valid,
                Err(error) => {
                    let receipt =
                        module_receipt("startup-chooser", &module_error_fields("tempo", &error));
                    finish_module_receipt(&ui, &receipt, false, "startup-chooser", started);
                    return;
                }
            };
            // 先同步落进度态并禁用按钮；重活放到下一拍，保证这一拍能先绘制。
            ui.set_startup_creating(true);
            let weak = ui.as_weak();
            let untitled_for_create = Rc::clone(&untitled);
            slint::Timer::single_shot(std::time::Duration::from_millis(16), move || {
                let ui = try_upgrade_ui!(weak);
                if !ui.get_startup_chooser_open() {
                    ui.set_startup_creating(false);
                    return;
                }
                open_new_startup_project(&ui, Rc::clone(&untitled_for_create), details, started);
            });
        });
    }

    {
        let weak = ui.as_weak();
        let data_remove = Rc::clone(&data);
        let search_remove = Rc::clone(&search_query);
        ui.on_startup_recent_remove(move |index| {
            let ui = upgrade_ui!(weak);
            let started = std::time::Instant::now();
            let Ok(idx) = usize::try_from(index) else {
                return;
            };
            let Some(entry) = data_remove.borrow().recent.get(idx).cloned() else {
                return;
            };
            match crate::settings::forget_recent_project(&entry.path) {
                Ok(()) => {
                    data_remove
                        .borrow_mut()
                        .recent
                        .retain(|e| e.path != entry.path);
                    apply_startup_category(
                        &ui,
                        &data_remove.borrow(),
                        ui.get_startup_category(),
                        &search_remove.borrow(),
                    );
                }
                Err(reason) => {
                    let message = format!("failed to remove recent project: {reason}");
                    let receipt = module_receipt(
                        "startup-chooser",
                        &module_error_fields("recent-remove-failed", &message),
                    );
                    finish_module_receipt(&ui, &receipt, false, "startup-chooser", started);
                }
            }
        });
    }

    {
        let weak = ui.as_weak();
        let data_relink = Rc::clone(&data);
        let search_relink = Rc::clone(&search_query);
        let open_load_relink = open_load.clone();
        let open_pending_relink = Rc::clone(&open_pending);
        let picker_relink = Rc::clone(&picker);
        ui.on_startup_recent_relink(move |index| {
            let ui = upgrade_ui!(weak);
            let Ok(idx) = usize::try_from(index) else {
                return;
            };
            let Some(entry) = data_relink.borrow().recent.get(idx).cloned() else {
                return;
            };
            let picked = picker_relink.choose_open(
                &crate::file_picker::PickerRequest::open(
                    crate::file_picker::PickerTitle::OpenProject.text(),
                )
                .with_extensions(["yeban"]),
            );
            let Some(path) = picked else {
                return;
            };
            let _ = crate::settings::forget_recent_project(&entry.path);
            data_relink
                .borrow_mut()
                .recent
                .retain(|e| e.path != entry.path);
            apply_startup_category(
                &ui,
                &data_relink.borrow(),
                ui.get_startup_category(),
                &search_relink.borrow(),
            );
            if !begin_startup_open(
                &ui,
                &open_load_relink,
                &open_pending_relink,
                StartupOpenVia::Recent,
                path,
            ) {}
        });
    }

    {
        let weak = ui.as_weak();
        let data_restore = Rc::clone(&data);
        let search_restore = Rc::clone(&search_query);
        let open_load_restore = open_load.clone();
        let open_pending_restore = Rc::clone(&open_pending);
        ui.on_startup_recent_restore_backup(move |index| {
            let ui = upgrade_ui!(weak);
            let Ok(idx) = usize::try_from(index) else {
                return;
            };
            let Some(entry) = data_restore.borrow().recent.get(idx).cloned() else {
                return;
            };
            let backups = yeban_model::container::backup::list_project_backups(&entry.path, 5);
            let Some(backup) = backups.first().cloned() else {
                let expected = crate::save::project_backup_path(&entry.path);
                report_notice(
                    &ui,
                    &crate::trf!("从备份恢复失败：备份文件不存在 {}", expected.display()),
                    true,
                );
                return;
            };
            if entry.path.exists() {
                let main_readable = crate::open::open_project_document_file(
                    &entry.path,
                    &crate::open::ProjectOpenOptions::default(),
                )
                .is_ok();
                if main_readable {
                    report_notice(
                        &ui,
                        &crate::trf!(
                            "从备份恢复被拒绝：原工程文件已存在且完好，未覆盖 {}",
                            entry.path.display()
                        ),
                        true,
                    );
                    return;
                }
                let mut quarantine = entry.path.with_extension("yeban.corrupt");
                let mut suffix = 1u32;
                while quarantine.exists() {
                    quarantine = entry.path.with_extension(format!("yeban.corrupt.{suffix}"));
                    suffix += 1;
                }
                if let Err(err) = std::fs::copy(&entry.path, &quarantine) {
                    report_notice(
                        &ui,
                        &crate::trf!(
                            "从备份恢复失败：无法保存损坏原文件 {} ({})",
                            entry.path.display(),
                            err
                        ),
                        true,
                    );
                    return;
                }
            }
            if let Err(err) = crate::open::open_project_document_file(
                &backup,
                &crate::open::ProjectOpenOptions::default(),
            ) {
                report_notice(
                    &ui,
                    &crate::trf!(
                        "从备份恢复失败：备份文件已损坏 {} ({})",
                        backup.display(),
                        err
                    ),
                    true,
                );
                return;
            }
            if let Err(error) = std::fs::copy(&backup, &entry.path) {
                report_notice(
                    &ui,
                    &crate::trf!(
                        "从备份恢复失败：复制 {} → {} 出错：{}",
                        backup.display(),
                        entry.path.display(),
                        error
                    ),
                    true,
                );
                return;
            }
            {
                let mut data = data_restore.borrow_mut();
                if let Some(row) = data.recent.get_mut(idx) {
                    row.exists = true;
                }
            }
            apply_startup_category(
                &ui,
                &data_restore.borrow(),
                ui.get_startup_category(),
                &search_restore.borrow(),
            );
            report_notice(
                &ui,
                &crate::trf!("已从备份恢复工程：{}", entry.path.display()),
                false,
            );
            let _ = begin_startup_open(
                &ui,
                &open_load_restore,
                &open_pending_restore,
                StartupOpenVia::Recent,
                entry.path,
            );
        });
    }

    {
        let weak = ui.as_weak();
        let open_load_file = open_load.clone();
        let open_pending_file = Rc::clone(&open_pending);
        ui.on_startup_open_existing(move || {
            let ui = upgrade_ui!(weak);
            let picked = picker.choose_open(
                &crate::file_picker::PickerRequest::open(
                    crate::file_picker::PickerTitle::OpenProject.text(),
                )
                .with_extensions(["yeban"]),
            );
            let Some(path) = picked else {
                return;
            };
            if !begin_startup_open(
                &ui,
                &open_load_file,
                &open_pending_file,
                StartupOpenVia::File,
                path,
            ) {}
        });
    }

    {
        let weak = ui.as_weak();
        let taps_tap = Rc::clone(&taps);
        ui.on_startup_tap_tempo(move || {
            let ui = upgrade_ui!(weak);
            taps_tap
                .borrow_mut()
                .push(yeban_model::project::now_unix_ms());
            if let Some(bpm) = crate::startup_chooser::tap_tempo_bpm(&taps_tap.borrow()) {
                ui.set_startup_tempo_text(format_startup_bpm(bpm).into());
            }
        });
    }

    on_ui!(ui, on_startup_cycle_key, as_weak weak, move |delta| {
        let ui = upgrade_ui!(weak);
        let next = (ui.get_startup_key_index() + delta)
            .rem_euclid(crate::startup_chooser::KEY_CHOICE_COUNT);
        ui.set_startup_key_index(next);
        ui.set_startup_key_label(
            crate::startup_chooser::key_signature_label(
                crate::startup_chooser::key_choice(next),
                current_language(),
            )
            .into(),
        );
    });

    on_ui!(ui, on_startup_cancel, as_weak weak, move || {
        let ui = upgrade_ui!(weak);
        if load_for_cancel.is_in_flight() {
            load_for_cancel.request_cancel();
            ui.set_startup_open_status("正在取消…（当前工程一位没动）".into());
            return;
        }
        ui.set_module_status("".into());
        ui.set_module_status_text("".into());
        ui.set_module_status_succeeded(true);
        ui.set_startup_open_notice("".into());
        close_startup_chooser(&ui);
    });

    load
}

/// ⭐ **启动异步打开的唯一接线**（T-FIX-2016290 从选择器接线抽出）：注册进度 /
/// 排空 / 取消三回调并返回状态句柄。选择器与 `--open` 共用这一份——`--open`
/// 先建窗、接线后 `begin_file` 异步装载，不开选择器、不扫模板。
pub fn wire_startup_open_load(
    ui: &MainWindow,
    titled: Rc<dyn OpenProjectRuntime>,
    untitled: Rc<PortOpenProject>,
) -> StartupOpenLoad {
    let load = StartupOpenLoad {
        state: OpenProjectLoadState::default(),
        pending: Rc::new(RefCell::new(None)),
        titled,
        untitled,
        demo_sound: Rc::new(RefCell::new(None)),
    };
    {
        let weak = ui.as_weak();
        let state_progress = load.state.clone();
        ui.on_startup_open_progress_requested(move || {
            let ui = try_upgrade_ui!(weak);
            apply_startup_open_progress(&ui, &state_progress);
        });
    }
    {
        let weak = ui.as_weak();
        let state_drain = load.state.clone();
        let pending_drain = Rc::clone(&load.pending);
        let titled_drain = Rc::clone(&load.titled);
        let untitled_drain = Rc::clone(&load.untitled);
        let demo_sound_drain = Rc::clone(&load.demo_sound);
        ui.on_startup_open_drain_requested(move || {
            let ui = try_upgrade_ui!(weak);
            apply_startup_open_result(
                &ui,
                &state_drain,
                &pending_drain,
                &titled_drain,
                &untitled_drain,
                &demo_sound_drain,
            );
        });
    }
    {
        let weak = ui.as_weak();
        let state_cancel = load.state.clone();
        ui.on_cancel_startup_open(move || {
            let ui = try_upgrade_ui!(weak);
            state_cancel.request_cancel();
            if state_cancel.is_in_flight() {
                ui.set_startup_open_status("正在取消…（当前工程一位没动）".into());
                ui.set_open_project_status("正在取消…（当前工程一位没动）".into());
            }
        });
    }
    load
}

/// 「另存为模板」的提交段：读对话框三格 ⇒ 校验 ⇒ 组装活会话归档 ⇒ 落盘。
pub(super) fn save_template_from_dialog(
    ui: &MainWindow,
    live_port: &Option<Rc<UndoPort>>,
    user_root: &std::path::Path,
    last_category: &std::sync::Arc<std::sync::Mutex<(String, String)>>,
    in_flight: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    overwrite: bool,
) {
    let started = std::time::Instant::now();
    let style =
        match crate::templates::validate_template_segment("曲风", &ui.get_template_save_style()) {
            Ok(style) => style,
            Err(message) => {
                ui.set_template_save_error(message.into());
                return;
            }
        };
    let substyle = match crate::templates::validate_template_segment(
        "子曲风",
        &ui.get_template_save_substyle(),
    ) {
        Ok(substyle) => substyle,
        Err(message) => {
            ui.set_template_save_error(message.into());
            return;
        }
    };
    let name = match crate::templates::validate_template_name(&ui.get_template_save_name()) {
        Ok(name) => name,
        Err(message) => {
            ui.set_template_save_error(message.into());
            return;
        }
    };
    if in_flight
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        ui.set_template_save_error("正在保存模板，请稍候…".into());
        return;
    }
    let live = live_port.as_ref().and_then(|port| {
        port.try_project().map(|project| {
            (
                project,
                port.assets_for_save_shared(),
                port.embedded_presets(),
            )
        })
    });
    let Some((project, assets_shared, embedded_presets)) = live else {
        in_flight.store(false, std::sync::atomic::Ordering::SeqCst);
        ui.set_template_save_error("没有活会话可存为模板（本装配没有注入工程端口）".into());
        return;
    };
    ui.set_template_save_error("正在保存模板…".into());
    let weak = ui.as_weak();
    let user_root_bg = user_root.to_path_buf();
    let last_bg = std::sync::Arc::clone(last_category);
    let in_flight_bg = std::sync::Arc::clone(in_flight);
    std::thread::spawn(move || {
        let outcome = crate::templates::save_template_parts(
            &user_root_bg,
            &style,
            &substyle,
            &name,
            &project,
            &assets_shared,
            &embedded_presets,
            overwrite,
        );
        let in_flight_ui = std::sync::Arc::clone(&in_flight_bg);
        let scheduled = weak.upgrade_in_event_loop(move |ui| {
            in_flight_ui.store(false, std::sync::atomic::Ordering::SeqCst);
            match outcome {
                Ok(report) => {
                    *last_bg.lock().unwrap_or_else(|e| e.into_inner()) =
                        (style.clone(), substyle.clone());
                    ui.set_template_save_exists(false);
                    ui.set_template_save_error(String::new().into());
                    ui.set_template_save_open(false);
                    let receipt = module_receipt(
                        "save-as-template",
                        &[
                            "outcome=ok".to_owned(),
                            format!("style={style}"),
                            format!("substyle={substyle}"),
                            format!("name={name}"),
                            format!("path={}", report.path.display()),
                            format!("bytes={}", report.bytes),
                            format!("assets={}", report.assets),
                            format!("presets={}", report.presets),
                            format!("undo={}", report.undo_entries),
                            format!("overwrite={overwrite}"),
                        ],
                    );
                    finish_module_receipt(&ui, &receipt, true, "save-as-template", started);
                }
                Err(crate::templates::SaveTemplateError::Exists(_)) => {
                    ui.set_template_save_error(String::new().into());
                    ui.set_template_save_exists(true);
                }
                Err(error) => {
                    ui.set_template_save_error(error.to_string().into());
                }
            }
        });
        if scheduled.is_err() {
            in_flight_bg.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    });
}

thread_local! {
    pub(super) static ACTIVE_AUDIO_IMPORT: std::cell::RefCell<Option<Rc<std::cell::RefCell<ActiveAudioImport>>>> =
        const { std::cell::RefCell::new(None) };
    /// 多文件拖入时待串行导入的音频路径队列（每次只跑一个异步导入，避免后一个取消前一个）。
    static PENDING_DROP_AUDIO_QUEUE: std::cell::RefCell<std::collections::VecDeque<std::path::PathBuf>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

pub(super) struct ActiveAudioImport {
    pub(super) dispatch: std::sync::Arc<crate::audio_import_async::AudioImportDispatch>,
    pub(super) outcome:
        std::sync::Arc<std::sync::Mutex<Option<crate::audio_import_async::AudioImportOutcome>>>,
    pub(super) path: std::path::PathBuf,
    pub(super) name: String,
    pub(super) started: std::time::Instant,
    /// 开工时的工程实体 ID；只有真正切换到另一份工程时才丢弃结果，
    /// 同一工程内同时拖入 MIDI+WAV 或并发编辑不会误报「工程已切换」（ISS-MY5AM08B）。
    pub(super) started_project_id: Option<yeban_model::ids::EntityId>,
    pub(super) timer: crate::ui_scheduler::UiTimer,
}

/// 取消当前后台导入；`true` = 本来确实有一次在跑。
pub fn cancel_active_audio_import(ui: &MainWindow) -> bool {
    PENDING_DROP_AUDIO_QUEUE.with(|queue| queue.borrow_mut().clear());
    let live = some_or_return!(
        ACTIVE_AUDIO_IMPORT.with(|slot| slot.borrow().clone()),
        false
    );
    let live = live.borrow();
    live.dispatch.request_cancel();
    ui.set_module_status_text(format!("正在取消导入 {}…", live.name).into());
    true
}

pub(super) fn audio_import_busy_receipt(path: &std::path::Path, name: &str) -> String {
    module_receipt(
        "import-audio",
        &[
            "outcome=busy".to_owned(),
            "stage=reading".to_owned(),
            format!("name={name}"),
            format!("path={}", path.display()),
            "message=\"正在后台导入；再次点「导入」或拖入新文件可取消\"".to_owned(),
        ],
    )
}

/// 导入音频失败回执字段（T-FIX-2015995）：状态栏只放用户可读句
/// （`user_message`，不含 `hound`／`RIFF` 等解码器原文）＋可执行下一步；
/// 解码器原文保留在 `Display` 里，供 CLI `--import-audio` 与日志诊断。
pub(super) fn import_audio_error_fields(
    error: &crate::import_audio::AudioImportError,
) -> Vec<String> {
    module_error_fields_with_next("import-audio", &error.user_message(), error.next_action())
}

pub(super) fn audio_import_outcome_receipt(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    path: &std::path::Path,
    outcome: crate::audio_import_async::AudioImportOutcome,
    started_project_id: Option<yeban_model::ids::EntityId>,
    started: std::time::Instant,
) {
    match outcome {
        crate::audio_import_async::AudioImportOutcome::Cancelled => {
            let fields = vec![
                "outcome=cancelled".to_owned(),
                "stage=done".to_owned(),
                format!("path={}", path.display()),
                "message=\"已取消导入，工程未改\"".to_owned(),
            ];
            apply_module_receipt(ui, &module_receipt("import-audio", &fields), false);
            module_trace(
                "import-audio",
                started,
                &module_receipt("import-audio", &fields),
            );
        }
        crate::audio_import_async::AudioImportOutcome::Failed(error) => {
            report_notice(ui, &error.user_message(), true);
            let receipt = module_receipt("import-audio", &import_audio_error_fields(&error));
            finish_module_receipt(ui, &receipt, false, "import-audio", started);
        }
        crate::audio_import_async::AudioImportOutcome::Planned(plan) => {
            let current_project_id = port.with_project(|p| p.id);
            if current_project_id != started_project_id {
                let receipt = module_receipt(
                    "import-audio",
                    &[
                        "outcome=error".to_owned(),
                        "code=project-changed".to_owned(),
                        format!("path={}", path.display()),
                        "message=\"工程在导入期间已切换，本次结果已丢弃（工程未改）\"".to_owned(),
                    ],
                );
                finish_module_receipt(ui, &receipt, false, "import-audio", started);
                return;
            }
            // T-FIX-2020526：导入前先算缺失集——导入文件哈希命中缺失项
            // 即重定位（原位重链），不自动摆放重复片段。
            let missing_before: std::collections::BTreeSet<yeban_model::AssetHash> = port
                .with_project(|project| {
                    let pool: std::collections::BTreeSet<yeban_model::AssetHash> = port
                        .assets_for_save_shared()
                        .into_iter()
                        .map(|(hash, _)| hash)
                        .collect();
                    missing_audio_asset_hashes(project, &pool)
                })
                .unwrap_or_default();
            let report = match crate::import_audio::commit_audio_plan(port, path, plan, now_ms()) {
                Ok(report) => report,
                Err(error) => {
                    report_notice(ui, &error.user_message(), true);
                    let receipt =
                        module_receipt("import-audio", &import_audio_error_fields(&error));
                    finish_module_receipt(ui, &receipt, false, "import-audio", started);
                    return;
                }
            };
            let asset_bytes = report.bytes.len();
            let asset_registered = match port.try_insert_asset(report.asset.clone(), report.bytes) {
                Ok(inserted) => inserted,
                Err(error) => {
                    let fields = vec![
                        "outcome=error".to_owned(),
                        format!("path={}", report.path.display()),
                        format!("asset={}", report.asset),
                        "reason=asset_register_failed".to_owned(),
                        format!("message=\"{}\"", error.replace('"', "\\\"")),
                    ];
                    let receipt = module_receipt("import-audio", &fields);
                    finish_module_receipt(ui, &receipt, false, "import-audio", started);
                    return;
                }
            };
            let relinked = missing_before.contains(&report.asset);
            let missing_remaining = missing_before
                .iter()
                .filter(|hash| *hash != &report.asset)
                .count();
            // Place before publishing the final receipt so a refused placement
            // (e.g. frozen track) is reported honestly instead of claiming success.
            // T-FIX-2020526：重链不摆放——原片段已在工程里，补字节即恢复。
            ui.set_module_audio_placement_clip(report.clip_id.to_canonical_string().into());
            ui.set_module_audio_placement_available(true);
            let tracks_before_clips: usize = port
                .with_project(|p| p.tracks.values().map(|t| t.clips.len()).sum())
                .unwrap_or(0);
            if !relinked {
                place_imported_audio_clip(ui, port, AudioPlacementMode::Auto);
            }
            let tracks_after_clips: usize = port
                .with_project(|p| p.tracks.values().map(|t| t.clips.len()).sum())
                .unwrap_or(0);
            let placed_on_track = tracks_after_clips > tracks_before_clips;
            let import_message = format!(
                "{}：{}（{}）{}{}",
                if relinked {
                    "已重定位缺失音频资产（原位重链，未新增片段）"
                } else if placed_on_track {
                    "已导入并摆放到轨道"
                } else {
                    "已导入素材池（未自动摆放到轨道，请检查目标轨道状态）"
                },
                report.name,
                report.path.display(),
                if report.facts.has_container_metadata {
                    "；容器标题/艺术家/循环点元数据未导入（工程模型不保存这些标签）"
                } else {
                    ""
                },
                // T-FIX-2020526：选错文件不消除缺失——仍缺个数响亮披露。
                if missing_remaining > 0 {
                    format!(
                        "；工程仍有 {missing_remaining} 个音频资产缺失，请用「导入音频」选择原文件重定位"
                    )
                } else {
                    String::new()
                }
            );
            let fields = vec![
                "outcome=ok".to_owned(),
                format!("path={}", report.path.display()),
                format!("name={}", report.name),
                format!("asset={}", report.asset),
                format!("frames={}", report.facts.frames),
                format!("rate={}", report.facts.sample_rate),
                format!("channels={}", report.facts.channels),
                format!("bits={}", report.facts.bits_per_sample),
                format!("float={}", report.facts.is_float),
                format!("metadata_dropped={}", report.facts.has_container_metadata),
                format!("asset_bytes={asset_bytes}"),
                format!("clip={}", report.clip_id.to_canonical_string()),
                format!("created={}", report.created),
                format!("placed={placed_on_track}"),
                format!(
                    "commit={}",
                    report
                        .commit
                        .map_or_else(|| "<none>".to_owned(), |id| id.to_canonical_string())
                ),
                format!("asset_registered={asset_registered}"),
                format!("relinked={relinked}"),
                format!("missingRemaining={missing_remaining}"),
                format!("message=\"{import_message}\""),
            ];
            refresh_undo_window(ui, port, true);
            let receipt = module_receipt("import-audio", &fields);
            apply_module_receipt(ui, &receipt, true);
            ui.set_module_audio_placement_clip(report.clip_id.to_canonical_string().into());
            ui.set_module_audio_placement_available(true);
            module_trace("import-audio", started, &receipt);
        }
    }
}

/// 50 ms 一跳：读进度原子、取一次结果；完成时在 UI 线程提交。
pub(super) fn poll_audio_import(
    ui: &MainWindow,
    port: &Rc<UndoPort>,
    state: &Rc<std::cell::RefCell<ActiveAudioImport>>,
) {
    let (label, done, path, started, project_id) = {
        let live = state.borrow();
        let label = crate::audio_import_async::progress_label(&live.name, &live.dispatch.progress);
        let done = live.outcome.lock().ok().and_then(|mut guard| guard.take());
        (
            label,
            done,
            live.path.clone(),
            live.started,
            live.started_project_id,
        )
    };
    let Some(outcome) = done else {
        ui.set_module_status_text(label.into());
        return;
    };
    state.borrow().timer.stop();
    ACTIVE_AUDIO_IMPORT.with(|slot| {
        let is_current = slot
            .borrow()
            .as_ref()
            .is_some_and(|current| Rc::ptr_eq(current, state));
        if is_current {
            *slot.borrow_mut() = None;
        }
    });
    audio_import_outcome_receipt(ui, port, &path, outcome, project_id, started);
    // 多文件拖入：上一个音频导入完成后再启动下一个，避免并行互相取消。
    if let Some(next) = PENDING_DROP_AUDIO_QUEUE.with(|queue| queue.borrow_mut().pop_front()) {
        import_audio_path(ui, Rc::clone(port), &next);
    }
}

/// 批量拖入多个音频文件时按 FIFO 串行排队，避免后续文件取消前一个后台导入（ISS-MXZLIEJ4）。
pub fn import_audio_paths_queued(
    ui: &MainWindow,
    port: Rc<UndoPort>,
    paths: &[std::path::PathBuf],
) {
    let mut start_now = None;
    let active = ACTIVE_AUDIO_IMPORT.with(|slot| slot.borrow().is_some());
    PENDING_DROP_AUDIO_QUEUE.with(|queue| {
        let mut q = queue.borrow_mut();
        for path in paths {
            if !active && start_now.is_none() {
                start_now = Some(path.clone());
            } else {
                q.push_back(path.clone());
            }
        }
    });
    if let Some(first) = start_now {
        import_audio_path(ui, port, &first);
    }
}

/// 当前工程里被音频片段引用、但会话资产池里没有字节的资产哈希
/// （T-FIX-2020526 重定位判定：导入同哈希文件即原位重链）。
pub(super) fn missing_audio_asset_hashes(
    project: &yeban_model::project::YebanProjectV1,
    pool: &std::collections::BTreeSet<yeban_model::AssetHash>,
) -> std::collections::BTreeSet<yeban_model::AssetHash> {
    project
        .clip_pool
        .values()
        .filter_map(|entry| match &entry.content {
            yeban_model::project::ClipContent::Audio { asset, .. } => Some(asset.clone()),
            _ => None,
        })
        .filter(|asset| !pool.contains(asset))
        .collect()
}

#[cfg(test)]
mod missing_audio_relink_tests {
    use super::missing_audio_asset_hashes;
    use std::collections::BTreeSet;

    /// T-FIX-2020526：重定位判定——被片段引用但池里无字节的资产才算缺失；
    /// 池里已有字节的不算（导入同文件不误报重链）。
    #[test]
    fn missing_hashes_are_referenced_but_not_in_pool() {
        let missing = yeban_model::AssetHash::of_bytes(b"gone");
        let present = yeban_model::AssetHash::of_bytes(b"here");
        let mut project = yeban_model::project::YebanProjectV1::default();
        for asset in [missing.clone(), present.clone()] {
            let clip = yeban_model::project::ClipPoolEntry {
                id: yeban_model::EntityId::new(),
                name: "clip".to_owned(),
                content: yeban_model::project::ClipContent::Audio {
                    asset,
                    gain_db: 0.0,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            };
            project.clip_pool.insert(clip.id, clip);
        }
        let pool: BTreeSet<_> = [present].into_iter().collect();
        let found = missing_audio_asset_hashes(&project, &pool);
        assert_eq!(found, [missing].into_iter().collect());
    }
}

/// ⭐ **运行期「导入音频」的唯一接线**：`.slint` 的 `import-audio` 回调（素材池面板
pub fn import_audio_path(ui: &MainWindow, port: Rc<UndoPort>, path: &std::path::Path) {
    let started = std::time::Instant::now();
    if let Some(previous) = ACTIVE_AUDIO_IMPORT.with(|slot| slot.borrow_mut().take()) {
        previous.borrow().dispatch.request_cancel();
    }

    let name = path
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|stem| !stem.is_empty())
        .unwrap_or("音频")
        .to_owned();
    let busy = audio_import_busy_receipt(path, &name);
    apply_module_receipt(ui, &busy, false);
    ui.set_module_status_text(format!("正在导入 {name} · 准备读取…").into());

    let Some(project) = port.try_project() else {
        let receipt = module_receipt(
            "import-audio",
            &module_error_fields("import-audio", "撤销端口此刻没有活跃工程"),
        );
        finish_module_receipt(ui, &receipt, false, "import-audio", started);
        return;
    };
    let started_project_id = port.with_project(|p| p.id);
    let outcome = std::sync::Arc::new(std::sync::Mutex::new(None));
    let outcome_for_worker = std::sync::Arc::clone(&outcome);
    let dispatch = match crate::audio_import_async::spawn_audio_import(
        path.to_path_buf(),
        project,
        crate::import_audio::AudioImportOptions::default(),
        Box::new(move |outcome| {
            if let Ok(mut slot) = outcome_for_worker.lock() {
                *slot = Some(outcome);
            }
        }),
    ) {
        Ok(dispatch) => dispatch,
        Err(error) => {
            let receipt = module_receipt(
                "import-audio",
                &module_error_fields("import-audio", &error.to_string()),
            );
            finish_module_receipt(ui, &receipt, false, "import-audio", started);
            return;
        }
    };

    let state = Rc::new(std::cell::RefCell::new(ActiveAudioImport {
        dispatch: std::sync::Arc::clone(&dispatch),
        outcome,
        path: path.to_path_buf(),
        name,
        started,
        started_project_id,
        timer: crate::ui_scheduler::UiTimer::default(),
    }));
    let tick_weak = ui.as_weak();
    let tick_state = Rc::downgrade(&state);
    let tick_port = Rc::clone(&port);
    state.borrow().timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(50),
        move || {
            let ui = try_upgrade_ui!(tick_weak);
            let state = try_upgrade_ui!(tick_state);
            poll_audio_import(&ui, &tick_port, &state);
        },
    );
    ACTIVE_AUDIO_IMPORT.with(|slot| *slot.borrow_mut() = Some(state));
}

/// T-FIX-2005342：空态拖入文件的分派类别。后缀判定只有这一张表，
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropImportKind {
    /// `.yeban` 工程：打开工程（与 macOS 原生拖放同一语义），**不是**导入。
    Project,
    /// PCM / float WAV（`import_audio` 唯一支持的音频格式）。
    Audio,
    /// 标准 MIDI 文件（`.mid` / `.midi`）。
    Midi,
    /// 其它类型：响亮拒绝并给出原因。
    Unsupported,
}

#[must_use]
/// 按扩展名判定拖入路径的分派种类（工程 / 音频 / MIDI / 未知）。
///
/// T-FIX-2016693 / T-FIX-2019100：判定表只有一份 —— [`crate::drop_route::drop_route`]（音频复用
/// `import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS`）；此函数只把它一对一映射成拖入分派。
/// `.yeban` 工程走打开工程分支（三平台统一），未知后缀响亮拒绝。
pub fn drop_import_kind(path: &std::path::Path) -> DropImportKind {
    match crate::drop_route::drop_route(path) {
        crate::drop_route::DropRoute::Project => DropImportKind::Project,
        crate::drop_route::DropRoute::Audio => DropImportKind::Audio,
        crate::drop_route::DropRoute::Midi => DropImportKind::Midi,
        crate::drop_route::DropRoute::Unsupported => DropImportKind::Unsupported,
    }
}

thread_local! {
    /// 拖入 `.yeban` 时用来打开工程的运行时（由 `run_gui` 在启动时装入一次）。
    /// Slint 拖入落点与 macOS 原生桥接走同一个 [`OpenProjectRuntime`]，语义一致。
    static DROP_OPEN_RUNTIME: std::cell::RefCell<Option<std::rc::Rc<dyn OpenProjectRuntime>>> =
        const { std::cell::RefCell::new(None) };

    /// Optional async loader state wired by `main.rs`; cleared whenever
    /// `install_drop_open_runtime` replaces the runtime so unit tests using
    /// `FakeOpenRuntime` remain synchronous.
    static DROP_OPEN_STATE: std::cell::RefCell<Option<OpenProjectLoadState>> =
        const { std::cell::RefCell::new(None) };

    /// 第二个进程转来的工程路径。只在“当前工程有未保存改动”时暂存：
    /// 用户选“保存并打开/放弃并打开”后由同一个打开入口消费，选“取消”则清掉。
    static FORWARDED_OPEN_PATH: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };

    /// `wire_open_project` 装配的转交处理器；单实例模块只认这个入口。
    static FORWARDED_OPEN_HANDLER: std::cell::RefCell<Option<ForwardedOpenHandler>> =
        const { std::cell::RefCell::new(None) };

    /// `--open` 启动装载的状态；第二个实例在启动装载途中转来工程时必须被挡下。
    static STARTUP_OPEN_STATE: std::cell::RefCell<Option<OpenProjectLoadState>> =
        const { std::cell::RefCell::new(None) };
}

/// 记下 `--open` 启动装载状态，供单实例转交的“是否已在打开”判定使用。
pub fn remember_startup_open_state(state: OpenProjectLoadState) {
    STARTUP_OPEN_STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

fn startup_open_in_flight() -> bool {
    STARTUP_OPEN_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(OpenProjectLoadState::is_in_flight)
    })
}

fn take_forwarded_open_path() -> Option<std::path::PathBuf> {
    FORWARDED_OPEN_PATH.with(|slot| slot.borrow_mut().take())
}

fn peek_forwarded_open_path() -> Option<std::path::PathBuf> {
    FORWARDED_OPEN_PATH.with(|slot| slot.borrow().clone())
}

fn clear_forwarded_open_path() {
    FORWARDED_OPEN_PATH.with(|slot| {
        slot.borrow_mut().take();
    });
}

/// 第二个进程转来工程时的唯一入口（单实例模块调用；九语回执在这里定义一次）。
///
/// 当前工程有未保存改动时**不直接打开**，而是复用已有的“打开工程”确认框：
/// 用户选择保存并打开/放弃并打开后才继续，取消则当前工程一位不动。
/// 返回是否已受理（不代表工程已经打开完成）。
pub fn open_forwarded_project(ui: &MainWindow, path: &std::path::Path) -> bool {
    let Some(handler) = FORWARDED_OPEN_HANDLER.with(|slot| slot.borrow().clone()) else {
        report_notice(
            ui,
            crate::l9!(current_language();
                format!("无法接收另一个窗口转来的工程：{}；本次运行没有安装打开工程的入口", path.display());
                format!("Cannot receive the project forwarded by another window: {}; this run has no project-open entry installed", path.display());
                format!("Impossible de recevoir le projet transmis par une autre fenêtre : {} ; cette exécution n'a pas d'entrée d'ouverture de projet", path.display());
                format!("No se puede recibir el proyecto enviado por otra ventana: {}; esta ejecución no tiene una entrada de apertura de proyectos", path.display());
                format!("Não é possível receber o projeto encaminhado por outra janela: {}; esta execução não tem uma entrada de abertura de projetos", path.display());
                format!("別のウィンドウから転送されたプロジェクトを受け取れません：{}；この実行にはプロジェクトを開く入口がありません", path.display());
                format!("다른 창에서 전달한 프로젝트를 받을 수 없습니다: {}; 이 실행에는 프로젝트 열기 진입점이 없습니다", path.display());
                format!("Не удалось принять проект, переданный другим окном: {}; в этом запуске нет точки открытия проектов", path.display());
                format!("Das von einem anderen Fenster übergebene Projekt kann nicht angenommen werden: {}; in diesem Lauf ist kein Einstieg zum Öffnen von Projekten installiert", path.display())
            )
            .as_str(),
            true,
        );
        return false;
    };
    if peek_forwarded_open_path().is_some() {
        report_notice(
            ui,
            crate::l9!(current_language();
                format!("另一个窗口转来的工程仍在等待确认：{}；本次请求没有受理，请先处理当前确认框或稍后重试", path.display());
                format!("A project forwarded by another window is still waiting for confirmation: {}; this request was not accepted. Handle the current confirmation or retry shortly", path.display());
                format!("Un projet transmis par une autre fenêtre attend encore une confirmation : {} ; cette demande n'a pas été acceptée. Traitez la confirmation en cours ou réessayez peu après", path.display());
                format!("Un proyecto enviado por otra ventana aún espera confirmación: {}; esta solicitud no se aceptó. Atiende la confirmación actual o vuelve a intentarlo poco después", path.display());
                format!("Um projeto encaminhado por outra janela ainda aguarda confirmação: {}; esta solicitação não foi aceita. Resolva a confirmação atual ou tente novamente pouco depois", path.display());
                format!("別のウィンドウから転送されたプロジェクトがまだ確認待ちです：{}；今回の要求は受理していません。現在の確認を処理するか、少し待って再試行してください", path.display());
                format!("다른 창에서 전달한 프로젝트가 아직 확인을 기다리고 있습니다: {}; 이번 요청은 접수하지 않았습니다. 현재 확인을 처리하거나 잠시 후 다시 시도하세요", path.display());
                format!("Проект, переданный другим окном, всё ещё ждёт подтверждения: {}; этот запрос не принят. Завершите текущее подтверждение или повторите чуть позже", path.display());
                format!("Ein von einem anderen Fenster übergebenes Projekt wartet noch auf Bestätigung: {}; diese Anfrage wurde nicht angenommen. Beenden Sie die aktuelle Bestätigung oder versuchen Sie es kurz darauf erneut", path.display())
            )
            .as_str(),
            true,
        );
        return false;
    }
    handler(ui, path.to_path_buf())
}

fn install_forwarded_open_handler(handler: ForwardedOpenHandler) {
    FORWARDED_OPEN_HANDLER.with(|slot| *slot.borrow_mut() = Some(handler));
}

/// 装入拖入工程用的运行时；重复装入以最后一次为准（换工程后仍指向同一打开入口）。
pub fn install_drop_open_runtime(runtime: std::rc::Rc<dyn OpenProjectRuntime>) {
    DROP_OPEN_RUNTIME.with(|slot| *slot.borrow_mut() = Some(runtime));
    DROP_OPEN_STATE.with(|slot| *slot.borrow_mut() = None);
}

/// Wire the production async open-project state so dropped `.yeban` files load
/// off the UI thread with progress, cancellation, and asset prewarming.
pub fn install_drop_open_state(state: OpenProjectLoadState) {
    DROP_OPEN_STATE.with(|slot| *slot.borrow_mut() = Some(state));
}

fn drop_open_state() -> Option<OpenProjectLoadState> {
    DROP_OPEN_STATE.with(|slot| slot.borrow().clone())
}

fn drop_open_runtime() -> Option<std::rc::Rc<dyn OpenProjectRuntime>> {
    DROP_OPEN_RUNTIME.with(|slot| slot.borrow().clone())
}

/// 拖入工程的**唯一**打开入口：Slint 拖入落点与 macOS 原生桥接共用它，
/// 成功/失败回执只在这里定义一次。返回是否成功（macOS 原生回调据此答 AppKit）。
pub fn open_dropped_project(ui: &MainWindow, path: &std::path::Path) -> bool {
    open_dropped_project_inner(ui, path, false)
}

/// Reloads a project from disk even when `path` matches the active project
/// (used by `.bak` backup restore after writing the backup over `path`).
pub fn reload_project_from_disk(ui: &MainWindow, path: &std::path::Path) -> bool {
    open_dropped_project_inner(ui, path, true)
}

fn open_dropped_project_inner(
    ui: &MainWindow,
    path: &std::path::Path,
    allow_reload_active: bool,
) -> bool {
    if !allow_reload_active && same_project_as_active(path) {
        focus_active_project_notice(ui);
        return true;
    }
    let Some(runtime) = drop_open_runtime() else {
        report_notice(
            ui,
            &drop_project_unavailable_message(path, current_language()),
            true,
        );
        return false;
    };
    if let Some(open_state) = drop_open_state() {
        let started = std::time::Instant::now();
        if !spawn_open_project_worker(ui, &open_state, path.to_path_buf(), false) {
            let receipt = module_receipt(
                "open-project",
                &module_error_fields(
                    "busy",
                    &crate::tr!("已有工程正在打开（⛔ 不并发、⛔ 不排队），请等它完成或取消"),
                ),
            );
            finish_module_receipt(ui, &receipt, false, "open-project", started);
            return false;
        }
        report_notice(
            ui,
            &format!("正在打开拖入的工程：{}", path.display()),
            false,
        );
        return true;
    }
    let started = std::time::Instant::now();
    let result = runtime.open_runtime(ui, path);
    match &result {
        Ok(()) => report_notice(ui, &format!("已打开拖入的工程：{}", path.display()), false),
        Err(error) => report_notice(
            ui,
            &format!("打开拖入的工程失败：{error} · {}", path.display()),
            true,
        ),
    }
    // T-FIX-2020113：拖放打开与菜单/选择器打开共用标准收尾——成功记最近工程、
    // 关闭启动选择器；失败走响亮回执且不记最近。report_notice 先写友好提示，
    // finish_open_switch 再落结构化回执与收尾状态（两者互不清除）。
    let (receipt, ok, ui_swapped) = open_switch_receipt(ui, path, false, result);
    finish_open_switch(ui, started, &receipt, ok, ui_swapped, None);
    ok
}

/// 拖入工程但宿主没装运行时的响亮回执（不静默当作导入或丢弃）。九语同步。
#[must_use]
pub fn drop_project_unavailable_message(
    path: &std::path::Path,
    lang: crate::cli::Language,
) -> String {
    let path = path.display();
    crate::l9!(lang;
        format!("拖入的工程无法打开：{path}；本次运行没有装入打开工程的运行时（不会按导入处理）");
        format!("Cannot open the dropped project: {path}; no project-open runtime is installed in this run (it is not treated as an import)");
        format!("Impossible d'ouvrir le projet déposé : {path} ; aucun moteur d'ouverture de projet n'est installé dans cette exécution (aucun traitement en import)");
        format!("No se puede abrir el proyecto arrastrado: {path}; esta ejecución no tiene runtime de apertura de proyectos (no se trata como importación)");
        format!("Não é possível abrir o projeto arrastado: {path}; esta execução não tem runtime de abertura de projetos (não é tratado como importação)");
        format!("ドラッグされたプロジェクトを開けません：{path}；この実行にはプロジェクトを開くランタイムが組み込まれていません（インポートとしては扱いません）");
        format!("드래그한 프로젝트를 열 수 없습니다: {path}; 이 실행에는 프로젝트 열기 런타임이 없습니다(가져오기로 처리하지 않습니다)");
        format!("Не удалось открыть перетащенный проект: {path}; в этом запуске не установлен рантайм открытия проектов (как импорт он не обрабатывается)");
        format!("Das abgelegte Projekt kann nicht geöffnet werden: {path}; in diesem Lauf ist keine Laufzeit zum Öffnen von Projekten installiert (keine Behandlung als Import)")
    )
}

/// 拖入拒绝文案：扩展名清单**由唯一事实源派生**（[`crate::drop_route::accepted_drop_extensions_label`]：
/// 音频 + MIDI + `.yeban` 工程），⛔ 不手抄第二份会漂移的清单；九语同步。裁决 4239 / 审计 215 F-02。
#[must_use]
pub fn unsupported_drop_message(path: &std::path::Path, lang: crate::cli::Language) -> String {
    let list = crate::drop_route::accepted_drop_extensions_label();
    let path = path.display();
    crate::l9!(lang;
        format!("不支持拖入的文件类型：{path}；只接受这些扩展名：{list}");
        format!("Unsupported file type dropped: {path}; only these extensions are accepted: {list}");
        format!("Type de fichier non pris en charge : {path} ; seules ces extensions sont acceptées : {list}");
        format!("Tipo de archivo no admitido: {path}; solo se aceptan estas extensiones: {list}");
        format!("Tipo de arquivo não aceito: {path}; apenas estas extensões são aceitas: {list}");
        format!("ドラッグされたファイル形式には対応していません：{path}；対応する拡張子は {list} です");
        format!("드래그한 파일 형식은 지원하지 않습니다: {path}; 지원하는 확장자는 {list}입니다");
        format!("Неподдерживаемый тип файла: {path}; принимаются только эти расширения: {list}");
        format!("Nicht unterstützter Dateityp: {path}; akzeptiert werden nur diese Endungen: {list}")
    )
}

#[cfg(test)]
mod drop_import_kind_tests {
    use super::{DropImportKind, drop_import_kind};
    use std::path::Path;

    /// T-FIX-2019100：`.yeban` 拖入必须分派到打开工程（与 macOS 原生同一语义），
    /// 不得再被归成 Unsupported；扩展名大小写不敏感。
    #[test]
    fn yeban_project_routes_to_project_open() {
        for path in ["/tmp/song.yeban", "/tmp/song.YEBAN", "/tmp/song.Yeban"] {
            assert_eq!(
                drop_import_kind(Path::new(path)),
                DropImportKind::Project,
                "{path} 必须走打开工程分支"
            );
        }
    }

    /// T-FIX-2019100：音频 / MIDI 分派不回归；未知后缀仍响亮拒绝。
    #[test]
    fn audio_and_midi_routing_does_not_regress() {
        assert_eq!(
            drop_import_kind(Path::new("tone.flac")),
            DropImportKind::Audio
        );
        for path in ["take.mid", "take.MIDI"] {
            assert_eq!(
                drop_import_kind(Path::new(path)),
                DropImportKind::Midi,
                "{path}"
            );
        }
        for path in ["tone.caf", "tone.rf64", "tone", "song.yeban.bak"] {
            assert_eq!(
                drop_import_kind(Path::new(path)),
                DropImportKind::Unsupported,
                "{path} 必须拒绝"
            );
        }
    }

    #[test]
    fn wave_wav_and_mp3_are_audio_caf_is_unsupported() {
        assert_eq!(
            drop_import_kind(Path::new("tone.wav")),
            DropImportKind::Audio
        );
        assert_eq!(
            drop_import_kind(Path::new("tone.WAVE")),
            DropImportKind::Audio
        );
        assert_eq!(
            drop_import_kind(Path::new("tone.mp3")),
            DropImportKind::Audio
        );
        assert_eq!(
            drop_import_kind(Path::new("tone.caf")),
            DropImportKind::Unsupported
        );
        assert_eq!(
            drop_import_kind(Path::new("tone.rf64")),
            DropImportKind::Unsupported
        );
        assert_eq!(
            drop_import_kind(Path::new("tone-noext")),
            DropImportKind::Unsupported,
            "拖入无后缀文件不按内容猜（与规划层放行不同）"
        );
    }

    #[test]
    fn unsupported_drop_message_lists_every_accepted_extension() {
        // 裁决 4239 / 审计 215 F-02 / T-FIX-2019100：拒绝文案必须与真实接受面一致
        // （音频 + MIDI + `.yeban` 工程），且清单由 `drop_route` 的唯一事实源派生。
        use super::unsupported_drop_message;
        use crate::cli::Language;
        for lang in Language::ALL {
            let message = unsupported_drop_message(Path::new("tone.mp3"), lang);
            for extension in crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS {
                assert!(
                    message.contains(extension),
                    "拒绝文案缺少音频扩展名 {extension}: {message}"
                );
            }
            for extension in crate::import_audio::SUPPORTED_MIDI_IMPORT_EXTENSIONS {
                assert!(
                    message.contains(extension),
                    "拒绝文案缺少 MIDI 扩展名 {extension}: {message}"
                );
            }
            assert!(
                message.contains(&format!(".{}", crate::drop_route::PROJECT_EXTENSION)),
                "拒绝文案缺少工程扩展名: {message}"
            );
            assert!(
                message.contains("tone.mp3"),
                "拒绝文案必须点名触发拒绝的路径: {message}"
            );
        }
    }

    /// 裁决 5072 / 审计 215 A1：空拖入提示九语齐全，非中文分支不含中文提示串，
    /// 且九语都保留音频 / MIDI / `.yeban` 工程口径（与 T-FIX-2019100 合入后文案一致）。
    #[test]
    fn empty_drop_notice_is_localized_in_every_language() {
        use super::drop_empty_paths_notice;
        use crate::cli::Language;
        assert_eq!(
            drop_empty_paths_notice(Language::ZhCn),
            "拖入内容里没有可处理的文件路径（音频 / MIDI / .yeban 工程）"
        );
        for lang in Language::ALL {
            let message = drop_empty_paths_notice(lang);
            assert!(
                message.contains(".yeban"),
                "缺少工程口径（{lang:?}）: {message}"
            );
            assert!(
                message.contains("MIDI"),
                "缺少 MIDI 口径（{lang:?}）: {message}"
            );
            // 日/韩分支含汉字/汉字词属正常书写，只对无汉字书写系统的分支断言无中文串。
            if !matches!(lang, Language::ZhCn | Language::JaJp | Language::KoKr) {
                assert!(
                    !message
                        .chars()
                        .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                    "非中文分支不得含中文提示串（{lang:?}）: {message}"
                );
            }
        }
    }

    /// T-FIX-2019100：拖入工程但没装打开运行时时必须响亮点名（不当作导入、不静默丢弃）。
    #[test]
    fn project_drop_without_runtime_is_loud_in_every_language() {
        use super::drop_project_unavailable_message;
        use crate::cli::Language;
        for lang in Language::ALL {
            let message = drop_project_unavailable_message(Path::new("/tmp/song.yeban"), lang);
            assert!(
                message.contains("/tmp/song.yeban"),
                "回执必须点名路径（{lang:?}）: {message}"
            );
            assert!(
                message.len() > 40,
                "回执必须说明原因而不是一句空话（{lang:?}）: {message}"
            );
        }
    }
}

/// T-FIX-2020113：拖放 .yeban 打开必须复用标准收尾（成功记最近、关闭启动
/// 选择器；失败响亮报错且不记最近、不关选择器）。红对照在修复前的直调
/// `runtime.open_runtime` 上：成功不关选择器且 recent_projects 为空。
#[cfg(test)]
mod drop_open_finalization_tests {
    use super::{
        CommittedArchiveSwitch, MainWindow, OpenProjectRuntime, PreparedArchiveSwitch,
        install_drop_open_runtime, open_dropped_project,
    };
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use yeban_model::container::ProjectArchive;
    use yeban_ui_test_port::render::LivePort;
    use yeban_ui_test_port::{Permission, Size};

    struct FakeOpenRuntime {
        result: Result<(), String>,
    }

    impl OpenProjectRuntime for FakeOpenRuntime {
        fn open_runtime(&self, _ui: &MainWindow, _path: &Path) -> Result<(), String> {
            self.result.clone()
        }

        fn prepare_archive_switch(
            &self,
            _ui: &MainWindow,
            _label: &str,
            _archive: ProjectArchive,
            _project_dir: Option<&Path>,
            _source_path: Option<&Path>,
        ) -> Result<PreparedArchiveSwitch, String> {
            Err("unused in drop-open finalization test".into())
        }

        fn commit_archive_switch(
            &self,
            _ui: &MainWindow,
            _prepared: PreparedArchiveSwitch,
        ) -> Result<CommittedArchiveSwitch, String> {
            Err("unused in drop-open finalization test".into())
        }

        fn finish_archive_switch(
            &self,
            _ui: &MainWindow,
            _committed: CommittedArchiveSwitch,
        ) -> Result<(), String> {
            Err("unused in drop-open finalization test".into())
        }
    }

    fn make_port() -> LivePort<MainWindow> {
        let view = crate::bridge::ViewState::demo();
        let scene = crate::scene::DemoScene::from_view(&view);
        LivePort::new(Size::new(1600, 1000), Permission::Interactive, None, || {
            crate::host::build_main_window(&view, &scene)
        })
        .expect("Tier-1 platform + main window")
    }

    fn drop_paths(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("yeban-tfix2020113-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let settings = dir.join("settings.json");
        let project = dir.join("dragged-demo.yeban");
        std::fs::write(&project, b"fake yeban archive for drop-open test")
            .expect("write dragged project");
        (dir, settings, project)
    }

    #[test]
    fn drop_open_records_recent_closes_chooser_and_failure_is_loud_and_not_recorded() {
        let (dir, settings_path, project) = drop_paths("recent");
        let failed_project = dir.join("broken-demo.yeban");
        std::fs::write(&failed_project, b"fake broken yeban archive")
            .expect("write failing project");

        // SAFETY: this test binary runs this test alone and restores the env var below.
        unsafe { std::env::set_var(crate::settings::SETTINGS_PATH_ENV, &settings_path) };

        let port = make_port();
        let ui = port.ui();

        // 成功：必须走 open_switch_receipt + finish_open_switch 的标准收尾。
        install_drop_open_runtime(Rc::new(FakeOpenRuntime { result: Ok(()) }));
        ui.set_startup_chooser_open(true);
        assert!(
            ui.get_startup_chooser_open(),
            "precondition: chooser is open"
        );
        assert!(
            open_dropped_project(ui, &project),
            "drop open should succeed"
        );
        assert!(
            !ui.get_startup_chooser_open(),
            "成功拖放打开必须关闭启动选择器"
        );
        assert!(!ui.get_toast_is_error(), "成功拖放不应留下错误 toast");
        assert!(
            ui.get_module_status().contains("outcome=ok"),
            "成功拖放应留下标准 open-project 回执: {}",
            ui.get_module_status()
        );
        crate::settings::flush_settings_saves();
        let loaded = crate::settings::load_from(&settings_path);
        assert_eq!(
            loaded.recent_projects.len(),
            1,
            "成功拖放打开必须记入 recent_projects: {loaded:?}"
        );
        assert_eq!(
            std::fs::canonicalize(&loaded.recent_projects[0].path).ok(),
            std::fs::canonicalize(&project).ok(),
            "recent_projects 必须记录拖入的工程路径: {:?}",
            loaded.recent_projects[0].path
        );

        // 失败：响亮报错、不记最近、不关闭启动选择器。
        install_drop_open_runtime(Rc::new(FakeOpenRuntime {
            result: Err("simulated drop open failure".into()),
        }));
        ui.set_startup_chooser_open(true);
        assert!(
            !open_dropped_project(ui, &failed_project),
            "drop open should fail"
        );
        assert!(ui.get_startup_chooser_open(), "失败拖放不得关闭启动选择器");
        assert!(
            ui.get_show_floating_toast() && ui.get_toast_is_error(),
            "失败拖放必须响亮显示错误 toast"
        );
        assert!(
            ui.get_toast_message().contains("打开拖入的工程失败"),
            "错误 toast 应点名打开拖入工程失败: {}",
            ui.get_toast_message()
        );
        assert!(
            ui.get_module_status().contains("outcome=error"),
            "失败拖放应留下标准 open-project 错误回执: {}",
            ui.get_module_status()
        );
        crate::settings::flush_settings_saves();
        let loaded = crate::settings::load_from(&settings_path);
        assert_eq!(
            loaded.recent_projects.len(),
            1,
            "失败拖放不得新增 recent_projects"
        );
        let failed_canonical = std::fs::canonicalize(&failed_project).ok();
        assert!(
            loaded
                .recent_projects
                .iter()
                .all(|entry| std::fs::canonicalize(&entry.path).ok() != failed_canonical),
            "失败路径不得进入 recent_projects"
        );

        // SAFETY: restore env and remove this test's temp files.
        unsafe { std::env::remove_var(crate::settings::SETTINGS_PATH_ENV) };
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// T-FIX-2005342 / T-FIX-2019100：把一个拖入路径落成打开工程或片段（或无理由不静默地拒绝）。
pub fn drop_import_path(ui: &MainWindow, port: &Rc<UndoPort>, path: &std::path::Path) {
    match drop_import_kind(path) {
        DropImportKind::Project => {
            open_dropped_project(ui, path);
        }
        DropImportKind::Audio => {
            import_audio_path(ui, Rc::clone(port), path);
            report_notice(
                ui,
                &format!("已开始后台导入拖入音频：{}", path.display()),
                false,
            );
        }
        DropImportKind::Midi => {
            let source = path.to_path_buf();
            let weak = ui.as_weak();
            let job_id = NEXT_DROP_MIDI_JOB.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PENDING_DROP_MIDI_PORTS.with(|map| {
                map.borrow_mut().insert(job_id, Rc::clone(port));
            });
            ui.set_module_status_progress(0);
            report_notice(
                ui,
                &format!("正在后台解析拖入 MIDI：{}…", source.display()),
                false,
            );
            std::thread::spawn(move || {
                let parsed_res = std::fs::read(&source)
                    .map_err(|error| format!("读取 `{}` 失败: {error}", source.display()))
                    .and_then(|bytes| match yeban_midi::midi::parse_smf(&bytes) {
                        Ok(parsed) => Ok(parsed),
                        Err(yeban_midi::midi::MidiError::NoteLimitExceeded {
                            observed, ..
                        }) => Err(yeban_midi::import::note_limit_refusal(observed)),
                        Err(error) => Err(error.to_string()),
                    });
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let port = PENDING_DROP_MIDI_PORTS.with(|map| map.borrow_mut().remove(&job_id));
                    let Some(port) = port else {
                        ui.set_module_status_progress(-1);
                        return;
                    };
                    match parsed_res {
                        Ok(parsed) => {
                            let options = crate::import_midi::MidiImportOptions::default();
                            match crate::import_midi::import_midi_parsed(
                                &port,
                                &parsed,
                                &options,
                                now_ms(),
                            ) {
                                Ok(report) => {
                                    ui.set_module_status_progress(-1);
                                    refresh_undo_window(&ui, &port, true);
                                    let loss_line = report.losses.loss_summary(report.lyrics);
                                    let mut message = format!(
                                        "已从拖入 MIDI 创建片段：{}（新建 {} 轨 / {} 片段 / {} 音符）",
                                        source.display(),
                                        report.created_tracks,
                                        report.created_clips,
                                        report.notes
                                    );
                                    if !loss_line.is_empty() {
                                        message.push('；');
                                        message.push_str(&loss_line);
                                    }
                                    report_notice(&ui, &message, !loss_line.is_empty());
                                }
                                Err(error) => {
                                    ui.set_module_status_progress(-1);
                                    report_notice(
                                        &ui,
                                        &format!("[MIDI] 拖入导入失败：{error}"),
                                        true,
                                    );
                                }
                            }
                        }
                        Err(error) => {
                            ui.set_module_status_progress(-1);
                            report_notice(&ui, &format!("[MIDI] 拖入导入失败：{error}"), true);
                        }
                    }
                });
            });
        }
        DropImportKind::Unsupported => {
            report_notice(
                ui,
                &unsupported_drop_message(path, current_language()),
                true,
            );
        }
    }
}

/// 拖入内容解析不出路径时的回执：口径与接受面一致（音频 / MIDI / `.yeban` 工程），
/// 九语同步（裁决 5072 / 审计 215 A1）；两处调用共用这一份定义。
#[must_use]
pub fn drop_empty_paths_notice(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang;
        "拖入内容里没有可处理的文件路径（音频 / MIDI / .yeban 工程）";
        "No processable file path in the dropped content (audio / MIDI / .yeban project)";
        "Aucun chemin de fichier traitable dans le contenu déposé (audio / MIDI / projet .yeban)";
        "No hay ninguna ruta de archivo procesable en el contenido soltado (audio / MIDI / proyecto .yeban)";
        "Nenhum caminho de arquivo processável no conteúdo solto (áudio / MIDI / projeto .yeban)";
        "ドロップした内容に処理できるファイルパスがありません（オーディオ / MIDI / .yeban プロジェクト）";
        "끌어다 놓은 내용에 처리할 수 있는 파일 경로가 없습니다(오디오 / MIDI / .yeban 프로젝트)";
        "В перетащенном содержимом нет обрабатываемого пути к файлу (аудио / MIDI / проект .yeban)";
        "Kein verarbeitbarer Dateipfad im abgelegten Inhalt (Audio / MIDI / .yeban-Projekt)"
    )
}

/// T-FIX-2005342 / T-FIX-2019100：`DropArea::dropped` 的宿主落点。Slint 的 `data-transfer`
pub fn wire_drop_import(ui: &MainWindow, port: &Rc<UndoPort>) {
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_drop_files(
        move |data: slint::private_unstable_api::re_exports::DataTransfer| {
            let ui = try_upgrade_ui!(weak);
            let paths: Vec<_> = match data.file_paths() {
                Ok(iter) => iter.collect(),
                Err(_) => {
                    report_notice(&ui, drop_empty_paths_notice(current_language()), true);
                    return;
                }
            };
            if paths.is_empty() {
                report_notice(&ui, drop_empty_paths_notice(current_language()), true);
                return;
            }
            let mut multi_audio_started = false;
            for path in paths {
                if drop_import_kind(path) == DropImportKind::Audio {
                    let active = ACTIVE_AUDIO_IMPORT.with(|slot| slot.borrow().is_some());
                    if active || multi_audio_started {
                        PENDING_DROP_AUDIO_QUEUE
                            .with(|queue| queue.borrow_mut().push_back(path.to_path_buf()));
                        continue;
                    }
                    multi_audio_started = true;
                }
                drop_import_path(&ui, &port, path);
            }
        },
    );
}

/// T-FIX-2005213：素材池双击与导入回执两个动作的接线。
pub fn wire_asset_pool_placement(ui: &MainWindow, port: Rc<UndoPort>) {
    let weak_current = ui.as_weak();
    let port_current = Rc::clone(&port);
    ui.on_module_audio_place_current(move || {
        let ui = upgrade_ui!(weak_current);
        place_imported_audio_clip(&ui, &port_current, AudioPlacementMode::Current);
    });
    let weak_new_track = ui.as_weak();
    let port_new_track = Rc::clone(&port);
    ui.on_module_audio_place_new_track(move || {
        let ui = upgrade_ui!(weak_new_track);
        place_imported_audio_clip(&ui, &port_new_track, AudioPlacementMode::NewTrack);
    });

    let weak_pool = ui.as_weak();
    ui.on_asset_pool_place(move |index| {
        let ui = upgrade_ui!(weak_pool);
        place_asset_pool_clip(&ui, &port, index);
    });
}

/// T-FIX-2002002：问一次对话框后把选中的 WAV 交给 `import_audio_path`。
pub fn wire_import_audio(
    ui: &MainWindow,
    port: Rc<UndoPort>,
    picker: Rc<dyn crate::file_picker::FilePicker>,
) {
    let weak = ui.as_weak();
    let port_import = Rc::clone(&port);
    ui.on_import_audio(move || {
        let ui = upgrade_ui!(weak);
        if cancel_active_audio_import(&ui) {
            return;
        }
        let request = crate::file_picker::PickerRequest::open(
            crate::file_picker::PickerTitle::ImportAudio.text(),
        )
        .with_extensions(
            crate::import_audio::SUPPORTED_AUDIO_IMPORT_EXTENSIONS
                .iter()
                .copied(),
        );
        let path = some_or_return!(picker.choose_open(&request));
        PENDING_DROP_AUDIO_QUEUE.with(|queue| queue.borrow_mut().clear());
        import_audio_path(&ui, Rc::clone(&port_import), &path);
    });
    wire_cleanup_unused_assets(ui, &port);
    wire_asset_pool_placement(ui, port);
}

/// 未引用资产读数标签（2016847）：`未引用 N 项 · X 字节`（无则明示）。
/// 未引用资产计数的**事实**（数量 / 字节数）；渲染时按当前语言查表。
fn render_unreferenced_assets_label_in(lang: Language, count: usize, total: u64) -> String {
    if count == 0 {
        crate::i18n::tr_in(lang, "未引用资产 0 项")
    } else {
        crate::i18n::trf_in(
            lang,
            "未引用 {} 项 · {} 字节",
            &[count.to_string(), total.to_string()],
        )
    }
}

thread_local! {
    /// 素材池面板未引用计数最近一次的事实（数量, 总字节）。
    static UNREFERENCED_ASSETS_FACT: std::cell::Cell<Option<(usize, u64)>> =
        const { std::cell::Cell::new(None) };
}

fn refresh_unreferenced_assets_label(ui: &MainWindow, port: &UndoPort) {
    let items = port.unreferenced_assets();
    let total: u64 = items.iter().map(|item| item.bytes).sum();
    UNREFERENCED_ASSETS_FACT.with(|slot| slot.set(Some((items.len(), total))));
    ui.set_unreferenced_assets_label(
        render_unreferenced_assets_label_in(current_language(), items.len(), total).into(),
    );
}

/// 语言切换时按新语言重渲染素材池面板的未引用计数。
pub(super) fn refresh_unreferenced_assets_language(ui: &MainWindow) {
    UNREFERENCED_ASSETS_FACT.with(|slot| {
        if let Some((count, total)) = slot.get() {
            ui.set_unreferenced_assets_label(
                render_unreferenced_assets_label_in(current_language(), count, total).into(),
            );
        }
    });
}

/// 清理未引用资产（2016847）：第一次点击只刷新清单并进入确认态，
/// 第二次点击（确认清理）才提交删除；无未引用资产时响亮说明。
fn wire_cleanup_unused_assets(ui: &MainWindow, port: &Rc<UndoPort>) {
    refresh_unreferenced_assets_label(ui, port);
    let weak = ui.as_weak();
    let port = Rc::clone(port);
    ui.on_cleanup_unused_assets(move || {
        let ui = upgrade_ui!(weak);
        let items = port.unreferenced_assets();
        refresh_unreferenced_assets_label(&ui, &port);
        if items.is_empty() {
            ui.set_cleanup_confirm_pending(false);
            report_notice(&ui, &crate::tr!("没有未引用资产，无需清理"), false);
            return;
        }
        if !ui.get_cleanup_confirm_pending() {
            ui.set_cleanup_confirm_pending(true);
            let total: u64 = items.iter().map(|item| item.bytes).sum();
            let names: Vec<String> = items
                .iter()
                .map(|item| {
                    let name = item.name.clone().unwrap_or_else(|| crate::tr!("(无索引)"));
                    crate::trf!("{} ({} 字节)", name, item.bytes)
                })
                .collect();
            report_notice(
                &ui,
                &crate::trf!(
                    "将删除 {} 项未引用资产（共 {} 字节）：{}。再点「确认清理」执行，撤销可恢复。",
                    items.len(),
                    total,
                    names.join("、")
                ),
                false,
            );
            return;
        }
        ui.set_cleanup_confirm_pending(false);
        match port.cleanup_unused_assets(now_ms()) {
            Ok(removed) => {
                let total: u64 = removed.iter().map(|item| item.bytes).sum();
                report_notice(
                    &ui,
                    &crate::trf!(
                        "已清理 {} 项未引用资产（{} 字节）；保存后不再写出，撤销可恢复。",
                        removed.len(),
                        total
                    ),
                    false,
                );
            }
            Err(refusal) => {
                report_notice(&ui, &crate::trf!("清理未引用资产失败：{}", refusal), true);
            }
        }
        refresh_unreferenced_assets_label(&ui, &port);
    });
}

/// 「先保存」读到的**保存入口结局**。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveEntrySignal {
    /// 本次「先保存」还没有调用保存回调（⇒ 入口未接线）。
    NotInvoked,
    /// 回调已进入，但还没有登记结局（⇒ 有分支没有说明结果，必须响亮）。
    Started,
    Saved,
    Cancelled,
    Failed,
}

pub(super) type PostSaveCallback = Box<dyn FnOnce(&MainWindow, SaveEntrySignal)>;

thread_local! {
    /// GUI 保存回调的结局只在装配它的那个线程上被读写（与 Slint 属性同一条线程约束）。
    pub(super) static LAST_SAVE_ENTRY: Cell<SaveEntrySignal> =
        const { Cell::new(SaveEntrySignal::NotInvoked) };
    /// 「先保存再打开/新建/模板/退出」挂载的一次性续跑回调：
    /// 异步保存真正落盘（或同步取消/失败）时触发，避免异步线程尚未完成就误判失败。
    pub(super) static PENDING_POST_SAVE: RefCell<Option<PostSaveCallback>> = const { RefCell::new(None) };
}

pub(super) static SAVE_WORKER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> =
    std::sync::Mutex::new(None);

pub(super) fn mark_save_entry(signal: SaveEntrySignal) {
    LAST_SAVE_ENTRY.with(|slot| slot.set(signal));
}

pub(super) fn register_post_save(cb: impl FnOnce(&MainWindow, SaveEntrySignal) + 'static) {
    PENDING_POST_SAVE.with(|slot| *slot.borrow_mut() = Some(Box::new(cb)));
}

pub(super) fn finish_save_entry(ui: &MainWindow, signal: SaveEntrySignal) {
    mark_save_entry(signal);
    let cb = PENDING_POST_SAVE.with(|slot| slot.borrow_mut().take());
    if let Some(cb) = cb {
        cb(ui, signal);
    }
    // T-FIX-2020617：若窗口关闭正等待后台保存收尾，此处按最新 dirty 续跑关闭判定。
    super::aether_help::notify_close_busy_finished(ui);
}

pub(super) fn take_previous_save_worker() -> Option<std::thread::JoinHandle<()>> {
    SAVE_WORKER.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub(super) fn record_save_worker(handle: std::thread::JoinHandle<()>) {
    let prev = SAVE_WORKER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(handle);
    if let Some(prev) = prev {
        std::thread::spawn(move || {
            let _ = prev.join();
        });
    }
}

/// 窗口关闭或退出前等待正在后台落盘的保存线程完成，避免截断正在写入的工程文件。
pub(super) fn wait_for_in_flight_save() {
    let handle = SAVE_WORKER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}

pub(super) fn reset_save_entry() {
    mark_save_entry(SaveEntrySignal::NotInvoked);
}

pub(super) fn take_save_entry() -> SaveEntrySignal {
    LAST_SAVE_ENTRY.with(|slot| slot.replace(SaveEntrySignal::NotInvoked))
}

/// [`save_first_through_the_existing_entry`] 的三态结局。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SaveFirstOutcome {
    Saved,
    Cancelled,
    Failed(String),
}

/// 「打开之前先保存」——**复用**已有的保存入口（`save-project` 回调 / [`wire_save`]）。
pub(super) fn save_first_through_the_existing_entry(ui: &MainWindow) -> SaveFirstOutcome {
    ui.set_save_succeeded(false);
    ui.set_save_status(SharedString::new());
    reset_save_entry();
    ui.invoke_save_project();
    match take_save_entry() {
        SaveEntrySignal::Saved if ui.get_save_succeeded() => SaveFirstOutcome::Saved,
        SaveEntrySignal::Saved => SaveFirstOutcome::Failed(
            "保存入口报告已落盘，但界面没有给出成功读数 ⇒ 拒绝换工程（当前工程一位没动）"
                .to_owned(),
        ),
        SaveEntrySignal::Cancelled => SaveFirstOutcome::Cancelled,
        SaveEntrySignal::Failed => {
            let status = ui.get_save_status().to_string();
            SaveFirstOutcome::Failed(if status.is_empty() {
                "保存入口报告失败但没有写出原因 ⇒ 拒绝换工程（当前工程一位没动）".to_owned()
            } else {
                format!("{status} ⇒ 拒绝换工程（当前工程一位没动）")
            })
        }
        SaveEntrySignal::NotInvoked => SaveFirstOutcome::Failed(
            "先保存当前工程**没有落盘**：本装配的保存入口未接线 ⇒ 拒绝换工程（当前工程一位没动）"
                .to_owned(),
        ),
        SaveEntrySignal::Started => SaveFirstOutcome::Failed(
            "保存入口返回时没有登记结局（有分支没有说明结果）⇒ 拒绝换工程（当前工程一位没动）"
                .to_owned(),
        ),
    }
}

/// **模块入口的目标路径／参数** —— `host::wire_module_actions` 的唯一装配输入。
#[derive(Clone, Debug, PartialEq)]
pub struct ModulePaths {
    /// `导出 WAV` 的落盘路径。
    pub export_wav: std::path::PathBuf,
    /// ⭐ `导出 MIDI` 的落盘路径（`SMF 1`；与 CLI 的 `--export-midi` 同一条落盘实现）。
    pub export_midi: std::path::PathBuf,
    /// ⭐ T-FIX-1029：`导出 Ableton Live Set` 的落盘路径（实验特性 `.als`）。
    pub export_als: std::path::PathBuf,
    /// ⭐ T-FIX-1029：`导出 Logic Pro 工程` 的目标**目录**（实验特性 `.logicx`）；
    pub export_logic: std::path::PathBuf,
    /// `导入 MIDI` 的来源文件。
    pub import_midi: std::path::PathBuf,
    /// `导入 MusicXML` 的来源文件。
    pub import_musicxml: std::path::PathBuf,
    /// `装载 SFZ` 的来源文件。
    pub load_sfz: std::path::PathBuf,
    /// `录音` 的落盘路径。
    pub record_wav: std::path::PathBuf,
    /// `录音` 的秒数（`record_wav::RecordOptions::seconds`）。
    pub record_seconds: f32,
    /// ⭐ `硬件 MIDI 输入` 的目标端口（`midi_in::capture_messages` 的第一个参数）。
    pub midi_in_port: String,
    /// ⭐ `硬件 MIDI 输入` 的采集时长（秒；`midi_in::capture_messages` 的第二个参数）。
    pub midi_in_seconds: f32,
}

impl Default for ModulePaths {
    fn default() -> Self {
        Self {
            export_wav: std::path::PathBuf::from("ui-export.wav"),
            export_midi: std::path::PathBuf::from("ui-export.mid"),
            export_als: std::path::PathBuf::from("ui-export.als"),
            export_logic: std::path::PathBuf::from("ui-export.logicx"),
            import_midi: std::path::PathBuf::from("ui-import.mid"),
            import_musicxml: std::path::PathBuf::from("ui-import.musicxml"),
            load_sfz: std::path::PathBuf::from("ui-instrument.sfz"),
            record_wav: std::path::PathBuf::from("ui-record.wav"),
            record_seconds: 8.0,
            midi_in_port: "0".to_owned(),
            midi_in_seconds: crate::midi_in::MIDI_IN_DEFAULT_SECONDS,
        }
    }
}

/// 用户文档目录（`dirs::document_dir` 的口径，不引新依赖：三个平台各几行 env
pub(super) fn document_dir() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE").map(|home| std::path::PathBuf::from(home).join("Documents"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join("Documents"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_DOCUMENTS_DIR")
            && !dir.is_empty()
        {
            return Some(std::path::PathBuf::from(dir));
        }
        std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join("Documents"))
    }
}

/// GUI 模块入口的无工程缺省根：文档目录下的 `Yeban` 子目录。
pub(super) fn yeban_documents_dir() -> Option<std::path::PathBuf> {
    document_dir().map(|dir| dir.join("Yeban"))
}

/// 缺省绝对路径的父目录（文档目录 `Yeban/`）不存在时建出来 —— **只**对缺省
pub fn ensure_default_parent_dir(target: &std::path::Path) {
    if let Some(parent) = target.parent()
        && Some(parent) == yeban_documents_dir().as_deref()
    {
        let _ = std::fs::create_dir_all(parent);
    }
}

/// ⭐ T-FIX-919：把 Windows `canonicalize` 产生的扩展长度前缀从**用户可见路径**
#[must_use]
pub fn user_visible_path(path: &std::path::Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        (!rest.is_empty()).then(|| format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        let is_drive = bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/');
        is_drive.then(|| rest.to_owned())
    } else {
        None
    };
    match stripped {
        Some(visible)
            if crate::path_normalize::path_utf16_units(std::path::Path::new(&visible))
                < crate::path_normalize::LEGACY_MAX_PATH =>
        {
            std::path::PathBuf::from(visible)
        }
        _ => path.to_path_buf(),
    }
}

/// T-FIX-2019868：导出路径栏当前填值是否应按当前工程重算默认——上次
/// 播种的默认（`auto`，仿时长格 `export-wav-seconds-auto`）、空填、旧版
/// 裸名都重算；用户手改/浏览选定的路径（`auto=false` 且非空）原样保留，
/// 绝不覆盖。清空路径栏等于交回默认。
#[must_use]
pub(super) fn export_wav_seed_refresh(current: &str, auto: bool) -> bool {
    let trimmed = current.trim();
    auto || trimmed.is_empty() || is_legacy_export_wav_default(std::path::Path::new(trimmed))
}

/// ⭐ T-FIX-919：导出 WAV 弹窗打开时播默认路径/归一化已填路径。
/// T-FIX-2019868：播种默认同会话内跟随当前工程——另存为/重命名后重开
/// 对话框按当前目录+title 重算，不再停在上一个工程的播种值。
pub fn seed_export_wav_path(ui: &MainWindow, default: &std::path::Path) {
    let current_path = ui.get_export_wav_path().to_string();
    if export_wav_seed_refresh(&current_path, ui.get_export_wav_path_auto()) {
        let visible = user_visible_path(default);
        ui.set_export_wav_path(visible.to_string_lossy().to_string().into());
        ui.set_export_wav_path_auto(true);
    } else {
        let trimmed = current_path.trim();
        let visible = user_visible_path(std::path::Path::new(trimmed));
        if visible.to_string_lossy() != trimmed {
            ui.set_export_wav_path(visible.to_string_lossy().to_string().into());
        }
    }
}

/// 旧版 `ModulePaths::default().export_wav` 的裸相对名；只用于升级时播种。
pub(super) fn is_legacy_export_wav_default(path: &std::path::Path) -> bool {
    path.file_name() == Some(std::ffi::OsStr::new("ui-export.wav"))
        && path
            .parent()
            .is_none_or(|parent| parent.as_os_str().is_empty())
}

impl ModulePaths {
    /// 从环境变量读覆盖值；未设的项用 [`ModulePaths::default`]。
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_env_for_project(None)
    }

    /// 与 [`from_env`](Self::from_env) 相同，但 `export_wav` 与 `export_midi`
    #[must_use]
    pub fn from_env_for_project(project_dir: Option<&std::path::Path>) -> Self {
        let defaults = Self::default();
        let read = |name: &str| {
            std::env::var(name)
                .ok()
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
        };
        let seconds_from = |name: &str, fallback: f32| {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| value.is_finite() && *value > 0.0)
                .unwrap_or(fallback)
        };
        let record_seconds = seconds_from("YEBAN_UI_RECORD_SECONDS", defaults.record_seconds);
        let midi_in_seconds = seconds_from("YEBAN_UI_MIDI_IN_SECONDS", defaults.midi_in_seconds);
        let tiered_absolute =
            |env_name: &str, file_name: &str, default: std::path::PathBuf| match read(env_name) {
                Some(path) => path,
                None => match project_dir {
                    Some(dir) => {
                        let base = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
                        base.join(file_name)
                    }
                    None => yeban_documents_dir()
                        .map(|dir| dir.join(file_name))
                        .unwrap_or(default),
                },
            };
        let export_wav = tiered_absolute(
            "YEBAN_UI_EXPORT_WAV_PATH",
            "ui-export.wav",
            defaults.export_wav,
        );
        let export_midi = tiered_absolute(
            "YEBAN_UI_EXPORT_MIDI_PATH",
            "ui-export.mid",
            defaults.export_midi,
        );
        let export_als = tiered_absolute(
            "YEBAN_UI_EXPORT_ALS_PATH",
            "ui-export.als",
            defaults.export_als,
        );
        let export_logic = tiered_absolute(
            "YEBAN_UI_EXPORT_LOGIC_DIR",
            "ui-export.logicx",
            defaults.export_logic,
        );
        Self {
            export_wav,
            export_midi,
            export_als,
            export_logic,
            import_midi: tiered_absolute(
                "YEBAN_UI_IMPORT_MIDI_PATH",
                "ui-import.mid",
                defaults.import_midi,
            ),
            import_musicxml: tiered_absolute(
                "YEBAN_UI_IMPORT_MUSICXML_PATH",
                "ui-import.musicxml",
                defaults.import_musicxml,
            ),
            load_sfz: tiered_absolute(
                "YEBAN_UI_LOAD_SFZ_PATH",
                "ui-instrument.sfz",
                defaults.load_sfz,
            ),
            record_wav: tiered_absolute(
                "YEBAN_UI_RECORD_WAV_PATH",
                "ui-record.wav",
                defaults.record_wav,
            ),
            record_seconds,
            midi_in_port: std::env::var("YEBAN_UI_MIDI_IN_PORT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(defaults.midi_in_port),
            midi_in_seconds,
        }
    }
}

/// 工程**可闻末端**的秒数（向上取整到毫秒）——「导出 WAV」时长格的缺省播种值。
#[must_use]
pub(super) fn audible_end_seconds(port: Option<&Rc<UndoPort>>, _ui: &MainWindow) -> Option<f64> {
    port?.with_project(|project| {
        export_default_end_seconds(project)
            .or_else(|| crate::export_wav::project_audible_end_seconds(project))
    })?
}

/// 导出对话框选项解析出的覆盖参数（`None` = 用后端缺省）。
pub(super) type WavExportOverrides = (
    Option<yeban_model::project::SampleRate>,
    Option<yeban_render::dither::BitDepth>,
    Option<f32>,
    Option<usize>,
);

/// 把 WAV 导出对话框的选项解析成
pub fn export_format_requires_bw64(format: &str, adm_dir: Option<&str>) -> Result<bool, String> {
    let has_adm = adm_dir.is_some_and(|dir| !dir.trim().is_empty());
    match format.trim().to_ascii_lowercase().as_str() {
        "wav" if has_adm => Err(crate::tr!(
            "WAV 格式不能同时指定 ADM 数据目录；请切换到 BW64 或清空目录"
        )),
        "wav" => Ok(false),
        "bw64" if !has_adm => Err(crate::tr!(
            "BW64 需要 ADM 数据目录（axml/bxml/sxml/chna）；请先选择目录或切回 WAV"
        )),
        "bw64" => Ok(true),
        "flac" | "mp3" | "ogg" if has_adm => Err(crate::tr!(
            "该格式不能同时指定 ADM 数据目录；请切换到 BW64 或清空目录"
        )),
        "flac" | "mp3" | "ogg" => Ok(false),
        other => Err(crate::trf!(
            "未知导出格式 {}；只接受 wav、bw64、flac、mp3 或 ogg",
            other
        )),
    }
}

pub(super) fn parse_wav_export_options(ui: &MainWindow) -> Result<WavExportOverrides, String> {
    let sample_rate_text = ui.get_export_wav_sample_rate();
    let sample_rate_text = sample_rate_text.trim();
    let sample_rate =
        if sample_rate_text.is_empty() || sample_rate_text.eq_ignore_ascii_case("auto") {
            None
        } else {
            let hz: u32 = sample_rate_text
                .parse()
                .map_err(|_| crate::trf!("采样率必须是整数 Hz 或 auto：{}", sample_rate_text))?;
            let rate = yeban_model::project::SampleRate::from_hz(hz).map_err(|_| {
                crate::trf!(
                    "采样率 {} Hz 不被接受；可选 44100、48000、88200、96000 或 192000 Hz",
                    hz
                )
            })?;
            Some(rate)
        };

    let bit_depth_text = ui.get_export_wav_bit_depth();
    let bit_depth_text = bit_depth_text.trim();
    let bit_depth = if bit_depth_text.is_empty() {
        None
    } else {
        match crate::export_wav::parse_wav_bit_depth_token(bit_depth_text) {
            Some(depth) => Some(depth),
            None => {
                return Err(crate::trf!(
                    "位深只接受 {}：{}（32 位只有浮点一种容器，写 32f，32 是歧义的）",
                    crate::export_wav::WAV_BIT_DEPTH_CHOICES,
                    bit_depth_text
                ));
            }
        }
    };

    let seconds_text = ui.get_export_wav_seconds();
    let seconds_text = seconds_text.trim();
    let seconds = if seconds_text.is_empty() {
        None
    } else {
        let value: f32 = seconds_text
            .parse()
            .map_err(|_| crate::trf!("时长必须是正数秒：{}", seconds_text))?;
        if !value.is_finite() || value <= 0.0 {
            return Err(crate::trf!("时长必须是有限正数秒：{}", seconds_text));
        }
        Some(value)
    };

    let channels = parse_wav_export_channels_text(ui.get_export_wav_channels().as_str())?;

    Ok((sample_rate, bit_depth, seconds, channels))
}

/// 声道选项文本 → 声道数：只接受闭合集 `1`（单声道）/ `2`（立体声）。
pub(super) fn parse_wav_export_channels_text(text: &str) -> Result<Option<usize>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text {
        "1" => Ok(Some(1)),
        "2" => Ok(Some(2)),
        _ => Err(crate::trf!(
            "声道只接受 1 / 2：{}（1 = 单声道，2 = 立体声）",
            text
        )),
    }
}

/// 工程 `audio_config.bit_depth`（模型枚举）→ 对话框位深文本。
#[must_use]
pub fn wav_bit_depth_token(bit_depth: yeban_model::project::BitDepth) -> &'static str {
    match bit_depth {
        yeban_model::project::BitDepth::Int16 => "16",
        yeban_model::project::BitDepth::Int24 => "24",
        yeban_model::project::BitDepth::Float32 => "32f",
    }
}

/// 工程名 → 默认导出文件名（`T-FIX-2006155`）。
#[must_use]
pub fn default_export_wav_file_name(title: &str) -> String {
    default_export_wav_file_name_in(current_language(), title)
}

/// 同上，显式语言（T-FIX-2020576）：内置演示的品牌 title「夜半 Yeban」
/// 是 UI 文案而非用户内容，非中文界面默认文件名随语言（词表「夜半 Yeban」
/// → Yeban）；用户工程名原样保留，不翻译。
#[must_use]
pub fn default_export_wav_file_name_in(lang: crate::cli::Language, title: &str) -> String {
    let localized;
    let title = if title.trim() == "夜半 Yeban" {
        localized = crate::i18n::tr_in(lang, "夜半 Yeban");
        localized.as_str()
    } else {
        title
    };
    let sanitized: String = title
        .chars()
        .map(|ch| {
            if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control()
            {
                '-'
            } else {
                ch
            }
        })
        .collect();
    let stem = sanitized.trim().trim_end_matches(['.', ' ']);
    if stem.is_empty() {
        return "ui-export.wav".to_owned();
    }
    // T-FIX-2019491（审计 246 D3）：截断后再剥一次尾部 `.`/空格——
    // 第 100 个字符恰为空格/点时，文件名不得以空格/点结尾。
    let stem: String = stem.chars().take(100).collect();
    let stem = stem.trim_end_matches(['.', ' ']);
    if stem.is_empty() {
        return "ui-export.wav".to_owned();
    }
    format!("{stem}.wav")
}

/// 缺省导出目标（`ModulePaths::export_wav`）→ 按工程名派生文件名的目标。
#[must_use]
pub fn export_wav_default_target(
    default: &std::path::Path,
    title: Option<&str>,
) -> std::path::PathBuf {
    if default
        .file_name()
        .is_none_or(|name| name != "ui-export.wav")
    {
        return default.to_path_buf();
    }
    let title = some_or_return!(title, default.to_path_buf());
    let file_name = default_export_wav_file_name(title);
    if file_name == "ui-export.wav" {
        return default.to_path_buf();
    }
    default.with_file_name(file_name)
}

/// T-FIX-2019863：导出缺省目标跟随**当前**工程——默认目录取当前工程
/// 落点所在目录，默认名取当前 title（另存为后 title 已同步为新 stem）。
/// `paths.export_wav` 在装配/换工程时钉住、另存为不更新，旧口径会把
/// 默认目标留在上一个工程目录；env 覆盖（`YEBAN_UI_EXPORT_WAV_PATH`）
/// 与非缺省名（用户/装配指定）一律原样保留，不抢用户指定。
#[must_use]
pub fn export_wav_default_target_for_current(
    base: &std::path::Path,
    title: Option<&str>,
    current_target: Option<&std::path::Path>,
    env_override: bool,
) -> std::path::PathBuf {
    let rebased;
    let base = if !env_override
        && base.file_name().is_some_and(|name| name == "ui-export.wav")
        && let Some(dir) = current_target
            .and_then(|target| target.parent())
            .filter(|dir| !dir.as_os_str().is_empty())
    {
        rebased = dir.join("ui-export.wav");
        &rebased
    } else {
        base
    };
    export_wav_default_target(base, title)
}

/// 导出范围六选一（与 `export_wav_range_mode` 的字符串一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ExportRangeMode {
    Full,
    Cycle,
    Selection,
    Custom,
    Section,
    Cue,
}

impl ExportRangeMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Cycle => "cycle",
            Self::Selection => "selection",
            Self::Custom => "custom",
            Self::Section => "section",
            Self::Cue => "cue",
        }
    }

    /// 按界面语言取范围标签（T-FIX-2017660）：中文 msgid 走词表，
    /// 八语译文与导出弹窗三格按钮同源（.po 既有条目），不硬编码中文。
    pub(super) fn label_in(self, lang: crate::cli::Language) -> String {
        match self {
            Self::Full => crate::i18n::tr_in(lang, "全曲"),
            Self::Cycle => crate::i18n::tr_in(lang, "循环"),
            Self::Selection => crate::i18n::tr_in(lang, "选中片段"),
            Self::Custom => crate::i18n::tr_in(lang, "自定义起止"),
            Self::Section => crate::i18n::tr_in(lang, "章节区段"),
            Self::Cue => crate::l9!(lang => "Cue 区间"; "Cue range"; "Plage de cue"; "Rango de cue"; "Intervalo de cue"; "キュー範囲"; "큐 구간"; "Диапазон cue"; "Cue-Bereich").to_string(),
        }
    }

    pub(super) fn from_text(text: &str) -> Option<Self> {
        match text {
            "full" => Some(Self::Full),
            "cycle" => Some(Self::Cycle),
            "selection" => Some(Self::Selection),
            "custom" => Some(Self::Custom),
            "section" => Some(Self::Section),
            "cue" => Some(Self::Cue),
            _ => None,
        }
    }
}

/// T-FIX-2020947：placement cue 导出区间的引用与越界披露事实。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ExportRangeCueRef {
    pub(super) placement_id: String,
    pub(super) number: String,
    pub(super) name: String,
    pub(super) title: String,
    pub(super) track: String,
    pub(super) standby: bool,
    pub(super) total: usize,
    pub(super) covered: usize,
    /// 区间未完整覆盖的其他 placement cue（按起点/标题排序，含编号与名称）。
    pub(super) outside: Vec<String>,
}

impl ExportRangeCueRef {
    /// 指定语言下的 cue 引用 + 覆盖/区间外披露；稳定 ASCII 实体 token 供回执/测试核对。
    #[must_use]
    pub(super) fn label_in(&self, lang: Language) -> String {
        let number = if self.number.is_empty() {
            "?".to_owned()
        } else {
            self.number.clone()
        };
        let title = if self.title.is_empty() {
            "?".to_owned()
        } else {
            self.title.clone()
        };
        let mut label = format!(
            "Cue {title} · number={number} · name={} · placement={} · track={} · standby={} · {}",
            self.name,
            self.placement_id,
            self.track,
            self.standby,
            crate::l9!(lang;
                format!("覆盖 {}/{} 条 placement cue", self.covered, self.total);
                format!("covers {}/{} placement cues", self.covered, self.total);
                format!("couvre {}/{} cues de placement", self.covered, self.total);
                format!("cubre {}/{} cues de colocación", self.covered, self.total);
                format!("cobre {}/{} cues de posicionamento", self.covered, self.total);
                format!("{}/{} 件のプレースメントキューをカバー", self.covered, self.total);
                format!("배치 큐 {}/{}개 포함", self.covered, self.total);
                format!("охватывает {}/{} placement cue", self.covered, self.total);
                format!("deckt {}/{} Placement-Cues ab", self.covered, self.total))
        );
        if !self.outside.is_empty() {
            let outside = self.outside.join("、");
            let count = self.outside.len();
            label = format!(
                "{label} · {}",
                crate::l9!(lang;
                    format!("区间外 {count} 条：{outside}");
                    format!("{count} outside range: {outside}");
                    format!("{count} hors plage : {outside}");
                    format!("{count} fuera del rango: {outside}");
                    format!("{count} fora do intervalo: {outside}");
                    format!("範囲外 {count} 件：{outside}");
                    format!("구간 밖 {count}개: {outside}");
                    format!("вне диапазона {count}: {outside}");
                    format!("{count} außerhalb des Bereichs: {outside}"))
            );
        }
        label
    }
}

/// 一次导出范围的**解析结果**：起点 / 帧数 / 段落事实，全部来自既有的 tick 事实源。
/// T-FIX-2020587：标签不再在解析时按当时语言冻结，改由 [`Self::label_in`] 在渲染时
/// 按当前语言查表——导出中/完成后切换语言，范围标签随之重渲染。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ExportRangeSelection {
    pub(super) mode: ExportRangeMode,
    pub(super) start_frame: u64,
    pub(super) frames: u64,
    pub(super) start_seconds: f64,
    pub(super) duration_seconds: f64,
    /// 章节范围的章节名（`章节区段 · 主歌`）；其余范围 None。
    pub(super) section: Option<String>,
    /// 模型钳制范围时的提示（追加「；警告：…」）；无则 None。
    pub(super) clamp_hint: Option<String>,
    /// T-FIX-2020755：「选中片段」范围实际命中的摆放个数；其余范围 None。
    /// 多选时范围是并集跨度（含片段间未选内容），标签必须如实披露。
    pub(super) selection_count: Option<usize>,
    /// T-FIX-2020947：`Cue` 范围引用的 placement cue 与区间外披露；其余范围 None。
    pub(super) cue: Option<Box<ExportRangeCueRef>>,
}

/// 范围秒数读数：毫秒整值保持三位小数；亚毫秒边界（如 2900 帧 =
/// 0.060417 秒）给出六位小数，绝不把实际帧数标称成整毫秒
/// （ISS-MYCGFNKX-FD0013：2900 帧曾标称 60ms）。
pub(super) fn format_range_seconds(seconds: f64) -> String {
    let millis = (seconds * 1000.0).round() / 1000.0;
    if (millis - seconds).abs() < 1e-9 {
        format!("{seconds:.3}")
    } else {
        let text = format!("{seconds:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

impl ExportRangeSelection {
    /// 指定语言下的范围标签（`{模式} [· 章节名] {起}–{止} 秒（{时长} 秒）[；警告：…]`）。
    #[must_use]
    pub(super) fn label_in(&self, lang: crate::cli::Language) -> String {
        let prefix = match (&self.cue, &self.section) {
            (Some(cue), _) => format!("{} · {}", self.mode.label_in(lang), cue.label_in(lang)),
            (None, Some(name)) => format!("{} · {name}", self.mode.label_in(lang)),
            (None, None) => self.mode.label_in(lang),
        };
        let mut label = crate::i18n::trf_in(
            lang,
            "{} {}–{} 秒（{} 秒）",
            &[
                prefix,
                format_range_seconds(self.start_seconds),
                format_range_seconds(self.start_seconds + self.duration_seconds),
                format_range_seconds(self.duration_seconds),
            ],
        );
        if let Some(hint) = &self.clamp_hint {
            label = crate::i18n::trf_in(lang, "{}；警告：{}", &[label, hint.clone()]);
        }
        // T-FIX-2020755：多选片段的导出范围是并集跨度，片段之间的未选
        // 内容也在产物里；只报「选中片段 起–止」会误导为只导出所选片段。
        if self.mode == ExportRangeMode::Selection
            && let Some(count) = self.selection_count.filter(|count| *count > 1)
        {
            let multi = crate::l9!(lang;
                format!("多选 {count} 个片段（并集跨度，含片段间未选内容）");
                format!("{count} clips selected (union span, includes unselected content between clips)");
                format!("{count} clips sélectionnés (plage d'union, inclut le contenu non sélectionné entre les clips)");
                format!("{count} clips seleccionados (rango de unión, incluye contenido no seleccionado entre clips)");
                format!("{count} clipes selecionados (intervalo de união, inclui conteúdo não selecionado entre clipes)");
                format!("{count} クリップ選択中（和集合の範囲、クリップ間の未選択内容を含む）");
                format!("{count}개 클립 선택됨(합집합 구간, 클립 사이 미선택 내용 포함)");
                format!("выбрано клипов: {count} (диапазон-объединение, включает невыбранное содержимое между клипами)");
                format!("{count} Clips ausgewählt (Vereinigungsbereich, enthält nicht ausgewählte Inhalte zwischen den Clips)"));
            label = format!("{label} · {multi}");
        }
        if self.mode != ExportRangeMode::Full {
            // T-FIX-2020660：显式区间样本精确导出，末端不施加 5 ms 尾帧淡出；
            // 读数与结果行同源披露，不再静默改写区间末端样本。
            let exact = crate::l9!(lang => "区间样本精确导出（无尾部淡出）"; "sample-exact range export (no tail fade)"; "export de plage exact à l'échantillon (sans fondu de fin)"; "exportación de rango exacta por muestra (sin fundido final)"; "exportação de intervalo exata por amostra (sem fade final)"; "区間サンプル正確書き出し（末尾フェードなし）"; "구간 샘플 정확 내보내기(끝 페이드 없음)"; "точный по сэмплам экспорт диапазона (без затухания в конце)"; "samplegenauer Bereichs-Export (kein End-Fade)");
            label = format!("{label} · {exact}");
        }
        label
    }
}

/// 当前走带栏的循环区间（只要 `start < end` 有效即供导出范围选用，不强制当前处于循环播放开关态）。
pub(super) fn cycle_tick_span(ui: &MainWindow) -> Option<(u64, u64)> {
    let start = u64::try_from(ui.get_cycle_start_ticks()).ok()?;
    let end = u64::try_from(ui.get_cycle_end_ticks()).ok()?;
    (end > start).then_some((start, end))
}

/// 当前选中片段的 tick 并集：直接从 `project.tracks` 的摆放表 O(tracks + clips) 求并集，
/// 避免为了算几个选中剪辑的起止 tick 而全量构造 `ViewState::from_project`（含十万音符投影）。
pub(super) fn selection_tick_span(ui: &MainWindow, project: &YebanProjectV1) -> Option<(u64, u64)> {
    selection_span_count(ui, project).map(|(span, _count)| span)
}

/// T-FIX-2020755：同 [`selection_tick_span`]，并报实际命中的摆放个数，
/// 供导出标签与状态栏如实披露多选（选集里已失效的 id 不计数）。
pub(super) fn selection_span_count(
    ui: &MainWindow,
    project: &YebanProjectV1,
) -> Option<((u64, u64), usize)> {
    let ids = selected_clip_ulids_or_primary(ui);
    if ids.is_empty() {
        return None;
    }
    let wanted: std::collections::BTreeSet<yeban_model::EntityId> = ids
        .iter()
        .filter_map(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .collect();
    if wanted.is_empty() {
        return None;
    }
    let mut span: Option<(u64, u64)> = None;
    let mut count: usize = 0;
    for id in project.display_track_ids() {
        let Some(track) = project.tracks.get(&id) else {
            continue;
        };
        for placement in track.clips.values() {
            if !wanted.contains(&placement.id) {
                continue;
            }
            let end_tick = placement.start_tick.checked_add(placement.duration_ticks)?;
            count += 1;
            span = Some(match span {
                None => (placement.start_tick, end_tick),
                Some((start, end)) => (start.min(placement.start_tick), end.max(end_tick)),
            });
        }
    }
    span.map(|span| (span, count))
}

/// 全工程自然时长帧数（与全曲导出同一口径：可闻尾 + 自动导出尾）。
pub(super) fn export_full_frames(project: &YebanProjectV1, sample_rate_hz: u32) -> u64 {
    crate::export_wav::project_audible_end_seconds(project).map_or(0, |seconds| {
        (seconds * f64::from(sample_rate_hz)).round() as u64
    })
}

/// 工程 `exportEnd` 配置解析计划（`None` = 未配置，沿用自然末端）。
pub(super) fn export_end_plan_for_gui(
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> Option<yeban_model::ExportEndPlan> {
    project.resolve_export_end_plan(sample_rate_hz, export_full_frames(project, sample_rate_hz))
}

/// Whole / Custom 留空终点的生效帧数（配置了 `exportEnd` 时以它为准）。
pub(super) fn export_default_end_frames(
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> Option<u64> {
    export_end_plan_for_gui(project, sample_rate_hz).map(|plan| plan.frames)
}

/// 同上，按工程采样率换算的秒数（用于播种时长格与范围读数）。
pub(super) fn export_default_end_seconds(project: &YebanProjectV1) -> Option<f64> {
    let hz = project.sample_rate().hz();
    let frames = export_default_end_frames(project, hz)?;
    let seconds = frames as f64 / f64::from(hz);
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// 工程 `exportEnd` 生效时的可见披露（截断 / 标记回退 / 最小帧抬高）。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ExportEndNotice {
    Truncated {
        frames: u64,
        natural: u64,
        sample_rate: u32,
    },
    MarkerFallback {
        name: Option<String>,
    },
    FixedDurationMinFrame,
    ManualOverride {
        entered: f64,
        configured: f64,
    },
    CustomOverride {
        configured: f64,
    },
}

impl ExportEndNotice {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match self {
            Self::Truncated {
                frames,
                natural,
                sample_rate,
            } => {
                let end = format_range_seconds(*frames as f64 / f64::from(*sample_rate));
                let natural = format_range_seconds(*natural as f64 / f64::from(*sample_rate));
                crate::l9!(lang;
                    format!("工程 exportEnd 将导出截短至 {end} 秒（自然末端 {natural} 秒）");
                    format!("project exportEnd cuts the export to {end}s (natural end {natural}s)");
                    format!("exportEnd du projet coupe l'export à {end} s (fin naturelle {natural} s)");
                    format!("exportEnd del proyecto recorta la exportación a {end} s (final natural {natural} s)");
                    format!("exportEnd do projeto corta a exportação em {end} s (fim natural {natural} s)");
                    format!("プロジェクトの exportEnd により書き出しは {end} 秒に切り詰められます（自然終端 {natural} 秒）");
                    format!("프로젝트 exportEnd로 내보내기가 {end}초로 잘립니다(자연 끝 {natural}초)");
                    format!("exportEnd проекта обрезает экспорт до {end} с (естественный конец {natural} с)");
                    format!("Projekt-exportEnd kürzt den Export auf {end} s (natürliches Ende {natural} s)"))
            }
            Self::MarkerFallback { name } => {
                let name = name.as_deref().unwrap_or("");
                crate::l9!(lang;
                    format!("工程 exportEnd 标记 `{name}` 未找到，已回退为最后音符终点");
                    format!("project exportEnd marker `{name}` was not found; fell back to the last-note end");
                    format!("le marqueur exportEnd `{name}` du projet est introuvable ; retour à la fin de la dernière note");
                    format!("no se encontró el marcador exportEnd `{name}`; se volvió al final de la última nota");
                    format!("marcador exportEnd `{name}` não encontrado; revertido para o fim da última nota");
                    format!("プロジェクトの exportEnd マーカー `{name}` が見つからないため、最後の音符の終端に戻しました");
                    format!("프로젝트 exportEnd 마커 `{name}`을(를) 찾지 못해 마지막 노트 끝으로 되돌렸습니다");
                    format!("маркер exportEnd `{name}` не найден; выполнен откат к концу последней ноты");
                    format!("exportEnd-Marker `{name}` nicht gefunden; Rückfall auf das Ende der letzten Note"))
            }
            Self::FixedDurationMinFrame => crate::l9!(lang =>
                "工程 exportEnd 时长不足 1 帧，已按最小 1 帧导出";
                "project exportEnd duration is under 1 frame; exported as the minimum 1 frame";
                "la durée exportEnd du projet fait moins d'une trame ; exportée sur 1 trame minimale";
                "la duración exportEnd del proyecto es menor de 1 fotograma; exportada como 1 fotograma mínimo";
                "a duração exportEnd do projeto é menor que 1 quadro; exportada como o mínimo de 1 quadro";
                "プロジェクトの exportEnd 長が 1 フレーム未満のため、最小 1 フレームで書き出しました";
                "프로젝트 exportEnd 길이가 1프레임 미만이라 최소 1프레임으로 내보냈습니다";
                "длительность exportEnd проекта меньше 1 кадра; экспортирован минимум 1 кадр";
                "Projekt-exportEnd ist kürzer als 1 Frame; als Minimum von 1 Frame exportiert").to_string(),
            Self::ManualOverride {
                entered,
                configured,
            } => {
                let entered = format!("{entered:.3}");
                let configured = format!("{configured:.3}");
                crate::l9!(lang;
                    format!("手动时长 {entered} 秒已覆盖工程 exportEnd（{configured} 秒）");
                    format!("manual duration {entered}s overrides project exportEnd ({configured}s)");
                    format!("la durée manuelle {entered} s remplace exportEnd du projet ({configured} s)");
                    format!("la duración manual {entered} s sustituye a exportEnd del proyecto ({configured} s)");
                    format!("a duração manual {entered} s substitui exportEnd do projeto ({configured} s)");
                    format!("手動の長さ {entered} 秒がプロジェクトの exportEnd（{configured} 秒）を上書きします");
                    format!("수동 길이 {entered}초가 프로젝트 exportEnd({configured}초)를 덮어씁니다");
                    format!("ручная длительность {entered} с перекрывает exportEnd проекта ({configured} с)");
                    format!("Manuelle Dauer {entered} s überschreibt Projekt-exportEnd ({configured} s)"))
            }
            Self::CustomOverride { configured } => {
                let configured = format!("{configured:.3}");
                crate::l9!(lang;
                    format!("自定义起止已覆盖工程 exportEnd（{configured} 秒）");
                    format!("custom range overrides project exportEnd ({configured}s)");
                    format!("la plage personnalisée remplace exportEnd du projet ({configured} s)");
                    format!("el rango personalizado sustituye a exportEnd del proyecto ({configured} s)");
                    format!("o intervalo personalizado substitui exportEnd do projeto ({configured} s)");
                    format!("カスタム範囲がプロジェクトの exportEnd（{configured} 秒）を上書きします");
                    format!("사용자 지정 범위가 프로젝트 exportEnd({configured}초)를 덮어씁니다");
                    format!("пользовательский диапазон перекрывает exportEnd проекта ({configured} с)");
                    format!("Benutzerdefinierter Bereich überschreibt Projekt-exportEnd ({configured} s)"))
            }
        }
    }
}

fn export_end_notice_from_plan(
    plan: &yeban_model::ExportEndPlan,
    sample_rate_hz: u32,
) -> Option<ExportEndNotice> {
    if let Some(name) = &plan.marker_fallback {
        Some(ExportEndNotice::MarkerFallback {
            name: Some(name.clone()),
        })
    } else if plan.fixed_duration_min_frame {
        Some(ExportEndNotice::FixedDurationMinFrame)
    } else {
        plan.truncated_from
            .map(|natural| ExportEndNotice::Truncated {
                frames: plan.frames,
                natural,
                sample_rate: sample_rate_hz,
            })
    }
}

/// 把共享区间解析错误翻成界面上的响亮原因（与 `render_master` 的判定边界同源）。
pub(super) fn format_render_range_error(
    error: yeban_model::render_range::RenderRangeError,
) -> String {
    use yeban_model::render_range::RenderRangeError;
    match error {
        RenderRangeError::TickOrder {
            start_tick,
            end_tick,
        } => crate::trf!(
            "区间起点 tick {} 必须小于终点 tick {}（[startTick, endTick) 空区间被拒绝）",
            start_tick,
            end_tick
        ),
        RenderRangeError::FrameOrder {
            start_frame,
            end_frame,
        } => crate::trf!(
            "区间起点帧 {} 必须小于终点帧 {}（[startFrame, endFrame) 空区间被拒绝）",
            start_frame,
            end_frame
        ),
        RenderRangeError::ExplicitFramesOverrun {
            requested_end_frame,
            full_frames,
            ..
        } => crate::trf!(
            "显式定长 {} 帧与区间终点帧 {} 冲突：终点越过显式长度",
            full_frames,
            requested_end_frame
        ),
        RenderRangeError::Empty {
            start_tick,
            end_tick,
            start_frame,
            requested_end_frame,
            full_frames,
            ..
        } => {
            let start_label =
                start_tick.map_or_else(|| crate::tr!("缺省(0)"), |tick| tick.to_string());
            let end_label =
                end_tick.map_or_else(|| crate::tr!("缺省(全程末端)"), |tick| tick.to_string());
            crate::trf!(
                "区间 [startTick = {}, endTick = {}) 换算为帧 [{}, {}) 为空，或起点已越过内容末端（全程 {} 帧）；起点越界无内容可渲，已拒绝",
                start_label,
                end_label,
                start_frame,
                requested_end_frame,
                full_frames
            )
        }
    }
}

/// 从已解析的共享区间生成导出范围选择（循环/选区/章节/自定义的唯一拼装点）。
fn selection_from_range(
    mode: ExportRangeMode,
    section: Option<&str>,
    range: yeban_model::render_range::RenderRange,
    sample_rate_hz: u32,
) -> ExportRangeSelection {
    let start_frame = range.start_frame;
    let frames = range.frames();
    let clamp_hint = range.clamp_warning_value().and_then(|warning| {
        warning
            .get("hint")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    });
    ExportRangeSelection {
        mode,
        start_frame,
        frames,
        start_seconds: start_frame as f64 / f64::from(sample_rate_hz),
        duration_seconds: frames as f64 / f64::from(sample_rate_hz),
        section: section.map(str::to_owned),
        clamp_hint,
        selection_count: None,
        cue: None,
    }
}

/// 从 tick 区间解析并成导出范围选择（唯一入口；循环/选区/章节/自定义都走这里）。
fn selection_from_ticks(
    mode: ExportRangeMode,
    section: Option<&str>,
    start_tick: u64,
    end_tick: u64,
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> Result<ExportRangeSelection, String> {
    let range = yeban_model::render_range::resolve_render_range(
        Some(start_tick),
        Some(end_tick),
        &project.tempo(),
        sample_rate_hz,
        export_full_frames(project, sample_rate_hz),
        false,
    )
    .map_err(format_render_range_error)?
    .ok_or_else(|| crate::tr!("导出区间为空（未给出起点或终点）"))?;
    Ok(selection_from_range(mode, section, range, sample_rate_hz))
}

pub(super) fn range_from_ticks(
    mode: ExportRangeMode,
    span: (u64, u64),
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> Result<ExportRangeSelection, String> {
    selection_from_ticks(mode, None, span.0, span.1, project, sample_rate_hz)
}

/// 工程曲式章节（按起点 tick、终点 tick、名称排序，确定序）。
pub(super) fn section_spans(project: &YebanProjectV1) -> Vec<(u64, u64, String)> {
    let mut sections: Vec<(u64, u64, String, String)> = project
        .sections
        .values()
        .map(|section| {
            (
                section.start_tick,
                section.end_tick,
                section.name.clone(),
                section.id.to_canonical_string(),
            )
        })
        .collect();
    sections.sort();
    sections
        .into_iter()
        .map(|(start, end, name, _)| (start, end, name))
        .collect()
}

/// 解析用户输入的起止端点（空 = 缺省；`秒` 或 `123t`/`123tick` tick；裸数字按秒）。
///
/// 秒数端点按采样率换算成**精确帧**端点直达解析层，绝不向下截断到整
/// tick（ISS-MYCGFNKX-FD0013）；显式 tick 端点保持 tick 语义不变。
pub(super) fn parse_range_endpoint(
    text: &str,
    sample_rate_hz: u32,
) -> Result<Option<yeban_model::render_range::RangeEndpoint>, String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let lower = raw.to_ascii_lowercase();
    let tick_suffix = if lower.ends_with("ticks") {
        Some("ticks")
    } else if lower.ends_with("tick") {
        Some("tick")
    } else if lower.ends_with('t') {
        Some("t")
    } else {
        None
    };
    if let Some(suffix) = tick_suffix {
        let number = raw[..raw.len() - suffix.len()].trim();
        if number.is_empty() {
            return Err(crate::trf!("起止值 `{}` 缺少 tick 数字", raw));
        }
        let tick = number
            .parse::<u64>()
            .map_err(|_| crate::trf!("起止值 `{}` 不是 ≥ 0 的整数 tick", raw))?;
        return Ok(Some(yeban_model::render_range::RangeEndpoint::Tick(tick)));
    }
    let seconds_text = raw
        .strip_suffix('s')
        .or_else(|| raw.strip_suffix('S'))
        .unwrap_or(raw)
        .trim();
    let seconds = seconds_text.parse::<f64>().map_err(|_| {
        crate::trf!(
            "起止值 `{}` 不是合法的秒数或 tick（例如 24.53、24.53s、47097t）",
            raw
        )
    })?;
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(crate::trf!("起止值 `{}` 必须是 ≥ 0 的有限秒数", raw));
    }
    let frames_f = (seconds * f64::from(sample_rate_hz)).round();
    if !frames_f.is_finite() || frames_f < 0.0 || frames_f > u64::MAX as f64 {
        return Err(crate::trf!("起止值 `{}` 换算成采样帧溢出", raw));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let frames = frames_f as u64;
    Ok(Some(yeban_model::render_range::RangeEndpoint::Frame(
        frames,
    )))
}

pub(super) fn full_range_readout_fact(
    ui: &MainWindow,
    project: &YebanProjectV1,
) -> ExportRangeReadout {
    // 全曲读数的时长口径与导出解析保持一致：未手改（auto）时遵循工程
    // exportEnd 配置，其次才回落到工程可闻尾；手填时长是用户显式覆盖，原样显示
    // 并披露已覆盖工程 exportEnd。
    let auto = ui.get_export_wav_seconds_auto();
    let entered = ui
        .get_export_wav_seconds()
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(f64::from);
    let hz = project.sample_rate().hz();
    let plan = export_end_plan_for_gui(project, hz);
    let configured = plan
        .as_ref()
        .map(|plan| plan.frames as f64 / f64::from(hz))
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    let natural = crate::export_wav::project_audible_end_seconds(project);
    let default_seconds = configured.or(natural);
    let (seconds, export_end_notice) = if auto {
        (
            default_seconds,
            plan.as_ref()
                .and_then(|plan| export_end_notice_from_plan(plan, hz)),
        )
    } else {
        let notice = match (entered, configured) {
            (Some(entered), Some(configured)) if (entered - configured).abs() > 0.0005 => {
                Some(ExportEndNotice::ManualOverride {
                    entered,
                    configured,
                })
            }
            _ => None,
        };
        (entered.or(default_seconds), notice)
    };
    ExportRangeReadout::Full {
        seconds,
        export_end_notice,
    }
}

/// T-FIX-2020947：解析当前选中的 placement cue（`cue:<placement_id>`），
/// 返回被选 cue 的宿主摆放与轨道，以及工程内所有可定位 cue 的区间快照。
fn selected_placement_cue_for_export(
    ui: &MainWindow,
    project: &YebanProjectV1,
) -> Result<
    (
        yeban_model::EntityId,
        yeban_model::PlacementCue,
        yeban_model::project::ClipPlacement,
        String,
    ),
    String,
> {
    let raw = ui.get_selected_marker_cue_id();
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(crate::l9!(super::current_language();
            "当前未选中 placement cue：先在标记列表选中一个 Cue，或改选其他导出范围。".to_string();
            "No placement cue selected: pick a Cue in the marker list or choose another export range.".to_string();
            "Aucun cue de placement sélectionné : choisissez un Cue dans la liste des marqueurs ou une autre plage d'export.".to_string();
            "No hay ningún cue de colocación seleccionado: elija un Cue en la lista de marcadores o elija otro rango de exportación.".to_string();
            "Nenhum cue de posicionamento selecionado: escolha um Cue na lista de marcadores ou outro intervalo de exportação.".to_string();
            "プレースメントキューが選択されていません：マーカー一覧で Cue を選ぶか、別の書き出し範囲を選択してください。".to_string();
            "선택된 배치 큐가 없습니다. 마커 목록에서 Cue를 선택하거나 다른 내보내기 범위를 선택하십시오.".to_string();
            "placement cue не выбран: выберите Cue в списке маркеров или другой диапазон экспорта.".to_string();
            "Kein Placement-Cue ausgewählt: Wählen Sie in der Markierungsliste ein Cue oder einen anderen Exportbereich.".to_string()));
    }
    let placement_raw = raw
        .strip_prefix(super::exports_library::PLACEMENT_CUE_LIST_ID_PREFIX)
        .ok_or_else(|| {
            crate::trf!(
                "选中的标记 `{raw}` 不是 placement cue（缺少 cue: 前缀），无法按 Cue 范围导出。"
            )
        })?;
    let placement_id = placement_raw
        .parse::<yeban_model::EntityId>()
        .map_err(|_| {
            crate::trf!(
                "选中的 placement cue id `{placement_raw}` 不是合法实体 id，无法解析导出区间。"
            )
        })?;
    let cue = project.placement_cues.get(&placement_id).cloned().ok_or_else(|| {
        crate::trf!("选中的 placement cue `{placement_raw}` 不在当前工程中（可能已删除或被替换）；请重新选择 Cue。")
    })?;
    let (placement, track_name) = project
        .tracks
        .values()
        .find_map(|track| {
            track
                .clips
                .get(&placement_id)
                .map(|placement| (*placement, track.name.clone()))
        })
        .ok_or_else(|| {
            crate::trf!(
                "选中的 placement cue `{placement_raw}` 的宿主片段已不存在，无法解析导出区间。"
            )
        })?;
    Ok((placement_id, cue, placement, track_name))
}

/// 工程内可定位的 placement cue：`(start_tick, end_tick, 标题, placement_id)`。
fn placement_cue_spans(project: &YebanProjectV1) -> Vec<(u64, u64, String, yeban_model::EntityId)> {
    let mut rows: Vec<(u64, u64, String, yeban_model::EntityId)> = Vec::new();
    for (placement_id, cue) in &project.placement_cues {
        let Some(placement) = project
            .tracks
            .values()
            .find_map(|track| track.clips.get(placement_id))
        else {
            continue;
        };
        let Some(end_tick) = placement.start_tick.checked_add(placement.duration_ticks) else {
            continue;
        };
        let title = super::exports_library::placement_cue_title(cue);
        let title = if title.is_empty() {
            format!("placement {}", placement_id.to_canonical_string())
        } else {
            title
        };
        rows.push((placement.start_tick, end_tick, title, *placement_id));
    }
    rows.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.to_canonical_string().cmp(&b.3.to_canonical_string()))
    });
    rows
}

fn build_export_cue_ref(
    selected_id: yeban_model::EntityId,
    cue: &yeban_model::PlacementCue,
    track: &str,
    placement: &yeban_model::project::ClipPlacement,
    project: &YebanProjectV1,
) -> ExportRangeCueRef {
    let start_tick = placement.start_tick;
    let end_tick = placement
        .start_tick
        .saturating_add(placement.duration_ticks);
    let title = super::exports_library::placement_cue_title(cue);
    let spans = placement_cue_spans(project);
    let total = spans.len();
    let covered = spans
        .iter()
        .filter(|(s, e, _, _)| *s >= start_tick && *e <= end_tick)
        .count()
        .max(1);
    let outside: Vec<String> = spans
        .iter()
        .filter(|(s, e, _, id)| *id != selected_id && (*s < start_tick || *e > end_tick))
        .map(|(_, _, title, _)| title.clone())
        .collect();
    ExportRangeCueRef {
        placement_id: selected_id.to_canonical_string(),
        number: cue.number.trim().to_owned(),
        name: cue.name.trim().to_owned(),
        title,
        track: track.to_owned(),
        standby: cue.standby,
        total,
        covered,
        outside,
    }
}

pub(super) fn mode_range(
    mode: ExportRangeMode,
    ui: &MainWindow,
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> Result<ExportRangeSelection, String> {
    match mode {
        ExportRangeMode::Full => {
            let duration_seconds = match full_range_readout_fact(ui, project) {
                ExportRangeReadout::Full { seconds, .. } => seconds.unwrap_or(0.0),
                _ => 0.0,
            };
            let frames = (duration_seconds * f64::from(sample_rate_hz)).round() as u64;
            Ok(ExportRangeSelection {
                mode,
                start_frame: 0,
                frames,
                start_seconds: 0.0,
                duration_seconds,
                section: None,
                clamp_hint: None,
                selection_count: None,
                cue: None,
            })
        }
        ExportRangeMode::Cycle => {
            let span = cycle_tick_span(ui).ok_or_else(|| {
                crate::tr!(
                    "当前没有有效的循环区间：先在走带栏按「按选区设循环」设置起止，或改选全曲。"
                )
            })?;
            range_from_ticks(mode, span, project, sample_rate_hz)
        }
        ExportRangeMode::Selection => {
            let (span, count) = selection_span_count(ui, project)
                .ok_or_else(|| crate::tr!("当前没有选中片段：先在编曲区选中片段，或改选全曲。"))?;
            let mut selection = range_from_ticks(mode, span, project, sample_rate_hz)?;
            selection.selection_count = Some(count);
            Ok(selection)
        }
        ExportRangeMode::Custom => {
            let start_text = ui.get_export_wav_custom_start();
            let end_text = ui.get_export_wav_custom_end();
            let start = parse_range_endpoint(&start_text, sample_rate_hz)?;
            let end = parse_range_endpoint(&end_text, sample_rate_hz)?;
            if start.is_none() && end.is_none() {
                return Err(crate::tr!(
                    "自定义起止至少填写起点或终点（秒如 24.53，或 tick 如 47097t）"
                ));
            }
            let end_blank = end.is_none();
            let end = match end {
                // Custom 终点留空：遵循工程 exportEnd 配置（未配置才用自然末端）。
                None => Some(yeban_model::render_range::RangeEndpoint::Frame(
                    export_default_end_frames(project, sample_rate_hz)
                        .unwrap_or_else(|| export_full_frames(project, sample_rate_hz)),
                )),
                Some(endpoint) => Some(endpoint),
            };
            let range = yeban_model::render_range::resolve_range_endpoints(
                start,
                end,
                &project.tempo(),
                sample_rate_hz,
                export_full_frames(project, sample_rate_hz),
                false,
            )
            .map_err(format_render_range_error)?
            .ok_or_else(|| crate::tr!("导出区间为空（未给出起点或终点）"))?;
            let mut selection = selection_from_range(mode, None, range, sample_rate_hz);
            if let Some(plan) = export_end_plan_for_gui(project, sample_rate_hz) {
                let lang = super::current_language();
                let notice = if end_blank {
                    export_end_notice_from_plan(&plan, sample_rate_hz)
                        .map(|notice| notice.render(lang))
                } else if selection.start_frame != 0 || selection.frames != plan.frames {
                    let configured = plan.frames as f64 / f64::from(sample_rate_hz);
                    Some(ExportEndNotice::CustomOverride { configured }.render(lang))
                } else {
                    None
                };
                if let Some(notice) = notice {
                    selection.clamp_hint = Some(match selection.clamp_hint.take() {
                        Some(existing) => format!("{existing}；{notice}"),
                        None => notice,
                    });
                }
            }
            Ok(selection)
        }
        ExportRangeMode::Section => {
            let sections = section_spans(project);
            if sections.is_empty() {
                return Err(crate::tr!(
                    "当前工程没有曲式章节：先在编曲区添加章节，或改选其他范围。"
                ));
            }
            let index = usize::try_from(ui.get_export_wav_section_index())
                .ok()
                .filter(|index| *index < sections.len())
                .unwrap_or(0);
            let (start_tick, end_tick, name) = &sections[index];
            selection_from_ticks(
                mode,
                Some(name),
                *start_tick,
                *end_tick,
                project,
                sample_rate_hz,
            )
        }
        ExportRangeMode::Cue => {
            let (placement_id, cue, placement, track_name) =
                selected_placement_cue_for_export(ui, project)?;
            if placement.duration_ticks == 0 {
                return Err(crate::trf!(
                    "选中的 placement cue `{}` 的宿主片段时长为 0，无法解析导出区间。",
                    placement_id.to_canonical_string()
                ));
            }
            let end_tick = placement
                .start_tick
                .checked_add(placement.duration_ticks)
                .ok_or_else(|| {
                    crate::trf!(
                        "选中的 placement cue `{}` 的区间终点溢出 tick 上限。",
                        placement_id.to_canonical_string()
                    )
                })?;
            let mut selection = range_from_ticks(
                mode,
                (placement.start_tick, end_tick),
                project,
                sample_rate_hz,
            )?;
            selection.cue = Some(Box::new(build_export_cue_ref(
                placement_id,
                &cue,
                &track_name,
                &placement,
                project,
            )));
            Ok(selection)
        }
    }
}

pub(super) fn range_mode_from_ui(ui: &MainWindow) -> Result<ExportRangeMode, String> {
    let text = ui.get_export_wav_range_mode();
    ExportRangeMode::from_text(text.trim()).ok_or_else(|| {
        crate::trf!(
            "未知导出范围 `{}`；请选全曲 / 循环 / 选中片段 / 自定义起止 / 章节区段 / Cue 区间，不静默回落全曲。",
            text.trim()
        )
    })
}

/// 导出时长覆盖解析（预检与实导出唯一口径，T-FIX-2020763）。
///
/// 返回 (seconds_override, frames_override) 喂给 WavExportOptions::resolve：
/// - 非全曲区间：时长格 auto 或留空都按区间帧数导出——留空绝不回落
///   DEFAULT_WAV_SECONDS（8 秒）静默落盘；手填时长是用户覆盖值，原样保留
///   （结果行同时披露区间标签与实际秒数）。
/// - 全曲：手填时长原样；留空按工程可闻末端；无参与渲染轨道时由
///   [`export_hits_undisclosed_default`] 在预检/导出前响亮拒绝，不静默落 8 秒。
pub(super) fn export_duration_overrides(
    range: &ExportRangeSelection,
    seconds_auto: bool,
    seconds: Option<f32>,
    project_end_seconds: Option<f32>,
    project_end_frames: Option<u64>,
) -> (Option<f32>, Option<u64>) {
    if range.mode != ExportRangeMode::Full {
        if seconds_auto || seconds.is_none() {
            return (None, Some(range.frames));
        }
        return (seconds, None);
    }
    if seconds_auto {
        return match project_end_frames {
            Some(frames) => (None, Some(frames)),
            None => (project_end_seconds, None),
        };
    }
    match seconds {
        Some(value) => (Some(value), None),
        None => match project_end_frames {
            Some(frames) => (None, Some(frames)),
            None => (project_end_seconds, None),
        },
    }
}

/// 全曲留空且没有可闻末端时，避免未披露进入 8 秒默认静音兜底（T-FIX-2020937）。
/// 用户显式填写秒数仍允许导出静音（用于刻意构造静音文件）。
pub(super) fn export_hits_undisclosed_default(
    range: &ExportRangeSelection,
    seconds_auto: bool,
    seconds: Option<f32>,
    project_end_seconds: Option<f32>,
    project_end_frames: Option<u64>,
) -> bool {
    if range.mode != ExportRangeMode::Full {
        return false;
    }
    let (seconds_override, frames_override) = export_duration_overrides(
        range,
        seconds_auto,
        seconds,
        project_end_seconds,
        project_end_frames,
    );
    seconds_override.is_none() && frames_override.is_none()
}

/// 无可播内容且时长留空时的响亮拒绝原因（预检、导出点击共用同一文案）。
#[must_use]
pub(super) fn export_no_playable_content_reason() -> String {
    crate::tr!(
        "全曲没有可播放内容：静音/独奏过滤后没有参与渲染的轨道；请调整静音/独奏，或在导出时长中明确填写秒数以导出静音。"
    )
}

/// 解析本次导出范围；循环/选中范围在缺范围时**响亮失败**（⛔ 不回落全曲）。
pub(super) fn resolve_export_range(
    ui: &MainWindow,
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> Result<ExportRangeSelection, String> {
    let mode = range_mode_from_ui(ui)?;
    mode_range(mode, ui, project, sample_rate_hz)
}

/// T-FIX-2020649: range readouts disclose a silence tail past the audible
/// end and a near-empty (e.g. reverse-drag-clamped 1-tick) range instead of
/// letting the export silently produce mostly-silence or a few frames.
/// T-FIX-2020587 merge: facts are stored on the readout and rendered in
/// `lang` at display time, so a language switch re-renders the warning.
pub(super) fn range_disclosure_suffix(
    lang: Language,
    near_empty: bool,
    silence_tail_seconds: Option<f64>,
) -> String {
    let mut suffix = String::new();
    if near_empty {
        suffix.push_str(&crate::l9!(lang;
            "；警告：区间极短（不足 0.005 秒），导出只有数帧，请确认不是反向拖拽钳位".to_string();
            "; warning: range is near-empty (under 0.005s), export holds only a few frames; check it is not a reverse-drag clamp".to_string();
            " ; avertissement : plage quasi vide (moins de 0,005 s), l'export ne contient que quelques échantillons ; vérifiez qu'il ne s'agit pas d'un blocage par glisser inverse".to_string();
            "; advertencia: rango casi vacío (menos de 0,005 s), la exportación contiene solo unos fotogramas; compruebe que no sea un bloqueo por arrastre inverso".to_string();
            "; aviso: intervalo quase vazio (menos de 0,005 s), a exportação contém apenas alguns quadros; verifique se não é um bloqueio por arrastar inverso".to_string();
            "；警告：区間が極端に短く（0.005秒未満）、書き出しは数フレームのみです。逆ドラッグのクランプでないか確認してください".to_string();
            "; 경고: 구간이 거의 비어 있어(0.005초 미만) 내보내기에 몇 프레임만 들어갑니다. 역방향 드래그 클램프가 아닌지 확인하십시오".to_string();
            "; предупреждение: диапазон почти пуст (менее 0,005 с), экспорт содержит лишь несколько кадров; проверьте, что это не зажим обратного перетаскивания".to_string();
            "; Warnung: Bereich ist nahezu leer (unter 0,005 s), der Export enthält nur wenige Frames; prüfen Sie, ob es kein Rückwärts-Ziehen-Anschlag ist".to_string()));
    }
    if let Some(tail_seconds) = silence_tail_seconds {
        {
            let tail = format!("{tail_seconds:.3}");
            suffix.push_str(&crate::l9!(lang;
                format!("；警告：区间超出工程可闻末尾 {tail} 秒，超出部分为静音填充");
                format!("; warning: range extends {tail}s past the audible end; the excess is silence padding");
                format!(" ; avertissement : la plage dépasse la fin audible de {tail} s ; l'excédent est du silence");
                format!("; advertencia: el rango supera el final audible en {tail} s; el exceso es silencio");
                format!("; aviso: o intervalo excede o fim audível em {tail} s; o excesso é silêncio");
                format!("；警告：区間が可聴末尾を {tail} 秒超えています。超過分は無音で埋められます");
                format!("; 경고: 구간이 들리는 끝을 {tail}초 초과합니다. 초과분은 무음으로 채워집니다");
                format!("; предупреждение: диапазон выходит за слышимый конец на {tail} с; избыток — тишина");
                format!("; Warnung: Bereich reicht {tail}s über das hörbare Ende hinaus; der Überschuss ist Stille")));
        }
    }
    suffix
}

/// 范围读数的事实形态（渲染时再按语言查表，见 [`ExportRangeReadout`]）。
pub(super) fn readout_fact_for_mode(
    mode: ExportRangeMode,
    ui: &MainWindow,
    project: &YebanProjectV1,
    sample_rate_hz: u32,
) -> ExportRangeReadout {
    match mode {
        ExportRangeMode::Full => full_range_readout_fact(ui, project),
        ExportRangeMode::Cycle
        | ExportRangeMode::Selection
        | ExportRangeMode::Custom
        | ExportRangeMode::Section
        | ExportRangeMode::Cue => match mode_range(mode, ui, project, sample_rate_hz) {
            Ok(range) => {
                let near_empty = range.duration_seconds > 0.0 && range.duration_seconds < 0.005;
                let silence_tail_seconds = crate::export_wav::project_audible_end_seconds(project)
                    .and_then(|audible_end| {
                        let end = range.start_seconds + range.duration_seconds;
                        (end > audible_end + 0.001).then_some(end - audible_end)
                    });
                ExportRangeReadout::Selection {
                    selection: range,
                    near_empty,
                    silence_tail_seconds,
                }
            }
            Err(reason) => ExportRangeReadout::Unavailable { mode, reason },
        },
    }
}

/// 把工程章节列表同步到弹窗选择器；章节数变化时把选中序号钳在合法范围内。
pub(super) fn refresh_section_controls(ui: &MainWindow, project: &YebanProjectV1) {
    let sections = section_spans(project);
    let hz = project_sample_rate_hz(ui, project);
    let facts: Vec<ExportSectionOption> = sections
        .iter()
        .enumerate()
        .map(|(index, (start_tick, end_tick, name))| {
            let start_seconds = project
                .tempo()
                .frames_at_tick(*start_tick, yeban_model::PPQ, hz)
                .map_or(0.0, |frames| frames as f64 / f64::from(hz));
            let end_seconds = project
                .tempo()
                .frames_at_tick(*end_tick, yeban_model::PPQ, hz)
                .map_or(0.0, |frames| frames as f64 / f64::from(hz));
            ExportSectionOption {
                ordinal: format!("{}/{}", index + 1, sections.len()),
                name: (!name.trim().is_empty()).then(|| name.clone()),
                start: format!("{start_seconds:.3}"),
                end: format!("{end_seconds:.3}"),
            }
        })
        .collect();
    // 记下选项事实并立即按当前语言写进模型（之后切语言可重渲染）。
    update_export_wav_disclosure(ui, |disclosure| {
        disclosure.sections = Some(facts);
        if let Some(options) = &disclosure.sections {
            ui.set_export_wav_section_options(section_options_model(
                options,
                super::current_language(),
            ));
        }
    });
    let current = ui.get_export_wav_section_index();
    let max_index = sections.len().saturating_sub(1) as i32;
    if sections.is_empty() {
        if current != 0 {
            ui.set_export_wav_section_index(0);
        }
    } else if current < 0 || current > max_index {
        ui.set_export_wav_section_index(current.clamp(0, max_index));
    }
}

/// 打开弹窗时初始化起止/章节控件（不覆盖运行中的章节进度之外的旧输入）。
pub(super) fn init_export_range_inputs(ui: &MainWindow, project: &YebanProjectV1) {
    ui.set_export_wav_section_index(0);
    refresh_section_controls(ui, project);
    let end_seconds = export_default_end_seconds(project)
        .or_else(|| crate::export_wav::project_audible_end_seconds(project))
        .unwrap_or(0.0);
    ui.set_export_wav_custom_start("0s".into());
    ui.set_export_wav_custom_end(format!("{end_seconds:.3}s").into());
}

/// 跳到上一/下一章节并切到章节范围；无章节时响亮拒绝。
pub(super) fn cycle_export_section(
    ui: &MainWindow,
    project: &YebanProjectV1,
    step: i32,
) -> Result<(), String> {
    let sections = section_spans(project);
    if sections.is_empty() {
        return Err(crate::tr!(
            "当前工程没有曲式章节：先在编曲区添加章节，或改选其他范围。"
        ));
    }
    let len = sections.len() as i32;
    let current = ui.get_export_wav_section_index();
    let base = if (0..len).contains(&current) {
        current
    } else {
        0
    };
    let next = (base + step).rem_euclid(len);
    ui.set_export_wav_section_index(next);
    choose_export_range(ui, project, "section")
}

pub(super) fn project_sample_rate_hz(ui: &MainWindow, project: &YebanProjectV1) -> u32 {
    parse_wav_export_options(ui)
        .ok()
        .and_then(|(sample_rate, _, _, _)| sample_rate)
        .unwrap_or_else(|| project.sample_rate())
        .hz()
}

/// 打开弹窗 / 范围变化后刷新三格按钮可用性与读数。
pub(super) fn refresh_export_range_controls(ui: &MainWindow, project: &YebanProjectV1) {
    set_export_wav_render_tracks(ui, project);
    refresh_section_controls(ui, project);
    let cycle_available = cycle_tick_span(ui).is_some();
    let selection_available = selection_tick_span(ui, project).is_some();
    let cue_available = ui
        .get_selected_marker_cue_id()
        .trim()
        .strip_prefix(super::exports_library::PLACEMENT_CUE_LIST_ID_PREFIX)
        .and_then(|raw| raw.parse::<yeban_model::EntityId>().ok())
        .is_some_and(|id| {
            project.placement_cues.contains_key(&id)
                && project
                    .tracks
                    .values()
                    .any(|track| track.clips.contains_key(&id))
        });
    ui.set_export_wav_cycle_range_available(cycle_available);
    ui.set_export_wav_selection_range_available(selection_available);
    ui.set_export_wav_cue_range_available(cue_available);
    let original = range_mode_from_ui(ui).ok();
    let mode = original.unwrap_or(ExportRangeMode::Full);
    // T-FIX-2016563 / 裁决3527 F-02：循环/选区/Cue 不可用时**保留**用户所选范围，
    // 只把原因写进读数并弹可见提示；绝不静默改回「全曲」，导出时由 mode_range 拒绝。
    let unavailable = matches!(
        (mode, cycle_available, selection_available),
        (ExportRangeMode::Cycle, false, _) | (ExportRangeMode::Selection, _, false)
    );
    let hz = project_sample_rate_hz(ui, project);
    let readout = readout_fact_for_mode(mode, ui, project, hz);
    let cue_unavailable_reason = match &readout {
        ExportRangeReadout::Unavailable {
            mode: ExportRangeMode::Cue,
            reason,
        } => Some(reason.clone()),
        _ => None,
    };
    // T-FIX-2021079: auto 时长格必须跟随当前区间（自定义起止编辑后产物按
    // 新区间导出，时长格不得残留选范围时播种的旧值）；手改过（auto=false）
    // 的时长是用户覆盖值，不回写。
    if mode != ExportRangeMode::Full
        && ui.get_export_wav_seconds_auto()
        && let ExportRangeReadout::Selection { selection, .. } = &readout
    {
        ui.set_export_wav_seconds(
            format_range_seconds(selection.duration_seconds)
                .as_str()
                .into(),
        );
    }
    super::project_io::set_export_wav_range_readout(ui, readout);
    if let Some(reason) = cue_unavailable_reason {
        ui.set_show_floating_toast(true);
        crate::toast::notify(ui, reason, true);
    } else if unavailable {
        let lang = super::roll_editing::current_language();
        let msg = crate::l9!(lang;
            "导出范围保持原选择，但当前不可用：循环区间失效请先在走带栏重设起止；导出会拒绝，不会静默改用全曲。".to_string();
            "The export range keeps your choice but is currently unavailable: reset the cycle range in the transport bar; export refuses instead of silently switching to the whole song.".to_string();
            "La plage d'export garde votre choix mais n'est pas disponible : redéfinissez la boucle dans la barre de transport ; l'export refuse au lieu de passer silencieusement au morceau entier.".to_string();
            "El rango de exportación conserva su elección pero no está disponible: redefina el ciclo en la barra de transporte; la exportación se rechaza en lugar de cambiar en silencio a la canción completa.".to_string();
            "O intervalo de exportação mantém a sua escolha, mas está indisponível: redefina o ciclo na barra de transporte; a exportação recusa em vez de mudar em silêncio para a música inteira.".to_string();
            "書き出し範囲は選択を保持したまま使用できません：トランスポートバーでループ範囲を設定し直してください。書き出しは拒否され、曲全体へ黙って切り替わることはありません。".to_string();
            "내보내기 범위는 선택을 유지하지만 현재 사용할 수 없습니다. 전송 바에서 루프 범위를 다시 설정하십시오. 내보내기는 거부되며 곡 전체로 조용히 바뀌지 않습니다.".to_string();
            "Диапазон экспорта сохраняет ваш выбор, но сейчас недоступен: задайте цикл заново в панели транспорта; экспорт будет отклонён, а не тихо переключён на весь трек.".to_string();
            "Der Exportbereich behält Ihre Auswahl, ist aber derzeit nicht verfügbar: Stellen Sie den Loop-Bereich in der Transportleiste neu ein; der Export wird abgelehnt statt still auf den ganzen Song umzuschalten.".to_string());
        ui.set_show_floating_toast(true);
        crate::toast::notify(ui, msg, true);
    }
}

/// 选范围后把时长格播种成**自动算出的秒数**；用户此后手改会通过 `edited` 关掉 auto。
pub(super) fn seed_seconds_for_range(
    ui: &MainWindow,
    project: &YebanProjectV1,
    range: &ExportRangeSelection,
) {
    let text = match range.mode {
        ExportRangeMode::Full => export_default_end_seconds(project)
            .or_else(|| crate::export_wav::project_audible_end_seconds(project))
            .map(|seconds| format!("{seconds:.3}"))
            .unwrap_or_default(),
        _ => format_range_seconds(range.duration_seconds),
    };
    ui.set_export_wav_seconds(text.as_str().into());
    ui.set_export_wav_seconds_auto(true);
}

/// 用户点范围按钮：校验、落 mode、播种时长、刷新读数。
pub(super) fn choose_export_range(
    ui: &MainWindow,
    project: &YebanProjectV1,
    requested: &str,
) -> Result<(), String> {
    let mode = ExportRangeMode::from_text(requested).ok_or_else(|| {
        format!("未知导出范围 `{requested}`；请选全曲 / 循环 / 选中片段 / 自定义起止 / 章节区段 / Cue 区间。")
    })?;
    if mode == ExportRangeMode::Custom
        && ui.get_export_wav_custom_start().trim().is_empty()
        && ui.get_export_wav_custom_end().trim().is_empty()
    {
        let end_seconds = export_default_end_seconds(project)
            .or_else(|| crate::export_wav::project_audible_end_seconds(project))
            .unwrap_or(0.0);
        ui.set_export_wav_custom_start("0s".into());
        ui.set_export_wav_custom_end(format!("{end_seconds:.3}s").into());
    }
    refresh_section_controls(ui, project);
    let hz = project_sample_rate_hz(ui, project);
    let range = mode_range(mode, ui, project, hz)?;
    ui.set_export_wav_range_mode(mode.as_str().into());
    seed_seconds_for_range(ui, project, &range);
    let readout = readout_fact_for_mode(mode, ui, project, hz);
    super::project_io::set_export_wav_range_readout(ui, readout);
    if mode == ExportRangeMode::Cue && range.mode == ExportRangeMode::Cue {
        // 立即用新 Cue 区间刷新预检行（不覆盖采样率/缺素材告警），
        // 不等异步测量完成；测量结果返回后仍携带同一 Cue 引用。
        update_export_wav_disclosure(ui, |disclosure| {
            if !matches!(
                disclosure.preflight,
                ExportPreflightLine::RateMismatch { .. }
                    | ExportPreflightLine::MissingAssets { .. }
            ) {
                disclosure.preflight = ExportPreflightLine::CueRange(range.clone());
            }
        });
    }
    Ok(())
}

/// 模块入口的回执前缀 —— 成功与失败**共用**，因此"这一次是谁的回执"永远可判。
pub(super) const MODULE_RECEIPT_PREFIX: &str = "module";

/// 已装载的 SFZ 乐器（`load-sfz` 写、`export-wav` 读）。
pub(super) type LoadedSfz = Rc<
    RefCell<
        Option<(
            std::sync::Arc<yeban_engine::sfz_instrument::SfzInstrument>,
            std::path::PathBuf,
        )>,
    >,
>;

/// 一行回执：`module:action=<动作>:outcome=ok:…` 或
pub(super) fn module_receipt(action: &str, fields: &[String]) -> String {
    let mut out = format!("{MODULE_RECEIPT_PREFIX}:action={action}");
    for field in fields {
        out.push(':');
        out.push_str(field);
    }
    out
}

/// 失败回执的字段（`outcome=error` + 稳定码 + 原文）。
pub const NO_ACTIVE_PROJECT_CODE: &str = "no-active-project";

/// 实时 MIDI 腿的**落点解析**（音轨 ＋ 片段）：`None` = 这一刻没有落点。
#[must_use]
pub fn live_note_target_of(
    port: Option<&UndoPort>,
    track_hint: Option<yeban_model::EntityId>,
) -> Option<(yeban_model::EntityId, yeban_model::EntityId)> {
    port?.with_project(|project| crate::midi_notes::live_destination(project, track_hint).ok())?
}

/// 实时腿的**发声轨**（T-FIX-2019395）：选中轨是可承载 MIDI 的轨（哪怕还没有
/// MIDI 片段摆放，首音会自动建片段）就用它；否则退回已有落点的轨。
#[must_use]
pub fn live_track_of(
    port: Option<&UndoPort>,
    track_hint: Option<yeban_model::EntityId>,
) -> Option<yeban_model::EntityId> {
    let hinted = track_hint.and_then(|hint| {
        port?.with_project(|project| {
            project
                .tracks
                .get(&hint)
                .filter(|track| {
                    hint != project.master_bus_track_id
                        && track.kind == yeban_model::TrackKind::Midi
                })
                .map(|_| hint)
        })?
    });
    hinted.or_else(|| live_note_target_of(port, track_hint).map(|(track, _clip)| track))
}

/// 界面当前选中的音轨 （`selected-track-ulid`）→ 实体身份；解析不出就是 `None`。
#[must_use]
pub fn selected_track_entity(ui: &MainWindow) -> Option<yeban_model::EntityId> {
    selected_track_id(ui).and_then(|id| id.parse().ok())
}

pub(super) fn module_error_fields(code: &str, message: &str) -> Vec<String> {
    let message = crate::i18n::module_error_message(code, message);
    vec![
        "outcome=error".to_owned(),
        format!("error={code}"),
        format!("message=\"{message}\""),
    ]
}

/// 失败回执的**结构化下一步**：在既有原因字段之后追加 `next="…"`。
pub(super) fn module_error_fields_with_next(code: &str, message: &str, next: &str) -> Vec<String> {
    let mut fields = module_error_fields(code, message);
    let next = next.replace('"', "'").replace('\n', " ");
    let next = crate::i18n::module_error_next(&next);
    fields.push(format!("next=\"{next}\""));
    fields
}

/// T-FIX-2005997：本单三类失败回执的九语文案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ModuleFailureText {
    DownloadCancelNoInFlight,
    UndoPortMissing,
    InstrumentLoadBusy,
}

/// 三行 × 九语；行序与 [`ModuleFailureText`] 的判别值一致。
pub(super) const MODULE_FAILURE_TEXTS: [[&str; 9]; 3] = [
    [
        "没有在飞的下载可取消",
        "No download is in flight to cancel",
        "Aucun téléchargement en cours à annuler",
        "No hay ninguna descarga en curso que cancelar",
        "Nenhum download em andamento para cancelar",
        "キャンセルできる進行中のダウンロードはありません",
        "취소할 진행 중인 다운로드가 없습니다",
        "Нет активной загрузки, которую можно отменить",
        "Kein laufender Download zum Abbrechen",
    ],
    [
        "没有撤销端口 ⇒ 拿不到当前工程的权威读数",
        "No undo port: cannot obtain the authoritative project reading",
        "Aucun port d'annulation : impossible d'obtenir la lecture de référence du projet",
        "No hay puerto de deshacer: no se puede obtener la lectura autorizada del proyecto",
        "Sem porta de desfazer: não é possível obter a leitura autoritativa do projeto",
        "アンドゥポートがないため、現在のプロジェクトの正規の読み取りを取得できません",
        "실행 취소 포트가 없어 현재 프로젝트의 공식 읽기를 가져올 수 없습니다",
        "Нет порта отмены — невозможно получить достоверные данные текущего проекта",
        "Kein Undo-Port: die verbindliche Projektlesung ist nicht verfügbar",
    ],
    [
        "已有音源装载正在进行中，请稍候",
        "A sound-source load is already in progress; please wait",
        "Un chargement de source sonore est déjà en cours ; veuillez patienter",
        "Ya hay una carga de fuente de sonido en curso; espera por favor",
        "Já há um carregamento de fonte sonora em andamento; aguarde",
        "音源の読み込みがすでに進行中です。しばらくお待ちください",
        "음원 로딩이 이미 진행 중입니다. 잠시 기다리십시오",
        "Загрузка источника звука уже выполняется; подождите",
        "Eine Klangquellen-Ladung läuft bereits; bitte warten",
    ],
];

impl ModuleFailureText {
    /// 当前语言下的失败原因；中文逐字等于本单改前的回执原文。
    pub(super) fn message(self, lang: crate::cli::Language) -> &'static str {
        let lang_index = crate::l9!(lang; 0; 1; 2; 3; 4; 5; 6; 7; 8);
        MODULE_FAILURE_TEXTS[self as usize][lang_index]
    }
}

/// 导出侧“先打开或新建工程”的九语下一步；`target_format` 是 `WAV` / `MIDI`
pub(super) fn export_open_project_next_in(
    lang: crate::cli::Language,
    target_format: &str,
) -> String {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => format!("先打开或新建一个工程，再导出 {target_format}。"),
        EnUs => format!("Open or create a project first, then export {target_format}."),
        FrFr => format!("Ouvrez ou créez d'abord un projet, puis exportez {target_format}."),
        EsEs => format!("Abre o crea primero un proyecto y luego exporta {target_format}."),
        PtBr => format!("Abra ou crie um projeto primeiro e depois exporte {target_format}."),
        JaJp => format!(
            "先にプロジェクトを開くか新規作成してから、{target_format} を書き出してください。"
        ),
        KoKr => format!("먼저 프로젝트를 열거나 새로 만든 뒤 {target_format}를 내보내십시오."),
        RuRu => {
            format!("Сначала откройте или создайте проект, затем экспортируйте {target_format}.")
        }
        DeDe => format!(
            "Öffnen oder erstellen Sie zuerst ein Projekt und exportieren Sie dann {target_format}."
        ),
    }
}

/// 提示条句末标点：中日文用全角句号，其余语言用 ASCII 句点。
pub(super) fn sentence_terminal_in(lang: crate::cli::Language) -> &'static str {
    match lang {
        crate::cli::Language::ZhCn | crate::cli::Language::JaJp => "。",
        _ => ".",
    }
}

/// T-FIX-1147：导出失败回执在人类可读文案之外一并带冻结 `code=`，
#[cfg_attr(
    not(any(
        feature = "experimental-als-export",
        feature = "experimental-logic-export"
    )),
    allow(dead_code)
)]
pub(super) fn export_error_fields(action: &str, code: &str, message: &str) -> Vec<String> {
    let mut fields = module_error_fields(action, message);
    fields.push(format!("code={code}"));
    fields
}

/// 同上，保留结构化 `next=`：导出臂里已有下一步指引的调用点用它。
pub(super) fn export_error_fields_with_next(
    action: &str,
    code: &str,
    message: &str,
    next: &str,
) -> Vec<String> {
    let mut fields = module_error_fields_with_next(action, message, next);
    fields.push(format!("code={code}"));
    fields
}

/// ⭐ **SFZ 拒绝的下一步**：与 `WavExportError::Sfz` 正文同一方向。
pub(super) const WAV_EXPORT_SFZ_NEXT: &str = "先修 sample= 相对路径并确认样本字节已按 \
     assets/samples/manifest.json 外取或下载样本；或把该轨的采样器解绑，再重新导出。";

/// WAV 导出失败的**结构化下一步**：按 [`crate::export_wav::WavExportError`] 变体分支。
/// T-FIX-2020684：按传入语言渲染，en/fr 等界面不得残留中文下一步。
pub(super) fn export_wav_failure_next(
    error: &crate::export_wav::WavExportError,
    lang: Language,
) -> String {
    match error {
        crate::export_wav::WavExportError::Sfz(_) => crate::i18n::tr_in(lang, WAV_EXPORT_SFZ_NEXT),
        crate::export_wav::WavExportError::SampleRateMismatch { .. } => crate::i18n::tr_in(
            lang,
            "把 WAV 导出采样率设为工程采样率（对话框里选 auto）；如需其他采样率，新建工程时在启动选择器里选定，当前工程的采样率不可改。",
        ),
        crate::export_wav::WavExportError::TargetExists { .. } => {
            crate::i18n::tr_in(lang, "更换导出文件名或路径后重试。")
        }
        // T-FIX-2019878 F：参数类拒绝给对应下一步，通用磁盘建议只留给真 IO 类。
        crate::export_wav::WavExportError::BitDepthNotSupported { .. } => crate::i18n::tr_in(
            lang,
            "把位深改成 16 或 24，或把格式换成 WAV / BW64 后重试。",
        ),
        crate::export_wav::WavExportError::Empty(_) => {
            crate::i18n::tr_in(lang, "先在工程里放入可导出的内容，或改选全曲范围后重试。")
        }
        crate::export_wav::WavExportError::Loudness(_) => {
            crate::i18n::tr_in(lang, "检查响度目标与限制器设置，改成有效值后重试。")
        }
        crate::export_wav::WavExportError::Plugin(_) => {
            crate::i18n::tr_in(lang, "检查工程里插件的装载状态，修复或移除失效插件后重试。")
        }
        crate::export_wav::WavExportError::PathTooLong { .. } => {
            crate::i18n::tr_in(lang, "缩短导出目录或文件名后重试。")
        }
        crate::export_wav::WavExportError::InvalidFileName { .. } => {
            crate::i18n::tr_in(lang, "更换为合法的导出文件名后重试。")
        }
        crate::export_wav::WavExportError::Render(_)
        | crate::export_wav::WavExportError::Engine(_) => crate::i18n::tr_in(
            lang,
            "检查工程内容与乐器装载状态后重试；仍失败请附回执错误码上报。",
        ),
        crate::export_wav::WavExportError::Cancelled => {
            crate::i18n::tr_in(lang, "重新打开导出对话框再导出。")
        }
        crate::export_wav::WavExportError::Write(_) | crate::export_wav::WavExportError::Io(_) => {
            crate::i18n::tr_in(
                lang,
                "检查目标文件夹是否可写、磁盘空间是否足够；换一个可写目录后重试。",
            )
        }
    }
}

/// 把一条回执写进界面（**唯一**的写入点：成功与失败都从这里过）。
pub(super) fn finish_module_receipt(
    ui: &MainWindow,
    receipt: &str,
    ok: bool,
    label: &str,
    started: std::time::Instant,
) {
    apply_module_receipt(ui, receipt, ok);
    module_trace(label, started, receipt);
}

pub(super) fn emit_module_receipt(
    ui: &MainWindow,
    module: &str,
    fields: &[String],
    ok: bool,
) -> String {
    let receipt = module_receipt(module, fields);
    apply_module_receipt(ui, &receipt, ok);
    receipt
}

pub(super) fn apply_module_receipt(ui: &MainWindow, receipt: &str, ok: bool) {
    apply_module_receipt_with_alerts(ui, receipt, ok, "", "");
}

/// ⭐ **失败也要被看见**：一次用户手势被模型拒绝时的统一回执。
pub fn report_rejected(ui: &MainWindow, action: &str) {
    crate::etr!("[yeban-app] {} 提交被拒绝（工程未改）", action);
    report_notice(
        ui,
        &format!(
            "{action}没有生效：这一步被模型拒绝了，工程没有变化。再试一次；如果仍然不行，说明这个操作当前不适用。"
        ),
        true,
    );
}

/// T-FIX-2019783 F2/F3：GUI 侧**本地拒绝**的统一出口——一句可见提示 ＋ 一条带
/// `outcome=error`/`message` 的失败回执，让底部回执也点名原因（⛔ 不静默）。
/// 归一化、片段增益、导入三条拒绝路共用这一个函数，文案由调用方给。
pub(super) fn refuse_module_action(ui: &MainWindow, action: &str, code: &str, message: &str) {
    report_notice(ui, message, true);
    let receipt = module_receipt(action, &module_error_fields(code, message));
    apply_module_receipt(ui, &receipt, false);
}

/// 与 [`report_rejected`] **同一个出口**，但把模型给的原样原因带进可见文案。
pub fn report_rejected_with_reason(ui: &MainWindow, action: &str, reason: &str) {
    eprintln!("[yeban-app] {action} 被拒绝：{reason}");
    let display_reason = crate::bridge::clip_create_reason_in(reason, current_language());
    report_notice(
        ui,
        &format!("{action}没有生效：{display_reason}。工程没有变化，界面已按工程里的实况重画。"),
        true,
    );
}

/// T-FIX-914：四处混音／音色／音符提交拒绝的**闭集动作**。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommitRejectionAction {
    Fader,
    Pan,
    Instrument,
    Note,
}

/// 动作名的九语表；下标顺序与 [`crate::cli::Language::ALL`] 一致。
pub(super) const COMMIT_REJECTION_LABELS: [[&str; 9]; 4] = [
    [
        "推子提交",
        "Fader change",
        "Changement de fader",
        "Cambio de fader",
        "Alteração do fader",
        "フェーダー変更",
        "페이더 변경",
        "Изменение фейдера",
        "Fader-Änderung",
    ],
    [
        "声像提交",
        "Pan change",
        "Changement de panoramique",
        "Cambio de panorámica",
        "Alteração do pan",
        "パン変更",
        "팬 변경",
        "Изменение панорамы",
        "Pan-Änderung",
    ],
    [
        "切换音色",
        "Instrument switch",
        "Changement d'instrument",
        "Cambio de instrumento",
        "Troca de instrumento",
        "音色の切り替え",
        "악기 전환",
        "Смена инструмента",
        "Instrumentwechsel",
    ],
    [
        "新建音符",
        "Note creation",
        "Création de note",
        "Creación de nota",
        "Criação de nota",
        "ノート作成",
        "노트 생성",
        "Создание ноты",
        "Notenerstellung",
    ],
];

impl CommitRejectionAction {
    /// 动作名的当前语言文本。
    pub(super) fn label(self, lang: crate::cli::Language) -> &'static str {
        let lang_index = crate::l9!(lang; 0; 1; 2; 3; 4; 5; 6; 7; 8);
        COMMIT_REJECTION_LABELS[self as usize][lang_index]
    }

    /// 主文案：发生了什么、工程没变、下一步。技术原因只进 stderr。
    pub(super) fn message(self, lang: crate::cli::Language) -> String {
        let action = self.label(lang);
        crate::l9!(lang; format!( "{action}没有生效：这一步被模型拒绝了，工程没有变化。再试一次；如果仍然不行，说明这个操作当前不适用。" ); format!( "{action} didn't take effect: the model rejected this step, so the project is unchanged. Try again; if it still fails, this action isn't available right now." ); format!( "{action} n'a pas pris effet : le modèle a refusé cette étape et le projet n'a pas changé. Réessayez ; si cela échoue encore, cette action n'est pas disponible pour le moment." ); format!( "{action} no se aplicó: el modelo rechazó este paso y el proyecto no cambió. Vuelve a intentarlo; si sigue fallando, esta acción no está disponible ahora." ); format!( "{action} não foi aplicada: o modelo recusou esta etapa e o projeto não mudou. Tente novamente; se ainda falhar, esta ação não está disponível no momento." ); format!( "{action}は反映されませんでした：モデルがこの操作を拒否したため、プロジェクトは変更されていません。もう一度お試しください。それでも失敗する場合は、この操作は現在利用できません。" ); format!( "{action}이 적용되지 않았습니다: 모델이 이 단계를 거부하여 프로젝트가 변경되지 않았습니다. 다시 시도하세요. 계속 실패하면 이 작업은 현재 사용할 수 없습니다." ); format!( "Не удалось выполнить: {action}. Проект не изменён. Повторите попытку; если снова не получится, это действие сейчас недоступно." ); format!( "{action} wurde nicht übernommen: Das Modell hat diesen Schritt abgelehnt, das Projekt ist unverändert. Versuchen Sie es erneut; falls es weiterhin fehlschlägt, ist diese Aktion derzeit nicht verfügbar." ))
    }
}

/// 四处提交拒绝的唯一落点：提示条（错误级常驻）＋模块回执行同一句。
pub(super) fn report_commit_rejected(ui: &MainWindow, action: CommitRejectionAction) {
    let lang = current_language();
    let text = action.message(lang);
    eprintln!(
        "[yeban-app] {} 提交被拒绝（工程未改）",
        action.label(crate::cli::Language::ZhCn)
    );
    report_notice(ui, &text, true);
}

/// 卷帘内的提交拒绝：`report_commit_rejected` 后再把同一句写进卷帘状态行
pub(super) fn report_commit_rejected_in_roll(ui: &MainWindow, action: CommitRejectionAction) {
    report_commit_rejected(ui, action);
    let text = ui.get_toast_message();
    ui.set_roll_edit_status(text);
}

/// ⭐ `T-FIX-268`：把一次音频注入报告里的**跳过原因**写成一条用户能读的提示。
#[must_use]
pub fn audio_clip_skip_notice(
    project: &yeban_model::YebanProjectV1,
    report: &AudioClipReport,
) -> Option<String> {
    if report.skipped.is_empty() {
        return None;
    }
    let mut asset_level = Vec::new();
    let mut clip_level = Vec::new();
    for skip in &report.skipped {
        let label = audio_clip_label(project, &skip.asset);
        let line = format!("{label}：{}", skip.reason);
        if is_asset_level_audio_skip(&skip.reason) {
            asset_level.push(line);
        } else {
            clip_level.push(line);
        }
    }
    let mut parts = Vec::new();
    if !asset_level.is_empty() {
        parts.push(format!(
            "音频素材无法解码或格式不受支持（整份素材都不会发声）：{}。请重新导入或换一份素材。",
            asset_level.join("；")
        ));
    }
    if !clip_level.is_empty() {
        parts.push(format!(
            "音频片段缺少可播放的字节或重采样失败（片段仍在时间线上，但这次播放不会有声音）：{}。\
             请检查会话素材池，或重新导入这份素材。",
            clip_level.join("；")
        ));
    }
    Some(format!(
        "音频注入有 {} 份素材未发声：{}（报告 revision {}）",
        report.skipped.len(),
        parts.join("；"),
        report.revision
    ))
}

/// 一条跳过的素材在界面上的名字：优先列出引用它的片段名（确定性键序）。
pub(super) fn audio_clip_label(project: &yeban_model::YebanProjectV1, asset: &str) -> String {
    let names: Vec<String> = project
        .clip_pool
        .values()
        .filter(|entry| {
            matches!(
                &entry.content,
                yeban_model::project::ClipContent::Audio { asset: hash, .. }
                    if hash.as_str() == asset
            )
        })
        .map(|entry| {
            if entry.name.trim().is_empty() {
                "未命名音频片段".to_owned()
            } else {
                entry.name.clone()
            }
        })
        .collect();
    let short: String = asset.chars().take(12).collect();
    if names.is_empty() {
        format!("素材 {short}")
    } else {
        format!("「{}」（素材 {short}）", names.join("、"))
    }
}

/// 跳过原因是"整份素材不可播放"还是"这一份素材本次没拿到字节/没重采样成"。
pub(super) fn is_asset_level_audio_skip(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    reason.starts_with("解码失败")
        || reason.contains("声道")
        || reason.contains("半帧")
        || reason.contains("采样率")
        || lower.contains("channel count")
        || lower.contains("interleaved")
        || lower.contains("sample rate")
}

/// 通用可见回执（**唯一落点**：提示条 ＋ 模块回执行同时写，⛔ 不各写一份）。
pub(super) fn open_output_directory(directory: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(directory)
            .spawn()?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(directory).spawn()?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(directory)
            .spawn()?;
    }
    Ok(())
}

/// 切语言时重标轴标签后缀：只替换 [`AutomationDomainState`] 的两个状态词，
pub(super) fn relabel_automation_axis_label(
    text: &str,
    previous: Language,
    next: Language,
) -> Option<String> {
    use crate::automation::AutomationDomainState;
    for state in [
        AutomationDomainState::Adaptive,
        AutomationDomainState::Degenerate,
    ] {
        let old_suffix = state.axis_suffix_in(previous);
        if let Some(prefix) = text.strip_suffix(old_suffix.as_str()) {
            return Some(format!("{prefix}{}", state.axis_suffix_in(next)));
        }
    }
    None
}

/// 自动化点编辑成功的回执；模板走 `i18n` 词表，值格式在调用点固定为两位小数。
pub(super) fn automation_point_notice(tick: u64, old_value: f32, new_value: f32) -> String {
    crate::trf!(
        "已修改自动化点（tick={}，值 {} → {}）",
        tick,
        format!("{old_value:.2}"),
        format!("{new_value:.2}")
    )
}

/// 切语言时重标 EQ 读数里的四个频段标签与平坦响应兜底；数值原样保留。
pub(super) fn relabel_eq_curve_info(
    text: &str,
    previous: Language,
    next: Language,
) -> Option<String> {
    let mut out = text.to_owned();
    let mut changed = false;
    for msgid in ["低架", "中频", "高架", "低通"] {
        let old = crate::i18n::tr_in(previous, msgid);
        let new = crate::i18n::tr_in(next, msgid);
        if old != new
            && let Some(pos) = out.find(old.as_str())
        {
            out.replace_range(pos..pos + old.len(), &new);
            changed = true;
        }
    }
    let old_flat = crate::i18n::tr_in(previous, crate::bridge::EQ_FLAT_RESPONSE_MSGID);
    let new_flat = crate::i18n::tr_in(next, crate::bridge::EQ_FLAT_RESPONSE_MSGID);
    if out == old_flat && old_flat != new_flat {
        out = new_flat;
        changed = true;
    }
    changed.then_some(out)
}

/// 写一条**模块级**提示（成功/错误共用状态栏；`error = true` 时同时把成功位清零）。
pub fn report_notice(ui: &MainWindow, text: &str, error: bool) {
    // 成功提示到达时，清掉上一次遗留的错误 toast（旧错误已不再代表当前结果）；
    // 错误提示仍按既有规则覆盖/保留。dismiss-toast 会顺带清空底栏回执文本，
    // 必须先清旧错误、再写入本次回执，否则成功 toast 与底栏 module-receipt
    // 会一有一无（T-FIX-2020976）。
    if !error && ui.get_toast_is_error() {
        crate::toast::dismiss(ui);
    }
    ui.set_module_status(text.into());
    ui.set_module_status_text(text.into());
    ui.set_module_status_succeeded(!error);
    ui.set_module_audio_placement_available(false);
    ui.set_module_audio_placement_clip("".into());
    // 动作/详情重置在 toast::notify 的 Show 分支单点做（T-FIX-2019629）：
    // info 被未关闭错误挡下时不得误清可见错误 toast 的动作与详情。
    crate::toast::notify(ui, text, error);
    ui.set_show_floating_toast(true);
}

/// ISS-MX4ODDR1-B73574：起播时**当场**告诉用户“实时不执行外置插件”。
pub fn announce_offline_only_plugins(ui: &MainWindow, project: Option<&SharedProject>) {
    let project = some_or_return!(project);
    let has_external_plugin = {
        let project = project.borrow();
        project.tracks.values().any(|track| {
            track.devices.iter().any(|device| {
                matches!(
                    device.kind,
                    yeban_model::DeviceKind::ExternalInstrument
                        | yeban_model::DeviceKind::ExternalEffect
                )
            })
        })
    };
    if !has_external_plugin {
        return;
    }
    let note = crate::plugin_panel::plugin_registration_note_in(current_language());
    crate::toast::notify(ui, format!("播放提示：{note}"), false);
    ui.set_show_floating_toast(true);
}

/// T-FIX-912：分轨导出「没有活跃工程」的完整主文案（九语闭集）。
pub fn stems_no_project_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "分轨导出没有开始：当前没有打开工程。请先打开或新建工程，再回来导出分轨。",
        EnUs => {
            "Stem export didn't start: no project is open. Open or create a project, then export stems again."
        }
        FrFr => {
            "L'export des stems n'a pas démarré : aucun projet n'est ouvert. Ouvrez ou créez un projet, puis relancez l'export des stems."
        }
        EsEs => {
            "La exportación de stems no comenzó: no hay ningún proyecto abierto. Abre o crea un proyecto y vuelve a exportar los stems."
        }
        PtBr => {
            "A exportação de stems não começou: nenhum projeto está aberto. Abra ou crie um projeto e exporte os stems novamente."
        }
        JaJp => {
            "ステム書き出しは開始されませんでした：プロジェクトが開かれていません。プロジェクトを開くか新規作成してから、もう一度ステムを書き出してください。"
        }
        KoKr => {
            "스템 내보내기가 시작되지 않았습니다. 열린 프로젝트가 없습니다. 프로젝트를 열거나 새로 만든 뒤 다시 스템을 내보내세요."
        }
        RuRu => {
            "Экспорт стемов не начался: проект не открыт. Откройте или создайте проект, затем снова запустите экспорт стемов."
        }
        DeDe => {
            "Stem-Export nicht gestartet: Kein Projekt geöffnet. Öffne oder erstelle ein Projekt und starte den Stem-Export erneut."
        }
    }
}

/// T-FIX-912：分轨渲染失败的主文案（九语闭集）。
pub fn stems_render_failure_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => {
            "分轨导出没有完成：工程和原文件没有被改动。请先重试；若仍失败，可先导出 WAV 检查，或确认分轨输出目录可写。"
        }
        EnUs => {
            "Stem export didn't finish: the project and source files were not changed. Try again; if it still fails, export a WAV to check, or make sure the stems output folder is writable."
        }
        FrFr => {
            "L'export des stems n'a pas abouti : le projet et les fichiers sources n'ont pas été modifiés. Réessayez ; si l'échec persiste, exportez un WAV pour vérifier ou assurez-vous que le dossier de sortie des stems est accessible en écriture."
        }
        EsEs => {
            "La exportación de stems no terminó: el proyecto y los archivos originales no se modificaron. Reinténtalo; si sigue fallando, exporta un WAV para comprobarlo o asegúrate de que la carpeta de salida de stems tenga permiso de escritura."
        }
        PtBr => {
            "A exportação de stems não foi concluída: o projeto e os arquivos originais não foram alterados. Tente novamente; se ainda falhar, exporte um WAV para verificar ou confirme se a pasta de saída dos stems permite gravação."
        }
        JaJp => {
            "ステム書き出しは完了しませんでした：プロジェクトと元ファイルは変更されていません。もう一度試してください。それでも失敗する場合は、WAV を書き出して確認するか、ステムの出力先フォルダーに書き込み権限があるか確認してください。"
        }
        KoKr => {
            "스템 내보내기가 완료되지 않았습니다. 프로젝트와 원본 파일은 변경되지 않았습니다. 다시 시도하세요. 계속 실패하면 WAV로 내보내 확인하거나 스템 출력 폴더에 쓰기 권한이 있는지 확인하세요."
        }
        RuRu => {
            "Экспорт стемов не завершён: проект и исходные файлы не изменены. Повторите попытку; если ошибка остаётся, экспортируйте WAV для проверки или убедитесь, что папка вывода стемов доступна для записи."
        }
        DeDe => {
            "Stem-Export nicht abgeschlossen: Projekt und Quelldateien wurden nicht verändert. Versuche es erneut; falls es weiter fehlschlägt, exportiere eine WAV zur Kontrolle oder prüfe, ob der Stem-Ausgabeordner beschreibbar ist."
        }
    }
}

/// T-FIX-2005079：分轨落点冲突的人话主文案（九语闭集）。
#[must_use]
pub fn stems_conflict_message(
    lang: crate::cli::Language,
    first_conflict: &str,
    count: usize,
    dir: &std::path::Path,
) -> String {
    let dir = dir.display();
    crate::l9!(lang; format!( "分轨导出没有完成：输出目录里已有同名文件，没有覆盖、也没有写半成品。首个冲突：{first_conflict}（共 {count} 个）。请先移走这些文件，或换一个空目录后重试。输出目录：{dir}" ); format!( "Stem export didn't finish: the output folder already has files with the same names. Nothing was overwritten and no partial batch was written. First conflict: {first_conflict} ({count} total). Move those files away, or pick an empty folder and retry. Output folder: {dir}" ); format!( "L'export des stems n'a pas abouti : le dossier de sortie contient déjà des fichiers portant les mêmes noms. Rien n'a été écrasé et aucune demi-bonne n'a été écrite. Premier conflit : {first_conflict} ({count} au total). Déplacez ces fichiers ou choisissez un dossier vide, puis réessayez. Dossier de sortie : {dir}" ); format!( "La exportación de stems no terminó: la carpeta de salida ya contiene archivos con los mismos nombres. No se sobrescribió nada ni se escribió un lote parcial. Prima conflicto: {first_conflict} ({count} en total). Mueve esos archivos o elige una carpeta vacía y reinténtalo. Carpeta de salida: {dir}" ); format!( "A exportação de stems não foi concluída: a pasta de saída já tem arquivos com os mesmos nomes. Nada foi sobrescrito e nenhum lote parcial foi gravado. Primeiro conflito: {first_conflict} ({count} no total). Mova esses arquivos ou escolha uma pasta vazia e tente novamente. Pasta de saída: {dir}" ); format!( "ステム書き出しは完了しませんでした：出力先フォルダーに同名ファイルがあります。上書きも中途半端な書き込みもしていません。最初の衝突：{first_conflict}（全 {count} 件）。これらのファイルを移すか、空のフォルダーを選んで再試行してください。出力先：{dir}" ); format!( "스템 내보내기가 완료되지 않았습니다: 출력 폴더에 같은 이름의 파일이 이미 있습니다. 덮어쓰지 않았고 일부만 기록하지도 않았습니다. 첫 충돌: {first_conflict} (총 {count}개). 해당 파일을 옮기거나 빈 폴더를 골라 다시 시도하세요. 출력 폴더: {dir}" ); format!( "Экспорт стемов не завершён: в папке вывода уже есть файлы с теми же именами. Ничего не перезаписано и частичный набор не записан. Первый конфликт: {first_conflict} (всего {count}). Перенесите эти файлы или выберите пустую папку и повторите. Папка вывода: {dir}" ); format!( "Stem-Export nicht abgeschlossen: Im Ausgabeordner liegen bereits Dateien mit denselben Namen. Nichts wurde überschrieben, kein Teilbatch geschrieben. Erster Konflikt: {first_conflict} ({count} insgesamt). Verschiebe diese Dateien oder wähle einen leeren Ordner und versuche es erneut. Ausgabeordner: {dir}" ))
}

/// T-FIX-2005079：冲突横幅上「打开分轨输出目录」的按钮文案（九语闭集）。
#[must_use]
pub fn stems_open_dir_action_label(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "打开分轨目录"; "Open stems folder"; "Ouvrir le dossier"; "Abrir carpeta"; "Abrir pasta"; "出力先を開く"; "출력 폴더 열기"; "Открыть папку"; "Ordner öffnen")
}

/// T-FIX-2005079：冲突失败的结构化回执字段（纯函数；判据见同名单元测试）。
pub(super) fn stems_conflict_receipt_fields(
    details: &crate::export_stems::StemConflictDetails,
    dir: &std::path::Path,
    code: &str,
    human: &str,
) -> Vec<String> {
    let field = |value: &str| value.replace('"', "'").replace('\n', " ");
    vec![
        "outcome=error".to_owned(),
        format!("error={code}"),
        format!("message=\"{}\"", field(human)),
        format!("dir={}", dir.display()),
        format!("conflicts={}", details.count),
        format!(
            "conflicting_paths=\"{}\"",
            field(&details.paths.join(" | "))
        ),
        format!(
            "first_conflict=\"{}\"",
            field(details.paths.first().map_or("", String::as_str))
        ),
        format!("hint=\"{}\"", field(&details.hint)),
        format!("why=\"{}\"", field(&details.why)),
    ]
}

/// T-FIX-2016186：首条分轨完成前显示 0/N 的当前阶段（九语闭集）。
pub fn stems_progress_preparing_label(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "准备中：全工程基准渲染"; "preparing: full-project basis render"; "préparation : rendu de base du projet entier"; "preparando: render base del proyecto completo"; "preparando: render base do projeto completo"; "準備中：全工程ベースレンダリング"; "준비 중: 전체 프로젝트 기준 렌더링"; "подготовка: базовый рендер всего проекта"; "Vorbereitung: Basis-Render des Gesamtprojekts")
}

/// T-FIX-936：分轨导出在途进度的计数读数（九语闭集；动态拼串）。
#[must_use]
pub fn stems_progress_text(
    lang: crate::cli::Language,
    done: usize,
    total: usize,
    current: Option<&str>,
) -> String {
    let base = crate::l9!(lang; format!("正在导出分轨 {done}/{total}"); format!("Exporting stems {done}/{total}"); format!("Export des stems {done}/{total}"); format!("Exportando stems {done}/{total}"); format!("Exportando stems {done}/{total}"); format!("ステム書き出し中 {done}/{total}"); format!("스템 내보내기 {done}/{total}"); format!("Экспорт стемов {done}/{total}"); format!("Stem-Export {done}/{total}"));
    match current {
        Some(name) => format!("{base} · {name}"),
        None => base,
    }
}

/// T-FIX-2016751：逐轨进度读数（第 n/N 条 + 当前轨名）；百分比由
/// [`report_stems_progress_with_track`] 用轨内帧数折算后追加，首轨渲染期间
/// 也会前进，不再长期停在 0%。
#[must_use]
pub fn stems_progress_text_with_track(
    lang: crate::cli::Language,
    done: usize,
    total: usize,
    current: Option<&str>,
) -> String {
    if done == 0 && current.is_none() {
        // T-FIX-2020660：preparing 点名全工程基准渲染，并给出总渲染次数
        // （基准 1 次 + 逐轨 N 次），百分比口径与此一致。
        let renders = total.saturating_add(1);
        return crate::l9!(lang; format!("正在导出分轨 0/{total} · 准备中：全工程基准渲染（共 {renders} 次渲染）"); format!("Exporting stems 0/{total} · preparing: full-project basis render ({renders} renders total)"); format!("Export des stems 0/{total} · préparation : rendu de base du projet entier ({renders} rendus au total)"); format!("Exportando stems 0/{total} · preparando: render base del proyecto completo ({renders} renders en total)"); format!("Exportando stems 0/{total} · preparando: render base do projeto completo ({renders} renders no total)"); format!("ステム書き出し 0/{total} · 準備中：全工程ベースレンダリング（全 {renders} 回）"); format!("스템 내보내기 0/{total} · 준비 중: 전체 프로젝트 기준 렌더링(총 {renders}회)"); format!("Экспорт стемов 0/{total} · подготовка: базовый рендер всего проекта (всего рендеров: {renders})"); format!("Stem-Export 0/{total} · Vorbereitung: Basis-Render des Gesamtprojekts ({renders} Renders insgesamt)"));
    }
    let index = done.saturating_add(1).min(total.max(1));
    let base = crate::l9!(lang; format!("正在导出分轨 第 {index}/{total} 条"); format!("Exporting stem {index}/{total}"); format!("Export du stem {index}/{total}"); format!("Exportando stem {index}/{total}"); format!("Exportando stem {index}/{total}"); format!("ステム書き出し中 {index}/{total}"); format!("스템 내보내기 {index}/{total}"); format!("Экспорт стема {index}/{total}"); format!("Stem-Export {index}/{total}"));
    match current {
        Some(name) => format!("{base} · {name}"),
        None => base,
    }
}

/// T-FIX-2003176：分轨导出在途时再次触发的拒绝文案（九语闭集）。
pub fn stems_export_in_progress_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "分轨导出正在进行中，请等这次完成或先取消。",
        EnUs => "A stem export is already in progress. Wait for it to finish or cancel it first.",
        FrFr => "Un export de stems est déjà en cours. Attendez la fin ou annulez-le d'abord.",
        EsEs => {
            "Ya hay una exportación de stems en curso. Espera a que termine o cancélala primero."
        }
        PtBr => "Já existe uma exportação de stems em andamento. Aguarde ou cancele primeiro.",
        JaJp => "ステム書き出しは実行中です。完了を待つか、先にキャンセルしてください。",
        KoKr => "스템 내보내기가 이미 진행 중입니다. 완료될 때까지 기다리거나 먼저 취소하세요.",
        RuRu => "Экспорт стемов уже выполняется. Дождитесь завершения или сначала отмените его.",
        DeDe => "Ein Stem-Export läuft bereits. Warte auf das Ende oder brich ihn zuerst ab.",
    }
}

/// T-FIX-2003176：用户按下停止后的中性在途文案（九语闭集）。
pub fn stems_cancel_requested_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "正在取消分轨导出…（已完成的文件会保留）"; "Cancelling stem export… (finished stems will be kept)"; "Annulation de l'export des stems… (les stems terminés seront conservés)"; "Cancelando la exportación de stems… (los stems terminados se conservarán)"; "Cancelando a exportação de stems… (os stems concluídos serão mantidos)"; "ステム書き出しをキャンセル中…（完了済みのファイルは保持されます）"; "스템 내보내기를 취소하는 중… (완료된 파일은 유지됩니다)"; "Отмена экспорта стемов… (завершённые стемы сохранятся)"; "Stem-Export wird abgebrochen… (fertige Stems bleiben erhalten)")
}

/// T-FIX-2016751：取消已受理、但 worker 还没进入渲染时的明确回执。
pub fn stems_cancel_not_started_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "分轨导出已取消（尚未开始渲染，未生成任何文件）"; "Stem export cancelled before rendering started; no files were written"; "Export des stems annulé avant le début du rendu ; aucun fichier écrit"; "Exportación de stems cancelada antes de renderizar; no se escribió ningún archivo"; "Exportação de stems cancelada antes da renderização; nenhum ficheiro foi escrito"; "ステム書き出しはレンダリング開始前にキャンセルされ、ファイルは作成されていません"; "스템 내보내기가 렌더링 시작 전에 취소되어 파일이 생성되지 않았습니다"; "Экспорт стемов отменён до начала рендеринга; файлы не созданы"; "Stem-Export vor dem Rendern abgebrochen; es wurden keine Dateien geschrieben")
}

/// T-FIX-2003176：无在途批次时按停止的提示（九语闭集）。
pub fn stems_not_in_progress_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "分轨导出已经结束，没有可取消的任务。"; "The stem export has already ended; there is nothing to cancel."; "L'export des stems est déjà terminé ; rien à annuler."; "La exportación de stems ya terminó; no hay nada que cancelar."; "A exportação de stems já terminou; não há nada para cancelar."; "ステム書き出しはすでに終了しています。キャンセルする処理はありません。"; "스템 내보내기가 이미 끝났습니다. 취소할 작업이 없습니다."; "Экспорт стемов уже завершён; отменять нечего."; "Der Stem-Export ist bereits beendet; es gibt nichts abzubrechen.")
}

/// T-FIX-2016185：分轨覆盖确认被取消后的常驻回执（九语闭集）。
pub fn stems_overwrite_cancelled_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "已取消分轨导出：未覆盖任何文件，原有文件保持不变。"; "Stem export cancelled: no files were overwritten; existing files are unchanged."; "Export des stems annulé : aucun fichier n'a été remplacé ; les fichiers existants sont inchangés."; "Exportación de stems cancelada: no se sobrescribió ningún archivo; los archivos existentes no cambiaron."; "Exportação de stems cancelada: nenhum arquivo foi sobrescrito; os arquivos existentes permanecem inalterados."; "ステム書き出しをキャンセルしました：ファイルは上書きされず、既存ファイルはそのままです。"; "스템 내보내기를 취소했습니다: 파일을 덮어쓰지 않았으며 기존 파일은 그대로입니다."; "Экспорт стемов отменён: ни один файл не перезаписан, существующие файлы не изменены."; "Stem-Export abgebrochen: Es wurden keine Dateien überschrieben; vorhandene Dateien bleiben unverändert.")
}

/// T-FIX-2005130：分轨导出成功后的常驻人话行（九语闭集，动态拼数）。
/// T-FIX-2016300：通道条忽略的双计数与设备名清单由
/// [`crate::export_stems::strip_warning_status_clause`] 追加（同一口径，单一定义）。
pub fn stems_success_message(
    lang: crate::cli::Language,
    stems: usize,
    skipped: usize,
    dir: &std::path::Path,
    manifest: &std::path::Path,
    strip_warnings: &[yeban_mcp::domain::stems::StripWarning],
) -> String {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    let d = dir.display();
    // T-FIX-2019828 F-02：成功回执附 manifest 路径（逐条/跳过原因的明细入口，
    // 九语闭集同步；路径来自报告 manifest_path 单一定义）。
    let m = manifest.display();
    let base = match lang {
        ZhCn => format!("分轨导出完成 · {stems} 条（跳过 {skipped} 条） → {d} · 清单 {m}"),
        EnUs => {
            format!("Stem export complete · {stems} stems ({skipped} skipped) → {d} · manifest {m}")
        }
        FrFr => {
            format!(
                "Export des stems terminé · {stems} stems ({skipped} ignorés) → {d} · manifeste {m}"
            )
        }
        EsEs => {
            format!(
                "Exportación de stems completada · {stems} stems ({skipped} omitidos) → {d} · manifiesto {m}"
            )
        }
        PtBr => {
            format!(
                "Exportação de stems concluída · {stems} stems ({skipped} ignorados) → {d} · manifesto {m}"
            )
        }
        JaJp => format!(
            "ステム書き出し完了 · {stems} 件（スキップ {skipped} 件） → {d} · マニフェスト {m}"
        ),
        KoKr => {
            format!("스템 내보내기 완료 · {stems}개 (건너뜀 {skipped}개) → {d} · 매니페스트 {m}")
        }
        RuRu => format!(
            "Экспорт стемов завершён · {stems} шт. (пропущено {skipped}) → {d} · манифест {m}"
        ),
        DeDe => format!(
            "Stem-Export abgeschlossen · {stems} Stems ({skipped} übersprungen) → {d} · Manifest {m}"
        ),
    };
    format!(
        "{base}{}",
        crate::export_stems::strip_warning_status_clause(lang, strip_warnings)
    )
}

/// T-FIX-2016300：分轨导出成功后的**唯一**可见反馈——常驻状态行写双计数与设备名，
/// toast 只放短摘要，「复制详情」按钮携带整条通道条忽略明细（reason + 每台参数）。
/// 状态行/toast/明细三处都来自 [`crate::export_stems`] 的同一批纯函数。
pub fn report_stems_export_success(
    ui: &MainWindow,
    lang: crate::cli::Language,
    report: &crate::export_stems::ExportStemsReport,
    dir: &std::path::Path,
) {
    let pending_count = report
        .pending_disclosure
        .as_ref()
        .map_or(0, |pending| pending.count);
    ui.set_module_status_text(
        crate::open::append_export_pending_warning(
            &stems_success_message(
                lang,
                report.stems.len(),
                report.skipped.len(),
                dir,
                &report.manifest_path,
                &report.strip_warnings,
            ),
            pending_count,
            lang,
        )
        .into(),
    );
    report_export_success(
        ui,
        &crate::open::append_export_pending_warning(
            &crate::export_stems::toast_message(report, dir),
            pending_count,
            lang,
        ),
    );
    if report.strip_warnings.is_empty() {
        return;
    }
    let detail = report
        .strip_warnings
        .iter()
        .map(crate::export_stems::strip_warning_line)
        .collect::<Vec<_>>()
        .join("\n");
    ui.set_toast_action_label(crate::tr!("复制详情").into());
    ui.set_toast_action_visible(true);
    ui.set_toast_action_copies_details(true);
    ui.set_toast_detail_text(detail.into());
}

/// T-FIX-2005130：分轨导出失败的人话行（九语闭集；在既有完整失败文案后补
pub fn stems_failure_message(lang: crate::cli::Language, reason: &str) -> String {
    let one_line = reason.replace(['\n', '\r'], " ");
    let mut short: String = one_line.chars().take(240).collect();
    if one_line.chars().count() > 240 {
        short.push('…');
    }
    let base = stems_render_failure_message(lang);
    let label = crate::l9!(lang => "原因"; "Reason"; "Cause"; "Causa"; "Causa"; "原因"; "원인"; "Причина"; "Grund");
    format!("{base} {label}：{short}")
}

/// T-FIX-2003176：取消终局的人话行（九语闭集，动态拼数）。
/// T-FIX-2016182：取消时本批零提交，文案明写“旧文件未改动”。
pub fn stems_cancelled_message(
    lang: crate::cli::Language,
    completed: usize,
    missing: usize,
    dir: &std::path::Path,
) -> String {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    let d = dir.display();
    match lang {
        ZhCn => format!(
            "分轨导出已取消 · 已完成 {completed} 条，缺少 {missing} 条 · 旧文件未改动 · {d}"
        ),
        EnUs => format!(
            "Stem export cancelled · {completed} completed, {missing} missing · existing files unchanged · {d}"
        ),
        FrFr => {
            format!(
                "Export des stems annulé · {completed} terminés, {missing} manquants · fichiers existants inchangés · {d}"
            )
        }
        EsEs => format!(
            "Exportación de stems cancelada · {completed} completados, {missing} faltantes · archivos existentes sin cambios · {d}"
        ),
        PtBr => format!(
            "Exportação de stems cancelada · {completed} concluídos, {missing} ausentes · ficheiros existentes inalterados · {d}"
        ),
        JaJp => format!(
            "ステム書き出しをキャンセルしました · 完了 {completed} 件、未完了 {missing} 件 · 既存ファイルは変更されていません · {d}"
        ),
        KoKr => {
            format!(
                "스템 내보내기가 취소되었습니다 · 완료 {completed}개, 누락 {missing}개 · 기존 파일이 변경되지 않았습니다 · {d}"
            )
        }
        RuRu => format!(
            "Экспорт стемов отменён · готово {completed}, отсутствует {missing} · существующие файлы не изменены · {d}"
        ),
        DeDe => format!(
            "Stem-Export abgebrochen · {completed} fertig, {missing} fehlend · bestehende Dateien unverändert · {d}"
        ),
    }
}

/// 导出在途的起始文案（九语闭集；容器由对话框选定，此处不点名容器）。
pub fn export_progress_start_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "正在导出音频…"; "Exporting audio…"; "Export audio en cours…"; "Exportando audio…"; "Exportando áudio…"; "音声を書き出し中…"; "오디오 내보내는 중…"; "Экспорт аудио…"; "Audio-Export läuft…")
}

/// 导出渲染进行中的"已耗时"人话文案（T-FIX-2004932 重做；容器不点名，九语闭集）。
pub fn export_progress_elapsed_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "正在导出音频…（已进行 {} 秒）"; "Exporting audio… ({} s elapsed)"; "Export audio en cours… ({} s écoulées)"; "Exportando audio… ({} s transcurridos)"; "Exportando áudio… ({} s decorridos)"; "音声を書き出し中…（経過 {} 秒）"; "오디오 내보내는 중… ({}초 경과)"; "Экспорт аудио… (прошло {} с)"; "Audio-Export läuft… ({} s vergangen)")
}

/// WAV 渲染期的省时进度 ticker（T-FIX-2004932 重做 T-FIX-2003132 的 WAV 一半）。
pub(super) fn spawn_wav_progress_ticker(
    weak: slint::Weak<MainWindow>,
    target: std::path::PathBuf,
    stop: std::sync::Arc<ProgressStop>,
    progress: std::sync::Arc<crate::export_wav::WavRenderProgress>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // Batch 16 #19：200ms 轮询并在百分比或秒数变化时刷新，消除 2 秒长间隔导致的尾段卡顿观感。
        let tick = std::time::Duration::from_millis(200);
        let started = std::time::Instant::now();
        let mut last_report = started;
        let mut last_elapsed = 0u64;
        let mut last_percent: Option<u8> = None;
        loop {
            let guard = stop
                .stopped
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *guard {
                break;
            }
            let remaining = tick.saturating_sub(last_report.elapsed());
            let (guard, _) = stop
                .wake
                .wait_timeout(guard, remaining.max(std::time::Duration::from_millis(1)))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *guard {
                break;
            }
            drop(guard);
            if last_report.elapsed() < tick {
                continue;
            }
            last_report = std::time::Instant::now();
            let elapsed = started.elapsed().as_secs();
            let percent = progress.percent();
            if elapsed == last_elapsed && percent == last_percent {
                continue;
            }
            last_elapsed = elapsed;
            last_percent = percent;
            let target = target.clone();
            let lang = current_language();
            let elapsed_line =
                export_progress_elapsed_message(lang).replace("{}", &elapsed.to_string());
            let line = match percent {
                Some(percent) => format!("{elapsed_line} · {percent}% · {}", target.display()),
                None => format!("{elapsed_line} · {}", target.display()),
            };
            let receipt = wav_progress_receipt(&target, percent);
            let percent_for_ui = percent.map_or(-1, i32::from);
            if weak
                .upgrade_in_event_loop(move |ui| {
                    // 迟到 tick 不得把已收口的终局回执覆回 in-progress。
                    if !super::exports_library::WAV_EXPORT_IN_FLIGHT
                        .load(std::sync::atomic::Ordering::SeqCst)
                    {
                        return;
                    }
                    ui.set_module_status_text(line.into());
                    ui.set_module_status(receipt.into());
                    ui.set_export_wav_progress(percent_for_ui);
                })
                .is_err()
            {
                break;
            }
        }
    })
}

/// L-09：WAV 进度 ticker 的停止/唤醒状态（Mutex + Condvar，替代 50 ms 轮询）。
#[derive(Default)]
pub(super) struct ProgressStop {
    pub(super) stopped: std::sync::Mutex<bool>,
    pub(super) wake: std::sync::Condvar,
}

impl ProgressStop {
    pub(super) fn stop(&self) {
        let mut stopped = self
            .stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *stopped = true;
        self.wake.notify_all();
    }
}

/// 导出正在渲染时尝试修改导出范围/时长/自定义起止的响亮拒绝文案（九语闭集）。
/// T-FIX-2020951：渲染任务按启动时的范围帧数快照在跑，新输入绝不能被界面接受。
pub fn export_range_locked_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "导出正在进行中：导出范围与时长已锁定为本次任务，完成或取消后才能修改。",
        EnUs => {
            "An export is in progress: the export range and duration are locked to this job until it finishes or is cancelled."
        }
        FrFr => {
            "Un export est en cours : la plage et la durée d'export sont verrouillées pour cette tâche jusqu'à sa fin ou son annulation."
        }
        EsEs => {
            "Hay una exportación en curso: el rango y la duración de exportación están bloqueados para esta tarea hasta que termine o se cancele."
        }
        PtBr => {
            "Há uma exportação em andamento: o intervalo e a duração da exportação estão bloqueados para esta tarefa até que ela termine ou seja cancelada."
        }
        JaJp => {
            "書き出しが進行中です：この書き出しの範囲と長さは固定されており、完了またはキャンセルするまで変更できません。"
        }
        KoKr => {
            "내보내기가 진행 중입니다. 이번 작업의 내보내기 범위와 길이는 완료하거나 취소할 때까지 잠겨 있습니다."
        }
        RuRu => {
            "Экспорт выполняется: диапазон и длительность экспорта зафиксированы до его завершения или отмены."
        }
        DeDe => {
            "Ein Export läuft: Exportbereich und -dauer sind bis zum Abschluss oder Abbruch an diesen Vorgang gebunden."
        }
    }
}

/// T-FIX-2020951：导出在途期间任何范围/时长编辑尝试都只发错误 toast，
/// 不改写正在导出的回执/读数（避免覆盖进度或制造同屏矛盾）。返回 true 表示已拒绝。
pub(super) fn reject_export_range_edit_while_exporting(ui: &MainWindow) -> bool {
    if !ui.get_export_wav_exporting() {
        return false;
    }
    let msg = export_range_locked_message(current_language());
    crate::toast::notify(ui, msg, true);
    ui.set_show_floating_toast(true);
    true
}

/// 导出正在进行中时的重复点击文案（九语闭集；容器不点名）。
pub fn export_in_progress_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "导出正在进行中，请等这次完成后再导出。",
        EnUs => "An export is already in progress. Wait for it to finish before exporting again.",
        FrFr => "Un export est déjà en cours. Attendez sa fin avant d'en relancer un.",
        EsEs => "Ya hay una exportación en curso. Espera a que termine antes de exportar de nuevo.",
        PtBr => {
            "Já há uma exportação em andamento. Aguarde a conclusão antes de exportar novamente."
        }
        JaJp => "書き出しが進行中です。完了してからもう一度実行してください。",
        KoKr => "내보내기가 진행 중입니다. 완료된 뒤 다시 내보내세요.",
        RuRu => "Экспорт уже выполняется. Дождитесь завершения и повторите.",
        DeDe => "Ein Export läuft bereits. Warte den Abschluss ab, bevor du erneut exportierst.",
    }
}

/// WAV 导出在途结构化回执（T-FIX-2006354）。
#[must_use]
pub fn wav_progress_receipt(target: &std::path::Path, percent: Option<u8>) -> String {
    let mut fields = vec![
        "outcome=in-progress".to_owned(),
        "stage=rendering".to_owned(),
        format!("path={}", target.display()),
    ];
    if let Some(percent) = percent {
        fields.push(format!("percent={percent}"));
    }
    module_receipt("export-wav", &fields)
}

/// WAV 导出的**在途**写点（T-FIX-1163，与 [`report_stems_progress`] 同款口径）。
pub fn report_wav_progress(ui: &MainWindow, target: &std::path::Path) {
    let receipt = wav_progress_receipt(target, Some(0));
    ui.set_module_status(receipt.into());
    ui.set_module_status_text(
        format!(
            "{} · {}",
            export_progress_start_message(current_language()),
            target.display()
        )
        .into(),
    );
    ui.set_module_status_succeeded(true);
}

/// T-FIX-2003920：MIDI 导出的在途结构化回执（纯函数，判据直接断言它）。
#[must_use]
pub fn midi_export_progress_receipt(target: &std::path::Path) -> String {
    module_receipt(
        "export-midi",
        &[
            "outcome=in-progress".to_owned(),
            "stage=serializing".to_owned(),
            format!("path={}", target.display()),
        ],
    )
}

/// MIDI 导出的**在途**写点：结构化回执 ＋ 可见人话行（九语闭集）。
pub fn report_midi_export_progress(ui: &MainWindow, target: &std::path::Path) {
    ui.set_module_status(midi_export_progress_receipt(target).into());
    ui.set_module_status_text(
        format!(
            "{} · {}",
            midi_progress_start_message(current_language()),
            target.display()
        )
        .into(),
    );
    ui.set_module_status_succeeded(true);
}

/// 在途人话行（九语闭集）。
#[must_use]
pub fn midi_progress_start_message(lang: crate::cli::Language) -> &'static str {
    crate::l9!(lang => "正在导出 MIDI…"; "Exporting MIDI…"; "Export MIDI en cours…"; "Exportando MIDI…"; "Exportando MIDI…"; "MIDI を書き出し中…"; "MIDI 내보내는 중…"; "Экспорт MIDI…"; "MIDI-Export läuft…")
}

/// MIDI 导出已在途时的重复点击文案（九语闭集）：说明状态 ＋ 下一步，⛔ 不静默丢弃。
#[must_use]
pub fn midi_export_in_progress_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "导出 MIDI 正在进行中，请等这次完成后再导出。",
        EnUs => {
            "A MIDI export is already in progress. Wait for it to finish before exporting again."
        }
        FrFr => "Un export MIDI est déjà en cours. Attendez sa fin avant d'en relancer un.",
        EsEs => {
            "Ya hay una exportación MIDI en curso. Espera a que termine antes de exportar de nuevo."
        }
        PtBr => {
            "Já há uma exportação MIDI em andamento. Aguarde a conclusão antes de exportar novamente."
        }
        JaJp => "MIDI の書き出しが進行中です。完了してからもう一度実行してください。",
        KoKr => "MIDI 내보내기가 진행 중입니다. 완료된 뒤 다시 내보내세요.",
        RuRu => "Экспорт MIDI уже выполняется. Дождитесь завершения и повторите.",
        DeDe => {
            "Ein MIDI-Export läuft bereits. Warte den Abschluss ab, bevor du erneut exportierst."
        }
    }
}

/// T-FIX-936：分轨输出目录建不出来的主文案（九语闭集）。
pub fn stems_mkdir_failure_message(lang: crate::cli::Language) -> &'static str {
    use crate::cli::Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
    match lang {
        ZhCn => "分轨导出没有开始：无法创建分轨输出目录。请确认输出目录可写，或换一个位置再试。",
        EnUs => {
            "Stem export didn't start: the stems output folder couldn't be created. Make sure the output folder is writable, or try another location."
        }
        FrFr => {
            "L'export des stems n'a pas démarré : impossible de créer le dossier de sortie des stems. Vérifiez que le dossier de sortie est accessible en écriture, ou essayez un autre emplacement."
        }
        EsEs => {
            "La exportación de stems no comenzó: no se pudo crear la carpeta de salida de stems. Asegúrate de que la carpeta de salida tenga permiso de escritura o prueba otra ubicación."
        }
        PtBr => {
            "A exportação de stems não começou: não foi possível criar a pasta de saída de stems. Confirme se a pasta de saída permite escrita ou tente outro local."
        }
        JaJp => {
            "ステム書き出しは開始されませんでした：ステムの出力先フォルダーを作成できませんでした。出力先フォルダーに書き込み権限があるか確認するか、別の場所をお試しください。"
        }
        KoKr => {
            "스템 내보내기가 시작되지 않았습니다. 스템 출력 폴더를 만들 수 없습니다. 출력 폴더에 쓰기 권한이 있는지 확인하거나 다른 위치를 시도하세요."
        }
        RuRu => {
            "Экспорт стемов не начался: не удалось создать папку вывода стемов. Убедитесь, что папка вывода доступна для записи, или попробуйте другое место."
        }
        DeDe => {
            "Stem-Export nicht gestartet: Der Stem-Ausgabeordner konnte nicht erstellt werden. Prüfe, ob der Ausgabeordner beschreibbar ist, oder versuche einen anderen Ort."
        }
    }
}

/// ⭐ T-FIX-1081：一条下载中的**全局在途状态**（纯函数，判据钉文案与字段）。
#[must_use]
pub fn demo_download_in_progress_status(
    title: &str,
    received: u64,
    total: Option<u64>,
) -> (String, String) {
    use crate::startup_chooser::DemoDownloadState;
    let progress = DemoDownloadState::Downloading {
        received,
        total,
        bytes_per_sec: None,
        eta_secs: None,
    }
    .progress_text();
    let human = format!(
        "正在下载演示工程「{title}」：{progress}（可在「演示工程」页选中当前条目后点「取消」停止下载）"
    );
    let field_title = title.replace(':', "_").replace('"', "'");
    let total_field = total.map_or_else(|| "unknown".to_owned(), |bytes| bytes.to_string());
    let receipt = module_receipt(
        "demo-download",
        &[
            "outcome=in-progress".to_owned(),
            format!("demo={field_title}"),
            format!("received={received}"),
            format!("total={total_field}"),
            "cancel=startup-demo-cancel-download-button".to_owned(),
        ],
    );
    (receipt, human)
}

/// 分轨导出在途进度写点（T-FIX-936：常驻状态行 ＋ 结构化回执，⛔ 不走 toast）。
pub fn report_stems_progress(ui: &MainWindow, text: &str, done: usize, total: usize) {
    report_stems_progress_with_track(ui, text, done, total, 0, 0, false, None);
}

/// T-FIX-2020660：由已用秒数与整批百分比粗估剩余秒数（向上取整）；
/// 百分比为 0/未知或已完成时不编造 ETA。
#[must_use]
pub fn stems_eta_seconds(elapsed_secs: u64, percent: i32) -> Option<u64> {
    if percent <= 0 || percent >= 100 {
        return None;
    }
    let percent = u64::try_from(percent).ok()?;
    Some(elapsed_secs.saturating_mul(100 - percent).div_ceil(percent))
}

/// T-FIX-2020660：进度状态行的已用/ETA 后缀（九语闭集）；无已用时间时为空。
#[must_use]
pub fn stems_progress_timing_suffix(
    lang: crate::cli::Language,
    elapsed: Option<std::time::Duration>,
    percent: i32,
) -> String {
    let Some(elapsed) = elapsed else {
        return String::new();
    };
    let secs = elapsed.as_secs();
    match stems_eta_seconds(secs, percent) {
        Some(eta) => {
            crate::l9!(lang; format!(" · 已用 {secs} 秒 · 预计剩余约 {eta} 秒"); format!(" · {secs}s elapsed · ETA ~{eta}s"); format!(" · {secs} s écoulées · reste ~{eta} s"); format!(" · {secs} s transcurridos · quedan ~{eta} s"); format!(" · {secs} s decorridos · restam ~{eta} s"); format!(" · 経過 {secs} 秒 · 残り約 {eta} 秒"); format!(" · {secs}초 경과 · 약 {eta}초 남음"); format!(" · прошло {secs} с · осталось ~{eta} с"); format!(" · {secs} s vergangen · noch ~{eta} s"))
        }
        None => {
            crate::l9!(lang; format!(" · 已用 {secs} 秒"); format!(" · {secs}s elapsed"); format!(" · {secs} s écoulées"); format!(" · {secs} s transcurridos"); format!(" · {secs} s decorridos"); format!(" · 経過 {secs} 秒"); format!(" · {secs}초 경과"); format!(" · прошло {secs} с"); format!(" · {secs} s vergangen"))
        }
    }
}

/// T-FIX-2016751：带轨内帧数的分轨在途进度写点；整批百分比把当前轨的
/// 完成帧折算进去（首轨渲染期间也前进），回执行仍只记 done/total。
/// `track_active` 区分预渲染（整工程基线，`current=None`）与逐轨渲染。
/// T-FIX-2020660：百分比标注为整批口径（基准 + 逐轨共 N+1 次渲染），
/// 并附已用时间与粗估 ETA。
#[allow(clippy::too_many_arguments)]
pub fn report_stems_progress_with_track(
    ui: &MainWindow,
    text: &str,
    done: usize,
    total: usize,
    track_done: u64,
    track_total: u64,
    track_active: bool,
    elapsed: Option<std::time::Duration>,
) {
    let percent = yeban_mcp::domain::stems::StemProgress {
        done,
        total,
        current: track_active.then(String::new),
        track_done,
        track_total,
    }
    .percent();
    let receipt = module_receipt(
        "export-stems",
        &[
            "outcome=in-progress".to_owned(),
            format!("done={done}"),
            format!("total={total}"),
        ],
    );
    ui.set_module_status(receipt.into());
    if percent >= 0 {
        let lang = current_language();
        let overall = crate::l9!(lang => "整批"; "overall"; "global"; "total"; "geral"; "全体"; "전체"; "всего"; "gesamt");
        let timing = stems_progress_timing_suffix(lang, elapsed, percent);
        ui.set_module_status_text(format!("{text} · {overall} {percent}%{timing}").into());
    } else {
        ui.set_module_status_text(text.into());
    }
    ui.set_module_status_progress(percent);
    ui.set_module_status_succeeded(true);
}

/// T-FIX-912：模块失败的**唯一写点**（结构化回执 ＋ 人话回执行 ＋ 常驻错误提示条）。
pub fn report_module_failure(
    ui: &MainWindow,
    action: &str,
    code: &str,
    human: &str,
    detail: Option<&str>,
) {
    let mut fields = module_error_fields(code, human);
    if let Some(detail) = detail {
        let escaped = detail.replace('"', "'").replace('\n', " ");
        fields.push(format!("detail=\"{escaped}\""));
    }
    let receipt = module_receipt(action, &fields);
    apply_module_receipt(ui, &receipt, false);
    ui.set_module_status_text(human.into());
    crate::toast::notify(ui, human, true);
    ui.set_show_floating_toast(true);
    if let Some(detail) = detail {
        eprintln!("[yeban-app] {receipt}\n  detail: {detail}");
    } else {
        eprintln!("[yeban-app] {receipt}");
    }
}

/// 把设置模块攒下的待发警告（写回失败 / 设置文件损坏，T-FIX-299）一次
pub fn report_pending_settings_warnings(ui: &MainWindow) -> usize {
    let warnings = crate::settings::take_pending_warnings();
    let shown = warnings.len();
    for warning in warnings {
        report_notice(ui, &warning.message_in(current_language()), true);
    }
    shown
}

/// 导出成功的**可见**回执（`T-FIX-57`）：在 `apply_module_receipt*` 写完状态栏
pub fn report_export_success(ui: &MainWindow, text: &str) {
    crate::toast::notify(ui, text, false);
    ui.set_show_floating_toast(true);
}

/// 把结构化回执翻译成一句人话（**唯一**翻译点：所有回执都从这里过）。
pub(super) fn humanize_module_receipt(receipt: &str) -> String {
    let rest = some_or_return!(receipt.strip_prefix("module:"), receipt.to_owned());
    let field = |key: &str| -> Option<String> {
        let start = rest.find(&format!("{key}="))? + key.len() + 1;
        let tail = &rest[start..];
        let raw = if let Some(quoted) = tail.strip_prefix('"') {
            let end = quoted.find('"').unwrap_or(quoted.len());
            &quoted[..end]
        } else {
            let end = tail.find(':').unwrap_or(tail.len());
            &tail[..end]
        };
        Some(raw.trim().trim_matches('"').to_owned())
    };
    let action = field("action").unwrap_or_default();
    let action_zh = match action.as_str() {
        "export-wav" => "导出音频",
        "export-midi" => "导出 MIDI",
        "export-stems" => "导出分轨",
        "export-als" => "导出 Ableton Live Set",
        "export-logic" => "导出 Logic Pro 工程",
        "import-midi" => "导入 MIDI",
        "import-musicxml" => "导入 MusicXML",
        "import-audio" => "导入音频",
        "open-project" => "打开工程",
        "load-sfz" => "装载音源",
        "audition" => "试听",
        "undo" => "撤销",
        "redo" => "重做",
        "record-wav" => "生成测试音 WAV（非麦克风）",
        "midi-in" => "硬件 MIDI 输入",
        // T-FIX-2016008：启动选择器与新建工程的失败回执此前落到无对象兜底
        // （“上一步操作没做成”）；补上映射，失败条带上对象。
        // T-FIX-2016176：`autosave` 进映射——例行自动保存回执（saved /
        // skipped / discarded / queued）已不再写模块回执行，剩下的
        // autosave 回执只有真实失败（草稿写盘失败），必须带上动作名如实显示。
        // T-FIX-2016214：`autosave-recovery` 的成功态用 outcome=recovered；
        // 映射动作名后必须同时把 recovered / discarded 视为成功，否则成功
        // 会被渲染成“没做成”。草稿清理失败（draft=cleanup-error）仍走失败态。
        // `transport` 仍刻意不进映射：它的成功回执高频触发，改文案会让状态栏
        // 每分钟翻一次。
        "startup-chooser" => {
            if field("demo-sound-download").as_deref() == Some("cancelled") {
                "演示工程下载"
            } else {
                "启动选择器"
            }
        }
        "new-project" => "新建工程",
        "autosave" => "自动保存",
        "autosave-recovery" => "草稿恢复",
        _ => "",
    };
    // T-FIX-2020576：动作名与回执模板都是中文源串 msgid，呈现随界面语言。
    let action_zh = if action_zh.is_empty() {
        String::new()
    } else {
        crate::i18n::tr(action_zh)
    };
    if field("outcome").as_deref() == Some("cancelled") {
        // ⭐ T-FIX-2016177：取消带上动作名（「装载音源 已取消」），与
        // 打开工程取消同口径；无动作映射时退回旧文案。
        return if action_zh.is_empty() {
            crate::tr!("已取消（未做改动）")
        } else {
            crate::trf!("{} 已取消（未做改动）", action_zh)
        };
    }
    if field("outcome").as_deref() == Some("pending") {
        return if action_zh.is_empty() {
            crate::tr!("正在处理…")
        } else {
            crate::trf!("{} 加载中…", action_zh)
        };
    }
    let outcome = field("outcome").unwrap_or_default();
    let cleanup_failed =
        action == "autosave-recovery" && field("draft").as_deref() == Some("cleanup-error");
    let ok = outcome == "ok"
        || (action == "autosave-recovery" && outcome == "recovered" && !cleanup_failed)
        || (action == "autosave-recovery" && outcome == "discarded" && !cleanup_failed);
    let mut message = field("message").unwrap_or_default();
    let mut next_field = field("next");
    // T-FIX-2020805：导出错误回执的 message/next 可能来自动态原因或中文 msgid，
    // 都必须在当前界面语言下查表/兜底；否则德俄语回执会把中文正文混进已译前缀。
    if action == "export-wav" {
        let lang = current_language();
        let code = field("code");
        message = crate::i18n::localize_export_reason_in(lang, code.as_deref(), &message);
        next_field = next_field.map(|next| crate::i18n::localize_export_next_in(lang, &next));
    }
    let next_clause = if ok {
        String::new()
    } else {
        next_field
            .map(|next| crate::trf!(" · 下一步：{}", next))
            .unwrap_or_default()
    };
    let durability_clause = match (ok, field("durability_warning")) {
        (true, Some(warning)) => crate::trf!("（持久化警告：{}）", warning),
        _ => String::new(),
    };
    let sample_clause = if ok && action == "load-sfz" {
        if field("samples_checked").as_deref() == Some("no") {
            crate::tr!("（样本未核对：samples_checked=no）")
        } else {
            let missing = field("samples_missing")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(0);
            if missing == 0 {
                String::new()
            } else {
                let first = field("samples_missing_first").unwrap_or_default();
                if first.is_empty() {
                    crate::trf!("（缺 {} 个样本，已回退 440 Hz 正弦）", missing)
                } else {
                    crate::trf!("（缺 {} 个样本，已回退 440 Hz 正弦：{}）", missing, first)
                }
            }
        }
    } else {
        String::new()
    };
    let include_clause = if ok && action == "load-sfz" {
        let skipped = field("includeIssues")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        if skipped == 0 {
            String::new()
        } else {
            let first = field("includeIssueList").unwrap_or_default();
            if first.is_empty() || first == "-" {
                crate::trf!("（{} 个 #include 被跳过）", skipped)
            } else {
                crate::trf!("（{} 个 #include 被跳过：{}）", skipped, first)
            }
        }
    } else {
        String::new()
    };
    // 成功 MIDI 导入回执必须直接带可读摘要（新建轨/片段/音符数、跳过空轨/控制轨、
    // 未映射 Program Change 默认音色披露），不能只显示裸「导入 MIDI 完成」。
    let import_midi_clause = if ok && action == "import-midi" {
        crate::trf!(
            "（新建 {} 轨 / {} 片段 / {} 音符；跳过空轨 {}、控制轨 {}；未映射 program-change {}，按默认音色播放）",
            field("createdTracks").unwrap_or_else(|| "0".to_owned()),
            field("createdClips").unwrap_or_else(|| "0".to_owned()),
            field("notes").unwrap_or_else(|| "0".to_owned()),
            field("skippedEmptyTracks").unwrap_or_else(|| "0".to_owned()),
            field("skippedControlTracks").unwrap_or_else(|| "0".to_owned()),
            field("unmappedProgramChanges").unwrap_or_else(|| "0".to_owned()),
        )
    } else {
        String::new()
    };
    let import_musicxml_clause = if ok
        && action == "import-musicxml"
        && field("lossTotal")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0)
            > 0
    {
        crate::trf!(
            "（有 {} 项未导入：忽略 {} 类/{} 项，未支持 {} 类/{} 项；点「查看详情」看逐项清单）",
            field("lossTotal").unwrap_or_else(|| "0".to_owned()),
            field("ignoredElements").unwrap_or_else(|| "0".to_owned()),
            field("ignoredOccurrences").unwrap_or_else(|| "0".to_owned()),
            field("unsupportedElements").unwrap_or_else(|| "0".to_owned()),
            field("unsupportedOccurrences").unwrap_or_else(|| "0".to_owned()),
        )
    } else {
        String::new()
    };
    let master_clause = if ok && action == "export-stems" {
        let skipped_master = field("skipped_master")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        if skipped_master == 0 {
            String::new()
        } else {
            crate::tr!("（主总线已排除）")
        }
    } else {
        String::new()
    };
    // T-FIX-2019783 F2：失败回执必须带原因——只要没有 message，就把回执里的
    // `reason` 接到句尾（原先只在 undo/redo 上生效，归一化/增益/导入这类
    // 带动作名的失败会渲染成光秃秃的「没做成」）。
    let reason_clause = if !ok && message.is_empty() {
        field("reason")
            .map(|reason| format!(" · {reason}"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let verdict = if !ok {
        crate::tr!("没做成")
    } else if action == "autosave-recovery" && outcome == "discarded" {
        crate::tr!("已丢弃")
    } else {
        crate::tr!("完成")
    };
    if action_zh.is_empty() {
        return if ok {
            crate::trf!("上一步操作完成{}{}", durability_clause, sample_clause)
        } else if message.is_empty() {
            // T-FIX-2016008：兜底——失败提示绝不允许无对象常驻：回退到回执
            // 自带的 reason / outcome / action 字段，仍无可用字段时标“未知操作”。
            let detail = field("reason")
                .filter(|reason| !reason.is_empty())
                .or_else(|| {
                    field("outcome").filter(|outcome| !outcome.is_empty() && outcome != "error")
                })
                .or_else(|| (!action.is_empty()).then_some(action.clone()))
                .unwrap_or_else(|| crate::tr!("未知操作"));
            crate::trf!("上一步操作没做成 · {}{}", detail, next_clause)
        } else {
            crate::trf!("上一步操作没做成 · {}{}", message, next_clause)
        };
    }
    if message.is_empty() {
        format!(
            "{action_zh} {verdict}{import_midi_clause}{import_musicxml_clause}{master_clause}{durability_clause}{sample_clause}{include_clause}{reason_clause}{next_clause}"
        )
    } else {
        format!(
            "{action_zh} {verdict}{import_midi_clause}{import_musicxml_clause}{master_clause}{durability_clause}{sample_clause}{include_clause} · {message}{next_clause}"
        )
    }
}

/// 与 [`apply_module_receipt`] 相同，但**同一次**写入里带上削波警示行的文本。
pub(super) fn apply_module_receipt_with_clipping_warning(
    ui: &MainWindow,
    receipt: &str,
    ok: bool,
    clipping_warning: &str,
) {
    apply_module_receipt_with_alerts(ui, receipt, ok, clipping_warning, "");
}

/// 两条专用行的**同一次**写入（互斥：每次动作都给两条赋值，没给的那条是空串）。
pub(super) fn apply_module_receipt_with_alerts(
    ui: &MainWindow,
    receipt: &str,
    ok: bool,
    clipping_warning: &str,
    import_losses: &str,
) {
    // T-FIX-2020805：先清旧错误 toast（dismiss-toast 会顺带清空底栏回执文本），
    // 再写本次回执；否则「红后绿」成功回执刚落盘就被旧错误清理抹成空串。
    if ok && ui.get_toast_is_error() {
        crate::toast::dismiss(ui);
    }
    let human = humanize_module_receipt(receipt);
    ui.set_module_status(receipt.into());
    ui.set_module_status_text(human.clone().into());
    MODULE_RECEIPT_FACT.with(|slot| {
        *slot.borrow_mut() = Some(ModuleReceiptFact {
            receipt: receipt.to_owned(),
            rendered: human,
        });
    });
    ui.set_module_status_succeeded(ok);
    ui.set_module_clipping_warning(clipping_warning.into());
    ui.set_module_import_losses(import_losses.into());
    ui.set_module_import_losses_open(false);
    sync_sfz_load_details(ui, receipt);
    ui.set_module_audio_placement_available(false);
    ui.set_module_audio_placement_clip("".into());
}

/// SFZ 装载详情只从已有 `module-status` 回执解析（T-FIX-2005131）।
pub(super) fn sync_sfz_load_details(ui: &MainWindow, receipt: &str) {
    let Some(details) = crate::sfz_load_details::from_receipt(receipt) else {
        if ui.get_sfz_load_details_available() {
            ui.set_sfz_load_details_available(false);
        }
        if ui.get_sfz_load_details_rows().row_count() > 0 {
            ui.set_sfz_load_details_rows(ModelRc::new(VecModel::from(Vec::new())));
        }
        return;
    };
    let rows: Vec<UiSfzLoadDetailRow> = details
        .rows
        .iter()
        .map(|row| UiSfzLoadDetailRow {
            label: SharedString::from(row.label),
            value: SharedString::from(row.value.as_str()),
            warn: row.warn,
        })
        .collect();
    if !update_model_in_place(
        &ui.get_sfz_load_details_rows(),
        &rows,
        |c, v| c == v,
        Clone::clone,
    ) {
        ui.set_sfz_load_details_rows(ModelRc::new(VecModel::from(rows)));
    }
    ui.set_sfz_load_details_available(true);
}

/// 母带削波警示行的**可见短句**（`""` = 不削波 ⇒ 不显示）。
pub(super) fn clipping_warning_line(clipped_samples: u64, suggested_trim_db: f32) -> String {
    format!(
        "⚠ 母带削波：{clipped_samples} 个样本，建议减 {:.1} dB",
        suggested_trim_db.abs()
    )
}

/// T-FIX-990：MIDI 导出成功回执的字段（纯函数；判据见同名单元测试）。
pub(super) fn midi_export_receipt_fields(
    report: &crate::export_midi::MidiExportReport,
) -> Vec<String> {
    let mut fields = vec![
        "outcome=ok".to_owned(),
        format!("path={}", report.path.display()),
        format!("bytes={}", report.bytes),
        format!("ppq={}", report.ppq),
        format!(
            "format={}",
            match report.format {
                yeban_midi::midi::MidiFormat::SingleTrack => "single-track",
                yeban_midi::midi::MidiFormat::Parallel => "parallel",
            }
        ),
        format!("tracks={}", report.tracks),
        format!("notes={}", report.notes),
        format!("tempos={}", report.tempos),
        format!("controlChanges={}", report.control_changes),
        format!(
            "controlChangesByController={}",
            crate::export_midi::cc_distribution_text(&report.control_changes_by_controller)
        ),
        format!("controlChangesSkipped={}", report.control_changes_skipped),
        format!(
            "controlChangesSkippedByReason={}",
            crate::export_midi::cc_skips_text(&report.control_changes_skipped_by_reason)
        ),
        format!("overwritten={}", report.overwritten),
    ];
    if let Some(warning) = report.durability_warning.as_deref() {
        fields.push(format!("durability_warning=\"{warning}\""));
    }
    if report.cc_channel_conflicts > 0 {
        fields.push(format!(
            "cc_channel_conflicts={}",
            report.cc_channel_conflicts
        ));
    }
    fields
}

/// T-FIX-990：MIDI 导出成功提示条（纯函数）。
pub(super) fn midi_export_success_line(report: &crate::export_midi::MidiExportReport) -> String {
    match report.durability_warning.as_deref() {
        Some(warning) => format!(
            "导出 MIDI 完成（持久化警告：{warning}）· {}",
            report.path.display()
        ),
        None => format!("导出 MIDI 完成 · {}", report.path.display()),
    }
}

/// T-FIX-2004992：`导出 MIDI` 保存框的**建议文件名** —— `<工程标题>.mid`。
pub(super) fn midi_export_suggested_name(title: &str) -> String {
    format!("{}.mid", midi_export_name_stem(title))
}

/// 建议文件名里的**工程标题分量**：保留字母/数字（含中文）/空格/`-`/`_`，其余字符
pub(super) fn midi_export_name_stem(title: &str) -> String {
    let mut stem = String::with_capacity(title.len());
    for ch in title.chars().take(64) {
        if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_') {
            stem.push(ch);
        } else {
            stem.push('-');
        }
    }
    let stem = stem.trim_matches(|c: char| c == ' ' || c == '-').to_owned();
    if stem.is_empty() {
        "yeban".to_owned()
    } else {
        stem
    }
}

/// T-FIX-990：分轨导出成功回执的字段（纯函数；判据见同名单元测试）。
#[cfg(feature = "in-process-mcp")]
pub(super) fn stems_export_receipt_fields(
    report: &crate::export_stems::ExportStemsReport,
    dir: &std::path::Path,
) -> Vec<String> {
    let mut fields = vec![
        if report.cancelled {
            "outcome=cancelled".to_owned()
        } else {
            "outcome=ok".to_owned()
        },
        format!("dir={}", dir.display()),
        format!("stems={}", report.stems.len()),
        format!("skipped={}", report.skipped.len()),
        format!("bytes={}", report.bytes_total),
        format!("renders={}", report.renders),
        format!("manifest={}", report.manifest_path.display()),
        format!("audio_clips_rendered={}", report.audio_clips_rendered),
        format!("audio_clips_skipped={}", report.audio_clips_skipped),
        format!(
            "stem_index_rule={}",
            yeban_mcp::domain::stems::STEM_INDEX_RULE
        ),
    ];
    let skipped_master = report
        .skipped
        .iter()
        .filter(|skipped| skipped.reason == crate::export_stems::MASTER_BUS_SKIP_REASON)
        .count();
    if skipped_master > 0 {
        fields.push(format!("skipped_master={skipped_master}"));
    }
    if let Some(gaps) = yeban_mcp::domain::stems::stem_index_gaps(
        report.stems.iter().map(|stem| stem.file_name.as_str()),
    ) {
        fields.push(format!("stem_index_gaps={gaps}"));
    }
    if report.cancelled || !report.missing_tracks.is_empty() {
        fields.push(format!("missing={}", report.missing_tracks.len()));
    }
    if !report.durability_warnings.is_empty() {
        fields.push(format!(
            "durability_warnings={}",
            report.durability_warnings.len()
        ));
        fields.push(format!(
            "durability_warning=\"{}\"",
            report.durability_warnings[0]
        ));
    }
    if !report.strip_warnings.is_empty() {
        // T-FIX-2016300：双计数（轨级警告数 / 被忽略设备条目数），与 manifest、toast、
        // 常驻状态行同一口径；`strip_warning` 明细内含机读 reason 与每轨条目数。
        let (warnings, ignored) =
            yeban_mcp::domain::stems::strip_warning_counts(&report.strip_warnings);
        fields.push(format!("strip_warnings={warnings}"));
        fields.push(format!("ignored_strips={ignored}"));
        fields.push(format!(
            "strip_warning=\"{}\"",
            crate::export_stems::strip_warning_line(&report.strip_warnings[0])
        ));
    }
    if let Some(pending) = &report.pending_disclosure {
        fields.extend(pending.receipt_fields());
    }
    fields
}

/// T-FIX-1029：把多条持久化警告压成一个引号字段，供 `durability_warning=` 复用。
#[cfg(feature = "experimental-logic-export")]
pub(super) fn join_durability_warnings(warnings: &[String]) -> String {
    warnings
        .iter()
        .map(|warning| {
            warning
                .replace('"', "'")
                .replace('\n', " ")
                .trim()
                .to_owned()
        })
        .filter(|warning| !warning.is_empty())
        .collect::<Vec<_>>()
        .join("；")
}

/// T-FIX-1029：ALS 导出成功回执字段（纯函数；判据见同名单元测试）。
#[cfg(feature = "experimental-als-export")]
pub(super) fn als_export_receipt_fields(
    report: &crate::export_als::AlsExportReport,
) -> Vec<String> {
    let mut fields = vec![
        "outcome=ok".to_owned(),
        format!("path={}", report.path.display()),
        format!("bytes={}", report.bytes),
        format!("tracks={}", report.mapped_tracks),
        format!("clips={}", report.mapped_clips),
        format!("notes={}", report.mapped_notes),
        format!("losses={}", report.losses.len()),
    ];
    if let Some(warning) = report.durability_warning.as_deref() {
        fields.push(format!(
            "durability_warning=\"{}\"",
            warning.replace('"', "'").replace('\n', " ")
        ));
    }
    fields
}

/// T-FIX-1029：ALS 导出成功提示条（纯函数）。警告写在路径之前，理由同
#[cfg(feature = "experimental-als-export")]
pub(super) fn als_export_success_line(report: &crate::export_als::AlsExportReport) -> String {
    match report.durability_warning.as_deref() {
        Some(warning) => format!(
            "导出 Ableton Live Set 完成（持久化警告：{warning}）· {}",
            report.path.display()
        ),
        None => format!("导出 Ableton Live Set 完成 · {}", report.path.display()),
    }
}

/// T-FIX-1029：Logic 导出成功回执字段（纯函数）。
#[cfg(feature = "experimental-logic-export")]
pub(super) fn logic_export_receipt_fields(
    report: &crate::export_logic::LogicExportReport,
) -> Vec<String> {
    let mut fields = vec![
        "outcome=ok".to_owned(),
        format!("path={}", report.directory.display()),
        format!("files={}", report.files.len()),
        format!("regions={}", report.mapped_regions),
        format!("notes={}", report.mapped_notes),
        format!("losses={}", report.losses.len()),
    ];
    if !report.durability_warnings.is_empty() {
        fields.push(format!(
            "durability_warnings={}",
            report.durability_warnings.len()
        ));
        fields.push(format!(
            "durability_warning=\"{}\"",
            join_durability_warnings(&report.durability_warnings)
        ));
    }
    fields
}

/// T-FIX-1029：Logic 导出成功提示条（纯函数）。多条警告全部进这一条；
#[cfg(feature = "experimental-logic-export")]
pub(super) fn logic_export_success_line(report: &crate::export_logic::LogicExportReport) -> String {
    if report.durability_warnings.is_empty() {
        format!("导出 Logic Pro 工程 完成 · {}", report.directory.display())
    } else {
        format!(
            "导出 Logic Pro 工程 完成（持久化警告：{}）· {}",
            join_durability_warnings(&report.durability_warnings),
            report.directory.display()
        )
    }
}

/// SFZ 解码读数的**汇总计数**（只从 `WavExportReport.sfz_decoded` 抄数，
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SfzExportCounts {
    pub(super) tracks: usize,
    pub(super) regions: usize,
    pub(super) decoded_samples: usize,
    pub(super) silent_regions: usize,
    pub(super) builtin_silent_regions: usize,
    pub(super) missing_samples: usize,
    pub(super) not_loaded_samples: usize,
    pub(super) unreadable_samples: usize,
    pub(super) unreadable_not_found: usize,
    pub(super) unreadable_unsupported: usize,
    pub(super) unreadable_other: usize,
    /// ⭐ T-FIX-1137：沙箱拒绝的样本（理由 = `SampleReadFailure::Escape`）——
    pub(super) unreadable_escape: usize,
    pub(super) unmatched_notes: usize,
}

pub(super) fn sfz_export_counts(
    decoded: &[(EntityId, crate::sfz_load::SfzDecodeReport)],
) -> SfzExportCounts {
    let mut counts = SfzExportCounts::default();
    for (_, report) in decoded {
        counts.tracks += 1;
        counts.regions += report.regions;
        counts.decoded_samples += report.decoded_samples;
        counts.silent_regions += report.silent_region_count;
        counts.builtin_silent_regions += report.builtin_silent_region_count;
        counts.missing_samples += report.missing_sample_paths.len();
        counts.not_loaded_samples += report.not_loaded_sample_paths.len();
        counts.unreadable_samples += report.unreadable_samples.len();
        counts.unreadable_not_found += report.unreadable_not_found_count();
        counts.unreadable_unsupported += report.unreadable_unsupported_format_count();
        counts.unreadable_other += report.unreadable_other_count();
        counts.unreadable_escape += report.unreadable_escape_count();
        counts.unmatched_notes += report.unmatched_note_count;
    }
    counts
}

/// GUI 导出回执里的 SFZ 字段：**只在走了模型 SFZ 链条时追加**。
pub(super) fn sfz_export_receipt_fields(counts: SfzExportCounts) -> Vec<String> {
    if counts.tracks == 0 {
        return Vec::new();
    }
    vec![
        format!("sfz_tracks={}", counts.tracks),
        format!("sfz_regions={}", counts.regions),
        format!("sfz_samples={}", counts.decoded_samples),
        format!("sfz_silent_regions={}", counts.silent_regions),
        format!(
            "sfz_builtin_silent_regions={}",
            counts.builtin_silent_regions
        ),
        format!("sfz_missing={}", counts.missing_samples),
        format!("sfz_not_loaded={}", counts.not_loaded_samples),
        format!("sfz_unreadable={}", counts.unreadable_samples),
        format!("sfz_unreadable_not_found={}", counts.unreadable_not_found),
        format!(
            "sfz_unreadable_unsupported={}",
            counts.unreadable_unsupported
        ),
        format!("sfz_unreadable_other={}", counts.unreadable_other),
        format!("sfz_unreadable_escape={}", counts.unreadable_escape),
        format!("sfz_unmatched_notes={}", counts.unmatched_notes),
    ]
}

/// T-FIX-1883：把任意自由文本放进单引号回执字段（`"` → `'`、换行 → 空格）。
pub(super) fn receipt_quoted_text(text: &str) -> String {
    text.replace('"', "'").replace('\n', " ").trim().to_owned()
}

/// 装载回执里最多点名几个缺样本文件（其余只报总数，避免回执行被文件名撑爆）。
use crate::sfz_load::MISSING_NAMES_SHOWN as LOAD_SFZ_MISSING_NAMES_SHOWN;

/// 装载回执里最多点名几条被跳过的 `#include`（其余靠总数/截断字段交代）。
pub(super) const LOAD_SFZ_INCLUDE_ISSUES_SHOWN: usize = 8;

/// GUI `load-sfz` 成功时的 `#include` 容错记录（T-FIX-2003194）。
pub(super) fn sfz_load_include_issue_fields(
    issues: &[yeban_sfz::parser::IncludeIssue],
) -> Vec<String> {
    let total = issues.len();
    let shown = total.min(LOAD_SFZ_INCLUDE_ISSUES_SHOWN);
    let preview = if shown == 0 {
        "-".to_owned()
    } else {
        let text = issues
            .iter()
            .take(shown)
            .map(|issue| format!("{}:{}", issue.line, issue.path))
            .collect::<Vec<_>>()
            .join(";");
        format!("\"{}\"", receipt_quoted_text(&text))
    };
    vec![
        format!("includeIssues={total}"),
        format!("includeIssueList={preview}"),
        format!(
            "includeIssuesTruncated={}",
            if total > shown { "yes" } else { "no" }
        ),
        format!(
            "includeIssuesKept={shown} includeIssuesDropped={}",
            total - shown
        ),
    ]
}

/// GUI `load-sfz` 成功时的**样本核对**字段（T-FIX-2002189）。
pub(super) fn sfz_load_sample_health_fields(
    table: &crate::sfz_load::RegionSampleTable,
    regions: usize,
) -> Vec<String> {
    if regions > 0 && table.samples.is_empty() {
        return vec!["samples_checked=no".to_owned()];
    }
    let mut fields = vec![
        "samples_checked=yes".to_owned(),
        format!("samples_missing={}", table.missing.len()),
    ];
    if !table.missing.is_empty() {
        let names = table
            .missing
            .iter()
            .take(LOAD_SFZ_MISSING_NAMES_SHOWN)
            .map(|(raw, _)| raw.as_str())
            .collect::<Vec<_>>()
            .join(";");
        fields.push(format!(
            "samples_missing_first=\"{}\"",
            receipt_quoted_text(&names)
        ));
        fields.push("samples_fallback=440hz-sine".to_owned());
    }
    fields
}

/// GUI `load-sfz` 成功时的**可见警告**（T-FIX-2002189）。
pub(super) fn sfz_load_sample_warning(
    table: &crate::sfz_load::RegionSampleTable,
    regions: usize,
) -> Option<String> {
    if regions > 0 && table.samples.is_empty() {
        return Some("⚠ 装载失败：样本表为空，未能核对采样（samples_checked=no）".to_owned());
    }
    if table.missing.is_empty() {
        return None;
    }
    let names = table
        .missing
        .iter()
        .take(LOAD_SFZ_MISSING_NAMES_SHOWN)
        .map(|(raw, _)| raw.as_str())
        .collect::<Vec<_>>()
        .join("；");
    let more = if table.missing.len() > LOAD_SFZ_MISSING_NAMES_SHOWN {
        format!(
            "（共 {} 个，仅列前 {LOAD_SFZ_MISSING_NAMES_SHOWN}）",
            table.missing.len()
        )
    } else {
        String::new()
    };
    let reason = table
        .missing
        .first()
        .map_or_else(String::new, |(sample, detail)| {
            format!("。原因：{sample}：{detail}")
        });
    Some(format!(
        "⚠ 装载失败：{} 个采样读不到（音色无法装载）：{names}{more}{reason}",
        table.missing.len()
    ))
}

/// 缺样本失败的人话行 + 回执字段（纯函数；判据见同名单元测试）。
pub(super) fn sfz_missing_samples_failure(
    table: &crate::sfz_load::RegionSampleTable,
) -> (String, Vec<String>) {
    const PREVIEW: usize = 5;
    let missing_total = table.missing.len();
    let preview = table
        .missing
        .iter()
        .take(PREVIEW)
        .map(|(sample, _)| sample.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    // T-FIX-2016179：详情只放短文件名＋简短原因（display_name（reason_label）），
    // 整段诊断（含绝对路径与 hound/RIFF 底层错误）不再进回执字段；截断处明示。
    // 完整诊断仍由救援面板「复制原因」（missing_reasons_text）提供。
    let mut reasons = table
        .missing_reasons
        .iter()
        .take(PREVIEW)
        .map(|missing| missing.short_label())
        .collect::<Vec<_>>()
        .join("; ");
    if table
        .missing_reasons
        .iter()
        .any(|missing| !missing.detail.trim().is_empty())
    {
        reasons.push_str(&crate::tr!("（底层错误已截断）"));
    }
    let reason_clause = table.missing_reasons.first().map(|first| {
        let short = first.short_label();
        if missing_total > PREVIEW {
            format!("原因（首条）：{short}（其余见详情）。")
        } else {
            format!("原因：{short}。")
        }
    });
    let next = "下载采样库 / 修正 sample= 路径 / 更换音源";
    // T-FIX-2016179：“下一步”只保留结构化 next 字段一处来源（humanize 统一渲染）；
    // message 不再自带“下一步：{next}”，否则横幅重复两遍。
    let message = if missing_total == 0 {
        format!(
            "SFZ 样本不可用：{} 份样本都没解出 PCM。",
            table.samples.len()
        )
    } else if missing_total > PREVIEW {
        format!(
            "SFZ 样本不全：缺 {missing_total} 个文件；前 {PREVIEW} 个：{preview}。{}",
            reason_clause.as_deref().unwrap_or("")
        )
    } else {
        format!(
            "SFZ 样本不全：缺 {missing_total} 个文件：{preview}。{}",
            reason_clause.as_deref().unwrap_or("")
        )
    };
    let mut fields = module_error_fields_with_next("sfz-missing-samples", &message, next);
    fields.push(format!("missing_samples={missing_total}"));
    if !preview.is_empty() {
        fields.push(format!(
            "missing_sample_files=\"{}\"",
            receipt_quoted_text(&preview)
        ));
    }
    if !reasons.is_empty() {
        fields.push(format!(
            "missing_sample_reasons=\"{}\"",
            receipt_quoted_text(&reasons)
        ));
    }
    (message, fields)
}

/// 缺样本/静音区域的**可见警告**（`None` = 不需要显示）。
pub(super) fn sfz_export_warning(counts: SfzExportCounts) -> Option<String> {
    if counts.tracks == 0 {
        return None;
    }
    let unreadable_not_missing = counts
        .unreadable_samples
        .saturating_sub(counts.unreadable_not_found);
    let missing_or_unreadable =
        counts.missing_samples + counts.not_loaded_samples + unreadable_not_missing;
    let unexpected_silent = counts
        .silent_regions
        .saturating_sub(counts.builtin_silent_regions);
    if missing_or_unreadable == 0 && unexpected_silent == 0 {
        return None;
    }
    let mut details = Vec::new();
    if missing_or_unreadable != 0 {
        details.push(format!("{missing_or_unreadable} 个样本缺失/不可读"));
    }
    if unexpected_silent != 0 {
        details.push(format!("{unexpected_silent} 个区域静音"));
    }
    Some(format!(
        "⚠ SFZ 解码缺样本：{}（{} 份解码报告）",
        details.join("，"),
        counts.tracks
    ))
}

/// T-FIX-2003884：收集 SFZ 解码报告里缺样本/不可读样本的**受影响轨道列表**与**缺失文件名列表**。
pub(super) fn sfz_export_missing_targets(
    decoded: &[(EntityId, crate::sfz_load::SfzDecodeReport)],
    track_names: &std::collections::BTreeMap<EntityId, String>,
) -> (Vec<String>, Vec<String>) {
    let mut affected_tracks = Vec::new();
    let mut missing_files = Vec::new();
    for (track_id, report) in decoded {
        let mut track_files: Vec<&str> = Vec::new();
        for p in &report.missing_sample_paths {
            track_files.push(p.as_str());
        }
        for p in &report.not_loaded_sample_paths {
            if !track_files.contains(&p.as_str()) {
                track_files.push(p.as_str());
            }
        }
        for p in &report.unreadable_samples {
            if !track_files.contains(&p.as_str()) {
                track_files.push(p.as_str());
            }
        }
        if !track_files.is_empty() {
            let id_str = track_id.to_canonical_string();
            let track_label = match track_names
                .get(track_id)
                .map(String::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                Some(name) => format!("{name}({id_str})"),
                None => id_str,
            };
            if !affected_tracks.contains(&track_label) {
                affected_tracks.push(track_label);
            }
            for file in track_files {
                let owned = file.to_owned();
                if !missing_files.contains(&owned) {
                    missing_files.push(owned);
                }
            }
        }
    }
    (affected_tracks, missing_files)
}

/// T-FIX-2003884：GUI 导出回执里的 SFZ 缺样本明细字段（**只在缺样本/不可读非空时追加**，
pub(super) fn sfz_export_missing_detail_fields(
    decoded: &[(EntityId, crate::sfz_load::SfzDecodeReport)],
    track_names: &std::collections::BTreeMap<EntityId, String>,
) -> Vec<String> {
    let (tracks, files) = sfz_export_missing_targets(decoded, track_names);
    if tracks.is_empty() && files.is_empty() {
        return Vec::new();
    }
    let mut fields = Vec::new();
    if !tracks.is_empty() {
        let joined = tracks
            .iter()
            .take(LOAD_SFZ_MISSING_NAMES_SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(";");
        fields.push(format!(
            "sfz_missing_tracks=\"{}\"",
            receipt_quoted_text(&joined)
        ));
    }
    if !files.is_empty() {
        let joined = files
            .iter()
            .take(LOAD_SFZ_MISSING_NAMES_SHOWN)
            .cloned()
            .collect::<Vec<_>>()
            .join(";");
        fields.push(format!(
            "sfz_missing_files=\"{}\"",
            receipt_quoted_text(&joined)
        ));
    }
    fields
}

/// GUI 导出披露的 SFZ 缺样本**事实快照**（T-FIX-2021036）：预检与结果共用，
/// 数据来源与 MCP `render_master` 相同（`RenderProjectOutput.sfz_decoded` /
/// `WavExportReport.sfz_decoded`），不在 GUI 另扫 SFZ；渲染统一走 [`Self::render`]。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SfzMissingFact {
    counts: SfzExportCounts,
    affected_tracks: Vec<String>,
    missing_files: Vec<String>,
}

impl SfzMissingFact {
    pub(super) fn from_decoded(
        decoded: &[(EntityId, crate::sfz_load::SfzDecodeReport)],
        track_names: &std::collections::BTreeMap<EntityId, String>,
    ) -> Option<Self> {
        let counts = sfz_export_counts(decoded);
        sfz_export_warning(counts)?;
        let (affected_tracks, missing_files) = sfz_export_missing_targets(decoded, track_names);
        Some(Self {
            counts,
            affected_tracks,
            missing_files,
        })
    }

    /// 带受影响轨道名与缺失文件名的 SFZ 导出可见警告（前缀复用 [`sfz_export_warning`]）。
    pub(super) fn render(&self) -> String {
        let Some(mut base) = sfz_export_warning(self.counts) else {
            return String::new();
        };
        if !self.affected_tracks.is_empty() {
            let shown: Vec<&str> = self
                .affected_tracks
                .iter()
                .take(LOAD_SFZ_MISSING_NAMES_SHOWN)
                .map(String::as_str)
                .collect();
            base.push_str(&format!("；受影响轨道：{}", shown.join("、")));
        }
        if !self.missing_files.is_empty() {
            let shown: Vec<&str> = self
                .missing_files
                .iter()
                .take(LOAD_SFZ_MISSING_NAMES_SHOWN)
                .map(String::as_str)
                .collect();
            let more = if self.missing_files.len() > LOAD_SFZ_MISSING_NAMES_SHOWN {
                format!(
                    "（共 {} 个，仅列前 {LOAD_SFZ_MISSING_NAMES_SHOWN}）",
                    self.missing_files.len()
                )
            } else {
                String::new()
            };
            base.push_str(&format!("；缺样本文件：{}{more}", shown.join("；")));
        }
        base
    }
}

/// 导出弹窗四行动态披露的**事实快照**（T-FIX-2020587）。
///
/// 预检行 / 实测行 / 结果行 / 范围读数都只存事实，不存已查表的字符串；
/// 渲染统一在 [`ExportWavDisclosure::render_into`] 里按当前界面语言查表。
/// 导出中或完成后切换语言只重渲染同一份快照：不重跑预检、不重导出、进度不回退。
#[derive(Clone, Default)]
pub(super) struct ExportWavDisclosure {
    pub(super) range: ExportRangeReadout,
    pub(super) preflight: ExportPreflightLine,
    pub(super) measurement: ExportMeasurementLine,
    pub(super) result: ExportResultLine,
    /// 打开弹窗 / 预检 / 导出启动时捕获的未合并提案个数（T-FIX-2020952）：
    /// 导出只含主分支，个数 > 0 时预检行全程（预检/导出中/完成/取消）
    /// 附带披露；导出中途合并提案不抹掉本次未包含的事实。
    pub(super) pending_proposals: usize,
    /// 实际参与渲染 / 被静音独奏排除的轨道事实（预检/状态披露）。
    pub(super) render_tracks: Option<ExportRenderTracksFact>,
    /// 模型 SFZ 缺样本/静音区间事实（预检与结果共用；来源统一为
    /// `RenderProjectOutput.sfz_decoded` / `WavExportReport.sfz_decoded`，
    /// 与 MCP `render_master` 同根缺样本披露，不另扫 SFZ）。
    pub(super) sfz_missing: Option<SfzMissingFact>,
    /// 章节下拉选项的事实形态（`None` = 尚未同步过，不碰模型）。
    pub(super) sections: Option<Vec<ExportSectionOption>>,
}

/// 导出预检/状态栏的轨道集合事实快照（T-FIX-2020937）。
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct ExportRenderTracksFact {
    pub(super) participating: Vec<String>,
    pub(super) excluded: Vec<String>,
}

impl ExportRenderTracksFact {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        let participating = if self.participating.is_empty() {
            crate::i18n::tr_in(lang, "无")
        } else {
            self.participating.join("、")
        };
        let base = crate::i18n::trf_in(lang, "参与渲染：{}", &[participating]);
        if self.excluded.is_empty() {
            base
        } else {
            format!(
                "{}{}",
                base,
                crate::i18n::trf_in(lang, "（已排除：{}）", &[self.excluded.join("、")])
            )
        }
    }
}

/// 章节下拉选项的事实形态：序号 / 章节名 / 起止秒，渲染时按语言查表。
#[derive(Clone)]
pub(super) struct ExportSectionOption {
    pub(super) ordinal: String,
    pub(super) name: Option<String>,
    pub(super) start: String,
    pub(super) end: String,
}

impl ExportSectionOption {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match &self.name {
            Some(name) => crate::i18n::trf_in(
                lang,
                "{} {} ({}–{} 秒)",
                &[
                    self.ordinal.clone(),
                    name.clone(),
                    self.start.clone(),
                    self.end.clone(),
                ],
            ),
            None => crate::i18n::trf_in(
                lang,
                "{} ({}–{} 秒)",
                &[self.ordinal.clone(), self.start.clone(), self.end.clone()],
            ),
        }
    }
}

/// 把章节选项事实按 `lang` 组装成 Slint 模型。
pub(super) fn section_options_model(
    sections: &[ExportSectionOption],
    lang: Language,
) -> slint::ModelRc<slint::SharedString> {
    let options: Vec<slint::SharedString> = sections
        .iter()
        .map(|option| slint::SharedString::from(option.render(lang)))
        .collect();
    slint::ModelRc::new(slint::VecModel::from(options))
}

/// T-FIX-2020947：重开导出对话框时上一轮 Cue 范围因未选中 cue 被重置为全曲的
/// 可见披露原文（读数与 toast 同源，九语本地化）。
#[must_use]
pub(super) fn cue_range_reset_message_in(lang: Language) -> String {
    crate::l9!(lang;
        "上次的 placement cue 区间已重置为全曲（当前未选中 cue）；请重新选择 Cue 范围".to_string();
        "the previous placement cue range was reset to the whole song (no cue selected); select Cue range again".to_string();
        "la plage de cue de placement précédente a été réinitialisée sur le morceau entier (aucun cue sélectionné) ; sélectionnez à nouveau la plage Cue".to_string();
        "el rango de cue de colocación anterior se restableció a la canción completa (sin cue seleccionado); vuelva a seleccionar el rango Cue".to_string();
        "o intervalo de cue de posicionamento anterior foi redefinido para a música inteira (nenhum cue selecionado); selecione novamente o intervalo Cue".to_string();
        "前回のプレースメントキュー範囲は曲全体にリセットされました（cue 未選択）。Cue 範囲を選び直してください".to_string();
        "이전 배치 큐 구간이 곡 전체로 초기화되었습니다(cue 선택 없음). Cue 구간을 다시 선택하십시오".to_string();
        "прежний диапазон placement cue сброшен на весь трек (cue не выбран); выберите диапазон Cue заново".to_string();
        "Der vorherige Placement-Cue-Bereich wurde auf den ganzen Song zurückgesetzt (kein Cue ausgewählt); wählen Sie den Cue-Bereich erneut".to_string())
}

/// 范围读数的事实形态（`export-wav-range-readout`）。
#[derive(Clone, Default)]
pub(super) enum ExportRangeReadout {
    #[default]
    Empty,
    /// 没有可解析的工程时的回退（只显示模式标签）。
    Mode(ExportRangeMode),
    /// 全曲；`seconds = None` 表示没有参与渲染的轨道的可播内容。
    Full {
        seconds: Option<f64>,
        export_end_notice: Option<ExportEndNotice>,
    },
    /// T-FIX-2020947：重开对话框时上一轮 Cue 范围因未选中 cue 被重置为全曲，
    /// 必须带可见警告，不得静默回落全曲。
    FullResetFromCue {
        seconds: Option<f64>,
        export_end_notice: Option<ExportEndNotice>,
    },
    /// 已解析的循环 / 选区 / 自定义起止 / 章节区段 / Cue 区间；披露事实随读数存，
    /// 渲染时按当前语言生成警告后缀（T-FIX-2020649 + T-FIX-2020587）。
    Selection {
        selection: ExportRangeSelection,
        near_empty: bool,
        silence_tail_seconds: Option<f64>,
    },
    /// 范围不可用：`{模式}：{原因}`。
    Unavailable {
        mode: ExportRangeMode,
        reason: String,
    },
}

impl ExportRangeReadout {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Mode(mode) => mode.label_in(lang),
            Self::Full {
                seconds: Some(seconds),
                export_end_notice,
            } => {
                let base = crate::i18n::trf_in(
                    lang,
                    "{} 0.000–{} 秒（{} 秒）",
                    &[
                        ExportRangeMode::Full.label_in(lang),
                        format!("{seconds:.3}"),
                        format!("{seconds:.3}"),
                    ],
                );
                match export_end_notice {
                    Some(notice) => {
                        let prefix = crate::l9!(lang => "；警告："; "; warning: "; " ; avertissement : "; "; advertencia: "; "; aviso: "; "；警告："; "; 경고: "; "; предупреждение: "; "; Warnung: ");
                        format!("{base}{prefix}{}", notice.render(lang))
                    }
                    None => base,
                }
            }
            Self::Full {
                seconds: None,
                export_end_notice,
            } => {
                let base = crate::i18n::tr_in(lang, "全曲（无可播内容：没有参与渲染的轨道）");
                match export_end_notice {
                    Some(notice) => format!("{base} · {}", notice.render(lang)),
                    None => base,
                }
            }
            Self::FullResetFromCue {
                seconds,
                export_end_notice,
            } => {
                let base = Self::Full {
                    seconds: *seconds,
                    export_end_notice: export_end_notice.clone(),
                }
                .render(lang);
                let prefix = crate::l9!(lang => "；警告："; "; warning: "; " ; avertissement : "; "; advertencia: "; "; aviso: "; "；警告："; "; 경고: "; "; предупреждение: "; "; Warnung: ");
                format!("{base}{prefix}{}", cue_range_reset_message_in(lang))
            }
            Self::Selection {
                selection,
                near_empty,
                silence_tail_seconds,
            } => format!(
                "{}{}",
                selection.label_in(lang),
                range_disclosure_suffix(lang, *near_empty, *silence_tail_seconds)
            ),
            Self::Unavailable { mode, reason } => {
                let reason = crate::i18n::localize_export_reason_in(lang, None, reason);
                crate::i18n::trf_in(lang, "{}：{}", &[mode.label_in(lang), reason])
            }
        }
    }
}

/// 预检行（`export-wav-preflight`）。
#[derive(Clone, Default)]
pub(super) enum ExportPreflightLine {
    #[default]
    Empty,
    /// 打开弹窗时的静态说明：导出前测量本次范围真峰值。
    Idle,
    /// T-FIX-2020947：打开弹窗即引用当前 placement cue 范围（异步预检返回前的占位）。
    CueRange(ExportRangeSelection),
    /// 采样率不一致警告。
    RateMismatch { hz: u32, project_hz: u32 },
    /// 缺失素材警告。
    MissingAssets { count: usize },
    /// 点了导出、正在测量本次范围真峰值。
    Measuring(ExportRangeSelection),
    /// 异步预检给出的自动限制器预估（已触发自动限制器）。
    EstimateAutoLimiter {
        range: ExportRangeSelection,
        tp: String,
        pre_tp: String,
        lufs: String,
    },
    /// 异步预检给出的显式限制器预估。
    EstimateLimiter {
        range: ExportRangeSelection,
        tp: String,
        pre_tp: String,
        lufs: String,
    },
    /// 异步预检预估（未启用限制器）。
    Estimate {
        range: ExportRangeSelection,
        tp: String,
        lufs: String,
    },
    /// 导出完成：自动限制器已触发，`pre`/`post` 为限制器前/后真峰值（dBTP）。
    DoneAutoLimiter { pre: Option<f32>, post: Option<f32> },
    /// 导出完成：未触发自动限制器。
    DoneNoLimiter { peak: Option<f32> },
    /// 用户取消。
    Cancelled,
    /// 异步预检未完成。
    Incomplete { reason: String },
    /// 目标文件已存在，等待覆盖确认。
    OverwritePrompt,
    /// 点了取消按钮、worker 尚未收手。
    CancelPending,
    /// 取消收尾期再次点击导出：已排队，旧 worker 终局后自动重开导出。
    CancelQueued,
    /// 还没有成功导出结果：先完成一次导出再打开目录。
    NoSuccessExport,
    /// 已在系统文件管理器打开输出目录。
    OutputDirOpened { directory: String },
    /// 打开输出目录失败（`reason` 为底层错误原文）。
    OutputDirFailed { reason: String, directory: String },
}

impl ExportPreflightLine {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Idle => crate::i18n::tr_in(
                lang,
                "预检 · 导出前测量本次范围真峰值；超过 -0.1 dBTP 时自动启用限制器",
            ),
            Self::CueRange(range) => {
                format!("{} · {}", Self::Idle.render(lang), range.label_in(lang))
            }
            Self::RateMismatch { hz, project_hz } => crate::i18n::trf_in(
                lang,
                "预检 · 采样率 {} Hz 与工程采样率 {} Hz 不一致，导出会被拒绝；请改回 auto 或 {} Hz",
                &[
                    hz.to_string(),
                    project_hz.to_string(),
                    project_hz.to_string(),
                ],
            ),
            Self::MissingAssets { count } => crate::i18n::trf_in(
                lang,
                "预检 · 警告：检测到 {} 个缺失音频素材（导出将包含静音或失败），请先核查素材池",
                &[count.to_string()],
            ),
            Self::Measuring(range) => crate::i18n::trf_in(
                lang,
                "预检 · 正在测量 {} 的真峰值（超过 -0.1 dBTP 时自动启用限制器）",
                &[range.label_in(lang)],
            ),
            Self::EstimateAutoLimiter {
                range,
                tp,
                pre_tp,
                lufs,
            } => crate::i18n::trf_in(
                lang,
                "预检 · {} · 限制器后真峰值 {}（限制器前 {}）· 响度 {} · 已按自动限制器预估",
                &[
                    range.label_in(lang),
                    tp.clone(),
                    pre_tp.clone(),
                    lufs.clone(),
                ],
            ),
            Self::EstimateLimiter {
                range,
                tp,
                pre_tp,
                lufs,
            } => crate::i18n::trf_in(
                lang,
                "预检 · {} · 限制器后真峰值 {}（限制器前 {}）· 响度 {}",
                &[
                    range.label_in(lang),
                    tp.clone(),
                    pre_tp.clone(),
                    lufs.clone(),
                ],
            ),
            Self::Estimate { range, tp, lufs } => crate::i18n::trf_in(
                lang,
                "预检 · {} · 真峰值 {} · 响度 {}",
                &[range.label_in(lang), tp.clone(), lufs.clone()],
            ),
            Self::DoneAutoLimiter { pre, post } => crate::i18n::trf_in(
                lang,
                "预检真峰值 {}（阈值 -0.1 dBTP）· 已自动启用限制器 · 限幅后实测 {}",
                &[
                    pre.map_or_else(|| unmeasured(lang), |value| format!("{value:+.1} dBTP")),
                    post.map_or_else(|| unmeasured(lang), |value| format!("{value:+.2} dBTP")),
                ],
            ),
            Self::DoneNoLimiter { peak } => crate::i18n::trf_in(
                lang,
                "预检真峰值 {} · 阈值 -0.1 dBTP · 未触发自动限制器",
                &[peak.map_or_else(|| unmeasured(lang), |value| format!("{value:+.1} dBTP"))],
            ),
            Self::Cancelled => crate::i18n::tr_in(lang, "预检已取消 · 未写入目标文件"),
            Self::Incomplete { reason } => {
                let reason = crate::i18n::localize_export_reason_in(lang, None, reason);
                crate::i18n::trf_in(lang, "预检未完成 · {}", &[reason])
            }
            Self::OverwritePrompt => crate::i18n::tr_in(lang, "目标文件已存在，请确认是否覆盖"),
            Self::CancelPending => super::exports_library::wav_cancel_status_text(lang).to_owned(),
            Self::CancelQueued => {
                super::exports_library::wav_export_cancel_queued_text(lang).to_owned()
            }
            Self::NoSuccessExport => {
                crate::i18n::tr_in(lang, "尚无成功导出结果；先完成一次导出再打开目录")
            }
            Self::OutputDirOpened { directory } => crate::i18n::trf_in(
                lang,
                "已在系统文件管理器打开：{}",
                std::slice::from_ref(directory),
            ),
            Self::OutputDirFailed { reason, directory } => {
                let reason = crate::i18n::localize_export_reason_in(lang, None, reason);
                crate::i18n::trf_in(
                    lang,
                    "打开输出目录失败：{}；请在文件管理器手动打开 {}",
                    &[reason, directory.clone()],
                )
            }
        }
    }
}

/// 实测行（`export-wav-measurement`）。
#[derive(Clone, Default)]
pub(super) enum ExportMeasurementLine {
    #[default]
    Empty,
    /// 尚未导出占位。
    NotYet,
    /// 新一次导出已进入 pending、尚未完成测量（T-FIX-2021101）。
    Measuring,
    /// 预检实测。
    Preflight {
        tp: String,
        lufs: String,
        lra: String,
        limiter: bool,
    },
    /// 导出完成后的实测（含解码后读数）。
    Done(Box<crate::export_wav::WavExportReport>),
    Failure {
        reason: String,
        next: String,
    },
    Cancelled,
}

impl ExportMeasurementLine {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match self {
            Self::Empty => String::new(),
            Self::NotYet => crate::i18n::tr_in(
                lang,
                "实测 · 尚未导出（导出前预检，完成后显示真峰值与 LUFS）",
            ),
            Self::Measuring => {
                crate::l9!(lang => "实测 · 正在测量…"; "Measured · measuring…"; "Mesuré · mesure en cours…"; "Medido · midiendo…"; "Medido · medindo…"; "実測 · 測定中…"; "실측 · 측정 중…"; "Измерено · идёт измерение…"; "Gemessen · wird gemessen…")
                    .to_owned()
            }
            Self::Preflight {
                tp,
                lufs,
                lra,
                limiter,
            } if *limiter => crate::i18n::trf_in(
                lang,
                "预检实测（含限制器）· 真峰值 {} · 响度 {} · LRA {}",
                &[tp.clone(), lufs.clone(), lra.clone()],
            ),
            Self::Preflight { tp, lufs, lra, .. } => crate::i18n::trf_in(
                lang,
                "预检实测 · 真峰值 {} · 响度 {} · LRA {}",
                &[tp.clone(), lufs.clone(), lra.clone()],
            ),
            Self::Done(report) => measurement_done_line_in(lang, report),
            Self::Failure { reason, next } => {
                let reason = crate::i18n::localize_export_reason_in(lang, None, reason);
                let next = crate::i18n::localize_export_next_in(lang, next);
                crate::i18n::trf_in(lang, "未测 · 导出失败：{} · 下一步：{}", &[reason, next])
            }
            Self::Cancelled => crate::i18n::tr_in(lang, "未测出（导出已取消，未写入目标文件）"),
        }
    }
}

/// 结果区（`export-wav-result`）。
#[derive(Clone, Default)]
pub(super) enum ExportResultLine {
    #[default]
    Empty,
    Success {
        path: std::path::PathBuf,
        range: ExportRangeSelection,
        report: Box<crate::export_wav::WavExportReport>,
    },
    Failure {
        code: Option<String>,
        reason: String,
        next: String,
    },
    Cancelled,
}

impl ExportResultLine {
    #[must_use]
    pub(super) fn render(&self, lang: Language) -> String {
        match self {
            Self::Empty => String::new(),
            Self::Success {
                path,
                range,
                report,
            } => export_result_line_in(lang, path, range, report),
            Self::Failure {
                code: Some(code),
                reason,
                next,
            } => {
                let reason = crate::i18n::localize_export_reason_in(lang, Some(code), reason);
                let next = crate::i18n::localize_export_next_in(lang, next);
                crate::i18n::trf_in(
                    lang,
                    "导出失败 [{}]：{} · 下一步：{}",
                    &[code.clone(), reason, next],
                )
            }
            Self::Failure {
                code: None,
                reason,
                next,
            } => {
                let reason = crate::i18n::localize_export_reason_in(lang, None, reason);
                let next = crate::i18n::localize_export_next_in(lang, next);
                crate::i18n::trf_in(lang, "导出失败：{} · 下一步：{}", &[reason, next])
            }
            Self::Cancelled => crate::i18n::tr_in(lang, "WAV 导出已取消（未写入目标文件）"),
        }
    }
}

impl ExportWavDisclosure {
    /// 新一次导出尝试（进入 pending / 覆盖确认）与覆盖确认取消时，清掉上一轮
    /// 任务遗留的实测/结果行，避免旧取消/完成文案留在新状态里自相矛盾。
    pub(super) fn clear_previous_task_lines(&mut self) {
        self.measurement = ExportMeasurementLine::Empty;
        self.result = ExportResultLine::Empty;
    }

    /// 按 `lang` 把四行动态披露写进 UI（唯一渲染口径）。
    pub(super) fn render_into(&self, ui: &MainWindow, lang: Language) {
        ui.set_export_wav_range_readout(self.range.render(lang).into());
        let mut preflight = crate::open::append_export_pending_warning(
            &self.preflight.render(lang),
            self.pending_proposals,
            lang,
        );
        if let Some(tracks) = &self.render_tracks {
            let suffix = tracks.render(lang);
            if !suffix.is_empty() {
                if !preflight.is_empty() {
                    preflight.push_str(" · ");
                }
                preflight.push_str(&suffix);
            }
        }
        let sfz_missing = self
            .sfz_missing
            .as_ref()
            .map(SfzMissingFact::render)
            .filter(|text| !text.is_empty());
        if let Some(sfz_missing) = &sfz_missing {
            if !preflight.is_empty() {
                preflight.push_str(" · ");
            }
            preflight.push_str(sfz_missing);
        }
        ui.set_export_wav_preflight(preflight.into());
        ui.set_export_wav_measurement(self.measurement.render(lang).into());
        let mut result = self.result.render(lang);
        if let Some(sfz_missing) = &sfz_missing {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(sfz_missing);
        }
        ui.set_export_wav_result(result.into());
    }
}

thread_local! {
    /// 导出弹窗当前披露事实（只在 UI 线程读写）。
    static EXPORT_WAV_DISCLOSURE: std::cell::RefCell<ExportWavDisclosure> =
        std::cell::RefCell::new(ExportWavDisclosure::default());
}

/// 更新导出披露事实并立即按当前界面语言重渲染四行。
pub(super) fn update_export_wav_disclosure(
    ui: &MainWindow,
    update: impl FnOnce(&mut ExportWavDisclosure),
) {
    EXPORT_WAV_DISCLOSURE.with(|slot| {
        let mut disclosure = slot.borrow_mut();
        update(&mut disclosure);
        disclosure.render_into(ui, super::current_language());
    });
}

/// 当前未合并提案个数（与状态栏保存格 / 提案抽屉同源的唯一计数）。
pub(super) fn pending_proposal_count_snapshot() -> usize {
    SAVE_STATUS_PENDING_PROPOSALS.with(std::cell::Cell::get)
}

/// 导出披露用的未合并提案个数：抽屉同步计数与工程提案段计数取大，
/// 任一面尚未刷新都不得把已有提案报成 0（零披露正是本任务的缺陷）。
pub(super) fn export_pending_proposal_count(port: Option<&UndoPort>) -> usize {
    let segment = port.map_or(0, |port| {
        crate::open::pending_proposal_count(port.proposals().as_deref())
    });
    segment.max(pending_proposal_count_snapshot())
}

/// 捕获当前未合并提案个数进导出披露并重渲染（打开弹窗 / 预检调度 /
/// 导出启动时调用；导出在飞时不再刷新，保留启动捕获）。
pub(super) fn capture_export_pending_proposals(ui: &MainWindow, port: Option<&UndoPort>) {
    let count = export_pending_proposal_count(port);
    update_export_wav_disclosure(ui, |disclosure| disclosure.pending_proposals = count);
}

/// 导出披露里捕获的未合并提案个数（完成 / 取消 toast 拼装用）。
pub(super) fn captured_export_pending_proposals() -> usize {
    EXPORT_WAV_DISCLOSURE.with(|slot| slot.borrow().pending_proposals)
}

/// 仅更新范围读数（范围控件变动时调用，其余三行保持原事实）。
pub(super) fn set_export_wav_range_readout(ui: &MainWindow, readout: ExportRangeReadout) {
    update_export_wav_disclosure(ui, |disclosure| disclosure.range = readout);
}

/// 刷新预检/状态栏中的实际参与渲染轨道集合披露（对话框打开、范围变化或预检前）。
pub(super) fn set_export_wav_render_tracks(ui: &MainWindow, project: &YebanProjectV1) {
    let disclosure = crate::bridge::project_render_track_disclosure(project);
    update_export_wav_disclosure(ui, |slot| {
        slot.render_tracks = Some(ExportRenderTracksFact {
            participating: disclosure.participating,
            excluded: disclosure.excluded,
        });
    });
}

/// 语言切换时按新语言重渲染导出披露（不重测、不重导出）。
pub(super) fn refresh_export_wav_disclosure_language(ui: &MainWindow) {
    EXPORT_WAV_DISCLOSURE.with(|slot| {
        let disclosure = slot.borrow();
        let lang = super::current_language();
        disclosure.render_into(ui, lang);
        if let Some(sections) = &disclosure.sections {
            ui.set_export_wav_section_options(section_options_model(sections, lang));
        }
    });
}

fn unmeasured(lang: Language) -> String {
    crate::i18n::tr_in(lang, "未测出")
}

pub(super) fn trf_in_opt_dbtp(lang: Language, value: Option<f32>) -> String {
    value.map_or_else(|| unmeasured(lang), |v| format!("{v:+.1} dBTP"))
}

pub(super) fn trf_in_opt_lufs(lang: Language, value: Option<f32>) -> String {
    value.map_or_else(|| unmeasured(lang), |v| format!("{v:+.1} LUFS"))
}

pub(super) fn trf_in_opt_lu(lang: Language, value: Option<f32>) -> String {
    value.map_or_else(|| unmeasured(lang), |v| format!("{v:.1} LU"))
}

/// 导出成功后的**实测行**（指定语言版本）：真峰值 / 积分响度 / 响度范围。
pub(super) fn export_measurement_line_in(
    lang: Language,
    true_peak_dbtp: Option<f32>,
    integrated_lufs: Option<f32>,
    loudness_range_lu: Option<f32>,
) -> String {
    crate::i18n::trf_in(
        lang,
        "实测 · 真峰值 {} · 积分响度 {} · LRA {}",
        &[
            trf_in_opt_dbtp(lang, true_peak_dbtp),
            trf_in_opt_lufs(lang, integrated_lufs),
            trf_in_opt_lu(lang, loudness_range_lu),
        ],
    )
}

/// 实测行含解码后读数（MP3/OGG 等有损容器）：`（解码后 Δ…）` 后缀按语言查表。
pub(super) fn measurement_done_line_in(
    lang: Language,
    report: &crate::export_wav::WavExportReport,
) -> String {
    if let Some(decoded) = &report.lossy_decoded {
        let base = export_measurement_line_in(
            lang,
            decoded.true_peak_dbtp.or(report.true_peak_dbtp),
            decoded.integrated_lufs.or(report.integrated_lufs),
            decoded.loudness_range_lu.or(report.loudness_range_lu),
        );
        let suffix = match (decoded.peak_delta_db, decoded.lufs_delta_lu) {
            (Some(peak_delta), Some(lufs_delta)) => crate::i18n::trf_in(
                lang,
                "（解码后 Δ{} dB / Δ{} LU）",
                &[format!("{peak_delta:+.2}"), format!("{lufs_delta:+.2}")],
            ),
            (Some(peak_delta), None) => {
                crate::i18n::trf_in(lang, "（解码后 Δ{} dB）", &[format!("{peak_delta:+.2}")])
            }
            _ => crate::i18n::tr_in(lang, "（解码实测）"),
        };
        format!("{base}{suffix}")
    } else {
        export_measurement_line_in(
            lang,
            report.true_peak_dbtp,
            report.integrated_lufs,
            report.loudness_range_lu,
        )
    }
}

/// 导出成功行（指定语言）：容器名 / 范围限定语 / 持久化说明 / 落盘位置。
pub(super) fn export_success_line_in(
    lang: Language,
    container: &str,
    range: &ExportRangeSelection,
    render_empty: bool,
    durability_clause: &str,
    landed: &str,
) -> String {
    let qualifier = match (range.mode == ExportRangeMode::Full, render_empty) {
        (true, true) => crate::i18n::tr_in(lang, "（全静音）"),
        (true, false) => String::new(),
        (false, true) => crate::i18n::trf_in(lang, "（{}，全静音）", &[range.label_in(lang)]),
        (false, false) => crate::i18n::trf_in(lang, "（{}）", &[range.label_in(lang)]),
    };
    crate::i18n::trf_in(
        lang,
        "导出 {} 完成{}{} · {}",
        &[
            container.to_owned(),
            qualifier,
            durability_clause.to_owned(),
            landed.to_owned(),
        ],
    )
}

/// `T-FIX-1138`：导出成功的首行（当前语言）。
pub(super) fn export_success_line(
    container: &str,
    range: &ExportRangeSelection,
    render_empty: bool,
    durability_clause: &str,
    landed: &str,
) -> String {
    export_success_line_in(
        super::current_language(),
        container,
        range,
        render_empty,
        durability_clause,
        landed,
    )
}

/// `T-FIX-1138`：完成结果区（指定语言）。
pub(super) fn export_result_line_in(
    lang: Language,
    path: &std::path::Path,
    range: &ExportRangeSelection,
    report: &crate::export_wav::WavExportReport,
) -> String {
    let actual_seconds = report.frames as f64 / f64::from(report.sample_rate);
    let range_text = if range.mode == ExportRangeMode::Full {
        crate::i18n::trf_in(
            lang,
            "全曲 0.000–{} 秒",
            &[format_range_seconds(actual_seconds)],
        )
    } else {
        crate::i18n::trf_in(
            lang,
            "{} · 实际 {} 秒",
            &[range.label_in(lang), format_range_seconds(actual_seconds)],
        )
    };
    let peak = trf_in_opt_dbtp(lang, report.true_peak_dbtp);
    let lufs = trf_in_opt_lufs(lang, report.integrated_lufs);
    let lra = trf_in_opt_lu(lang, report.loudness_range_lu);
    let format_desc = match report.container {
        "MP3" => crate::i18n::tr_in(lang, "MP3 (有损 CBR 192 kbps)"),
        "OGG" => crate::i18n::tr_in(lang, "OGG Vorbis (有损 q4.0)"),
        _ => format!("{} bit", report.bits),
    };
    let mut text = crate::i18n::trf_in(
        lang,
        "结果：{}\n范围：{} · 真峰值 {} · 积分响度 {} · LRA {}\n参数：{} Hz · {} · {} 声道 · {} 帧（{} 秒）",
        &[
            path.display().to_string(),
            range_text,
            peak,
            lufs,
            lra,
            report.sample_rate.to_string(),
            format_desc,
            report.channels.to_string(),
            report.frames.to_string(),
            format_range_seconds(actual_seconds),
        ],
    );
    if let Some(lossy_note) = report.lossy_note() {
        text.push('\n');
        text.push_str(&lossy_note);
    }
    text
}

/// `YEBAN_UI_MODULE_TRACE=1` 时把每一步的墙钟读数打到 stderr。
pub(super) fn module_trace(action: &str, started: std::time::Instant, receipt: &str) {
    if std::env::var_os("YEBAN_UI_MODULE_TRACE").is_none() {
        return;
    }
    eprintln!(
        "[yeban-app] ui-module-trace: action={action} elapsed_ms={:.3} receipt={receipt}",
        started.elapsed().as_secs_f64() * 1000.0
    );
}

#[cfg(test)]
mod export_range_label_i18n_tests {
    use super::{
        ExportRangeMode, ExportRangeSelection, export_duration_overrides, humanize_module_receipt,
        module_receipt, stems_eta_seconds, stems_progress_timing_suffix,
    };
    use crate::cli::Language;

    /// T-FIX-2017660：三档范围标签在九语下走词表 —— 中文原样，
    /// 八语取 .po 译文（与导出弹窗按钮同源），不得回显中文硬编码。
    #[test]
    fn range_labels_are_localized_in_all_languages() {
        let modes = [
            ExportRangeMode::Full,
            ExportRangeMode::Cycle,
            ExportRangeMode::Selection,
        ];
        let zh: Vec<String> = modes.iter().map(|m| m.label_in(Language::ZhCn)).collect();
        assert_eq!(zh, ["全曲", "循环", "选中片段"]);
        for lang in Language::ALL {
            if lang == Language::ZhCn {
                continue;
            }
            for mode in modes {
                let label = mode.label_in(lang);
                assert!(
                    !label.chars().any(crate::i18n::is_cjk) || lang == Language::JaJp,
                    "{lang:?} {mode:?} 标签仍含中文硬编码: {label}"
                );
                assert_eq!(
                    label,
                    crate::i18n::tr_in(lang, &mode.label_in(Language::ZhCn)),
                    "{lang:?} {mode:?} 必须取词表译文"
                );
            }
        }
        assert_eq!(ExportRangeMode::Full.label_in(Language::EnUs), "Whole song");
        assert_eq!(ExportRangeMode::Cycle.label_in(Language::EnUs), "Loop");
        assert_eq!(
            ExportRangeMode::Selection.label_in(Language::EnUs),
            "Selected clip"
        );
    }

    /// T-FIX-2020576：品牌 title 导出默认名随界面语言，用户工程名不译。
    #[test]
    fn default_export_name_localizes_brand_title_only() {
        use super::default_export_wav_file_name_in;
        assert_eq!(
            default_export_wav_file_name_in(Language::ZhCn, "夜半 Yeban"),
            "夜半 Yeban.wav"
        );
        for lang in [Language::EnUs, Language::DeDe, Language::JaJp] {
            assert_eq!(
                default_export_wav_file_name_in(lang, "夜半 Yeban"),
                "Yeban.wav",
                "{lang:?}"
            );
            assert_eq!(
                default_export_wav_file_name_in(lang, "我的歌"),
                "我的歌.wav",
                "{lang:?} 用户工程名不得翻译"
            );
        }
    }

    /// T-FIX-2019491（审计 246 D3）：超长标题第 100 个字符为空格/点时，
    /// 截断后须再剥尾，默认名不得以空格/点结尾（旧实现会留下）。
    #[test]
    fn default_export_name_strips_trailing_after_truncation() {
        use super::default_export_wav_file_name;
        for filler in [' ', '.'] {
            let title = format!("{}{}tail", "a".repeat(99), filler);
            assert_eq!(
                default_export_wav_file_name(&title),
                format!("{}.wav", "a".repeat(99)),
                "char 100 = {filler:?}"
            );
        }
        // 截断点后全是空格/点：剥到非空为止；正常超长名仍截 100。
        let title = format!("{} . . more", "b".repeat(98));
        assert_eq!(
            default_export_wav_file_name(&title),
            format!("{}.wav", "b".repeat(98))
        );
        assert_eq!(
            default_export_wav_file_name(&"c".repeat(150)),
            format!("{}.wav", "c".repeat(100))
        );
        assert_eq!(default_export_wav_file_name("  . . "), "ui-export.wav");
    }

    /// T-FIX-2019863：未显式改标题的工程另存为到新落点，内部 title
    /// 采纳新 stem；显式标题不覆盖；原地保存不采纳。
    #[test]
    fn save_as_adopts_stem_title_unless_explicit() {
        use super::save_adopted_title;
        use std::path::Path;
        let target = Path::new("/work/new/尖端 另存 01.yeban");
        assert_eq!(
            save_adopted_title(false, false, true, target).as_deref(),
            Some("尖端 另存 01"),
            "另存为到新落点必须采纳新 stem"
        );
        assert_eq!(
            save_adopted_title(false, true, false, target).as_deref(),
            Some("尖端 另存 01"),
            "首次落盘必须采纳 stem"
        );
        assert_eq!(
            save_adopted_title(true, false, true, target),
            None,
            "显式重命名过的标题另存为不得覆盖"
        );
        assert_eq!(
            save_adopted_title(false, false, false, target),
            None,
            "原地保存落点不变不采纳"
        );
    }

    /// T-FIX-2019863：导出默认目标跟随当前工程目录与（已同步的）title，
    /// 不再落在上一个工程目录配 Untitled 名；env 覆盖与显式标题名保留。
    #[test]
    fn export_default_target_follows_current_project() {
        use super::export_wav_default_target_for_current;
        use std::path::{Path, PathBuf};
        let old_base = Path::new("/work/old/ui-export.wav");
        let current = Path::new("/work/new/尖端 另存 01.yeban");
        assert_eq!(
            export_wav_default_target_for_current(
                old_base,
                Some("尖端 另存 01"),
                Some(current),
                false,
            ),
            PathBuf::from("/work/new/尖端 另存 01.wav"),
            "默认目录与默认名都必须跟随当前工程"
        );
        assert_eq!(
            export_wav_default_target_for_current(
                old_base,
                Some("我的显式标题"),
                Some(current),
                false,
            ),
            PathBuf::from("/work/new/我的显式标题.wav"),
            "显式标题名不被 stem 覆盖，目录仍跟随当前工程"
        );
        assert_eq!(
            export_wav_default_target_for_current(
                old_base,
                Some("尖端 另存 01"),
                Some(current),
                true,
            ),
            PathBuf::from("/work/old/尖端 另存 01.wav"),
            "env 覆盖目录原样保留"
        );
        assert_eq!(
            export_wav_default_target_for_current(old_base, Some("Untitled"), None, false),
            PathBuf::from("/work/old/Untitled.wav"),
            "无当前落点时保持装配缺省"
        );
    }

    /// T-FIX-2019868：播种默认同会话刷新——另存为/重命名后重开对话框，
    /// 上次播种值（auto）必须重算；用户手改/浏览选定值不得覆盖。
    #[test]
    fn export_seed_refreshes_seeded_default_not_user_path() {
        use super::export_wav_seed_refresh;
        assert!(
            export_wav_seed_refresh("/work/old/Untitled.wav", true),
            "上次播种的默认必须按当前工程重算"
        );
        assert!(
            !export_wav_seed_refresh("/work/mine/custom.wav", false),
            "用户手改路径不得被默认覆盖"
        );
        assert!(export_wav_seed_refresh("", false), "空填交回默认");
        assert!(
            export_wav_seed_refresh("ui-export.wav", false),
            "旧版裸名交回默认"
        );
    }

    /// T-FIX-2019868：标题栏三路径同一规则——打开取 stem、显式重命名取
    /// 工程标题、另存为未显式取新 stem / 显式保留工程标题、无落点取
    /// 工程标题。
    #[test]
    fn window_title_three_paths_one_rule() {
        use super::window_title_for;
        use std::path::Path;
        let opened = Path::new("/work/save-02.yeban");
        assert_eq!(window_title_for(false, Some(opened), "Untitled"), "save-02");
        assert_eq!(
            window_title_for(true, Some(opened), "我的标题"),
            "我的标题",
            "显式重命名后标题栏显示工程标题"
        );
        let saved_as = Path::new("/work/new/尖端 另存 01.yeban");
        assert_eq!(
            window_title_for(false, Some(saved_as), "Untitled"),
            "尖端 另存 01",
            "另存为未显式重命名取新 stem"
        );
        assert_eq!(
            window_title_for(true, Some(saved_as), "我的标题"),
            "我的标题",
            "另存为不作废显式标题"
        );
        assert_eq!(window_title_for(false, None, "Untitled"), "Untitled");
    }

    #[test]
    fn demo_sound_cancel_receipt_names_demo_download_not_startup_chooser() {
        let download_cancelled = module_receipt(
            "startup-chooser",
            &[
                "outcome=cancelled".to_owned(),
                "demo-sound-download=cancelled".to_owned(),
            ],
        );
        assert_eq!(
            humanize_module_receipt(&download_cancelled),
            "演示工程下载 已取消（未做改动）"
        );
        let chooser_cancelled =
            module_receipt("startup-chooser", &["outcome=cancelled".to_owned()]);
        assert_eq!(
            humanize_module_receipt(&chooser_cancelled),
            "启动选择器 已取消（未做改动）"
        );
    }
    #[test]
    fn stems_eta_is_rough_and_never_fabricated() {
        assert_eq!(stems_eta_seconds(10, 50), Some(10));
        assert_eq!(stems_eta_seconds(10, 25), Some(30));
        assert_eq!(stems_eta_seconds(10, 0), None);
        assert_eq!(stems_eta_seconds(10, 100), None);
        assert_eq!(stems_eta_seconds(10, -1), None);
        let suffix = stems_progress_timing_suffix(
            crate::cli::Language::EnUs,
            Some(std::time::Duration::from_secs(10)),
            50,
        );
        assert!(suffix.contains("10s elapsed"), "{suffix}");
        assert!(suffix.contains("ETA ~10s"), "{suffix}");
        assert!(stems_progress_timing_suffix(crate::cli::Language::EnUs, None, 50).is_empty());
    }

    /// T-FIX-2020763：非全曲区间 + 时长格留空（手改清空后 auto=false）
    /// 必须按区间帧数导出，绝不回落 8 秒默认静默落盘；auto 同口径；
    /// 手填时长保留为用户覆盖；全曲留空按工程末端。
    #[test]
    fn t20270101_range_blank_seconds_never_falls_back_to_8s() {
        let range = |mode, frames| ExportRangeSelection {
            mode,
            start_frame: 48_000,
            frames,
            start_seconds: 1.0,
            duration_seconds: frames as f64 / 48_000.0,
            section: None,
            clamp_hint: None,
            selection_count: None,
            cue: None,
        };
        for mode in [
            ExportRangeMode::Custom,
            ExportRangeMode::Cycle,
            ExportRangeMode::Selection,
            ExportRangeMode::Section,
        ] {
            // 留空 + auto 关（旧口径落 8 秒）：按区间帧数。
            assert_eq!(
                export_duration_overrides(&range(mode, 96_000), false, None, Some(30.0), None),
                (None, Some(96_000)),
                "{mode:?} blank seconds must use range frames"
            );
            // auto：按区间帧数（即便格里残留旧值）。
            assert_eq!(
                export_duration_overrides(&range(mode, 96_000), true, Some(8.0), Some(30.0), None),
                (None, Some(96_000))
            );
            // 手填：用户覆盖原样保留。
            assert_eq!(
                export_duration_overrides(&range(mode, 96_000), false, Some(3.5), Some(30.0), None),
                (Some(3.5), None)
            );
        }
        let full = range(ExportRangeMode::Full, 0);
        assert_eq!(
            export_duration_overrides(&full, false, None, Some(30.0), None),
            (Some(30.0), None)
        );
        assert_eq!(
            export_duration_overrides(&full, false, Some(12.0), Some(30.0), None),
            (Some(12.0), None)
        );
        assert_eq!(
            export_duration_overrides(&full, true, None, None, None),
            (None, None)
        );
    }
}

#[cfg(test)]
mod t20270102_export_effective_range_tests {
    use super::{
        ExportRangeMode, ExportRangeSelection, ExportRenderTracksFact,
        export_hits_undisclosed_default, export_no_playable_content_reason,
    };
    use crate::cli::Language;

    fn full_range() -> ExportRangeSelection {
        ExportRangeSelection {
            mode: ExportRangeMode::Full,
            start_frame: 0,
            frames: 0,
            start_seconds: 0.0,
            duration_seconds: 0.0,
            section: None,
            clamp_hint: None,
            selection_count: None,
            cue: None,
        }
    }

    /// T-FIX-2020937：全曲留空且无参与渲染轨道时不得未披露落 8 秒兜底；
    /// 预检与导出点击共用同一判定，显式填写秒数（刻意黑音）仍放行。
    #[test]
    fn blank_full_without_playable_content_refuses_by_default() {
        let full = full_range();
        assert!(export_hits_undisclosed_default(
            &full, true, None, None, None
        ));
        assert!(export_hits_undisclosed_default(
            &full, false, None, None, None
        ));
        assert!(!export_hits_undisclosed_default(
            &full,
            true,
            None,
            Some(2.0),
            None
        ));
        assert!(!export_hits_undisclosed_default(
            &full,
            false,
            Some(1.5),
            None,
            None
        ));
        assert!(!export_hits_undisclosed_default(
            &full,
            true,
            None,
            None,
            Some(48_000)
        ));
        let mut custom = full_range();
        custom.mode = ExportRangeMode::Custom;
        assert!(!export_hits_undisclosed_default(
            &custom,
            true,
            None,
            Some(2.0),
            None
        ));
        let reason = export_no_playable_content_reason();
        assert!(reason.contains("没有参与渲染的轨道"), "{reason}");
        assert!(reason.contains("导出时长"), "{reason}");
    }

    #[test]
    fn render_track_disclosure_lists_participants_and_excluded() {
        let fact = ExportRenderTracksFact {
            participating: vec!["OriginalOnly".to_owned()],
            excluded: vec!["Narration".to_owned()],
        };
        let zh = fact.render(Language::ZhCn);
        assert!(zh.contains("参与渲染：OriginalOnly"), "{zh}");
        assert!(zh.contains("已排除：Narration"), "{zh}");

        let silent = ExportRenderTracksFact {
            participating: Vec::new(),
            excluded: vec!["OriginalOnly".to_owned(), "Narration".to_owned()],
        };
        let zh_silent = silent.render(Language::ZhCn);
        assert!(zh_silent.contains("参与渲染：无"), "{zh_silent}");
        assert!(
            zh_silent.contains("已排除：OriginalOnly、Narration"),
            "{zh_silent}"
        );
    }
}

#[cfg(test)]
mod t20270102_tfix_2021115_export_end_gui_tests {
    use super::{
        ExportEndNotice, ExportRangeMode, ExportRangeSelection, export_default_end_frames,
        export_default_end_seconds, export_end_plan_for_gui, export_hits_undisclosed_default,
    };
    use crate::cli::Language;
    use yeban_model::{ExportEndConfig, ExportEndMode, YebanProjectV1};

    fn fixed_1s_project() -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        project.set_export_end_config(Some(ExportEndConfig {
            end_mode: ExportEndMode::FixedDuration,
            end_padding_seconds: None,
            end_duration_seconds: Some(1.0),
            end_marker_name: None,
        }));
        project
    }

    /// ISS-MYC3PRQQ-E7276D：Whole / Custom 留空终点读取 project.exportEnd，
    /// 48 kHz 下 1.0s 固定时长解析为 48000 帧（与 MCP render_master 默认一致）。
    #[test]
    fn whole_and_custom_default_end_follow_project_export_end() {
        let project = fixed_1s_project();
        let hz = project.sample_rate().hz();
        assert_eq!(export_default_end_frames(&project, hz), Some(48_000));
        assert_eq!(export_default_end_seconds(&project), Some(1.0));
        let plan = export_end_plan_for_gui(&project, hz).expect("exportEnd plan");
        assert_eq!(plan.frames, 48_000);
        assert_eq!(plan.duration_source, "project.exportEnd.fixedDuration");
        // 无可闻内容但配置了 exportEnd 时，全曲不应被「无参与渲染轨道」兜底拒绝。
        let full = ExportRangeSelection {
            mode: ExportRangeMode::Full,
            start_frame: 0,
            frames: 0,
            start_seconds: 0.0,
            duration_seconds: 0.0,
            section: None,
            clamp_hint: None,
            selection_count: None,
            cue: None,
        };
        assert!(!export_hits_undisclosed_default(
            &full,
            true,
            None,
            None,
            Some(48_000)
        ));
    }

    /// 用户显式手改时长/自定义起止覆盖 exportEnd 时必须有可见披露。
    #[test]
    fn explicit_override_notice_is_rendered() {
        let zh = ExportEndNotice::ManualOverride {
            entered: 5.0,
            configured: 1.0,
        }
        .render(Language::ZhCn);
        assert!(zh.contains("手动时长 5.000 秒已覆盖工程 exportEnd"), "{zh}");
        let custom = ExportEndNotice::CustomOverride { configured: 1.0 }.render(Language::ZhCn);
        assert!(
            custom.contains("自定义起止已覆盖工程 exportEnd"),
            "{custom}"
        );
        let en = ExportEndNotice::CustomOverride { configured: 1.0 }.render(Language::EnUs);
        assert!(
            en.contains("custom range overrides project exportEnd"),
            "{en}"
        );
    }
}
