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
//! 为什么不是 `Mutex`：在音频回调里加锁违反红线 7。为什么不是每量子拷一份实例：
//! 插件状态（延迟线、振荡器相位）必须跨量子连续，拷贝会切断时间状态。

use std::cell::UnsafeCell;

/// 一个可在音频线程按块执行的外置插件效果器（立体声、原地或分离缓冲）。
pub trait ExternalEffect: Send {
    /// 显示名（诊断／报错用；⛔ 不参与逐样本路径）。
    fn name(&self) -> &str;

    /// 处理一块立体声：`left`／`right` 既是输入也是输出（原地）。
    ///
    /// `frames` 必须等于两个片的长度；实现方返回 `Err` 时引擎把本块**置静音**
    /// 并计入错误（⛔ 不把坏插件的半块输出当作有效音频）。
    fn process(&mut self, frames: usize, left: &mut [f32], right: &mut [f32])
    -> Result<(), String>;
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
    last_error: std::sync::Mutex<Option<String>>,
}

// SAFETY: 见模块文档「实时纪律」。`process` 的 `&mut` 只由音频线程取得；
// `failed`/`last_error` 用原子与锁只为控制面诊断，不在逐样本路径上。
unsafe impl Sync for ExternalEffectSlot {}

impl ExternalEffectSlot {
    /// 构造一个槽位（控制线程；允许分配）。
    #[must_use]
    pub fn new(
        track: yeban_model::EntityId,
        effect: Box<dyn ExternalEffect>,
        bypassed: bool,
    ) -> Self {
        Self {
            track,
            effect: UnsafeCell::new(effect),
            bypassed,
            failed: std::sync::atomic::AtomicBool::new(false),
            last_error: std::sync::Mutex::new(None),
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

    /// 最后一次错误原文（控制面可读；实时路径只写一次）。
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|guard| guard.clone())
    }

    /// 音频线程入口。零分配、零锁、零 I/O。
    ///
    /// 失败 ⇒ 本块静音 ＋ 置错误标志（`last_error` 的锁只在**失败**时取一次；
    /// 正常路径一次也不取）。
    pub fn process(&self, frames: usize, left: &mut [f32], right: &mut [f32]) -> bool {
        if self.bypassed {
            return false;
        }
        // SAFETY: 模块文档的单一音频消费者契约 —— 只有实时渲染线程在本槽上取 `&mut`，
        // 控制面只读 `failed`/`last_error`，不触碰 `effect`。
        let effect = unsafe { &mut *self.effect.get() };
        match effect.process(frames, left, right) {
            Ok(()) => true,
            Err(error) => {
                left.fill(0.0);
                right.fill(0.0);
                self.failed
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                if let Ok(mut guard) = self.last_error.lock() {
                    *guard = Some(error);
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

    struct HalfThenFail;
    impl ExternalEffect for HalfThenFail {
        fn name(&self) -> &str {
            "HalfThenFail"
        }
        fn process(
            &mut self,
            frames: usize,
            left: &mut [f32],
            right: &mut [f32],
        ) -> Result<(), String> {
            left[..frames].fill(0.75);
            right[..frames].fill(0.75);
            Err("bad clap".to_owned())
        }
    }

    #[test]
    fn failed_external_effect_is_silenced_and_loudly_recorded() {
        let slot =
            ExternalEffectSlot::new(yeban_model::EntityId::new(), Box::new(HalfThenFail), false);
        let mut left = [1.0_f32; 4];
        let mut right = [1.0_f32; 4];
        assert!(
            !slot.process(4, &mut left, &mut right),
            "失败必须返回 false"
        );
        assert_eq!(left, [0.0; 4], "失败块必须置静音，不能把半块输出当有效音频");
        assert_eq!(right, [0.0; 4]);
        assert!(slot.has_failed());
        assert_eq!(slot.last_error().as_deref(), Some("bad clap"));
    }
}
