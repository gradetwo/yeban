//! # `MUST-GATE-002` 的**摘要比较器**：两份 L1 摘要记录 → 一个结构化判决

use std::process::exit;

#[allow(dead_code)]
#[path = "support/l1_digest_record.rs"]
mod l1_digest_record;

use l1_digest_record::{CrossPlatform, DigestRecord, judge_policy, parse, report};

const USAGE: &str = "用法: compare_l1_digests [--cross-platform] <摘要A> <摘要B>";

fn main() {
    let mut cross_platform = false;
    let mut paths: Vec<String> = Vec::new();
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--cross-platform" => cross_platform = true,
            other if other.starts_with("--") => {
                eprintln!("error: 未知参数 `{other}`");
                eprintln!("{USAGE}");
                exit(2);
            }
            other => paths.push(other.to_owned()),
        }
    }
    if paths.len() != 2 {
        eprintln!("error: 需要恰好两个摘要路径, 收到 {}", paths.len());
        eprintln!("{USAGE}");
        exit(2);
    }
    let mut records = Vec::new();
    for path in &paths {
        match load(path) {
            Ok(record) => records.push(record),
            Err(message) => {
                eprintln!("error: {message}");
                eprintln!("cannot-judge");
                exit(2);
            }
        }
    }
    let policy = if cross_platform {
        CrossPlatform::DigestParity
    } else {
        CrossPlatform::Skip
    };
    match judge_policy(&records[0], &records[1], policy) {
        Ok(judgement) => {
            print!("{}", report(&judgement));
            exit(judgement.verdict.exit_code());
        }
        Err(error) => {
            eprintln!("error: {error}");
            eprintln!("cannot-judge");
            exit(2);
        }
    }
}

fn load(path: &str) -> Result<DigestRecord, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("读取 {path} 失败: {error}"))?;
    parse(&text).map_err(|error| format!("{path}: {error}"))
}
