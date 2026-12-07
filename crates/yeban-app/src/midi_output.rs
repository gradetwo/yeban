//! ⭐ **物理 MIDI 输出设置**（T-FIX-2012328）：输出端口选择与开关的最小 GUI 出口。
//!
//! ⭐ 与 [`midi_settings`](crate::midi_settings) 的输入侧**同款接线**（端口枚举 +
//! 打开 + 状态行 + 持久化），但**只有最小面**：
//! - ⭐ **选端口**（枚举 → 列表 → 点选即连）、⭐ **停用**（断开会话，
//!   持久化清掉）、⭐ **刷新**（重枚举）；
//! - ⭐ **不做**：走带/播放回调里往输出会话发音符（发送调用点是后续任务的
//!   范围，本单只把会话**持有并保持打开**，见 REPORT §5）、presence 轮询
//!   （断线重查发生在对话框打开与刷新时，不在心跳里）；
//! - ⭐ 会话本身（`MidiOutputSession`）由 [`yeban_midi_io::output`] 提供，
//!   发送路径零分配（见 `crates/yeban-midi-io/tests/output_zero_alloc.rs`）。
//!
//! ⭐ **特性门**：`midi-output` 关着 ⇒ [`wire`] 只装一个"未启用"态
//! （`midi-output-available = false` + 状态行点名 `feature-disabled` 与
//! `cargo build … --features midi-output`，与 `ui_module_actions.rs` 判据④
//! 同款两腿断言）；开着 ⇒ 真枚举、真打开。
//!
//! ⭐ **响亮报错**：枚举失败、打开失败、保存失败都写状态行 +
//! [`report_notice`](crate::host::report_notice)，⛔ 不静默吞掉。

use crate::ui::MainWindow;

/// ⭐ 输出侧的特性门（与 `midi_settings.rs` 的 `enabled` 同款分法）。
#[cfg(feature = "midi-output")]
pub mod enabled {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::MainWindow;
    use slint::{ComponentHandle as _, ModelRc, VecModel};
    use yeban_midi_io::output::{MidiOutputSession, enumerate_output_ports, open_output_by_name};

    const DISABLED: &str = "MIDI 输出已停用";

    /// ⭐ 可注入的端口后端（⭐ 测试缝：与 `midi_settings::Ports` 同款）。
    pub struct Ports {
        list: Box<dyn Fn() -> Result<Vec<String>, String>>,
        open: OpenPort,
    }

    /// ⭐ 打开端口的回调（⭐ 具名别名：`clippy::type_complexity` 不接受
    /// 直接把 `Box<dyn Fn(&str) -> Result<MidiOutputSession, String>>` 写在
    /// 字段/签名里；与 `midi_settings::OpenPort` 同款处置）。
    pub type OpenPort = Box<dyn Fn(&str) -> Result<MidiOutputSession, String>>;

    impl Ports {
        /// ⭐ 测试缝：注入假后端（⭐ 集成测试用；字段不公开，构造走这里）。
        #[must_use]
        pub fn injected(
            list: Box<dyn Fn() -> Result<Vec<String>, String>>,
            open: OpenPort,
        ) -> Self {
            Self { list, open }
        }

        /// ⭐ 真后端：枚举与打开都走 [`yeban_midi_io::output`]。
        fn system() -> Self {
            Self {
                list: Box::new(|| {
                    enumerate_output_ports()
                        .map(|ports| ports.into_iter().map(|port| port.name).collect())
                        .map_err(|error| error.to_string())
                }),
                open: Box::new(|name| open_output_by_name(name).map_err(|error| error.to_string())),
            }
        }
    }

    /// ⭐ 保存选中端口名的回调（`None` = 停用后清掉）。
    ///
    /// ⭐ 注意：这里不用私有别名进 `pub fn` 签名（`E0446`）——
    /// [`wire_with`] 的参数直接写完整装箱类型。
    pub type SavePortFn = Box<dyn Fn(Option<&str>) -> std::io::Result<()>>;

    /// ⭐ 持有输出会话的状态（⭐ 会话在 `active` 里**一直开着**，直到停用）。
    pub struct MidiOutputSettings {
        backend: Ports,
        save: SavePortFn,
        ports: Vec<String>,
        active: Option<MidiOutputSession>,
    }

    impl MidiOutputSettings {
        fn new(backend: Ports, save: SavePortFn) -> Self {
            Self {
                backend,
                save,
                ports: Vec::new(),
                active: None,
            }
        }

        /// ⭐ 当前已连端口名（⭐ 只作读数，供测试与后续发送调用点用）。
        #[must_use]
        pub fn active_port(&self) -> Option<&str> {
            self.active.as_ref().map(MidiOutputSession::port_name)
        }

        /// ⭐ 当前已枚举的端口名（⭐ 只作读数）。
        #[must_use]
        pub fn port_names(&self) -> &[String] {
            &self.ports
        }

        fn fail(ui: &MainWindow, message: &str) {
            ui.set_midi_output_settings_status(message.into());
            crate::host::report_notice(ui, message, true);
        }

        fn refresh(&mut self, ui: &MainWindow) {
            match (self.backend.list)() {
                Ok(ports) => {
                    if ports.is_empty() && self.active.is_none() {
                        ui.set_midi_output_settings_status("没有找到 MIDI 输出设备".into());
                    }
                    self.ports = ports;
                    ui.set_midi_output_port_labels(ModelRc::new(VecModel::from(
                        self.ports
                            .iter()
                            .map(|name| name.as_str().into())
                            .collect::<Vec<_>>(),
                    )));
                }
                Err(error) => {
                    self.ports.clear();
                    ui.set_midi_output_port_labels(ModelRc::default());
                    Self::fail(ui, &format!("读取 MIDI 输出设备失败：{error}"));
                }
            }
        }

        fn connect(&mut self, ui: &MainWindow, name: &str, persist: bool) {
            if self
                .active
                .as_ref()
                .is_none_or(|active| active.port_name() != name)
            {
                let session = match (self.backend.open)(name) {
                    Ok(session) => session,
                    Err(error) => {
                        Self::fail(ui, &format!("连接 MIDI 输出设备「{name}」失败：{error}"));
                        return;
                    }
                };
                self.active = Some(session);
            }
            ui.set_midi_output_active_port(name.into());
            ui.set_midi_output_settings_status(format!("MIDI 输出已连接：{name}").into());
            if persist && let Err(error) = (self.save)(Some(name)) {
                Self::fail(
                    ui,
                    &format!("MIDI 输出已连接：{name}。保存设备选择失败：{error}"),
                );
            }
        }

        fn disconnect(&mut self, ui: &MainWindow) {
            self.active = None;
            ui.set_midi_output_active_port("".into());
            ui.set_midi_output_settings_status(DISABLED.into());
        }

        fn pick(&mut self, ui: &MainWindow, index: i32) {
            let name = usize::try_from(index)
                .ok()
                .and_then(|index| self.ports.get(index))
                .cloned();
            if let Some(name) = name {
                self.connect(ui, &name, true);
            }
        }
    }

    fn wire_close(ui: &MainWindow) {
        let weak = ui.as_weak();
        ui.on_close_midi_output_settings(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_open(false);
                ui.invoke_focus_shortcut_layer();
            }
        });
    }

    /// ⭐ 可注入后端的接线（⭐ 测试入口，与 `midi_settings::wire_with` 同款）。
    pub fn wire_with(
        ui: &MainWindow,
        backend: Ports,
        save: SavePortFn,
    ) -> Rc<RefCell<MidiOutputSettings>> {
        wire_close(ui);
        ui.set_midi_output_available(true);
        ui.set_midi_output_settings_status(DISABLED.into());
        let state = Rc::new(RefCell::new(MidiOutputSettings::new(backend, save)));
        let weak = ui.as_weak();
        let open_state = Rc::clone(&state);
        ui.on_open_midi_output_settings(move || {
            if let Some(ui) = weak.upgrade() {
                open_state.borrow_mut().refresh(&ui);
                ui.set_midi_output_settings_open(true);
                ui.invoke_focus_midi_output_settings();
            }
        });
        let weak = ui.as_weak();
        let refresh_state = Rc::clone(&state);
        ui.on_refresh_midi_output_ports(move || {
            if let Some(ui) = weak.upgrade() {
                refresh_state.borrow_mut().refresh(&ui);
            }
        });
        let weak = ui.as_weak();
        let pick_state = Rc::clone(&state);
        ui.on_select_midi_output_port(move |index| {
            if let Some(ui) = weak.upgrade() {
                pick_state.borrow_mut().pick(&ui, index);
            }
        });
        let weak = ui.as_weak();
        let disable_state = Rc::clone(&state);
        ui.on_disable_midi_output(move || {
            if let Some(ui) = weak.upgrade() {
                let mut state = disable_state.borrow_mut();
                state.disconnect(&ui);
                if let Err(error) = (state.save)(None) {
                    MidiOutputSettings::fail(
                        &ui,
                        &format!("{DISABLED}，保存设备选择失败：{error}"),
                    );
                }
            }
        });
        state
    }

    /// ⭐ 接线并恢复用户上次选的输出设备（⭐ 与 `midi_settings::wire` 同款）。
    pub fn wire(ui: &MainWindow) -> Rc<RefCell<MidiOutputSettings>> {
        let stored = crate::settings::load();
        let state = wire_with(
            ui,
            Ports::system(),
            Box::new(|name| {
                crate::settings::update(|settings| {
                    settings.midi_output_device = name.map(str::to_owned);
                })
                .map(|_| ())
            }),
        );
        if let Some(name) = stored.midi_output_device {
            state.borrow_mut().connect(ui, &name, false);
        }
        state
    }
}

/// ⭐ 特性关着时的 stub：只装一个"未启用"态（与 `midi_settings.rs` 的
/// `disabled` 同款；判据见 `tests/midi_output_settings.rs` 的默认腿）。
#[cfg(not(feature = "midi-output"))]
pub mod enabled {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::MainWindow;
    use slint::ComponentHandle as _;

    /// ⭐ 未启用时的状态行（⭐ 必须同时点名 `feature-disabled`、特性名与开启方法，
    /// 与 `ui_module_actions.rs` 判据④同款措辞）。
    pub const FEATURE_DISABLED: &str =
        "MIDI 输出未启用（feature-disabled）：cargo build -p yeban-app --features midi-output";

    /// ⭐ 空状态（⭐ 特性关着时没有会话可持）。
    pub struct MidiOutputSettings;

    fn wire_close(ui: &MainWindow) {
        let weak = ui.as_weak();
        ui.on_close_midi_output_settings(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_open(false);
                ui.invoke_focus_shortcut_layer();
            }
        });
    }

    /// ⭐ 只装"未启用"态：对话框能打开、能看到未启用原因，⛔ 不枚举、不打开。
    pub fn wire(ui: &MainWindow) -> Rc<RefCell<MidiOutputSettings>> {
        wire_close(ui);
        ui.set_midi_output_available(false);
        ui.set_midi_output_settings_status(FEATURE_DISABLED.into());
        let weak = ui.as_weak();
        ui.on_open_midi_output_settings(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(FEATURE_DISABLED.into());
                ui.set_midi_output_settings_open(true);
            }
        });
        let weak = ui.as_weak();
        ui.on_refresh_midi_output_ports(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(FEATURE_DISABLED.into());
            }
        });
        let weak = ui.as_weak();
        ui.on_select_midi_output_port(move |_index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(FEATURE_DISABLED.into());
            }
        });
        let weak = ui.as_weak();
        ui.on_disable_midi_output(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(FEATURE_DISABLED.into());
            }
        });
        Rc::new(RefCell::new(MidiOutputSettings))
    }
}

pub use enabled::wire;
