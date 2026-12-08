//! # `MUST-GATE-002/003` 的**读数导出**：把一次渲染变成一份可跨机比较的收据

use std::path::PathBuf;

#[allow(dead_code)]
#[path = "support/export_pipeline.rs"]
mod export_pipeline;

use export_pipeline::l1_receipt::{EdgeGain, Threads, to_text};
use export_pipeline::{FixtureOptions, LatencyMode, build_receipt};

const USAGE: &str = "用法: export_l1_receipt [--tracks 32] [--frames 8192] [--threads auto|<N>] \
                     [--gain-db none|<f32>] [--latency none|staircase] [--out <路径>]";

fn main() {
    match run() {
        Ok(()) => {}
        Err(Failure::Usage(message)) => {
            eprintln!("error: {message}");
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
        Err(Failure::Failed(message)) => {
            eprintln!("error: {message}");
            std::process::exit(1);
        }
    }
}

/// 失败的两类：用法错误（退出码 2）与操作失败（退出码 1）。
enum Failure {
    Usage(String),
    Failed(String),
}

fn run() -> Result<(), Failure> {
    let (options, out) = parse_args()?;
    let reading = build_receipt(&options).map_err(Failure::Failed)?;
    let receipt = &reading.receipt;
    let text = to_text(receipt);
    match &out {
        Some(path) => std::fs::write(path, &text)
            .map_err(|error| Failure::Failed(format!("写入 {} 失败: {error}", path.display())))?,
        None => print!("{text}"),
    }
    eprintln!(
        "receipt: fixture={} tracks={} frames={} gain_db={} latency={} threads={} \
         target={} digest={} samples={} longest_path_frames={}",
        receipt.fingerprint.fixture,
        receipt.fingerprint.tracks,
        receipt.fingerprint.frames,
        receipt.fingerprint.gain.to_token(),
        options.latency.as_str(),
        receipt.fingerprint.threads.to_token(),
        receipt.toolchain.target_triple,
        receipt.digest_hex(),
        receipt.sample_count,
        receipt.longest_path_frames,
    );
    Ok(())
}

fn parse_args() -> Result<(FixtureOptions, Option<PathBuf>), Failure> {
    let mut options = FixtureOptions::default();
    let mut out: Option<PathBuf> = None;
    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        let mut value = |name: &str| -> Result<String, Failure> {
            iter.next()
                .ok_or_else(|| Failure::Usage(format!("`{name}` 缺少取值")))
        };
        match flag.as_str() {
            "--tracks" => {
                let raw = value("--tracks")?;
                options.tracks = raw
                    .parse()
                    .map_err(|_| Failure::Usage(format!("`--tracks` 非法: `{raw}`")))?;
            }
            "--frames" => {
                let raw = value("--frames")?;
                options.frames = raw
                    .parse()
                    .map_err(|_| Failure::Usage(format!("`--frames` 非法: `{raw}`")))?;
            }
            "--threads" => {
                let raw = value("--threads")?;
                if raw == "auto" {
                    options.threads = Threads::Auto;
                } else {
                    let count: usize = raw
                        .parse()
                        .map_err(|_| Failure::Usage(format!("`--threads` 非法: `{raw}`")))?;
                    if count == 0 {
                        return Err(Failure::Usage("`--threads` 不能是 0".to_owned()));
                    }
                    options.threads = Threads::Fixed(count);
                }
            }
            "--gain-db" => {
                let raw = value("--gain-db")?;
                if raw == "none" {
                    options.gain = EdgeGain::Identity;
                } else {
                    let db: f32 = raw
                        .parse()
                        .map_err(|_| Failure::Usage(format!("`--gain-db` 非法: `{raw}`")))?;
                    if !db.is_finite() {
                        return Err(Failure::Usage(format!("`--gain-db` 非有限: `{raw}`")));
                    }
                    options.gain = EdgeGain::Db(db);
                }
            }
            "--latency" => {
                let raw = value("--latency")?;
                options.latency = match raw.as_str() {
                    "none" => LatencyMode::None,
                    "staircase" => LatencyMode::Staircase,
                    other => {
                        return Err(Failure::Usage(format!(
                            "`--latency` 只认 none / staircase, 实际 `{other}`"
                        )));
                    }
                };
            }
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            other => return Err(Failure::Usage(format!("未知参数 `{other}`"))),
        }
    }
    if options.frames == 0 {
        return Err(Failure::Usage("`--frames` 不能是 0".to_owned()));
    }
    if options.tracks == 0 {
        return Err(Failure::Usage("`--tracks` 不能是 0".to_owned()));
    }
    Ok((options, out))
}
