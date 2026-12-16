//! ⭐ **物理 MIDI 输出设置**（T-FIX-2012328）：输出端口选择与开关的最小 GUI 出口。

use crate::ui::MainWindow;

/// ⭐ 输出侧的特性门（与 `midi_settings.rs` 的 `enabled` 同款分法）。
#[cfg(feature = "midi-output")]
pub mod enabled {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::MainWindow;
    use slint::{ComponentHandle as _, ModelRc, VecModel};
    use yeban_midi_io::output::{MidiOutputSession, enumerate_output_ports, open_output_by_name};

    /// ⭐ 停用状态行（T-FIX-2017158：走九语言词表，中文为 msgid 源串）。
    fn disabled() -> String {
        crate::tr!("MIDI 输出已停用")
    }

    /// ⭐ 可注入的端口后端（⭐ 测试缝：与 `midi_settings::Ports` 同款）。
    pub struct Ports {
        list: Box<dyn Fn() -> Result<Vec<String>, String>>,
        open: OpenPort,
    }

    /// ⭐ 打开端口的回调（⭐ 具名别名：`clippy::type_complexity` 不接受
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
    pub type SavePortFn = Box<dyn Fn(Option<&str>) -> std::io::Result<()>>;

    type PendingOutEnumRx = std::sync::mpsc::Receiver<Result<Vec<String>, String>>;
    type PendingOutOpenRx = std::sync::mpsc::Receiver<Result<MidiOutputSession, String>>;
    type PendingPresenceRx = std::sync::mpsc::Receiver<Result<Vec<String>, String>>;

    /// 发送失败状态文案的最短刷新间隔（毫秒）：限频防刷屏，**计数不抽稀**。
    const CLOCK_FAILURE_NOTICE_INTERVAL_MS: u128 = 2_000;

    /// 输出口在场检测间隔（对齐输入侧 `PORT_CHECK_INTERVAL` 的节奏）。
    const OUTPUT_PRESENCE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3);

    fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// MIDI 时钟发送失败的呈现口径（**唯一**定义：⛔ 不再各处 `let _ =` 吞掉错误）。
    ///
    /// 每次失败：计数恒增、`alive` 置假（输出口按不在场处理）；状态文案按
    /// [`CLOCK_FAILURE_NOTICE_INTERVAL_MS`] 限频，避免 1 ms 循环把状态行刷爆。
    struct ClockFailureSink {
        count: std::sync::atomic::AtomicU64,
        alive: std::sync::atomic::AtomicBool,
        message: std::sync::Mutex<Option<String>>,
        last_notice_at: std::sync::Mutex<Option<std::time::Instant>>,
    }

    impl ClockFailureSink {
        fn new() -> Self {
            Self {
                count: std::sync::atomic::AtomicU64::new(0),
                alive: std::sync::atomic::AtomicBool::new(true),
                message: std::sync::Mutex::new(None),
                last_notice_at: std::sync::Mutex::new(None),
            }
        }

        /// 记录一次发送失败（工作线程调用；**不阻塞**、不做 I/O）。
        fn record(&self, error: impl std::fmt::Display) {
            self.count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.alive
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let now = std::time::Instant::now();
            let mut last = lock(&self.last_notice_at);
            let due = last.as_ref().is_none_or(|at| {
                now.duration_since(*at).as_millis() >= CLOCK_FAILURE_NOTICE_INTERVAL_MS
            });
            if due {
                *last = Some(now);
                *lock(&self.message) = Some(error.to_string());
            }
        }

        fn failure_count(&self) -> u64 {
            self.count.load(std::sync::atomic::Ordering::Relaxed)
        }

        fn is_alive(&self) -> bool {
            self.alive.load(std::sync::atomic::Ordering::Relaxed)
        }

        /// 取走待呈现的失败原因（限频窗口内为 `None`）。
        fn take_message(&self) -> Option<String> {
            lock(&self.message).take()
        }
    }

    /// 时钟线程的**唯一**发送出口：失败一律进 [`ClockFailureSink`]，⛔ 不吞错。
    fn send<T>(
        sink: &ClockFailureSink,
        action: &str,
        result: Result<T, yeban_midi_io::output::MidiOutputError>,
    ) {
        if let Err(error) = result {
            sink.record(format!("{action}：{error}"));
        }
    }

    /// 独立高精度 24-PPQN MIDI 时钟工作线程句柄（1 ms 粒度，脱离 16 ms UI 定时器抖动）。
    struct ActiveClockOutput {
        port_name: String,
        playing: std::sync::Arc<std::sync::atomic::AtomicBool>,
        bpm_bits: std::sync::Arc<std::sync::atomic::AtomicU64>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        sink: std::sync::Arc<ClockFailureSink>,
    }

    impl ActiveClockOutput {
        fn spawn(mut session: MidiOutputSession) -> Self {
            let port_name = session.port_name().to_owned();
            let playing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let bpm_bits =
                std::sync::Arc::new(std::sync::atomic::AtomicU64::new(120.0_f64.to_bits()));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let sink = std::sync::Arc::new(ClockFailureSink::new());
            let sink_bg = std::sync::Arc::clone(&sink);
            let p_bg = std::sync::Arc::clone(&playing);
            let b_bg = std::sync::Arc::clone(&bpm_bits);
            let s_bg = std::sync::Arc::clone(&stop);
            let _ = std::thread::Builder::new()
                .name("yeban-midi-clock".to_owned())
                .spawn(move || {
                    let mut master = yeban_midi_io::output::MidiClockMaster::new();
                    let mut last = std::time::Instant::now();
                    while !s_bg.load(std::sync::atomic::Ordering::Relaxed) {
                        let now = std::time::Instant::now();
                        let elapsed_us = now.saturating_duration_since(last).as_micros() as u64;
                        last = now;
                        let is_playing = p_bg.load(std::sync::atomic::Ordering::Relaxed);
                        let bpm = f64::from_bits(b_bg.load(std::sync::atomic::Ordering::Relaxed));
                        if is_playing {
                            if !master.is_running() {
                                send(
                                    &sink_bg,
                                    &crate::tr!("启动时钟"),
                                    master.start(&mut session),
                                );
                            }
                            send(
                                &sink_bg,
                                &crate::tr!("发送时钟脉冲"),
                                master.advance_us(elapsed_us, bpm, &mut session),
                            );
                        } else if master.is_running() {
                            send(&sink_bg, &crate::tr!("停止时钟"), master.stop(&mut session));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    if master.is_running() {
                        send(&sink_bg, &crate::tr!("停止时钟"), master.stop(&mut session));
                    }
                    drop(session);
                });
            Self {
                port_name,
                playing,
                bpm_bits,
                stop,
                sink,
            }
        }

        /// 把累计发送失败响亮呈现到输出设置状态行，并给输出口打「已断开」标记。
        fn report_failures(&self, ui: &MainWindow) {
            let Some(detail) = self.sink.take_message() else {
                return;
            };
            let text = crate::trf!(
                "MIDI 时钟发送失败（累计 {} 次）：{}；输出口按不在场处理",
                self.sink.failure_count(),
                detail
            );
            ui.set_midi_output_settings_status(text.as_str().into());
            if !self.sink.is_alive() {
                // 发送口已判不在场：同时在界面上摘掉「已连接」标记。
                ui.set_midi_output_active_port("".into());
            }
        }

        fn port_name(&self) -> &str {
            &self.port_name
        }

        fn update(&self, playing: bool, bpm: f64) {
            // 二级兜底：上游 BPM 已校验，此处仅防非有限/过低值传入时钟线程。
            let safe_bpm = if bpm.is_finite() && bpm >= 20.0 {
                bpm
            } else {
                120.0
            };
            self.bpm_bits
                .store(safe_bpm.to_bits(), std::sync::atomic::Ordering::Relaxed);
            self.playing
                .store(playing, std::sync::atomic::Ordering::Relaxed);
        }
    }

    impl Drop for ActiveClockOutput {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// ⭐ 持有输出会话的状态（⭐ 会话在 `active` 里**一直开着**，直到停用）。
    pub struct MidiOutputSettings {
        backend: Ports,
        save: SavePortFn,
        ports: Vec<String>,
        active: Option<ActiveClockOutput>,
        system_async: bool,
        refresh_gen: u64,
        pending_refresh: Option<(u64, PendingOutEnumRx)>,
        connect_gen: u64,
        pending_connect: Option<(u64, String, bool, PendingOutOpenRx)>,
        /// 下一次输出口在场检测的时刻（对齐输入侧 `check_presence` 的节流）。
        next_presence_check: std::time::Instant,
        /// 在场检测的异步枚举回程。
        pending_presence: Option<(String, PendingPresenceRx)>,
        /// 因不在场而断开的端口名：在场恢复后自动重连。
        reconnect_to: Option<String>,
        poll_timer: slint::Timer,
    }

    fn drop_midi_output_async(session: Option<MidiOutputSession>) {
        if let Some(session) = session {
            let _ = std::thread::Builder::new()
                .name("yeban-midi-close".to_owned())
                .spawn(move || drop(session));
        }
    }

    impl MidiOutputSettings {
        fn new(backend: Ports, save: SavePortFn, system_async: bool) -> Self {
            Self {
                backend,
                save,
                ports: Vec::new(),
                active: None,
                system_async,
                refresh_gen: 0,
                pending_refresh: None,
                connect_gen: 0,
                pending_connect: None,
                next_presence_check: std::time::Instant::now(),
                pending_presence: None,
                reconnect_to: None,
                poll_timer: slint::Timer::default(),
            }
        }

        /// 在主循环心跳里无锁同步播放态与浮点 BPM 到独立高精度 MIDI 时钟线程，
        /// 并把发送失败与输出口在场变化响亮呈现（裁决 4294 / 审计 274 M2）。
        pub fn tick_clock(&mut self, ui: &MainWindow, playing: bool, bpm: f64) {
            if let Some(active) = self.active.as_ref() {
                active.update(playing, bpm);
                active.report_failures(ui);
            }
            self.poll_presence(ui);
        }

        /// 输出口在场检测：不在场 ⇒ 响亮断开并记住端口，恢复后自动重连。
        fn poll_presence(&mut self, ui: &MainWindow) {
            if self.pending_presence.is_none()
                && self.active.is_none()
                && self.reconnect_to.is_none()
            {
                return;
            }
            if let Some((name, rx)) = self.pending_presence.take() {
                match rx.try_recv() {
                    Ok(Ok(ports)) => self.apply_presence(ui, &name, &ports),
                    Ok(Err(error)) => ui.set_midi_output_settings_status(
                        crate::trf!("无法确认 MIDI 输出设备「{}」：{}", name, error).into(),
                    ),
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.pending_presence = Some((name, rx));
                        return;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
                }
            }
            let now = std::time::Instant::now();
            if now < self.next_presence_check {
                return;
            }
            let name = match (&self.active, &self.reconnect_to) {
                (Some(active), _) => active.port_name().to_owned(),
                (None, Some(name)) => name.clone(),
                (None, None) => return,
            };
            self.next_presence_check = now + OUTPUT_PRESENCE_INTERVAL;
            if self.system_async {
                let (tx, rx) = std::sync::mpsc::channel();
                self.pending_presence = Some((name, rx));
                let _ = std::thread::Builder::new()
                    .name("yeban-midi-out-presence".to_owned())
                    .spawn(move || {
                        let result = enumerate_output_ports()
                            .map(|ports| ports.into_iter().map(|port| port.name).collect())
                            .map_err(|error| error.to_string());
                        let _ = tx.send(result);
                    });
                return;
            }
            let result = (self.backend.list)();
            match result {
                Ok(ports) => self.apply_presence(ui, &name, &ports),
                Err(error) => ui.set_midi_output_settings_status(
                    crate::trf!("无法确认 MIDI 输出设备「{}」：{}", name, error).into(),
                ),
            }
        }

        fn apply_presence(&mut self, ui: &MainWindow, name: &str, ports: &[String]) {
            let present = ports.iter().any(|port| port == name);
            if self
                .active
                .as_ref()
                .is_some_and(|active| active.port_name() == name)
            {
                if present {
                    return;
                }
                let _old = self.active.take();
                ui.set_midi_output_active_port("".into());
                self.reconnect_to = Some(name.to_owned());
                Self::fail(
                    ui,
                    &crate::trf!(
                        "MIDI 输出设备「{}」已不在场，MIDI 时钟停止发送；重新接入后会自动重连",
                        name
                    ),
                );
                return;
            }
            if self.reconnect_to.as_deref() == Some(name) && present {
                self.reconnect_to = None;
                self.connect(ui, name, false);
            }
        }

        fn has_pending_async(&self) -> bool {
            self.pending_refresh.is_some() || self.pending_connect.is_some()
        }

        fn apply_refresh_result(&mut self, ui: &MainWindow, result: Result<Vec<String>, String>) {
            match result {
                Ok(ports) => {
                    if ports.is_empty() && self.active.is_none() {
                        ui.set_midi_output_settings_status(
                            crate::tr!("没有找到 MIDI 输出设备").into(),
                        );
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
                    Self::fail(ui, &crate::trf!("读取 MIDI 输出设备失败：{}", error));
                }
            }
        }

        fn apply_connected_session(
            &mut self,
            ui: &MainWindow,
            name: &str,
            persist: bool,
            session: Option<MidiOutputSession>,
        ) {
            if let Some(session) = session {
                let _old = self.active.replace(ActiveClockOutput::spawn(session));
            }
            ui.set_midi_output_active_port(name.into());
            ui.set_midi_output_settings_status(crate::trf!("MIDI 输出已连接：{}", name).into());
            if persist && let Err(error) = (self.save)(Some(name)) {
                Self::fail(
                    ui,
                    &crate::trf!("MIDI 输出已连接：{}。保存设备选择失败：{}", name, error),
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
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
                }
            }
            if let Some((generation, name, persist, rx)) = self.pending_connect.take() {
                match rx.try_recv() {
                    Ok(Ok(session)) => {
                        if generation == self.connect_gen {
                            self.apply_connected_session(ui, &name, persist, Some(session));
                        } else {
                            drop_midi_output_async(Some(session));
                        }
                    }
                    Ok(Err(error)) => {
                        if generation == self.connect_gen {
                            Self::fail(
                                ui,
                                &crate::trf!("连接 MIDI 输出设备「{}」失败：{}", name, error),
                            );
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.pending_connect = Some((generation, name, persist, rx));
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
                }
            }
        }

        /// ⭐ 当前已连端口名（⭐ 只作读数，供测试与后续发送调用点用）。
        #[must_use]
        pub fn active_port(&self) -> Option<&str> {
            self.active.as_ref().map(ActiveClockOutput::port_name)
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
            if self.system_async {
                self.refresh_gen = self.refresh_gen.wrapping_add(1);
                let generation = self.refresh_gen;
                let (tx, rx) = std::sync::mpsc::channel();
                self.pending_refresh = Some((generation, rx));
                let _ = std::thread::Builder::new()
                    .name("yeban-midi-out-enum".to_owned())
                    .spawn(move || {
                        let result = enumerate_output_ports()
                            .map(|ports| ports.into_iter().map(|port| port.name).collect())
                            .map_err(|error| error.to_string());
                        let _ = tx.send(result);
                    });
                return;
            }
            let result = (self.backend.list)();
            self.apply_refresh_result(ui, result);
        }

        fn connect(&mut self, ui: &MainWindow, name: &str, persist: bool) {
            if self
                .active
                .as_ref()
                .is_none_or(|active| active.port_name() != name)
            {
                if self.system_async {
                    self.connect_gen = self.connect_gen.wrapping_add(1);
                    let generation = self.connect_gen;
                    let target = name.to_owned();
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.pending_connect = Some((generation, target.clone(), persist, rx));
                    ui.set_midi_output_settings_status(
                        crate::trf!("正在连接 MIDI 输出设备「{}」…", name).into(),
                    );
                    let _ = std::thread::Builder::new()
                        .name("yeban-midi-out-open".to_owned())
                        .spawn(move || {
                            let result =
                                open_output_by_name(&target).map_err(|error| error.to_string());
                            let _ = tx.send(result);
                        });
                    return;
                }
                let session = match (self.backend.open)(name) {
                    Ok(session) => session,
                    Err(error) => {
                        Self::fail(
                            ui,
                            &crate::trf!("连接 MIDI 输出设备「{}」失败：{}", name, error),
                        );
                        return;
                    }
                };
                self.apply_connected_session(ui, name, persist, Some(session));
                return;
            }
            self.apply_connected_session(ui, name, persist, None);
        }

        fn disconnect(&mut self, ui: &MainWindow) {
            self.connect_gen = self.connect_gen.wrapping_add(1);
            self.pending_connect = None;
            self.pending_presence = None;
            self.reconnect_to = None;
            let _old = self.active.take();
            ui.set_midi_output_active_port("".into());
            ui.set_midi_output_settings_status(disabled().into());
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

    fn ensure_poll_timer(state: &Rc<RefCell<MidiOutputSettings>>, ui: &MainWindow) {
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

    /// ⭐ 可注入后端的接线（⭐ 测试入口，与 `midi_settings::wire_with` 同款）。
    pub fn wire_with(
        ui: &MainWindow,
        backend: Ports,
        save: SavePortFn,
    ) -> Rc<RefCell<MidiOutputSettings>> {
        wire_inner(ui, backend, save, false)
    }

    fn wire_inner(
        ui: &MainWindow,
        backend: Ports,
        save: SavePortFn,
        system_async: bool,
    ) -> Rc<RefCell<MidiOutputSettings>> {
        wire_close(ui);
        ui.set_midi_output_available(true);
        ui.set_midi_output_settings_status(disabled().into());
        let state = Rc::new(RefCell::new(MidiOutputSettings::new(
            backend,
            save,
            system_async,
        )));
        let weak = ui.as_weak();
        let open_state = Rc::clone(&state);
        ui.on_open_midi_output_settings(move || {
            if let Some(ui) = weak.upgrade() {
                open_state.borrow_mut().refresh(&ui);
                ensure_poll_timer(&open_state, &ui);
                ui.set_midi_output_settings_open(true);
                ui.invoke_focus_midi_output_settings();
            }
        });
        let weak = ui.as_weak();
        let refresh_state = Rc::clone(&state);
        ui.on_refresh_midi_output_ports(move || {
            if let Some(ui) = weak.upgrade() {
                refresh_state.borrow_mut().refresh(&ui);
                ensure_poll_timer(&refresh_state, &ui);
            }
        });
        let weak = ui.as_weak();
        let pick_state = Rc::clone(&state);
        ui.on_select_midi_output_port(move |index| {
            if let Some(ui) = weak.upgrade() {
                pick_state.borrow_mut().pick(&ui, index);
                ensure_poll_timer(&pick_state, &ui);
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
                        &crate::trf!("MIDI 输出已停用，保存设备选择失败：{}", error),
                    );
                }
            }
        });
        state
    }

    /// ⭐ 接线并恢复用户上次选的输出设备（⭐ 与 `midi_settings::wire` 同款）。
    pub fn wire(ui: &MainWindow) -> Rc<RefCell<MidiOutputSettings>> {
        let stored = crate::settings::load();
        let state = wire_inner(
            ui,
            Ports::system(),
            Box::new(|name| {
                crate::settings::update(|settings| {
                    settings.midi_output_device = name.map(str::to_owned);
                })
                .map(|_| ())
            }),
            true,
        );
        if let Some(name) = stored.midi_output_device {
            state.borrow_mut().connect(ui, &name, false);
            ensure_poll_timer(&state, ui);
        }
        state
    }
    #[cfg(test)]
    mod clock_failure_sink_tests {
        use super::ClockFailureSink;
        use std::time::Duration;

        #[test]
        fn send_failures_are_counted_and_surfaced() {
            // 裁决 4294 / 审计 274 M2：时钟线程的发送错误一律响亮可查，
            // 计数恒增（不丢信息），状态文案在限频窗口内不重复刷新。
            let sink = ClockFailureSink::new();
            assert!(sink.is_alive(), "新建的发送口按在场处理");
            assert_eq!(sink.failure_count(), 0);

            sink.record("端口已拔出");
            assert_eq!(sink.failure_count(), 1);
            assert!(
                !sink.is_alive(),
                "发送失败必须标为不在场，不能静默维持已连接"
            );
            assert_eq!(sink.take_message().as_deref(), Some("端口已拔出"));

            sink.record("第二次失败");
            assert_eq!(sink.failure_count(), 2, "计数恒增，不做抽样丢弃");
            assert!(
                sink.take_message().is_none(),
                "限频窗口内不重复刷新状态文案，避免刷屏"
            );

            std::thread::sleep(Duration::from_millis(
                super::CLOCK_FAILURE_NOTICE_INTERVAL_MS as u64 + 20,
            ));
            sink.record("第三次失败");
            assert_eq!(sink.failure_count(), 3);
            assert_eq!(
                sink.take_message().as_deref(),
                Some("第三次失败"),
                "限频窗口过后重新呈现最新原因"
            );
        }
    }
}

/// ⭐ 特性关着时的 stub：只装一个"未启用"态（与 `midi_settings.rs` 的
#[cfg(not(feature = "midi-output"))]
pub mod enabled {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::MainWindow;
    use slint::ComponentHandle as _;

    /// ⭐ 未启用时的状态行（⭐ 必须同时点名 `feature-disabled`、特性名与开启方法，
    pub const FEATURE_DISABLED: &str =
        "MIDI 输出未启用（feature-disabled）：cargo build -p yeban-app --features midi-output";

    /// ⭐ 未启用状态行按当前语言渲染（T-FIX-2017158；译文保留
    /// `feature-disabled` 与开启命令原样）。
    fn feature_disabled() -> String {
        crate::tr!(
            "MIDI 输出未启用（feature-disabled）：cargo build -p yeban-app --features midi-output"
        )
    }

    /// ⭐ 空状态（⭐ 特性关着时没有会话可持）。
    pub struct MidiOutputSettings;

    impl MidiOutputSettings {
        /// 特性未启用时的空时钟推进。
        pub fn tick_clock(&mut self, _ui: &MainWindow, _playing: bool, _bpm: f64) {}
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

    /// ⭐ 只装"未启用"态：对话框能打开、能看到未启用原因，⛔ 不枚举、不打开。
    pub fn wire(ui: &MainWindow) -> Rc<RefCell<MidiOutputSettings>> {
        wire_close(ui);
        ui.set_midi_output_available(false);
        ui.set_midi_output_settings_status(feature_disabled().into());
        let weak = ui.as_weak();
        ui.on_open_midi_output_settings(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(feature_disabled().into());
                ui.set_midi_output_settings_open(true);
            }
        });
        let weak = ui.as_weak();
        ui.on_refresh_midi_output_ports(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(feature_disabled().into());
            }
        });
        let weak = ui.as_weak();
        ui.on_select_midi_output_port(move |_index| {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(feature_disabled().into());
            }
        });
        let weak = ui.as_weak();
        ui.on_disable_midi_output(move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_midi_output_settings_status(feature_disabled().into());
            }
        });
        Rc::new(RefCell::new(MidiOutputSettings))
    }
}

pub use enabled::wire;

#[cfg(test)]
mod midi_output_i18n_catalog_tests {
    /// T-FIX-2017158：9 条 MIDI 输出状态 msgid 必须在 8 份词表各恰好 1 条
    /// （中文为源串，合九语言）。
    #[test]
    fn nine_midi_output_status_terms_exist_once_in_each_catalog() {
        const LANGS: [&str; 8] = [
            "de-DE", "en-US", "es-ES", "fr-FR", "ja-JP", "ko-KR", "pt-BR", "ru-RU",
        ];
        const MSGIDS: [&str; 9] = [
            "MIDI 输出已停用",
            "没有找到 MIDI 输出设备",
            "读取 MIDI 输出设备失败：{}",
            "MIDI 输出已连接：{}",
            "MIDI 输出已连接：{}。保存设备选择失败：{}",
            "连接 MIDI 输出设备「{}」失败：{}",
            "正在连接 MIDI 输出设备「{}」…",
            "MIDI 输出已停用，保存设备选择失败：{}",
            "MIDI 输出未启用（feature-disabled）：cargo build -p yeban-app --features midi-output",
        ];
        for lang in LANGS {
            let path = format!(
                "{}/translations/{lang}/LC_MESSAGES/yeban-app.po",
                env!("CARGO_MANIFEST_DIR")
            );
            let catalog = std::fs::read_to_string(&path).expect("read catalog");
            for msgid in MSGIDS {
                let needle = format!("msgid \"{msgid}\"");
                assert_eq!(
                    catalog.matches(&needle).count(),
                    1,
                    "{lang} 的 {msgid} 必须恰好 1 条"
                );
            }
        }
    }
}
