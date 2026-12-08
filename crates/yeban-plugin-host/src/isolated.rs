//! ⭐ T-FIX-1545（phase 2）：渲染期插件进程外隔离。
//!
//! `Host::load_isolated` / `load_effect_isolated` 返回一个 [`IsolatedInstance`]：
//! 真正的 VST3 实例活在子进程里，音频缓冲经共享内存交换，控制命令走 stdin/stdout
//! 文本协议；父进程的音频线程只做"写 shm → 发一行命令 → 带超时收一行响应 → 读 shm"。
//!
//! ## 不静默纪律
//! - 子进程崩溃 / 超时 ⇒ 看门狗 kill 并返回 [`HostError::IsolationChildFailed`]，
//!   ⛔ 不回退进程内虚表调用；
//! - 平台不支持 shm / 探针二进制缺失 ⇒ [`HostError::IsolationUnavailable`]，
//!   ⛔ 不静默降级。
//!
//! ## 协议（每行一条，`\t` 分隔；`%XX` 转义）
//! `LOAD <kind> <path> <class>` / `ACT <rate> <max>` / `DEACT` / `LAT` /
//! `PARAM` / `PVAL <id>` / `PSET <id> <v>` / `SAVE` / `RESTORE <hex>` /
//! `PROC <frames>` / `PAUDIO <frames>` / `QUIT`；响应 `OK…` / `E\t<msg>`。
//! `PARAM` 的 `OK` 载荷为 `<count>\t<id>,<step>,<flags>,<default>,<title>,<short>,<units>;…`
//! （字符串字段经 `%XX` 转义；条数不符或字段截断 ⇒ 父进程响亮失败）。
//! 音频 shm 布局固定为四片等长 f32：`in_l | in_r | out_l | out_r`。

use std::io::{BufRead, BufReader, Write as _};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::HostError;
use crate::probe::{PROBE_BIN_ENV, PROBE_BIN_NAME};
use crate::types::{MidiEvent, MidiEventKind, ParamInfo, PluginInstance, PluginKind, PluginState};

/// 单条命令的默认看门狗超时（离线渲染跨度大，给足但仍有限）。
pub const DEFAULT_ISOLATION_TIMEOUT: Duration = Duration::from_secs(5);
/// 超时覆盖环境变量名（毫秒）。
pub const ISOLATION_TIMEOUT_ENV: &str = "YEBAN_PLUGIN_ISOLATION_TIMEOUT_MS";

fn timeout() -> Duration {
    std::env::var(ISOLATION_TIMEOUT_ENV)
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_ISOLATION_TIMEOUT)
}

/// 探针二进制路径（与扫描期同一环境变量；未设置时取当前 exe 同目录）。
fn probe_path() -> Result<PathBuf, HostError> {
    if let Ok(path) = std::env::var(PROBE_BIN_ENV) {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Ok(p);
        }
        return Err(HostError::IsolationUnavailable(format!(
            "{PROBE_BIN_ENV} 指向的探针不存在: {}",
            p.display()
        )));
    }
    let exe = std::env::current_exe()
        .map_err(|e| HostError::IsolationUnavailable(format!("取当前 exe 路径失败: {e}")))?;
    // 安装场景：探针与当前 exe 同目录；测试场景：集成测试二进制在 target/debug/deps，
    // 探针在同级的 target/debug ⇒ 再向上一级找（⛔ 不是静默降级，仍是同一探针二进制）。
    let mut candidates = Vec::new();
    if let Some(parent) = exe.parent() {
        candidates.push(parent.join(PROBE_BIN_NAME));
        if let Some(grand) = parent.parent() {
            candidates.push(grand.join(PROBE_BIN_NAME));
        }
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return Ok(candidate.clone());
        }
    }
    Err(HostError::IsolationUnavailable(format!(
        "找不到进程外隔离探针 {}（请部署该二进制或设置 {PROBE_BIN_ENV}）",
        candidates
            .first()
            .map_or_else(|| "?".to_owned(), |p| p.display().to_string())
    )))
}

fn esc(s: &str) -> String {
    s.replace('%', "%25")
        .replace('\t', "%09")
        .replace(',', "%2C")
        .replace(';', "%3B")
        .replace('\n', "%0A")
        .replace('\r', "%0D")
}

fn unesc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '%' {
            let a = it.next();
            let b = it.next();
            if let (Some(a), Some(b)) = (a, b) {
                let hex: String = [a, b].iter().collect();
                if let Ok(v) = u8::from_str_radix(&hex, 16) {
                    out.push(v as char);
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}

/// 事件表的紧凑文本编码（协议无第三方依赖，不用 serde）：
/// `<offset>:<o|f|b>,<a>,<b>,<c>` 以 `;` 分隔；含义见 `decode_events`。
fn encode_events(events: &[MidiEvent]) -> String {
    let mut out = String::new();
    for (i, event) in events.iter().enumerate() {
        if i > 0 {
            out.push(';');
        }
        let payload = match event.kind {
            MidiEventKind::NoteOn {
                channel,
                pitch,
                velocity,
                note_id,
            } => {
                format!("o,{pitch},{velocity},{note_id},{channel}")
            }
            MidiEventKind::NoteOff {
                channel,
                pitch,
                velocity,
                note_id,
            } => {
                format!("f,{pitch},{velocity},{note_id},{channel}")
            }
            MidiEventKind::PitchBend { channel, value } => {
                format!("b,{value},{channel}")
            }
        };
        out.push_str(&format!("{}:{}", event.sample_offset, payload));
    }
    out
}

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn from_hex(s: &str) -> Result<Vec<u8>, HostError> {
    if !s.len().is_multiple_of(2) {
        return Err(HostError::IsolationChildFailed(
            "状态 hex 长度非偶数".to_owned(),
        ));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| HostError::IsolationChildFailed("状态 hex 含非法字符".to_owned()))
        })
        .collect()
}

// ── 共享内存（Unix：临时目录文件 + mmap(MAP_SHARED)；零新增依赖）────────────────
#[cfg(unix)]
mod shm {
    use super::*;
    use std::ffi::{c_int, c_void};
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;
    use std::ptr;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        fn munmap(addr: *mut c_void, len: usize) -> c_int;
    }

    const PROT_READ: c_int = 1;
    const PROT_WRITE: c_int = 2;
    const MAP_SHARED: c_int = 1;
    const MAP_FAILED: *mut c_void = usize::MAX as *mut c_void;

    /// 固定四片 f32 的共享缓冲：`in_l | in_r | out_l | out_r`。
    pub struct SharedAudio {
        name: String,
        ptr: *mut f32,
        bytes: usize,
        frames: usize,
    }

    // SAFETY: 共享内存只由父子双方按固定协议读写，长度来自 frames 且每片等长。
    // SAFETY: SharedAudio 的裸指针只指向本进程 mmap 的 MAP_SHARED 区；
    // 父子按"父写 in、子写 out、分帧不重叠"协议访问， Send/Sync 仅让代理跨线程传递。
    unsafe impl Send for SharedAudio {}
    // SAFETY: 同上；所有写入都经 &mut self 的 slice()/buffers()，共享只读路径不写。
    unsafe impl Sync for SharedAudio {}

    impl SharedAudio {
        fn shm_dir() -> PathBuf {
            std::env::temp_dir().join("yeban-plugin-shm")
        }

        /// 父进程：新建一片共享音频缓冲。
        pub fn create(frames: usize) -> Result<Self, HostError> {
            let bytes = super::shm_bytes(frames)?;
            let name = format!(
                "yeban-plugin-{}-{}",
                std::process::id(),
                super::NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let dir = Self::shm_dir();
            std::fs::create_dir_all(&dir)
                .map_err(|e| HostError::IsolationUnavailable(format!("建共享内存目录失败: {e}")))?;
            let root = dir.join(&name);
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&root)
                .map_err(|e| {
                    HostError::IsolationUnavailable(format!("创建共享内存 {name} 失败: {e}"))
                })?;
            use std::os::unix::io::AsRawFd;
            let fd = file.as_raw_fd();
            file.set_len(bytes as u64)
                .map_err(|e| HostError::IsolationUnavailable(format!("shm set_len 失败: {e}")))?;
            // SAFETY: fd 为本进程独占的新建文件，长度已设；PROT_READ|WRITE + MAP_SHARED。
            let ptr = unsafe {
                mmap(
                    ptr::null_mut(),
                    bytes,
                    PROT_READ | PROT_WRITE,
                    MAP_SHARED,
                    fd,
                    0,
                )
            };
            if ptr == MAP_FAILED {
                let _ = std::fs::remove_file(&root);
                return Err(HostError::IsolationUnavailable(
                    "mmap 共享音频缓冲失败".to_owned(),
                ));
            }
            Ok(Self {
                name,
                ptr: ptr as *mut f32,
                bytes,
                frames,
            })
        }

        /// 子进程：打开父进程已创建的同名共享缓冲。
        pub fn open(name: &str, frames: usize) -> Result<Self, HostError> {
            let root = Self::shm_dir().join(name);
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&root)
                .map_err(|e| {
                    HostError::IsolationUnavailable(format!("子进程打开共享内存 {name} 失败: {e}"))
                })?;
            use std::os::unix::io::AsRawFd;
            let fd = file.as_raw_fd();
            let bytes = super::shm_bytes(frames)?;
            // SAFETY: 父进程已 set_len；MAP_SHARED 读写，双方按协议不重叠写入。
            let ptr = unsafe {
                mmap(
                    ptr::null_mut(),
                    bytes,
                    PROT_READ | PROT_WRITE,
                    MAP_SHARED,
                    fd,
                    0,
                )
            };
            if ptr == MAP_FAILED {
                return Err(HostError::IsolationUnavailable(
                    "子进程 mmap 失败".to_owned(),
                ));
            }
            Ok(Self {
                name: name.to_owned(),
                ptr: ptr as *mut f32,
                bytes,
                frames,
            })
        }

        /// 四片缓冲的可变视图：`in_l / in_r / out_l / out_r`。
        pub fn buffers(&mut self) -> (&mut [f32], &mut [f32], &mut [f32], &mut [f32]) {
            let n = self.frames;
            // SAFETY: 四片互不重叠，长度均为 n，来自本结构体的 mmap 长度。
            unsafe {
                let base = self.ptr;
                (
                    std::slice::from_raw_parts_mut(base, n),
                    std::slice::from_raw_parts_mut(base.add(n), n),
                    std::slice::from_raw_parts_mut(base.add(2 * n), n),
                    std::slice::from_raw_parts_mut(base.add(3 * n), n),
                )
            }
        }

        pub(super) fn name(&self) -> &str {
            &self.name
        }

        pub(super) fn frames(&self) -> usize {
            self.frames
        }

        fn slice(&mut self, index: usize, frames: usize) -> &mut [f32] {
            // SAFETY: 调用点保证 index ∈ 0..4、frames <= self.frames，且父子按协议不重叠写入。
            unsafe {
                let start = self.ptr.add(index * self.frames);
                std::slice::from_raw_parts_mut(start, frames)
            }
        }

        pub(super) fn write_inputs(&mut self, l: &[f32], r: &[f32]) {
            self.slice(0, l.len()).copy_from_slice(l);
            self.slice(1, r.len()).copy_from_slice(r);
        }

        pub(super) fn read_outputs(&mut self, l: &mut [f32], r: &mut [f32]) {
            l.copy_from_slice(self.slice(2, l.len()));
            r.copy_from_slice(self.slice(3, r.len()));
        }
    }

    impl Drop for SharedAudio {
        fn drop(&mut self) {
            // SAFETY: ptr/bytes 来自本结构体创建时的成功 mmap。
            unsafe {
                munmap(self.ptr as *mut c_void, self.bytes);
            }
            let _ = std::fs::remove_file(Self::shm_dir().join(&self.name));
        }
    }
}

/// 共享音频缓冲的字节数：四片等长 f32（`in_l | in_r | out_l | out_r`）。
///
/// 帧数卡在 `1..=1<<20`（16 MiB 上限），越界**响亮拒绝**，⛔ 不静默取整。
fn shm_bytes(frames: usize) -> Result<usize, HostError> {
    if frames == 0 || frames > (1 << 20) {
        return Err(HostError::IsolationUnavailable(format!(
            "共享音频帧数越界: {frames}"
        )));
    }
    frames
        .checked_mul(16)
        .ok_or_else(|| HostError::IsolationUnavailable("shm 长度溢出".to_owned()))
}

// ── 共享内存（Windows：会话内命名节 + MapViewOfFile；零新增依赖）───────────────
//
// 与 Unix 版**同语义**：父进程 `create` 建一片具名节并映射，子进程按同名 `open`
// 映射同一片内存；布局仍是 `in_l | in_r | out_l | out_r` 四片等长 f32。
//
// 名字加 `Local\` 前缀 = 只在当前登录会话内可见（跨会话/服务看不到同名节），
// 再带父进程 pid 与自增序号 ⇒ 同一会话内多实例互不串。节不落盘，由分页文件托底
// （`CreateFileMappingW` 第一参数 `INVALID_HANDLE_VALUE`）。
//
// 任一 Win32 调用失败 ⇒ `HostError::IsolationUnavailable` 带 Win32 错误码，
// ⛔ 不回退进程内。
#[cfg(windows)]
mod shm {
    use super::*;
    use core::ffi::c_void;
    use core::ptr;

    /// `CreateFileMappingW` 的"不落盘、分页文件托底"句柄值（`(HANDLE)-1`）。
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    /// `PAGE_READWRITE`：节可读可写。
    const PAGE_READWRITE: u32 = 0x04;
    /// `FILE_MAP_WRITE`：映射视图可写。
    const FILE_MAP_WRITE: u32 = 0x0002;
    /// `FILE_MAP_READ`：映射视图可读。
    const FILE_MAP_READ: u32 = 0x0004;

    // kernel32 由 std 默认链接；这里只声明，不引第三方 crate。
    unsafe extern "system" {
        fn CreateFileMappingW(
            file: *mut c_void,
            attributes: *const c_void,
            protect: u32,
            max_size_high: u32,
            max_size_low: u32,
            name: *const u16,
        ) -> *mut c_void;
        fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn MapViewOfFile(
            map: *mut c_void,
            access: u32,
            offset_high: u32,
            offset_low: u32,
            bytes: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(base: *const c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    /// 具名节的 UTF-16 名字（`Local\<bare>`，0 结尾）。
    fn wide(bare: &str) -> Vec<u16> {
        let full = format!("Local\\{bare}");
        full.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 固定四片 f32 的共享缓冲：`in_l | in_r | out_l | out_r`。
    pub struct SharedAudio {
        name: String,
        /// 映射视图所在的节句柄（视图活着期间必须留着，`INVALID_HANDLE_VALUE` 除外）。
        map: *mut c_void,
        ptr: *mut f32,
        frames: usize,
    }

    // SAFETY: 裸指针只指向本进程 MapViewOfFile 的视图；父子按"父写 in、子写 out、
    // 分帧不重叠"协议访问，Send/Sync 只让代理跨线程传递。
    unsafe impl Send for SharedAudio {}
    // SAFETY: 同上；所有写入都经 &mut self 的 slice()/buffers()。
    unsafe impl Sync for SharedAudio {}

    impl SharedAudio {
        /// 父进程：新建一片共享音频节并映射。
        pub fn create(frames: usize) -> Result<Self, HostError> {
            let bytes = shm_bytes(frames)?;
            let name = format!(
                "yeban-plugin-{}-{}",
                std::process::id(),
                super::NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let name16 = wide(&name);
            // 高位 0：`shm_bytes` 已把 `bytes` 卡在 16 MiB 以内，不会跨 4 GiB。
            // SAFETY: 名字是有效 UTF-16 数组；`INVALID_HANDLE_VALUE` 让节不落盘。
            let map = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    ptr::null(),
                    PAGE_READWRITE,
                    0,
                    bytes as u32,
                    name16.as_ptr(),
                )
            };
            if map.is_null() {
                // SAFETY: 只读线程最后错误码。
                let code = unsafe { GetLastError() };
                return Err(HostError::IsolationUnavailable(format!(
                    "创建共享内存 {name} 失败（Win32 错误 {code}）"
                )));
            }
            // SAFETY: 节句柄有效，`bytes` 不超过节的最大尺寸。
            let ptr = unsafe { MapViewOfFile(map, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, bytes) };
            if ptr.is_null() {
                // SAFETY: 只读错误码；随后关闭刚建好的节句柄，不留半截状态。
                let code = unsafe { GetLastError() };
                // SAFETY: 关闭刚创建的节句柄，不留半截状态。
                unsafe {
                    CloseHandle(map);
                }
                return Err(HostError::IsolationUnavailable(format!(
                    "mmap 共享音频缓冲失败（Win32 错误 {code}）"
                )));
            }
            Ok(Self {
                name,
                map,
                ptr: ptr.cast::<f32>(),
                frames,
            })
        }

        /// 子进程：按父进程给的名字打开同一个节并映射。
        pub fn open(name: &str, frames: usize) -> Result<Self, HostError> {
            let bytes = shm_bytes(frames)?;
            let name16 = wide(name);
            // SAFETY: 名字是有效 UTF-16 数组，只读打开。
            let map =
                unsafe { OpenFileMappingW(FILE_MAP_WRITE | FILE_MAP_READ, 0, name16.as_ptr()) };
            if map.is_null() {
                // SAFETY: 只读线程最后错误码。
                let code = unsafe { GetLastError() };
                return Err(HostError::IsolationUnavailable(format!(
                    "子进程打开共享内存 {name} 失败（Win32 错误 {code}）"
                )));
            }
            // SAFETY: 节句柄有效，`bytes` 与父进程一致。
            let ptr = unsafe { MapViewOfFile(map, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, bytes) };
            if ptr.is_null() {
                // SAFETY: 只读错误码；随后关闭节句柄。
                let code = unsafe { GetLastError() };
                // SAFETY: 关闭刚创建的节句柄，不留半截状态。
                unsafe {
                    CloseHandle(map);
                }
                return Err(HostError::IsolationUnavailable(format!(
                    "子进程 mmap 失败（Win32 错误 {code}）"
                )));
            }
            Ok(Self {
                name: name.to_owned(),
                map,
                ptr: ptr.cast::<f32>(),
                frames,
            })
        }

        /// 四片缓冲的可变视图：`in_l / in_r / out_l / out_r`。
        pub fn buffers(&mut self) -> (&mut [f32], &mut [f32], &mut [f32], &mut [f32]) {
            let n = self.frames;
            // SAFETY: 四片互不重叠，长度均为 n，来自本结构体的映射长度。
            unsafe {
                let base = self.ptr;
                (
                    std::slice::from_raw_parts_mut(base, n),
                    std::slice::from_raw_parts_mut(base.add(n), n),
                    std::slice::from_raw_parts_mut(base.add(2 * n), n),
                    std::slice::from_raw_parts_mut(base.add(3 * n), n),
                )
            }
        }

        pub(super) fn name(&self) -> &str {
            &self.name
        }

        pub(super) fn frames(&self) -> usize {
            self.frames
        }

        fn slice(&mut self, index: usize, frames: usize) -> &mut [f32] {
            // SAFETY: 调用点保证 index ∈ 0..4、frames <= self.frames，且父子按协议不重叠写入。
            unsafe {
                let start = self.ptr.add(index * self.frames);
                std::slice::from_raw_parts_mut(start, frames)
            }
        }

        pub(super) fn write_inputs(&mut self, l: &[f32], r: &[f32]) {
            self.slice(0, l.len()).copy_from_slice(l);
            self.slice(1, r.len()).copy_from_slice(r);
        }

        pub(super) fn read_outputs(&mut self, l: &mut [f32], r: &mut [f32]) {
            l.copy_from_slice(self.slice(2, l.len()));
            r.copy_from_slice(self.slice(3, r.len()));
        }
    }

    impl Drop for SharedAudio {
        fn drop(&mut self) {
            // SAFETY: ptr 与 map 都来自本结构体创建/打开时的成功调用；
            // 先撤视图再关句柄，顺序与 Win32 文档一致。节由内核对最后一个句柄关闭回收。
            unsafe {
                UnmapViewOfFile(self.ptr.cast::<c_void>());
                CloseHandle(self.map);
            }
        }
    }
}

/// 平台没有共享内存后端时的响亮占位（既非 Unix 也非 Windows）。
#[cfg(not(any(unix, windows)))]
mod shm {
    use super::*;
    /// 平台未落地时的占位：创建/打开都**响亮失败**，⛔ 不回退进程内。
    pub struct SharedAudio;
    impl SharedAudio {
        /// 该平台没有共享内存后端。
        pub fn create(_frames: usize) -> Result<Self, HostError> {
            Err(HostError::IsolationUnavailable(
                super::ISOLATION_UNSUPPORTED_MESSAGE.to_owned(),
            ))
        }
        /// 该平台没有共享内存后端。
        pub fn open(_name: &str, _frames: usize) -> Result<Self, HostError> {
            Err(HostError::IsolationUnavailable(
                super::ISOLATION_UNSUPPORTED_MESSAGE.to_owned(),
            ))
        }
        /// 占位结构没有缓冲；创建已失败，这里只是不可达保护。
        pub fn buffers(&mut self) -> (&mut [f32], &mut [f32], &mut [f32], &mut [f32]) {
            panic!("不可达：该平台无法创建 SharedAudio")
        }
        pub(super) fn name(&self) -> &str {
            ""
        }
        pub(super) fn frames(&self) -> usize {
            0
        }
        pub(super) fn write_inputs(&mut self, _l: &[f32], _r: &[f32]) {}
        pub(super) fn read_outputs(&self, _l: &mut [f32], _r: &mut [f32]) {}
    }
}

pub use shm::SharedAudio;

/// 平台不支持隔离时的唯一错误原文（GUI 装载、导出、实例化三条路径共用）。
pub const ISOLATION_UNSUPPORTED_MESSAGE: &str =
    "当前平台未实现进程外隔离共享内存（仅 Unix / Windows 落地）；⛔ 不回退进程内";

/// 隔离能力预检：**GUI 装载与离线导出共用同一句错误**。
///
/// 平台未落地（既非 Unix 也非 Windows）或探针二进制定位不到 ⇒ 立刻返回
/// [`HostError::IsolationUnavailable`]，调用方在**登记成功之前**把它交回界面 /
/// 导出错误条；⛔ 不回退进程内。平台支持时只做静态检查（不建 shm），真正建节/
/// 映射失败仍由 [`IsolatedInstance::spawn`] 响亮上抛。
///
/// # Errors
///
/// 平台无共享内存后端，或 `YEBAN_PLUGIN_PROBE*` 指向的探针 / 同目录探针不存在。
pub fn isolation_preflight() -> Result<(), HostError> {
    #[cfg(any(unix, windows))]
    {
        probe_path().map(|_| ())
    }
    #[cfg(not(any(unix, windows)))]
    {
        Err(HostError::IsolationUnavailable(
            ISOLATION_UNSUPPORTED_MESSAGE.to_owned(),
        ))
    }
}

#[cfg(any(unix, windows))]
static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 进程外 VST3 实例：真插件活在子进程，本结构体只是协议代理。
pub struct IsolatedInstance {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: std::sync::Mutex<mpsc::Receiver<String>>,
    shm: SharedAudio,
    name: String,
    active: bool,
    /// 子进程最近一次 `LAT` 读回的延迟（采样点；未激活时为 0）。
    latency_samples: u32,
}

impl IsolatedInstance {
    /// 在子进程加载并验证激活一个乐器 / 效果器实例。
    pub fn spawn(path: &str, class: Option<&str>, kind: PluginKind) -> Result<Self, HostError> {
        let probe = probe_path()?;
        // 先给 shm 一个保守上限；实际块大小在 ACT 时由渲染源按需要重建（本切片固定 4096）。
        const MAX_FRAMES: usize = 4096;
        let shm = SharedAudio::create(MAX_FRAMES)?;
        let mut child = Command::new(probe)
            .arg("instance")
            .arg(match kind {
                PluginKind::Instrument => "i",
                PluginKind::Effect => "e",
                PluginKind::Unknown => "u",
            })
            .arg(path)
            .arg(class.unwrap_or(""))
            .arg(shm.name())
            .arg(MAX_FRAMES.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| HostError::IsolationUnavailable(format!("启动隔离子进程失败: {e}")))?;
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
        let display_name = class.unwrap_or(path).to_owned();
        let mut inst = Self {
            child,
            stdin: Some(stdin),
            rx: std::sync::Mutex::new(rx),
            shm,
            name: display_name,
            active: false,
            latency_samples: 0,
        };
        // LOAD 的验证激活在子进程内完成（且带看门狗）；失败 ⇒ 响亮上抛。
        let reply = inst.request(&format!("LOAD\t{}", esc(class.unwrap_or(""))))?;
        if reply != "OK" {
            return Err(HostError::IsolationChildFailed(format!(
                "子进程验证激活失败: {}",
                unesc(reply.strip_prefix("E\t").unwrap_or(&reply))
            )));
        }
        Ok(inst)
    }

    fn request(&mut self, line: &str) -> Result<String, HostError> {
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            HostError::IsolationChildFailed("隔离子进程通信通道已关闭".to_owned())
        })?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| HostError::IsolationChildFailed(format!("向隔离子进程写命令失败: {e}")))?;
        let deadline = Instant::now() + timeout();
        loop {
            let reply = self
                .rx
                .lock()
                .map_err(|_| HostError::IsolationChildFailed("响应通道锁被污染".to_owned()))?
                .try_recv();
            if let Ok(reply) = reply {
                return Ok(reply);
            }
            if self
                .child
                .try_wait()
                .map_err(|e| HostError::IsolationChildFailed(format!("查询子进程失败: {e}")))?
                .is_some()
            {
                return Err(HostError::IsolationChildFailed(
                    "隔离子进程在响应前退出（插件崩溃）".to_owned(),
                ));
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                return Err(HostError::IsolationChildFailed(format!(
                    "隔离子进程超时 {} 未响应（看门狗已 kill，未回退进程内）",
                    timeout().as_millis()
                )));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn expect_ok(&mut self, line: &str) -> Result<(), HostError> {
        let reply = self.request(line)?;
        if reply == "OK" {
            Ok(())
        } else {
            Err(HostError::IsolationChildFailed(unesc(
                reply.strip_prefix("E\t").unwrap_or(&reply),
            )))
        }
    }

    fn render_to_shm<F>(
        &mut self,
        frames: usize,
        cmd: &str,
        events: &[MidiEvent],
        fill: F,
    ) -> Result<(), HostError>
    where
        F: FnOnce(&mut [f32], &mut [f32]),
    {
        let (mut l, mut r) = {
            let n = self.shm.frames().min(frames);
            (vec![0.0f32; n], vec![0.0f32; n])
        };
        fill(&mut l, &mut r);
        self.shm.write_inputs(&l, &r);
        self.expect_ok(&format!("{cmd}\t{frames}\t{}", esc(&encode_events(events))))
    }
}

impl PluginInstance for IsolatedInstance {
    fn name(&self) -> &str {
        &self.name
    }

    fn is_active(&self) -> bool {
        self.active
    }

    fn activate(&mut self, sample_rate: f64, max_block: usize) -> Result<(), HostError> {
        self.expect_ok(&format!("ACT\t{sample_rate}\t{max_block}"))?;
        // 延迟只在激活后才有意义（`getLatencySamples` 契约）；每次激活都重读，
        // 采样率／块大小变化导致的新读数随后由调用方取走并重算 PDC。
        let reply = self.request("LAT")?;
        self.latency_samples = reply.trim().parse::<u32>().map_err(|_| {
            HostError::IsolationChildFailed(format!("隔离子进程 LAT 回读不是 u32: `{reply}`"))
        })?;
        self.active = true;
        Ok(())
    }

    fn deactivate(&mut self) {
        if self.active {
            let _ = self.expect_ok("DEACT");
            self.active = false;
        }
        // 未激活时延迟归零（与 `PluginInstance::latency_samples` 契约一致）。
        self.latency_samples = 0;
    }

    fn latency_samples(&self) -> u32 {
        self.latency_samples
    }

    fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError> {
        let reply = self.request("PARAM")?;
        decode_parameter_reply(&reply)
    }

    fn parameter_value(&mut self, id: u32) -> Option<f64> {
        let reply = self.request(&format!("PVAL\t{id}")).ok()?;
        reply.strip_prefix("OK\t")?.parse::<f64>().ok()
    }

    fn set_parameter(&mut self, id: u32, value: f64) -> Result<(), HostError> {
        self.expect_ok(&format!("PSET\t{id}\t{value}"))
    }

    fn save_state(&mut self) -> Result<PluginState, HostError> {
        let reply = self.request("SAVE")?;
        let hex = reply.strip_prefix("OK\t").ok_or_else(|| {
            HostError::IsolationChildFailed(unesc(reply.strip_prefix("E\t").unwrap_or(&reply)))
        })?;
        PluginState::decode(&from_hex(hex)?)
    }

    fn restore_state(&mut self, state: &PluginState) -> Result<(), HostError> {
        self.expect_ok(&format!("RESTORE\t{}", to_hex(&state.encode())))
    }

    fn process(
        &mut self,
        events: &[MidiEvent],
        frames: usize,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if !self.active {
            return Err(HostError::NotActivated);
        }
        self.render_to_shm(frames, "PROC", events, |_, _| {})?;
        self.shm.read_outputs(out_l, out_r);
        Ok(())
    }

    fn process_audio(
        &mut self,
        events: &[MidiEvent],
        in_l: &[f32],
        in_r: &[f32],
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) -> Result<(), HostError> {
        if !self.active {
            return Err(HostError::NotActivated);
        }
        self.render_to_shm(in_l.len(), "PAUDIO", events, |l, r| {
            l.copy_from_slice(in_l);
            r.copy_from_slice(in_r);
        })?;
        self.shm.read_outputs(out_l, out_r);
        Ok(())
    }
}

/// 参数表协议载荷：`<id>,<step_count>,<flags>,<default>,<title>,<short>,<units>`，
/// 记录以 `;` 分隔；字符串经 `esc` 转义。父进程与探针共用一个编码/解码实现。
pub fn encode_parameter_reply(params: &[ParamInfo]) -> String {
    let records = params
        .iter()
        .map(|p| {
            format!(
                "{},{},{},{},{},{},{}",
                p.id,
                p.step_count,
                p.flags,
                p.default_normalized,
                esc(&p.title),
                esc(&p.short_title),
                esc(&p.units)
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    format!("OK\t{}\t{records}", params.len())
}

/// 解析 [`encode_parameter_reply`] 的回复；任何截断／非数／条数不符都响亮失败。
fn decode_parameter_reply(reply: &str) -> Result<Vec<ParamInfo>, HostError> {
    let body = reply.strip_prefix("OK\t").ok_or_else(|| {
        HostError::IsolationChildFailed(unesc(reply.strip_prefix("E\t").unwrap_or(reply)))
    })?;
    let (count, records) = body.split_once('\t').ok_or_else(|| {
        HostError::IsolationChildFailed(format!("PARAM 回复缺少条数/载荷: `{reply}`"))
    })?;
    let count = count.parse::<usize>().map_err(|_| {
        HostError::IsolationChildFailed(format!("PARAM 回复条数不是 usize: `{reply}`"))
    })?;
    let mut params = Vec::new();
    if !records.is_empty() {
        for record in records.split(';') {
            let mut fields = record.split(',');
            let id = parse_field(fields.next(), "id")?;
            let step_count = parse_field(fields.next(), "step_count")?;
            let flags = parse_field(fields.next(), "flags")?;
            let default_normalized = parse_field(fields.next(), "default")?;
            let title = unesc(fields.next().ok_or_else(|| {
                HostError::IsolationChildFailed(format!("PARAM 记录缺 title: `{record}`"))
            })?);
            let short_title = unesc(fields.next().ok_or_else(|| {
                HostError::IsolationChildFailed(format!("PARAM 记录缺 short_title: `{record}`"))
            })?);
            let units = unesc(fields.next().ok_or_else(|| {
                HostError::IsolationChildFailed(format!("PARAM 记录缺 units: `{record}`"))
            })?);
            if fields.next().is_some() {
                return Err(HostError::IsolationChildFailed(format!(
                    "PARAM 记录字段过多: `{record}`"
                )));
            }
            params.push(ParamInfo {
                id,
                title,
                short_title,
                units,
                step_count,
                default_normalized,
                flags,
            });
        }
    }
    if params.len() != count {
        return Err(HostError::IsolationChildFailed(format!(
            "PARAM 回复条数不符：声称 {count}，实得 {}",
            params.len()
        )));
    }
    Ok(params)
}

fn parse_field<T: std::str::FromStr>(field: Option<&str>, name: &str) -> Result<T, HostError> {
    field
        .ok_or_else(|| HostError::IsolationChildFailed(format!("PARAM 记录缺 {name}")))?
        .parse::<T>()
        .map_err(|_| HostError::IsolationChildFailed(format!("PARAM 记录 {name} 不是合法数值")))
}

impl Drop for IsolatedInstance {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = stdin.write_all(b"QUIT\n");
            let _ = stdin.flush();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 便捷入口：与 [`Host::load`] 同签名，但实例活在子进程。
pub fn load_isolated(
    path: &str,
    class: Option<&str>,
) -> Result<Box<dyn PluginInstance>, HostError> {
    Ok(Box::new(IsolatedInstance::spawn(
        path,
        class,
        PluginKind::Instrument,
    )?))
}

/// 便捷入口：与 [`Host::load_effect`] 同签名，但实例活在子进程。
pub fn load_effect_isolated(
    path: &str,
    class: Option<&str>,
) -> Result<Box<dyn PluginInstance>, HostError> {
    Ok(Box::new(IsolatedInstance::spawn(
        path,
        class,
        PluginKind::Effect,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 帧数越界必须在**建/映射之前**响亮拒绝（Windows 后端同样先过这道门）。
    #[test]
    fn frames_out_of_range_are_rejected_loudly() {
        for frames in [0usize, (1 << 20) + 1] {
            match SharedAudio::create(frames) {
                Err(HostError::IsolationUnavailable(message)) => {
                    assert!(
                        message.contains("越界"),
                        "越界帧数 {frames} 的错误必须点名越界，实得: {message}"
                    );
                }
                Err(other) => panic!("越界帧数 {frames} 应报 IsolationUnavailable，实得 {other:?}"),
                Ok(_) => panic!("越界帧数 {frames} 不允许创建成功"),
            }
        }
    }

    /// 有共享内存后端的平台：父建 → 子开 → 同一片内存读到父写入的样本。
    ///
    /// Unix 在 CI 上跑；Windows 在真机上跑（本判据就是"创建/打开"两条路径的红→绿对照）。
    #[cfg(any(unix, windows))]
    #[test]
    fn create_then_open_sees_the_same_samples() {
        const FRAMES: usize = 8;
        let mut parent = SharedAudio::create(FRAMES).expect("父进程创建共享音频");
        let name = parent.name().to_owned();
        let left = [0.25f32; FRAMES];
        let right = [-0.5f32; FRAMES];
        parent.write_inputs(&left, &right);
        let mut child = SharedAudio::open(&name, FRAMES).expect("子进程打开共享音频");
        assert_eq!(child.frames(), FRAMES);
        let mut out_l = [0.0f32; FRAMES];
        let mut out_r = [0.0f32; FRAMES];
        // 父写的是 in_l/in_r 两片；子在 out_l/out_r 槽位读到的是同一片内存的对应偏移，
        // 这里直接按装配位置核对（子进程探针用 buffers() 读前两片，见 render_isolation）。
        child.read_outputs(&mut out_l, &mut out_r);
        assert_eq!(out_l, [0.0f32; FRAMES], "out 槽位不应被父写入");
        let (in_l, _, _, _) = child.buffers();
        assert_eq!(in_l, left, "子进程必须看到父进程写入的 in_l");
    }

    /// 参数表协议：逗号／分号／制表符出现在标题里也必须逐字段往返。
    #[test]
    fn parameter_table_roundtrips_escaped_text() {
        let params = vec![ParamInfo {
            id: 7,
            title: "Gain, coarse; fine\t(top)".to_owned(),
            short_title: "Gain%".to_owned(),
            units: "dB, rms".to_owned(),
            step_count: 3,
            default_normalized: 0.5,
            flags: 1,
        }];
        let reply = encode_parameter_reply(&params);
        assert_eq!(decode_parameter_reply(&reply).expect("往返解析"), params);
    }

    /// 条数不符／字段截断必须响亮失败，⛔ 不能返回半张参数表冒充枚举成功。
    #[test]
    fn parameter_table_rejects_truncated_or_miscounted_replies() {
        let empty = encode_parameter_reply(&[]);
        assert_eq!(
            decode_parameter_reply(&empty).expect("空表"),
            Vec::<ParamInfo>::new()
        );
        for reply in [
            "OK\t1\t",
            "OK\t0\t7,0,1,0.5,Gain,Gain,",
            "OK\t1\t7,0,1,0.5,Gain,Gain",
            "OK\t1x\t7,0,1,0.5,Gain,Gain,",
        ] {
            assert!(
                decode_parameter_reply(reply).is_err(),
                "截断/条数不符的 PARAM 回复必须响亮失败: `{reply}`"
            );
        }
    }

    /// 预检：支持平台返回 Ok；不支持平台给出**同一句**响亮错误（含"不回退进程内"）。
    #[test]
    fn preflight_matches_platform_support() {
        let preflight = isolation_preflight();
        #[cfg(any(unix, windows))]
        {
            // 本节点/本机已部署探针；探针缺失时允许失败，但错误必须是 IsolationUnavailable。
            if let Err(HostError::IsolationUnavailable(message)) = &preflight {
                assert!(
                    message.contains("探针"),
                    "探针缺失的预检错误必须点名探针，实得: {message}"
                );
            } else if let Err(other) = &preflight {
                panic!("预检只允许 IsolationUnavailable，实得 {other:?}");
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            match preflight {
                Err(HostError::IsolationUnavailable(message)) => {
                    assert_eq!(message, ISOLATION_UNSUPPORTED_MESSAGE);
                    assert!(message.contains("不回退进程内"));
                }
                Err(other) => panic!("不支持平台应报 IsolationUnavailable，实得 {other:?}"),
                Ok(()) => panic!("不支持平台不允许预检通过"),
            }
        }
    }
}
