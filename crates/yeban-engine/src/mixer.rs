//! 混音链的两件**母线级**器件：声相定律与母线峰值限制器。

pub use yeban_dsp::limiter::{
    LIMITER_CEILING, LIMITER_HALF_WINDOW_FRAMES, LIMITER_RELEASE_PER_SAMPLE, LIMITER_THRESHOLD,
    LOOKAHEAD_SAMPLES, Limiter as BusLimiter,
};

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

/// 母线限制器给**引擎输出**引入的固定延迟（**帧**，与采样率无关）。
pub const BUS_LIMITER_LATENCY_FRAMES: u32 = LOOKAHEAD_SAMPLES as u32;

/// 声相衰减律的**引擎侧**枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PanLaw {
    /// 线性（`gain_l = 1 - p`、`gain_r = p`，其中 `p = (pan + 1) / 2`）。
    Linear,
    /// 等功率 −3 dB：[`PanLaw::default`]。
    #[default]
    ConstantPowerMinus3dB,
    /// 等功率 −4.5 dB。
    ConstantPowerMinus4_5dB,
    /// 等功率 −6 dB。
    ConstantPowerMinus6dB,
}

impl PanLaw {
    /// 模型层 `yeban_model::PanLaw` → 引擎侧枚举（穷举，无 `_` 兜底分支）。
    #[must_use]
    pub const fn from_model(law: yeban_model::PanLaw) -> Self {
        match law {
            yeban_model::PanLaw::Linear => Self::Linear,
            yeban_model::PanLaw::ConstantPowerMinus3dB => Self::ConstantPowerMinus3dB,
            yeban_model::PanLaw::ConstantPowerMinus4_5dB => Self::ConstantPowerMinus4_5dB,
            yeban_model::PanLaw::ConstantPowerMinus6dB => Self::ConstantPowerMinus6dB,
        }
    }
}

/// 声相增益**曲线**：`(左, 右)`，由 `pan ∈ [-1, 1]` 与衰减律给出。
#[must_use]
pub fn pan_gains(pan: f32, law: PanLaw) -> (f32, f32) {
    let clamped = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    if clamped == 0.0 {
        return match law {
            PanLaw::ConstantPowerMinus3dB => (
                core::f32::consts::FRAC_1_SQRT_2,
                core::f32::consts::FRAC_1_SQRT_2,
            ),
            PanLaw::Linear | PanLaw::ConstantPowerMinus6dB => (0.5, 0.5),
            PanLaw::ConstantPowerMinus4_5dB => (0.595_662_1, 0.595_662_1),
        };
    }
    let angle = (clamped + 1.0) * core::f32::consts::FRAC_PI_4;
    match law {
        PanLaw::ConstantPowerMinus3dB => {
            let (s, c) = libm::sincosf(angle);
            (c, s)
        }
        PanLaw::Linear => {
            let p = (clamped + 1.0) * 0.5;
            (1.0 - p, p)
        }
        PanLaw::ConstantPowerMinus4_5dB => {
            let (s, c) = libm::sincosf(angle);
            (
                libm::powf(c.max(0.0), 1.494_867_7),
                libm::powf(s.max(0.0), 1.494_867_7),
            )
        }
        PanLaw::ConstantPowerMinus6dB => {
            let (s, c) = libm::sincosf(angle);
            (c * c, s * s)
        }
    }
}

/// **连续中心恒等声相规则**：`pan == 0` ⇒ `(1.0, 1.0)`，离开中心时按声相律连续衰减对侧声道，
/// 消除 `0.0 → 0.001` 的 3–6 dB 电平跳变，同时保持 `±1.0` 处 `(1,0)/(0,1)` 不削波。
#[must_use]
pub fn centered_pan_gains(pan: f32, law: PanLaw) -> (f32, f32) {
    yeban_dsp::math::centered_pan_gains_with(pan, |p| pan_gains(p, law))
}

/// ⭐⭐ **SFZ 立体声级**（声像族建模补全片）：对一对立体声缓冲**原地**施加
pub fn apply_stereo_width_position(left: &mut [f32], right: &mut [f32], width: f32, position: f32) {
    let n = left.len().min(right.len());
    let left = &mut left[..n];
    let right = &mut right[..n];
    if width.is_finite() && width != 100.0 {
        let nu = (width / 100.0).clamp(-1.0, 1.0);
        let w = (nu + 1.0) * 0.5;
        let angle = w * core::f32::consts::FRAC_PI_2;
        let (coeff2, coeff1) = libm::sincosf(angle);
        let (l_chunks, l_rem) = left.as_chunks_mut::<4>();
        let (r_chunks, r_rem) = right.as_chunks_mut::<4>();
        for (lc, rc) in l_chunks.iter_mut().zip(r_chunks.iter_mut()) {
            let (l0, l1, l2, l3) = (lc[0], lc[1], lc[2], lc[3]);
            let (r0, r1, r2, r3) = (rc[0], rc[1], rc[2], rc[3]);
            lc[0] = l0 * coeff2 + r0 * coeff1;
            rc[0] = l0 * coeff1 + r0 * coeff2;
            lc[1] = l1 * coeff2 + r1 * coeff1;
            rc[1] = l1 * coeff1 + r1 * coeff2;
            lc[2] = l2 * coeff2 + r2 * coeff1;
            rc[2] = l2 * coeff1 + r2 * coeff2;
            lc[3] = l3 * coeff2 + r3 * coeff1;
            rc[3] = l3 * coeff1 + r3 * coeff2;
        }
        for (l, r) in l_rem.iter_mut().zip(r_rem.iter_mut()) {
            let (lv, rv) = (*l, *r);
            *l = lv * coeff2 + rv * coeff1;
            *r = lv * coeff1 + rv * coeff2;
        }
    }
    if position.is_finite() && position != 0.0 {
        let (gain_l, gain_r) = pan_gains(position / 100.0, PanLaw::ConstantPowerMinus3dB);
        let (l_chunks, l_rem) = left.as_chunks_mut::<4>();
        let (r_chunks, r_rem) = right.as_chunks_mut::<4>();
        for (lc, rc) in l_chunks.iter_mut().zip(r_chunks.iter_mut()) {
            lc[0] *= gain_l;
            lc[1] *= gain_l;
            lc[2] *= gain_l;
            lc[3] *= gain_l;
            rc[0] *= gain_r;
            rc[1] *= gain_r;
            rc[2] *= gain_r;
            rc[3] *= gain_r;
        }
        for (l, r) in l_rem.iter_mut().zip(r_rem.iter_mut()) {
            *l *= gain_l;
            *r *= gain_r;
        }
    }
}

/// 控制室 DIM 的线性增益：**−20 dB**（`10^(-20/20) = 0.1`）。
pub const MONITOR_DIM_GAIN: f32 = 0.1;

/// 监听总线 A / B（T-FIX-191）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MonitorBus {
    /// 主监听（UI 的 MON A / `active-monitor` 的 `"main"`）。
    A = 0,
    /// 备用监听（UI 的 MON B / `active-monitor` 的 `"alt"`）。
    B = 1,
}

impl MonitorBus {
    /// UI 传来的名字（`"main"` / `"alt"`）→ 总线；其它名字返回 `None`
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "main" => Some(Self::A),
            "alt" => Some(Self::B),
            _ => None,
        }
    }

    /// 总线 → UI 名字（状态行回显用）。
    #[must_use]
    pub fn as_name(self) -> &'static str {
        match self {
            Self::A => "main",
            Self::B => "alt",
        }
    }
}

/// Solo routing mode for the control room and cue/headphone bus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SoloMode {
    /// Solo-in-place (default legacy behavior: mutes un-soloed tracks on the main mix).
    #[default]
    Sip = 0,
    /// Pre-fader listen: taps soloed track(s) pre-fader into the cue/PFL bus without muting main.
    Pfl = 1,
    /// After-fader listen: taps soloed track(s) post-fader/post-pan into the cue/AFL bus.
    Afl = 2,
}

impl SoloMode {
    /// Parse a UI/control-plane mode name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "sip" | "SIP" => Some(Self::Sip),
            "pfl" | "PFL" => Some(Self::Pfl),
            "afl" | "AFL" => Some(Self::Afl),
            _ => None,
        }
    }

    /// Canonical lowercase mode name.
    #[must_use]
    pub fn as_name(self) -> &'static str {
        match self {
            Self::Sip => "sip",
            Self::Pfl => "pfl",
            Self::Afl => "afl",
        }
    }
}

/// 控制室监听开关（DIM / MONO / SIDE）与监听总线 A/B 的**跨线程共享态**。
pub struct MonitorControls {
    dim: AtomicBool,
    mono: AtomicBool,
    side: AtomicBool,
    bus: AtomicU8,
    bus_a_gain: AtomicU32,
    bus_b_gain: AtomicU32,
    bus_a_mute: AtomicBool,
    bus_b_mute: AtomicBool,
    monitor_level: AtomicU32,
    solo_mode: AtomicU8,
    cue_gain: AtomicU32,
    cue_mute: AtomicBool,
    cue_audition_on_main: AtomicBool,
    talkback_active: AtomicBool,
    talkback_dim: AtomicBool,
}

impl Default for MonitorControls {
    /// 全关、总线 A、两路增益 unity、均不静音的初始态。
    fn default() -> Self {
        Self {
            dim: AtomicBool::new(false),
            mono: AtomicBool::new(false),
            side: AtomicBool::new(false),
            bus: AtomicU8::new(MonitorBus::A as u8),
            bus_a_gain: AtomicU32::new(1.0f32.to_bits()),
            bus_b_gain: AtomicU32::new(1.0f32.to_bits()),
            bus_a_mute: AtomicBool::new(false),
            bus_b_mute: AtomicBool::new(false),
            monitor_level: AtomicU32::new(1.0f32.to_bits()),
            solo_mode: AtomicU8::new(SoloMode::Sip as u8),
            cue_gain: AtomicU32::new(1.0f32.to_bits()),
            cue_mute: AtomicBool::new(false),
            cue_audition_on_main: AtomicBool::new(false),
            talkback_active: AtomicBool::new(false),
            talkback_dim: AtomicBool::new(true),
        }
    }
}

impl MonitorControls {
    /// 全关的初始态。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 一次读出三个标志（实时侧每块读一次；`Relaxed` 见结构体文档）。
    #[must_use]
    pub fn snapshot(&self) -> (bool, bool, bool) {
        (
            self.dim.load(Ordering::Relaxed),
            self.mono.load(Ordering::Relaxed),
            self.side.load(Ordering::Relaxed),
        )
    }

    /// 一次读出**当前选中总线**的增益与静音（实时侧每块读一次，与 [`Self::snapshot`]
    #[must_use]
    pub fn snapshot_bus(&self) -> (MonitorBus, f32, bool) {
        let bus = self.bus();
        (bus, self.bus_gain(bus), self.bus_mute(bus))
    }

    /// 把另一份的三个标志与总线状态拷过来（宿主在 `reload` / `open_device` 换代时用）。
    pub fn copy_from(&self, other: &Self) {
        let (dim, mono, side) = other.snapshot();
        self.set_dim(dim);
        self.set_mono(mono);
        self.set_side(side);
        self.set_bus(other.bus());
        self.set_bus_gain(MonitorBus::A, other.bus_gain(MonitorBus::A));
        self.set_bus_gain(MonitorBus::B, other.bus_gain(MonitorBus::B));
        self.set_bus_mute(MonitorBus::A, other.bus_mute(MonitorBus::A));
        self.set_bus_mute(MonitorBus::B, other.bus_mute(MonitorBus::B));
        self.set_monitor_level(other.monitor_level());
        self.set_solo_mode(other.solo_mode());
        self.set_cue_gain(other.cue_gain());
        self.set_cue_mute(other.cue_mute());
        self.set_cue_audition_on_main(other.cue_audition_on_main());
        self.set_talkback_active(other.talkback_active());
        self.set_talkback_dim(other.talkback_dim());
    }

    /// 选中监听总线（MON A / MON B 回调的落点）。
    pub fn set_bus(&self, bus: MonitorBus) {
        self.bus.store(bus as u8, Ordering::Relaxed);
    }

    /// 当前选中的监听总线（控制面读口；非法位型兜底为 A —— 位型只由本模块写，
    #[must_use]
    pub fn bus(&self) -> MonitorBus {
        match self.bus.load(Ordering::Relaxed) {
            1 => MonitorBus::B,
            _ => MonitorBus::A,
        }
    }

    /// 某路总线的增益 trim（校准口；当前 UI 未暴露，由判据与后续校准面调用）。
    pub fn set_bus_gain(&self, bus: MonitorBus, gain: f32) {
        let gain = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            0.0
        };
        match bus {
            MonitorBus::A => self.bus_a_gain.store(gain.to_bits(), Ordering::Relaxed),
            MonitorBus::B => self.bus_b_gain.store(gain.to_bits(), Ordering::Relaxed),
        }
    }

    /// 某路总线的增益 trim 当前值（控制面读口）。
    #[must_use]
    pub fn bus_gain(&self, bus: MonitorBus) -> f32 {
        let bits = match bus {
            MonitorBus::A => self.bus_a_gain.load(Ordering::Relaxed),
            MonitorBus::B => self.bus_b_gain.load(Ordering::Relaxed),
        };
        f32::from_bits(bits)
    }

    /// 某路总线的静音（校准口）。
    pub fn set_bus_mute(&self, bus: MonitorBus, mute: bool) {
        match bus {
            MonitorBus::A => self.bus_a_mute.store(mute, Ordering::Relaxed),
            MonitorBus::B => self.bus_b_mute.store(mute, Ordering::Relaxed),
        }
    }

    /// 某路总线的静音当前值（控制面读口）。
    #[must_use]
    pub fn bus_mute(&self, bus: MonitorBus) -> bool {
        match bus {
            MonitorBus::A => self.bus_a_mute.load(Ordering::Relaxed),
            MonitorBus::B => self.bus_b_mute.load(Ordering::Relaxed),
        }
    }

    /// DIM 开关（`true` = 输出 −20 dB）。
    pub fn set_dim(&self, dim: bool) {
        self.dim.store(dim, Ordering::Relaxed);
    }

    /// MONO 开关（`true` = `(L+R)/2` 送双声道）。
    pub fn set_mono(&self, mono: bool) {
        self.mono.store(mono, Ordering::Relaxed);
    }

    /// SIDE 开关（`true` = 双声道都送 `L−R`）。
    pub fn set_side(&self, side: bool) {
        self.side.store(side, Ordering::Relaxed);
    }

    /// DIM 当前值（控制面读口）。
    #[must_use]
    pub fn dim(&self) -> bool {
        self.dim.load(Ordering::Relaxed)
    }

    /// MONO 当前值（控制面读口）。
    #[must_use]
    pub fn mono(&self) -> bool {
        self.mono.load(Ordering::Relaxed)
    }

    /// SIDE 当前值（控制面读口）。
    #[must_use]
    pub fn side(&self) -> bool {
        self.side.load(Ordering::Relaxed)
    }

    /// Set master control-room monitor level (linear gain, clamped >= 0).
    pub fn set_monitor_level(&self, gain: f32) {
        let g = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            0.0
        };
        self.monitor_level.store(g.to_bits(), Ordering::Relaxed);
    }

    /// Master control-room monitor level (linear gain).
    #[must_use]
    pub fn monitor_level(&self) -> f32 {
        f32::from_bits(self.monitor_level.load(Ordering::Relaxed))
    }

    /// Set solo routing mode (`Sip`, `Pfl`, or `Afl`).
    pub fn set_solo_mode(&self, mode: SoloMode) {
        self.solo_mode.store(mode as u8, Ordering::Relaxed);
    }

    /// Current solo routing mode.
    #[must_use]
    pub fn solo_mode(&self) -> SoloMode {
        match self.solo_mode.load(Ordering::Relaxed) {
            1 => SoloMode::Pfl,
            2 => SoloMode::Afl,
            _ => SoloMode::Sip,
        }
    }

    /// Set cue/headphone bus linear gain.
    pub fn set_cue_gain(&self, gain: f32) {
        let g = if gain.is_finite() && gain >= 0.0 {
            gain
        } else {
            0.0
        };
        self.cue_gain.store(g.to_bits(), Ordering::Relaxed);
    }

    /// Current cue/headphone bus linear gain.
    #[must_use]
    pub fn cue_gain(&self) -> f32 {
        f32::from_bits(self.cue_gain.load(Ordering::Relaxed))
    }

    /// Mute or unmute the cue/headphone bus.
    pub fn set_cue_mute(&self, mute: bool) {
        self.cue_mute.store(mute, Ordering::Relaxed);
    }

    /// Whether the cue/headphone bus is muted.
    #[must_use]
    pub fn cue_mute(&self) -> bool {
        self.cue_mute.load(Ordering::Relaxed)
    }

    /// Engage or disengage talkback.
    pub fn set_talkback_active(&self, active: bool) {
        self.talkback_active.store(active, Ordering::Relaxed);
    }

    /// Whether talkback is currently active.
    #[must_use]
    pub fn talkback_active(&self) -> bool {
        self.talkback_active.load(Ordering::Relaxed)
    }

    /// Control whether engaging talkback auto-dims the control room.
    pub fn set_talkback_dim(&self, auto_dim: bool) {
        self.talkback_dim.store(auto_dim, Ordering::Relaxed);
    }

    /// Whether talkback auto-dims the control room.
    #[must_use]
    pub fn talkback_dim(&self) -> bool {
        self.talkback_dim.load(Ordering::Relaxed)
    }

    /// Route Cue/PFL/AFL bus onto the main stereo output (ch 1-2) for 2-channel interfaces.
    pub fn set_cue_audition_on_main(&self, enabled: bool) {
        self.cue_audition_on_main.store(enabled, Ordering::Relaxed);
    }

    /// Whether Cue/PFL/AFL bus is currently routed to main stereo outputs on 2-channel devices.
    #[must_use]
    pub fn cue_audition_on_main(&self) -> bool {
        self.cue_audition_on_main.load(Ordering::Relaxed)
    }

    /// Atomic snapshot of cue & talkback state for the RT thread.
    #[must_use]
    pub fn snapshot_cue(&self) -> (SoloMode, f32, bool, bool, bool, f32) {
        (
            self.solo_mode(),
            self.cue_gain(),
            self.cue_mute(),
            self.talkback_active(),
            self.talkback_dim(),
            self.monitor_level(),
        )
    }
}

/// 控制室监听处理：把 DIM / MONO / SIDE 三个开关作用到一对立体声缓冲上。
pub fn apply_monitor(left: &mut [f32], right: &mut [f32], dim: bool, mono: bool, side: bool) {
    if !dim && !mono && !side {
        return;
    }
    let n = left.len().min(right.len());
    let left = &mut left[..n];
    let right = &mut right[..n];
    if side {
        let (l_chunks, l_rem) = left.as_chunks_mut::<4>();
        let (r_chunks, r_rem) = right.as_chunks_mut::<4>();
        for (lc, rc) in l_chunks.iter_mut().zip(r_chunks.iter_mut()) {
            let s0 = lc[0] - rc[0];
            let s1 = lc[1] - rc[1];
            let s2 = lc[2] - rc[2];
            let s3 = lc[3] - rc[3];
            lc[0] = s0;
            rc[0] = s0;
            lc[1] = s1;
            rc[1] = s1;
            lc[2] = s2;
            rc[2] = s2;
            lc[3] = s3;
            rc[3] = s3;
        }
        for (l, r) in l_rem.iter_mut().zip(r_rem.iter_mut()) {
            let s = *l - *r;
            *l = s;
            *r = s;
        }
    }
    if mono {
        let (l_chunks, l_rem) = left.as_chunks_mut::<4>();
        let (r_chunks, r_rem) = right.as_chunks_mut::<4>();
        for (lc, rc) in l_chunks.iter_mut().zip(r_chunks.iter_mut()) {
            let m0 = (lc[0] + rc[0]) * 0.5;
            let m1 = (lc[1] + rc[1]) * 0.5;
            let m2 = (lc[2] + rc[2]) * 0.5;
            let m3 = (lc[3] + rc[3]) * 0.5;
            lc[0] = m0;
            rc[0] = m0;
            lc[1] = m1;
            rc[1] = m1;
            lc[2] = m2;
            rc[2] = m2;
            lc[3] = m3;
            rc[3] = m3;
        }
        for (l, r) in l_rem.iter_mut().zip(r_rem.iter_mut()) {
            let m = (*l + *r) * 0.5;
            *l = m;
            *r = m;
        }
    }
    if dim {
        let (l_chunks, l_rem) = left.as_chunks_mut::<4>();
        let (r_chunks, r_rem) = right.as_chunks_mut::<4>();
        for (lc, rc) in l_chunks.iter_mut().zip(r_chunks.iter_mut()) {
            lc[0] *= MONITOR_DIM_GAIN;
            lc[1] *= MONITOR_DIM_GAIN;
            lc[2] *= MONITOR_DIM_GAIN;
            lc[3] *= MONITOR_DIM_GAIN;
            rc[0] *= MONITOR_DIM_GAIN;
            rc[1] *= MONITOR_DIM_GAIN;
            rc[2] *= MONITOR_DIM_GAIN;
            rc[3] *= MONITOR_DIM_GAIN;
        }
        for (l, r) in l_rem.iter_mut().zip(r_rem.iter_mut()) {
            *l *= MONITOR_DIM_GAIN;
            *r *= MONITOR_DIM_GAIN;
        }
    }
}

/// 监听总线级（T-FIX-191 / 审计 050）：把**当前选中总线**的增益 trim／静音与
pub fn apply_monitor_bus(
    left: &mut [f32],
    right: &mut [f32],
    bus: MonitorBus,
    gain: f32,
    mute: bool,
) {
    if mute {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            *l = 0.0;
            *r = 0.0;
        }
        return;
    }
    match bus {
        MonitorBus::A => {
            if gain == 1.0 {
                return;
            }
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                *l *= gain;
                *r *= gain;
            }
        }
        MonitorBus::B => {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                let m = (*l + *r) * 0.5;
                *l = m * gain;
                *r = m * gain;
            }
        }
    }
}

/// 盲听 A/B 的等功率交叉淡化时长（毫秒）—— [ARCH-RT-005] / [RSK-30]。
pub const AUDITION_CROSSFADE_MS: f32 = 30.0;

/// 盲听预滚缓冲（采样点）—— [ARCH-RT-005]。
pub const AUDITION_PREROLL_SAMPLES: usize = 2048;

/// 30 ms 淡化在给定采样率下的**帧数**。
#[must_use]
pub fn crossfade_len_frames(sample_rate: f32) -> usize {
    let frames = (sample_rate * AUDITION_CROSSFADE_MS / 1000.0).round();
    if frames.is_finite() && frames >= 1.0 {
        frames as usize
    } else {
        1
    }
}

/// [ARCH-RT-005] 片 3：**按采样率放大后的**预滚帧数 —— 调用侧必须用它，
#[must_use]
pub fn audition_preroll_frames(sample_rate: f32) -> usize {
    crossfade_len_frames(sample_rate)
        .max(AUDITION_PREROLL_SAMPLES)
        .next_power_of_two()
}

/// 等功率交叉淡化的增益对 `(淡出, 淡入)`，`t ∈ [0, 1]`。
#[must_use]
pub fn crossfade_gains(t: f32) -> (f32, f32) {
    let clamped = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let angle = clamped * core::f32::consts::FRAC_PI_2;
    let (s, c) = libm::sincosf(angle);
    (c, s)
}

/// 控制室监听与输入监听的零分配逐样本平滑器组：
/// 消除实时切换 DIM / MONO / SIDE / MUTE / A-B 监听总线或拖动监听音量时的爆音。
#[derive(Clone, Debug)]
pub struct MonitorSmoothers {
    initialized: bool,
    input_gain: yeban_dsp::smoothing::ParamSmoother,
    bus_gain: yeban_dsp::smoothing::ParamSmoother,
    bus_b_mix: yeban_dsp::smoothing::ParamSmoother,
    dim_gain: yeban_dsp::smoothing::ParamSmoother,
    mono_mix: yeban_dsp::smoothing::ParamSmoother,
    side_mix: yeban_dsp::smoothing::ParamSmoother,
    cue_gain: yeban_dsp::smoothing::ParamSmoother,
}

impl MonitorSmoothers {
    /// 按给定采样率构造控制室平滑器（5 ms 默认时间常数，纯标量零堆分配）。
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        use yeban_dsp::smoothing::ParamSmoother;
        let mut bus_gain = ParamSmoother::with_default_time(sample_rate);
        bus_gain.snap_to(1.0);
        let mut dim_gain = ParamSmoother::with_default_time(sample_rate);
        dim_gain.snap_to(1.0);
        let mut cue_gain = ParamSmoother::with_default_time(sample_rate);
        cue_gain.snap_to(1.0);
        Self {
            initialized: false,
            input_gain: ParamSmoother::with_default_time(sample_rate),
            bus_gain,
            bus_b_mix: ParamSmoother::with_default_time(sample_rate),
            dim_gain,
            mono_mix: ParamSmoother::with_default_time(sample_rate),
            side_mix: ParamSmoother::with_default_time(sample_rate),
            cue_gain,
        }
    }

    /// Click-free smoothed gain & mute for the cue/headphone bus (zero heap allocation).
    pub fn apply_cue(&mut self, left: &mut [f32], right: &mut [f32], gain: f32, mute: bool) {
        let target = if mute { 0.0 } else { gain };
        if !self.initialized {
            self.cue_gain.snap_to(target);
        } else {
            self.cue_gain.set_target(target);
        }
        let n = left.len().min(right.len());
        if self.cue_gain.is_settled() {
            let g = self.cue_gain.value();
            if g == 0.0 {
                left[..n].fill(0.0);
                right[..n].fill(0.0);
            } else if g != 1.0 {
                for s in &mut left[..n] {
                    *s *= g;
                }
                for s in &mut right[..n] {
                    *s *= g;
                }
            }
            return;
        }
        for (l, r) in left[..n].iter_mut().zip(&mut right[..n]) {
            let g = self.cue_gain.process();
            *l *= g;
            *r *= g;
        }
    }

    /// 准备输入监听平滑器（首块直接对齐目标，后续实时跳变 5 ms 平滑）。
    pub fn input_gain_smoother(&mut self, target: f32) -> &mut yeban_dsp::smoothing::ParamSmoother {
        if !self.initialized {
            self.input_gain.snap_to(target);
        } else {
            self.input_gain.set_target(target);
        }
        &mut self.input_gain
    }

    /// 逐样本平滑施加监听总线（A/B + gain + mute）与 DIM / MONO / SIDE 开关。
    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        bus: MonitorBus,
        bus_gain: f32,
        bus_mute: bool,
        dim: bool,
        mono: bool,
        side: bool,
    ) {
        let target_bus_gain = if bus_mute { 0.0 } else { bus_gain };
        let target_bus_b = if matches!(bus, MonitorBus::B) {
            1.0
        } else {
            0.0
        };
        let target_dim = if dim { MONITOR_DIM_GAIN } else { 1.0 };
        let target_mono = if mono { 1.0 } else { 0.0 };
        let target_side = if side { 1.0 } else { 0.0 };

        if !self.initialized {
            self.bus_gain.snap_to(target_bus_gain);
            self.bus_b_mix.snap_to(target_bus_b);
            self.dim_gain.snap_to(target_dim);
            self.mono_mix.snap_to(target_mono);
            self.side_mix.snap_to(target_side);
            self.initialized = true;
        } else {
            self.bus_gain.set_target(target_bus_gain);
            self.bus_b_mix.set_target(target_bus_b);
            self.dim_gain.set_target(target_dim);
            self.mono_mix.set_target(target_mono);
            self.side_mix.set_target(target_side);
        }

        let n = left.len().min(right.len());
        // 全部平滑器已收敛（绝大多数稳态块）：跳过逐样本 5 路平滑器与分支，走纯向量化快速路径
        let all_settled = self.bus_gain.is_settled()
            && self.bus_b_mix.is_settled()
            && self.dim_gain.is_settled()
            && self.mono_mix.is_settled()
            && self.side_mix.is_settled();
        if all_settled {
            let bg = self.bus_gain.value();
            let bb = self.bus_b_mix.value();
            let dg = self.dim_gain.value();
            let mm = self.mono_mix.value();
            let sm = self.side_mix.value();
            let total_gain = bg * dg;
            if total_gain == 0.0 {
                left[..n].fill(0.0);
                right[..n].fill(0.0);
                return;
            }
            if bb == 0.0 && mm == 0.0 && sm == 0.0 {
                if total_gain != 1.0 {
                    for s in &mut left[..n] {
                        *s *= total_gain;
                    }
                    for s in &mut right[..n] {
                        *s *= total_gain;
                    }
                }
                return;
            }
            if (mm == 1.0 || bb == 1.0) && sm == 0.0 {
                let half_gain = 0.5 * total_gain;
                for (l, r) in left[..n].iter_mut().zip(&mut right[..n]) {
                    let m = (*l + *r) * half_gain;
                    *l = m;
                    *r = m;
                }
                return;
            }
            if sm == 1.0 && mm == 0.0 && bb == 0.0 {
                for (l, r) in left[..n].iter_mut().zip(&mut right[..n]) {
                    let s = (*l - *r) * total_gain;
                    *l = s;
                    *r = s;
                }
                return;
            }
            // 任意稳态组合均可折叠为精确 2×2 常量矩阵 [[m_ll, m_lr], [m_rl, m_rr]]
            let (mut m_ll, mut m_lr) = ((1.0 - 0.5 * bb) * bg, 0.5 * bb * bg);
            let (mut m_rl, mut m_rr) = (0.5 * bb * bg, (1.0 - 0.5 * bb) * bg);
            if sm != 0.0 {
                let (s_l, s_r) = (m_ll - m_rl, m_lr - m_rr);
                m_ll += (s_l - m_ll) * sm;
                m_lr += (s_r - m_lr) * sm;
                m_rl += (s_l - m_rl) * sm;
                m_rr += (s_r - m_rr) * sm;
            }
            if mm != 0.0 {
                let (a_l, a_r) = (0.5 * (m_ll + m_rl), 0.5 * (m_lr + m_rr));
                m_ll += (a_l - m_ll) * mm;
                m_lr += (a_r - m_lr) * mm;
                m_rl += (a_l - m_rl) * mm;
                m_rr += (a_r - m_rr) * mm;
            }
            m_ll *= dg;
            m_lr *= dg;
            m_rl *= dg;
            m_rr *= dg;
            for (l, r) in left[..n].iter_mut().zip(&mut right[..n]) {
                let x = *l;
                let y = *r;
                *l = x * m_ll + y * m_lr;
                *r = x * m_rl + y * m_rr;
            }
            return;
        }
        for i in 0..n {
            let bg = self.bus_gain.process();
            let bb = self.bus_b_mix.process();
            let dg = self.dim_gain.process();
            let mm = self.mono_mix.process();
            let sm = self.side_mix.process();

            let mut l = left[i];
            let mut r = right[i];

            // 1. MonitorBus A/B (B = mono fold-down) + bus gain / mute
            if bb != 0.0 {
                let m = (l + r) * 0.5;
                l += (m - l) * bb;
                r += (m - r) * bb;
            }
            l *= bg;
            r *= bg;

            // 2. SIDE (L - R)
            if sm != 0.0 {
                let s = l - r;
                l += (s - l) * sm;
                r += (s - r) * sm;
            }
            // 3. MONO ((L + R) * 0.5)
            if mm != 0.0 {
                let m = (l + r) * 0.5;
                l += (m - l) * mm;
                r += (m - r) * mm;
            }
            // 4. DIM
            left[i] = l * dg;
            right[i] = r * dg;
        }
    }
}

#[cfg(test)]
mod pan_and_monitor_tests {
    use super::*;

    #[test]
    fn centered_pan_gains_is_continuous_near_center_and_unity_at_zero() {
        for law in [
            PanLaw::ConstantPowerMinus3dB,
            PanLaw::ConstantPowerMinus4_5dB,
            PanLaw::ConstantPowerMinus6dB,
            PanLaw::Linear,
        ] {
            assert_eq!(centered_pan_gains(0.0, law), (1.0, 1.0));
            let (l_eps, r_eps) = centered_pan_gains(0.001, law);
            assert!(
                (l_eps - 1.0).abs() < 0.01 && (r_eps - 1.0).abs() < 1e-6,
                "tiny right pan must stay continuous near unity for {law:?}: ({l_eps}, {r_eps})"
            );
            let (l_neg, r_neg) = centered_pan_gains(-0.001, law);
            assert!(
                (l_neg - 1.0).abs() < 1e-6 && (r_neg - 1.0).abs() < 0.01,
                "tiny left pan must stay continuous near unity for {law:?}: ({l_neg}, {r_neg})"
            );
            let (l_hard_r, r_hard_r) = centered_pan_gains(1.0, law);
            assert!(l_hard_r.abs() < 1e-6 && (r_hard_r - 1.0).abs() < 1e-6);
            let (l_hard_l, r_hard_l) = centered_pan_gains(-1.0, law);
            assert!((l_hard_l - 1.0).abs() < 1e-6 && r_hard_l.abs() < 1e-6);
        }
    }

    #[test]
    fn monitor_smoothers_ramps_without_step_click() {
        let mut sm = MonitorSmoothers::new(48_000.0);
        let mut l = [1.0_f32; 64];
        let mut r = [1.0_f32; 64];
        // First block snaps to initial unity state
        sm.apply(
            &mut l,
            &mut r,
            MonitorBus::A,
            1.0,
            false,
            false,
            false,
            false,
        );
        assert_eq!(l[0], 1.0);
        // Toggle mute ON: next block must ramp smoothly rather than step to 0 on sample 0
        let mut l2 = [1.0_f32; 64];
        let mut r2 = [1.0_f32; 64];
        sm.apply(
            &mut l2,
            &mut r2,
            MonitorBus::A,
            1.0,
            true,
            false,
            false,
            false,
        );
        assert!(
            l2[0] > 0.95 && l2[63] < l2[0],
            "mute must glide smoothly: first={}, last={}",
            l2[0],
            l2[63]
        );
        for pair in l2.windows(2) {
            assert!(
                (pair[1] - pair[0]).abs() < 0.05,
                "adjacent sample step must be click-free: {} -> {}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn monitor_controls_cue_pfl_afl_talkback_copy_and_smooth() {
        let src = MonitorControls::new();
        assert_eq!(src.solo_mode(), SoloMode::Sip);
        assert_eq!(src.monitor_level(), 1.0);
        assert_eq!(src.cue_gain(), 1.0);
        assert!(!src.cue_mute());
        assert!(!src.talkback_active());
        assert!(src.talkback_dim());

        src.set_solo_mode(SoloMode::Pfl);
        src.set_monitor_level(0.75);
        src.set_cue_gain(0.5);
        src.set_cue_mute(true);
        src.set_talkback_active(true);
        src.set_talkback_dim(false);

        let dst = MonitorControls::new();
        dst.copy_from(&src);
        assert_eq!(
            dst.snapshot_cue(),
            (SoloMode::Pfl, 0.5, true, true, false, 0.75)
        );
        assert_eq!(SoloMode::from_name("afl"), Some(SoloMode::Afl));
        assert_eq!(SoloMode::Afl.as_name(), "afl");

        let mut sm = MonitorSmoothers::new(48_000.0);
        let mut l = [1.0_f32; 64];
        let mut r = [1.0_f32; 64];
        sm.apply_cue(&mut l, &mut r, 0.5, false);
        assert_eq!(l[0], 0.5);
        sm.apply(
            &mut l,
            &mut r,
            MonitorBus::A,
            1.0,
            false,
            false,
            false,
            false,
        );
        let mut l2 = [1.0_f32; 64];
        let mut r2 = [1.0_f32; 64];
        sm.apply_cue(&mut l2, &mut r2, 0.5, true);
        assert!(l2[0] > 0.45 && l2[63] < l2[0]);
    }
}
