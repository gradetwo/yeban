//! Settings entry for routing physical MIDI input to the selected MIDI track.
//! The existing MIDI callback and engine SPSC rings remain the transport (ARCH-RT-001).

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
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use slint::{ComponentHandle as _, ModelRc, VecModel};
    use yeban_engine::ring::EngineEvent;
    use yeban_midi_io::input::{
        MidiEvent, MidiInputSession, enumerate_input_ports, open_input_by_name,
    };
    use yeban_model::{EntityId, project::TrackKind};

    use crate::engine_host::EngineHost;
    use crate::host::{report_notice, selected_track_entity};
    use crate::midi_live::{LiveEventSource, PUMP_CHUNK, pump_once_with};
    use crate::undo::UndoPort;

    const INPUT_CAPACITY: usize = 1_024;
    const PORT_CHECK_INTERVAL: Duration = Duration::from_secs(1);
    const DISABLED: &str = "MIDI 输入已停用";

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

    struct Ports {
        list: Box<dyn Fn() -> Result<Vec<String>, String>>,
        open: OpenPort,
    }

    impl Ports {
        fn system() -> Self {
            Self {
                list: Box::new(|| {
                    enumerate_input_ports()
                        .map(|ports| ports.into_iter().map(|port| port.name).collect())
                        .map_err(|error| error.to_string())
                }),
                open: Box::new(|name| {
                    open_input_by_name(name, 0, INPUT_CAPACITY)
                        .map(|session| Box::new(session) as Box<dyn LiveEventSource>)
                        .map_err(|error| error.to_string())
                }),
            }
        }
    }

    struct Connection {
        port: String,
        source: Box<dyn LiveEventSource>,
    }

    type SavePort = Box<dyn Fn(Option<&str>) -> std::io::Result<()>>;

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
    }

    impl MidiInputSettings {
        fn new(backend: Ports, save: SavePort) -> Self {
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
            }
        }

        fn fail(ui: &MainWindow, message: &str) {
            ui.set_midi_input_settings_status(message.into());
            report_notice(ui, message, true);
        }

        fn refresh(&mut self, ui: &MainWindow) {
            match (self.backend.list)() {
                Ok(ports) => {
                    if ports.is_empty() && self.active.is_none() {
                        ui.set_midi_input_settings_status("没有找到 MIDI 输入设备".into());
                    }
                    self.ports = ports;
                    ui.set_midi_input_port_labels(ModelRc::new(VecModel::from(
                        self.ports
                            .iter()
                            .map(|name| name.as_str().into())
                            .collect::<Vec<_>>(),
                    )));
                }
                Err(error) => {
                    self.ports.clear();
                    ui.set_midi_input_port_labels(ModelRc::default());
                    Self::fail(ui, &format!("读取 MIDI 输入设备失败：{error}"));
                }
            }
        }

        fn connect(&mut self, ui: &MainWindow, name: &str, persist: bool) {
            if self
                .active
                .as_ref()
                .is_none_or(|active| active.port != name)
            {
                let source = match (self.backend.open)(name) {
                    Ok(source) => source,
                    Err(error) => {
                        Self::fail(ui, &format!("连接 MIDI 输入设备「{name}」失败：{error}"));
                        return;
                    }
                };
                self.active = Some(Connection {
                    port: name.to_owned(),
                    source,
                });
                self.release_pending = true;
                self.warned_target = false;
                self.reported_loss = false;
                self.dropped = 0;
                self.unsupported = 0;
                self.next_presence_check = Instant::now() + PORT_CHECK_INTERVAL;
            }
            ui.set_midi_input_active_port(name.into());
            ui.set_midi_input_settings_status(format!("MIDI 输入已连接：{name}").into());
            if persist && let Err(error) = (self.save)(Some(name)) {
                Self::fail(
                    ui,
                    &format!("MIDI 输入已连接：{name}。保存设备选择失败：{error}"),
                );
            }
        }

        fn disconnect(&mut self, ui: &MainWindow) {
            self.active = None;
            self.release_pending = true;
            ui.set_midi_input_active_port("".into());
            ui.set_midi_input_settings_status(DISABLED.into());
        }

        fn pick(&mut self, ui: &MainWindow, index: i32) {
            let name = usize::try_from(index)
                .ok()
                .and_then(|index| self.ports.get(index))
                .cloned();
            if let Some(name) = name {
                self.connect(ui, &name, true);
            } else {
                Self::fail(ui, "MIDI 输入设备索引已失效，请刷新设备列表");
            }
        }

        fn check_presence(&mut self, ui: &MainWindow) {
            let now = Instant::now();
            if now < self.next_presence_check {
                return;
            }
            let Some(active) = &self.active else {
                return;
            };
            self.next_presence_check = now + PORT_CHECK_INTERVAL;
            let name = &active.port;
            let warning = match (self.backend.list)() {
                Ok(ports) => {
                    let matches = ports.iter().filter(|entry| *entry == name).take(2).count();
                    if matches == 1 {
                        return;
                    }
                    format!("MIDI 输入设备「{name}」已断开或名称不唯一，请重新选择")
                }
                Err(error) => format!("无法确认 MIDI 输入设备「{name}」：{error}"),
            };
            self.disconnect(ui);
            Self::fail(ui, &warning);
        }

        fn release_notes(&mut self, engine: &mut EngineHost) -> bool {
            let Some(track) = self.route else {
                return true;
            };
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
            let Some(active) = &mut self.active else {
                return;
            };
            let Some(track) = selected else {
                let discarded = (0..PUMP_CHUNK)
                    .take_while(|_| active.source.pop().is_some())
                    .count();
                let dropped = active.source.dropped_events();
                let unsupported = active.source.unsupported_messages();
                if discarded != 0 || dropped != self.dropped || unsupported != self.unsupported {
                    let message = format!(
                        "没有可用的 MIDI 音轨或引擎（已忽略 {discarded}，不支持 {}，输入队列丢弃 {}）",
                        unsupported.saturating_sub(self.unsupported),
                        dropped.saturating_sub(self.dropped),
                    );
                    ui.set_midi_input_settings_status(message.as_str().into());
                    if !self.warned_target {
                        report_notice(ui, &message, true);
                        self.warned_target = true;
                    }
                    self.dropped = dropped;
                    self.unsupported = unsupported;
                }
                return;
            };
            if std::mem::take(&mut self.warned_target) {
                ui.set_midi_input_settings_status(
                    format!("MIDI 输入已连接：{}", active.port).into(),
                );
            }
            let report = pump_once_with(active.source.as_mut(), track, |batch| {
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
                let warning = format!(
                    "MIDI 输入：收到无法处理的消息或丢失事件（不支持 {}，输入队列丢弃 {}，引擎拒绝 {}）",
                    report.ignored as u64 + unsupported,
                    driver_dropped,
                    report.refused,
                );
                ui.set_midi_input_settings_status(warning.as_str().into());
                if !self.reported_loss {
                    report_notice(ui, &warning, true);
                    self.reported_loss = true;
                }
            }
        }
    }

    fn wire_with(
        ui: &MainWindow,
        backend: Ports,
        save: SavePort,
    ) -> Rc<RefCell<MidiInputSettings>> {
        wire_close(ui);
        ui.set_midi_input_available(true);
        ui.set_midi_input_settings_status(DISABLED.into());
        let state = Rc::new(RefCell::new(MidiInputSettings::new(backend, save)));
        let weak = ui.as_weak();
        let open_state = Rc::clone(&state);
        ui.on_open_midi_input_settings(move || {
            if let Some(ui) = weak.upgrade() {
                open_state.borrow_mut().refresh(&ui);
                ui.set_midi_input_settings_open(true);
                ui.invoke_focus_midi_input_settings();
            }
        });
        let weak = ui.as_weak();
        let refresh_state = Rc::clone(&state);
        ui.on_refresh_midi_input_ports(move || {
            if let Some(ui) = weak.upgrade() {
                refresh_state.borrow_mut().refresh(&ui);
            }
        });
        let weak = ui.as_weak();
        let pick_state = Rc::clone(&state);
        ui.on_select_midi_input_port(move |index| {
            if let Some(ui) = weak.upgrade() {
                pick_state.borrow_mut().pick(&ui, index);
            }
        });
        let weak = ui.as_weak();
        let disable_state = Rc::clone(&state);
        ui.on_disable_midi_input(move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = disable_state.borrow_mut();
                state.disconnect(&ui);
                if let Err(error) = (state.save)(None) {
                    MidiInputSettings::fail(&ui, &format!("{DISABLED}，保存设备选择失败：{error}"));
                }
            }
        });
        state
    }

    /// Wire Settings and restore the user's previously selected device.
    pub fn wire(ui: &MainWindow) -> Rc<RefCell<MidiInputSettings>> {
        let state = wire_with(
            ui,
            Ports::system(),
            Box::new(|name| {
                crate::settings::update(|settings| {
                    settings.midi_input_device = name.map(str::to_owned)
                })
                .map(|_| ())
            }),
        );
        if let Some(name) = crate::settings::load().midi_input_device {
            state.borrow_mut().connect(ui, &name, false);
        }
        state
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::bridge::ViewState;
        use crate::scene::DemoScene;
        use crate::undo::UndoSession;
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

            ui.invoke_disable_midi_input();
            state.borrow_mut().tick(&ui, &port, &engine);
            assert!(!state.borrow().held[60], "disabling releases held notes");
            assert!(persisted.borrow().is_none());
        }
    }
}
