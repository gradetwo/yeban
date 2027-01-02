//! `host` 单元测试模块集。

#[allow(unused_imports)]
use super::*;

#[cfg(test)]
mod demo_cover_stamp_tests {
    use super::{DEMO_COVER_STAMP_READS, demo_cover_stamp_snapshot};

    #[test]
    fn mtime_snapshot_is_read_once_and_survives_file_rewrite() {
        let path = std::env::temp_dir().join(format!(
            "yeban-cover-snapshot-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, b"first").unwrap();
        DEMO_COVER_STAMP_READS.with(|reads| reads.set(0));
        let first = demo_cover_stamp_snapshot(&path);
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"second").unwrap();
        let second = demo_cover_stamp_snapshot(&path);
        assert_eq!(first, second, "snapshot must freeze mtime for this launch");
        let reads = DEMO_COVER_STAMP_READS.with(std::cell::Cell::get);
        assert_eq!(reads, 1, "second resolve must not stat the file again");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn startup_search_never_reresolves_cover_models() {
        let source = include_str!("project_io.rs");
        let callback = source
            .split_once("ui.on_startup_search_changed(move |query| {")
            .expect("search callback must exist")
            .1;
        let body = callback
            .split_once("\n        });")
            .expect("search callback must close")
            .0;
        assert!(
            !body.contains("resolve_demo_cover_states"),
            "search filtering must rebuild rows only, never cover models"
        );
    }
}

pub(super) static NEXT_DROP_MIDI_JOB: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

thread_local! {
    pub(super) static PENDING_SAVE_ENGINE: std::cell::RefCell<Option<Rc<RefCell<EngineHost>>>> =
        const { std::cell::RefCell::new(None) };
    pub(super) static PENDING_DROP_MIDI_PORTS: std::cell::RefCell<std::collections::BTreeMap<u64, Rc<UndoPort>>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

pub(super) fn clipboard_paste_from_port(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    if !port.has_project() {
        return false;
    }
    match paste_route(
        note_clipboard_has_content(),
        automation_clipboard_has_content(),
    ) {
        PasteRoute::Notes => {
            let count = clipboard_paste_notes_from_port(ui, port);
            if count > 0 {
                report_note_clipboard(ui, NoteClipboardVerb::Paste, count);
            } else if let Some(reason) =
                port.with_project(|project| note_paste_failure_reason(project, ui))
            {
                report_note_paste_failure(ui, reason);
            }
            count > 0
        }
        PasteRoute::Automation => clipboard_paste_automation_from_port(ui, port) > 0,
        PasteRoute::Clip => {
            let ok = clipboard_paste_clip_from_port(ui, port);
            // 缺资产拒绝已由 clipboard_paste_clip_from_port 给出具体原因，
            // 不以通用回执覆盖（裁决 3683 F-01）。
            let missing_asset = !ok
                && CLIP_CLIPBOARD.with(|cell| {
                    cell.borrow().as_ref().is_some_and(|(entries, _)| {
                        port.with_project(|project| {
                            clipboard_paste_missing_audio_asset(entries, &project.assets).is_some()
                        })
                        .unwrap_or(false)
                    })
                });
            // 类型不符拒绝已给出具体原因：不覆盖回执，也不回落系统
            // 剪贴板音频导入（T-FIX-2021229）。
            let kind_mismatch = !ok
                && selected_track_id(ui)
                    .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                    .is_some_and(|anchor| {
                        CLIP_CLIPBOARD.with(|cell| {
                            cell.borrow().as_ref().is_some_and(|(entries, _)| {
                                port.with_project(|project| {
                                    clipboard_paste_kind_mismatch(
                                        entries,
                                        &clipboard_paste_display_tracks(project),
                                        anchor,
                                    )
                                    .is_some()
                                })
                                .unwrap_or(false)
                            })
                        })
                    });
            let frozen_target = !ok
                && selected_track_id(ui)
                    .and_then(|s| s.parse::<yeban_model::EntityId>().ok())
                    .is_some_and(|anchor| {
                        CLIP_CLIPBOARD.with(|cell| {
                            cell.borrow().as_ref().is_some_and(|(entries, _)| {
                                port.with_project(|project| {
                                    super::roll_editing::frozen_clip_paste_disclosure(
                                        entries, project, anchor,
                                    )
                                    .is_some()
                                })
                                .unwrap_or(false)
                            })
                        })
                    });
            let clipboard_empty = CLIP_CLIPBOARD.with(|cell| {
                cell.borrow()
                    .as_ref()
                    .is_none_or(|(entries, _)| entries.is_empty())
            });
            if !ok
                && !missing_asset
                && !kind_mismatch
                && !frozen_target
                && let Some(path) = os_clipboard_audio_path()
            {
                super::import_audio_path(ui, Rc::clone(port), &path);
                return true;
            }
            if !missing_asset && !kind_mismatch && !frozen_target {
                if !ok && clipboard_empty {
                    super::roll_editing::report_clipboard_paste_empty(ui);
                    return false;
                }
                // T-FIX-2021230：采样率不一致披露并入成功回执，不静默接受。
                let rate_disclosure = if ok {
                    let target_hz = port
                        .with_project(|project| project.sample_rate().hz())
                        .unwrap_or(0);
                    CLIP_CLIPBOARD.with(|cell| {
                        cell.borrow().as_ref().and_then(|(entries, source_hz)| {
                            clipboard_paste_sample_rate_disclosure(
                                *source_hz,
                                target_hz,
                                entries.iter().any(|(entry, _, _, _)| {
                                    matches!(
                                        entry.content,
                                        yeban_model::project::ClipContent::Audio { .. }
                                    )
                                }),
                                entries.iter().any(|(_, placement, _, _)| {
                                    placement.offset_samples.is_some_and(|offset| offset != 0)
                                }),
                            )
                        })
                    })
                } else {
                    None
                };
                match rate_disclosure {
                    Some(disclosure) => {
                        report_notice(ui, &format!("[剪贴板] 已粘贴片段（{disclosure}）"), false)
                    }
                    None => report_clipboard(ui, ClipboardVerb::Paste, ok),
                }
            }
            ok
        }
    }
}

fn os_clipboard_audio_path() -> Option<std::path::PathBuf> {
    let text = arboard::Clipboard::new().ok()?.get_text().ok()?;
    let trimmed = text
        .lines()
        .find(|line| {
            let t = line.trim();
            !t.is_empty() && !t.starts_with('#')
        })?
        .trim()
        .trim_matches('"')
        .trim_matches('\'');
    let raw_path = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    let path = std::path::PathBuf::from(raw_path);
    if path.is_file() && crate::import_audio::supported_audio_import_extension(&path) {
        Some(path)
    } else {
        None
    }
}

pub(super) fn clipboard_paste_clip_from_port(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    let (mut entries, source_hz) =
        some_or_return!(CLIP_CLIPBOARD.with(|cell| cell.borrow().clone()), false);
    if entries.is_empty() {
        return false;
    }
    // T-FIX-2021230：跨工程采样率不一致时换算采样偏移；披露由派发层
    // 并入成功回执（此处 toast 会被派发层覆盖）。
    let target_hz = port
        .with_project(|project| project.sample_rate().hz())
        .unwrap_or(0);
    let _ = clipboard_paste_prepare_entries(&mut entries, source_hz, target_hz);
    // 跨工程资产校验（裁决 3683 F-01）先于目标轨校验响亮拒绝：派发层据
    // 同一谓词决定不以通用「粘贴未生效」toast 覆盖这里的具体原因。
    if let Some(missing) = port
        .with_project(|project| clipboard_paste_missing_audio_asset(&entries, &project.assets))
        .flatten()
    {
        report_clipboard_paste_missing_asset(ui, &missing);
        return false;
    }
    let track_id = some_or_return!(
        selected_track_id(ui).and_then(|s| s.parse::<yeban_model::EntityId>().ok()),
        false
    );
    let valid_track = port
        .with_project(|project| {
            track_id != project.master_bus_track_id && project.tracks.contains_key(&track_id)
        })
        .unwrap_or(false);
    if !valid_track {
        return false;
    }
    let frozen_target = port
        .with_project(|project| {
            super::roll_editing::frozen_clip_paste_disclosure(&entries, project, track_id)
        })
        .flatten();
    if let Some(disclosure) = frozen_target {
        super::roll_editing::report_clipboard_paste_frozen(ui, &disclosure);
        return false;
    }
    let playhead = playhead_tick(ui);
    let built = port.with_project(|project| {
        clipboard_paste_ops_for_entries(
            &entries,
            &project.assets,
            &clipboard_paste_display_tracks(project),
            track_id,
            playhead,
        )
    });
    let (ops, new_ids) = match built {
        Some(Ok(built)) => built,
        Some(Err(ClipboardPasteError::MissingAsset(missing))) => {
            report_clipboard_paste_missing_asset(ui, &missing);
            return false;
        }
        Some(Err(ClipboardPasteError::TrackOutOfRange)) => {
            report_rejected_with_reason(
                ui,
                "粘贴片段",
                "相对轨偏移超出轨道范围，请先选中更靠上的轨道再粘贴",
            );
            return false;
        }
        Some(Err(ClipboardPasteError::TrackKindMismatch {
            clip_kind,
            track_kind,
        })) => {
            report_rejected_with_reason(
                ui,
                "粘贴片段",
                &clipboard_paste_kind_mismatch_reason(clip_kind, track_kind),
            );
            return false;
        }
        None => return false,
    };
    if ops.is_empty() || port.commit_ops(now_ms(), "paste clip", ops).is_err() {
        return false;
    }
    let new_ids: Vec<String> = new_ids.iter().map(ToString::to_string).collect();
    let primary = new_ids.first().cloned().unwrap_or_default();
    apply_clip_selection(ui, &new_ids, &primary);
    refresh_undo_window(ui, port, true);
    true
}

pub(super) fn clipboard_paste_notes_from_port(ui: &MainWindow, port: &Rc<UndoPort>) -> usize {
    let notes = some_or_return!(NOTE_CLIPBOARD.with(|cell| cell.borrow().clone()), 0);
    let target = ui.get_selected_clip_ulid().to_string();
    let tick = playhead_tick(ui);
    let (ops, ids) = some_or_return!(
        port.with_project(|project| note_paste_ops_for(project, &notes, target.trim(), tick)),
        0
    );
    if ops.is_empty() {
        return 0;
    }
    if port.commit_ops(now_ms(), "paste notes", ops).is_err() {
        report_rejected(ui, "粘贴音符");
        return 0;
    }
    let selected: Vec<slint::SharedString> = ids
        .iter()
        .map(|id| id.to_canonical_string().into())
        .collect();
    let count = i32::try_from(selected.len()).unwrap_or(i32::MAX);
    set_selected_ulids_in_place(ui, selected);
    ui.set_selected_note_count(count);
    refresh_undo_window(ui, port, true);
    crate::help::refresh_active_lesson(ui, port);
    ids.len()
}

pub(super) fn clipboard_cut_from_port(ui: &MainWindow, port: &Rc<UndoPort>) -> bool {
    if !port.has_project() {
        return false;
    }
    if let Some(selected) = selected_note_ids_for_ops(ui) {
        let selected: Vec<String> = selected.iter().map(ToString::to_string).collect();
        let (notes, ops) = some_or_return!(
            port.with_project(|project| note_cut_payload_for(project, &selected)),
            false
        );
        if notes.is_empty() || ops.is_empty() {
            report_note_clipboard(ui, NoteClipboardVerb::Cut, 0);
            return false;
        }
        if port.commit_ops(now_ms(), "cut notes", ops).is_err() {
            report_rejected(ui, "剪切音符");
            report_note_clipboard(ui, NoteClipboardVerb::Cut, 0);
            return false;
        }
        let count = notes.len();
        NOTE_CLIPBOARD.with(|cell| *cell.borrow_mut() = Some(notes));
        CLIP_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
        AUTOMATION_CLIPBOARD.with(|cell| *cell.borrow_mut() = None);
        ui.set_clipboard_has_notes(true);
        ui.set_clipboard_has_clip(false);
        ui.set_clipboard_has_automation(false);
        ui.set_selected_ulids(slint::ModelRc::new(slint::VecModel::from(Vec::<
            slint::SharedString,
        >::new())));
        ui.set_selected_note_count(0);
        refresh_undo_window(ui, port, true);
        crate::help::refresh_active_lesson(ui, port);
        report_note_clipboard(ui, NoteClipboardVerb::Cut, count);
        return count > 0;
    }
    let selected = selected_clip_ulids_or_primary(ui);
    if let Some(disclosure) = port
        .with_project(|project| {
            super::roll_editing::frozen_clip_selection_disclosure(project, &selected)
        })
        .flatten()
    {
        super::roll_editing::report_clipboard_cut_frozen(ui, &disclosure);
        return false;
    }
    let ops = some_or_return!(
        port.with_project(|project| {
            if !clipboard_copy_selected(ui, project) {
                return Vec::new();
            }
            clip_delete_ops_for_many(project, &selected)
        }),
        false
    );
    if !ops.is_empty() && port.commit_ops(now_ms(), "cut clip", ops).is_ok() {
        apply_clip_selection(ui, &[], "");
        clear_region_card(ui);
        refresh_undo_window(ui, port, true);
        report_clipboard(ui, ClipboardVerb::Cut, true);
        return true;
    }
    // 无片段选区（或片段未剪成）时回落自动化：与复制同一第三回落
    // （T-FIX-2019394 + Batch 17 #4：独立于 with_project 提交，杜绝 RefCell 双借 panic）。
    if port.has_project() && clipboard_cut_automation_from_port(ui, port) > 0 {
        return true;
    }
    report_clipboard(ui, ClipboardVerb::Cut, false);
    false
}

#[cfg(test)]
mod backend_errors_notice_tests {
    use super::*;

    #[test]
    fn growth_notice_without_first_error_keeps_old_text() {
        assert_eq!(
            backend_errors_growth_notice(0, 25, None),
            Some(("音频后端报错 25 次（详情见调试输出）".to_owned(), true))
        );
    }

    #[test]
    fn growth_notice_with_first_error_names_kind_and_message() {
        let (text, is_error) =
            backend_errors_growth_notice(24, 25, Some(("DeviceNotAvailable", "device unplugged")))
                .expect("count grew: notice expected");
        assert!(is_error);
        assert!(text.contains("25 次"), "actual: {text}");
        assert!(text.contains("DeviceNotAvailable"), "actual: {text}");
        assert!(text.contains("device unplugged"), "actual: {text}");
        assert!(text.contains("详情见调试输出"), "actual: {text}");
    }

    #[test]
    fn growth_notice_with_first_error_but_empty_message_names_kind_only() {
        let (text, _) = backend_errors_growth_notice(0, 1, Some(("StreamError", "")))
            .expect("count grew: notice expected");
        assert!(text.contains("首错：StreamError"), "actual: {text}");
        assert!(
            !text.contains("  "),
            "no double space from empty message: {text}"
        );
    }

    #[test]
    fn no_notice_when_count_does_not_grow() {
        assert_eq!(backend_errors_growth_notice(25, 25, None), None);
        assert_eq!(backend_errors_growth_notice(26, 25, None), None);
    }

    #[test]
    fn status_segment_without_first_error_keeps_old_text() {
        assert_eq!(
            backend_errors_status_segment(Some(25), None).as_deref(),
            Some("后端口错误 25")
        );
        assert_eq!(backend_errors_status_segment(None, None), None);
    }

    #[test]
    fn status_segment_with_first_error_names_kind() {
        assert_eq!(
            backend_errors_status_segment(
                Some(25),
                Some(("DeviceNotAvailable", "device unplugged"))
            )
            .as_deref(),
            Some("后端口错误 25（首错 DeviceNotAvailable）")
        );
    }

    /// T-FIX-2019920 O1：恢复确认后历史计数不再进状态行；新错误只报增量。
    #[test]
    fn recovered_backend_errors_leave_status_segment() {
        assert_eq!(backend_errors_unacknowledged(22, 22), 0);
        assert_eq!(
            backend_errors_status_segment(
                Some(backend_errors_unacknowledged(22, 22)),
                Some(("stream-invalidated", "x"))
            ),
            None,
            "state=ok 确认后旧账不得继续高亮"
        );
        assert_eq!(backend_errors_unacknowledged(25, 22), 3);
        assert_eq!(backend_errors_status_segment(Some(0), None), None);
    }

    /// T-FIX-2019920 F2：只有「系统默认」+失败+无进行中打开+倒计时到点才自动重试。
    #[test]
    fn input_test_auto_retry_only_for_failed_default_selection() {
        assert!(input_test_auto_retry_due(true, true, false, 0));
        assert!(
            !input_test_auto_retry_due(false, true, false, 0),
            "具名不跟随"
        );
        assert!(!input_test_auto_retry_due(true, false, false, 0));
        assert!(!input_test_auto_retry_due(true, true, true, 0));
        assert!(!input_test_auto_retry_due(true, true, false, 1));
    }

    #[test]
    fn backend_error_texts_localize_without_chinese_residue() {
        // T-FIX-2016014：英文界面 toast/状态行不得残留中文。
        let (notice, _) =
            backend_errors_growth_notice_in(Language::EnUs, 0, 26, None).expect("notice");
        assert_eq!(
            notice,
            "Audio backend reported 26 errors (see debug output for details)"
        );
        assert_eq!(
            backend_errors_status_segment_in(Language::EnUs, Some(26), None).as_deref(),
            Some("Backend errors 26")
        );
        for lang in Language::ALL {
            if lang == Language::ZhCn {
                continue;
            }
            let (text, _) = backend_errors_growth_notice_in(lang, 0, 1, Some(("StreamError", "x")))
                .expect("notice");
            assert!(
                !text.contains('报') && !text.contains('错'),
                "{lang:?}: {text}"
            );
        }
    }

    #[test]
    fn input_monitor_texts_localize_without_chinese_residue() {
        assert_eq!(
            input_monitor_view_text_in(Language::EnUs, false, None, false, false, false).0,
            "Monitoring Off"
        );
        assert_eq!(
            input_monitor_view_text_in(Language::ZhCn, false, None, false, false, false).0,
            "监听关"
        );
        for lang in Language::ALL {
            if lang == Language::ZhCn {
                continue;
            }
            for (enabled, probe, lost, bus, armed) in [
                (false, None, false, false, false),
                (true, Some("no device"), false, false, false),
                (true, None, true, false, false),
                (true, None, false, false, false),
                (true, None, false, true, false),
                (true, None, false, true, true),
            ] {
                let (status, reason, _) =
                    input_monitor_view_text_in(lang, enabled, probe, lost, bus, armed);
                assert!(
                    !status.contains('监') && !reason.contains('监'),
                    "{lang:?}: {status} / {reason}"
                );
            }
        }
    }

    #[test]
    fn reselect_only_when_language_or_bundled_selection_differs() {
        // 已勾选语言再点一次：不重选词表（202 ms 全量失效的根因）。
        assert!(!language_reselect_needed(
            Language::EnUs,
            Some(Language::EnUs),
            Language::EnUs
        ));
        // 当前记录已是目标但词表没选到它（启动预选失败/只写记录）：必须选。
        assert!(language_reselect_needed(
            Language::EnUs,
            None,
            Language::EnUs
        ));
        assert!(language_reselect_needed(
            Language::EnUs,
            Some(Language::ZhCn),
            Language::EnUs
        ));
        assert!(language_reselect_needed(
            Language::ZhCn,
            Some(Language::ZhCn),
            Language::EnUs
        ));
    }

    #[test]
    fn source_language_first_apply_skips_bundled_select() {
        // T-FIX-2019798 F-08：首启默认中文从未选过词表，界面本就是源语言，
        // 不得调 select_bundled_translation("")——未编入词表的构建形态下
        // 它恒失败并误报假警告。
        assert!(bundled_source_language_is_noop(Language::ZhCn, None));
        // 已选过目标语言再切回中文：必须真调 select("") 回到源语言。
        assert!(!bundled_source_language_is_noop(
            Language::ZhCn,
            Some(Language::EnUs)
        ));
        // 已记账源语言：走 apply_language 早返回，不经此短路。
        assert!(!bundled_source_language_is_noop(
            Language::ZhCn,
            Some(Language::ZhCn)
        ));
        // 切任何目标语言都必须真选词表，真失败仍响亮。
        for lang in Language::ALL {
            if lang != Language::ZhCn {
                assert!(
                    !bundled_source_language_is_noop(lang, None),
                    "{lang:?} 首选不得短路"
                );
            }
        }
    }
}

#[cfg(test)]
mod t2016008_humanize_tests {
    use super::humanize_module_receipt;

    /// T-FIX-2016008：失败提示必须带对象/原因，或不常驻。以下回执都不得
    /// 渲染成无对象的“上一步操作没做成”。

    #[test]
    fn retryable_demo_sound_receipt_names_action_reason_and_next() {
        let text = humanize_module_receipt(
            "module:action=startup-chooser:outcome=retryable:\
             demo-sound-download=interrupted:packs=2:\
             message=\"音源下载中断：连接超时\":\
             next=\"可点「重试」续传，或手动打开工程\"",
        );
        assert!(text.contains("启动选择器"), "actual: {text}");
        assert!(text.contains("没做成"), "actual: {text}");
        assert!(text.contains("音源下载中断：连接超时"), "actual: {text}");
        assert!(text.contains("下一步：可点「重试」续传"), "actual: {text}");
    }

    #[test]
    fn degraded_demo_sound_receipt_names_action_and_reason() {
        let text = humanize_module_receipt(
            "module:action=startup-chooser:outcome=degraded:via=demo:source=demo:\
             demo-sound-download=unavailable reason=catalog-fetch-failed:\
             message=\"演示音源不可用：catalog-fetch-failed，工程仍会打开\"",
        );
        assert!(text.contains("启动选择器"), "actual: {text}");
        assert!(text.contains("演示音源不可用"), "actual: {text}");
    }

    #[test]
    fn autosave_failure_names_action_and_message() {
        // T-FIX-2016176：草稿写盘真失败时，回执必须带动作名“自动保存”与原因，
        // 不得落到无对象兜底。
        let text = humanize_module_receipt(
            "module:action=autosave:outcome=error:message=\"草稿写盘失败：磁盘已满\"",
        );
        assert!(text.contains("自动保存"), "actual: {text}");
        assert!(text.contains("没做成"), "actual: {text}");
        assert!(text.contains("草稿写盘失败：磁盘已满"), "actual: {text}");
    }

    #[test]
    fn autosave_recovery_recovered_receipt_is_success_with_action_name() {
        let text = humanize_module_receipt(
            "module:action=autosave-recovery:outcome=recovered:\
             path=C:\\work\\song.yeb:history=loaded:assets=restored:draft=consumed",
        );
        assert_eq!(text, "草稿恢复 完成", "actual: {text}");
    }

    #[test]
    fn autosave_recovery_bad_index_receipt_carries_reason() {
        let text = humanize_module_receipt(
            "module:action=autosave-recovery:outcome=error:reason=bad-index:\
             message=\"恢复条目不存在（列表已变化），请重新选择\"",
        );
        assert!(text.contains("草稿恢复"), "actual: {text}");
        assert!(text.contains("没做成"), "actual: {text}");
        assert!(text.contains("恢复条目不存在"), "actual: {text}");
        assert_ne!(text, "上一步操作没做成", "actual: {text}");
    }

    #[test]
    fn autosave_recovery_cleanup_error_is_loud_not_success() {
        let text = humanize_module_receipt(
            "module:action=autosave-recovery:outcome=recovered:\
             draft=cleanup-error:message=\"草稿清理失败：文件被占用\"",
        );
        assert!(text.contains("草稿恢复"), "actual: {text}");
        assert!(text.contains("没做成"), "actual: {text}");
        assert!(text.contains("草稿清理失败：文件被占用"), "actual: {text}");
    }

    #[test]
    fn autosave_recovery_discarded_receipt_is_success_with_action_name() {
        let text = humanize_module_receipt(
            "module:action=autosave-recovery:outcome=discarded:\
             to=C:\\work\\backup.yeb",
        );
        assert_eq!(text, "草稿恢复 已丢弃", "actual: {text}");
    }

    #[test]
    fn unknown_action_failure_falls_back_to_receipt_detail_never_bare() {
        let text =
            humanize_module_receipt("module:action=mystery-action:outcome=error:reason=weird-code");
        assert!(text.contains("weird-code"), "actual: {text}");
        assert_ne!(text, "上一步操作没做成", "actual: {text}");

        let text = humanize_module_receipt("module:action=mystery-action:outcome=retryable");
        assert!(text.contains("retryable"), "actual: {text}");

        let text = humanize_module_receipt("module:action=:outcome=error");
        assert!(text.contains("未知操作"), "actual: {text}");
    }

    #[test]
    fn new_project_failure_names_action_and_message() {
        let text = humanize_module_receipt(
            "module:action=new-project:outcome=error:error=io:message=\"写入失败\"",
        );
        assert!(text.contains("新建工程"), "actual: {text}");
        assert!(text.contains("写入失败"), "actual: {text}");
    }

    #[test]
    fn known_action_success_still_renders() {
        // action 键仍是 `export-wav`（命令 id 不动），但入口文案已中性化。
        assert_eq!(
            humanize_module_receipt("module:action=export-wav:outcome=ok"),
            "导出音频 完成"
        );
    }

    /// 成功首行必须按**实际写出的容器**命名：WAV 成功说 WAV，FLAC 成功说 FLAC。
    ///
    /// 红对照：改动前四处 `success_line` 都硬编码「导出 WAV 完成」，
    /// FLAC/MP3/OGG/BW64 的成功回执也会说 WAV —— 下面的非 WAV 判据在改动前失败。
    #[test]
    fn export_success_line_names_the_written_container() {
        use crate::host::project_io::{ExportRangeMode, ExportRangeSelection, export_success_line};

        let full = ExportRangeSelection {
            mode: ExportRangeMode::Full,
            start_frame: 0,
            frames: 480_000,
            start_seconds: 0.0,
            duration_seconds: 10.0,
            section: None,
            clamp_hint: None,
            selection_count: None,
            cue: None,
        };
        let wav = export_success_line("WAV", &full, false, "", "audio.wav");
        assert_eq!(wav, "导出 WAV 完成 · audio.wav", "actual: {wav}");

        for container in ["FLAC", "MP3", "OGG", "BW64"] {
            let line = export_success_line(container, &full, false, "", "audio.out");
            assert!(
                line.starts_with(&format!("导出 {container} 完成")),
                "容器名必须来自报告: {container} -> {line}"
            );
            assert!(
                !line.contains("WAV"),
                "非 WAV 容器的成功回执不得出现 WAV: {line}"
            );
        }
    }

    /// 区间 + 全静音 + 持久化警告三个限定语拼在一起时顺序与括号不变。
    #[test]
    fn export_success_line_keeps_range_empty_and_durability_clauses() {
        use crate::host::project_io::{ExportRangeMode, ExportRangeSelection, export_success_line};

        let range = ExportRangeSelection {
            mode: ExportRangeMode::Cycle,
            start_frame: 0,
            frames: 480_000,
            start_seconds: 0.0,
            duration_seconds: 10.0,
            section: None,
            clamp_hint: None,
            selection_count: None,
            cue: None,
        };
        let line = export_success_line("FLAC", &range, true, "（持久化警告：慢盘）", "out.flac");
        assert_eq!(
            line,
            "导出 FLAC 完成（循环 0.000–10.000 秒（10.000 秒） · 区间样本精确导出（无尾部淡出），全静音）（持久化警告：慢盘） · out.flac",
            "actual: {line}"
        );
    }
}

#[cfg(test)]
mod stems_start_progress_tests {
    use super::{stems_progress_preparing_label, stems_progress_text};
    use crate::cli::Language;

    #[test]
    fn start_progress_shows_zero_over_total_and_stage_in_all_nine_languages() {
        for lang in Language::ALL {
            let stage = stems_progress_preparing_label(lang);
            let text = stems_progress_text(lang, 0, 3, Some(stage));
            assert!(text.contains("0/3"), "missing 0/3: {lang:?} {text}");
            assert!(text.contains(stage), "missing stage: {lang:?} {text}");
        }
    }
}

#[cfg(test)]
mod stems_overwrite_language_tests {
    use super::stems_overwrite_cancelled_message;
    use crate::cli::Language;

    #[test]
    fn overwrite_cancel_receipt_is_non_empty_and_localized_in_all_nine_languages() {
        for lang in Language::ALL {
            let text = stems_overwrite_cancelled_message(lang);
            assert!(!text.trim().is_empty(), "empty text: {lang:?}");
            if matches!(
                lang,
                Language::EnUs
                    | Language::FrFr
                    | Language::EsEs
                    | Language::PtBr
                    | Language::RuRu
                    | Language::DeDe
            ) {
                assert!(
                    !text.chars().any(crate::i18n::is_cjk),
                    "CJK residue: {lang:?} {text}"
                );
            }
        }
    }
}

#[cfg(test)]
mod t2016179_missing_sample_receipt_tests {
    use super::{humanize_module_receipt, module_receipt, sfz_missing_samples_failure};
    use crate::sfz_load::{MissingSample, RegionSampleTable, SampleReadFailure};

    /// 构造 1 条缺样本的表：`sample=` 原文为相对路径，`path` 为绝对路径，
    /// `detail` 为 hound/RIFF 底层错误原文。
    fn one_missing_table() -> RegionSampleTable {
        RegionSampleTable {
            samples: std::sync::Arc::new(std::collections::BTreeMap::new()),
            describe: String::new(),
            missing: vec![(
                "Samples/does-not-exist.wav".to_owned(),
                "hound: bad RIFF header".to_owned(),
            )],
            missing_reasons: vec![MissingSample {
                sample: "Samples/does-not-exist.wav".to_owned(),
                path: "/data/sfz/Samples/does-not-exist.wav".to_owned(),
                reason: SampleReadFailure::NotFound,
                detail: "hound: bad RIFF header (lenient parse failed)".to_owned(),
            }],
        }
    }

    fn message_field(fields: &[String]) -> String {
        fields
            .iter()
            .find(|field| field.starts_with("message="))
            .cloned()
            .unwrap_or_default()
    }

    fn reasons_field(fields: &[String]) -> String {
        fields
            .iter()
            .find(|field| field.starts_with("missing_sample_reasons="))
            .cloned()
            .unwrap_or_default()
    }

    /// T-FIX-2016179：横幅“下一步”只出现一次（唯一来源 = 结构化 next 字段）。
    #[test]
    fn next_step_appears_exactly_once_in_banner() {
        let (_message, fields) = sfz_missing_samples_failure(&one_missing_table());
        let message = message_field(&fields);
        assert!(
            !message.contains("下一步"),
            "message must not carry 下一步: {message}"
        );
        let next_fields: Vec<_> = fields.iter().filter(|f| f.starts_with("next=")).collect();
        assert_eq!(next_fields.len(), 1, "exactly one next field: {fields:?}");
        let receipt = module_receipt("load-sfz", &fields);
        let text = humanize_module_receipt(&receipt);
        assert_eq!(
            text.matches("下一步").count(),
            1,
            "banner must show 下一步 once: {text}"
        );
        assert!(
            text.contains("下载采样库"),
            "banner must keep the next action: {text}"
        );
    }

    /// T-FIX-2016179：详情只放短文件名＋简短原因，不含整段解析错误，截断明示。
    #[test]
    fn details_show_short_name_and_reason_without_full_diagnostic() {
        let (_message, fields) = sfz_missing_samples_failure(&one_missing_table());
        let reasons = reasons_field(&fields);
        assert!(reasons.contains("does-not-exist.wav"), "reasons: {reasons}");
        assert!(reasons.contains("文件不存在"), "reasons: {reasons}");
        assert!(
            !reasons.contains("/data/sfz/"),
            "reasons must not contain absolute path: {reasons}"
        );
        assert!(
            !reasons.contains("hound"),
            "reasons must not contain parse error: {reasons}"
        );
        assert!(
            !reasons.contains("RIFF"),
            "reasons must not contain parse error: {reasons}"
        );
        assert!(
            reasons.contains("（底层错误已截断）"),
            "truncation must be explicit: {reasons}"
        );
        let message = message_field(&fields);
        assert!(
            !message.contains("/data/sfz/"),
            "message must not contain absolute path: {message}"
        );
        assert!(
            !message.contains("hound"),
            "message must not contain parse error: {message}"
        );
        let receipt = module_receipt("load-sfz", &fields);
        let details = crate::sfz_load_details::from_receipt(&receipt).expect("details");
        let missing_row = details
            .rows
            .iter()
            .find(|row| row.label == "缺失样本")
            .expect("缺失样本 row");
        assert!(
            missing_row.value.contains("does-not-exist.wav"),
            "row: {}",
            missing_row.value
        );
        assert!(
            !missing_row.value.contains("hound"),
            "row must not contain parse error: {}",
            missing_row.value
        );
        assert!(
            !missing_row.value.contains("/data/sfz/"),
            "row must not contain absolute path: {}",
            missing_row.value
        );
        let reason_row = details
            .rows
            .iter()
            .find(|row| row.label == "失败原因")
            .expect("失败原因 row");
        assert!(
            !reason_row.value.contains("hound"),
            "reason row must not contain parse error: {}",
            reason_row.value
        );
    }

    /// T-FIX-2016179：6 条缺失（走 >PREVIEW 分支）时 message 仍不得带“下一步”。
    #[test]
    fn many_missing_still_dedups_next_step() {
        let mut table = one_missing_table();
        for i in 1..6 {
            table
                .missing
                .push((format!("Samples/missing-{i}.wav"), String::new()));
            table.missing_reasons.push(MissingSample {
                sample: format!("Samples/missing-{i}.wav"),
                path: format!("/data/sfz/Samples/missing-{i}.wav"),
                reason: SampleReadFailure::NotFound,
                detail: String::new(),
            });
        }
        let (_message, fields) = sfz_missing_samples_failure(&table);
        let message = message_field(&fields);
        assert!(!message.contains("下一步"), "message: {message}");
        assert!(message.contains("原因（首条）"), "message: {message}");
        let receipt = module_receipt("load-sfz", &fields);
        let text = humanize_module_receipt(&receipt);
        assert_eq!(text.matches("下一步").count(), 1, "banner: {text}");
    }
}

#[cfg(test)]
mod stems_overwrite_gate_tests {
    use super::StemsOverwriteGate;
    use std::path::PathBuf;

    fn p(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    #[test]
    fn confirmation_for_default_dir_does_not_authorize_picked_dir() {
        let mut gate = StemsOverwriteGate::new();
        let default = p("/tmp/default");
        let picked = p("/tmp/picked");
        let default_files = vec![p("/tmp/default/01 Kick.wav")];
        let picked_files = vec![p("/tmp/picked/01 Kick.wav")];

        assert!(gate.request(&default, default_files.clone()).is_err());
        gate.confirm();
        assert!(gate.request(&default, default_files).is_ok());

        // 确认默认目录后再改选另一目录：必须重新挂起确认，不能静默放行。
        assert_eq!(
            gate.request(&picked, picked_files.clone()),
            Err(picked_files.clone())
        );
        assert!(gate.request(&picked, picked_files).is_err());
    }

    #[test]
    fn confirmation_for_selected_dir_expires_after_repick_or_file_set_change() {
        let mut gate = StemsOverwriteGate::new();
        let a = p("/tmp/a");
        let b = p("/tmp/b");
        let a_files = vec![p("/tmp/a/01 Kick.wav")];
        let b_files = vec![p("/tmp/b/01 Kick.wav")];

        assert!(gate.request(&a, a_files.clone()).is_err());
        gate.confirm();
        assert!(gate.request(&a, a_files.clone()).is_ok());

        // 确认只单次有效；再次改选另一目录必须重新确认。
        assert!(gate.request(&b, b_files).is_err());
        gate.confirm();
        // 同一目录但文件集多了一个文件，也必须重新确认。
        assert!(
            gate.request(&a, vec![p("/tmp/a/01 Kick.wav"), p("/tmp/a/02 Snare.wav")])
                .is_err()
        );
        gate.confirm();
        assert!(gate.request(&a, a_files).is_err());
    }

    #[test]
    fn confirmation_for_a_then_direct_request_for_b_requires_reconfirmation() {
        let mut gate = StemsOverwriteGate::new();
        let a = p("/tmp/a");
        let b = p("/tmp/b");
        let a_files = vec![p("/tmp/a/01 Kick.wav")];
        let b_files = vec![p("/tmp/b/01 Kick.wav")];

        assert!(gate.request(&a, a_files).is_err());
        gate.confirm();
        assert_eq!(gate.authorized_dir(), Some(a));
        // 确认 A 后下一请求即 B：不得消费 A 的授权，必须重新确认 B。
        assert_eq!(gate.request(&b, b_files.clone()), Err(b_files.clone()));
        assert_eq!(gate.authorized_dir(), None);
        assert!(gate.request(&b, b_files).is_err());
    }

    #[test]
    fn cancel_drops_pending_and_authorization() {
        let mut gate = StemsOverwriteGate::new();
        let dir = p("/tmp/x");
        let files = vec![p("/tmp/x/01 Kick.wav")];
        assert!(gate.request(&dir, files.clone()).is_err());
        gate.confirm();
        gate.cancel();
        assert!(gate.request(&dir, files).is_err());
    }
}

/// 切换工程撤销树活动分支并返回目标分支 HEAD 提交身份。
pub fn switch_undo_branch(
    graph: &mut yeban_model::CommitGraph,
    branch_name: &str,
) -> Result<yeban_model::EntityId, yeban_model::ModelError> {
    graph.switch_branch(branch_name)
}

/// 非阻塞轮询音频资产热重载监听器，返回待提示的热重载变更事件。
#[must_use]
pub fn poll_audio_asset_hot_reload(
    watcher: &mut crate::import_audio::AssetHotReloadWatcher,
) -> Option<yeban_services::ReloadPrompt> {
    watcher.poll_prompt()
}

/// 在工程指定轨的钢琴卷帘表情/CC 泳道写入一个归一化点并返回对应 `Op` 列表。
pub fn apply_expression_lane_point(
    project: &yeban_model::YebanProjectV1,
    track_id: yeban_model::EntityId,
    lane: crate::bridge::PianoRollExpressionLane,
    tick: u64,
    normalized: f32,
) -> Result<Vec<yeban_model::Op>, &'static str> {
    crate::bridge::expression_lane_point_ops(project, track_id, lane, tick, normalized)
}

/// 对单声道人声执行噪声门清理、气口检测与逐音符 EQ 渲染。
#[must_use]
pub fn run_vocal_polish_mono(
    input: &[f32],
    sample_rate: u32,
    gate_params: yeban_dsp::gate::NoiseGateParams,
    breath_gaps_s: &[(f64, f64)],
    notes: &[yeban_dsp::vocal_refine::RefinedNote],
    note_eq_bands: &[yeban_dsp::vocal_per_note_eq::NoteEqBand],
) -> (Vec<f32>, crate::audio_slicer::VocalPolishReport) {
    crate::audio_slicer::polish_vocal_mono(
        input,
        sample_rate,
        gate_params,
        breath_gaps_s,
        notes,
        note_eq_bands,
    )
}

#[cfg(test)]
mod timeline_window_tests {
    use super::{
        TimelineBlockData, clip_in_horizontal_window, timeline_blocks_by_track,
        timeline_blocks_by_track_window,
    };
    use slint::{Color, ModelRc, VecModel};

    fn block(index: i32, track_id: i32) -> TimelineBlockData {
        TimelineBlockData {
            index,
            track_id,
            clip_ulid: format!("clip-{index}").into(),
            label: "clip".into(),
            start_px: index as f32,
            width_px: 10.0,
            is_audio: false,
            gain_label: "0 dB".into(),
            gain_db: 0.0,
            color: Color::from_rgb_u8(0, 0, 0),
            base_color: Color::from_rgb_u8(0, 0, 0),
            text_color: Color::from_rgb_u8(255, 255, 255),
            guide_color: Color::from_rgb_u8(0, 0, 0),
            marker_color: Color::from_rgb_u8(0, 0, 0),
            fade_color: Color::from_rgb_u8(0, 0, 0),
            note_count: 0,
            waveform_peaks: ModelRc::new(VecModel::from(Vec::<f32>::new())),
            fade_in_ticks: 0,
            fade_out_ticks: 0,
        }
    }

    #[test]
    fn horizontal_window_keeps_only_intersecting_clips() {
        assert!(!clip_in_horizontal_window(1000.0, 100.0, 0.0, 800.0));
        assert!(clip_in_horizontal_window(1000.0, 100.0, 500.0, 1300.0));
        assert!(clip_in_horizontal_window(0.0, 20.0, 0.0, 800.0));
        assert!(clip_in_horizontal_window(790.0, 20.0, 0.0, 800.0));
        assert!(!clip_in_horizontal_window(810.0, 20.0, 0.0, 800.0));
    }

    /// T-FIX-2017683 同构工程：48 轨 × 100 片段（每片段 1 小节 = 128px @30tpp）。
    fn synthetic_48x100_view() -> crate::bridge::ViewState {
        let mut view =
            crate::bridge::ViewState::from_project(&crate::bridge::demo_project()).unwrap();
        let track_template = view.tracks[0].clone();
        let clip_template = view.clips[0].clone();
        view.tracks = (0..48)
            .map(|i| {
                let mut track = track_template.clone();
                track.index = i;
                track.id = format!("track-{i:02}");
                track.y = i as f32 * 64.0;
                track.height = 64.0;
                track
            })
            .collect();
        view.clips = (0..48)
            .flat_map(|track| {
                let template = clip_template.clone();
                (0..100).map(move |j| {
                    let mut clip = template.clone();
                    clip.index = track * 100 + j;
                    clip.track_index = track;
                    clip.placement_id = format!("clip-{track:02}-{j:03}");
                    clip.label = format!("片段 {j}");
                    clip.x = j as f32 * 128.0;
                    clip.width = 128.0;
                    clip
                })
            })
            .collect();
        view.rebuild_clip_x_index();
        view
    }

    #[test]
    fn follow_window_block_count_48x100_is_bounded() {
        let view = synthetic_48x100_view();
        // 跟随播放一跳：视口 1400px、纵向可见约 512px（8 行），scroll 居中推进。
        let started = std::time::Instant::now();
        let mut total_blocks = 0usize;
        for tick in 0..60 {
            let scroll_x = 3200.0 + tick as f32 * 8.0;
            let rows = timeline_blocks_by_track_window(&view, 1400.0, scroll_x, 0.0, 512.0);
            total_blocks = rows.iter().map(Vec::len).sum();
        }
        let per_tick_us = started.elapsed().as_micros() / 60;
        eprintln!("[t2017683] window blocks={total_blocks} build_per_tick_us={per_tick_us}");
        // 可见块约 11/轨 × 8 轨 ≈ 88；含余量发布不得超过可见的约 4 倍。
        assert!(
            total_blocks <= 400,
            "published window blocks {total_blocks} must stay bounded near visible ~88"
        );
        // 兜底：视口高未知或纵向偏移陈旧（与任何行不相交）时不裁剪，
        // 48 行都应有块，避免整表空白。
        for (scroll_y, viewport_height) in [(0.0, 0.0), (1.0e6, 512.0)] {
            let rows =
                timeline_blocks_by_track_window(&view, 1400.0, 3200.0, scroll_y, viewport_height);
            assert!(
                rows.iter().all(|row| !row.is_empty()),
                "fallback must publish every row (scroll_y={scroll_y}, vh={viewport_height})"
            );
        }
        // 纵向滚动到底部行时，底部行有块、顶部行被裁剪。
        let rows = timeline_blocks_by_track_window(&view, 1400.0, 3200.0, 47.0 * 64.0, 512.0);
        assert!(!rows[47].is_empty(), "bottom row must publish after scroll");
        assert!(rows[0].is_empty(), "top row must be culled after scroll");
    }

    #[test]
    fn grouping_keeps_global_indices_and_skips_unknown_tracks() {
        let blocks = [block(0, 1), block(1, 2), block(2, 1), block(3, 5)];
        let rows = timeline_blocks_by_track(3, &blocks);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].iter().map(|b| b.index).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(rows[1].iter().map(|b| b.index).collect::<Vec<_>>(), [1]);
        assert!(rows[2].is_empty());
    }
}

#[cfg(test)]
mod navigation_anchor_tests {
    use super::{
        TrackHeightBound, ZoomReproject, horizontal_scroll_for_anchor, row_anchor,
        track_height_drag_bound, vertical_scroll_for_anchor, vertical_zoom_target_percent,
        zoom_reproject_schedule,
    };
    use crate::bridge::{
        DEFAULT_TRACK_HEIGHT_PX, MAX_TRACK_HEIGHT_PX, MIN_TRACK_HEIGHT_PX,
        effective_track_height_px,
    };

    /// T-FIX-2020267 / ISS-MY855FND-642A4E：极端轨数下连续 V+/V- 的档位边界必须
    /// 确定、可上界钳位且不溢出；调用方据此给出极值提示，而不是静默或 panic。
    #[test]
    fn extreme_track_count_vertical_zoom_boundaries_stay_clamped() {
        // 338 轨（本单复现档）+ 2000 轨（更极端）都要能在 40%..=300% 全档位算出
        // 有限、有序、单行不超过 MAX_TRACK_HEIGHT_PX 的行高。
        for track_count in [338usize, 2000usize] {
            for percent in (40u32..=300u32).step_by(20) {
                let row_px = effective_track_height_px(DEFAULT_TRACK_HEIGHT_PX, percent);
                assert!(
                    (MIN_TRACK_HEIGHT_PX..=MAX_TRACK_HEIGHT_PX).contains(&row_px),
                    "row height {row_px}px out of bounds at {percent}%"
                );
                let stride = (track_count as u64).saturating_mul(u64::from(row_px));
                let max_sheet =
                    42u64 + (track_count as u64).saturating_mul(u64::from(MAX_TRACK_HEIGHT_PX));
                let bottom = 42u64.saturating_add(stride);
                assert!(
                    bottom <= max_sheet,
                    "sheet {bottom}px exceeds upper bound {max_sheet}px"
                );
            }
        }

        // 连续 V+：从 100% 递增到 300% 后，再按仍是 300% 且标记已钳位（响亮提示）。
        let mut percent = 100u32;
        for _ in 0..10 {
            let (next, at_limit) = vertical_zoom_target_percent(percent, true);
            assert!(!at_limit, "100%→300% ten steps must all move");
            percent = next;
        }
        assert_eq!(percent, 300);
        assert_eq!(vertical_zoom_target_percent(percent, true), (300, true));

        // 连续 V-：从 300% 递减到 40% 后，再按仍是 40% 且标记已钳位。
        for _ in 0..13 {
            let (next, at_limit) = vertical_zoom_target_percent(percent, false);
            assert!(!at_limit, "300%→40% thirteen steps must all move");
            percent = next;
        }
        assert_eq!(percent, 40);
        assert_eq!(vertical_zoom_target_percent(percent, false), (40, true));
    }

    /// ISS-MYCOHOCE-E5AAA9：轨道头拖拽目标越过有效行高界必须被判为撞界
    /// （调用方据此走与批量 V−/V+ 相同的极值披露），界内与恰达界不误报。
    #[test]
    fn track_height_drag_bound_detects_clamped_drag_targets() {
        // 100%：界内与恰达界不撞界，越界一像素即撞界。
        assert_eq!(track_height_drag_bound(MIN_TRACK_HEIGHT_PX, 100), None);
        assert_eq!(track_height_drag_bound(MAX_TRACK_HEIGHT_PX, 100), None);
        assert_eq!(
            track_height_drag_bound(MIN_TRACK_HEIGHT_PX - 1, 100),
            Some(TrackHeightBound::Min)
        );
        assert_eq!(
            track_height_drag_bound(MAX_TRACK_HEIGHT_PX + 1, 100),
            Some(TrackHeightBound::Max)
        );
        // 全局百分比参与判定：基准高本身在界内，缩放后越界同样撞界。
        assert_eq!(
            track_height_drag_bound(200, 200),
            Some(TrackHeightBound::Max)
        );
        assert_eq!(track_height_drag_bound(160, 200), None);
        assert_eq!(
            track_height_drag_bound(100, 40),
            Some(TrackHeightBound::Min)
        );
        assert_eq!(track_height_drag_bound(110, 40), None);
        assert_eq!(track_height_drag_bound(DEFAULT_TRACK_HEIGHT_PX, 0), None);
        // 撞界判定与投影钳制一致：撞界时有效高恰为对应界值。
        assert_eq!(effective_track_height_px(200, 200), MAX_TRACK_HEIGHT_PX);
        assert_eq!(effective_track_height_px(100, 40), MIN_TRACK_HEIGHT_PX);
    }

    #[test]
    fn horizontal_zoom_keeps_anchor_tick_at_same_screen_x() {
        assert_eq!(
            horizontal_scroll_for_anchor(3000, 500.0, 2, 6000.0, 1000.0),
            1000.0
        );
        assert_eq!(
            horizontal_scroll_for_anchor(3000, 500.0, 8, 6000.0, 1000.0),
            0.0
        );
    }

    #[test]
    fn zoom_step_reproject_coalesces_burst_into_one() {
        // T-FIX-2020394：连击/滚轮步进只排一次帧合并重投影，
        // 待发期间的后续步进并入同一次，不逐击同步全量重建。
        assert_eq!(zoom_reproject_schedule(false), ZoomReproject::Schedule);
        assert_eq!(zoom_reproject_schedule(true), ZoomReproject::Coalesce);
    }

    #[test]
    fn row_anchor_clamps_to_first_and_last_row() {
        let rows = [(0.0, 100.0), (100.0, 50.0)];
        assert_eq!(row_anchor(&rows, -1.0), (0, 0.0));
        assert_eq!(row_anchor(&rows, 20.0), (0, 0.2));
        assert_eq!(row_anchor(&rows, 150.0), (1, 1.0));
    }

    #[test]
    fn vertical_zoom_keeps_pointer_row_fraction() {
        let new_rows = [(0.0, 200.0), (200.0, 100.0)];
        assert_eq!(
            vertical_scroll_for_anchor(10.0, 40.0, 1, 0.5, &new_rows),
            220.0
        );
    }
}

#[cfg(test)]
mod update_model_in_place_tests {
    use super::update_model_in_place;
    use slint::{Model as _, ModelRc, VecModel};

    fn model_of(values: &[i32]) -> ModelRc<i32> {
        ModelRc::new(VecModel::from(values.to_vec()))
    }

    fn rows(model: &ModelRc<i32>) -> Vec<i32> {
        model.iter().collect()
    }

    fn identity(model: &ModelRc<i32>) -> usize {
        model.as_any().downcast_ref::<VecModel<i32>>().unwrap() as *const _ as usize
    }

    /// T-FIX-2017774：长度变化必须就地 insert/remove 同步同一模型，
    /// 不得返回 false 逼调用方整份换模型（reset 全量失效拖慢首帧）。
    #[test]
    fn length_changes_sync_in_place_without_model_reset() {
        // 双击建片段口径：空 -> 1 行。
        let model = model_of(&[]);
        let before = identity(&model);
        assert!(update_model_in_place(&model, &[7], |c, v| c == v, |v| *v));
        assert_eq!(rows(&model), vec![7]);
        assert_eq!(identity(&model), before);

        // 中间插入：公共前后缀不动。
        let model = model_of(&[1, 2, 4, 5]);
        let before = identity(&model);
        assert!(update_model_in_place(
            &model,
            &[1, 2, 3, 4, 5],
            |c, v| c == v,
            |v| *v
        ));
        assert_eq!(rows(&model), vec![1, 2, 3, 4, 5]);
        assert_eq!(identity(&model), before);

        // 中间删除 + 中段改写。
        assert!(update_model_in_place(
            &model,
            &[1, 9, 5],
            |c, v| c == v,
            |v| *v
        ));
        assert_eq!(rows(&model), vec![1, 9, 5]);
        assert_eq!(identity(&model), before);

        // 全删与全量替换。
        assert!(update_model_in_place(
            &model,
            &[] as &[i32],
            |c, v| c == v,
            |v| *v
        ));
        assert!(rows(&model).is_empty());
        assert!(update_model_in_place(
            &model,
            &[3, 1],
            |c, v| c == v,
            |v| *v
        ));
        assert_eq!(rows(&model), vec![3, 1]);
        assert_eq!(identity(&model), before);
    }
}

#[cfg(test)]
mod clip_create_refresh_domain_tests {
    use super::ProjectionDirtyDomains;

    /// T-FIX-2016820：双击建空片段只刷片段/时间轴两域，不得回退全量。
    #[test]
    fn clip_create_refresh_domains_are_a_strict_subset() {
        let domains = ProjectionDirtyDomains::SESSION_CLIPS
            .union(ProjectionDirtyDomains::TIMELINE_AUTOMATION);
        assert!(domains.contains(ProjectionDirtyDomains::SESSION_CLIPS));
        assert!(domains.contains(ProjectionDirtyDomains::TIMELINE_AUTOMATION));
        assert!(!domains.contains(ProjectionDirtyDomains::TRANSPORT));
        assert!(!domains.contains(ProjectionDirtyDomains::TRACKS_MIXER));
        assert!(!domains.contains(ProjectionDirtyDomains::DEVICES_ROUTING));
        assert_ne!(domains, ProjectionDirtyDomains::ALL);
    }
}

#[cfg(test)]
mod drum_gen_target_i18n_tests {
    use super::super::{current_language, drum_gen_target_text, set_current_language};
    use crate::cli::Language;

    /// ⭐ T-FIX-2016600（裁决 3718 OBS-1）：鼓机生成实建两条轨，目标行九语都得说出来。
    #[test]
    fn every_language_names_drum_track_and_bus_return() {
        let preset = "Studio Kit";
        let start_bar = 3;
        let drum_track = format!("{preset} Drums");
        let bus_track = format!("{preset} Drum Bus");
        let restore = current_language();
        for lang in Language::ALL {
            set_current_language(lang);
            let text = drum_gen_target_text(preset, start_bar);
            assert!(
                text.contains(&drum_track),
                "{lang:?} 目标行缺鼓轨名 `{drum_track}`：{text}"
            );
            assert!(
                text.contains(&bus_track),
                "{lang:?} 目标行缺 Drum Bus 轨名 `{bus_track}`：{text}"
            );
            assert!(
                text.contains(&start_bar.to_string()),
                "{lang:?} 目标行缺起始小节 {start_bar}：{text}"
            );
            assert!(text.contains("BPM"), "{lang:?} 目标行缺 BPM 约束：{text}");
        }
        set_current_language(restore);
    }
}

#[cfg(test)]
mod hscroll_first_frame_tests {
    use super::{ScrollCommit, scroll_cache_matches, scroll_commit};

    #[test]
    fn cold_cache_defers_projection_off_the_first_frame() {
        // T-FIX-2016823: a cache miss must not synchronously rebuild the
        // full projection inside the wheel callback (125-236ms first
        // frame on a 4.8k-clip project); a hit keeps the synchronous
        // fast path so continuous scrolling is unchanged.
        assert_eq!(scroll_commit(false), ScrollCommit::DeferredFirstFrame);
        assert_eq!(scroll_commit(true), ScrollCommit::Immediate);
    }

    #[test]
    fn cache_match_requires_same_revision_width_and_zoom() {
        let key = Some("3:head-a".to_owned());
        assert!(scroll_cache_matches(&key, 1600.0, 12.0, &key, 1600.4, 12.0));
        // Edit / save bumps the revision key: cold again.
        assert!(!scroll_cache_matches(
            &key,
            1600.0,
            12.0,
            &Some("4:head-a".to_owned()),
            1600.0,
            12.0
        ));
        assert!(!scroll_cache_matches(
            &key, 1600.0, 12.0, &key, 1200.0, 12.0
        ));
        assert!(!scroll_cache_matches(&key, 1600.0, 12.0, &key, 1600.0, 6.0));
        assert!(scroll_cache_matches(
            &None, 1600.0, 12.0, &None, 1600.0, 12.0
        ));
        assert!(!scroll_cache_matches(
            &None, 1600.0, 12.0, &key, 1600.0, 12.0
        ));
    }
}

/// `T-FIX-2017174`：音源管理状态行不得再出现「裸中文」（直接传给 `*_library_status` 的
/// 字面量）。所有文案必须走 `l9!` 或 `text_in(lang)` 九语闭集。
///
/// 红对照：改动前 `devices_transport.rs` / `exports_library.rs` / `tracks_mixer.rs` 共
/// 13 处裸中文状态行，本测试会逐条点名；改动后为 0。
#[test]
fn library_status_lines_is_never_raw_chinese() {
    const SOURCES: [(&str, &str); 3] = [
        ("devices_transport.rs", include_str!("devices_transport.rs")),
        ("exports_library.rs", include_str!("exports_library.rs")),
        ("tracks_mixer.rs", include_str!("tracks_mixer.rs")),
    ];
    let mut offenders: Vec<String> = Vec::new();
    for (name, src) in SOURCES {
        let bytes = src.as_bytes();
        let mut from = 0usize;
        while let Some(pos) = src[from..].find("_library_status(") {
            let start = from + pos + "_library_status(".len();
            let rest = &src[start..];
            let trimmed = rest.trim_start();
            if let Some(literal) = trimmed.strip_prefix('"') {
                let end = literal.find('"').unwrap_or(literal.len());
                let body = &literal[..end];
                if body.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
                    let line = src[..start].bytes().filter(|b| *b == b'\n').count() + 1;
                    offenders.push(format!("{name}:{line} {body}"));
                }
            }
            from = start;
            let _ = bytes;
        }
    }
    assert!(
        offenders.is_empty(),
        "音源管理状态行仍有裸中文字面量（应走 l9!/text_in）：{offenders:#?}"
    );
}

#[cfg(test)]
mod time_signature_commit_tests {
    use super::devices_transport::{TimeSignatureCommitError, time_signature_commit_ops_for};

    fn project_4_4() -> yeban_model::YebanProjectV1 {
        yeban_model::YebanProjectV1::default()
    }

    #[test]
    fn invalid_text_is_invalid_error() {
        let project = project_4_4();
        for text in ["", "abc", "4", "0/4", "33/4", "4/3", "4/0", "-1/4"] {
            assert_eq!(
                time_signature_commit_ops_for(&project, text, 0),
                Err(TimeSignatureCommitError::Invalid),
                "text={text:?}"
            );
        }
    }

    #[test]
    fn same_value_is_same_value_error() {
        let project = project_4_4();
        assert_eq!(
            time_signature_commit_ops_for(&project, "4/4", 0),
            Err(TimeSignatureCommitError::SameValue)
        );
    }

    #[test]
    fn twelve_eight_commits() {
        let project = project_4_4();
        let ops = time_signature_commit_ops_for(&project, "12/8", 0).expect("12/8 must commit");
        assert!(!ops.is_empty());
    }

    #[test]
    fn nonzero_playhead_adds_a_meter_point_without_reordering_from_tick_zero() {
        let project = project_4_4();
        // 第二小节（4/4 的 bar 2 从 tick 3840 起）内改 3/4：全局拍号必须保持 4/4，
        // 只在下一小节线（bar 3 = 7680）插入 3/4 映射点。
        let ops = time_signature_commit_ops_for(&project, "3/4", 4000)
            .expect("non-zero playhead must commit");
        assert_eq!(
            ops.len(),
            1,
            "only one meter point must be emitted: {ops:?}"
        );
        assert!(
            !ops.iter()
                .any(|op| matches!(op, yeban_model::Op::SetTimeSignature { .. })),
            "global time signature must stay 4/4: {ops:?}"
        );
        assert!(
            matches!(
                ops[0],
                yeban_model::Op::SetTimeSignaturePoint {
                    tick: 7680,
                    old_time_signature: None,
                    new_time_signature: Some(ts),
                } if ts.numerator == 3 && ts.denominator == 4
            ),
            "point must land on the next barline after the playhead: {ops:?}"
        );
    }

    #[test]
    fn piano_roll_beat_ticks_follow_beats_per_bar() {
        let source = include_str!("../../ui/console/piano_roll.slint");
        assert!(
            source.contains("for beat_i in") && source.contains("root.beats-per-bar"),
            "beat ticks must loop over beats-per-bar, not a fixed 8"
        );
        assert!(!source.contains("for beat_i in 8"));
    }
}

#[cfg(test)]
mod t2019783_receipt_reason_tests {
    use super::humanize_module_receipt;

    /// T-FIX-2019783 F2：带中文动作名的失败回执**只给 reason 不给 message** 时，
    /// 旧实现会渲染成光秃秃的「导入音频 没做成」（reason 通道只在 undo/redo 上
    /// 生效）。归一化/增益/导入三条拒绝路现在都走 `module_error_fields`，
    /// 因此这里必须把原因原样带出来。
    #[test]
    fn mapped_action_failure_with_reason_only_names_the_reason() {
        let text = humanize_module_receipt(
            "module:action=import-audio:outcome=error:reason=\"静默源（峰值 0）\"",
        );
        assert!(text.contains("导入音频"), "actual: {text}");
        assert!(text.contains("没做成"), "actual: {text}");
        assert!(text.contains("静默源（峰值 0）"), "actual: {text}");
        assert_ne!(text, "导入音频 没做成", "actual: {text}");
    }

    /// 同一个原因在**未映射**动作上也不许丢（走无对象兜底那支）。
    #[test]
    fn unmapped_action_failure_with_reason_names_the_reason() {
        let text = humanize_module_receipt(
            "module:action=normalize-peak:outcome=error:reason=\"该片段是静默源（峰值 0）\"",
        );
        assert!(text.contains("静默源（峰值 0）"), "actual: {text}");
        assert_ne!(text, "上一步操作没做成", "actual: {text}");
    }

    /// 片段增益拒收（F3）：模型给的原因必须出现在回执里，且回执不许是裸的
    /// 「上一步操作没做成」。
    #[test]
    fn clip_gain_apply_failure_carries_model_reason() {
        let text = humanize_module_receipt(
            "module:action=clip-gain:outcome=error:error=clip-gain-apply:\
             message=\"[编曲] 设置增益失败：片段不存在\"",
        );
        assert!(text.contains("设置增益失败"), "actual: {text}");
        assert!(text.contains("片段不存在"), "actual: {text}");
    }
}

#[cfg(test)]
mod overlay_panel_exclusion_tests {
    //! T-FIX-2019871：覆盖层互斥不再静默——打开音频设置 / 导出 WAV /
    //! 插件与 ARA 任一面板，先关另外两个（切换语义）；Esc 关三面板与
    //! 简版手册 Esc 行登记同钉。静态源断言（本机内存门禁不编译
    //! yeban-app 测试目标，CI 跑）：`cargo test -p yeban-app --lib
    //! overlay_panel_exclusion`。

    #[test]
    fn open_handlers_close_other_overlay_panels() {
        let helper = include_str!("mod.rs").replace("\r\n", "\n");
        assert_eq!(
            helper.matches("fn close_other_overlay_panels").count(),
            1,
            "mutual exclusion must have a single definition"
        );
        for close in [
            "ui.invoke_close_audio_settings()",
            "ui.invoke_close_export_wav()",
            "ui.set_plugin_panel_open(false)",
        ] {
            assert!(helper.contains(close), "helper must close via {close}");
        }
        for (source, call) in [
            (
                include_str!("tracks_mixer.rs"),
                "close_other_overlay_panels(&ui, OverlayPanel::AudioSettings)",
            ),
            (
                include_str!("exports_library.rs"),
                "close_other_overlay_panels(&ui, OverlayPanel::ExportWav)",
            ),
            (
                include_str!("aether_help.rs"),
                "close_other_overlay_panels(&ui, OverlayPanel::PluginPanel)",
            ),
        ] {
            assert_eq!(
                source.matches(call).count(),
                1,
                "open handler must call {call}"
            );
        }
    }

    #[test]
    fn lower_dock_plugin_entry_routes_through_host_callback() {
        let app = include_str!("../../ui/app.slint");
        assert!(
            app.contains("open-plugin-panel => { root.open-plugin-panel(); }"),
            "lower-dock entry must go through the host open handler"
        );
        assert!(
            !app.contains("root.plugin-panel-open = true"),
            "no direct flag set may bypass mutual exclusion"
        );
    }

    #[test]
    fn escape_closes_three_overlay_panels_and_manual_registers_it() {
        let app = include_str!("../../ui/app.slint");
        for close in [
            "if (root.export-wav-open) { export-wav-dialog.request-close(); return accept; }",
            "if (root.audio-settings-open) { root.close-audio-settings(); return accept; }",
            "if (root.plugin-panel-open) { root.plugin-close(); return accept; }",
        ] {
            assert!(app.contains(close), "Esc chain must close via {close}");
        }
        let manual = include_str!("../../../../docs/manual/01-overview.md");
        let esc_row = manual
            .lines()
            .find(|line| line.contains("取消：Esc"))
            .expect("brief manual Esc row must exist");
        for panel in ["音频设置", "导出 WAV", "插件与 ARA"] {
            assert!(esc_row.contains(panel), "Esc row must register {panel}");
        }
    }
}

#[cfg(test)]
mod cancel_dialog_close_tests {
    //! T-FIX-2019886：Esc（`Action::Cancel`）链覆盖六个模态对话框
    //! （人性化 / drum-pattern / 声音库 / 音频设置 / OTCP / 相位对齐）
    //! 的关闭入口，单定义 helper 在手势收尾之前调用；去掉任一入口
    //! 本判据须红。静态源断言（本机内存门禁不编译 yeban-app 测试
    //! 目标，CI 跑）：`cargo test -p yeban-app --lib cancel_dialog_close`。

    #[test]
    fn cancel_chain_closes_six_dialogs_before_gesture_tail() {
        let helper = include_str!("mod.rs").replace("\r\n", "\n");
        assert_eq!(
            helper.matches("fn close_dialog_on_cancel").count(),
            1,
            "dialog Esc close must have a single definition"
        );
        for entry in [
            "if ui.get_humanize_open() {\n        ui.invoke_close_humanize();",
            "if ui.get_drum_pattern_open() {\n        ui.invoke_close_drum_pattern();",
            "if ui.get_sound_library_open() {\n        ui.invoke_close_sound_library();",
            "if ui.get_audio_settings_open() {\n        ui.invoke_close_audio_settings();",
            "if ui.get_otcp_open() {\n        ui.invoke_close_otcp();",
            "if ui.get_phase_align_open() {\n        ui.invoke_close_phase_align();",
        ] {
            assert!(helper.contains(entry), "helper must cover {entry}");
        }
        let chain = include_str!("exports_library.rs");
        let call = chain
            .find("if close_dialog_on_cancel(ui)")
            .expect("Cancel chain must call the dialog close helper");
        let gesture = chain
            .find("let height = cancel_track_height_drag(ui, undo);")
            .expect("gesture tail must exist");
        assert!(call < gesture, "dialog close must precede the gesture tail");
    }

    #[test]
    fn automation_clipboard_paste_and_cut_do_not_double_borrow_undo_port() {
        let roll = include_str!("roll_editing.rs");
        let paste_body = roll
            .split("pub fn clipboard_paste_automation_from_port(")
            .nth(1)
            .and_then(|rest| rest.split("\n/// ").next())
            .expect("clipboard_paste_automation_from_port must exist");
        assert!(
            !paste_body.contains("with_project(|project| clipboard_paste_automation("),
            "clipboard_paste_automation_from_port must release RefCell borrow before commit_ops"
        );
        assert!(
            paste_body.contains("port.commit_ops("),
            "clipboard_paste_automation_from_port must commit planned ops outside with_project"
        );
        let tests_src = include_str!("tests.rs");
        let cut_body = tests_src
            .split("pub(super) fn clipboard_cut_from_port(")
            .nth(1)
            .and_then(|rest| rest.split("\n#[cfg(test)]").next())
            .expect("clipboard_cut_from_port must exist");
        assert!(
            !cut_body.contains("with_project(|project| clipboard_cut_automation("),
            "clipboard_cut_from_port must call clipboard_cut_automation_from_port outside with_project"
        );
        assert!(
            cut_body.contains("clipboard_cut_automation_from_port(ui, port)"),
            "clipboard_cut_from_port must dispatch to clipboard_cut_automation_from_port"
        );
    }
}

/// T-FIX-2021412 / ISS-MYCOH9HY-786E4B: dragging a track-head bottom
/// handle to resize the row must not reset horizontal scroll. The reset
/// came from the header press selecting the track first: selection runs
/// the roll-focus linkage, which scrolls horizontally to the track
/// first note when it is outside the viewport. Batch V+/V- never
/// selects, so it never reset. The handle zone now grabs the height
/// only, on both header sides, while a normal header press still
/// selects (and keeps the roll-focus linkage). Static source assertion
/// (this box does not compile the yeban-app test target; CI runs it):
/// `cargo test -p yeban-app --lib track_height_handle`.
#[cfg(test)]
mod track_height_handle_scroll_tests {
    #[test]
    fn height_handle_press_does_not_select_track_on_either_header_side() {
        let arrangement = include_str!("../../ui/arrangement.slint").replace("\r\n", "\n");
        let handle_guard = "if self.mouse-y >= self.height - 6px {";
        assert_eq!(
            arrangement.matches(handle_guard).count(),
            2,
            "both track-header copies must guard the bottom-edge height handle"
        );
        assert_eq!(
            arrangement
                .matches("root.track-height-grab(idx, self.mouse-y);")
                .count(),
            2,
            "both header copies keep exactly one height grab"
        );
        // The pre-fix shape selected before deciding grab kind, so the
        // height press inherited the selection scroll reset.
        assert_eq!(
            arrangement
                .matches("if self.mouse-y < self.height - 6px {")
                .count(),
            0,
            "selection must not run before the handle-zone decision"
        );
        // Normal header presses still select and reorder-grab, once per
        // side; the accessible default action adds one select per side.
        assert_eq!(arrangement.matches("root.track-select(idx);").count(), 4);
        assert_eq!(
            arrangement
                .matches("root.track-reorder-grab(idx, root.track-ys[idx] + self.mouse-y);")
                .count(),
            2
        );
        // Each height grab sits inside its guard, before the else branch
        // that selects: guard, then grab, then the selecting else.
        for (guard_at, _) in arrangement.match_indices(handle_guard) {
            let block = &arrangement[guard_at..];
            let grab_at = block
                .find("root.track-height-grab(idx, self.mouse-y);")
                .expect("height grab inside handle guard");
            let else_at = block.find("} else {").expect("selecting else branch");
            assert!(
                grab_at < else_at,
                "height grab must precede the selecting else branch"
            );
            assert!(
                !block[..else_at].contains("root.track-select"),
                "no track selection inside the height-handle branch"
            );
        }
    }
}

/// T-FIX-2021414 / ISS-MYCOHKWU-792C14: dragging a track-head bottom
/// handle to change the row height (81 to 141 physical px at 150
/// percent) silently cleared the selected clip, with no toast, while
/// batch V+/V- kept the selection. The clearing site is track
/// selection itself: `wire_track_select` empties the clip selection
/// when a header press selects a track, and the pre-fix handle press
/// selected the track before grabbing the height. T-FIX-2021412
/// removed that press-time selection for the scroll symptom; this
/// test pins the clip-selection half of the same root cause, which
/// no earlier test covered: the handle branch cannot reach track
/// selection on either header side, the whole host height gesture
/// (grab, drag, release, cancel and the shared row-geometry
/// reprojection) writes no selection state at all, and batch V+/V-
/// shares that same reprojection, so a pure layout height change
/// cannot alter clip selection on either path. Static source
/// assertion (this box does not compile the yeban-app test target;
/// CI runs it):
/// `cargo test -p yeban-app --lib track_height_drag_keeps_clip_selection`.
#[cfg(test)]
mod track_height_drag_keeps_clip_selection_tests {
    #[test]
    fn track_height_drag_keeps_clip_selection() {
        let arrangement = include_str!("../../ui/arrangement.slint").replace("\r\n", "\n");
        let handle_guard = "if self.mouse-y >= self.height - 6px {";
        assert_eq!(
            arrangement.matches(handle_guard).count(),
            2,
            "both track-header copies must guard the bottom-edge height handle"
        );
        for (guard_at, _) in arrangement.match_indices(handle_guard) {
            let block = &arrangement[guard_at..];
            let grab_at = block
                .find("root.track-height-grab(idx, self.mouse-y);")
                .expect("height grab inside handle guard");
            let else_at = block.find("} else {").expect("selecting else branch");
            assert!(
                grab_at < else_at,
                "height grab must precede the selecting else branch"
            );
            assert!(
                !block[..else_at].contains("root.track-select"),
                "the height handle must not select the track, because \
                 track selection clears the clip selection"
            );
            assert!(
                !block[..else_at].contains("root.select-track"),
                "the height handle must not reach the other selection entry"
            );
        }

        let mixer = include_str!("tracks_mixer.rs").replace("\r\n", "\n");
        // The one clip-selection clearing write in this file belongs to
        // track selection, which the handle branch above cannot reach.
        assert_eq!(
            mixer
                .matches("ui.set_selected_clip_ulid(\"\".into());")
                .count(),
            1,
            "exactly one clip-selection clearing write in tracks_mixer"
        );
        let select_at = mixer
            .find("pub fn wire_track_select")
            .expect("wire_track_select must exist");
        let clear_at = mixer
            .find("ui.set_selected_clip_ulid(\"\".into());")
            .expect("clearing write must exist");
        assert!(
            clear_at > select_at,
            "the clearing write stays inside track selection"
        );
        // The full host height gesture, from the fast row-geometry
        // apply through grab, drag wiring, release and cancel, writes
        // no selection state: a pure layout change cannot clear or
        // move the clip selection, and needs no disclosure toast.
        let gesture_start = mixer
            .find("pub(super) fn apply_row_geometry_fast")
            .expect("apply_row_geometry_fast must exist");
        let gesture_end = mixer
            .find("pub(super) fn cancel_track_height_drag")
            .expect("cancel_track_height_drag must exist");
        let gesture = &mixer[gesture_start..gesture_end];
        for forbidden in [
            "selected_clip",
            "set_selected",
            "apply_clip_selection",
            "refresh_timeline_block_selected",
        ] {
            assert!(
                !gesture.contains(forbidden),
                "height gesture must not touch selection state: {forbidden}"
            );
        }
        assert!(
            gesture.contains("pub(super) fn reproject_track_heights"),
            "the gesture region must cover the shared reprojection"
        );

        // Batch V+/V- keeps the selection because it shares the same
        // reprojection; pin that sharing so the two height paths
        // cannot drift apart again.
        let exports = include_str!("exports_library.rs").replace("\r\n", "\n");
        let zoom_at = exports
            .find("pub(super) fn zoom_vertical_step")
            .expect("zoom_vertical_step must exist");
        assert!(
            exports[zoom_at..]
                .split("\n/// ")
                .next()
                .is_some_and(|body| body.contains("reproject_track_heights(ui, port);")),
            "batch vertical zoom must reuse the height reprojection"
        );
    }
}

/// T-FIX-2021413 / ISS-MYCOHHF0-C266B2: at 150 percent scaling the clip
/// kept a fixed 52 logical px floor (78 physical px), so a minimum
/// 42px drawn lane (63 physical) overflowed by 21 physical px over the
/// next track head and neighbour clip, and the default 54px drawn
/// lane (81 physical) still overflowed by 3. Clip height must follow
/// the lane exactly as `RowGeometry::clip_height` defines it, with no
/// fixed floor on the clip or its inner waveform, note preview and
/// fade handles. Static source plus geometry assertion (this box does
/// not compile the yeban-app test target; CI runs it):
/// `cargo test -p yeban-app --lib clip_height_follows_lane`.
#[cfg(test)]
mod clip_height_follows_lane_tests {
    use crate::bridge::{CLIP_ROW_INSET_PX, RowGeometry};

    #[test]
    fn clip_height_follows_lane_without_fixed_floor() {
        let arrangement = include_str!("../../ui/arrangement.slint").replace("\r\n", "\n");
        assert_eq!(
            arrangement
                .matches("height: Math.max(0px, parent.height - 8px);")
                .count(),
            1,
            "clip height must derive from the lane height"
        );
        assert_eq!(
            arrangement.matches("Math.max(52px, parent.height").count(),
            0,
            "the fixed 52px clip floor must be gone"
        );
        assert_eq!(
            arrangement
                .matches("height: Math.max(0px, parent.height - 26px);")
                .count(),
            2,
            "waveform and note preview shrink with the clip"
        );
        assert_eq!(
            arrangement
                .matches("height: Math.max(0px, parent.height - 30px);")
                .count(),
            2,
            "both fade handles shrink with the clip"
        );
        assert_eq!(
            arrangement.matches("Math.max(22px, parent.height").count(),
            0,
            "no inner fixed floor may exceed a short clip"
        );
        // Minimum, default and first no-overflow strides: drawn lanes
        // 42, 54 and 60 logical px (63, 81 and 90 physical at 150
        // percent). The clip bottom stays one inset inside the lane.
        for stride in [44.0_f32, 56.0, 62.0] {
            let row = RowGeometry {
                y: 0.0,
                stride,
                height_px: stride as u32,
            };
            let bottom = CLIP_ROW_INSET_PX + row.clip_height();
            assert!(
                bottom <= row.drawn_height() - CLIP_ROW_INSET_PX,
                "clip bottom {bottom} must stay inside drawn lane {}",
                row.drawn_height()
            );
            assert_eq!(row.clip_height(), row.drawn_height() - 8.0);
        }
    }
}

/// T-FIX-2020535: placement cue 必须出现在 GUI marker-list（与 playback
/// marker 区分）、可解析跳转 tick、参与上一个/下一个；孤儿 cue 不入列。
#[cfg(test)]
mod placement_cue_marker_list_tests {
    use super::{
        PLACEMENT_CUE_LIST_ID_PREFIX, marker_list_items_for_project, marker_or_cue_jump_tick,
        placement_cue_delete_target, placement_cue_jump_tick,
    };

    #[test]
    fn placement_cue_is_listed_and_jumpable() {
        let mut project = yeban_model::samples::filled_project();
        let (track_name, placement_id, start_tick) = project
            .tracks
            .values()
            .find_map(|track| {
                track
                    .clips
                    .iter()
                    .next()
                    .map(|(pid, placement)| (track.name.clone(), *pid, placement.start_tick))
            })
            .expect("fixture placement");
        project.placement_cues.insert(
            placement_id,
            yeban_model::PlacementCue {
                name: "ToDelete".to_owned(),
                number: "Q7".to_owned(),
                notes: String::new(),
                standby: false,
            },
        );
        // 孤儿 cue：placement 不存在，不得入列。
        project.placement_cues.insert(
            yeban_model::EntityId::new(),
            yeban_model::PlacementCue {
                name: "Orphan".to_owned(),
                ..Default::default()
            },
        );
        project.markers.push(yeban_model::PlaybackMarker {
            id: yeban_model::EntityId::new(),
            tick: start_tick + 960,
            label: "Marker 1".to_owned(),
        });

        let items = marker_list_items_for_project(&project);
        assert_eq!(items.len(), 2, "cue + marker, orphan excluded: {items:?}");
        let cue = &items[0];
        assert!(cue.is_cue);
        assert_eq!(
            cue.id.as_str(),
            format!(
                "{PLACEMENT_CUE_LIST_ID_PREFIX}{}",
                placement_id.to_canonical_string()
            )
        );
        assert_eq!(cue.label.as_str(), "Q7");
        let cue_position =
            yeban_model::BarGrid::new(project.time_signature, &project.time_signature_map)
                .expect("fixture 4/4 grid")
                .timecode_at(start_tick);
        assert_eq!(
            cue.display.as_str(),
            format!("Cue Q7 ToDelete · {track_name} · {cue_position} · {start_tick} tick")
        );
        assert!(!items[1].is_cue, "playback marker stays distinct");

        assert_eq!(
            placement_cue_jump_tick(&project, cue.id.as_str()),
            Some(start_tick)
        );
        assert_eq!(placement_cue_jump_tick(&project, "cue:not-an-id"), None);
        assert_eq!(
            marker_or_cue_jump_tick(&project, start_tick + 1, false),
            Some(start_tick),
            "prev from just after cue lands on cue"
        );
        if start_tick > 0 {
            assert_eq!(
                marker_or_cue_jump_tick(&project, 0, true),
                Some(start_tick),
                "next from 0 reaches cue before marker"
            );
        }
        assert_eq!(
            marker_or_cue_jump_tick(&project, start_tick, true),
            Some(start_tick + 960),
            "next from cue tick reaches marker"
        );
    }

    /// T-FIX-2020997: 选中 placement cue 行后 Delete 只清除该 cue 身份：
    /// 轨道与全部摆放原样保留，撤销可恢复 cue；无效 id 不产生任何 op。
    #[test]
    fn placement_cue_delete_targets_only_cue_and_keeps_tracks_and_clips() {
        let mut project = yeban_model::samples::filled_project();
        let (track_id, placement_id) = project
            .tracks
            .iter()
            .find_map(|(track_id, track)| track.clips.keys().next().map(|pid| (*track_id, *pid)))
            .expect("fixture placement");
        let cue = yeban_model::PlacementCue {
            name: "Q7 Name".to_owned(),
            number: "Q7".to_owned(),
            notes: "keep-notes".to_owned(),
            standby: true,
        };
        project.placement_cues.insert(placement_id, cue);
        let list_id = format!(
            "{PLACEMENT_CUE_LIST_ID_PREFIX}{}",
            placement_id.to_canonical_string()
        );
        let (op, label) =
            placement_cue_delete_target(&project, &list_id).expect("cue delete target");
        let track_name = project.tracks[&track_id].name.clone();
        assert_eq!(label, format!("Q7 Q7 Name · {track_name}"));
        match &op {
            yeban_model::Op::SetClipPlacementCue {
                track_id: op_track,
                placement_id: op_placement,
                old_cue: Some(old),
                new_cue,
            } => {
                assert_eq!(*op_track, track_id);
                assert_eq!(*op_placement, placement_id);
                assert_eq!(old.number, "Q7");
                assert_eq!(old.name, "Q7 Name");
                assert_eq!(old.notes, "keep-notes");
                assert!(new_cue.is_none(), "delete clears only the cue identity");
            }
            other => panic!("unexpected delete op: {other:?}"),
        }

        let mut doc = project.clone();
        let track_count = doc.tracks.len();
        let clip_counts: Vec<usize> = doc.tracks.values().map(|track| track.clips.len()).collect();
        let pool_len = doc.clip_pool.len();
        op.apply(&mut doc).expect("delete placement cue applies");
        assert_eq!(doc.tracks.len(), track_count, "tracks must stay intact");
        assert_eq!(
            doc.tracks
                .values()
                .map(|track| track.clips.len())
                .collect::<Vec<_>>(),
            clip_counts,
            "placements/clips must stay intact"
        );
        assert_eq!(doc.clip_pool.len(), pool_len);
        assert!(!doc.placement_cues.contains_key(&placement_id));
        op.apply_inverse(&mut doc).expect("undo restores cue");
        assert_eq!(
            doc.placement_cues.get(&placement_id),
            Some(&project.placement_cues[&placement_id])
        );

        assert!(placement_cue_delete_target(&project, "cue:not-an-id").is_none());
        let orphan = format!(
            "{PLACEMENT_CUE_LIST_ID_PREFIX}{}",
            yeban_model::EntityId::new().to_canonical_string()
        );
        assert!(placement_cue_delete_target(&project, &orphan).is_none());
    }
}

/// T-FIX-2020659: marker-list 行显示用户可读小节.拍位置，原始 tick 仅作次要信息。
#[cfg(test)]
mod marker_list_position_tests {
    use super::marker_list_items_for_project;

    #[test]
    fn marker_rows_show_musical_position_with_tick_secondary() {
        let mut project = yeban_model::samples::filled_project();
        project.time_signature = yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        project.time_signature_map.clear();
        project.markers.clear();
        project.markers.push(yeban_model::PlaybackMarker {
            id: yeban_model::EntityId::new(),
            tick: 4_800, // 4/4, PPQ 960 => 002.02.000
            label: "Verse".to_owned(),
        });
        project.markers.push(yeban_model::PlaybackMarker {
            id: yeban_model::EntityId::new(),
            tick: 0,
            label: String::new(),
        });
        let items = marker_list_items_for_project(&project);
        assert_eq!(
            items[0].display.as_str(),
            "未命名标记 · 001.01.000 · 0 tick"
        );
        assert_eq!(items[1].display.as_str(), "Verse · 002.02.000 · 4800 tick");
        for item in &items {
            let display = item.display.as_str();
            assert!(
                display.contains('.') && !display.contains("· 未命名标记 · 4800 tick"),
                "row must include readable musical position, got: {display}"
            );
        }
    }

    #[test]
    fn same_tick_cues_stack_into_distinct_rows_and_unique_ticks_stay_single_row() {
        let mut project = yeban_model::samples::filled_project();
        project.markers.clear();
        project.placement_cues.clear();
        let mut placement_ids = Vec::new();
        for track in project.tracks.values_mut() {
            if let Some((placement_id, placement)) = track.clips.iter_mut().next() {
                placement.start_tick = 240;
                placement_ids.push(*placement_id);
                if placement_ids.len() == 2 {
                    break;
                }
            }
        }
        assert_eq!(placement_ids.len(), 2, "fixture must expose two placements");
        project.placement_cues.insert(
            placement_ids[0],
            yeban_model::PlacementCue {
                number: "C-01".to_owned(),
                name: "Intro".to_owned(),
                ..Default::default()
            },
        );
        project.placement_cues.insert(
            placement_ids[1],
            yeban_model::PlacementCue {
                number: "C-02".to_owned(),
                name: "Verse".to_owned(),
                ..Default::default()
            },
        );
        project.markers.push(yeban_model::PlaybackMarker {
            id: yeban_model::EntityId::new(),
            tick: 2_880,
            label: "Marker 1".to_owned(),
        });
        let items = super::marker_list_items_for_project(&project);
        assert_eq!(items.len(), 3, "{items:?}");
        assert_eq!(
            (items[0].tick, items[1].tick, items[2].tick),
            (240, 240, 2_880)
        );
        assert_eq!((items[0].label.as_str(), items[0].stack_index), ("C-01", 0));
        assert_eq!((items[1].label.as_str(), items[1].stack_index), ("C-02", 1));
        assert_eq!(
            (items[2].label.as_str(), items[2].stack_index),
            ("Marker 1", 0)
        );
        for item in &items {
            assert_eq!(
                item.stack_rows, 2,
                "global row count covers the same-tick pair"
            );
        }

        project.markers[0].tick = 5_760;
        project
            .tracks
            .values_mut()
            .filter_map(|track| track.clips.iter_mut().next())
            .nth(1)
            .expect("second placement")
            .1
            .start_tick = 3_840;
        let single = super::marker_list_items_for_project(&project);
        assert_eq!(single.len(), 3);
        assert!(
            single
                .iter()
                .all(|item| item.stack_index == 0 && item.stack_rows == 1)
        );
    }
}

#[cfg(test)]
mod t2020576_receipt_locale_tests {
    use super::super::{current_language, set_current_language};
    use super::humanize_module_receipt;
    use crate::cli::Language;

    /// T-FIX-2020576：非中文界面下回执前缀（动作名 + 没做成）随语言，
    /// 不再「启动选择器 没做成 · <已本地化正文>」混排。
    #[test]
    fn receipt_prefix_follows_ui_language() {
        let restore = current_language();
        set_current_language(Language::EnUs);
        let text = humanize_module_receipt(
            "module:action=startup-chooser:outcome=error:message=\"Failed to open\"",
        );
        set_current_language(restore);
        assert!(text.contains("Startup chooser"), "actual: {text}");
        assert!(text.contains("failed"), "actual: {text}");
        assert!(!text.contains("启动选择器"), "actual: {text}");
        assert!(!text.contains("没做成"), "actual: {text}");
    }
}
