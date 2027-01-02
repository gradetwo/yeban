//! `yeban-mcp` 独立可执行文件（形态 B：stdio 批处理；可选形态 A：环回 HTTP）

use std::path::PathBuf;
use std::process::ExitCode;

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::dispatch_timing::ledger_line;
use yeban_mcp::locale::Locale;
use yeban_mcp::security::{BearerToken, RunMode, ScopeSet, TokenFile};
use yeban_mcp::transport::{self, HttpStartup};

/// 帮助文本。
const USAGE: &str = "\
用法: yeban-mcp [选项]

  --stdio                逐行 JSON-RPC 批处理 (默认, 读到 EOF 就退出)
  --print-token          生成/读取 ~/.yeban/session.token 并打印 (不启动任何服务)
  --token-file <PATH>    覆盖令牌文件路径 (默认 ~/.yeban/session.token)
  --rotate-token         启动或打印前强制轮换令牌 (也可设 YEBAN_MCP_ROTATE_TOKEN=1)
  --token-ttl-secs <N>   令牌最大复用秒数，超时自动轮换 (也可设 YEBAN_MCP_TOKEN_TTL_SECS)
  --scopes <LIST>        逗号分隔的授予作用域 (默认 app:admin)
  --test-mode            打开测试模式 (只有这个模式允许 ui:inject)
  --enable-mcp-http      请求启动环回 HTTP 传输 (需要 --features mcp-http)
  -h, --help             打印本帮助

环境:
  YEBAN_LOCALE           会话语言: zh-CN (默认) / en-US / fr-FR / es-ES / pt-BR / ja-JP / ko-KR / ru-RU / de-DE (别名 zh/en/fr/es/pt/ja/ko/ru/de); 无效值启动即拒绝并列支持集合

安全默认 [ARCH-SEC-002 / MUST-GATE-009]:
  * HTTP 传输默认关闭, 且只在 127.0.0.1 上以系统动态端口监听;
  * 所有 HTTP 请求必须携带 `Authorization: Bearer <TOKEN>`;
  * 令牌落在 ~/.yeban/session.token, 权限强制 0600;
  * 生产模式硬禁作用域 ui:inject。
";

/// 一次失败的退出方式。
#[derive(Debug)]
struct Failure {
    message: String,
    code: u8,
}

impl Failure {
    /// 运行期失败（退出码 1）。
    fn runtime(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 1,
        }
    }

    /// 用法 / 配置失败（退出码 2）。
    fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 2,
        }
    }
}

/// 解析后的调用意图。
enum Invocation {
    /// 打印用法并成功退出。
    Help,
    /// 按配置运行。
    Run(Box<Config>),
}

/// 运行配置。
#[derive(Debug, Default)]
struct Config {
    print_token: bool,
    token_file: Option<PathBuf>,
    rotate_token: bool,
    token_ttl_secs: Option<u64>,
    scopes: Option<String>,
    test_mode: bool,
    enable_http: bool,
}

impl Config {
    /// 令牌文件路径（默认 `~/.yeban/session.token`）。
    fn token_path(&self) -> Result<PathBuf, String> {
        match &self.token_file {
            Some(path) => Ok(path.clone()),
            None => TokenFile::default_path().map_err(|error| error.to_string()),
        }
    }

    /// 授予的作用域（默认 `app:admin`）。
    fn granted(&self) -> Result<ScopeSet, String> {
        match &self.scopes {
            Some(list) => ScopeSet::parse_list(list).map_err(|error| error.to_string()),
            None => Ok(ScopeSet::from_scopes([
                yeban_mcp::security::Scope::AppAdmin,
            ])),
        }
    }

    /// 逐参数解析。
    fn parse<I: Iterator<Item = String>>(mut args: I) -> Result<Invocation, String> {
        let mut config = Self::default();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-h" | "--help" => return Ok(Invocation::Help),
                "--stdio" => {}
                "--print-token" => config.print_token = true,
                "--test-mode" => config.test_mode = true,
                "--enable-mcp-http" => config.enable_http = true,
                "--token-file" => {
                    let value = args.next().ok_or("`--token-file` 需要一个路径参数")?;
                    config.token_file = Some(PathBuf::from(value));
                }
                "--rotate-token" => config.rotate_token = true,
                "--token-ttl-secs" => {
                    let value = args.next().ok_or("`--token-ttl-secs` 需要一个正整数秒数")?;
                    let secs = value
                        .parse::<u64>()
                        .map_err(|_| format!("`--token-ttl-secs` 参数不是合法秒数: {value}"))?;
                    config.token_ttl_secs = Some(secs);
                }
                "--scopes" => {
                    let value = args.next().ok_or("`--scopes` 需要一个逗号分隔的清单")?;
                    config.scopes = Some(value);
                }
                other => return Err(format!("未知参数 `{other}`")),
            }
        }
        Ok(Invocation::Run(Box::new(config)))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(unsafe_code)]
fn ignore_sigxfsz() {
    // POSIX `SIGXFSZ` is 25 on both Linux (x86_64/aarch64) and macOS; `SIG_IGN` is 1.
    // Ignoring it turns oversized stdout/file writes into `EFBIG` errors instead of
    // terminating the MCP server process with signal 25.
    const SIGXFSZ: i32 = 25;
    const SIG_IGN: usize = 1;
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    // SAFETY: Setting `SIGXFSZ` disposition to `SIG_IGN` at single-threaded process
    // startup is async-signal-safe and requires no pointers or shared state.
    unsafe {
        let _ = signal(SIGXFSZ, SIG_IGN);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn ignore_sigxfsz() {}

fn main() -> ExitCode {
    ignore_sigxfsz();
    // 短命 MIDI 枚举子进程：由 yeban-midi-io 的隔离枚举器带内部环境变量与隐藏开关启动，
    // 必须在令牌/HTTP/stdio 启动之前返回。
    #[cfg(all(windows, feature = "midi-input"))]
    {
        let raw_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        if raw_args.len() == 1
            && raw_args[0] == std::ffi::OsStr::new(yeban_midi_io::input::ENUM_CHILD_SWITCH)
            && std::env::var_os(yeban_midi_io::input::ENUM_CHILD_ENV).is_some()
        {
            return match yeban_midi_io::input::run_enum_child() {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("yeban-mcp: MIDI input port enumeration child failed: {error}");
                    ExitCode::from(1)
                }
            };
        }
    }
    let config = match Config::parse(std::env::args().skip(1)) {
        Ok(Invocation::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Invocation::Run(config)) => config,
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match execute(&config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("error: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}

/// 执行一次调用。
fn execute(config: &Config) -> Result<(), Failure> {
    let granted = config.granted().map_err(Failure::usage)?;
    let mode = RunMode::from_test_flag(config.test_mode);
    // ISS-MXSVWM39-D1BB58: reject ui:inject scope in Production mode at startup.
    if mode == RunMode::Production && granted.contains(yeban_mcp::security::Scope::UiInject) {
        return Err(Failure::usage(
            "--scopes ui:inject 仅限 --test-mode 使用，拒绝在生产模式下启动",
        ));
    }
    let token_path = config.token_path().map_err(Failure::usage)?;
    let token_file = TokenFile::new(token_path);

    // ISS-MXSVWMSI-8E0F31: reject invalid env values loudly (exit 2) instead of silently ignoring.
    let env_rotate = match std::env::var("YEBAN_MCP_ROTATE_TOKEN") {
        Err(std::env::VarError::NotPresent) => false,
        Err(error) => {
            return Err(Failure::usage(format!(
                "YEBAN_MCP_ROTATE_TOKEN 不是合法 UTF-8: {error}"
            )));
        }
        Ok(raw) => match raw.trim() {
            "" | "0" | "false" | "FALSE" | "no" | "NO" => false,
            "1" | "true" | "TRUE" | "yes" | "YES" => true,
            other => {
                return Err(Failure::usage(format!(
                    "YEBAN_MCP_ROTATE_TOKEN 取值非法: `{other}`（允许 1/0/true/false/yes/no）"
                )));
            }
        },
    };
    let force_rotate = config.rotate_token || env_rotate;
    let token_ttl = match config.token_ttl_secs {
        Some(secs) => Some(std::time::Duration::from_secs(secs)),
        None => match std::env::var("YEBAN_MCP_TOKEN_TTL_SECS") {
            Err(std::env::VarError::NotPresent) => None,
            Err(error) => {
                return Err(Failure::usage(format!(
                    "YEBAN_MCP_TOKEN_TTL_SECS 不是合法 UTF-8: {error}"
                )));
            }
            Ok(raw) if raw.trim().is_empty() => None,
            Ok(raw) => {
                let secs = raw.trim().parse::<u64>().map_err(|_| {
                    Failure::usage(format!(
                        "YEBAN_MCP_TOKEN_TTL_SECS 必须是非负整数秒, 实际收到 `{}`",
                        raw.trim()
                    ))
                })?;
                Some(std::time::Duration::from_secs(secs))
            }
        },
    };

    if config.print_token {
        let (token, created) = token_file
            .load_or_rotate(token_ttl, force_rotate)
            .map_err(|error| Failure::runtime(error.to_string()))?;
        println!("{}", token.expose());
        eprintln!(
            "yeban-mcp: {} {} (权限 0600)",
            if created { "已生成" } else { "已复用" },
            token_file.path().display()
        );
        return Ok(());
    }

    // T-FIX-2020447: 无效 YEBAN_LOCALE 启动即响亮拒绝 (列支持集合), 不静默忽略。
    Locale::from_env().map_err(Failure::usage)?;
    let startup = transport::plan_http_startup(config.enable_http)
        .map_err(|error| Failure::usage(error.to_string()))?;
    let token = match startup {
        HttpStartup::Enabled => {
            token_file
                .load_or_rotate(token_ttl, force_rotate)
                .map_err(|error| Failure::runtime(error.to_string()))?
                .0
        }
        // 熵源失败走 Failure 回报，不 panic（T-FIX-2019682 F5）。
        // 若显式要求轮换或设置了 TTL，在 stdio 模式下同样实际轮换令牌文件。
        HttpStartup::Disabled => {
            if force_rotate || token_ttl.is_some() {
                token_file
                    .load_or_rotate(token_ttl, force_rotate)
                    .map_err(|error| Failure::runtime(error.to_string()))?
                    .0
            } else {
                BearerToken::try_generate()
                    .map_err(|error| {
                        Failure::runtime(format!("session token generation failed: {error}"))
                    })?
                    .token
            }
        }
    };

    let mut dispatcher = Dispatcher::new(token, granted, mode);
    dispatcher.domain_mut().set_wall_clock();
    dispatcher.domain_mut().install_real_providers();
    match startup {
        HttpStartup::Enabled => serve_http(dispatcher),
        HttpStartup::Disabled => {
            let report = transport::stdio::serve_stdio(&mut dispatcher)
                .map_err(|error| Failure::runtime(format!("stdio 批处理失败: {error}")))?;
            eprintln!(
                "yeban-mcp: 处理 {} 行, 写出 {} 条响应 (跳过 {} 个空行, {} 个超长行, {} 个非 UTF-8 行, 模式 {}); 令牌 {}",
                report.lines_read,
                report.responses_written,
                report.blank_lines_skipped,
                report.oversized_lines_skipped,
                report.non_utf8_lines,
                mode.as_str(),
                token_file.path().display()
            );
            match dispatcher.persist_timing_stats() {
                Ok(Some(path)) => {
                    let timing = dispatcher.timing();
                    eprintln!(
                        "yeban-mcp: dispatch timing: {} calls, {} tools, {} over-budget, persisted to {}",
                        timing.total_calls(),
                        dispatcher.timing_snapshot().len(),
                        timing.over_budget_events(),
                        path.display(),
                    );
                    for row in dispatcher.timing_snapshot() {
                        if row.verdict == "over" {
                            eprintln!("{}", ledger_line(&row));
                        }
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!(
                        "yeban-mcp: dispatch timing persist FAILED: {error}（统计仅留内存，未落盘）"
                    );
                }
            }
            Ok(())
        }
    }
}

/// 启动环回 HTTP 传输（形态 A）。
#[cfg(feature = "mcp-http")]
fn serve_http(dispatcher: Dispatcher) -> Result<(), Failure> {
    let server = yeban_mcp::transport::http::HttpServer::bind_loopback(dispatcher)
        .map_err(|error| Failure::runtime(error.to_string()))?;
    let address = server
        .local_addr()
        .map_err(|error| Failure::runtime(error.to_string()))?;
    eprintln!(
        "yeban-mcp: 环回 HTTP 已启动 http://{address}{} (只监听环回; Bearer Token 见 ~/.yeban/session.token)",
        yeban_mcp::transport::http::MCP_PATH
    );
    server
        .serve_forever()
        .map_err(|error| Failure::runtime(error.to_string()))
}

/// 没有 `mcp-http` feature 时的诚实拒绝。
#[cfg(not(feature = "mcp-http"))]
fn serve_http(_dispatcher: Dispatcher) -> Result<(), Failure> {
    Err(Failure::usage(format!(
        "本次构建未编译 `{}` feature: 请用 `--features {}` 重新构建",
        transport::HTTP_FEATURE_NAME,
        transport::HTTP_FEATURE_NAME
    )))
}
