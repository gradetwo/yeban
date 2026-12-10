//! # yeban-engine — 实时音频引擎
#![deny(missing_docs)]

#[allow(unused_macros)]
macro_rules! some_or_return {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => return,
        }
    };
    ($opt:expr, $ret:expr) => {
        match $opt {
            Some(v) => v,
            None => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_return {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return,
        }
    };
    ($res:expr, $ret:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => return $ret,
        }
    };
}
#[allow(unused_macros)]
macro_rules! some_or_continue {
    ($opt:expr) => {
        match $opt {
            Some(v) => v,
            None => continue,
        }
    };
}
#[allow(unused_macros)]
macro_rules! ok_or_continue {
    ($res:expr) => {
        match $res {
            Ok(v) => v,
            Err(_) => continue,
        }
    };
}

pub mod audio_clip;
pub mod bend_state;
pub mod block;
pub mod cc_state;
#[cfg(feature = "device")]
pub mod device;
pub mod dfd;
pub mod drums;
pub mod external;
pub mod fpu;
pub mod graph;
pub mod input_monitor;
pub mod insert;
pub mod latency;
pub mod level;
pub mod meter;
pub mod metronome;
pub mod mixer;
pub mod param;
pub use yeban_record as record;
pub mod resample;
pub mod ring;
pub mod routing;
pub mod rt;
pub mod rt_pool;
pub mod rt_priority;
pub mod rt_probe;
pub mod sfz_instrument;
pub mod snapshot;
pub mod stats_mirror;
pub mod synth;
pub mod transport;

/// 本 crate 实现的规范需求 ID（规格 → 测试映射的单一事实源，测试里逐条引用）。
pub const IMPLEMENTED_SPEC_IDS: &[&str] = &[
    "ARCH-RT-001",   // 零分配/零锁/零阻塞 I/O + rtrb 批量 API
    "ARCH-RT-002",   // EngineSnapshot 原子交换 + 退役回收队列
    "ARCH-RT-003",   // FTZ/DAZ
    "ARCH-PDC-001",  // 延迟上报与关键路径对齐
    "ARCH-PDC-002",  // 环形延迟线（时延预算的补偿实现）
    "ARCH-TOP-002",  // 线程模型与通信隔离
    "ARCH-UI-002",   // 电平独立 SPSC + 真峰值/RMS 计量 + UI 取最新
    "ARCH-DET-001",  // L1：固定 128 采样块长 + 逐位确定性
    "MODEL-ISO-001", // 挥发性走带状态不进模型投影（`transport` 自己持有）
    "ARCH-RT-004",   // 声部窃取（静态声部池 + 3ms 窃取淡出已接入；0 帧＝判据注入硬窃取）
    "ARCH-RT-005",   // A/B 盲听：等功率 30ms 瞬切 + 2048 预滚 + 下一拍对齐 + 第二分支持有/准入
    "ROAD-M2-005",   // 静态预分配声部池（SFZ 采样源待接入）
    "ROAD-M2-006",   // 单轨音符触发稳定发声（内置波表；323 款乐器待接入）
    "ROAD-M2-001",   // 音频调度核心（宿主部分）
    "ROAD-M2-002",   // 双缓冲快照原子交换
    "ROAD-M2-003",   // FTZ/DAZ 强制统一
    "ROAD-M2-004",   // 内部 PDC 总架构
    "ROAD-M2-007",   // 批量无锁环形队列
    "ROAD-M2-008",   // VU/峰值电平独立 SPSC + 60Hz 抽干
];
