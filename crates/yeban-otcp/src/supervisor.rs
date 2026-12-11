//! 服务端监管：启动、健康检查、关闭。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::OtcpClient;
use crate::config::{DisplayConfig, OtcpConfig};
use crate::discovery::{
    DiscoveryFile, check_control_dir_mode, control_dir_for, generate_nonce, read_discovery_file,
    wait_ready_file,
};
use crate::error::OtcpError;

/// `session.info` 要求的能力（设计稿 §2.1；`prefs.write` 只在请求
pub const REQUIRED_CAPABILITIES: &[&str] = &[
    "session.v1",
    "read.v1",
    "jobs.v1",
    "import.v1",
    "export.v1",
    "ui.bridge",
    "edit.v1",
];

/// 已启动并握手完成的服务端会话。
pub struct ServerSession {
    /// 客户端（已完成 `session.hello`）。
    pub client: OtcpClient,
    /// 发现文件（去秘密化后只留端口/pid/实例 id 供日志）。
    pub discovery: DiscoveryFile,
    /// `session.info` 的 `build.commit`。
    pub build_commit: String,
    /// `session.info` 的 `processing` 块（原样，供收据记录）。
    pub processing: Value,
    /// `session.info` 的 `editingScheme`。
    pub editing_scheme: String,
    /// 子进程句柄（Drop 时兜底杀掉）。
    child: Option<Child>,
    /// 子进程所在进程组（Unix 上启动时自建；Windows 无此概念）。
    child_process_group: Option<u32>,
    /// 本会话上启动过的服务端任务 id（`j:<短id>:<序号>` 形，供关机取消；
    pub otcp_jobs: Vec<String>,
    /// 任务临时目录（Drop 时删除）。
    job_temp_dir: PathBuf,
    /// 控制目录（任务根下的 `control/<job_id>`）。
    control_dir: PathBuf,
}

impl ServerSession {
    /// 进程 pid。
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.discovery.pid
    }

    /// 实例 id（⛔ 不是秘密）。
    #[must_use]
    pub fn instance_id(&self) -> &str {
        &self.discovery.instance_id
    }
}

impl Drop for ServerSession {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if let Some(pgid) = self.child_process_group {
                signal_process_group(pgid, "KILL");
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.job_temp_dir);
        let _ = fs::remove_dir_all(&self.control_dir);
    }
}

/// 启动一个服务端会话（一个任务一个服务端，⛔ 不共享）。
pub fn start_server(config: &OtcpConfig, job_id: &str) -> Result<ServerSession, OtcpError> {
    crate::discovery::validate_job_id(job_id)?;
    let bin = &config.opentune_bin;
    if !bin.exists() {
        return Err(OtcpError::with_data(
            "otcpNotConfigured",
            format!(
                "OpenTune 二进制不存在：{}（用户自备 API 分支构建；普通 v1.8.2 发行版无 control API）",
                bin.display()
            ),
            json!({"binary": bin.display().to_string()}),
        ));
    }
    if let Some(expected_sha256) = config.opentune_bin_sha256.as_deref() {
        verify_binary_sha256(bin, expected_sha256)?;
    }
    let control_dir = control_dir_for(&config.control_root, job_id);
    fs::create_dir_all(&control_dir).map_err(|error| {
        OtcpError::io(format!(
            "建控制目录 {} 失败: {error}",
            control_dir.display()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = fs::set_permissions(&control_dir, fs::Permissions::from_mode(0o700)) {
            let _ = fs::remove_dir_all(&control_dir);
            return Err(OtcpError::io(format!(
                "设控制目录 {} 模式失败: {error}",
                control_dir.display()
            )));
        }
    }
    if let Err(error) = check_control_dir_mode(&control_dir) {
        let _ = fs::remove_dir_all(&control_dir);
        return Err(error);
    }

    let job_temp_dir = config.job_tmp_dir(job_id);
    if let Err(error) = fs::create_dir_all(&job_temp_dir) {
        let _ = fs::remove_dir_all(&control_dir);
        return Err(OtcpError::io(format!(
            "建任务临时目录 {} 失败: {error}",
            job_temp_dir.display()
        )));
    }

    let nonce = generate_nonce();
    let ready_file = control_dir.join("ready.json");
    let mut command = Command::new(bin);
    command
        .arg("--control-api")
        .arg(format!("--control-api-dir={}", control_dir.display()))
        .arg(format!("--control-api-ready-file={}", ready_file.display()))
        .arg(format!("--control-api-launch-nonce={nonce}"));
    apply_display(config, &mut command);
    put_child_in_own_process_group(&mut command);
    command
        .env("OPENTUNE_DATA_DIR", &job_temp_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = fs::remove_dir_all(&control_dir);
            let _ = fs::remove_dir_all(&job_temp_dir);
            return Err(OtcpError::with_data(
                "otcpNotConfigured",
                format!("启动 OpenTune 失败（{}）: {error}", bin.display()),
                json!({"binary": bin.display().to_string()}),
            ));
        }
    };

    let session = match start_server_inner(config, job_id, &control_dir, &job_temp_dir, &nonce) {
        Ok(session) => session,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&control_dir);
            let _ = fs::remove_dir_all(&job_temp_dir);
            return Err(error);
        }
    };
    let mut session = session;
    #[cfg(unix)]
    let child_process_group = Some(child.id());
    #[cfg(not(unix))]
    let child_process_group = None;
    session.child = Some(child);
    session.child_process_group = child_process_group;
    Ok(session)
}

fn start_server_inner(
    config: &OtcpConfig,
    job_id: &str,
    control_dir: &Path,
    job_temp_dir: &Path,
    nonce: &str,
) -> Result<ServerSession, OtcpError> {
    let ready = wait_ready_file(control_dir, Duration::from_secs(config.timeouts.ready_secs))?;
    let discovery_path = control_dir.join(format!("{}.json", ready.pid));
    let discovery = read_discovery_file(&discovery_path, nonce)?;
    if discovery.instance_id != ready.instance_id {
        return Err(OtcpError::protocol(format!(
            "发现文件的 instanceId 与 ready 文件不符（陈旧文件）：{} vs {}",
            discovery.instance_id, ready.instance_id
        )));
    }
    if discovery.pid == 0 {
        return Err(OtcpError::protocol("发现文件的 pid 为 0"));
    }
    let mut client = OtcpClient::connect(
        discovery.port,
        Duration::from_millis(config.timeouts.hello_ms * 5),
    )?;
    let hello = client.call(
        "session.hello",
        json!({
            "token": discovery.token,
            "protocol": "1.0",
            "client": {"name": "yeban-otcp", "version": env!("CARGO_PKG_VERSION")}
        }),
        job_id,
    )?;
    verify_hello(&hello, &discovery)?;
    let info = client.call("session.info", json!({}), job_id)?;
    let (build_commit, processing, editing_scheme) = gate_session_info(&info, job_id)?;
    Ok(ServerSession {
        client,
        discovery,
        build_commit,
        processing,
        editing_scheme,
        child: None,
        child_process_group: None,
        otcp_jobs: Vec::new(),
        job_temp_dir: job_temp_dir.to_owned(),
        control_dir: control_dir.to_owned(),
    })
}

/// 校验 `session.hello` 的回显与发现文件一致。
fn verify_hello(hello: &Value, discovery: &DiscoveryFile) -> Result<(), OtcpError> {
    let instance_id = hello
        .get("instanceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    if instance_id != discovery.instance_id {
        return Err(OtcpError::protocol(format!(
            "session.hello 的 instanceId 与发现文件不符：{} vs {}",
            instance_id, discovery.instance_id
        )));
    }
    let pid = hello.get("pid").and_then(Value::as_u64).unwrap_or(0);
    if pid != u64::from(discovery.pid) {
        return Err(OtcpError::protocol(format!(
            "session.hello 的 pid 与发现文件不符：{pid} vs {}",
            discovery.pid
        )));
    }
    let proof = hello
        .get("serverProof")
        .and_then(Value::as_str)
        .unwrap_or("");
    if proof != discovery.server_proof {
        return Err(OtcpError::protocol(
            "session.hello 的 serverProof 与发现文件不符",
        ));
    }
    Ok(())
}

/// `session.info` 门：必需能力齐全；构建提交号非空。
fn gate_session_info(info: &Value, job_id: &str) -> Result<(String, Value, String), OtcpError> {
    let build_commit = info
        .get("build")
        .and_then(|b| b.get("commit"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if build_commit.is_empty() {
        return Err(OtcpError::protocol("session.info 缺 build.commit"));
    }
    let capabilities: Vec<String> = info
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let missing: Vec<&str> = REQUIRED_CAPABILITIES
        .iter()
        .copied()
        .filter(|cap| !capabilities.iter().any(|c| c == cap))
        .collect();
    if !missing.is_empty() {
        return Err(OtcpError::with_data(
            "otcpUnsupportedBuild",
            format!(
                "OpenTune 构建 {build_commit} 缺必需能力：{}（须为 API 分支构建，普通 v1.8.2 发行版无 control API）",
                missing.join(", ")
            ),
            json!({
                "build_commit": build_commit,
                "missing_capabilities": missing,
                "job_id": job_id,
            }),
        ));
    }
    let processing = info.get("processing").cloned().unwrap_or(Value::Null);
    let editing_scheme = info
        .get("editingScheme")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok((build_commit, processing, editing_scheme))
}

/// 显示配置落到启动命令上。
fn apply_display(config: &OtcpConfig, command: &mut Command) {
    match &config.display {
        DisplayConfig::Inherit => {
            if std::env::var_os("DISPLAY").is_none() {
                wrap_xvfb(command);
            }
        }
        DisplayConfig::Explicit(display) => {
            command.env("DISPLAY", display);
        }
        DisplayConfig::Xvfb => wrap_xvfb(command),
    }
}

/// 把命令包进 `xvfb-run -a`（原命令变 `xvfb-run` 的参数）。
fn wrap_xvfb(command: &mut Command) {
    let program = command.get_program().to_owned();
    let mut args: Vec<std::ffi::OsString> = vec!["-a".into()];
    args.push(program);
    args.extend(command.get_args().map(ToOwned::to_owned));
    let envs: Vec<(std::ffi::OsString, Option<std::ffi::OsString>)> = command
        .get_envs()
        .map(|(key, value)| (key.to_owned(), value.map(ToOwned::to_owned)))
        .collect();
    *command = Command::new("xvfb-run");
    command.args(args);
    for (key, value) in envs {
        match value {
            Some(value) => {
                command.env(key, value);
            }
            None => {
                command.env_remove(key);
            }
        }
    }
}

/// 关闭会话（每条路径都走）：取消未终态任务 → 等终态 →
pub fn shutdown_server(
    session: &mut ServerSession,
    config: &OtcpConfig,
    job_ids: &[String],
    dismiss_modal: &dyn Fn(&mut OtcpClient, &str) -> Result<(), OtcpError>,
) {
    let job_id = job_ids.first().cloned().unwrap_or_default();
    for id in job_ids {
        let _ = session
            .client
            .call("job.cancel", json!({"jobId": id}), &job_id);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let mut all_terminal = true;
        for id in job_ids {
            if let Ok(state) = session
                .client
                .call("job.get", json!({"jobId": id}), &job_id)
            {
                let state = state
                    .get("job")
                    .and_then(|j| j.get("state"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !matches!(state, "succeeded" | "failed" | "cancelled") {
                    all_terminal = false;
                }
            }
        }
        if all_terminal {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = dismiss_modal(&mut session.client, &job_id);
    let quit = session
        .client
        .call("app.quit", json!({"discardUnsaved": true}), &job_id);
    let mut child = session.child.take();
    let quit_deadline = Instant::now() + Duration::from_secs(config.timeouts.quit_wait_secs);
    let mut exited = false;
    if quit.is_ok() {
        while Instant::now() < quit_deadline {
            if reap_child_if_exited(&mut child) {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if !exited {
        if let Some(pgid) = session.child_process_group {
            signal_process_group(pgid, "TERM");
        } else {
            send_sigterm(session.discovery.pid);
        }
        let term_deadline = Instant::now() + Duration::from_secs(config.timeouts.term_wait_secs);
        while Instant::now() < term_deadline {
            if reap_child_if_exited(&mut child) {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if !exited {
        if let Some(pgid) = session.child_process_group {
            signal_process_group(pgid, "KILL");
        }
        if let Some(child) = child.as_mut() {
            let _ = child.kill();
        }
    }
    if let Some(pgid) = session.child_process_group {
        signal_process_group(pgid, "KILL");
    }
    if let Some(mut child) = child {
        let _ = child.wait();
    }
    let _ = fs::remove_dir_all(&session.job_temp_dir);
    let _ = fs::remove_dir_all(&session.control_dir);
}

/// 子进程是否已退出并已被回收。
fn reap_child_if_exited(child: &mut Option<Child>) -> bool {
    let Some(child) = child.as_mut() else {
        return true;
    };
    matches!(child.try_wait(), Ok(Some(_)))
}

/// 让子进程自建进程组（pgid = 子进程 pid），以便连同 xvfb-run 的
#[cfg(unix)]
fn put_child_in_own_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    command.process_group(0);
}

#[cfg(not(unix))]
fn put_child_in_own_process_group(_command: &mut Command) {}

/// 向进程组发信号（Unix）；Windows 无进程组，调用点不会命中 `Some`。
#[cfg(unix)]
fn signal_process_group(pgid: u32, signal: &str) {
    let _ = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg("--")
        .arg(format!("-{pgid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn signal_process_group(_pgid: u32, _signal: &str) {}

/// 发 SIGTERM（`kill -TERM <pid>`，best-effort；失败即跳过）。
fn send_sigterm(pid: u32) {
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// 写一行脱敏日志（token / serverProof 已打码）。
pub fn log_redacted(event: &str, value: &Value) {
    let redacted = crate::client::redact(value);
    eprintln!("[yeban-otcp] {event}: {redacted}");
}

/// 写一行纯文本日志。
pub fn log_line(line: &str) {
    let mut stderr = std::io::stderr();
    let _ = writeln!(stderr, "[yeban-otcp] {line}");
}

/// 校验外部 OpenTune 二进制文件的 SHA-256 指纹（64 位十六进制，忽略大小写）。
pub fn verify_binary_sha256(bin: &Path, expected_hex: &str) -> Result<(), OtcpError> {
    use sha2::Digest as _;
    use std::io::Read as _;

    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(OtcpError::with_data(
            "otcpBinaryHashInvalid",
            format!(
                "{} 不是合法的 64 位十六进制 SHA-256 指纹",
                crate::config::ENV_OPENTUNE_BIN_SHA256
            ),
            json!({"binary": bin.display().to_string()}),
        ));
    }
    let mut file = fs::File::open(bin)
        .map_err(|error| OtcpError::io(format!("打开二进制 {} 失败: {error}", bin.display())))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|error| {
            OtcpError::io(format!("读取二进制 {} 失败: {error}", bin.display()))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != expected {
        return Err(OtcpError::with_data(
            "otcpBinaryHashMismatch",
            format!(
                "OpenTune 二进制 SHA-256 不匹配（{}）：期望 {expected}，实得 {actual}",
                bin.display()
            ),
            json!({
                "binary": bin.display().to_string(),
                "expectedSha256": expected,
                "actualSha256": actual,
            }),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod binary_hash_tests {
    use super::*;
    use sha2::Digest as _;

    #[test]
    fn verify_binary_sha256_accepts_match_and_rejects_mismatch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("OpenTune");
        fs::write(&bin, b"fake-opentune-binary").expect("write");
        let digest: String = sha2::Sha256::digest(b"fake-opentune-binary")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        verify_binary_sha256(&bin, &digest).expect("matching hash should pass");
        verify_binary_sha256(&bin, &digest.to_ascii_uppercase())
            .expect("uppercase hash should pass");

        let wrong = "0".repeat(64);
        let err = verify_binary_sha256(&bin, &wrong).expect_err("mismatch must fail");
        assert_eq!(err.reason, "otcpBinaryHashMismatch");

        let invalid = verify_binary_sha256(&bin, "not-hex").expect_err("invalid hex must fail");
        assert_eq!(invalid.reason, "otcpBinaryHashInvalid");
    }
}
