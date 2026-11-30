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
            if frames == 0 || frames > (1 << 20) {
                return Err(HostError::IsolationUnavailable(format!(
                    "共享音频帧数越界: {frames}"
                )));
            }
            let bytes = frames
                .checked_mul(4)
                .and_then(|n| n.checked_mul(4))
                .ok_or_else(|| HostError::IsolationUnavailable("shm 长度溢出".to_owned()))?;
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
            let bytes = frames
                .checked_mul(16)
                .ok_or_else(|| HostError::IsolationUnavailable("shm 长度溢出".to_owned()))?;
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

#[cfg(not(unix))]
mod shm {
    use super::*;
    /// Non-Unix shared-audio placeholder: creation always fails loudly.
    pub struct SharedAudio;
    impl SharedAudio {
        /// Non-Unix platforms cannot create isolated shared audio.
        pub fn create(_frames: usize) -> Result<Self, HostError> {
            Err(HostError::IsolationUnavailable(
                "当前平台未实现进程外隔离共享内存（phase 2 仅 Unix 落地）；⛔ 不回退进程内"
                    .to_owned(),
            ))
        }
        /// Non-Unix platforms cannot open shared audio segments.
        pub fn open(_name: &str, _frames: usize) -> Result<Self, HostError> {
            Err(HostError::IsolationUnavailable(
                "当前平台未实现进程外隔离共享内存".to_owned(),
            ))
        }
        /// Non-Unix shared audio has no buffers; creation already failed.
        pub fn buffers(&mut self) -> (&mut [f32], &mut [f32], &mut [f32], &mut [f32]) {
            panic!("不可达：非 Unix 平台无法创建 SharedAudio")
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

#[cfg(unix)]
static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 进程外 VST3 实例：真插件活在子进程，本结构体只是协议代理。
pub struct IsolatedInstance {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: std::sync::Mutex<mpsc::Receiver<String>>,
    shm: SharedAudio,
    name: String,
    active: bool,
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
        self.active = true;
        Ok(())
    }

    fn deactivate(&mut self) {
        if self.active {
            let _ = self.expect_ok("DEACT");
            self.active = false;
        }
    }

    fn latency_samples(&self) -> u32 {
        0
    }

    fn parameters(&mut self) -> Result<Vec<ParamInfo>, HostError> {
        // 本切片不代理参数枚举：响亮失败，⛔ 不返回空表冒充"没有参数"。
        Err(HostError::IsolationUnavailable(
            "进程外隔离实例尚未代理 parameters（T-FIX-1545 phase 2 后续切片）".to_owned(),
        ))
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
