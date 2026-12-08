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
    bypassed: bool,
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
        if self.bypassed {
            return false;
        }
        if self.failed.load(std::sync::atomic::Ordering::Relaxed) {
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
