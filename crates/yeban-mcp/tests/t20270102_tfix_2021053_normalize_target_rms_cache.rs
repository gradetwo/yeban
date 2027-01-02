//! T-FIX-2021053：`render_master` 的 `normalize` ＋ `targetRmsDb` 同进程缓存回归。
//!
//! 复现黑盒：
//! - 先 `normalize:true + targetRmsDb:-6`，再纯 `normalize:true`，后者静默不生效；
//! - 反序先纯 `normalize:true`，再组合请求，回执 `normalize.applied:true` 而实际
//!   被 targetRmsDb 覆盖；
//! - 同一进程关闭/重开工程仍粘滞（预母带 PCM 缓存的键漏了 `targetRmsDb`）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use yeban_mcp::domain::{self, Domain};
use yeban_mcp::tools::ToolCall;
use yeban_model::container::write_project_container;

const RMS_TOLERANCE_DB: f64 = 0.5;

fn run_tool(domain: &mut Domain, name: &str, args: Value) -> Value {
    let call = ToolCall::from_params(Some(&json!({ "name": name, "arguments": args })))
        .expect("parse ToolCall");
    let plan = domain::plan(domain, &call).expect("plan tool");
    let resp = domain::apply(domain, plan).expect("apply tool");
    resp.to_value()["data"].clone()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "yeban-t20270102-2021053-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn open_demo(domain: &mut Domain, path: &Path) {
    let project = yeban_model::samples::demo_project();
    let assets: BTreeMap<_, _> = yeban_model::samples::demo_project_assets()
        .into_iter()
        .collect();
    let bytes = write_project_container(&project, &[], &assets).expect("write container");
    std::fs::write(path, bytes).expect("write project file");
    let _ = run_tool(
        domain,
        "yeban_open_project",
        json!({ "path": path.to_string_lossy() }),
    );
}

fn has_warning(resp: &Value, code: &str) -> bool {
    resp["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|w| w["code"].as_str() == Some(code))
}

fn peak_after(resp: &Value) -> f64 {
    resp["peak"]["after"]
        .as_f64()
        .expect("peak.after must be a number")
}

fn normalized_applied(resp: &Value) -> bool {
    resp["normalize"]["applied"]
        .as_bool()
        .expect("normalize.applied must be a bool")
}

fn render(domain: &mut Domain, path: &Path, normalize: bool, target_rms: Option<f64>) -> Value {
    let mut args = json!({
        "format": "wav",
        "durationSeconds": 2.0,
        "normalize": normalize,
        "path": path.to_string_lossy(),
    });
    if let Some(target) = target_rms {
        args["targetRmsDb"] = json!(target);
    }
    run_tool(domain, "yeban_render_master", args)
}

#[test]
fn tfix_2021053_normalize_target_rms_cache_sequences() {
    yeban_mcp::domain::render::clear_master_pcm_cache();
    let dir = scratch_dir("sequences");
    let project_path = dir.join("demo.yeban");
    let mut domain = Domain::new();
    open_demo(&mut domain, &project_path);

    let mut failures: Vec<String> = Vec::new();

    // 先取默认渲染的实测 RMS，选一个峰值上限内可达的 targetRmsDb（demo 夹具
    // 的 RMS 约 -15.4 dBFS，-6 会被 -1 dBFS 峰值上限拒绝，故动态选 +2 dB）。
    let baseline = render(&mut domain, &dir.join("baseline.wav"), false, None);
    let measured_rms = baseline["rms"]["measuredRmsDbfs"]
        .as_f64()
        .expect("baseline measuredRmsDbfs");
    let target_rms_db = measured_rms + 2.0;
    eprintln!("baseline measuredRmsDbfs={measured_rms:.6} targetRmsDb={target_rms_db:.6}");
    yeban_mcp::domain::render::clear_master_pcm_cache();

    // Phase A：同进程、同工程先组合再纯 normalize；随后关开工程再纯 normalize。
    let combo = render(
        &mut domain,
        &dir.join("a-combo.wav"),
        true,
        Some(target_rms_db),
    );
    let combo_peak = peak_after(&combo);
    eprintln!(
        "phaseA combo: applied={} trim={} peakAfter={combo_peak:.6} rms={}",
        normalized_applied(&combo),
        combo["normalize"]["truePeakTrimDb"],
        combo["rms"]["achievedRmsDbfs"]
    );
    if !has_warning(&combo, "normalizeIgnoredByTargetRmsDb") {
        failures.push(format!(
            "combo must warn normalizeIgnoredByTargetRmsDb: {combo}"
        ));
    }
    if normalized_applied(&combo) {
        failures.push(format!(
            "combo must disclose normalize.applied=false: {combo}"
        ));
    }
    if !combo["normalize"]["truePeakTrimDb"].is_null() {
        failures.push(format!(
            "combo must not report truePeakTrimDb: {}",
            combo["normalize"]["truePeakTrimDb"]
        ));
    }

    let pure_after_combo = render(&mut domain, &dir.join("a-pure.wav"), true, None);
    let pure_peak = peak_after(&pure_after_combo);
    eprintln!(
        "phaseA pure-after-combo: applied={} trim={} peakAfter={pure_peak:.6} comboPeak={combo_peak:.6}",
        normalized_applied(&pure_after_combo),
        pure_after_combo["normalize"]["truePeakTrimDb"],
    );
    if !normalized_applied(&pure_after_combo) {
        failures.push(format!(
            "pure normalize after combo must set normalize.applied=true (sticky cache): {pure_after_combo}"
        ));
    }
    if pure_peak <= combo_peak + 0.05 {
        failures.push(format!(
            "pure normalize after combo must raise peak above targetRms result ({pure_peak:.6} vs {combo_peak:.6})"
        ));
    }
    if has_warning(&pure_after_combo, "normalizeIgnoredByTargetRmsDb") {
        failures.push(format!(
            "pure normalize after combo must not warn targetRms override: {pure_after_combo}"
        ));
    }

    // 关闭/重开同一工程、同一 MCP Domain（同进程），缓存不得把组合态粘到纯 normalize。
    let _ = run_tool(&mut domain, "yeban_close_project", json!({}));
    let _ = run_tool(
        &mut domain,
        "yeban_open_project",
        json!({ "path": project_path.to_string_lossy() }),
    );
    let pure_after_reopen = render(&mut domain, &dir.join("a-reopen-pure.wav"), true, None);
    let reopen_peak = peak_after(&pure_after_reopen);
    eprintln!(
        "phaseA reopen pure: applied={} trim={} peakAfter={reopen_peak:.6}",
        normalized_applied(&pure_after_reopen),
        pure_after_reopen["normalize"]["truePeakTrimDb"],
    );
    if !normalized_applied(&pure_after_reopen) {
        failures.push(format!(
            "pure normalize after close/reopen must set normalize.applied=true: {pure_after_reopen}"
        ));
    }
    if (reopen_peak - pure_peak).abs() > 1e-4 {
        failures.push(format!(
            "close/reopen pure normalize peak changed: reopen={reopen_peak:.6} first={pure_peak:.6}"
        ));
    }
    if pure_after_reopen["masterDigest"] != pure_after_combo["masterDigest"] {
        failures.push(format!(
            "close/reopen pure normalize masterDigest differs: reopen={} first={}",
            pure_after_reopen["masterDigest"], pure_after_combo["masterDigest"]
        ));
    }

    // Phase B：反序——同进程同资产先纯 normalize，再组合请求。
    yeban_mcp::domain::render::clear_master_pcm_cache();
    let pure_first = render(&mut domain, &dir.join("b-pure.wav"), true, None);
    eprintln!(
        "phaseB pure-first: applied={} trim={} peakAfter={:.6}",
        normalized_applied(&pure_first),
        pure_first["normalize"]["truePeakTrimDb"],
        peak_after(&pure_first)
    );
    if !normalized_applied(&pure_first) {
        failures.push(format!(
            "pure normalize first must set normalize.applied=true: {pure_first}"
        ));
    }
    let combo_after_pure = render(
        &mut domain,
        &dir.join("b-combo.wav"),
        true,
        Some(target_rms_db),
    );
    let combo2_peak = peak_after(&combo_after_pure);
    eprintln!(
        "phaseB combo-after-pure: applied={} trim={} peakAfter={combo2_peak:.6} masterDigest={} rms={}",
        normalized_applied(&combo_after_pure),
        combo_after_pure["normalize"]["truePeakTrimDb"],
        combo_after_pure["masterDigest"],
        combo_after_pure["rms"]["achievedRmsDbfs"]
    );
    if !has_warning(&combo_after_pure, "normalizeIgnoredByTargetRmsDb") {
        failures.push(format!(
            "combo after pure must warn normalizeIgnoredByTargetRmsDb: {combo_after_pure}"
        ));
    }
    if normalized_applied(&combo_after_pure) {
        failures.push(format!(
            "combo after pure must disclose normalize.applied=false: {combo_after_pure}"
        ));
    }
    if !combo_after_pure["normalize"]["truePeakTrimDb"].is_null() {
        failures.push(format!(
            "combo after pure must not report truePeakTrimDb: {}",
            combo_after_pure["normalize"]["truePeakTrimDb"]
        ));
    }
    let achieved = combo_after_pure["rms"]["achievedRmsDbfs"]
        .as_f64()
        .expect("rms.achievedRmsDbfs");
    if (achieved - target_rms_db).abs() > RMS_TOLERANCE_DB {
        failures.push(format!(
            "combo after pure achieved RMS {achieved:.4} not within {RMS_TOLERANCE_DB} dB of {target_rms_db}"
        ));
    }
    if combo_after_pure["masterDigest"] != combo["masterDigest"] {
        failures.push(format!(
            "same project/asset combo must be cache-invariant across order: afterPure={} fresh={}",
            combo_after_pure["masterDigest"], combo["masterDigest"]
        ));
    }
    if (combo2_peak - combo_peak).abs() > 1e-4 {
        failures.push(format!(
            "same combo request peak changed after pure: afterPure={combo2_peak:.6} fresh={combo_peak:.6}"
        ));
    }

    let _ = std::fs::remove_dir_all(&dir);
    yeban_mcp::domain::render::clear_master_pcm_cache();
    assert!(
        failures.is_empty(),
        "T-FIX-2021053 normalize/targetRmsDb cache regressions:\n{}",
        failures.join("\n")
    );
}
