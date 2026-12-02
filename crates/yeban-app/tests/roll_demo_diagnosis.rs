//! T-FIX-2004690（原 T-FIX-192 D1/D5）回归：窗外音符不得被钳到底行，底行不得画出网格。
//!
//! 夹具用 81 颗贝斯音（28–50，每个音高 3 颗）走**真实打开路径**：
//! `ProjectArchive` → `PortOpenProject::open_runtime` → `apply_view`。
//! 判据不看“控件树里有 81 个矩形”，而是逐颗核对：
//! - 注入的每个音高都在 `roll-min-pitch..=roll-max-pitch`；
//! - 每个 `note-ys` 的块（顶沿 + 10px 块高）都完整落在网格高度内；
//! - 每个 `note-positions + note-widths` 都完整落在网格宽度内；
//! - 注入数 = 按同一条窗口/网格口径算出的期望数。
//!
//! ⚠ 真实《雨声太吵》.yeban 在 git LFS，当前 clone 未取到；本判据用同一形状的
//! 81 音合成工程钉住投影口径。实 demo 打开需在取到 LFS 资产后补跑（见回执）。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use slint::Model as _;
use yeban_app::bridge::{
    NOTE_BLOCK_HEIGHT_PX, NOTE_ORIGIN_X_PX, PITCH_LANE_COUNT, PITCH_LANE_HEIGHT_PX, ViewState,
    pitch_lane_y_with_base,
};
use yeban_app::host::{self, OpenProjectRuntime};
use yeban_app::scene::DemoScene;
use yeban_app::undo::{UndoPort, UndoSession};
use yeban_model::project::ClipContent;
use yeban_model::{EntityId, MidiNote, YebanProjectV1};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::LivePort;

const WINDOW: Size = Size::new(1440, 900);
const NOW_MS: u64 = 1_760_000_000_000;

fn track_named(project: &YebanProjectV1, name: &str) -> EntityId {
    project
        .tracks
        .values()
        .find(|track| track.name == name)
        .unwrap_or_else(|| panic!("夹具必须有 {name} 轨"))
        .id
}

/// 把一条 MIDI 轨的第一个 MIDI 片段替换成 `notes`（清空其余摆放）。
fn set_midi_notes(project: &mut YebanProjectV1, track_id: EntityId, notes: &[(u64, u8)]) {
    let mut clip_id = None;
    for placement in project.tracks.get(&track_id).expect("轨").clips.values() {
        if matches!(
            &project.clip_pool[&placement.clip_id].content,
            ClipContent::Midi { .. }
        ) {
            clip_id = Some(placement.clip_id);
            break;
        }
    }
    let clip_id = clip_id.expect("夹具必须已有 MIDI 片段");
    let ClipContent::Midi { notes: slot } = &mut project
        .clip_pool
        .get_mut(&clip_id)
        .expect("片段池条目")
        .content
    else {
        unreachable!("上面已判过是 MIDI");
    };
    slot.clear();
    for (start_tick, pitch) in notes {
        let note_id = EntityId::new();
        slot.insert(note_id, MidiNote::new(note_id, *start_tick, *pitch, 480));
    }
}

fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-roll-demo-diagnosis-{}-{}",
        std::process::id(),
        EntityId::new().to_canonical_string()
    ));
    std::fs::create_dir_all(&dir).expect("建临时目录");
    dir
}

fn write_container(dir: &std::path::Path, name: &str, project: &YebanProjectV1) -> PathBuf {
    let path = dir.join(name);
    let archive = yeban_model::container::ProjectArchive {
        project: project.clone(),
        history_dag: Vec::new(),
        proposals: None,
        assets: yeban_model::samples::filled_project_assets(),
        embedded_presets: Vec::new(),
        load_notes: Vec::new(),
    };
    yeban_app::save::save_archive_file(&archive, &path).expect("写出一份真容器");
    path
}

#[test]
fn bass_demo_open_injects_only_note_boxes_inside_the_pitch_window_and_grid() {
    let dir = scratch_dir();
    let mut project = yeban_model::samples::filled_project();
    let lead = track_named(&project, "Lead");
    // 81 颗：27 个音高 × 3 颗，最低 28、最高 54 —— 与诊断的《雨声太吵》贝斯同形状。
    let mut notes = Vec::new();
    for pitch in 28_u8..=54 {
        for rep in 0..3_u64 {
            notes.push((rep * 480 + u64::from(pitch) * 240, pitch));
        }
    }
    set_midi_notes(&mut project, lead, &notes);
    let path = write_container(&dir, "bass-81.yeban", &project);

    let view = ViewState::from_project(&project).expect("投影");
    let port = Rc::new(UndoPort::new(
        UndoSession::open(
            "<roll-demo-diagnosis>",
            "yeban-app",
            project.clone(),
            NOW_MS,
        )
        .expect("打开会话"),
    ));
    let scene = DemoScene::from_view(&view);
    let live = LivePort::new(WINDOW, Permission::Interactive, None, || {
        host::build_main_window(&view, &scene)
    })
    .expect("Tier-1 平台 + 生产窗口构造入口");
    let ui = live.ui();
    live.ui().invoke_apply_dock_tab("pianoroll".into());
    let runtime = host::PortOpenProject {
        port: Rc::clone(&port),
        production: None,
        quanta: 0,
        after: Rc::new(|_, _, _| Ok(())),
    };
    runtime.open_runtime(ui, &path).expect("打开 81 音工程");

    let grid_height = ui.get_piano_roll_grid_height();
    let grid_width = ui.get_piano_roll_grid_width();
    assert!(
        grid_height > 0.0,
        "网格高度必须由 PianoRoll 上报（实际 {grid_height}）；未上报就无法裁底行"
    );
    assert!(
        grid_width > NOTE_ORIGIN_X_PX,
        "网格宽度必须由 PianoRoll 上报（实际 {grid_width}）；未上报就无法裁右沿"
    );
    let base = u8::try_from(ui.get_roll_base_pitch()).expect("base 在 u8");
    let min_pitch = u8::try_from(ui.get_roll_min_pitch()).expect("min 在 u8");
    let max_pitch = u8::try_from(ui.get_roll_max_pitch()).expect("max 在 u8");

    let mut pitch_by_id = BTreeMap::new();
    for entry in project.clip_pool.values() {
        if let ClipContent::Midi { notes } = &entry.content {
            for note in notes.values() {
                pitch_by_id.insert(note.id.to_canonical_string(), note.pitch);
            }
        }
    }

    let visible = ui.get_note_ulids();
    let ys = ui.get_note_ys();
    let xs = ui.get_note_positions();
    let widths = ui.get_note_widths();
    assert_eq!(
        visible.row_count(),
        ys.row_count(),
        "ulids / ys 必须同索引集"
    );
    assert_eq!(
        visible.row_count(),
        xs.row_count(),
        "ulids / positions 必须同索引集"
    );
    assert_eq!(
        visible.row_count(),
        widths.row_count(),
        "ulids / widths 必须同索引集"
    );
    assert!(ys.row_count() > 0, "至少要有窗内音符被注入");
    for index in 0..ys.row_count() {
        let y = ys.row_data(index).expect("ys 有该下标");
        assert!(
            y >= 0.0 && y + NOTE_BLOCK_HEIGHT_PX <= grid_height,
            "第 {index} 颗音符块 y={y} 不在网格 [0, {grid_height}] 内（会被 clip 裁掉）"
        );
        let x = xs.row_data(index).expect("positions 有该下标");
        let width = widths.row_data(index).expect("widths 有该下标");
        assert!(
            x >= 0.0 && x + width <= grid_width - NOTE_ORIGIN_X_PX,
            "第 {index} 颗音符块 x={x}..{} 不在网格横向 [0, {}] 内",
            x + width,
            grid_width - NOTE_ORIGIN_X_PX
        );
        let ulid = visible.row_data(index).expect("ulid 有该下标");
        let pitch = pitch_by_id
            .get(ulid.as_str())
            .expect("注入身份必须来自工程");
        assert!(
            pitch >= &min_pitch && pitch <= &max_pitch,
            "注入身份 {ulid} 的音高 {pitch} 在窗口 {min_pitch}..={max_pitch} 之外"
        );
    }

    // 独立重算期望：只保留音高在窗口内、且块完整落在网格内的音符。
    let expected = pitch_by_id
        .values()
        .filter(|pitch| **pitch >= min_pitch && **pitch <= max_pitch)
        .filter(|pitch| {
            let y = pitch_lane_y_with_base(**pitch, base);
            y >= 0.0 && y + NOTE_BLOCK_HEIGHT_PX <= grid_height
        })
        .count();
    eprintln!(
        "[T-FIX-2004690] base={base} window={min_pitch}..={max_pitch} injected={} expected={expected} grid={grid_width}x{grid_height}",
        visible.row_count()
    );
    assert_eq!(
        visible.row_count(),
        expected,
        "注入数必须等于窗口+网格裁剪后的期望数（base={base}, 窗口={min_pitch}..={max_pitch}, 网格高={grid_height}）"
    );
    assert!(
        visible.row_count() < 81,
        "81 颗里应有窗外/底行被裁；若全注入说明 D1/D5 未真正收窄"
    );
    assert!(
        grid_height < PITCH_LANE_COUNT as f32 * PITCH_LANE_HEIGHT_PX,
        "本判据要求网格确实放不下 16 行（实际 {grid_height}px）；否则裁底行是空话"
    );
}
