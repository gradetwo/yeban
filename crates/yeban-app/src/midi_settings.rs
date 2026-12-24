//! Settings entry for routing physical MIDI input to the selected MIDI track.

use crate::ui::MainWindow;
use slint::ComponentHandle as _;

fn wire_close(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_close_midi_input_settings(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_midi_input_settings_open(false);
            ui.invoke_focus_shortcut_layer();
        }
    });
}

#[cfg(not(feature = "midi-input"))]
/// Install a visible feature-disabled state when the build omits MIDI support.
pub fn wire(ui: &MainWindow) {
    wire_close(ui);
    let weak = ui.as_weak();
    ui.on_open_midi_input_settings(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_midi_input_settings_status(
                crate::midi_in::MidiInError::FeatureDisabled
                    .to_string()
                    .into(),
            );
            ui.set_midi_input_settings_open(true);
            ui.invoke_focus_midi_input_settings();
        }
    });
}

#[cfg(feature = "midi-input")]
pub use enabled::{MidiInputSettings, wire};

#[cfg(feature = "midi-input")]
mod enabled {
    use super::{MainWindow, wire_close};
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use slint::{ComponentHandle as _, ModelRc, VecModel};
    use yeban_engine::ring::EngineEvent;
    use yeban_midi_io::input::{
        MidiEvent, MidiInputSession, enumerate_input_ports, open_input_by_name,
    };
    use yeban_model::project::{AutomationTarget, TrackKind};
    use yeban_model::{EntityId, Op, OpOrigin};

    use crate::engine_host::EngineHost;
    use crate::host::{now_ms, report_notice, selected_track_entity};
    use crate::midi_learn::{
        BindOutcome, LearnTarget, MAX_BINDINGS, MidiLearnBinding, MidiLearnTable, cc_value_to_param,
    };
    use crate::midi_live::{
        LiveEventSource, MpePumpState, NoteAction, PUMP_CHUNK, note_action, pump_once_with,
    };
    use crate::undo::UndoPort;

    const INPUT_CAPACITY: usize = 1_024;
    const PORT_CHECK_INTERVAL: Duration = Duration::from_secs(1);
    /// Drive throttle (T-FIX-2012511): one commit per controller per 100 ms,
    const DRIVE_THROTTLE: Duration = Duration::from_millis(100);

    impl LiveEventSource for MidiInputSession {
        fn pop(&mut self) -> Option<MidiEvent> {
            MidiInputSession::pop(self)
        }

        fn dropped_events(&self) -> u64 {
            MidiInputSession::dropped_events(self)
        }

        fn unsupported_messages(&self) -> u64 {
            MidiInputSession::unsupported_messages(self)
        }
    }

    type OpenPort = Box<dyn Fn(&str) -> Result<Box<dyn LiveEventSource>, String>>;

    /// 系统端口名列表的唯一入口（所有刷新/存在性/测试后端都经这里）。
    /// `enumerate_input_ports()` 在 Windows 已走短命子进程；非 Windows 保持不变。
    fn system_port_names() -> Result<Vec<String>, String> {
        enumerate_input_ports()
            .map(|ports| ports.into_iter().map(|port| port.name).collect())
            .map_err(|error| error.to_string())
    }

    struct Ports {
        list: Box<dyn Fn() -> Result<Vec<String>, String>>,
        open: OpenPort,
    }

    impl Ports {
        fn system() -> Self {
            Self {
                list: Box::new(system_port_names),
                open: Box::new(|name| {
                    open_input_by_name(name, 0, INPUT_CAPACITY)
                        .map(|session| Box::new(session) as Box<dyn LiveEventSource>)
                        .map_err(|error| error.to_string())
                }),
            }
        }
    }

    enum ActiveSource {
        System(MidiInputSession),
        Injected(Box<dyn LiveEventSource>),
    }

    impl LiveEventSource for ActiveSource {
        fn pop(&mut self) -> Option<MidiEvent> {
            match self {
                Self::System(session) => session.pop(),
                Self::Injected(source) => source.pop(),
            }
        }

        fn dropped_events(&self) -> u64 {
            match self {
                Self::System(session) => session.dropped_events(),
                Self::Injected(source) => source.dropped_events(),
            }
        }

        fn unsupported_messages(&self) -> u64 {
            match self {
                Self::System(session) => session.unsupported_messages(),
                Self::Injected(source) => source.unsupported_messages(),
            }
        }
    }

    struct Connection {
        port: String,
        source: ActiveSource,
    }

    fn drop_connection_async(conn: Option<Connection>) {
        if let Some(Connection {
            source: ActiveSource::System(session),
            ..
        }) = conn
        {
            let _ = std::thread::Builder::new()
                .name("yeban-midi-close".to_owned())
                .spawn(move || drop(session));
        }
    }

    type PendingInEnumRx = std::sync::mpsc::Receiver<Result<Vec<String>, String>>;
    type PendingInOpenRx = std::sync::mpsc::Receiver<Result<MidiInputSession, String>>;

    type SavePort = Box<dyn Fn(Option<&str>) -> std::io::Result<()>>;

    type LearnSave = Box<dyn Fn(&[MidiLearnBinding]) -> std::io::Result<()>>;

    /// Runtime state for MIDI learn (T-FIX-2012511, gap MIO-G04). Kept in one
    struct LearnRuntime {
        /// Binding table: controller → target kind.
        table: MidiLearnTable,
        /// Persist the binding table (settings.json, machine-local).
        save: LearnSave,
        /// Target the next CC will bind to; `None` = not learning.
        armed: Option<LearnTarget>,
        /// Unknown controllers already reported once this session.
        reported_unknown: HashSet<u8>,
        /// Last drive commit per controller: (when, value). Throttle gate.
        drive_throttle: HashMap<u8, (Instant, f32)>,
        /// Latest throttled value per controller, flushed at tick end.
        pending_drive: HashMap<u8, (LearnTarget, f32)>,
        /// "No selected track" drive warning already sent (once per episode).
        drive_no_track_warned: bool,
        /// Drive commit failure already reported (once until a commit succeeds).
        drive_failed_warned: bool,
    }

    impl LearnRuntime {
        fn new(save: LearnSave, bindings: Vec<MidiLearnBinding>) -> Self {
            Self {
                table: MidiLearnTable::from_bindings(bindings),
                save,
                armed: None,
                reported_unknown: HashSet::new(),
                drive_throttle: HashMap::new(),
                pending_drive: HashMap::new(),
                drive_no_track_warned: false,
                drive_failed_warned: false,
            }
        }

        /// Sync the learn section of the dialog (bindings list + armed target).
        fn refresh_ui(&self, ui: &MainWindow) {
            ui.set_midi_learn_bindings(ModelRc::new(VecModel::from(
                self.table
                    .display_strings_in(crate::host::current_language())
                    .into_iter()
                    .map(Into::into)
                    .collect::<Vec<_>>(),
            )));
            ui.set_midi_learn_armed(self.armed.map_or(-1, LearnTarget::index));
        }

        /// Arm learn for a target (dialog button). Arming the same target
        fn arm(&mut self, ui: &MainWindow, target: LearnTarget) {
            if self.armed == Some(target) {
                self.cancel(ui);
                return;
            }
            self.armed = Some(target);
            ui.set_midi_input_settings_status(
                crate::trf!(
                    "MIDI 学习已开始：转动控制器绑定到{}（再按一次取消）",
                    target.label_in(crate::host::current_language())
                )
                .into(),
            );
            self.refresh_ui(ui);
        }

        /// Cancel an armed learn (dialog button / re-arm toggle).
        fn cancel(&mut self, ui: &MainWindow) {
            if self.armed.take().is_some() {
                ui.set_midi_input_settings_status(crate::tr!("MIDI 学习已取消").into());
                self.refresh_ui(ui);
            }
        }

        /// Persist the binding table; loud on failure.
        fn persist(&self, ui: &MainWindow) {
            if let Err(error) = (self.save)(self.table.bindings()) {
                MidiInputSettings::fail(ui, &crate::trf!("保存 MIDI 学习绑定失败：{}", error));
            }
        }

        /// Delete the binding shown at `index` in the dialog list.
        fn delete_binding(&mut self, ui: &MainWindow, index: i32) {
            let controller = some_or_return!(
                usize::try_from(index)
                    .ok()
                    .and_then(|index| self.table.bindings().get(index))
                    .map(|binding| binding.controller)
            );
            if self.table.remove(controller) {
                self.persist(ui);
                ui.set_midi_input_settings_status(
                    crate::trf!("已删除 CC {} 的绑定", controller).into(),
                );
                self.refresh_ui(ui);
            }
        }

        /// Handle one CC from the pump (publish path) or the no-track
        fn handle_cc(
            &mut self,
            ui: &MainWindow,
            port: &UndoPort,
            controller: u8,
            value: u8,
        ) -> bool {
            if let Some(target) = self.armed {
                return self.capture_cc(ui, controller, target);
            }
            match self.table.lookup(controller) {
                Some(target) => self.drive_cc(ui, port, controller, value, target),
                None => {
                    if self.reported_unknown.insert(controller) {
                        let message = crate::trf!(
                            "收到未绑定的 CC {}（可在 MIDI 学习中绑定到选中轨参数）",
                            controller
                        );
                        ui.set_midi_input_settings_status(message.clone().into());
                        report_notice(ui, &message, false);
                        return true;
                    }
                    false
                }
            }
        }

        /// Bind the first CC seen while armed. A conflict stays armed so the
        fn capture_cc(&mut self, ui: &MainWindow, controller: u8, target: LearnTarget) -> bool {
            let lang = crate::host::current_language();
            match self.table.bind(controller, target) {
                BindOutcome::Bound => {
                    self.persist(ui);
                    self.armed = None;
                    let message =
                        crate::trf!("已绑定：CC {} → {}", controller, target.label_in(lang));
                    ui.set_midi_input_settings_status(message.clone().into());
                    report_notice(ui, &message, false);
                    self.refresh_ui(ui);
                    true
                }
                BindOutcome::AlreadyBound => {
                    self.armed = None;
                    let message = crate::trf!(
                        "CC {} 已绑定到{}，无需重复绑定",
                        controller,
                        target.label_in(lang)
                    );
                    ui.set_midi_input_settings_status(message.into());
                    self.refresh_ui(ui);
                    true
                }
                BindOutcome::Conflict { existing } => {
                    let message = crate::trf!(
                        "CC {} 已绑定到{}，与{}冲突；请转另一个控制器",
                        controller,
                        existing.label_in(lang),
                        target.label_in(lang)
                    );
                    ui.set_midi_input_settings_status(message.clone().into());
                    report_notice(ui, &message, true);
                    self.refresh_ui(ui);
                    true
                }
                BindOutcome::TableFull => {
                    let message = crate::trf!(
                        "MIDI 学习绑定已满（{} 条），请先删除一条再绑定",
                        MAX_BINDINGS
                    );
                    ui.set_midi_input_settings_status(message.clone().into());
                    report_notice(ui, &message, true);
                    true
                }
            }
        }

        /// Drive a bound target from a CC value. Throttled to one commit per
        fn drive_cc(
            &mut self,
            ui: &MainWindow,
            port: &UndoPort,
            controller: u8,
            value: u8,
            target: LearnTarget,
        ) -> bool {
            if selected_track_entity(ui).is_none() {
                if !self.drive_no_track_warned {
                    let message = crate::tr!("已绑定的 CC 已到，但没有选中音轨，无法驱动目标参数");
                    ui.set_midi_input_settings_status(message.clone().into());
                    report_notice(ui, &message, true);
                    self.drive_no_track_warned = true;
                    return true;
                }
                return false;
            }
            self.drive_no_track_warned = false;
            let new_val = cc_value_to_param(value, target);
            if let Some((_, last)) = self.drive_throttle.get(&controller)
                && *last == new_val
            {
                self.pending_drive.remove(&controller);
                return false;
            }
            if self
                .drive_throttle
                .get(&controller)
                .is_some_and(|(at, _)| at.elapsed() < DRIVE_THROTTLE)
            {
                self.pending_drive.insert(controller, (target, new_val));
                return false;
            }
            self.commit_drive(ui, port, controller, target, new_val)
        }

        /// Commit one drive step: resolve the target, read the current value
        fn commit_drive(
            &mut self,
            ui: &MainWindow,
            port: &UndoPort,
            controller: u8,
            target: LearnTarget,
            new_val: f32,
        ) -> bool {
            let track = some_or_return!(selected_track_entity(ui), false);
            let automation_target = match target {
                LearnTarget::SelectedTrackVolume => {
                    AutomationTarget::TrackVolume { track_id: track }
                }
                LearnTarget::SelectedTrackPan => AutomationTarget::TrackPan { track_id: track },
            };
            let Some(old_val) = port
                .with_project(|project| {
                    project.tracks.get(&track).map(|row| match target {
                        LearnTarget::SelectedTrackVolume => row.volume_db,
                        LearnTarget::SelectedTrackPan => row.pan,
                    })
                })
                .flatten()
            else {
                return false;
            };
            if old_val == new_val {
                return false;
            }
            let op = Op::SetParam {
                target: automation_target,
                old_val,
                new_val,
            };
            let message = crate::trf!(
                "MIDI 学习：CC {} → {}",
                controller,
                target.label_in(crate::host::current_language())
            );
            match port.commit_ops_with_origin(now_ms(), OpOrigin::MidiInput, &message, vec![op]) {
                Ok(_) => {
                    self.drive_throttle
                        .insert(controller, (Instant::now(), new_val));
                    self.pending_drive.remove(&controller);
                    self.drive_failed_warned = false;
                    false
                }
                Err(error) => {
                    if !self.drive_failed_warned {
                        let message = crate::trf!("MIDI 学习驱动失败：{}", error);
                        ui.set_midi_input_settings_status(message.clone().into());
                        report_notice(ui, &message, true);
                        self.drive_failed_warned = true;
                        return true;
                    }
                    false
                }
            }
        }

        /// Flush trailing drive values whose throttle window has expired, so
        fn flush_pending_drives(&mut self, ui: &MainWindow, port: &UndoPort) {
            if self.pending_drive.is_empty() {
                return;
            }
            let ready: Vec<(u8, LearnTarget, f32)> = self
                .pending_drive
                .iter()
                .filter(|(controller, _)| {
                    self.drive_throttle
                        .get(controller)
                        .is_none_or(|(at, _)| at.elapsed() >= DRIVE_THROTTLE)
                })
                .map(|(controller, (target, value))| (*controller, *target, *value))
                .collect();
            for (controller, target, value) in ready {
                self.commit_drive(ui, port, controller, target, value);
            }
        }
    }

    /// Owns the selected MIDI connection and notes currently held by that connection.
    pub struct MidiInputSettings {
        backend: Ports,
        save: SavePort,
        ports: Vec<String>,
        active: Option<Connection>,
        route: Option<EntityId>,
        held: [bool; 128],
        release_pending: bool,
        next_presence_check: Instant,
        warned_target: bool,
        reported_loss: bool,
        dropped: u64,
        unsupported: u64,
        /// MIDI learn runtime (T-FIX-2012511): binding table + capture/drive.
        learn: LearnRuntime,
        /// 外部 24-PPQN MIDI 时钟跟踪器（从主循环实时驱动 BPM 与走带跟随）。
        clock_tracker: yeban_midi_io::MidiClockTracker,
        /// MPE 三轴状态跨批保留（T-FIX-2019890）：泵整表发表情，不每批清零。
        mpe: MpePumpState,
        system_async: bool,
        refresh_gen: u64,
        pending_refresh: Option<(u64, PendingInEnumRx)>,
        connect_gen: u64,
        pending_connect: Option<(u64, String, bool, bool, PendingInOpenRx)>,
        pending_presence: Option<(String, PendingInEnumRx)>,
        poll_timer: slint::Timer,
    }

    impl MidiInputSettings {
        fn new(
            backend: Ports,
            save: SavePort,
            learn_save: LearnSave,
            learn_bindings: Vec<MidiLearnBinding>,
            system_async: bool,
        ) -> Self {
            Self {
                backend,
                save,
                ports: Vec::new(),
                active: None,
                route: None,
                held: [false; 128],
                release_pending: false,
                next_presence_check: Instant::now(),
                warned_target: false,
                reported_loss: false,
                dropped: 0,
                unsupported: 0,
                learn: LearnRuntime::new(learn_save, learn_bindings),
                clock_tracker: yeban_midi_io::MidiClockTracker::new(),
                mpe: MpePumpState::default(),
                system_async,
                refresh_gen: 0,
                pending_refresh: None,
                connect_gen: 0,
                pending_connect: None,
                pending_presence: None,
                poll_timer: slint::Timer::default(),
            }
        }

        fn has_pending_async(&self) -> bool {
            self.pending_refresh.is_some() || self.pending_connect.is_some()
        }

        fn apply_refresh_result(&mut self, ui: &MainWindow, result: Result<Vec<String>, String>) {
            match result {
                Ok(ports) => {
                    let active_gone = self
                        .active
                        .as_ref()
                        .map(|active| active.port.clone())
                        .filter(|name| {
                            ports.iter().filter(|entry| entry.as_str() == name).count() != 1
                        });
                    let no_devices = crate::tr!("没有找到 MIDI 输入设备");
                    if ports.is_empty() && self.active.is_none() {
                        ui.set_midi_input_settings_status(no_devices.clone().into());
                    } else if !ports.is_empty()
                        && ui.get_midi_input_settings_status().as_str() == no_devices.as_str()
                    {
                        // 热插拔后列表已有端口：清掉上一轮的「没有找到 MIDI 输入设备」
                        // 陈旧状态，避免列表显示新端口、状态行仍说找不到。
                        ui.set_midi_input_settings_status(slint::SharedString::default());
                    }
                    self.ports = ports;
                    ui.set_midi_input_port_labels(ModelRc::new(VecModel::from(
                        self.ports
                            .iter()
                            .map(|name| name.as_str().into())
                            .collect::<Vec<_>>(),
                    )));
                    if let Some(name) = active_gone {
                        let warning =
                            crate::trf!("MIDI 输入设备「{}」已断开或名称不唯一，请重新选择", name);
                        self.disconnect(ui);
                        Self::fail(ui, &warning);
                    }
                }
                Err(error) => {
                    // 枚举失败（子进程启动失败/超时/退出非零）：保留上次设备列表，
                    // 但必须响亮报错，绝不把陈旧结果冒充刷新成功。
                    Self::fail(ui, &crate::trf!("读取 MIDI 输入设备失败：{}", error));
                }
            }
        }

        fn apply_connected_source(
            &mut self,
            ui: &MainWindow,
            name: &str,
            persist: bool,
            source: Option<ActiveSource>,
        ) {
            if let Some(source) = source {
                let old = self.active.replace(Connection {
                    port: name.to_owned(),
                    source,
                });
                drop_connection_async(old);
                self.release_pending = true;
                self.warned_target = false;
                self.reported_loss = false;
                self.dropped = 0;
                self.unsupported = 0;
                self.pending_presence = None;
                self.next_presence_check = Instant::now() + PORT_CHECK_INTERVAL;
            }
            ui.set_midi_input_active_port(name.into());
            ui.set_midi_input_settings_status(crate::trf!("MIDI 输入已连接：{}", name).into());
            if persist && let Err(error) = (self.save)(Some(name)) {
                Self::fail(
                    ui,
                    &crate::trf!("MIDI 输入已连接：{}。保存设备选择失败：{}", name, error),
                );
            }
        }

        fn poll_pending(&mut self, ui: &MainWindow) {
            if let Some((generation, rx)) = self.pending_refresh.take() {
                match rx.try_recv() {
                    Ok(result) => {
                        if generation == self.refresh_gen {
                            self.apply_refresh_result(ui, result);
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.pending_refresh = Some((generation, rx));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        if generation == self.refresh_gen {
                            self.apply_refresh_result(
                                ui,
                                Err("enumeration worker disconnected".to_owned()),
                            );
                        }
                    }
                }
            }
            if let Some((generation, name, persist, restore, rx)) = self.pending_connect.take() {
                match rx.try_recv() {
                    Ok(Ok(session)) => {
                        if generation == self.connect_gen {
                            self.apply_connected_source(
                                ui,
                                &name,
                                persist,
                                Some(ActiveSource::System(session)),
                            );
                        } else {
                            let _ = std::thread::Builder::new()
                                .name("yeban-midi-close".to_owned())
                                .spawn(move || drop(session));
                        }
                    }
                    Ok(Err(error)) => {
                        if generation == self.connect_gen {
                            if restore {
                                Self::fail_restore(ui, &name);
                            } else {
                                Self::fail(
                                    ui,
                                    &crate::trf!("连接 MIDI 输入设备「{}」失败：{}", name, error),
                                );
                            }
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.pending_connect = Some((generation, name, persist, restore, rx));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        if generation == self.connect_gen {
                            if restore {
                                Self::fail_restore(ui, &name);
                            } else {
                                Self::fail(
                                    ui,
                                    &crate::trf!(
                                        "连接 MIDI 输入设备「{}」失败：{}",
                                        name,
                                        "connect worker disconnected"
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }

        fn fail(ui: &MainWindow, message: &str) {
            ui.set_midi_input_settings_status(message.into());
            report_notice(ui, message, true);
        }

        /// T-FIX-2016008：启动恢复时可选设备连不上，降级为信息提示（不红），
        /// 并在 toast 上给“选择 MIDI 输入”入口（对话框里的“停用”即忽略入口，
        /// 会清除保存的设备名，此后启动不再尝试恢复）。用户主动选设备失败
        /// 仍走红色 `fail`。保存的设备名保留，loopMIDI 稍后启动后可再连接。
        fn fail_restore(ui: &MainWindow, name: &str) {
            let message = crate::trf!("未能连接 MIDI 输入「{}」，已跳过（不影响编辑与播放）", name);
            ui.set_midi_input_settings_status(message.clone().into());
            report_notice(ui, &message, false);
            ui.set_toast_action_visible(true);
            ui.set_toast_action_label(crate::tr!("选择 MIDI 输入").into());
            ui.set_toast_action_opens_midi_settings(true);
        }

        fn refresh(&mut self, ui: &MainWindow) {
            if self.system_async {
                self.refresh_gen = self.refresh_gen.wrapping_add(1);
                let generation = self.refresh_gen;
                let (tx, rx) = std::sync::mpsc::channel();
                self.pending_refresh = Some((generation, rx));
                let spawned = std::thread::Builder::new()
                    .name("yeban-midi-in-enum".to_owned())
                    .spawn(move || {
                        let result = system_port_names();
                        let _ = tx.send(result);
                    });
                if let Err(error) = spawned {
                    self.pending_refresh = None;
                    self.apply_refresh_result(ui, Err(error.to_string()));
                }
                return;
            }
            let result = (self.backend.list)();
            self.apply_refresh_result(ui, result);
        }

        /// `restore` 为真时是启动恢复（`wire` 的保存设备重连）：可选设备
        /// 连不上按 T-FIX-2016008 降级为信息提示，见 `fail_restore`。
        fn connect(&mut self, ui: &MainWindow, name: &str, persist: bool, restore: bool) {
            if self
                .active
                .as_ref()
                .is_none_or(|active| active.port != name)
            {
                if self.system_async {
                    self.connect_gen = self.connect_gen.wrapping_add(1);
                    let generation = self.connect_gen;
                    let target = name.to_owned();
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.pending_connect = Some((generation, target.clone(), persist, restore, rx));
                    ui.set_midi_input_settings_status(
                        crate::trf!("正在连接 MIDI 输入设备「{}」…", name).into(),
                    );
                    let spawned = std::thread::Builder::new()
                        .name("yeban-midi-in-open".to_owned())
                        .spawn(move || {
                            let result = open_input_by_name(&target, 0, INPUT_CAPACITY)
                                .map_err(|error| error.to_string());
                            let _ = tx.send(result);
                        });
                    if let Err(error) = spawned {
                        self.pending_connect = None;
                        if restore {
                            Self::fail_restore(ui, name);
                        } else {
                            Self::fail(
                                ui,
                                &crate::trf!(
                                    "连接 MIDI 输入设备「{}」失败：{}",
                                    name,
                                    error.to_string()
                                ),
                            );
                        }
                    }
                    return;
                }
                let source = match (self.backend.open)(name) {
                    Ok(source) => source,
                    Err(error) => {
                        if restore {
                            Self::fail_restore(ui, name);
                        } else {
                            Self::fail(
                                ui,
                                &crate::trf!("连接 MIDI 输入设备「{}」失败：{}", name, error),
                            );
                        }
                        return;
                    }
                };
                self.apply_connected_source(
                    ui,
                    name,
                    persist,
                    Some(ActiveSource::Injected(source)),
                );
                return;
            }
            self.apply_connected_source(ui, name, persist, None);
        }

        fn disconnect(&mut self, ui: &MainWindow) {
            self.connect_gen = self.connect_gen.wrapping_add(1);
            self.pending_connect = None;
            self.pending_presence = None;
            let old = self.active.take();
            drop_connection_async(old);
            self.release_pending = true;
            // 停用输入同时解除 MIDI 学习武装：否则第一次点击只停连接/取消学习之一，
            // 武装仍然亮着，用户会误以为输入没停而再点一次。
            self.learn.cancel(ui);
            ui.set_midi_input_active_port("".into());
            ui.set_midi_input_settings_status(crate::tr!("MIDI 输入已停用").into());
        }

        fn pick(&mut self, ui: &MainWindow, index: i32) {
            let name = usize::try_from(index)
                .ok()
                .and_then(|index| self.ports.get(index))
                .cloned();
            if let Some(name) = name {
                self.connect(ui, &name, true, false);
            } else {
                Self::fail(ui, &crate::tr!("MIDI 输入设备索引已失效，请刷新设备列表"));
            }
        }

        fn apply_presence_result(
            &mut self,
            ui: &MainWindow,
            checked_name: &str,
            result: Result<Vec<String>, String>,
        ) {
            if self
                .active
                .as_ref()
                .is_none_or(|active| active.port != checked_name)
            {
                return;
            }
            let warning = match result {
                Ok(ports) => {
                    let matches = ports
                        .iter()
                        .filter(|entry| entry.as_str() == checked_name)
                        .take(2)
                        .count();
                    if matches == 1 {
                        return;
                    }
                    crate::trf!(
                        "MIDI 输入设备「{}」已断开或名称不唯一，请重新选择",
                        checked_name
                    )
                }
                Err(error) => crate::trf!("无法确认 MIDI 输入设备「{}」：{}", checked_name, error),
            };
            self.disconnect(ui);
            Self::fail(ui, &warning);
        }

        fn check_presence(&mut self, ui: &MainWindow) {
            if let Some((checked_name, rx)) = self.pending_presence.take() {
                match rx.try_recv() {
                    Ok(result) => {
                        self.apply_presence_result(ui, &checked_name, result);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.pending_presence = Some((checked_name, rx));
                        return;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.apply_presence_result(
                            ui,
                            &checked_name,
                            Err("enumeration worker disconnected".to_owned()),
                        );
                    }
                }
            }
            let active = some_or_return!(&self.active);
            let now = Instant::now();
            if now < self.next_presence_check {
                return;
            }
            self.next_presence_check = now + PORT_CHECK_INTERVAL;
            let name = active.port.clone();
            if self.system_async {
                let (tx, rx) = std::sync::mpsc::channel();
                self.pending_presence = Some((name.clone(), rx));
                let spawned = std::thread::Builder::new()
                    .name("yeban-midi-in-presence".to_owned())
                    .spawn(move || {
                        let result = system_port_names();
                        let _ = tx.send(result);
                    });
                if let Err(error) = spawned {
                    self.pending_presence = None;
                    self.apply_presence_result(ui, &name, Err(error.to_string()));
                }
                return;
            }
            let result = (self.backend.list)();
            self.apply_presence_result(ui, &name, result);
        }

        fn release_notes(&mut self, engine: &mut EngineHost) -> bool {
            let track = some_or_return!(self.route, true);
            if !engine.has_engine() {
                self.held.fill(false);
                return true;
            }
            let mut events = [EngineEvent::IDLE; 128];
            let mut written = 0;
            for (pitch, held) in (0_u8..128).zip(self.held) {
                if held {
                    events[written] = EngineEvent::NoteOff { track, pitch };
                    written += 1;
                }
            }
            if written == 0 {
                return true;
            }
            let accepted = engine.send_engine_events(&events[..written]);
            for event in &events[..accepted] {
                if let EngineEvent::NoteOff { pitch, .. } = event {
                    self.held[usize::from(*pitch)] = false;
                }
            }
            accepted == written
        }

        /// Route up to one MIDI batch from the selected device on the UI heartbeat.
        pub fn tick(&mut self, ui: &MainWindow, port: &UndoPort, engine: &RefCell<EngineHost>) {
            if self.has_pending_async() {
                self.poll_pending(ui);
            }
            if self.active.is_none() && self.route.is_none() {
                return;
            }
            self.check_presence(ui);
            let mut engine = engine.borrow_mut();
            let selected = if self.active.is_some() && engine.has_engine() {
                selected_track_entity(ui).filter(|track| {
                    port.with_project(|project| {
                        project
                            .tracks
                            .get(track)
                            .is_some_and(|row| row.kind == TrackKind::Midi)
                    })
                    .unwrap_or(false)
                })
            } else {
                None
            };
            if self.release_pending || self.route != selected {
                if !self.release_notes(&mut engine) {
                    return;
                }
                self.route = selected;
                self.release_pending = false;
            }
            let active = some_or_return!(&mut self.active);
            let Some(track) = selected else {
                let mut learn_reported = false;
                let mut discarded = 0;
                let mut raw_events = Vec::new();
                for _ in 0..PUMP_CHUNK {
                    let Some(event) = active.source.pop() else {
                        break;
                    };
                    raw_events.push(event);
                    // 裁决 4294 / 审计 274 I3：时钟/走带字节进同步跟踪器，不算「已忽略」。
                    if crate::midi_live::classify_live_event(&event)
                        == crate::midi_live::LiveEventDisposition::Clock
                    {
                        continue;
                    }
                    if let NoteAction::ControlChange { controller, value } = note_action(event) {
                        if self.learn.handle_cc(ui, port, controller, value) {
                            learn_reported = true;
                        }
                    } else {
                        discarded += 1;
                    }
                }
                if !raw_events.is_empty() {
                    let sync =
                        crate::midi_live::process_live_sync(&raw_events, &mut self.clock_tracker);
                    if let Some(bpm) = sync.clock_bpm
                        && bpm.is_finite()
                        && bpm > 20.0
                    {
                        ui.set_bpm_val(bpm.round() as i32);
                    }
                }
                let dropped = active.source.dropped_events();
                let unsupported = active.source.unsupported_messages();
                let counts_changed =
                    discarded != 0 || dropped != self.dropped || unsupported != self.unsupported;
                if counts_changed && !learn_reported {
                    let message = crate::trf!(
                        "没有可用的 MIDI 音轨或引擎（已忽略 {}，不支持 {}，输入队列丢弃 {}）",
                        discarded,
                        unsupported.saturating_sub(self.unsupported),
                        dropped.saturating_sub(self.dropped)
                    );
                    ui.set_midi_input_settings_status(message.as_str().into());
                    if !self.warned_target {
                        report_notice(ui, &message, true);
                        self.warned_target = true;
                    }
                }
                self.dropped = dropped;
                self.unsupported = unsupported;
                self.learn.flush_pending_drives(ui, port);
                return;
            };
            if std::mem::take(&mut self.warned_target) {
                ui.set_midi_input_settings_status(
                    crate::trf!("MIDI 输入已连接：{}", active.port).into(),
                );
            }
            let report = pump_once_with(&mut active.source, track, &mut self.mpe, |batch| {
                for event in batch {
                    if let EngineEvent::ControlChange { controller, value } = event {
                        self.learn.handle_cc(ui, port, *controller, *value);
                    }
                }
                let accepted = engine.send_engine_events(batch);
                for event in &batch[..accepted] {
                    match event {
                        EngineEvent::NoteOn { pitch, .. } => self.held[usize::from(*pitch)] = true,
                        EngineEvent::NoteOff { pitch, .. } => {
                            self.held[usize::from(*pitch)] = false
                        }
                        _ => {}
                    }
                }
                accepted
            });
            let driver_dropped = report.midi_dropped.saturating_sub(self.dropped);
            let unsupported = report.unsupported.saturating_sub(self.unsupported);
            self.dropped = report.midi_dropped;
            self.unsupported = report.unsupported;
            self.release_pending = report.refused != 0 || driver_dropped != 0;
            if self.release_pending || report.ignored != 0 || unsupported != 0 {
                let warning = crate::trf!(
                    "MIDI 输入：收到无法处理的消息或丢失事件（不支持 {}，输入队列丢弃 {}，引擎拒绝 {}）",
                    report.ignored as u64 + unsupported,
                    driver_dropped,
                    report.refused
                );
                ui.set_midi_input_settings_status(warning.as_str().into());
                if !self.reported_loss {
                    report_notice(ui, &warning, true);
                    self.reported_loss = true;
                }
            }
            self.learn.flush_pending_drives(ui, port);
        }
    }

    fn ensure_poll_timer(state: &Rc<RefCell<MidiInputSettings>>, ui: &MainWindow) {
        let state_ref = state.borrow();
        if !state_ref.has_pending_async() || state_ref.poll_timer.running() {
            return;
        }
        let weak = ui.as_weak();
        let poll_state = Rc::clone(state);
        state_ref.poll_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(32),
            move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let mut s = poll_state.borrow_mut();
                s.poll_pending(&ui);
                if !s.has_pending_async() {
                    s.poll_timer.stop();
                }
            },
        );
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn wire_with(
        ui: &MainWindow,
        backend: Ports,
        save: SavePort,
        learn_save: LearnSave,
        learn_bindings: Vec<MidiLearnBinding>,
    ) -> Rc<RefCell<MidiInputSettings>> {
        wire_inner(ui, backend, save, learn_save, learn_bindings, false)
    }

    fn wire_inner(
        ui: &MainWindow,
        backend: Ports,
        save: SavePort,
        learn_save: LearnSave,
        learn_bindings: Vec<MidiLearnBinding>,
        system_async: bool,
    ) -> Rc<RefCell<MidiInputSettings>> {
        wire_close(ui);
        ui.set_midi_input_available(true);
        ui.set_midi_input_settings_status(crate::tr!("MIDI 输入已停用").into());
        let state = Rc::new(RefCell::new(MidiInputSettings::new(
            backend,
            save,
            learn_save,
            learn_bindings,
            system_async,
        )));
        let weak = ui.as_weak();
        let open_state = Rc::clone(&state);
        ui.on_open_midi_input_settings(move || {
            if let Some(ui) = weak.upgrade() {
                {
                    let mut state = open_state.borrow_mut();
                    state.refresh(&ui);
                    state.learn.refresh_ui(&ui);
                }
                ensure_poll_timer(&open_state, &ui);
                ui.set_midi_input_settings_open(true);
                ui.invoke_focus_midi_input_settings();
            }
        });
        let weak = ui.as_weak();
        let refresh_state = Rc::clone(&state);
        ui.on_refresh_midi_input_ports(move || {
            if let Some(ui) = weak.upgrade() {
                refresh_state.borrow_mut().refresh(&ui);
                ensure_poll_timer(&refresh_state, &ui);
            }
        });
        let weak = ui.as_weak();
        let pick_state = Rc::clone(&state);
        ui.on_select_midi_input_port(move |index| {
            if let Some(ui) = weak.upgrade() {
                pick_state.borrow_mut().pick(&ui, index);
                ensure_poll_timer(&pick_state, &ui);
            }
        });
        let weak = ui.as_weak();
        let disable_state = Rc::clone(&state);
        ui.on_disable_midi_input(move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = disable_state.borrow_mut();
                state.disconnect(&ui);
                if let Err(error) = (state.save)(None) {
                    MidiInputSettings::fail(
                        &ui,
                        &crate::trf!("MIDI 输入已停用，保存设备选择失败：{}", error),
                    );
                }
            }
        });
        let weak = ui.as_weak();
        let learn_state = Rc::clone(&state);
        ui.on_start_midi_learn(move |index| {
            if let Some(ui) = weak.upgrade()
                && let Some(target) = LearnTarget::from_index(index)
            {
                let mut state = learn_state.borrow_mut();
                if state.active.is_none() {
                    // 无 MIDI 输入设备/未连接时不得假装已开始学习（永远等不到 CC）。
                    let message = if state.ports.is_empty() {
                        crate::tr!("没有找到 MIDI 输入设备，无法开始 MIDI 学习；请先连接设备并刷新")
                    } else {
                        crate::tr!(
                            "当前没有已连接的 MIDI 输入设备，无法开始 MIDI 学习；请先选择并连接设备"
                        )
                    };
                    ui.set_midi_input_settings_status(message.clone().into());
                    report_notice(&ui, &message, true);
                    return;
                }
                state.learn.arm(&ui, target);
            }
        });
        let weak = ui.as_weak();
        let delete_state = Rc::clone(&state);
        ui.on_delete_midi_learn_binding(move |index| {
            if let Some(ui) = weak.upgrade() {
                delete_state.borrow_mut().learn.delete_binding(&ui, index);
            }
        });
        state
    }

    /// Wire Settings and restore the user's previously selected device and
    pub fn wire(ui: &MainWindow) -> Rc<RefCell<MidiInputSettings>> {
        let stored = crate::settings::load();
        let state = wire_inner(
            ui,
            Ports::system(),
            Box::new(|name| {
                crate::settings::update(|settings| {
                    settings.midi_input_device = name.map(str::to_owned)
                })
                .map(|_| ())
            }),
            Box::new(|bindings| {
                crate::settings::update(|settings| {
                    settings.midi_learn_bindings = bindings.to_vec();
                })
                .map(|_| ())
            }),
            stored.midi_learn_bindings.clone(),
            true,
        );
        if let Some(name) = stored.midi_input_device {
            state.borrow_mut().connect(ui, &name, false, true);
            ensure_poll_timer(&state, ui);
        }
        state
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::bridge::ViewState;
        use crate::scene::DemoScene;
        use crate::undo::UndoSession;
        use slint::Model as _;
        use yeban_model::project::ClipContent;
        use yeban_ui_test_port::render::Tier1Window;
        use yeban_ui_test_port::{Size, encode_rgb8, find_by_accessible_id, node_from_handle};

        fn capture(
            name: &str,
            renderer: &Tier1Window,
            ui: &MainWindow,
        ) -> yeban_ui_test_port::ControlNode {
            let image = renderer.capture().expect("render Settings");
            let badge = find_by_accessible_id(ui, "midi-input-port-0").expect("MIDI device row");
            let node = node_from_handle(&badge)
                .expect("valid device row")
                .expect("device row ID");
            if let Some(folder) = std::env::var_os("YEBAN_MIDI_SETTINGS_EVIDENCE") {
                let folder = std::path::PathBuf::from(folder);
                std::fs::create_dir_all(&folder).expect("evidence directory");
                std::fs::write(folder.join(format!("{name}.png")), encode_rgb8(&image))
                    .expect("save Settings frame");
                std::fs::write(
                    folder.join(format!("{name}.json")),
                    serde_json::to_vec_pretty(&node).expect("encode device control"),
                )
                .expect("save device control");
            }
            node
        }

        #[test]
        fn settings_selects_a_device_and_note_on_reaches_the_stopped_engine() {
            let renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let mut project = yeban_model::samples::filled_project();
            for entry in project.clip_pool.values_mut() {
                if let ClipContent::Midi { notes } = &mut entry.content {
                    notes.clear();
                }
            }
            let track = project
                .tracks
                .iter()
                .find(|(_, row)| row.kind == TrackKind::Midi)
                .map(|(id, _)| *id)
                .expect("fixture MIDI track");
            let port = UndoPort::new(
                UndoSession::open("MIDI Settings fixture", "test", project.clone(), 1)
                    .expect("fixture project"),
            );
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");
            ui.set_selected_track_id(track.to_canonical_string().into());
            assert!(!ui.get_playing());

            let (mut sender, receiver) = yeban_midi_io::input::event_channel(16);
            let receiver = RefCell::new(Some(receiver));
            let persisted = Rc::new(RefCell::new(None));
            let saved = Rc::clone(&persisted);
            let saved_learn = Rc::new(RefCell::new(Vec::new()));
            let learn_saved = Rc::clone(&saved_learn);
            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(|| Ok(vec!["Fixture Controller".to_owned()])),
                    open: Box::new(move |name| {
                        assert_eq!(name, "Fixture Controller");
                        Ok(Box::new(
                            receiver.borrow_mut().take().expect("only one open"),
                        ))
                    }),
                },
                Box::new(move |port| {
                    *saved.borrow_mut() = port.map(str::to_owned);
                    Ok(())
                }),
                Box::new(move |bindings| {
                    *learn_saved.borrow_mut() = bindings.to_vec();
                    Ok(())
                }),
                Vec::new(),
            );

            ui.invoke_open_midi_input_settings();
            assert!(ui.get_midi_input_settings_open());
            let registry = crate::elements::ElementRegistry::from_view(&view);
            for id in [
                "midi-input-settings-dialog",
                "midi-input-settings-status",
                "midi-input-refresh",
                "midi-input-disable",
                "midi-input-settings-close",
                "midi-learn-volume",
                "midi-learn-pan",
            ] {
                assert!(registry.get(id).is_some(), "register {id}");
                assert!(find_by_accessible_id(&ui, id).is_some(), "render {id}");
            }
            let before = capture("device-before", &renderer, &ui);
            assert_eq!(before.label, "Fixture Controller");
            find_by_accessible_id(&ui, "midi-input-port-0")
                .expect("device row")
                .invoke_accessible_default_action();
            let after = capture("device-selected", &renderer, &ui);
            assert_eq!(after.label, "✓ Fixture Controller");
            assert_eq!(persisted.borrow().as_deref(), Some("Fixture Controller"));
            assert_eq!(
                ui.get_midi_input_active_port().as_str(),
                "Fixture Controller"
            );
            ui.invoke_close_midi_input_settings();
            assert!(!ui.get_midi_input_settings_open());

            let engine = RefCell::new(EngineHost::new());
            engine
                .borrow_mut()
                .reload(&project, 0)
                .expect("load engine");
            let mut block = vec![0.0; EngineHost::quantum_frames() * 2];
            engine.borrow_mut().render_into(&mut block, 2, 1);
            let notes = || {
                engine
                    .borrow()
                    .engine_stats()
                    .expect("engine stats")
                    .poly_notes_triggered
            };
            let baseline = notes();
            state.borrow_mut().tick(&ui, &port, &engine);
            engine.borrow_mut().render_into(&mut block, 2, 1);
            assert_eq!(notes(), baseline, "the control arm has no physical input");

            ui.set_selected_track_id("".into());
            sender.handle_message(1, &[0xf0, 1, 2, 0xf7]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert!(
                ui.get_midi_input_settings_status().contains("不支持 1"),
                "report unsupported input even without a selected track"
            );
            ui.set_selected_track_id(track.to_canonical_string().into());

            sender.handle_message(2, &[0x90, 60, 100]);
            state.borrow_mut().tick(&ui, &port, &engine);
            engine.borrow_mut().render_into(&mut block, 2, 1);
            assert_eq!(
                notes(),
                baseline + 1,
                "physical Note On must reach the stopped engine"
            );
            assert!(
                state.borrow().held[60],
                "accepted Note On is tracked for release"
            );

            state
                .borrow_mut()
                .learn
                .arm(&ui, crate::midi_learn::LearnTarget::SelectedTrackVolume);
            assert_eq!(
                ui.get_midi_learn_armed(),
                0,
                "learn should be armed before disabling"
            );
            ui.invoke_disable_midi_input();
            state.borrow_mut().tick(&ui, &port, &engine);
            assert!(!state.borrow().held[60], "disabling releases held notes");
            assert!(
                state.borrow().active.is_none(),
                "disabling must disconnect the active input port in one click"
            );
            assert_eq!(
                ui.get_midi_learn_armed(),
                -1,
                "disabling MIDI input must also disarm MIDI learn in one click"
            );
            assert!(persisted.borrow().is_none());
        }

        #[test]
        fn midi_learn_binds_and_drives_selected_track() {
            use crate::midi_learn::LearnTarget;
            use yeban_model::OpOrigin;
            let _renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let mut project = yeban_model::samples::filled_project();
            for entry in project.clip_pool.values_mut() {
                if let ClipContent::Midi { notes } = &mut entry.content {
                    notes.clear();
                }
            }
            let track = project
                .tracks
                .iter()
                .find(|(_, row)| row.kind == TrackKind::Midi)
                .map(|(id, _)| *id)
                .expect("fixture MIDI track");
            let port = UndoPort::new(
                UndoSession::open("MIDI Learn fixture", "test", project.clone(), 1)
                    .expect("fixture project"),
            );
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");
            ui.set_selected_track_id(track.to_canonical_string().into());

            let (mut sender, receiver) = yeban_midi_io::input::event_channel(16);
            let receiver = RefCell::new(Some(receiver));
            let saved_learn = Rc::new(RefCell::new(Vec::new()));
            let learn_saved = Rc::clone(&saved_learn);
            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(|| Ok(vec!["Fixture Controller".to_owned()])),
                    open: Box::new(move |name| {
                        assert_eq!(name, "Fixture Controller");
                        Ok(Box::new(
                            receiver.borrow_mut().take().expect("only one open"),
                        ))
                    }),
                },
                Box::new(|_| Ok(())),
                Box::new(move |bindings| {
                    *learn_saved.borrow_mut() = bindings.to_vec();
                    Ok(())
                }),
                Vec::new(),
            );

            ui.invoke_open_midi_input_settings();
            assert!(ui.get_midi_input_settings_open());
            find_by_accessible_id(&ui, "midi-input-port-0")
                .expect("device row")
                .invoke_accessible_default_action();
            assert_eq!(
                ui.get_midi_input_active_port().as_str(),
                "Fixture Controller"
            );

            let engine = RefCell::new(EngineHost::new());
            engine
                .borrow_mut()
                .reload(&project, 0)
                .expect("load engine");
            let mut block = vec![0.0; EngineHost::quantum_frames() * 2];
            engine.borrow_mut().render_into(&mut block, 2, 1);

            let volume_db = || {
                port.with_project(|project| project.tracks.get(&track).map(|row| row.volume_db))
                    .flatten()
                    .expect("fixture track")
            };
            let pan = || {
                port.with_project(|project| project.tracks.get(&track).map(|row| row.pan))
                    .flatten()
                    .expect("fixture track")
            };
            let initial_volume = volume_db();
            let initial_pan = pan();

            state
                .borrow_mut()
                .learn
                .arm(&ui, LearnTarget::SelectedTrackVolume);
            assert_eq!(ui.get_midi_learn_armed(), 0);
            sender.handle_message(2, &[0xB0, 20, 100]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert_eq!(
                state.borrow().learn.table.lookup(20),
                Some(LearnTarget::SelectedTrackVolume)
            );
            assert_eq!(saved_learn.borrow().len(), 1, "绑定必须持久化");
            assert_eq!(saved_learn.borrow()[0].controller, 20);
            assert_eq!(ui.get_midi_learn_armed(), -1, "绑定成功后解除武装");
            assert!(
                ui.get_midi_input_settings_status().contains("已绑定"),
                "捕获成功要响亮回报：{}",
                ui.get_midi_input_settings_status()
            );

            sender.handle_message(2, &[0xB0, 20, 100]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert!(
                (volume_db() - (-4.15)).abs() < 0.01,
                "CC 20 值 100 应把音量驱动到约 -4.15 dB，实际 {}",
                volume_db()
            );
            assert_ne!(volume_db(), initial_volume);
            assert_eq!(
                port.last_commit_origin(),
                Some(OpOrigin::MidiInput),
                "驱动提交必须标 MidiInput 来源"
            );

            state
                .borrow_mut()
                .learn
                .arm(&ui, LearnTarget::SelectedTrackPan);
            sender.handle_message(2, &[0xB0, 20, 64]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert_eq!(
                state.borrow().learn.table.lookup(20),
                Some(LearnTarget::SelectedTrackVolume),
                "冲突不得覆盖原绑定"
            );
            assert_eq!(
                state.borrow().learn.armed,
                Some(LearnTarget::SelectedTrackPan),
                "冲突后保持武装，可转另一个控制器"
            );
            assert!(
                ui.get_midi_input_settings_status().contains("冲突"),
                "冲突要响亮回报：{}",
                ui.get_midi_input_settings_status()
            );

            state.borrow_mut().learn.cancel(&ui);
            sender.handle_message(2, &[0xB0, 21, 90]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert!(
                ui.get_midi_input_settings_status().contains("未绑定"),
                "未知 CC 要响亮回报：{}",
                ui.get_midi_input_settings_status()
            );
            assert_eq!(state.borrow().learn.reported_unknown.len(), 1);
            sender.handle_message(2, &[0xB0, 21, 91]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert_eq!(
                state.borrow().learn.reported_unknown.len(),
                1,
                "同一未知 CC 每会话只报一次"
            );

            state
                .borrow_mut()
                .learn
                .arm(&ui, LearnTarget::SelectedTrackPan);
            sender.handle_message(2, &[0xB0, 22, 64]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert_eq!(
                state.borrow().learn.table.lookup(22),
                Some(LearnTarget::SelectedTrackPan)
            );
            sender.handle_message(2, &[0xB0, 22, 127]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert!(
                (pan() - 1.0).abs() < 1e-6,
                "CC 22 值 127 应把声相驱动到 +1，实际 {}",
                pan()
            );
            assert_ne!(pan(), initial_pan);

            let volume_before_delete = volume_db();
            state.borrow_mut().learn.delete_binding(&ui, 0);
            assert_eq!(state.borrow().learn.table.lookup(20), None);
            sender.handle_message(2, &[0xB0, 20, 127]);
            state.borrow_mut().tick(&ui, &port, &engine);
            assert_eq!(volume_db(), volume_before_delete, "删除后不再驱动");
        }

        /// T-FIX-2016008：启动恢复时可选设备（loopMIDI 这类虚拟端口）连不上，
        /// 降级为信息提示（不红），toast 给“选择 MIDI 输入”入口；用户主动
        /// 选设备失败仍走红色 `fail`。用同步假后端（`wire_with`）直测，
        /// 不依赖真实 MIDI 设备与异步线程。
        #[test]
        fn restore_failure_of_optional_device_downgrades_to_info() {
            let _renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let project = yeban_model::samples::filled_project();
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");

            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(|| Ok(vec![])),
                    open: Box::new(|_| Err("找不到名为 loopMIDI Port 的 MIDI 输入端口".to_owned())),
                },
                Box::new(|_| Ok(())),
                Box::new(|_| Ok(())),
                Vec::new(),
            );

            // 启动恢复（restore=true）：信息级，不红，带选择入口。
            state
                .borrow_mut()
                .connect(&ui, "loopMIDI Port", false, true);
            assert!(
                !ui.get_toast_is_error(),
                "启动恢复失败必须是信息提示，不能是红色错误：{}",
                ui.get_toast_message()
            );
            assert!(ui.get_toast_action_visible(), "恢复失败要给修复入口");
            assert!(
                ui.get_toast_action_opens_midi_settings(),
                "恢复失败的 toast 动作必须打开 MIDI 输入设置"
            );
            assert_eq!(ui.get_toast_action_label().as_str(), "选择 MIDI 输入");
            assert!(
                ui.get_midi_input_settings_status().contains("已跳过"),
                "对话框状态行也要说明已跳过：{}",
                ui.get_midi_input_settings_status()
            );

            // 用户主动选设备（restore=false）：仍走红色失败。
            state
                .borrow_mut()
                .connect(&ui, "loopMIDI Port", true, false);
            assert!(
                ui.get_toast_is_error(),
                "用户主动选设备失败仍应是红色错误：{}",
                ui.get_toast_message()
            );
            assert!(
                !ui.get_toast_action_opens_midi_settings(),
                "红色失败不应再挂 MIDI 设置入口"
            );
        }

        #[test]
        fn refresh_failure_preserves_old_list_and_reports_loudly() {
            let _renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let project = yeban_model::samples::filled_project();
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");

            let fail = Rc::new(std::cell::Cell::new(false));
            let fail_list = Rc::clone(&fail);
            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(move || {
                        if fail_list.get() {
                            Err("MIDI 端口枚举子进程超时（5000 ms）".to_owned())
                        } else {
                            Ok(vec!["Port A".to_owned(), "Port B".to_owned()])
                        }
                    }),
                    open: Box::new(|_| Err("unused".to_owned())),
                },
                Box::new(|_| Ok(())),
                Box::new(|_| Ok(())),
                Vec::new(),
            );

            state.borrow_mut().refresh(&ui);
            assert_eq!(
                state.borrow().ports,
                vec!["Port A".to_owned(), "Port B".to_owned()]
            );
            assert_eq!(ui.get_midi_input_port_labels().row_count(), 2);

            fail.set(true);
            state.borrow_mut().refresh(&ui);
            assert_eq!(
                state.borrow().ports,
                vec!["Port A".to_owned(), "Port B".to_owned()],
                "刷新失败必须保留上次成功列表"
            );
            assert_eq!(
                ui.get_midi_input_port_labels().row_count(),
                2,
                "UI 设备列表也必须保留"
            );
            let status = ui.get_midi_input_settings_status();
            assert!(status.contains("读取 MIDI 输入设备失败"), "{status}");
            assert!(status.contains("超时"), "{status}");
            assert!(ui.get_toast_is_error(), "刷新失败必须有可见红色提示");
        }

        #[test]
        fn refresh_removing_connected_port_disconnects_with_visible_warning() {
            let _renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let project = yeban_model::samples::filled_project();
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");

            let ports = Rc::new(RefCell::new(vec!["Port A".to_owned()]));
            let list_ports = Rc::clone(&ports);
            let (mut sender, receiver) = yeban_midi_io::input::event_channel(8);
            let receiver = RefCell::new(Some(receiver));
            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(move || Ok(list_ports.borrow().clone())),
                    open: Box::new(move |name| {
                        assert_eq!(name, "Port A");
                        Ok(Box::new(
                            receiver.borrow_mut().take().expect("only one open"),
                        ))
                    }),
                },
                Box::new(|_| Ok(())),
                Box::new(|_| Ok(())),
                Vec::new(),
            );

            state.borrow_mut().refresh(&ui);
            state.borrow_mut().connect(&ui, "Port A", true, false);
            assert_eq!(
                state
                    .borrow()
                    .active
                    .as_ref()
                    .map(|active| active.port.as_str()),
                Some("Port A")
            );
            assert_eq!(ui.get_midi_input_active_port().as_str(), "Port A");

            *ports.borrow_mut() = vec!["Port B".to_owned()];
            state.borrow_mut().refresh(&ui);
            assert!(state.borrow().active.is_none(), "已连接端口消失必须断开");
            assert_eq!(ui.get_midi_input_active_port().as_str(), "");
            assert_eq!(ui.get_midi_input_port_labels().row_count(), 1);
            let status = ui.get_midi_input_settings_status();
            assert!(status.contains("已断开或名称不唯一"), "{status}");
            assert!(ui.get_toast_is_error(), "端口消失必须响亮提示");
            sender.handle_message(0, &[0x90, 60, 100]);
        }

        #[test]
        fn presence_check_auto_disconnects_when_connected_port_vanishes() {
            let _renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let project = yeban_model::samples::filled_project();
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");

            let ports = Rc::new(RefCell::new(vec!["Port A".to_owned()]));
            let list_ports = Rc::clone(&ports);
            let (mut sender, receiver) = yeban_midi_io::input::event_channel(8);
            let receiver = RefCell::new(Some(receiver));
            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(move || Ok(list_ports.borrow().clone())),
                    open: Box::new(move |name| {
                        assert_eq!(name, "Port A");
                        Ok(Box::new(
                            receiver.borrow_mut().take().expect("only one open"),
                        ))
                    }),
                },
                Box::new(|_| Ok(())),
                Box::new(|_| Ok(())),
                Vec::new(),
            );

            state.borrow_mut().connect(&ui, "Port A", true, false);
            assert!(state.borrow().active.is_some());
            *ports.borrow_mut() = vec!["Port B".to_owned()];
            state.borrow_mut().next_presence_check =
                Instant::now() - std::time::Duration::from_millis(1);
            state.borrow_mut().check_presence(&ui);

            assert!(
                state.borrow().active.is_none(),
                "presence 检查发现设备消失必须自动断开，不能继续显示连接中"
            );
            assert_eq!(ui.get_midi_input_active_port().as_str(), "");
            let status = ui.get_midi_input_settings_status();
            assert!(status.contains("已断开或名称不唯一"), "{status}");
            assert!(ui.get_toast_is_error(), "自动断开必须响亮提示用户重选");
            sender.handle_message(0, &[0x90, 60, 100]);
        }

        #[test]
        fn restored_connection_lists_active_port_with_checkmark_after_refresh() {
            let renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let project = yeban_model::samples::filled_project();
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);
            ui.show().expect("show window");

            let (mut sender, receiver) = yeban_midi_io::input::event_channel(8);
            let receiver = RefCell::new(Some(receiver));
            let state = wire_with(
                &ui,
                Ports {
                    list: Box::new(|| {
                        Ok(vec![
                            "YebanSecond".to_owned(),
                            "YebanLate".to_owned(),
                            "YebanOutNew".to_owned(),
                            "YebanRenamed".to_owned(),
                        ])
                    }),
                    open: Box::new(move |name| {
                        assert_eq!(name, "YebanSecond");
                        Ok(Box::new(
                            receiver.borrow_mut().take().expect("only one open"),
                        ))
                    }),
                },
                Box::new(|_| Ok(())),
                Box::new(|_| Ok(())),
                Vec::new(),
            );

            // 模拟启动自动恢复连接成功（restore=true），随后打开设置触发刷新。
            state.borrow_mut().connect(&ui, "YebanSecond", false, true);
            ui.invoke_open_midi_input_settings();
            assert_eq!(ui.get_midi_input_port_labels().row_count(), 4);
            assert_eq!(
                ui.get_midi_input_active_port().as_str(),
                "YebanSecond",
                "自动恢复的已连接端口必须保留 active 标记"
            );
            let node = capture("restored-active", &renderer, &ui);
            assert_eq!(
                node.label, "✓ YebanSecond",
                "刷新后的设备列表必须包含活动端口并显示 ✓"
            );
            sender.handle_message(0, &[0x90, 60, 100]);
        }

        fn dialog_bounds(ui: &MainWindow, id: &str) -> yeban_ui_test_port::Rect {
            let handle = find_by_accessible_id(ui, id).expect("dialog node");
            let node = node_from_handle(&handle)
                .expect("valid dialog")
                .expect("dialog ID");
            node.bounds.expect("dialog bounds")
        }

        #[test]
        fn port_dialogs_grow_for_ports_and_show_scroll_hint_only_when_overflowing() {
            let renderer = Tier1Window::install(Size::new(1440, 900)).expect("software window");
            let project = yeban_model::samples::filled_project();
            let view = ViewState::from_project(&project).expect("project view");
            let scene = DemoScene::from_view(&view);
            let ui = crate::host::build_main_window(&view, &scene).expect("main window");
            crate::host::apply_language(&ui, crate::cli::Language::ZhCn);

            let labels = |count: usize| -> Vec<slint::SharedString> {
                (0..count)
                    .map(|index| format!("Port {index:02}").into())
                    .collect()
            };
            let model =
                |ports: Vec<slint::SharedString>| slint::ModelRc::new(slint::VecModel::from(ports));

            ui.set_midi_input_available(true);
            ui.set_midi_input_port_labels(model(labels(4)));
            ui.set_midi_input_settings_open(true);
            ui.set_midi_output_available(true);
            ui.set_midi_output_port_labels(model(labels(5)));
            ui.set_midi_output_settings_open(true);
            ui.show().expect("show window");

            renderer.capture().expect("render fit");
            let input = dialog_bounds(&ui, "midi-input-settings-panel");
            let output = dialog_bounds(&ui, "midi-output-settings-panel");
            assert!(
                input.height > 340,
                "input dialog must grow past 340px for 4 ports: {input:?}"
            );
            assert!(
                input.height <= 900 - 2 * 16,
                "input dialog must stay within parent bounds: {input:?}"
            );
            assert!(
                output.height > 340,
                "output dialog must grow past 340px for 5 ports: {output:?}"
            );
            assert!(
                output.height <= 900 - 2 * 16,
                "output dialog must stay within parent bounds: {output:?}"
            );
            assert!(
                find_by_accessible_id(&ui, "midi-input-port-3").is_some(),
                "4th input port must be reachable without scrolling"
            );
            assert!(
                find_by_accessible_id(&ui, "midi-output-port-4").is_some(),
                "5th output port must be reachable without scrolling"
            );
            assert!(
                find_by_accessible_id(&ui, "midi-input-port-scrollbar").is_none(),
                "scrollbar hides when 4 input ports fit"
            );
            assert!(
                find_by_accessible_id(&ui, "midi-output-port-scrollbar").is_none(),
                "scrollbar hides when 5 output ports fit"
            );

            ui.set_midi_input_port_labels(model(labels(30)));
            ui.set_midi_output_port_labels(model(labels(30)));
            renderer.capture().expect("render overflow");
            let input_bar = find_by_accessible_id(&ui, "midi-input-port-scrollbar")
                .expect("input overflow scrollbar visible");
            let output_bar = find_by_accessible_id(&ui, "midi-output-port-scrollbar")
                .expect("output overflow scrollbar visible");
            let input_bar = node_from_handle(&input_bar).unwrap().unwrap();
            let output_bar = node_from_handle(&output_bar).unwrap().unwrap();
            assert_eq!(input_bar.value.as_deref(), Some("0%"));
            assert_eq!(output_bar.value.as_deref(), Some("0%"));
            let input = dialog_bounds(&ui, "midi-input-settings-panel");
            assert!(
                input.height <= 900 - 2 * 16,
                "dialog must stay within parent bounds: {input:?}"
            );
        }
    }
}
