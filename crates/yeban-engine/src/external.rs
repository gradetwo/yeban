//! **外置插件实时执行**（CLAP GUI 宿主）：引擎侧只看一个无锁、无分配的处理接口。
//!
//! 插件实例的装载／激活／状态由插件宿主（`yeban-plugin-host`）在**控制线程**完成；
//! 引擎只拿一个已经激活的实例，在音频回调里按块调用 [`ExternalEffect::process`]。
//!
//! ## 实时纪律（[MUST-GATE-001] / AGENTS.md §2 红线 7）
//!
//! - 快照里的 [`ExternalEffectSlot`] 只在**构造期**建立；
//! - [`ExternalEffectSlot::process`] 用 `UnsafeCell` 取得唯一音频读者的 `&mut`：
//!   同一份快照在实时侧**只有一个**消费者（`EngineRuntime` 的渲染量子；A/B 分支
//!   顺序调用，不并发），控制面只读状态、不调用处理；
//! - 实现方（CLAP 适配器）在 `process` 内必须零分配、零锁、零 I/O、零日志。
//!
//! ## 失败路径（LAT-R03）：去分配、去锁、首次失败旁通
//!
//! 失败路径同样零分配、零锁：
//!
//! - 错误以 [`ExternalEffectError`] 返回：`Copy` 的错误码 + 内联固定缓冲详情
//!   （实现方用 [`ExternalEffectError::from_display`] 把 `Display` 写进缓冲，
//!   字节拷贝，超长截断，不经过堆）；
//! - 槽位把首次失败的错误记录在**构造期预分配**的固定缓冲里（
//!   `UnsafeCell<ExternalEffectError>` 随槽位一起分配），错误码另以
//!   `AtomicU32` 发布；**没有 `Mutex`**——音频线程在失败路径上不取任何锁；
//! - **首次失败即旁通**：`failed` 闩置位后，`process` 不再调用效果器（干声直通），
//!   不再重试、不再写缓冲；失败块本身置静音（不把坏插件的半块输出当作有效音频）；
//! - 完整消息由控制线程在 [`ExternalEffectSlot::last_error`] 里 `format!` 拼出，
//!   音频线程只做字节拷贝与原子存储。
//!
//! 为什么不是 `Mutex`：在音频回调里加锁违反红线 7。为什么不是每量子拷一份实例：
//! 插件状态（延迟线、振荡器相位）必须跨量子连续，拷贝会切断时间状态。

use std::cell::UnsafeCell;

/// 失败详情内联缓冲的容量（字节；超长截断，截断点落在 UTF-8 字符边界上）。
pub const EXTERNAL_EFFECT_ERROR_DETAIL_CAP: usize = 128;

/// `core::fmt::Write` 的定长缓冲适配器：写满即截断（返回 `Ok`，丢弃余量）。
///
/// 注：`core::fmt::Write` 并没有为 `&mut [u8]` 实现，因此这里自备一个；
/// 它只做字节拷贝，不分配，音频线程可用。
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
///
/// 零分配：详情由实现方用 [`Self::from_display`] 写进内联缓冲（字节拷贝，超长截断），
/// 不经过堆；完整消息由控制线程在 [`ExternalEffectSlot::last_error`] 里格式化。
/// `kind` 是静态种类标签（如 `"CLAP 实时处理失败"`），`detail` 是原始错误文本。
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
        // 截断点落在 UTF-8 字符边界上：逐字节回退直到前缀合法。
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
    ///
    /// `frames` 必须等于两个片的长度；实现方返回 `Err` 时引擎把本块**置静音**
    /// 并计入错误（⛔ 不把坏插件的半块输出当作有效音频），且该槽**首次失败即旁通**，
    /// 后续块不再调用本方法。
    ///
    /// ⛔ 实现方在 `Err` 里不得分配：错误详情用
    /// [`ExternalEffectError::from_display`] 写进内联缓冲。
    //
    // 豁免 `clippy::result_large_err`：160 字节的 Err 是有意的——内联固定缓冲用栈上传错误，`Box` 会在音频线程分配（红线 7 禁止）；错误是 `Copy` 的栈上值，每失败块最多返回一次，不进入长寿命 `Result`。
    #[allow(clippy::result_large_err)]
    fn process(
        &mut self,
        frames: usize,
        left: &mut [f32],
        right: &mut [f32],
    ) -> Result<(), ExternalEffectError>;
}

/// 快照里的外置效果器槽位：`track` 是它挂的节点（轨／总线／主总线）。
///
/// `Arc` 让快照可以被克隆（判据与离线路径），但**音频处理仍然只有一个消费者**；
/// `PartialEq` 按实例地址比较（两个快照共享同一个实例 ⇒ 相等）。
pub struct ExternalEffectSlot {
    track: yeban_model::EntityId,
    effect: UnsafeCell<Box<dyn ExternalEffect>>,
    bypassed: bool,
    failed: std::sync::atomic::AtomicBool,
    /// 原子错误码（0 = 未失败；首次失败时由音频线程写入，控制面可读）。
    error_code: std::sync::atomic::AtomicU32,
    /// 首次失败的错误记录（构造期随槽位预分配的固定缓冲；音频线程只写一次，
    /// 控制面只读；由 `failed` 的 Release/Acquire 发布）。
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
            bypassed,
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
    pub const fn is_bypassed(&self) -> bool {
        self.bypassed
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
    ///
    /// 形状：`"{kind}（{name}）：{detail}"`，与旧的 `format!` 产物逐字一致。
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
    ///
    /// 失败 ⇒ 本块静音 ＋ 首次失败闩置位并记录错误（只写一次）；后续块**旁通**：
    /// 不再调用效果器（干声直通），不重试、不写缓冲、不取锁。
    pub fn process(&self, frames: usize, left: &mut [f32], right: &mut [f32]) -> bool {
        if self.bypassed {
            return false;
        }
        if self.failed.load(std::sync::atomic::Ordering::Relaxed) {
            // 首次失败后已旁通：干声直通，不调用效果器。
            return false;
        }
        // SAFETY: 模块文档的单一音频消费者契约 —— 只有实时渲染线程在本槽上取 `&mut`，
        // 控制面只读 `failed`/`error_code`/`error`/`name`，不触碰 `effect`。
        let effect = unsafe { &mut *self.effect.get() };
        match effect.process(frames, left, right) {
            Ok(()) => true,
            Err(error) => {
                left.fill(0.0);
                right.fill(0.0);
                // 只记录首次失败：`failed` 仍为假时写记录再以 Release 发布；
                // 单音频消费者契约下本分支整个生命周期最多走到一次。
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
            .field("bypassed", &self.bypassed)
            .field("failed", &self.has_failed())
            .finish_non_exhaustive()
    }
}

impl PartialEq for ExternalEffectSlot {
    fn eq(&self, other: &Self) -> bool {
        self.track == other.track
            && self.bypassed == other.bypassed
            && std::ptr::eq(self.effect.get(), other.effect.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 每块都失败的桩插件（调用次数由共享计数器记录，供旁通断言用）。
    struct HalfThenFail {
        calls: Arc<AtomicUsize>,
    }

    impl ExternalEffect for HalfThenFail {
        fn name(&self) -> &str {
            "HalfThenFail"
        }
        // 同 trait 方法的豁免理由（见上）：桩在测试里同样走音频线程形状。
        #[allow(clippy::result_large_err)]
        fn process(
            &mut self,
            frames: usize,
            left: &mut [f32],
            right: &mut [f32],
        ) -> Result<(), ExternalEffectError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            left[..frames].fill(0.75);
            right[..frames].fill(0.75);
            Err(ExternalEffectError::from_display(
                EXTERNAL_EFFECT_PROCESS_FAILED,
                "测试效果器失败",
                &"bad clap",
            ))
        }
    }

    fn failing_slot() -> (ExternalEffectSlot, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = ExternalEffectSlot::new(
            yeban_model::EntityId::new(),
            Box::new(HalfThenFail {
                calls: Arc::clone(&calls),
            }),
            false,
        );
        (slot, calls)
    }

    #[test]
    fn failed_external_effect_is_silenced_and_loudly_recorded() {
        let (slot, calls) = failing_slot();
        let mut left = [1.0_f32; 4];
        let mut right = [1.0_f32; 4];
        assert!(
            !slot.process(4, &mut left, &mut right),
            "失败必须返回 false"
        );
        assert_eq!(left, [0.0; 4], "失败块必须置静音，不能把半块输出当有效音频");
        assert_eq!(right, [0.0; 4]);
        assert_eq!(calls.load(Ordering::Relaxed), 1, "失败块调用效果器恰好一次");
        assert!(slot.has_failed());
        assert_eq!(slot.error_code(), EXTERNAL_EFFECT_PROCESS_FAILED);
        assert_eq!(
            slot.last_error().as_deref(),
            Some("测试效果器失败（HalfThenFail）：bad clap"),
            "完整消息由控制线程格式化，形状与旧 format! 产物一致"
        );
    }

    #[test]
    fn failed_slot_is_bypassed_after_first_failure() {
        let (slot, calls) = failing_slot();
        // 第一块：失败、置静音、记录错误。
        let mut left = [1.0_f32; 4];
        let mut right = [1.0_f32; 4];
        assert!(!slot.process(4, &mut left, &mut right));
        assert_eq!(left, [0.0; 4]);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        // 后续块：旁通——干声直通，不再调用效果器，不再置静音。
        for _ in 0..3 {
            let mut left = [0.5_f32; 4];
            let mut right = [0.5_f32; 4];
            assert!(
                !slot.process(4, &mut left, &mut right),
                "旁通后仍返回 false（效果器未生效）"
            );
            assert_eq!(left, [0.5; 4], "旁通后干声直通，不得改动缓冲");
            assert_eq!(right, [0.5; 4]);
        }
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "四块只调用效果器一次：首次失败后不再重试"
        );
        assert!(slot.has_failed());
        assert_eq!(slot.error_code(), EXTERNAL_EFFECT_PROCESS_FAILED);
        assert_eq!(
            slot.last_error().as_deref(),
            Some("测试效果器失败（HalfThenFail）：bad clap"),
            "旁通后错误记录保持首次失败那一条"
        );
    }

    #[test]
    fn bypassed_slot_never_calls_effect() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = ExternalEffectSlot::new(
            yeban_model::EntityId::new(),
            Box::new(HalfThenFail {
                calls: Arc::clone(&calls),
            }),
            true,
        );
        let mut left = [1.0_f32; 4];
        let mut right = [1.0_f32; 4];
        assert!(!slot.process(4, &mut left, &mut right));
        assert_eq!(left, [1.0; 4], "旁通槽不碰缓冲");
        assert_eq!(right, [1.0; 4]);
        assert_eq!(calls.load(Ordering::Relaxed), 0, "旁通槽不调用效果器");
        assert!(!slot.has_failed());
        assert_eq!(slot.error_code(), 0);
        assert_eq!(slot.last_error(), None);
    }

    #[test]
    fn error_detail_is_truncated_on_char_boundary() {
        let long = "错".repeat(EXTERNAL_EFFECT_ERROR_DETAIL_CAP);
        let error = ExternalEffectError::from_display(1, "种", &long);
        assert!(error.detail_len <= EXTERNAL_EFFECT_ERROR_DETAIL_CAP);
        assert!(!error.detail_str().is_empty());
        assert_eq!(error.detail_str().chars().count(), error.detail_len / 3);
    }
}
