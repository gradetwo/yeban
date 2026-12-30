//! **外置插件实时执行**（CLAP GUI 宿主）：引擎侧只看一个无锁、无分配的处理接口。

use std::cell::UnsafeCell;

/// 失败详情内联缓冲的容量（字节；超长截断，截断点落在 UTF-8 字符边界上）。
pub const EXTERNAL_EFFECT_ERROR_DETAIL_CAP: usize = 128;

/// `core::fmt::Write` 的定长缓冲适配器：写满即截断（返回 `Ok`，丢弃余量）。
struct FixedBufferWriter<'a> {
    buffer: &'a mut [u8],
    written: usize,
}

impl core::fmt::Write for FixedBufferWriter<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let remaining = &mut self.buffer[self.written..];
        let amount = remaining.len().min(s.len());
        remaining[..amount].copy_from_slice(&s.as_bytes()[..amount]);
        self.written += amount;
        Ok(())
    }
}

/// 通用处理失败码（`ExternalEffectError::code`；0 保留为“无错误”）。
pub const EXTERNAL_EFFECT_PROCESS_FAILED: u32 = 1;

/// 音频线程可返回的错误：`Copy` 的错误码 + 静态种类 + 内联固定缓冲详情。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExternalEffectError {
    /// 实现方定义的错误码（0 保留为“无错误”）。
    pub code: u32,
    /// 静态种类标签。
    pub kind: &'static str,
    /// 详情字节长度（`<= EXTERNAL_EFFECT_ERROR_DETAIL_CAP`）。
    pub detail_len: usize,
    /// 详情字节（UTF-8，超长截断，截断点在字符边界上）。
    pub detail: [u8; EXTERNAL_EFFECT_ERROR_DETAIL_CAP],
}

impl ExternalEffectError {
    /// 构造一个无详情的错误。
    #[must_use]
    pub const fn new(code: u32, kind: &'static str) -> Self {
        Self {
            code,
            kind,
            detail_len: 0,
            detail: [0; EXTERNAL_EFFECT_ERROR_DETAIL_CAP],
        }
    }

    /// 从 `Display` 写详情（音频线程可用：只做字节拷贝，不分配；超长截断）。
    #[must_use]
    pub fn from_display(code: u32, kind: &'static str, value: &dyn core::fmt::Display) -> Self {
        let mut error = Self::new(code, kind);
        let written = {
            let mut writer = FixedBufferWriter {
                buffer: &mut error.detail,
                written: 0,
            };
            use core::fmt::Write as _;
            let _ = write!(writer, "{value}");
            writer.written
        };
        let mut written = written;
        while written > 0 && core::str::from_utf8(&error.detail[..written]).is_err() {
            written -= 1;
        }
        error.detail_len = written;
        error
    }

    /// 详情文本（UTF-8；非法尾部返回空串——`from_display` 已保证边界合法）。
    #[must_use]
    pub fn detail_str(&self) -> &str {
        core::str::from_utf8(&self.detail[..self.detail_len]).unwrap_or("")
    }
}

/// 一个可在音频线程按块执行的外置插件效果器（立体声、原地或分离缓冲）。
pub trait ExternalEffect: Send {
    /// 显示名（诊断／报错用；⛔ 不参与逐样本路径）。
    fn name(&self) -> &str;

    /// 处理一块立体声：`left`／`right` 既是输入也是输出（原地）。
    #[allow(clippy::result_large_err)]
    fn process(
        &mut self,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError>;
}

/// 快照里的外置效果器槽位：`track` 是它挂的节点（轨／总线／主总线）。
pub struct ExternalEffectSlot {
    track: yeban_model::EntityId,
    effect: UnsafeCell<Box<dyn ExternalEffect>>,
    /// RT-safe reentrancy guard preventing overlapping audio streams during
    /// device/buffer handover from concurrently calling `&mut ExternalEffect`.
    in_use: std::sync::atomic::AtomicBool,
    bypassed: std::sync::atomic::AtomicBool,
    failed: std::sync::atomic::AtomicBool,
    /// 原子错误码（0 = 未失败；首次失败时由音频线程写入，控制面可读）。
    error_code: std::sync::atomic::AtomicU32,
    /// 首次失败的错误记录（构造期随槽位预分配的固定缓冲；音频线程只写一次，
    error: UnsafeCell<ExternalEffectError>,
    /// 效果器显示名（构造期拷贝；控制线程格式化 `last_error` 用）。
    name: String,
}

// SAFETY: 见模块文档「实时纪律」。`process` 的 `&mut` 只由音频线程取得；
// `failed`/`error_code`/`error`/`name` 的读写规则：`name` 构造后不变；
// `error` 只由音频线程在首次失败时写一次，控制面只在 `failed` 为真（Acquire
// 读到）后读；`error_code` 与 `failed` 是原子量。
unsafe impl Sync for ExternalEffectSlot {}

impl ExternalEffectSlot {
    /// 构造一个槽位（控制线程；允许分配）。
    #[must_use]
    pub fn new(
        track: yeban_model::EntityId,
        effect: Box<dyn ExternalEffect>,
        bypassed: bool,
    ) -> Self {
        let name = effect.name().to_owned();
        Self {
            track,
            effect: UnsafeCell::new(effect),
            in_use: std::sync::atomic::AtomicBool::new(false),
            bypassed: std::sync::atomic::AtomicBool::new(bypassed),
            failed: std::sync::atomic::AtomicBool::new(false),
            error_code: std::sync::atomic::AtomicU32::new(0),
            error: UnsafeCell::new(ExternalEffectError::new(0, "")),
            name,
        }
    }

    /// 挂在哪个节点。
    #[must_use]
    pub const fn track(&self) -> yeban_model::EntityId {
        self.track
    }

    /// 旁通（工程字段 `DeviceDefinition::bypassed`）。
    #[must_use]
    pub fn is_bypassed(&self) -> bool {
        self.bypassed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 实时无锁切换外置效果器旁通态（控制线程写，音频线程读）。
    pub fn set_bypassed(&self, bypassed: bool) {
        self.bypassed
            .store(bypassed, std::sync::atomic::Ordering::Relaxed);
    }

    /// 处理是否曾经失败（控制面可读）。
    #[must_use]
    pub fn has_failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 原子错误码（0 = 未失败；控制面可读）。
    #[must_use]
    pub fn error_code(&self) -> u32 {
        self.error_code.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 最后一次错误原文（控制面可读；由控制线程 `format!` 拼出，音频线程不碰）。
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        if !self.failed.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        // SAFETY: `failed` 为真（Acquire 读到）⇒ 音频线程首次失败的写入
        // （记录 + 错误码，均 sequenced-before 发布 failed 的 Release 存储）
        // 对本线程可见；单音频写者，写已完成。
        let error = unsafe { *self.error.get() };
        Some(format!(
            "{}（{}）：{}",
            error.kind,
            self.name,
            error.detail_str()
        ))
    }

    /// 音频线程入口。零分配、零锁、零 I/O。
    pub fn process(&self, frames: usize, left: &mut [f32], right: &mut [f32]) -> bool {
        if self.is_bypassed() {
            return false;
        }
        if self.failed.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        // Guard against overlapping old/new audio streams during device/buffer switches.
        if self
            .in_use
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::Acquire,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
        {
            return false;
        }
        struct InUseGuard<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for InUseGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _in_use = InUseGuard(&self.in_use);
        // SAFETY: `in_use` CAS guarantees exclusive `&mut` access to `effect` even if
        // two audio streams momentarily overlap during buffer-size or device handover.
        let effect = unsafe { &mut *self.effect.get() };
        match effect.process(frames, left, right) {
            Ok(()) => true,
            Err(error) => {
                left.fill(0.0);
                right.fill(0.0);
                if !self.failed.load(std::sync::atomic::Ordering::Relaxed) {
                    // SAFETY: 本线程是唯一音频写者，且 `failed` 仍为假 ⇒
                    // 没有别的写者在碰 `error`；控制面只有在 `failed` 为真后才读。
                    unsafe {
                        *self.error.get() = error;
                    }
                    self.error_code
                        .store(error.code, std::sync::atomic::Ordering::Relaxed);
                    self.failed
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                false
            }
        }
    }
}

impl std::fmt::Debug for ExternalEffectSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalEffectSlot")
            .field("track", &self.track)
            .field("bypassed", &self.is_bypassed())
            .field("failed", &self.has_failed())
            .finish_non_exhaustive()
    }
}

impl PartialEq for ExternalEffectSlot {
    fn eq(&self, other: &Self) -> bool {
        self.track == other.track
            && self.is_bypassed() == other.is_bypassed()
            && std::ptr::eq(self.effect.get(), other.effect.get())
    }
}

/// 实时音频块内送给外置乐器插件的 MIDI 事件类型（`Copy`，零分配）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalMidiKind {
    /// 音符起音。
    NoteOn,
    /// 音符释音。
    NoteOff,
    /// 连续控制器（`pitch` 存放控制器编号 `0..=127`，`velocity` 存放归一化值 `0.0..=1.0`）。
    ControlChange,
    /// 弯音（`velocity` 存放归一化值 `0.0..=1.0`，`0.5` 为中心）。
    PitchBend,
}

/// 实时音频块内送给外置乐器插件的单条 MIDI 事件（零堆分配）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExternalMidiEvent {
    /// 块内采样偏移（`0..frames`）。
    pub sample_offset: u32,
    /// MIDI 通道（`0..16`）。
    pub channel: u8,
    /// MIDI 音高（`0..128`）。
    pub pitch: u8,
    /// 归一化力度（`0.0..=1.0`）。
    pub velocity: f32,
    /// 事件种类（NoteOn / NoteOff）。
    pub kind: ExternalMidiKind,
}

/// 一个可在音频线程按块执行的外置插件乐器（MIDI 事件输入 → 立体声输出）。
pub trait ExternalInstrument: Send {
    /// 显示名（诊断／报错用；不参与逐样本路径）。
    fn name(&self) -> &str;

    /// 根据本块 `events` 合成 `frames` 帧立体声音频到 `left`/`right`。
    #[allow(clippy::result_large_err)]
    fn process_instrument(
        &mut self,
        frames: usize,
        events: &[ExternalMidiEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError>;
}

/// 快照里的外置乐器槽位：`track` 是它挂载的 MIDI 轨。
pub struct ExternalInstrumentSlot {
    track: yeban_model::EntityId,
    instrument: UnsafeCell<Box<dyn ExternalInstrument>>,
    /// RT-safe reentrancy guard preventing overlapping audio streams during
    /// device/buffer handover from concurrently calling non-reentrant VST3/CLAP C++.
    in_use: std::sync::atomic::AtomicBool,
    bypassed: std::sync::atomic::AtomicBool,
    /// 设备在轨设备链中的下标（首台非旁通口径的排序键；武装时回写，
    /// 缓存复用后重排也随之更新。缺省 `usize::MAX` = 未登记，排最后）。
    device_order: std::sync::atomic::AtomicUsize,
    failed: std::sync::atomic::AtomicBool,
    error_code: std::sync::atomic::AtomicU32,
    error: UnsafeCell<ExternalEffectError>,
    name: String,
}

// SAFETY: `process` 的 `&mut` 仅由音频线程独占调用；失败标志与错误码通过 Acquire/Release 原子同步；
// `name` 与 `track` 构造后只读不变。
unsafe impl Sync for ExternalInstrumentSlot {}

impl ExternalInstrumentSlot {
    /// 包装一台已就绪的外置乐器实例。
    #[must_use]
    pub fn new(
        track: yeban_model::EntityId,
        instrument: Box<dyn ExternalInstrument>,
        bypassed: bool,
    ) -> Self {
        let name = instrument.name().to_owned();
        Self {
            track,
            instrument: UnsafeCell::new(instrument),
            in_use: std::sync::atomic::AtomicBool::new(false),
            bypassed: std::sync::atomic::AtomicBool::new(bypassed),
            device_order: std::sync::atomic::AtomicUsize::new(usize::MAX),
            failed: std::sync::atomic::AtomicBool::new(false),
            error_code: std::sync::atomic::AtomicU32::new(0),
            error: UnsafeCell::new(ExternalEffectError::new(0, "")),
            name,
        }
    }

    /// 挂载目标轨 ID。
    #[must_use]
    pub const fn track(&self) -> yeban_model::EntityId {
        self.track
    }

    /// 乐器显示名。
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 是否旁通。
    #[must_use]
    pub fn is_bypassed(&self) -> bool {
        self.bypassed.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 实时安全更新旁通标志（控制线程写，音频线程无锁读）。
    pub fn set_bypassed(&self, bypassed: bool) {
        self.bypassed
            .store(bypassed, std::sync::atomic::Ordering::Release);
    }

    /// 设备在轨设备链中的下标（首台非旁通排序键）。
    #[must_use]
    pub fn device_order(&self) -> usize {
        self.device_order.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 武装时回写设备下标（控制线程；缓存复用与新装载同走此路，
    /// 保证重排/旁通切换后排序键与工程一致）。
    pub fn set_device_order(&self, order: usize) {
        self.device_order
            .store(order, std::sync::atomic::Ordering::Release);
    }

    /// 是否已故障熔断。
    #[must_use]
    pub fn has_failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 首次故障详情（控制面读；未故障时返回 `None`）。
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        let code = self.error_code.load(std::sync::atomic::Ordering::Acquire);
        if code == 0 {
            return None;
        }
        // SAFETY: `error_code` 非零时，音频线程已完成对 `self.error` 的唯一一次写入并 Release 发布。
        let record = unsafe { *self.error.get() };
        let detail = record.detail_str();
        if detail.is_empty() {
            Some(format!("{}（{}，错误码 {}）", self.name, record.kind, code))
        } else {
            Some(format!(
                "{}（{}，错误码 {}）：{}",
                self.name, record.kind, code, detail
            ))
        }
    }

    /// 音频线程入口：合成一块立体声；旁通或已故障时保持静音直出；首次失败则熔断并记录错误。
    pub fn process(
        &self,
        frames: usize,
        events: &[ExternalMidiEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) {
        if self.bypassed.load(std::sync::atomic::Ordering::Relaxed)
            || self.failed.load(std::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        // Guard against overlapping old/new audio streams during device/buffer switches
        // (prevents 0xC0000005 / heap corruption in non-reentrant VST3 plugins like Dexed).
        if self
            .in_use
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::Acquire,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
        {
            let n_l = frames.min(left.len());
            let n_r = frames.min(right.len());
            left[..n_l].fill(0.0);
            right[..n_r].fill(0.0);
            return;
        }
        struct InUseGuard<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for InUseGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _in_use = InUseGuard(&self.in_use);
        // SAFETY: `in_use` CAS guarantees exclusive `&mut` access to `instrument` even if
        // two audio streams momentarily overlap during buffer-size or device handover.
        let result =
            unsafe { (*self.instrument.get()).process_instrument(frames, events, left, right) };
        if let Err(err) = result {
            let code = if err.code == 0 {
                EXTERNAL_EFFECT_PROCESS_FAILED
            } else {
                err.code
            };
            // SAFETY: 仅在首次失败路径写入一次，随后通过 Release 屏障对控制面可见。
            unsafe {
                *self.error.get() = err;
            }
            self.error_code
                .store(code, std::sync::atomic::Ordering::Release);
            self.failed
                .store(true, std::sync::atomic::Ordering::Release);
            let n_l = frames.min(left.len());
            let n_r = frames.min(right.len());
            left[..n_l].fill(0.0);
            right[..n_r].fill(0.0);
        }
    }
}

impl std::fmt::Debug for ExternalInstrumentSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExternalInstrumentSlot")
            .field("track", &self.track)
            .field("name", &self.name)
            .field("bypassed", &self.bypassed)
            .field("failed", &self.has_failed())
            .finish()
    }
}

impl PartialEq for ExternalInstrumentSlot {
    fn eq(&self, other: &Self) -> bool {
        self.track == other.track
            && self.name == other.name
            && self.is_bypassed() == other.is_bypassed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct OverlapDetectorInstrument {
        inside: Arc<AtomicUsize>,
        overlap_detected: Arc<AtomicBool>,
    }

    impl ExternalInstrument for OverlapDetectorInstrument {
        fn name(&self) -> &str {
            "overlap-detector"
        }

        #[allow(clippy::result_large_err)]
        fn process_instrument(
            &mut self,
            _frames: usize,
            _events: &[ExternalMidiEvent],
            left: &mut [f32],
            right: &mut [f32],
        ) -> Result<(), ExternalEffectError> {
            let prev = self.inside.fetch_add(1, Ordering::SeqCst);
            if prev > 0 {
                self.overlap_detected.store(true, Ordering::SeqCst);
            }
            std::thread::yield_now();
            left.fill(0.5);
            right.fill(0.5);
            self.inside.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn concurrent_instrument_process_never_overlaps() {
        let inside = Arc::new(AtomicUsize::new(0));
        let overlap_detected = Arc::new(AtomicBool::new(false));
        let slot = Arc::new(ExternalInstrumentSlot::new(
            yeban_model::EntityId::new(),
            Box::new(OverlapDetectorInstrument {
                inside,
                overlap_detected: Arc::clone(&overlap_detected),
            }),
            false,
        ));
        std::thread::scope(|s| {
            for _ in 0..4 {
                let slot = Arc::clone(&slot);
                s.spawn(move || {
                    let mut l = [0.0_f32; 64];
                    let mut r = [0.0_f32; 64];
                    for _ in 0..500 {
                        slot.process(64, &[], &mut l, &mut r);
                    }
                });
            }
        });
        assert!(
            !overlap_detected.load(Ordering::SeqCst),
            "in_use guard must prevent overlapping concurrent calls"
        );
    }
}
