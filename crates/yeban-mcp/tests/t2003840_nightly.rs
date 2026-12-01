//! T-FIX-2003840: the actual nightly package has `assets/samples/manifest.json`
//! only — no Virtuosity SFZ text and no sample bytes. The default kit must fail
//! loudly at generation and name the missing package, not bind a dead sampler.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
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

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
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

#[test]
fn nightly_manifest_only_shape_names_the_missing_sfz() {
    let scratch = Scratch::new("manifest-only");
    let nightly_root = scratch.join("nightly-root");
    fs::create_dir_all(nightly_root.join("assets/samples")).expect("asset root");
    fs::copy(
        repo_root().join("assets/samples/manifest.json"),
        nightly_root.join("assets/samples/manifest.json"),
    )
    .expect("copy manifest");
    let empty_library = scratch.join("empty-library");
    fs::create_dir_all(&empty_library).expect("empty library");

    // SAFETY: this test binary has one test; both variables are set before any
    // sample-root lookup and no other thread reads them.
    unsafe {
        std::env::set_var("YEBAN_ASSETS_ROOT", &nightly_root);
        std::env::set_var("YEBAN_SAMPLE_LIBRARY", &empty_library);
    }

    let (mut dispatcher, auth) = new_dispatcher(&scratch.join("nightly.yeban"));
    let generated = call(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({"style": "pop", "autoMerge": true, "bars": 2, "seed": 0}),
    );
    assert_eq!(
        generated["status"], "error",
        "manifest-only nightly shape must fail at generation: {generated}"
    );
    assert_eq!(
        generated["error"]["code"], "RENDER_FAILED",
        "default kit failure must use the renderer's loud code: {generated}"
    );
    let data = &generated["error"]["data"];
    assert_eq!(data["reason"], "samplerUnreadable", "{generated}");
    assert_eq!(data["path"], yeban_theory::ACOUSTIC_KIT_SFZ_PATH);
    assert_eq!(data["package"], "virtuosity-drums", "{generated}");
    assert_eq!(
        data["missingSfz"], true,
        "must say the SFZ itself is absent: {generated}"
    );
    assert_eq!(data["missingCount"], 0, "{generated}");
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
        "failed generation must not leave a dead sampler track: {query}"
    );
}
