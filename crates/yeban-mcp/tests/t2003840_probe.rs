//! T-FIX-2003840 red/green probe: default acoustic drum flow must not report
//! success and then expose an unusable export when the sample pack is absent.
//!
//! red: empty sample-library root + repo SFZ text (nightly shape) ⇒ generation
//! must fail loudly and name the missing package.
//! green: the same SFZ tree installed under the library root with readable
//! sample headers ⇒ generation and `render_master` both succeed.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use yeban_decode::testfix::{FlacSpec, flac_constant};
use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-t2003840-{tag}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&dir).expect("create scratch");
        Self { dir }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn new_dispatcher(project_path: &Path) -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    let auth = format!("Bearer {}", dispatcher.expected_token().expose());
    let opened = call(
        &mut dispatcher,
        &auth,
        "yeban_open_project",
        json!({"path": project_path.display().to_string(), "create": true, "bpm": 120}),
    );
    assert_eq!(opened["status"], "success", "{opened}");
    (dispatcher, auth)
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    assert_eq!(
        outcome.error_code(),
        None,
        "{name} JSON-RPC error: {outcome:?}"
    );
    outcome.response.expect("response").result.expect("result")
}

fn generate_pop(dispatcher: &mut Dispatcher, auth: &str) -> Value {
    call(
        dispatcher,
        auth,
        "yeban_generate_drum_pattern",
        json!({"style": "pop", "autoMerge": true, "bars": 2, "seed": 0}),
    )
}

fn render(dispatcher: &mut Dispatcher, auth: &str, output: &Path) -> Value {
    call(
        dispatcher,
        auth,
        "yeban_render_master",
        json!({"path": output.display().to_string(), "format": "wav", "sampleRate": 48000}),
    )
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn copy_sfz_tree(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create sfz dir");
    for entry in fs::read_dir(src).expect("read sfz dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            copy_sfz_tree(&path, &dst.join(entry.file_name()));
        } else if path.extension().and_then(|e| e.to_str()) == Some("sfz") {
            fs::copy(&path, dst.join(entry.file_name())).expect("copy sfz");
        }
    }
}

fn walk_sfz(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("walk sfz dir") {
        let entry = entry.expect("walk entry");
        let path = entry.path();
        if path.is_dir() {
            walk_sfz(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("sfz") {
            out.push(path);
        }
    }
}

/// Write a mono 16-bit PCM WAV constant (header + one short tone).
fn constant_wav_bytes(frames: usize, sample_rate: u32, value: i16) -> Vec<u8> {
    let mut data = Vec::with_capacity(frames * 2);
    for _ in 0..frames {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&u32::try_from(36 + data.len()).expect("small").to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&u32::try_from(data.len()).expect("small").to_le_bytes());
    out.extend_from_slice(&data);
    out
}

/// Build a minimal but header-readable Virtuosity library: the real SFZ text
/// tree plus one valid FLAC constant per declared `sample=`. The probe only
/// reads file headers; the renderer reads the same tiny files.
fn install_test_library(scratch: &Scratch) -> PathBuf {
    let library = scratch.join("library");
    let kit = library.join("virtuosity-drums");
    copy_sfz_tree(&repo_root().join("assets/samples/virtuosity-drums"), &kit);

    let flac = flac_constant(
        &FlacSpec {
            sample_rate: 48_000,
            channels: 1,
            bits: 16,
            block_frames: 256,
            total_samples_override: None,
        },
        8,
        1_000,
    );
    let wav = constant_wav_bytes(2_048, 48_000, 1_000);
    let mut sfz_files = Vec::new();
    walk_sfz(&kit.join("Programs"), &mut sfz_files);
    let program_dir = kit.join("Programs");
    let mut created = BTreeSet::new();
    for sfz in sfz_files {
        let text = fs::read_to_string(&sfz).expect("read sfz text");
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix("sample=") else {
                continue;
            };
            let raw = rest.split_whitespace().next().unwrap_or("");
            if raw.is_empty() || raw == "*silence" {
                continue;
            }
            let target = program_dir.join(raw);
            if created.insert(target.clone()) {
                fs::create_dir_all(target.parent().expect("sample parent"))
                    .expect("create sample dir");
                if target.extension().and_then(|e| e.to_str()) == Some("wav") {
                    fs::write(&target, &wav).expect("write wav sample stub");
                } else {
                    fs::write(&target, &flac).expect("write flac sample stub");
                }
            }
        }
    }
    library
}

#[test]
fn repo_sfz_without_samples_fails_and_installed_pack_renders_green() {
    let scratch = Scratch::new("nightly");

    // RED B: repo checkout has the SFZ text but no sample bytes; library empty.
    let empty_library = scratch.join("empty-library");
    fs::create_dir_all(&empty_library).expect("empty library");
    // SAFETY: this integration test is the only reader of the variable in this
    // process during the red phase; no other thread reads it concurrently.
    unsafe { std::env::set_var("YEBAN_SAMPLE_LIBRARY", &empty_library) };

    let (mut dispatcher, auth) = new_dispatcher(&scratch.join("red.yeban"));
    let generated = generate_pop(&mut dispatcher, &auth);
    assert_eq!(
        generated["status"], "error",
        "empty sample library must fail at generation, not report success: {generated}"
    );
    assert_eq!(
        generated["error"]["code"], "RENDER_FAILED",
        "missing default kit must use the renderer's unreadable-sampler code: {generated}"
    );
    let data = &generated["error"]["data"];
    assert_eq!(data["reason"], "samplerUnreadable", "{generated}");
    assert_eq!(data["missingSfz"], false, "{generated}");
    assert_eq!(
        data["path"],
        yeban_theory::ACOUSTIC_KIT_SFZ_PATH,
        "{generated}"
    );
    assert_eq!(data["package"], "virtuosity-drums", "{generated}");
    assert!(
        data["missingCount"].as_u64().unwrap_or(0) > 0,
        "must name how many samples are missing: {generated}"
    );
    assert!(
        data["missingExamples"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "must name missing sample examples: {generated}"
    );
    assert!(
        data["nextSteps"]
            .as_array()
            .is_some_and(|steps| steps.iter().any(|step| step
                .as_str()
                .is_some_and(|text| text.contains("virtuosity-drums"))))
    );
    let query = call(&mut dispatcher, &auth, "yeban_query_project", json!({}));
    assert!(
        !query.to_string().contains("Acoustic Pop Drums"),
        "failed generation must not leave the drum track behind: {query}"
    );

    // GREEN: install the pack under the library root, then the same flow works.
    let library = install_test_library(&scratch);
    // SAFETY: the red-phase dispatcher is done with generation by now; the
    // green phase is sequential and no concurrent test in this binary reads it.
    unsafe { std::env::set_var("YEBAN_SAMPLE_LIBRARY", &library) };

    let (mut dispatcher, auth) = new_dispatcher(&scratch.join("green.yeban"));
    let generated = generate_pop(&mut dispatcher, &auth);
    assert_eq!(
        generated["status"], "success",
        "sample pack installed per library layout must let generation succeed: {generated}"
    );
    assert_eq!(
        generated["data"]["trackCreated"], true,
        "default acoustic flow must create a drum track: {generated}"
    );

    let output = scratch.join("green.wav");
    let rendered = render(&mut dispatcher, &auth, &output);
    assert_eq!(
        rendered["status"], "success",
        "sample pack installed must let render_master succeed: {rendered}"
    );
    let warnings = rendered["data"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(
        warnings
            .iter()
            .all(|warning| warning["sampleBlocking"] != true),
        "render must not carry blocking missing-sample warnings: {rendered}"
    );
    let sampler = rendered["data"]["sources"]
        .as_array()
        .and_then(|sources| {
            sources
                .iter()
                .find(|source| source["kind"] == "sfz-sampler")
        })
        .and_then(|source| source.get("sampler"))
        .expect("render reports the SFZ sampler source");
    assert!(
        sampler["decodedSamples"].as_u64().unwrap_or(0) > 0,
        "the installed pack must actually decode samples, not stay silent: {sampler}"
    );
    assert!(
        output.is_file(),
        "render output missing: {}",
        output.display()
    );
}
