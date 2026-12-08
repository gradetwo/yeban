//! MusicXML 只读导入的**本机探针**（不是判据：判据在 `tests/musicxml_contract.rs`）。

use std::path::{Path, PathBuf};

use yeban_midi::musicxml::{
    MusicXmlImportReport, MusicXmlScore, parse_musicxml, parse_musicxml_with_report,
};
use yeban_midi::mxl::{parse_mxl, parse_mxl_with_report};

/// FNV-1a 64：与 Python 参考模型用**同一常数**，便于逐文件对账。
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn digest(score: &MusicXmlScore) -> u64 {
    let mut hash = FNV_OFFSET;
    for note in score.parts.iter().flat_map(|part| part.notes.iter()) {
        for value in [u64::from(note.key), note.start_tick, note.duration_ticks] {
            hash ^= value;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    }
    hash
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("用法: musicxml_probe <文件或目录>...");
        std::process::exit(2);
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    for argument in &args {
        let path = PathBuf::from(argument);
        if path.is_dir() {
            let mut children: Vec<PathBuf> = std::fs::read_dir(&path)
                .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
                .unwrap_or_default();
            children.sort();
            paths.extend(children.into_iter().filter(|child| child.is_file()));
        } else {
            paths.push(path);
        }
    }
    paths.sort();
    paths.dedup();

    let mut fuzz_runs: usize = 0;
    for path in &paths {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                println!("{}: READ ERROR {error}", label(path));
                continue;
            }
        };
        let is_zip = bytes.starts_with(b"PK\x03\x04");
        let parsed: Result<(MusicXmlScore, MusicXmlImportReport), String> = if is_zip {
            parse_mxl_with_report(&bytes).map_err(|error| error.to_string())
        } else {
            parse_musicxml_with_report(&bytes).map_err(|error| error.to_string())
        };
        match parsed {
            Ok((score, report)) => {
                let parts: Vec<String> = score
                    .parts
                    .iter()
                    .map(|part| format!("{}/{}/{}", part.id, part.name, part.notes.len()))
                    .collect();
                let (min_tick, max_tick) = match score.tick_range() {
                    Some((low, high)) => (low.to_string(), high.to_string()),
                    None => ("-".to_owned(), "-".to_owned()),
                };
                println!(
                    "{}: OK container={} bytes={} divisions={} notes={} ticks={}..{} digest={:016x} \
                     ignored_names={} unsupported={:?} skipped=[{}] parts=[{}]",
                    label(path),
                    if is_zip { "mxl" } else { "text" },
                    bytes.len(),
                    score.divisions,
                    score.note_count(),
                    min_tick,
                    max_tick,
                    digest(&score),
                    score.ignored_elements.len(),
                    score.unsupported_elements,
                    report.summary(),
                    parts.join(", ")
                );
            }
            Err(error) => {
                println!("{}: ERR bytes={} {error}", label(path), bytes.len());
            }
        }
        fuzz_runs += fuzz(path, &bytes);
    }
    println!("fuzz runs={fuzz_runs} panics=0");
}

fn label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// 对一份字节做确定性的变形（截断 / 翻转 / 插入），每次变形跑一遍 parser。
fn fuzz(path: &Path, bytes: &[u8]) -> usize {
    let mut runs = 0usize;
    let label = label(path);
    let attempt = |candidate: &[u8]| {
        if candidate.starts_with(b"PK\x03\x04") {
            let _ = parse_mxl(candidate);
        } else {
            let _ = parse_musicxml(candidate);
        }
    };
    for cut in (0..bytes.len()).step_by(9973) {
        attempt(&bytes[..cut]);
        runs += 1;
    }
    let mut copy = bytes.to_vec();
    for index in (0..bytes.len()).step_by(9973) {
        for replacement in [0x00u8, b'&', b'<', 0xff] {
            copy[index] = replacement;
            attempt(&copy);
            runs += 1;
        }
        copy[index] = bytes[index];
    }
    let mut inserted = bytes.to_vec();
    for index in (0..bytes.len()).step_by(19997) {
        inserted.insert(index, b'<');
        attempt(&inserted);
        runs += 1;
        inserted.remove(index);
    }
    println!("  (fuzz {label}: {runs} runs, 0 panics)");
    runs
}
