//! `yeban-plugin-probe`：插件崩溃隔离的**子进程探测器**（T-FIX-339 / T-FIX-1545）。
//!
//! 两种模式：
//! - `scan <path>`：一次性扫描（T-FIX-339，加载 / 枚举 / 验证在子进程）；
//! - `instance <kind> <path> <class> <shm> <frames>`：phase 2 的**常驻渲染实例**
//!   （T-FIX-1545）：真插件在本子进程内，父进程只经 shm + 文本协议驱动。
//!
//! 坏插件 `abort()` / SIGSEGV / 挂起只影响本子进程；父进程的看门狗 kill 后响亮报错，
//! ⛔ 不回退进程内虚表调用。

use std::io::{self, BufRead, Write};

use yeban_plugin_host::isolated::{SharedAudio, encode_parameter_reply};
use yeban_plugin_host::realtime::{SharedRealtime, run_realtime_worker};
use yeban_plugin_host::{
    Host, HostError, MidiEvent, MidiEventKind, PluginInstance, PluginState, StubEffect,
};

fn reply(stdout: &mut impl Write, text: &str) {
    let _ = writeln!(stdout, "{}", text);
    let _ = stdout.flush();
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("scan") => {
            if let Some(path) = args.next() {
                yeban_plugin_host::probe::run_probe_scan(&path);
            } else {
                eprintln!("usage: yeban-plugin-probe scan <path>");
                std::process::exit(2);
            }
        }
        Some("instance") => {
            let kind = args.next().unwrap_or_default();
            let path = args.next().unwrap_or_default();
            let class = args.next().unwrap_or_default();
            let shm_name = args.next().unwrap_or_default();
            let frames: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            if shm_name.is_empty() || frames == 0 {
                eprintln!(
                    "usage: yeban-plugin-probe instance <kind> <path> <class> <shm> <frames>"
                );
                std::process::exit(2);
            }
            run_instance(&kind, &path, &class, &shm_name, frames);
        }
        Some("rt") => {
            let kind = args.next().unwrap_or_default();
            let path = args.next().unwrap_or_default();
            let class = args.next().unwrap_or_default();
            let shm_name = args.next().unwrap_or_default();
            let frames: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let slots: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            if shm_name.is_empty() || frames == 0 || slots == 0 {
                eprintln!(
                    "usage: yeban-plugin-probe rt <kind> <path> <class> <shm> <frames> <slots>"
                );
                std::process::exit(2);
            }
            let class_opt = (!class.is_empty()).then_some(class.as_str());
            let loaded = match kind.as_str() {
                "i" => Host::load(&path, class_opt),
                "e" => Host::load_effect(&path, class_opt),
                other => Err(HostError::Other(format!("未知插件类别 `{other}`"))),
            };
            let instance = match loaded {
                Ok(instance) => instance,
                Err(error) => {
                    eprintln!("rt load 失败: {error}");
                    std::process::exit(3);
                }
            };
            run_rt_instance(&shm_name, frames, slots, instance);
        }
        Some("rtstub") => {
            let scenario = args.next().unwrap_or_default();
            let shm_name = args.next().unwrap_or_default();
            let frames: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let slots: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            if shm_name.is_empty() || frames == 0 || slots == 0 {
                eprintln!(
                    "usage: yeban-plugin-probe rtstub <gain|latency|crash|sleep> <shm> <frames> <slots>"
                );
                std::process::exit(2);
            }
            let effect = match scenario.as_str() {
                "latency" => StubEffect::with_latency(64),
                "gain" | "crash" | "sleep" => StubEffect::new(),
                other => {
                    eprintln!("未知实时桩场景 `{other}`");
                    std::process::exit(2);
                }
            };
            run_rt_instance(&shm_name, frames, slots, Box::new(effect));
        }
        _ => {
            eprintln!(
                "usage: yeban-plugin-probe scan <path> | instance <kind> <path> <class> <shm> <frames> | rt <kind> <path> <class> <shm> <frames> <slots> | rtstub <scenario> <shm> <frames> <slots>"
            );
            std::process::exit(2);
        }
    }
}

fn run_rt_instance(
    shm_name: &str,
    frames: usize,
    slots: usize,
    mut instance: Box<dyn PluginInstance>,
) -> ! {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let shm = match SharedRealtime::open(shm_name, frames, slots) {
        Ok(shm) => shm,
        Err(error) => {
            eprintln!("rt shm 打开失败: {error}");
            std::process::exit(3);
        }
    };
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        let mut parts = line.splitn(3, '\t');
        let cmd = parts.next().unwrap_or("");
        let a = parts.next().unwrap_or("");
        let b = parts.next().unwrap_or("");
        match cmd {
            "LOAD" => reply(&mut out, "OK"),
            "ACT" => {
                let rate: f64 = a.parse().unwrap_or(0.0);
                let max_block: usize = b.parse().unwrap_or(0);
                match instance.activate(rate, max_block) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "LAT" => reply(&mut out, &format!("{}", instance.latency_samples())),
            "PARAM" => match instance.parameters() {
                Ok(params) => reply(&mut out, &encode_parameter_reply(&params)),
                Err(error) => reply(&mut out, &format!("E\t{error}")),
            },
            "RESTORE" => {
                let decoded = from_hex(a).and_then(|bytes| {
                    PluginState::decode(&bytes).map_err(|e| HostError::Other(e.to_string()))
                });
                match decoded.and_then(|state| instance.restore_state(&state)) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "RTBEGIN" => {
                reply(&mut out, "OK");
                run_realtime_worker(&shm, instance.as_mut(), frames);
            }
            other => reply(&mut out, &format!("E\t实时子进程不支持命令 `{other}`")),
        }
    }
    std::process::exit(0);
}

fn run_instance(kind: &str, path: &str, class: &str, shm_name: &str, frames: usize) {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut shm = match SharedAudio::open(shm_name, frames) {
        Ok(shm) => shm,
        Err(error) => {
            reply(&mut out, &format!("E\t{error}"));
            return;
        }
    };
    let class_opt = if class.is_empty() { None } else { Some(class) };
    let loaded: Result<Box<dyn PluginInstance>, HostError> = match kind {
        "i" => Host::load(path, class_opt),
        "e" => Host::load_effect(path, class_opt),
        other => Err(HostError::Other(format!("未知插件类别 `{other}`"))),
    };
    let mut instance = match loaded {
        Ok(instance) => instance,
        Err(error) => {
            reply(&mut out, &format!("E\t{error}"));
            return;
        }
    };
    // ⚠ 不在此处额外回 OK：父进程以 LOAD 作为唯一握手，多一条 OK 会让响应队列错位。

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(_) => break,
        };
        let mut parts = line.splitn(3, '\t');
        let cmd = parts.next().unwrap_or("");
        let a = parts.next().unwrap_or("");
        let b = parts.next().unwrap_or("");
        match cmd {
            // 加载 / 验证激活已在子进程启动时完成；父进程的 LOAD 只是确认握手。
            "LOAD" => reply(&mut out, "OK"),
            "ACT" => {
                let rate: f64 = a.parse().unwrap_or(0.0);
                let max_block: usize = b.parse().unwrap_or(0);
                match instance.activate(rate, max_block) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "DEACT" => {
                instance.deactivate();
                reply(&mut out, "OK");
            }
            "LAT" => reply(&mut out, &format!("{}", instance.latency_samples())),
            "PARAM" => match instance.parameters() {
                Ok(params) => reply(&mut out, &encode_parameter_reply(&params)),
                Err(error) => reply(&mut out, &format!("E\t{error}")),
            },
            "PVAL" => {
                let id: u32 = a.parse().unwrap_or(u32::MAX);
                match instance.parameter_value(id) {
                    Some(value) => reply(&mut out, &format!("OK\t{value}")),
                    None => reply(&mut out, "N"),
                }
            }
            "PSET" => {
                let id: u32 = a.parse().unwrap_or(u32::MAX);
                let value: f64 = b.parse().unwrap_or(f64::NAN);
                match instance.set_parameter(id, value) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "PROC" => {
                // 仅供看门狗判据注入的测试钩：让本子进程在 PROC 上挂死。
                // 生产部署不会设置该变量；设置后挂死只杀本子进程，父进程看门狗 kill。
                if std::env::var_os("YEBAN_PLUGIN_TEST_HANG_PROC").is_some() {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                }
                let n: usize = a.parse().unwrap_or(0);
                if n > frames {
                    reply(&mut out, "E\t帧数超过 shm 容量");
                    continue;
                }
                let events = decode_events(b);
                let (_, _, out_l, out_r) = shm.buffers();
                match instance.process(&events, n, &mut out_l[..n], &mut out_r[..n]) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "PAUDIO" => {
                let n: usize = a.parse().unwrap_or(0);
                if n > frames {
                    reply(&mut out, "E\t帧数超过 shm 容量");
                    continue;
                }
                let events = decode_events(b);
                let (in_l, in_r, out_l, out_r) = shm.buffers();
                match instance.process_audio(
                    &events,
                    &in_l[..n],
                    &in_r[..n],
                    &mut out_l[..n],
                    &mut out_r[..n],
                ) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "SAVE" => match instance.save_state() {
                Ok(state) => reply(&mut out, &format!("OK\t{}", hex(&state.encode()))),
                Err(error) => reply(&mut out, &format!("E\t{error}")),
            },
            "RESTORE" => {
                let decoded = from_hex(a).and_then(|bytes| {
                    PluginState::decode(&bytes).map_err(|e| HostError::Other(e.to_string()))
                });
                match decoded.and_then(|state| instance.restore_state(&state)) {
                    Ok(()) => reply(&mut out, "OK"),
                    Err(error) => reply(&mut out, &format!("E\t{error}")),
                }
            }
            "QUIT" => break,
            other => reply(&mut out, &format!("E\t未知命令 `{other}`")),
        }
    }
}

/// 解父进程编码的事件表（`PROC`/`PAUDIO` 的第三字段）。
fn decode_events(text: &str) -> Vec<MidiEvent> {
    let mut out = Vec::new();
    for chunk in text.split(';').filter(|s| !s.is_empty()) {
        let mut it = chunk.splitn(2, ':');
        let offset: u32 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let parts: Vec<&str> = it.next().unwrap_or("").split(',').collect();
        let kind = match (parts.first().copied(), parts.len()) {
            (Some("o"), 5) => Some(MidiEventKind::NoteOn {
                channel: parts[4].parse().unwrap_or(0),
                pitch: parts[1].parse().unwrap_or(0),
                velocity: parts[2].parse().unwrap_or(0.0),
                note_id: parts[3].parse().unwrap_or(0),
            }),
            (Some("f"), 5) => Some(MidiEventKind::NoteOff {
                channel: parts[4].parse().unwrap_or(0),
                pitch: parts[1].parse().unwrap_or(0),
                velocity: parts[2].parse().unwrap_or(0.0),
                note_id: parts[3].parse().unwrap_or(0),
            }),
            (Some("b"), 3) => Some(MidiEventKind::PitchBend {
                channel: parts[2].parse().unwrap_or(0),
                value: parts[1].parse().unwrap_or(0.5),
            }),
            _ => None,
        };
        if let Some(kind) = kind {
            out.push(MidiEvent {
                sample_offset: offset,
                kind,
            });
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn from_hex(s: &str) -> Result<Vec<u8>, HostError> {
    if !s.len().is_multiple_of(2) {
        return Err(HostError::Other("状态 hex 长度非偶数".to_owned()));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .map_err(|_| HostError::Other("状态 hex 含非法字符".to_owned()))
        })
        .collect()
}
