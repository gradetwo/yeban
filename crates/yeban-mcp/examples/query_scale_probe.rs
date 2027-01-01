//! Measurement probe: query_project projection for 5000 scenes + 5000 tempo
//! map points + 5000 time-signature points, comparing limit=10 vs limit=5000.
//! Usage: cargo run -p yeban-mcp --example query_scale_probe

use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::json;
use yeban_mcp::domain::view;
use yeban_model::ids::deterministic_id;
use yeban_model::{SceneV3, TimeSignature, YebanProjectV1};

fn main() {
    let mut project = YebanProjectV1::default();
    project.scenes.clear();
    project.tempo_map.clear();
    project.time_signature_map.clear();
    for i in 1..=5000u64 {
        let id = deterministic_id(&format!("query-scale-scene:{i}"));
        project.scenes.insert(
            id,
            SceneV3 {
                id,
                name: format!("Scene {i}"),
                tempo: None,
                color: None,
                slots: BTreeMap::new(),
            },
        );
        project.tempo_map.insert(i * 4, 100.0 + (i % 50) as f64);
        project
            .time_signature_map
            .insert(i * 4, TimeSignature::default());
    }
    for limit in [10u64, 5000u64] {
        let args = json!({
            "fields": [
                "scenes",
                "tempo_map",
                "tempo_map_points",
                "time_signature_map",
                "time_signature_map_points"
            ],
            "limit": limit,
            "offset": 0
        });
        let query = view::parse(args.as_object().expect("object")).expect("parse query");
        let mut samples_ms = Vec::with_capacity(50);
        let mut bytes = 0usize;
        let mut scenes_returned = 0usize;
        let mut tempo_returned = 0usize;
        for _ in 0..50 {
            let started = Instant::now();
            let data = view::data(&project, &query).expect("view data");
            let serialized = serde_json::to_vec(&data).expect("serialize");
            samples_ms.push(started.elapsed().as_secs_f64() * 1000.0);
            bytes = serialized.len();
            scenes_returned = data["project"]["scenes"]
                .as_object()
                .map_or(0, serde_json::Map::len);
            tempo_returned = data["project"]["tempo_map"]
                .as_object()
                .map_or(0, serde_json::Map::len);
        }
        samples_ms.sort_by(|a, b| a.total_cmp(b));
        let p50 = samples_ms[samples_ms.len() / 2];
        let p95 = samples_ms[samples_ms.len() * 95 / 100];
        println!(
            "limit={limit} bytes={bytes} scenes_returned={scenes_returned} tempo_returned={tempo_returned} p50_ms={p50:.3} p95_ms={p95:.3}"
        );
    }
}
