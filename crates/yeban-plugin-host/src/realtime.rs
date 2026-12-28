//! ⭐ T-FIX-2005374（T-FIX-2005292 拆分 B）：VST3 **实时**隔离宿主。

#![allow(unsafe_code)]

use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::HostError;
use crate::types::{PluginInstance, PluginKind, PluginState};

/// 实时环默认槽数（一块在途 + 一块完成 + 余量）。
pub const DEFAULT_SLOTS: usize = 4;
/// 单块帧数上限（与离线 `SharedAudio` 同一上限口径）。
pub const MAX_FRAMES: usize = 1 << 20;
/// 看门狗默认超时（毫秒）；可用 [`RT_TIMEOUT_ENV`] 覆盖。
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(100);
/// 看门狗超时覆盖环境变量（毫秒）。
pub const RT_TIMEOUT_ENV: &str = "YEBAN_RT_PLUGIN_TIMEOUT_MS";

const PARAM_RING_CAPACITY: usize = 64;
const PARAM_SLOT_BYTES: usize = 16;
const OFF_PARAM_HEAD: usize = 64;
const OFF_PARAM_TAIL: usize = 68;
const OFF_PARAM_RING: usize = 80;
const HEADER_BYTES: usize = OFF_PARAM_RING + PARAM_RING_CAPACITY * PARAM_SLOT_BYTES; // 1104 (16B aligned)
const SLOT_HEADER_BYTES: usize = 64;
const MAGIC: u32 = 0x5942_5254; // "YBRT"
const STATE_RUNNING: u32 = 1;
const STATE_FAULT: u32 = 2;
const STATE_SHUTDOWN: u32 = 3;
const SLOT_FREE: u32 = 0;
const SLOT_FILLED: u32 = 1;
const SLOT_DONE: u32 = 2;
const FAULT_NONE: u32 = 0;
const FAULT_CRASH: u32 = 1;
const FAULT_TIMEOUT: u32 = 2;
const FAULT_WORKER: u32 = 3;
const FAULT_PROTOCOL: u32 = 4;

const OFF_MAGIC: usize = 0;
const OFF_STATE: usize = 4;
const OFF_FAULT: usize = 8;
const OFF_REQUEST: usize = 16;
const OFF_DONE: usize = 24;
const OFF_PLUGIN_LATENCY: usize = 32;
const OFF_TRANSPORT: usize = 36;
const OFF_UNDERRUNS: usize = 40;
const OFF_TIMEOUTS: usize = 44;
const OFF_CRASHES: usize = 48;
const OFF_LAST_RENDER_NS: usize = 56;

/// 实时块结果（无分配；异常也在正常返回值里）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealtimeBlock {
    /// 正常：本块已送出，输出来自上一块。
    Ok,
    /// 首块 / 上一块尚未完成 / 环满：本块输出静音（首块固定一块延迟）。
    Underrun,
    /// 子进程故障：崩溃 / 超时 / 插件处理失败。
    Fault(RealtimeFault),
}

/// 子进程故障类别（与共享内存里的故障码一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealtimeFault {
    /// 插件进程崩溃（异常退出 / `abort`）。
    Crashed,
    /// 插件处理超时，看门狗已 kill。
    TimedOut,
    /// 插件返回处理错误（进程仍在，但协议已置 FAULT）。
    WorkerError,
    /// 子进程协议错（未按共享内存协议完成块）。
    Protocol,
}

/// 一次实时故障的快照（诊断/回执用，非回调热路径）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RealtimeFaultReport {
    /// 故障类别。
    pub fault: RealtimeFault,
    /// 已发生的超时次数。
    pub timeouts: u64,
    /// 已发生的崩溃次数。
    pub crashes: u64,
    /// 已发生的欠载次数。
    pub underruns: u64,
}

/// 延迟报告：插件自报 + 传输（一块）延迟。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RealtimeLatency {
    /// 插件自报的处理延迟（`getLatencySamples`，采样点）。
    pub plugin_samples: u32,
    /// 隔离通道固定一块传输延迟（采样点）。
    pub transport_samples: u32,
    /// PDC 应补偿的总延迟（采样点）。
    pub total_samples: u32,
}

/// 回调外读的计数器（诊断/回执用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RealtimeCounters {
    /// 欠载/环满次数。
    pub underruns: u64,
    /// 超时次数。
    pub timeouts: u64,
    /// 崩溃次数。
    pub crashes: u64,
}

/// 共享内存映射的拥有者；clone 只共享同一片映射与生命周期。
struct Mapping {
    ptr: *mut u8,
    #[cfg(unix)]
    bytes: usize,
    #[cfg(windows)]
    map_handle: *mut std::ffi::c_void,
    #[cfg(windows)]
    file_handle: *mut std::ffi::c_void,
    path: PathBuf,
    remove_on_drop: bool,
}

// SAFETY: 映射指针对父子进程共享；本结构体不提供安全的裸内存访问，
// 所有访问都经原子/固定协议切片，且写者分区（父写 in/请求、子写 out/完成）。
unsafe impl Send for Mapping {}
// SAFETY: 同上；共享内存原子协议保证同一槽同一时刻只有一个写者。
unsafe impl Sync for Mapping {}

impl Drop for Mapping {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // SAFETY: ptr/bytes 来自本结构体成功 mmap 的同一段，且只 munmap 一次。
            unsafe {
                munmap(self.ptr.cast::<std::ffi::c_void>(), self.bytes);
            }
        }
        #[cfg(windows)]
        {
            // SAFETY: ptr/map_handle/file_handle come from this struct's successful
            // MapViewOfFile / CreateFileMappingW / CreateFileW calls and are closed once.
            unsafe {
                UnmapViewOfFile(self.ptr.cast::<std::ffi::c_void>());
                if !self.map_handle.is_null() {
                    CloseHandle(self.map_handle);
                }
                if !self.file_handle.is_null() {
                    CloseHandle(self.file_handle);
                }
            }
        }
        if self.remove_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// 固定槽位实时共享内存环。
#[derive(Clone)]
pub struct SharedRealtime {
    map: Arc<Mapping>,
    frames: usize,
    slots: usize,
    slot_bytes: usize,
}

#[cfg(unix)]
unsafe extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        len: usize,
        prot: std::ffi::c_int,
        flags: std::ffi::c_int,
        fd: std::ffi::c_int,
        offset: i64,
    ) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> std::ffi::c_int;
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *const std::ffi::c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn CreateFileMappingW(
        file: *mut std::ffi::c_void,
        attributes: *const std::ffi::c_void,
        protect: u32,
        max_size_high: u32,
        max_size_low: u32,
        name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn MapViewOfFile(
        map: *mut std::ffi::c_void,
        access: u32,
        offset_high: u32,
        offset_low: u32,
        bytes: usize,
    ) -> *mut std::ffi::c_void;
    fn UnmapViewOfFile(base: *const std::ffi::c_void) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    fn GetLastError() -> u32;
}

#[cfg(windows)]
fn map_file_windows(
    path: &Path,
    bytes: usize,
) -> Result<(*mut u8, *mut std::ffi::c_void, *mut std::ffi::c_void), HostError> {
    use std::os::windows::ffi::OsStrExt as _;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_WRITE: u32 = 0x0002;
    const FILE_MAP_READ: u32 = 0x0004;
    const INVALID_HANDLE_VALUE: *mut std::ffi::c_void =
        std::ptr::without_provenance_mut::<std::ffi::c_void>(usize::MAX);

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: wide is NUL-terminated UTF-16; OPEN_EXISTING opens the validated ring file.
    let file_handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    if file_handle.is_null() || file_handle == INVALID_HANDLE_VALUE {
        // SAFETY: reads thread-local Win32 error code.
        let code = unsafe { GetLastError() };
        return Err(HostError::IsolationUnavailable(format!(
            "打开实时共享内存文件失败（Win32 错误 {code}）"
        )));
    }
    #[allow(clippy::cast_possible_truncation)]
    let max_high = ((bytes as u64) >> 32) as u32;
    #[allow(clippy::cast_possible_truncation)]
    let max_low = bytes as u32;
    // SAFETY: file_handle is a valid open file handle; bytes matches validated file size.
    let map_handle = unsafe {
        CreateFileMappingW(
            file_handle,
            std::ptr::null(),
            PAGE_READWRITE,
            max_high,
            max_low,
            std::ptr::null(),
        )
    };
    if map_handle.is_null() {
        // SAFETY: reads error code and closes the file handle created above.
        let code = unsafe {
            let c = GetLastError();
            CloseHandle(file_handle);
            c
        };
        return Err(HostError::IsolationUnavailable(format!(
            "创建实时共享内存映射失败（Win32 错误 {code}）"
        )));
    }
    // SAFETY: map_handle is valid and bytes <= mapped section size.
    let ptr = unsafe { MapViewOfFile(map_handle, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, bytes) };
    if ptr.is_null() {
        // SAFETY: reads error code and cleans up handles created above.
        let code = unsafe {
            let c = GetLastError();
            CloseHandle(map_handle);
            CloseHandle(file_handle);
            c
        };
        return Err(HostError::IsolationUnavailable(format!(
            "映射实时共享内存视图失败（Win32 错误 {code}）"
        )));
    }
    Ok((ptr.cast::<u8>(), map_handle, file_handle))
}

#[cfg(not(any(unix, windows)))]
fn map_file(_path: &Path, _bytes: usize) -> Result<*mut u8, HostError> {
    Err(HostError::IsolationUnavailable(
        "实时插件宿主当前只在 Unix/Windows 落地".to_owned(),
    ))
}

#[cfg(unix)]
fn map_file(path: &Path, bytes: usize) -> Result<*mut u8, HostError> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| HostError::IsolationUnavailable(format!("打开实时共享内存失败: {e}")))?;
    let fd = file.as_raw_fd();
    const PROT_READ: std::ffi::c_int = 1;
    const PROT_WRITE: std::ffi::c_int = 2;
    const MAP_SHARED: std::ffi::c_int = 1;
    // SAFETY: fd 有效、bytes 已校验、MAP_SHARED 读写；失败立即返回，不保留半截映射。
    let ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            bytes,
            PROT_READ | PROT_WRITE,
            MAP_SHARED,
            fd,
            0,
        )
    };
    if ptr.is_null() || ptr as isize == -1 {
        return Err(HostError::IsolationUnavailable(
            "mmap 实时共享内存失败".to_owned(),
        ));
    }
    let _ = file.set_len(bytes as u64);
    Ok(ptr.cast::<u8>())
}

impl SharedRealtime {
    /// 父进程新建一片实时环。
    pub fn create(frames: usize, slots: usize) -> Result<Self, HostError> {
        validate_shape(frames, slots)?;
        let slot_bytes = SLOT_HEADER_BYTES
            .checked_add(frames.saturating_mul(16))
            .ok_or_else(|| HostError::IsolationUnavailable("实时槽长度溢出".to_owned()))?;
        let bytes = HEADER_BYTES
            .checked_add(slot_bytes.saturating_mul(slots))
            .ok_or_else(|| HostError::IsolationUnavailable("实时环长度溢出".to_owned()))?;
        std::fs::create_dir_all(shm_dir())
            .map_err(|e| HostError::IsolationUnavailable(format!("建实时共享内存目录失败: {e}")))?;
        let path = shm_path(frames, slots);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options
            .open(&path)
            .map_err(|e| HostError::IsolationUnavailable(format!("建实时共享内存失败: {e}")))?;
        file.set_len(bytes as u64)
            .map_err(|e| HostError::IsolationUnavailable(format!("实时 shm set_len 失败: {e}")))?;
        drop(file);
        #[cfg(unix)]
        let (ptr, mapping) = {
            let ptr = map_file(&path, bytes)?;
            (
                ptr,
                Mapping {
                    ptr,
                    bytes,
                    path,
                    remove_on_drop: true,
                },
            )
        };
        #[cfg(windows)]
        let (ptr, mapping) = {
            let (ptr, map_handle, file_handle) = map_file_windows(&path, bytes)?;
            (
                ptr,
                Mapping {
                    ptr,
                    map_handle,
                    file_handle,
                    path,
                    remove_on_drop: true,
                },
            )
        };
        #[cfg(not(any(unix, windows)))]
        let (ptr, mapping) = {
            let ptr = map_file(&path, bytes)?;
            (
                ptr,
                Mapping {
                    ptr,
                    path,
                    remove_on_drop: true,
                },
            )
        };
        // SAFETY: 刚新建并映射的整段可写；清零后再发布 magic。
        unsafe {
            std::ptr::write_bytes(ptr, 0, bytes);
        }
        let shm = Self {
            map: Arc::new(mapping),
            frames,
            slots,
            slot_bytes,
        };
        shm.atomic_u32(OFF_MAGIC).store(MAGIC, Ordering::Release);
        Ok(shm)
    }

    /// 子进程按父进程给的名字打开同一片环。
    pub fn open(name: &str, frames: usize, slots: usize) -> Result<Self, HostError> {
        validate_shape(frames, slots)?;
        let path = shm_dir().join(name);
        let bytes = realtime_bytes(frames, slots)?;
        let metadata = std::fs::metadata(&path)
            .map_err(|e| HostError::IsolationUnavailable(format!("子进程找不到实时 shm: {e}")))?;
        if metadata.len() != bytes as u64 {
            return Err(HostError::IsolationUnavailable(format!(
                "实时 shm 长度不一致：父进程 {bytes}，实际 {}",
                metadata.len()
            )));
        }
        #[cfg(unix)]
        let mapping = {
            let ptr = map_file(&path, bytes)?;
            Mapping {
                ptr,
                bytes,
                path,
                remove_on_drop: false,
            }
        };
        #[cfg(windows)]
        let mapping = {
            let (ptr, map_handle, file_handle) = map_file_windows(&path, bytes)?;
            Mapping {
                ptr,
                map_handle,
                file_handle,
                path,
                remove_on_drop: false,
            }
        };
        #[cfg(not(any(unix, windows)))]
        let mapping = {
            let ptr = map_file(&path, bytes)?;
            Mapping {
                ptr,
                path,
                remove_on_drop: false,
            }
        };
        let shm = Self {
            map: Arc::new(mapping),
            frames,
            slots,
            slot_bytes: SLOT_HEADER_BYTES + frames * 16,
        };
        if shm.atomic_u32(OFF_MAGIC).load(Ordering::Acquire) != MAGIC {
            return Err(HostError::IsolationUnavailable(
                "实时 shm magic 不匹配（不是本协议的内存）".to_owned(),
            ));
        }
        Ok(shm)
    }

    fn atomic_u32(&self, off: usize) -> &AtomicU32 {
        // SAFETY: off 均按 4 字节对齐且落在 HEADER_BYTES 内；映射在本结构体存活期间有效。
        unsafe { &*(self.map.ptr.add(off).cast::<AtomicU32>()) }
    }

    fn atomic_u64(&self, off: usize) -> &AtomicU64 {
        // SAFETY: off 均按 8 字节对齐且落在 HEADER_BYTES 内；映射在本结构体存活期间有效。
        unsafe { &*(self.map.ptr.add(off).cast::<AtomicU64>()) }
    }

    fn slot_base(&self, slot: usize) -> *mut u8 {
        debug_assert!(slot < self.slots);
        // SAFETY: slot < slots，偏移在映射长度内；指针本身不解引用。
        unsafe { self.map.ptr.add(HEADER_BYTES + slot * self.slot_bytes) }
    }

    fn slot_atomic(&self, slot: usize, off: usize) -> &AtomicU32 {
        // SAFETY: 槽头前 8 字节内 4 字节对齐。
        unsafe { &*(self.slot_base(slot).add(off).cast::<AtomicU32>()) }
    }

    fn slot_state(&self, slot: usize) -> u32 {
        self.slot_atomic(slot, 0).load(Ordering::Acquire)
    }

    fn set_slot_state(&self, slot: usize, state: u32) {
        self.slot_atomic(slot, 0).store(state, Ordering::Release);
    }

    fn slot_frames(&self, slot: usize) -> usize {
        (self.slot_atomic(slot, 4).load(Ordering::Acquire) as usize).min(self.frames)
    }

    fn set_slot_frames(&self, slot: usize, frames: usize) {
        self.slot_atomic(slot, 4)
            .store(frames as u32, Ordering::Release);
    }

    fn slot_planes(&self, slot: usize) -> (*mut f32, *mut f32, *mut f32, *mut f32) {
        // SAFETY: 槽内四片各 frames 个 f32，偏移在 slot_bytes 内；仅返回指针。
        unsafe {
            let data = self.slot_base(slot).add(SLOT_HEADER_BYTES).cast::<f32>();
            (
                data,
                data.add(self.frames),
                data.add(2 * self.frames),
                data.add(3 * self.frames),
            )
        }
    }

    /// 子进程：拿一个已 FILLED 槽的四个可变片。
    #[allow(clippy::mut_from_ref)]
    /// # Safety
    /// Caller must uphold the documented invariants for this unsafe call.
    pub unsafe fn filled_planes(
        &self,
        slot: usize,
        frames: usize,
    ) -> (&[f32], &[f32], &mut [f32], &mut [f32]) {
        let (in_l, in_r, out_l, out_r) = self.slot_planes(slot);
        // SAFETY: 见函数安全契约；长度不超过槽容量。
        unsafe {
            (
                std::slice::from_raw_parts(in_l, frames),
                std::slice::from_raw_parts(in_r, frames),
                std::slice::from_raw_parts_mut(out_l, frames),
                std::slice::from_raw_parts_mut(out_r, frames),
            )
        }
    }

    /// 子进程：已写完输出后发布完成。
    pub fn publish_done(&self, slot: usize, seq: u64) {
        self.set_slot_state(slot, SLOT_DONE);
        self.atomic_u64(OFF_DONE).store(seq, Ordering::Release);
    }

    /// 子进程：置故障（看门狗/父进程随后只读原子）。
    pub fn publish_fault(&self, fault: RealtimeFault) {
        self.atomic_u32(OFF_FAULT)
            .store(fault_code(fault), Ordering::Release);
        self.atomic_u32(OFF_STATE)
            .store(STATE_FAULT, Ordering::Release);
    }

    /// 子进程：登记本块插件执行耗时（纳秒，诊断用）。
    pub fn publish_render_ns(&self, ns: u64) {
        self.atomic_u64(OFF_LAST_RENDER_NS)
            .store(ns, Ordering::Relaxed);
    }

    /// 子进程：读状态 / 关闭旗标。
    pub fn running(&self) -> bool {
        self.atomic_u32(OFF_STATE).load(Ordering::Acquire) == STATE_RUNNING
    }

    /// 子进程：是否收到关闭。
    pub fn shutdown(&self) -> bool {
        self.atomic_u32(OFF_STATE).load(Ordering::Acquire) == STATE_SHUTDOWN
    }

    /// 子进程：当前请求序号。
    pub fn request_seq(&self) -> u64 {
        self.atomic_u64(OFF_REQUEST).load(Ordering::Acquire)
    }

    /// 子进程：已发布完成序号。
    pub fn done_seq(&self) -> u64 {
        self.atomic_u64(OFF_DONE).load(Ordering::Acquire)
    }

    /// 槽位状态（子进程轮询用；无锁）。
    pub fn slot_is_filled(&self, slot: usize) -> bool {
        self.slot_state(slot) == SLOT_FILLED
    }

    /// 帧容量。
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// 槽数。
    pub fn slots(&self) -> usize {
        self.slots
    }

    /// 共享内存名字（父进程传给子进程）。
    pub fn name(&self) -> &str {
        self.map
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    }

    /// 父进程：插件自报延迟（子进程 ACT 后写入）。
    pub fn plugin_latency(&self) -> u32 {
        self.atomic_u32(OFF_PLUGIN_LATENCY).load(Ordering::Acquire)
    }

    /// 父进程/子进程：设置传输块帧数（用于延迟报告）。
    pub fn set_transport_frames(&self, frames: u32) {
        self.atomic_u32(OFF_TRANSPORT)
            .store(frames, Ordering::Release);
    }

    /// 父进程：当前故障码（无故障返回 `None`）。
    pub fn fault(&self) -> Option<RealtimeFault> {
        if self.atomic_u32(OFF_STATE).load(Ordering::Acquire) != STATE_FAULT {
            return None;
        }
        fault_from_code(self.atomic_u32(OFF_FAULT).load(Ordering::Acquire))
    }

    /// 父进程：计数器快照。
    pub fn counters(&self) -> RealtimeCounters {
        RealtimeCounters {
            underruns: u64::from(self.atomic_u32(OFF_UNDERRUNS).load(Ordering::Relaxed)),
            timeouts: u64::from(self.atomic_u32(OFF_TIMEOUTS).load(Ordering::Relaxed)),
            crashes: u64::from(self.atomic_u32(OFF_CRASHES).load(Ordering::Relaxed)),
        }
    }

    fn note_underrun(&self) {
        self.atomic_u32(OFF_UNDERRUNS)
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Parent thread: enqueue a live parameter update into the lock-free SPSC
    /// ring in shared memory. Returns `false` if the ring is full or value is non-finite.
    pub fn push_param_update(&self, param_id: u32, normalized: f64) -> bool {
        if !normalized.is_finite() {
            return false;
        }
        let head = self.atomic_u32(OFF_PARAM_HEAD).load(Ordering::Relaxed);
        let tail = self.atomic_u32(OFF_PARAM_TAIL).load(Ordering::Acquire);
        if head.wrapping_sub(tail) >= PARAM_RING_CAPACITY as u32 {
            return false;
        }
        let idx = (head as usize) % PARAM_RING_CAPACITY;
        let slot_off = OFF_PARAM_RING + idx * PARAM_SLOT_BYTES;
        // SAFETY: `slot_off` is 16-byte aligned and strictly inside `HEADER_BYTES`
        // (`OFF_PARAM_RING + 64 * 16 == HEADER_BYTES`). Single-producer parent
        // owns `head` slot until `head` is published with Release below.
        unsafe {
            let base = self.map.ptr.add(slot_off);
            std::ptr::write(base.cast::<u32>(), param_id);
            std::ptr::write(base.add(4).cast::<u32>(), 0);
            std::ptr::write(
                base.add(8).cast::<u64>(),
                normalized.clamp(0.0, 1.0).to_bits(),
            );
        }
        self.atomic_u32(OFF_PARAM_HEAD)
            .store(head.wrapping_add(1), Ordering::Release);
        true
    }

    /// Child worker thread: pop one queued live parameter update if available.
    pub fn pop_param_update(&self) -> Option<(u32, f64)> {
        let tail = self.atomic_u32(OFF_PARAM_TAIL).load(Ordering::Relaxed);
        let head = self.atomic_u32(OFF_PARAM_HEAD).load(Ordering::Acquire);
        if tail == head {
            return None;
        }
        let idx = (tail as usize) % PARAM_RING_CAPACITY;
        let slot_off = OFF_PARAM_RING + idx * PARAM_SLOT_BYTES;
        // SAFETY: `slot_off` is 16-byte aligned inside `HEADER_BYTES`. Parent
        // published this slot with Release before advancing `head`.
        let (param_id, bits) = unsafe {
            let base = self.map.ptr.add(slot_off);
            (
                std::ptr::read(base.cast::<u32>()),
                std::ptr::read(base.add(8).cast::<u64>()),
            )
        };
        self.atomic_u32(OFF_PARAM_TAIL)
            .store(tail.wrapping_add(1), Ordering::Release);
        let val = f64::from_bits(bits);
        val.is_finite().then_some((param_id, val))
    }
}

fn shm_dir() -> PathBuf {
    std::env::temp_dir().join("yeban-realtime-plugin")
}

fn shm_path(frames: usize, slots: usize) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    shm_dir().join(format!(
        "yeban-rt-{}-{}-{}-{}",
        std::process::id(),
        frames,
        slots,
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn validate_shape(frames: usize, slots: usize) -> Result<(), HostError> {
    if frames == 0 || frames > MAX_FRAMES {
        return Err(HostError::IsolationUnavailable(format!(
            "实时块帧数越界: {frames}"
        )));
    }
    if !(2..=16).contains(&slots) {
        return Err(HostError::IsolationUnavailable(format!(
            "实时环槽数越界: {slots}（要求 2..=16）"
        )));
    }
    Ok(())
}

fn realtime_bytes(frames: usize, slots: usize) -> Result<usize, HostError> {
    validate_shape(frames, slots)?;
    let slot = SLOT_HEADER_BYTES
        .checked_add(frames.saturating_mul(16))
        .ok_or_else(|| HostError::IsolationUnavailable("实时槽长度溢出".to_owned()))?;
    HEADER_BYTES
        .checked_add(slot.saturating_mul(slots))
        .ok_or_else(|| HostError::IsolationUnavailable("实时环长度溢出".to_owned()))
}

const fn fault_code(fault: RealtimeFault) -> u32 {
    match fault {
        RealtimeFault::Crashed => FAULT_CRASH,
        RealtimeFault::TimedOut => FAULT_TIMEOUT,
        RealtimeFault::WorkerError => FAULT_WORKER,
        RealtimeFault::Protocol => FAULT_PROTOCOL,
    }
}

const fn fault_from_code(code: u32) -> Option<RealtimeFault> {
    match code {
        FAULT_NONE => None,
        FAULT_CRASH => Some(RealtimeFault::Crashed),
        FAULT_TIMEOUT => Some(RealtimeFault::TimedOut),
        FAULT_WORKER => Some(RealtimeFault::WorkerError),
        FAULT_PROTOCOL => Some(RealtimeFault::Protocol),
        _ => Some(RealtimeFault::Protocol),
    }
}

fn rt_timeout() -> Duration {
    std::env::var(RT_TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_TIMEOUT)
}

/// 实时隔离宿主：父进程只持有共享内存 + 控制通道，音频回调不碰子进程句柄。
pub struct RealtimeHost {
    shm: SharedRealtime,
    name: String,
    active: bool,
    sample_rate: f64,
    _stdin: Arc<Mutex<Option<ChildStdin>>>,
    watchdog: Option<std::thread::JoinHandle<()>>,
    child_gone: Arc<AtomicBool>,
    /// 父进程已取回的最后完成序号（回调内只读写本原子）。
    consumed: AtomicU64,
}

impl RealtimeHost {
    /// 启动一个真实 VST3 的实时隔离子进程。
    pub fn spawn(
        path: &str,
        class: Option<&str>,
        kind: PluginKind,
        frames: usize,
        slots: usize,
    ) -> Result<Self, HostError> {
        Self::spawn_command(
            ProbeMode::Plugin { path, class, kind },
            frames,
            slots,
            None,
            48_000.0,
        )
    }

    /// 启动真实 VST3，并在子进程 `LOAD` 后、`ACT` 前恢复工程里保存的插件状态。
    pub fn spawn_with_state(
        path: &str,
        class: Option<&str>,
        kind: PluginKind,
        frames: usize,
        slots: usize,
        state: Option<&PluginState>,
    ) -> Result<Self, HostError> {
        Self::spawn_command(
            ProbeMode::Plugin { path, class, kind },
            frames,
            slots,
            state,
            48_000.0,
        )
    }

    /// 启动真实插件并按工程实际采样率 `ACT`（支持 44.1 / 48 / 96 kHz 等）。
    pub fn spawn_with_state_and_rate(
        path: &str,
        class: Option<&str>,
        kind: PluginKind,
        frames: usize,
        slots: usize,
        state: Option<&PluginState>,
        sample_rate: f64,
    ) -> Result<Self, HostError> {
        Self::spawn_command(
            ProbeMode::Plugin { path, class, kind },
            frames,
            slots,
            state,
            sample_rate,
        )
    }

    /// 启动一个**测试/诊断**桩子进程（真进程、真 shm、真看门狗，不加载 VST3）。
    pub fn spawn_stub(scenario: &str, frames: usize, slots: usize) -> Result<Self, HostError> {
        if !matches!(scenario, "gain" | "latency" | "crash" | "sleep") {
            return Err(HostError::IsolationUnavailable(format!(
                "未知实时桩场景 `{scenario}`（只支持 gain/latency/crash/sleep）"
            )));
        }
        Self::spawn_command(ProbeMode::Stub { scenario }, frames, slots, None, 48_000.0)
    }

    fn spawn_command(
        mode: ProbeMode<'_>,
        frames: usize,
        slots: usize,
        state: Option<&PluginState>,
        sample_rate: f64,
    ) -> Result<Self, HostError> {
        #[cfg(not(any(unix, windows)))]
        {
            match mode {
                ProbeMode::Plugin { path, class, kind } => {
                    let _ = (path, class, kind, frames, slots, state, sample_rate);
                }
                ProbeMode::Stub { scenario } => {
                    let _ = (scenario, frames, slots, state, sample_rate);
                }
            }
            return Err(HostError::IsolationUnavailable(
                "实时插件宿主当前只在 Unix/Windows 落地；⛔ 不回退进程内".to_owned(),
            ));
        }
        #[cfg(any(unix, windows))]
        {
            let shm = SharedRealtime::create(frames, slots)?;
            let probe = crate::probe::isolation_probe_path()?;
            let mut command = Command::new(probe);
            match mode {
                ProbeMode::Plugin { path, class, kind } => {
                    command
                        .arg("rt")
                        .arg(match kind {
                            PluginKind::Instrument => "i",
                            PluginKind::Effect => "e",
                            PluginKind::Unknown => "u",
                        })
                        .arg(path)
                        .arg(class.unwrap_or(""))
                        .arg(shm.name())
                        .arg(frames.to_string())
                        .arg(slots.to_string());
                }
                ProbeMode::Stub { scenario } => {
                    command
                        .arg("rtstub")
                        .arg(scenario)
                        .arg(shm.name())
                        .arg(frames.to_string())
                        .arg(slots.to_string());
                    if scenario == "crash" {
                        command.env("YEBAN_RT_TEST_CRASH", "1");
                    } else if scenario == "sleep" {
                        command.env("YEBAN_RT_TEST_SLEEP_MS", "1000");
                    }
                }
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|e| HostError::IsolationUnavailable(format!("启动实时子进程失败: {e}")))?;
            let stdin = child.stdin.take().expect("piped stdin");
            let stdout = child.stdout.take().expect("piped stdout");
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    match line {
                        Ok(line) => {
                            if tx.send(line).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
            let mut stdin = stdin;
            let load = handshake(&mut child, &mut stdin, &rx, "LOAD")?;
            if load != "OK" {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HostError::IsolationChildFailed(format!(
                    "实时子进程 LOAD 失败: {load}"
                )));
            }
            if let Some(state) = state {
                let restore = handshake(
                    &mut child,
                    &mut stdin,
                    &rx,
                    &format!("RESTORE\t{}", hex_ascii(&state.encode())),
                )?;
                if restore != "OK" {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(HostError::IsolationChildFailed(format!(
                        "实时子进程 RESTORE 失败: {restore}"
                    )));
                }
            }
            let activate = handshake(
                &mut child,
                &mut stdin,
                &rx,
                &format!("ACT\t{sample_rate}\t{frames}"),
            )?;
            if activate != "OK" {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HostError::IsolationChildFailed(format!(
                    "实时子进程 ACT 失败: {activate}"
                )));
            }
            let latency = handshake(&mut child, &mut stdin, &rx, "LAT")?
                .parse::<u32>()
                .unwrap_or(0);
            shm.atomic_u32(OFF_PLUGIN_LATENCY)
                .store(latency, Ordering::Release);
            shm.set_transport_frames(frames as u32);
            let begin = handshake(&mut child, &mut stdin, &rx, "RTBEGIN")?;
            if begin != "OK" {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HostError::IsolationChildFailed(format!(
                    "实时子进程 RTBEGIN 失败: {begin}"
                )));
            }
            shm.atomic_u32(OFF_STATE)
                .store(STATE_RUNNING, Ordering::Release);
            let child_gone = Arc::new(AtomicBool::new(false));
            let watchdog = spawn_watchdog(child, shm.clone(), child_gone.clone());
            Ok(Self {
                shm,
                name: match mode {
                    ProbeMode::Plugin { class, path, .. } => {
                        class.filter(|s| !s.is_empty()).unwrap_or(path).to_owned()
                    }
                    ProbeMode::Stub { scenario } => format!("stub:rt-{scenario}"),
                },
                active: true,
                sample_rate,
                _stdin: Arc::new(Mutex::new(Some(stdin))),
                watchdog: Some(watchdog),
                child_gone,
                consumed: AtomicU64::new(0),
            })
        }
    }

    /// 回调外：确认激活参数。⛔ 不重建子进程，也不改采样率。
    pub fn activate(&mut self, sample_rate: f64, max_block: usize) -> Result<(), HostError> {
        if (sample_rate - self.sample_rate).abs() > f64::EPSILON {
            return Err(HostError::IsolationUnavailable(format!(
                "实时宿主采样率已在 spawn 固定为 {} Hz，拒绝改成 {sample_rate}（需重建实例）",
                self.sample_rate
            )));
        }
        if max_block != self.shm.frames() {
            return Err(HostError::IsolationUnavailable(format!(
                "实时宿主块上限已在 spawn 固定为 {}，拒绝改成 {max_block}（需重建实例）",
                self.shm.frames()
            )));
        }
        if self.child_gone.load(Ordering::Acquire) || self.shm.fault().is_some() {
            return Err(HostError::IsolationChildFailed(
                "实时子进程已故障，不能重新激活（需重建实例）".to_owned(),
            ));
        }
        self.active = true;
        Ok(())
    }

    /// 是否已激活。
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 显示名。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Lock-free live parameter update sent to the isolated worker subprocess.
    /// Zero allocations, zero mutexes; drained before the next `process_audio`.
    pub fn set_parameter(&self, param_id: u32, normalized: f64) -> bool {
        self.shm.push_param_update(param_id, normalized)
    }

    /// Clone the shared-memory handle so the control thread can push live
    /// parameter updates lock-free without touching the audio callback.
    #[must_use]
    pub fn shared(&self) -> SharedRealtime {
        self.shm.clone()
    }

    /// ⭐ 实时音频回调入口：**不分配、不加锁、不做 I/O、不等待**。
    pub fn process_audio(
        &self,
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> RealtimeBlock {
        let frames = in_l.len();
        if frames == 0
            || in_l.len() != in_r.len()
            || out_l.len() != frames
            || out_r.len() != frames
            || frames > self.shm.frames()
        {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return RealtimeBlock::Fault(RealtimeFault::Protocol);
        }
        if let Some(fault) = self.shm.fault() {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return RealtimeBlock::Fault(fault);
        }
        if self.shm.atomic_u32(OFF_STATE).load(Ordering::Acquire) != STATE_RUNNING {
            out_l.fill(0.0);
            out_r.fill(0.0);
            return RealtimeBlock::Fault(RealtimeFault::Protocol);
        }
        let done = self.shm.atomic_u64(OFF_DONE).load(Ordering::Acquire);
        let consumed = self.consumed.load(Ordering::Acquire);
        let mut produced = false;
        for seq in (consumed + 1)..=done {
            let slot = (seq as usize) % self.shm.slots;
            if self.shm.slot_state(slot) != SLOT_DONE {
                continue;
            }
            if seq == done {
                // SAFETY: 子进程已以 Release 发布 SLOT_DONE；父进程独占读该槽输出，
                // 随后置 FREE，子进程在 FREE 之前不会复用。
                unsafe {
                    let (_, _, dst_l, dst_r) = self.shm.slot_planes(slot);
                    std::ptr::copy_nonoverlapping(dst_l, out_l.as_mut_ptr(), frames);
                    std::ptr::copy_nonoverlapping(dst_r, out_r.as_mut_ptr(), frames);
                }
                produced = true;
            }
            self.shm.set_slot_state(slot, SLOT_FREE);
        }
        if done > consumed {
            self.consumed.store(done, Ordering::Release);
        }
        if !produced {
            out_l.fill(0.0);
            out_r.fill(0.0);
            self.shm.note_underrun();
        }
        let request = self.shm.atomic_u64(OFF_REQUEST).load(Ordering::Acquire);
        let seq = request + 1;
        let slot = (seq as usize) % self.shm.slots;
        if self.shm.slot_state(slot) != SLOT_FREE {
            out_l.fill(0.0);
            out_r.fill(0.0);
            self.shm.note_underrun();
            return RealtimeBlock::Underrun;
        }
        // SAFETY: 槽为 FREE，父进程独占写输入；写完把 FILLED 以 Release 发布。
        unsafe {
            let (src_l, src_r, _, _) = self.shm.slot_planes(slot);
            std::ptr::copy_nonoverlapping(in_l.as_ptr(), src_l, frames);
            std::ptr::copy_nonoverlapping(in_r.as_ptr(), src_r, frames);
        }
        self.shm.set_slot_frames(slot, frames);
        self.shm.set_slot_state(slot, SLOT_FILLED);
        self.shm
            .atomic_u64(OFF_REQUEST)
            .store(seq, Ordering::Release);
        if produced {
            RealtimeBlock::Ok
        } else {
            RealtimeBlock::Underrun
        }
    }

    /// 实时延迟报告（含插件自报 + 一块传输）；数值直接来自原子，不阻塞。
    pub fn latency(&self) -> RealtimeLatency {
        let plugin_samples = self.shm.plugin_latency();
        let transport_samples = self.shm.atomic_u32(OFF_TRANSPORT).load(Ordering::Acquire);
        RealtimeLatency {
            plugin_samples,
            transport_samples,
            total_samples: plugin_samples.saturating_add(transport_samples),
        }
    }

    /// 计数器快照（回调外诊断用）。
    pub fn counters(&self) -> RealtimeCounters {
        self.shm.counters()
    }

    /// 当前故障（无故障 `None`）。
    pub fn fault(&self) -> Option<RealtimeFault> {
        self.shm.fault()
    }

    /// 故障快照；无故障时 `None`。
    pub fn fault_report(&self) -> Option<RealtimeFaultReport> {
        let counters = self.counters();
        self.fault().map(|fault| RealtimeFaultReport {
            fault,
            timeouts: counters.timeouts,
            crashes: counters.crashes,
            underruns: counters.underruns,
        })
    }

    /// 子进程是否已退出（看门狗观察位；回调只读原子）。
    pub fn child_gone(&self) -> bool {
        self.child_gone.load(Ordering::Acquire)
    }
}

impl Drop for RealtimeHost {
    fn drop(&mut self) {
        self.shm
            .atomic_u32(OFF_STATE)
            .store(STATE_SHUTDOWN, Ordering::Release);
        if let Some(handle) = self.watchdog.take() {
            let _ = handle.join();
        }
    }
}

/// 十六进制编码（只给控制线程的 RESTORE 文本通道用；音频回调不调用）。
fn hex_ascii(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

enum ProbeMode<'a> {
    Plugin {
        path: &'a str,
        class: Option<&'a str>,
        kind: PluginKind,
    },
    Stub {
        scenario: &'a str,
    },
}

fn handshake(
    child: &mut Child,
    stdin: &mut ChildStdin,
    rx: &mpsc::Receiver<String>,
    line: &str,
) -> Result<String, HostError> {
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|e| HostError::IsolationChildFailed(format!("写实时握手命令失败: {e}")))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(reply) = rx.try_recv() {
            return Ok(reply);
        }
        if child
            .try_wait()
            .map_err(|e| HostError::IsolationChildFailed(format!("查询实时子进程失败: {e}")))?
            .is_some()
        {
            return Err(HostError::IsolationChildFailed(
                "实时子进程在握手前退出".to_owned(),
            ));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            return Err(HostError::IsolationChildFailed(
                "实时子进程握手超时（已 kill）".to_owned(),
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn spawn_watchdog(
    mut child: Child,
    shm: SharedRealtime,
    child_gone: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    let timeout = rt_timeout();
    std::thread::spawn(move || {
        let mut last_request = 0_u64;
        let mut last_change = Instant::now();
        loop {
            if shm.shutdown() {
                let _ = child.kill();
                let _ = child.wait();
                child_gone.store(true, Ordering::Release);
                return;
            }
            match child.try_wait() {
                Ok(Some(_status)) => {
                    shm.atomic_u32(OFF_CRASHES).fetch_add(1, Ordering::Relaxed);
                    shm.publish_fault(RealtimeFault::Crashed);
                    child_gone.store(true, Ordering::Release);
                    return;
                }
                Ok(None) => {}
                Err(_) => {
                    shm.publish_fault(RealtimeFault::Crashed);
                    child_gone.store(true, Ordering::Release);
                    return;
                }
            }
            let request = shm.atomic_u64(OFF_REQUEST).load(Ordering::Acquire);
            let done = shm.atomic_u64(OFF_DONE).load(Ordering::Acquire);
            if request != last_request {
                last_request = request;
                last_change = Instant::now();
            } else if request > done && last_change.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                shm.atomic_u32(OFF_TIMEOUTS).fetch_add(1, Ordering::Relaxed);
                shm.publish_fault(RealtimeFault::TimedOut);
                child_gone.store(true, Ordering::Release);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    })
}

/// 子进程实时执行循环（`yeban-plugin-probe rt/rtstub` 调用）。
pub fn run_realtime_worker(
    shm: &SharedRealtime,
    plugin: &mut dyn PluginInstance,
    max_frames: usize,
) -> ! {
    // Hoist env lookups once before the RT loop (eliminates global env lock + String alloc per block).
    let test_crash = std::env::var_os("YEBAN_RT_TEST_CRASH").is_some();
    let test_sleep_ms = std::env::var("YEBAN_RT_TEST_SLEEP_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok());
    let mut last = shm.done_seq();
    let mut idle_spins = 0u32;
    loop {
        if shm.shutdown() || shm.fault().is_some() {
            std::process::exit(0);
        }
        let request = shm.request_seq();
        if request == last {
            if idle_spins < 256 {
                std::hint::spin_loop();
                idle_spins += 1;
            } else {
                std::thread::sleep(Duration::from_micros(50));
            }
            continue;
        }
        idle_spins = 0;
        for seq in (last + 1)..=request {
            let slot = (seq as usize) % shm.slots();
            if !shm.slot_is_filled(slot) {
                shm.publish_fault(RealtimeFault::Protocol);
                std::process::exit(3);
            }
            let frames = shm.slot_frames(slot).min(max_frames).min(shm.frames());
            if test_crash {
                std::process::exit(134);
            }
            if let Some(ms) = test_sleep_ms {
                std::thread::sleep(Duration::from_millis(ms));
            }
            let started = Instant::now();
            while let Some((param_id, value)) = shm.pop_param_update() {
                let _ = plugin.set_parameter(param_id, value);
            }
            // SAFETY: 本槽已是 FILLED；子进程独占输出片，写完才发布 DONE。
            let result = unsafe {
                let (in_l, in_r, out_l, out_r) = shm.filled_planes(slot, frames);
                plugin.process_audio(&[], in_l, in_r, out_l, out_r)
            };
            shm.publish_render_ns(started.elapsed().as_nanos() as u64);
            match result {
                Ok(()) => shm.publish_done(slot, seq),
                Err(_) => {
                    shm.publish_fault(RealtimeFault::WorkerError);
                    std::process::exit(4);
                }
            }
        }
        last = request;
    }
}
