//! 16 轨 × 4 分钟冷/热打开到波形就绪的测量夹具（只读缓存 + 解码，不建窗/不投影）。
//!
//! 用法：`cargo run --release -p yeban-app --example waveform_cache_bench -- \
//!   --cache <目录> --audio <4 分钟 wav> --tracks 16 --repeat 5`
//!
//! 说明：`--audio` 只读一次，随后 16 个内容寻址键共用同一份字节；键不同，
//! 因此磁盘/会话缓存是 16 条独立记录。冷态 = 删掉 16 个 `.wfc` 再重解码写回；
//! 热态 = 清空内存后仅从磁盘装载。OS page cache 未 drop（无 root），热态是
//! 「应用缓存冷、页缓存热」。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use yeban_app::waveform_cache;

fn arg_value(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next();
        }
    }
    None
}

fn main() {
    let cache = PathBuf::from(arg_value("--cache").expect("缺少 --cache"));
    let audio_path = PathBuf::from(arg_value("--audio").expect("缺少 --audio"));
    let tracks: usize = arg_value("--tracks")
        .unwrap_or_else(|| "16".to_owned())
        .parse()
        .expect("--tracks 不是整数");
    let repeat: usize = arg_value("--repeat")
        .unwrap_or_else(|| "5".to_owned())
        .parse()
        .expect("--repeat 不是整数");

    std::fs::create_dir_all(&cache).expect("建缓存目录");
    waveform_cache::set_cache_dir_override(Some(cache.clone()));

    let bytes = std::fs::read(&audio_path).expect("读音频");
    eprintln!(
        "[bench] audio={} bytes={} tracks={tracks} repeat={repeat} cache={}",
        audio_path.display(),
        bytes.len(),
        cache.display()
    );
    let keys: Vec<String> = (0..tracks)
        .map(|index| format!("{:064x}", index + 1))
        .collect();

    let mut cold = Vec::new();
    let mut warm = Vec::new();
    for rep in 0..repeat {
        for key in &keys {
            let _ = std::fs::remove_file(cache.join(format!("{key}.wfc")));
        }
        waveform_cache::clear();
        cold.push(measure(&keys, &bytes, &cache, rep, "cold"));

        waveform_cache::clear();
        warm.push(measure(&keys, &bytes, &cache, rep, "warm"));
    }

    let cold_median = median(&cold);
    let warm_median = median(&warm);
    println!(
        "SUMMARY cold_median_ms={:.3} warm_median_ms={:.3} delta_ms={:.3}",
        cold_median,
        warm_median,
        cold_median - warm_median
    );
}

fn measure(keys: &[String], bytes: &[u8], cache: &std::path::Path, rep: usize, mode: &str) -> f64 {
    let started = Instant::now();
    let mut miss_keys = Vec::new();
    for key in keys {
        if !waveform_cache::load_from_disk(key) {
            miss_keys.push(key.clone());
        }
    }
    let lookup = started.elapsed();

    // 磁盘查找单独计时；字节拷贝属于派发成本，单列，避免把 16×21MiB memcpy
    // 误记成「缓存查找」。
    let lookup_misses = miss_keys.len();
    let dispatch_started = Instant::now();
    if !miss_keys.is_empty() {
        let jobs = miss_keys
            .into_iter()
            .map(|key| (key, bytes.to_vec()))
            .collect();
        waveform_cache::spawn_batch(jobs);
    }
    let dispatch = dispatch_started.elapsed();

    let wait_started = Instant::now();
    while !waveform_cache::is_idle() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let wait = wait_started.elapsed();

    let projection_started = Instant::now();
    let mut peak_values = 0usize;
    for key in keys {
        let peaks = waveform_cache::peaks(key, 1024);
        if peaks.len() != 1024 {
            panic!("{key} 只有 {} 个峰", peaks.len());
        }
        peak_values += peaks.len();
    }
    let projection = projection_started.elapsed();
    let total = started.elapsed();

    let disk_files = keys
        .iter()
        .filter(|key| cache.join(format!("{key}.wfc")).is_file())
        .count();
    println!(
        "RESULT mode={mode} rep={} lookup_ms={:.3} dispatch_ms={:.3} decode_wait_ms={:.3} projection_ms={:.3} total_ms={:.3} hits={} misses={} disk_files={} peak_values={peak_values}",
        rep + 1,
        lookup.as_secs_f64() * 1000.0,
        dispatch.as_secs_f64() * 1000.0,
        wait.as_secs_f64() * 1000.0,
        projection.as_secs_f64() * 1000.0,
        total.as_secs_f64() * 1000.0,
        keys.len() - lookup_misses,
        lookup_misses,
        disk_files
    );
    total.as_secs_f64() * 1000.0
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|left, right| left.total_cmp(right));
    if sorted.is_empty() {
        0.0
    } else {
        sorted[sorted.len() / 2]
    }
}
