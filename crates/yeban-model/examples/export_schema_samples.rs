//! 规范样本导出入口（**非测试**）[MUST-GATE-010, TEST-SPEC-005]。

use std::path::PathBuf;
use std::process::ExitCode;

use yeban_model::samples::{default_out_dir, export_all};

/// `--help` 文本。
const USAGE: &str = "\
用法: export_schema_samples [--out <dir>]

把夜半的规范样本 (project.default/filled/phase-align.json, ops.default/filled.json) 写到 <dir>。
不传 --out 时写到 <repo>/target/schema-samples。
";

/// 解析结果。
enum Invocation {
    /// 导出到该目录。
    Export(PathBuf),
    /// 打印用法并以 0 退出。
    Help,
}

fn main() -> ExitCode {
    let dir = match parse_args(std::env::args().skip(1)) {
        Ok(Invocation::Export(dir)) => dir,
        Ok(Invocation::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    match export_all(&dir) {
        Ok(written) => {
            for path in &written {
                println!("{}", path.display());
            }
            println!("导出 {} 份样本到 {}", written.len(), dir.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("导出样本失败: {error}");
            ExitCode::FAILURE
        }
    }
}

/// 解析命令行参数（只用标准库：这个入口不值得引入 clap）。
fn parse_args(args: impl Iterator<Item = String>) -> Result<Invocation, String> {
    let mut out: Option<PathBuf> = None;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(Invocation::Help),
            "--out" | "-o" => {
                let value = args.next().ok_or("`--out` 后面必须跟一个目录")?;
                out = Some(PathBuf::from(value));
            }
            _ => {
                if let Some(value) = arg.strip_prefix("--out=") {
                    if value.is_empty() {
                        return Err("`--out=` 后面必须跟一个目录".to_owned());
                    }
                    out = Some(PathBuf::from(value));
                } else {
                    return Err(format!("未知参数 `{arg}`"));
                }
            }
        }
    }
    Ok(Invocation::Export(out.unwrap_or_else(default_out_dir)))
}
