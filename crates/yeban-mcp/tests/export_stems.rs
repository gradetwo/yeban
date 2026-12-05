//! ⭐ `ADR-0030`：**`yeban_export_stems` 的端到端判据** —— 一次调用出 N 条 32-bit Float 分轨。
//!
//! 缺口的形状（审计 `G9b`）：工具面只有母带，"每条轨一个 WAV"必须由调用方自己
//! 完成 `N × (克隆工程 → 只留一条轨 → yeban_render_master → 换文件名)`。
//! 本文件钉的就是"一次调用"这件事，以及它必须如实交代的代价与状态。
//!
//! ## 判据地图（ADR-0030 末尾登记的五条 + 参数面四条）
//!
//! | # | 判据 | 可被什么注入破坏 |
//! | :--- | :--- | :--- |
//! | 1 | **一次** `tools/call` 出 N 个文件，逐文件 `sha256` 从**盘上字节**读回 == 响应 | 又变成"只出母带"、响应抄内存字节而非盘上文件 |
//! | 2 | RIFF `fmt ` 的 `audioFormat == 3` 且 `bitsPerSample == 32`，`fact` chunk 存在，`bext` **不存在** | 拿 24-bit 整数母带冒充分轨 / 浮点漏 `fact`（坏文件） |
//! | 3 | 同一工程 `solo` / `mute` 前后：**文件名集合与逐文件 sha256 完全不变**（D4） | 照搬 `track_is_audible` 的门 ⇒ 批次随独听键漂移 |
//! | 4 | 第 2 条写失败：`IO_ERROR` + `completedStems` 长度 1 且**仍在盘上**、`failedTrackId` 如实、`orphanedFiles` 实测（D5） | "要么全有要么全无"的假话、静默删掉已写文件 |
//! | 5 | `stemsBasis.renders == N + 1` 且每条分轨 `frames` 相等（D3a 的基线那一次） | 报 `N` 制造免费的错觉 / 各条长度不齐 |
//! | 6 | `dryRun` 不落盘任何文件，预览给全部实测字节 | dryRun 真写盘 |
//! | 7 | `outDir` 缺失 ⇒ 协议层 `-32602`（schema 的 `required` 先拒）；不存在 ⇒ 写盘时创建并导出成功、`dryRun` 不创建；是文件 ⇒ `INVALID_PARAMETER_RANGE` | 在 `validate`（plan）里建目录 / 把文件当目录放行 |
//! | 8 | `trackIds` 筛选子集；陌生身份 ⇒ `TRACK_NOT_FOUND`（⛔ 不静默忽略） | 拼错的 ULID 被吞掉 |
//! | 9 | 文件名确定：同一工程两次导出**同名**；轨名里的 `/`、`..`、全角被清洗成安全字符，无目录穿越 | 直接把轨名当文件名 |
//!
//! ## 临时目录纪律
//!
//! 全部落在 `std::env::temp_dir()/<唯一子目录>`，[`Scratch`] 的 `Drop` 负责恢复权限并删除
//! —— **绝不污染仓库**。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::{
    ClipContent, ClipPlacement, ClipPoolEntry, EntityId, LoopConfig, MidiNote, RoutingEdge,
    RoutingKind, SampleRate, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_render::rf64::parse_container;

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// 一个临时目录，`Drop` 时恢复权限并删除。
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |delta| delta.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "yeban-mcp-stems-{}-{tag}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("建临时目录");
        Self { dir }
    }

    /// 工程文件落点（在 `scratch/project/`，与分轨目录 `scratch/stems/` 分开）。
    fn project_path(&self) -> PathBuf {
        let dir = self.dir.join("project");
        fs::create_dir_all(&dir).expect("建工程目录");
        dir.join("demo.yebanproject")
    }

    /// 分轨输出目录（**必须已存在** ⇒ 判据 7 的另一半）。
    fn stems_dir(&self) -> PathBuf {
        let dir = self.dir.join("stems");
        fs::create_dir_all(&dir).expect("建分轨目录");
        dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// 确定性 ULID（末 4 位是种子）。
fn id(seed: u32) -> EntityId {
    let text = format!("01J8ZR{:0>16}{seed:04}", 0);
    assert_eq!(text.len(), 26, "ULID 必须 26 字符");
    EntityId::from_str(&text).expect("合法 Crockford Base32 ULID")
}

/// 三条 MIDI 源轨（`Lead` = `id(2)` / `Pad` = `id(3)` / `Bass` = `id(4)`）汇入 Master。
///
/// 每条轨各一个 1 秒（1920 tick @ 120 BPM / 960 PPQ）的音符，音高不同 ⇒
/// **逐轨信号互不相同**：这是判据 3 的前提（若各条字节相同，"solo 不影响批次"
/// 会被"渲染的根本是同一份东西"冒充）。
fn three_track_project() -> YebanProjectV1 {
    let master = id(1);
    let mut project = YebanProjectV1 {
        id: id(999),
        title: "stem fixture".to_owned(),
        bpm: 120.0,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    project.metadata.created_at_unix_ms = 1_700_000_000_000;
    project.metadata.modified_at_unix_ms = 1_700_000_000_000;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    for (index, name) in ["Lead", "Pad", "Bass"].iter().enumerate() {
        let seed = u32::try_from(index).expect("夹具规模放得进 u32");
        let track = id(2 + seed);
        let clip = id(10 + seed);
        let placement = id(20 + seed);
        let note = id(30 + seed);
        let edge = id(40 + seed);
        let mut params = TrackV3 {
            id: track,
            name: (*name).to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        params.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: 1_920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let mut notes = BTreeMap::new();
        notes.insert(
            note,
            MidiNote::new(note, 0, 48 + u8::try_from(index * 12).expect("取模"), 1_920),
        );
        project.clip_pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: format!("{name}Clip"),
                content: ClipContent::Midi { notes },
            },
        );
        project.tracks.insert(track, params);
        project.routing_graph.edges.insert(
            edge,
            RoutingEdge {
                id: edge,
                source_node: track,
                destination_node: master,
                kind: RoutingKind::TrackToBus,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.routing_graph.nodes = vec![id(2), id(3), id(4), master];
    project
        .validate()
        .unwrap_or_else(|error| panic!("分轨夹具必须合法: {error}"));
    project
}

/// 注入夹具工程的分发器（`open_in_memory` 不碰文件系统）。
fn dispatcher_with(project: &YebanProjectV1, path: &Path) -> (Dispatcher, String) {
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(path.to_path_buf(), project.clone(), false)
        .expect("注入夹具工程");
    (dispatcher, auth)
}

/// 走真实 `tools/call` 管线。
fn call(dispatcher: &mut Dispatcher, auth: &str, arguments: Value) -> Value {
    let response = call_tool(dispatcher, auth, "yeban_export_stems", arguments);
    match (response.result, response.error) {
        (Some(result), None) => result,
        (None, Some(error)) => panic!("工具路径上不该有 JSON-RPC 错误: {error:?}"),
        other => panic!("result 与 error 必须恰好一个: {other:?}"),
    }
}

/// 同上，但**不拆包**：协议层（JSON-RPC）的拒绝也要能被断言。
///
/// 需要它是因为 `outDir` 是 schema 里的**必填**实参 —— 缺失时由参数校验层先拒
/// （`-32602`），请求根本走不到领域层，于是"参数问题"在这里有**两个合法的落点**。
fn call_raw(dispatcher: &mut Dispatcher, auth: &str, arguments: Value) -> yeban_mcp::Response {
    call_tool(dispatcher, auth, "yeban_export_stems", arguments)
}

/// 任意工具的 `tools/call`（不拆包）：`call` / `call_raw` 都是它的特化。
/// ⭐ T-FIX-1932：鼓总线判据要先调 `yeban_generate_drum_pattern` 生成 trap 鼓组。
fn call_tool(
    dispatcher: &mut Dispatcher,
    auth: &str,
    tool: &str,
    arguments: Value,
) -> yeban_mcp::Response {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "t",
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    outcome.response.expect("必须有响应")
}

/// 一次**成功**导出的便捷封装：返回响应的 `data`（失败直接把响应拍在断言里）。
fn export(dispatcher: &mut Dispatcher, auth: &str, out_dir: &Path, extra: Value) -> Value {
    let mut arguments = json!({"outDir": out_dir.display().to_string()});
    if let Value::Object(map) = &extra {
        let target = arguments.as_object_mut().expect("arguments 是对象");
        for (key, value) in map {
            target.insert(key.clone(), value.clone());
        }
    }
    let response = call(dispatcher, auth, arguments);
    assert_eq!(response["status"], "success", "导出必须成功: {response}");
    response["data"].clone()
}

/// 磁盘上这份文件的 SHA-256（**从字节读**，不是回抄响应）。
fn file_sha256(path: &Path) -> String {
    let bytes = fs::read(path).expect("读产物");
    yeban_model::AssetHash::of_bytes(&bytes).as_str().to_owned()
}

/// 目录里的全部条目名（排序）。
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("列目录")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// 响应里 `data.stems` / `data.completedStems` 这类数组的条目数（单位：条）。
fn array_len(value: &Value, key: &str) -> usize {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("`{key}` 必须是数组: {value}"))
        .len()
}

/// `fmt ` chunk 里的 `audioFormat`（u16 小端 = `fmt ` 负载的头两个字节）。
fn audio_format_tag(bytes: &[u8]) -> u16 {
    let parsed = parse_container(bytes).expect("容器必须可解析");
    for chunk in &parsed.chunks {
        if chunk.fourcc == *b"fmt " {
            let offset = chunk.payload_offset;
            return u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
        }
    }
    panic!("分轨容器必须有 `fmt ` chunk");
}

// ---------------------------------------------------------------------------
// 判据
// ---------------------------------------------------------------------------

/// 判据 1 + 2 + 5：**一次**调用出 3 个文件，逐文件哈希对得上盘上字节，容器是 IEEE 浮点 32-bit
/// 且带 `fact`、不带 `bext`，成本读数如实报 `N + 1` 次渲染。
#[test]
fn one_call_writes_every_track_as_a_32_bit_float_stem() {
    let scratch = Scratch::new("one-call");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);

    // 一次调用 ⇒ 目录里恰好 3 个 wav + 1 份 manifest（母带都不写）。
    let names = entries(&out_dir);
    assert_eq!(
        names,
        vec![
            "0001.Lead.wav",
            "0002.Pad.wav",
            "0003.Bass.wav",
            "stems-manifest.json"
        ],
        "一次调用必须出全部三条分轨与一份 manifest"
    );
    // manifest 内容：机器可读 JSON，每条 stem 的 trackId/轨名/文件名/sha256
    // 必须与响应逐项一致，且 sha256 必须对得上盘上 WAV 字节。
    assert_eq!(data["manifestFileName"], json!("stems-manifest.json"));
    let manifest_text =
        fs::read_to_string(out_dir.join("stems-manifest.json")).expect("读 manifest");
    let manifest: Value = serde_json::from_str(&manifest_text).expect("manifest 必须是 JSON");
    assert_eq!(manifest["format"], json!("yeban-stems-manifest"));
    assert_eq!(manifest["version"], json!(1));
    assert_eq!(manifest["stemCount"], json!(3));
    let manifest_stems = manifest["stems"].as_array().expect("manifest stems 是数组");
    assert_eq!(manifest_stems.len(), 3);
    for (manifest_row, response_row) in manifest_stems
        .iter()
        .zip(data["stems"].as_array().expect("stems 是数组"))
    {
        for key in ["trackId", "name", "fileName", "sha256", "bytes", "frames"] {
            assert_eq!(
                manifest_row[key], response_row[key],
                "manifest 的 {key} 必须与响应一致"
            );
        }
        let wav_path = out_dir.join(manifest_row["fileName"].as_str().expect("fileName"));
        assert_eq!(
            file_sha256(&wav_path),
            manifest_row["sha256"].as_str().expect("sha256"),
            "manifest 的 sha256 必须等于盘上 WAV 字节"
        );
    }
    assert_eq!(
        manifest["skippedTracks"][0]["reason"],
        json!("masterBusTrack"),
        "manifest 必须带跳过轨点名"
    );
    let stems = data["stems"].as_array().expect("stems 是数组");
    assert_eq!(stems.len(), 3);
    assert_eq!(data["partial"], json!(false));
    assert_eq!(data["auditionStateIgnored"], json!(true));
    assert_eq!(data["stemCount"], json!(3));

    // 逐文件 sha256 **从盘上读回**（响应抄内存字节而没写对文件，这里就红）。
    let mut bytes_total = 0_usize;
    for row in stems {
        let path = PathBuf::from(row["path"].as_str().expect("path 是字符串"));
        assert_eq!(
            file_sha256(&path),
            row["sha256"].as_str().expect("sha256 是字符串"),
            "回执的 sha256 必须等于盘上字节: {}",
            path.display()
        );
        let size = fs::metadata(&path).expect("stat").len() as usize;
        assert_eq!(
            size,
            usize::try_from(row["bytes"].as_u64().expect("bytes")).expect("usize"),
            "bytes 必须是磁盘上这份文件的真实字节数"
        );
        bytes_total += size;
        assert_eq!(row["bitDepth"], json!(32), "分轨位深是 32 [ARCH-DSP-003]");

        let bytes = fs::read(&path).expect("读产物");
        let parsed = parse_container(&bytes).expect("分轨必须是可解析的 RIFF/WAVE");
        assert!(parsed.format.is_float, "分轨容器必须是 IEEE 浮点");
        assert_eq!(parsed.format.bits_per_sample, 32);
        assert_eq!(parsed.format.channels, 2);
        assert_eq!(
            audio_format_tag(&bytes),
            3,
            "audioFormat 必须是 WAVE_FORMAT_IEEE_FLOAT"
        );
        // ⚠ 非 PCM 容器**必须**带 `fact`（`rf64.rs` 明确写着的容器规则）：漏了就是坏文件。
        assert!(
            parsed.chunks.iter().any(|chunk| chunk.fourcc == *b"fact"),
            "浮点容器缺 `fact` chunk"
        );
        // 分轨是素材，不是母带档案 ⇒ 不写 BWF 扩展块。
        assert!(parsed.bext.is_none(), "分轨不该带 bext");
    }
    assert_eq!(
        usize::try_from(data["bytesTotal"].as_u64().expect("bytesTotal")).expect("usize"),
        bytes_total,
        "bytesTotal 必须等于逐文件字节合计（单位：字节）"
    );

    // 成本读数：N + 1 次渲染（D3a），且每条分轨的帧数**齐平**（批次对齐的唯一含义）。
    assert_eq!(
        data["stemsBasis"]["renders"],
        json!(4),
        "3 条分轨 + 1 次基线渲染"
    );
    assert_eq!(data["stemsBasis"]["basisRender"], json!("projectWide"));
    let frames: Vec<u64> = stems
        .iter()
        .map(|row| row["frames"].as_u64().expect("frames"))
        .collect();
    assert!(!frames.is_empty(), "分轨清单必须非空（否则下面那条恒真）");
    assert!(
        frames.iter().all(|value| *value == frames[0]),
        "批次帧数必须齐平: {frames:?}"
    );
    assert_eq!(
        data["stemsBasis"]["audioFramesPerRender"].as_u64(),
        Some(frames[0]),
        "stemsBasis 报的帧数就是每条分轨实际用的那一个数"
    );
    assert_eq!(
        data["stemsBasis"]["sampleRate"].as_u64(),
        Some(48_000),
        "分轨采样率 = 工程采样率"
    );
    // 批次共用同一个 `creationTimestamp` ⇒ 同一批的分轨逐字节可互认（除轨道内容外）。
    assert_eq!(array_len(&data, "stems"), 3);
}

/// 判据 3：`solo` / `mute` **不影响批次**（D4）—— 文件名集合与逐文件 sha256 完全不变。
///
/// 这是本工具最容易被做坏的一条：照搬 `track_is_audible` 的门，批次内容就会随
/// 用户上一次按了哪个独听键而漂移，而分轨是给下游用的素材、不是试听快照。
#[test]
fn audition_state_does_not_change_the_batch() {
    let clean = Scratch::new("audition-clean");
    let soloed = Scratch::new("audition-solo");
    let clean_dir = clean.stems_dir();
    let solo_dir = soloed.stems_dir();

    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &clean.project_path());
    let before = export(&mut dispatcher, &auth, &clean_dir, Value::Null);

    // 同一份工程，但把 `Pad` 静音 + 给 `Bass` 独听。
    let mut project = three_track_project();
    project.tracks.get_mut(&id(3)).expect("Pad 在夹具里").mute = true;
    project.tracks.get_mut(&id(4)).expect("Bass 在夹具里").solo = true;
    let (mut dispatcher, auth) = dispatcher_with(&project, &soloed.project_path());
    let after = export(&mut dispatcher, &auth, &solo_dir, Value::Null);

    assert_eq!(
        entries(&clean_dir),
        entries(&solo_dir),
        "批次文件集合不得随独听键漂移"
    );
    let before_rows = before["stems"].as_array().expect("数组");
    let after_rows = after["stems"].as_array().expect("数组");
    assert_eq!(before_rows.len(), after_rows.len());
    for (left, right) in before_rows.iter().zip(after_rows) {
        assert_eq!(left["fileName"], right["fileName"]);
        assert_eq!(
            left["sha256"].as_str(),
            right["sha256"].as_str(),
            "同一条轨的分轨字节必须与试听状态无关: {}",
            left["fileName"]
        );
        assert_eq!(
            left["bytes"], right["bytes"],
            "批次字节数不得随 solo 前后变化"
        );
    }
    // 被静音的那条**照样出文件**，且如实回报它本来在工程里是静音的。
    let pad = after_rows
        .iter()
        .find(|row| row["name"] == json!("Pad"))
        .expect("Pad 必须有分轨");
    assert_eq!(pad["sourceMute"], json!(true), "sourceMute 要如实回读工程");
    assert!(
        pad["bytes"].as_u64().expect("bytes") > 0,
        "静音的轨也要有素材字节"
    );
    assert!(
        pad["sha256"].as_str() == before_rows[1]["sha256"].as_str(),
        "静音不得改变这一条的字节"
    );
    let bass = after_rows
        .iter()
        .find(|row| row["name"] == json!("Bass"))
        .expect("Bass 必须有分轨");
    assert_eq!(bass["sourceSolo"], json!(true));
    assert_eq!(after["auditionStateIgnored"], json!(true));
}

/// 判据 4：第 2 条落盘失败 ⇒ `IO_ERROR` + 如实的部分成功读数（D5）。
///
/// 注入方式：把中间那条轨命名成一个**超出文件名长度上限**的名字（300 个 `A`）。
/// 清洗只换字符、不截断 ⇒ 同目录临时文件的名字在 `create_new` 那一步就撞
/// `ENAMETOOLONG`，失败点**恰好**落在第二条的写盘上，而第 1 条已经原子落盘。
/// ⛔ 这不是"编一个错误码"，是一条真的写失败。
#[test]
fn the_second_stem_failing_reports_what_is_already_on_disk() {
    let scratch = Scratch::new("partial");
    let out_dir = scratch.stems_dir();
    let mut project = three_track_project();
    project.tracks.get_mut(&id(3)).expect("Pad 在夹具里").name = "A".repeat(300);

    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.project_path());
    let response = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": out_dir.display().to_string()}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"],
        json!("IO_ERROR"),
        "部分成功必须落在闭合联集内的码"
    );
    // ⛔ 不发明错误码：靠 `data.errorKind` 区分子类。
    let data = &response["error"]["data"];
    assert_eq!(data["errorKind"], json!("stemWriteFailed"));
    assert_eq!(data["failedTrackId"], json!(id(3).to_canonical_string()));
    assert_eq!(
        array_len(data, "completedStems"),
        1,
        "第 2 条失败 ⇒ 恰好 1 条已落盘"
    );
    assert_eq!(data["completedStems"][0]["name"], json!("Lead"));
    // 已写的那条**保留不删**（删用户盘上的文件比留一个如实的清单危险）。
    assert_eq!(
        entries(&out_dir),
        vec!["0001.Lead.wav".to_owned(), "stems-manifest.json".to_owned()],
        "只许留下已成功的第 1 条 + 一份可恢复 manifest, 不许有临时残留"
    );
    // T-FIX-2003176：部分成功必须留下可恢复索引，⛔ 不是只有一堆无 manifest 的 wav。
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("stems-manifest.json")).expect("manifest 必须落盘"),
    )
    .expect("manifest 是 JSON");
    assert_eq!(manifest["partial"], json!(true), "{manifest}");
    assert_eq!(manifest["stemCount"], json!(1), "{manifest}");
    assert_eq!(manifest["missingStems"], json!(2), "{manifest}");
    assert_eq!(
        manifest["resumeFrom"]["action"],
        json!("resumeMissingStems")
    );
    assert_eq!(
        file_sha256(&out_dir.join("0001.Lead.wav")),
        data["completedStems"][0]["sha256"]
            .as_str()
            .expect("sha256"),
        "保留下来的文件要能按回执校验回读"
    );
    // `orphanedFiles` 是**实测**：rename 从未成功 ⇒ 第 2 条没有留下文件，因此为空。
    assert_eq!(
        array_len(data, "orphanedFiles"),
        0,
        "没有残留就不许虚报: {data}"
    );
    // `resumeFrom` 给出"下一次只补剩下的"。
    let resume = &data["resumeFrom"];
    assert_eq!(
        resume["outDir"].as_str(),
        Some(out_dir.display().to_string().as_str())
    );
    let remaining = resume["trackIds"].as_array().expect("数组");
    assert_eq!(
        remaining.len(),
        2,
        "剩下 Pad + Bass 两条要能被点名补跑: {resume}"
    );
    assert_eq!(resume["trackIds"][0], json!(id(3).to_canonical_string()));
    assert_eq!(
        data["auditionStateIgnored"],
        json!(true),
        "部分失败的回执也必须说清批次口径"
    );
    assert_eq!(data["partial"], json!(true));
    assert_eq!(
        data["stemsBasis"]["renders"],
        json!(4),
        "失败的批次的成本读数照样如实"
    );
}

/// 判据 6：`dryRun` 一个字节都不写盘，预览里的字节数与真跑一致。
#[test]
fn dry_run_previews_measured_bytes_without_writing_any_file() {
    let scratch = Scratch::new("dry");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    let preview = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": out_dir.display().to_string(), "dryRun": true}),
    );
    assert_eq!(preview["status"], "success", "{preview}");
    assert_eq!(
        entries(&out_dir),
        Vec::<String>::new(),
        "dryRun 不得写任何文件"
    );
    // `dryRun` 的包络是**协议层**统一给的（`dispatch.rs` 的 `dry_run_result`），
    // 工具自己的实测预览住在 `data.preview` 里 —— 口径先例：
    // `tests/import_midi_tool.rs:146`、`tests/extension_tools.rs:1069`。
    let data = &preview["data"];
    assert_eq!(data["dryRun"], json!(true), "包络必须自述这是干跑");
    assert_eq!(data["stateUnchanged"], json!(true), "包络必须自述状态未变");
    let preview_data = &data["preview"];
    assert_eq!(preview_data["willWrite"], json!(true));
    assert_eq!(preview_data["written"], json!(false));
    assert_eq!(array_len(preview_data, "stems"), 3);
    assert_eq!(preview_data["stemsBasis"]["renders"], json!(4));

    // 预览的字节必须是**实测**：真跑之后逐文件哈希与预览一致。
    let rows = preview_data["stems"].as_array().expect("数组");
    export(&mut dispatcher, &auth, &out_dir, Value::Null);
    for row in rows {
        let path = out_dir.join(row["fileName"].as_str().expect("fileName"));
        assert_eq!(
            file_sha256(&path),
            row["sha256"].as_str().expect("sha256"),
            "预览的 sha256 必须就是真落盘的那份字节: {}",
            path.display()
        );
    }
}

/// 判据 7：`outDir` **缺失** ⇒ 协议层 `-32602`（schema 的 `required` 先拒）；
/// **不存在** ⇒ 写盘时创建、导出成功（B6，2026-11-14），但 `dryRun` 只预览
/// **不**创建（plan 只读契约）；**是文件** ⇒ 领域层 `INVALID_PARAMETER_RANGE`。
#[test]
fn out_dir_missing_is_created_at_write_time_but_a_file_is_refused() {
    let scratch = Scratch::new("outdir");
    let a_file = scratch.dir.join("a-file");
    fs::write(&a_file, b"x").expect("写一个文件");
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    // 缺失 ⇒ **协议层**先拒：`outDir` 是 schema 的必填实参，请求走不到领域层。
    // 口径先例：`tests/effect_contract.rs` 判据 ⑤（未知顶层实参 ⇒ `-32602`）。
    let response = call_raw(&mut dispatcher, &auth, json!({}));
    assert!(response.result.is_none(), "缺必填参数不得同时带 result");
    let error = response.error.expect("缺 outDir 必须是 JSON-RPC 层错误");
    assert_eq!(error.code, -32602, "缺必填参数是 INVALID_PARAMS");
    let detail = serde_json::to_string(&error.data).expect("错误 data 必须可序列化");
    assert!(
        detail.contains("outDir"),
        "报文必须点名缺的是哪个参数: {detail}"
    );
    assert!(
        !scratch.dir.join("stems").exists(),
        "被拒的调用不许留下任何目录（`Scratch::stems_dir` 本条没调过）"
    );

    // 不存在 ⇒ 先 `dryRun`：预览照常成功（照付 `N + 1` 次渲染），但目录
    // **不得**出现 —— 创建只发生在写盘口，`dryRun` 不走到那里。
    let would_be = scratch.dir.join("deep").join("nested");
    let preview = export(&mut dispatcher, &auth, &would_be, json!({"dryRun": true}));
    // `dryRun` 的实测预览住在 `data.preview` 里（判据 6 的口径先例），
    // ⛔ 不是真导出的 `data.stems` 形状。
    assert_eq!(
        array_len(&preview["preview"], "stems"),
        3,
        "预览必须报全部 3 条分轨: {preview}"
    );
    assert!(!would_be.exists(), "dryRun 不得创建 outDir（plan 只读）");

    // 不存在 ⇒ 真导出：写盘口 `create_dir_all`，目录与三条分轨都落地。
    let data = export(&mut dispatcher, &auth, &would_be, json!({}));
    assert_eq!(array_len(&data, "stems"), 3);
    assert!(would_be.is_dir(), "真导出必须创建 outDir");
    assert_eq!(
        entries(&would_be),
        vec![
            "0001.Lead.wav",
            "0002.Pad.wav",
            "0003.Bass.wav",
            "stems-manifest.json"
        ],
        "创建出的目录里必须恰好是三条分轨加一份 manifest"
    );

    // 是文件而不是目录 ⇒ 仍然响亮拒绝（B6 只放行"不存在"这一种）。
    let response = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": a_file.display().to_string()}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(response["error"]["code"], json!("INVALID_PARAMETER_RANGE"));
    assert_eq!(
        response["error"]["data"]["notADirectory"],
        json!(a_file.display().to_string()),
        "是文件的拒绝必须带 `notADirectory` 点名: {response}"
    );
}

/// 判据 8：`trackIds` 只导出点名的子集；陌生身份 ⇒ `TRACK_NOT_FOUND`（⛔ 不静默忽略）。
#[test]
fn track_ids_filters_the_batch_and_unknown_ids_fail_loudly() {
    let scratch = Scratch::new("filter");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    let data = export(
        &mut dispatcher,
        &auth,
        &out_dir,
        json!({"trackIds": [id(4).to_canonical_string()]}),
    );
    assert_eq!(
        entries(&out_dir),
        vec!["0003.Bass.wav", "stems-manifest.json"],
        "筛选只改**导出哪些**, 不改序号与命名（与全量导出同名才可互认）"
    );
    assert_eq!(array_len(&data, "stems"), 1);
    // 1 条分轨 + 1 次基线 = 2 次渲染。
    assert_eq!(data["stemsBasis"]["renders"], json!(2));
    // 选轨导出的 manifest 只含选中轨，且 request 如实回显筛选条件。
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(out_dir.join("stems-manifest.json")).expect("读 manifest"),
    )
    .expect("manifest 必须是 JSON");
    assert_eq!(manifest["stemCount"], json!(1));
    assert_eq!(
        manifest["stems"][0]["trackId"],
        json!(id(4).to_canonical_string())
    );
    assert_eq!(manifest["stems"][0]["fileName"], json!("0003.Bass.wav"));
    assert_eq!(
        manifest["request"]["trackIds"][0],
        json!(id(4).to_canonical_string())
    );

    let response = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": out_dir.display().to_string(), "trackIds": [id(77).to_canonical_string()]}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(response["error"]["code"], json!("TRACK_NOT_FOUND"));
    assert_eq!(
        array_len(&response["error"]["data"], "unknownTrackIds"),
        1,
        "陌生身份要点名回来: {}",
        response["error"]["data"]
    );
    assert_eq!(
        entries(&out_dir),
        vec!["0003.Bass.wav", "stems-manifest.json"],
        "被拒绝的调用不得改变已有产物"
    );
}

/// 空 `trackIds` 数组 ⇒ `INVALID_PARAMETER_RANGE` 响亮拒绝（⛔不当全部、⛔不当零条成功）。
#[test]
fn empty_track_ids_array_fails_loudly_and_writes_nothing() {
    let scratch = Scratch::new("empty-filter");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());
    let response = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": out_dir.display().to_string(), "trackIds": []}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(response["error"]["code"], json!("INVALID_PARAMETER_RANGE"));
    assert_eq!(
        entries(&out_dir),
        Vec::<String>::new(),
        "被拒绝的调用不得写任何文件（含 manifest）"
    );
}

/// 判据 9：文件名确定且不越出目录（清洗规则 D7）。
#[test]
fn file_names_are_deterministic_and_carry_no_path_from_the_track_name() {
    let scratch = Scratch::new("names");
    let out_dir = scratch.stems_dir();
    let mut project = three_track_project();
    project.tracks.get_mut(&id(2)).expect("Lead").name = "../../etc/passwd".to_owned();
    project.tracks.get_mut(&id(3)).expect("Pad").name = "鼓 组 / 主".to_owned();
    project.tracks.get_mut(&id(4)).expect("Bass").name = "...".to_owned();

    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.project_path());
    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    let names = entries(&out_dir);
    assert_eq!(
        names.iter().filter(|name| name.ends_with(".wav")).count(),
        3,
        "三条都要出 WAV 文件: {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "stems-manifest.json"),
        "目录里必须有 manifest: {names:?}"
    );
    // `/` 全被换成 `_` ⇒ 名字里不存在任何目录分隔；首尾的点号/下划线被剥掉。
    assert_eq!(
        data["stems"][0]["fileName"],
        json!("0001.etc_passwd.wav"),
        "相对路径前缀必须被清洗干净"
    );
    assert_eq!(
        data["stems"][1]["fileName"],
        json!("0002.鼓_组___主.wav"),
        "汉字是 Unicode 字母必须原样保留（D7 2026-11-13 修订）；空格与 `/` 逐个换 `_`"
    );
    assert_eq!(
        data["stems"][2]["fileName"],
        json!("0003.track.wav"),
        "只剩点号的名字确定回退成 `track`（序号消歧, ⛔ 不做隐式 ` (1)`）"
    );
    assert!(
        !scratch.dir.join("etc").exists() && !Path::new("/etc/passwd.wav").exists(),
        "分轨不得写到 outDir 之外"
    );
    let reported = usize::try_from(data["maxFileNameBytes"].as_u64().expect("maxFileNameBytes"))
        .expect("usize");
    assert!(
        reported
            >= names
                .iter()
                .filter(|name| name.ends_with(".wav"))
                .map(|name| name.len())
                .max()
                .expect("有 WAV 名字"),
        "maxFileNameBytes 必须覆盖最长的分轨文件名（manifest 不计入分轨文件名口径）"
    );

    // 同一工程再导一次（换一个目录）⇒ 逐字节同名同哈希。
    let again = scratch.dir.join("again");
    fs::create_dir_all(&again).expect("建第二个目录");
    let second = export(&mut dispatcher, &auth, &again, Value::Null);
    assert_eq!(entries(&again), names, "同一工程两次导出必须同名");
    for (left, right) in data["stems"]
        .as_array()
        .expect("数组")
        .iter()
        .zip(second["stems"].as_array().expect("数组"))
    {
        assert_eq!(left["fileName"], right["fileName"]);
        assert_eq!(left["sha256"], right["sha256"], "分轨必须确定性可重现");
    }
}

/// 主总线与**非源节点**的轨：⛔ 不静默丢，在 `skippedTracks` 里点名（D4）。
#[test]
fn master_and_bus_tracks_are_named_in_skips_instead_of_vanishing() {
    let scratch = Scratch::new("bus");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    let skipped = data["skippedTracks"].as_array().expect("数组");
    assert_eq!(
        skipped.len(),
        1,
        "夹具里只有主总线一条不出文件: {skipped:?}"
    );
    assert_eq!(skipped[0]["trackId"], json!(id(1).to_canonical_string()));
    assert_eq!(skipped[0]["name"], json!("Master"));
    assert_eq!(skipped[0]["reason"], json!("masterBusTrack"));
    assert_eq!(
        data["stemCount"],
        json!(3),
        "点名不等于丢轨：出文件的还是 3 条"
    );
}

/// 没有活跃工程 ⇒ `NO_ACTIVE_PROJECT`（与母带同一条前提闸门）。
#[test]
fn export_without_an_active_project_fails_as_no_active_project() {
    let scratch = Scratch::new("no-project");
    let out_dir = scratch.stems_dir();
    let token = BearerToken::generate().token;
    let auth = format!("Bearer {}", token.expose());
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    let response = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": out_dir.display().to_string()}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(response["error"]["code"], json!("NO_ACTIVE_PROJECT"));
    assert_eq!(entries(&out_dir), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// 判据 10 / 11（本支）：⭐ **流式落盘** —— 渲一条、写一条、释放一条
// ---------------------------------------------------------------------------

/// 判据 10：`export_streaming` 的产物与 `export` + `write` **逐字节相同**，
/// 且字节确实在写完之后被释放（`artifact.bytes` 为空、`bytes_len` 仍报真实大小）。
///
/// 为什么这条必须存在：流式路径的存在理由是"内存"，而内存优化的第一嫌疑就是
/// "顺手改了字节"。这条把"省下的只有内存"钉成可执行事实 —— 任一条字节不同就红。
#[test]
fn streaming_export_writes_the_same_bytes_and_releases_the_buffers() {
    use yeban_mcp::domain::stems::{self, StemRequest};

    let scratch = Scratch::new("stream-bytes");
    let project = three_track_project();
    let project_path = scratch.project_path();
    let deferred_dir = scratch.dir.join("deferred");
    let streamed_dir = scratch.dir.join("streamed");
    fs::create_dir_all(&deferred_dir).expect("建两阶段目录");
    fs::create_dir_all(&streamed_dir).expect("建流式目录");
    let assets: BTreeMap<yeban_model::AssetHash, Vec<u8>> = BTreeMap::new();
    let now_ms = 1_760_000_000_000;

    let deferred = stems::export(
        &project,
        &project_path,
        &StemRequest {
            out_dir: deferred_dir.clone(),
            track_ids: None,
            include_buses: false,
        },
        now_ms,
        &assets,
    )
    .expect("两阶段渲染");
    assert_eq!(
        deferred.stems.len(),
        3,
        "夹具三条轨都有摆放 ⇒ 三条都进 stems（空集会让下面的 `.all(` 断言真空通过）"
    );
    assert!(!deferred.streamed, "`export` 不该声称写过盘");
    assert!(
        deferred
            .stems
            .iter()
            .all(|row| !row.artifact.bytes.is_empty()),
        "两阶段路径的全部字节都留在内存里（那是它的成本，也是 dryRun 的前提）"
    );
    let in_memory: Vec<usize> = deferred.stems.iter().map(|row| row.bytes_len).collect();
    let names: Vec<String> = deferred
        .stems
        .iter()
        .map(|row| row.file_name.clone())
        .collect();
    stems::write(&deferred).expect("两阶段落盘");

    let streamed = stems::export_streaming(
        &project,
        &project_path,
        &StemRequest {
            out_dir: streamed_dir.clone(),
            track_ids: None,
            include_buses: false,
        },
        now_ms,
        &assets,
    )
    .expect("流式导出");
    assert_eq!(
        streamed.stems.len(),
        3,
        "流式路径与两阶段路径同数（空集会让下面的 `.all(` 断言真空通过）"
    );
    assert!(streamed.streamed, "`export_streaming` 必须标记已写穿");
    assert!(
        streamed
            .stems
            .iter()
            .all(|row| row.artifact.bytes.is_empty()),
        "写完之后字节必须被释放 —— 否则这个函数只是在原地踏步"
    );
    assert_eq!(
        streamed
            .stems
            .iter()
            .map(|row| row.bytes_len)
            .collect::<Vec<_>>(),
        in_memory,
        "`bytes_len` 是回执的唯一来源，⛔ 不能跟着 `artifact.bytes` 一起清零"
    );
    assert_eq!(
        streamed
            .stems
            .iter()
            .map(|row| row.file_name.clone())
            .collect::<Vec<_>>(),
        names,
        "两条路径的文件名必须一致"
    );

    for name in &names {
        let left = fs::read(deferred_dir.join(name)).expect("两阶段产物");
        let right = fs::read(streamed_dir.join(name)).expect("流式产物");
        assert_eq!(left, right, "{name}: 流式产物必须与两阶段逐字节相同");
        assert!(!right.is_empty(), "{name}: 不许写出空文件");
    }
    for row in &streamed.stems {
        assert_eq!(
            usize::try_from(fs::metadata(&row.path).expect("产物存在").len())
                .expect("放得进 usize"),
            row.bytes_len,
            "{}: 回执里的字节数必须是盘上文件的大小",
            row.file_name
        );
        assert_eq!(
            file_sha256(&row.path),
            row.artifact.sha256,
            "{}: 回执里的 sha256 必须能从盘上字节读回",
            row.file_name
        );
    }
    // ⭐ 写穿之后再调 `write` 是**空操作**（护栏：字节已释放，重写会写出 0 字节）。
    // 判据是"与**写前**的哈希相同"，⛔ 不是把读到的字节与它自己比 —— 后者恒真。
    let before: Vec<String> = names
        .iter()
        .map(|name| file_sha256(&streamed_dir.join(name)))
        .collect();
    stems::write(&streamed).expect("写穿后的 write 必须幂等");
    for (name, sha) in names.iter().zip(before) {
        assert_eq!(
            file_sha256(&streamed_dir.join(name)),
            sha,
            "{name}: 幂等写入不能动字节"
        );
    }
}

/// 判据 11：流式路径**中途失败**时，已写的保留、剩余的清点如实 —— 与两阶段的
/// D5 回执**逐字段相同**（`resumeFrom` 尤其：流式下它真的是"还没渲染"的那些）。
///
/// 失败注入手法与判据 4 相同：给第 2 条轨一个 300 字符的名字 ⇒ 文件名超长，
/// `rename` 报 `ENAMETOOLONG`。它不依赖文件权限，因此在 root 下同样会失败
/// （`chmod 0o555` 对 root 无效，见 `render_master` 里那条环境限制）。
#[test]
fn streaming_failure_keeps_completed_files_and_reports_the_true_remainder() {
    use yeban_mcp::domain::stems::{self, StemRequest};

    let scratch = Scratch::new("stream-fail");
    let mut project = three_track_project();
    project.tracks.get_mut(&id(3)).expect("Pad 在夹具里").name = "A".repeat(300);
    let project_path = scratch.project_path();
    let assets: BTreeMap<yeban_model::AssetHash, Vec<u8>> = BTreeMap::new();
    let now_ms = 1_760_000_000_000;

    let mut receipts = Vec::new();
    for (tag, streaming) in [("deferred", false), ("streamed", true)] {
        let out_dir = scratch.dir.join(tag);
        fs::create_dir_all(&out_dir).expect("建目录");
        let request = StemRequest {
            out_dir: out_dir.clone(),
            track_ids: None,
            include_buses: false,
        };
        let fault = if streaming {
            stems::export_streaming(&project, &project_path, &request, now_ms, &assets)
                .expect_err("第 2 条必须写失败")
        } else {
            let batch = stems::export(&project, &project_path, &request, now_ms, &assets)
                .expect("渲染成功");
            stems::write(&batch).expect_err("第 2 条必须写失败")
        };
        let data = match &fault {
            yeban_mcp::domain::error::Fault::Domain { data, .. } => {
                data.clone().expect("部分成功回执必须带 data")
            }
            other => panic!("期望领域失败, 实际 {other:?}"),
        };
        assert_eq!(data["errorKind"], json!("stemWriteFailed"), "{tag}");
        assert_eq!(
            array_len(&data, "completedStems"),
            1,
            "{tag}: 恰好 1 条已落盘"
        );
        assert_eq!(data["completedStems"][0]["name"], json!("Lead"), "{tag}");
        // 已成功的那条**真的在盘上**（两类路径都必须保留它）。
        assert_eq!(
            entries(&out_dir),
            vec!["0001.Lead.wav".to_owned(), "stems-manifest.json".to_owned()],
            "{tag}: 只许留下已成功的第 1 条 + 一份可恢复 manifest"
        );
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(out_dir.join("stems-manifest.json"))
                .expect("manifest 必须落盘"),
        )
        .expect("manifest 是 JSON");
        assert_eq!(manifest["partial"], json!(true), "{tag}: {manifest}");
        assert_eq!(manifest["missingStems"], json!(2), "{tag}: {manifest}");
        assert_eq!(
            manifest["resumeFrom"]["action"],
            json!("resumeMissingStems"),
            "{tag}: {manifest}"
        );
        assert_eq!(
            file_sha256(&out_dir.join("0001.Lead.wav")),
            data["completedStems"][0]["sha256"]
                .as_str()
                .expect("sha256"),
            "{tag}: 保留下来的文件要能按回执校验"
        );
        assert_eq!(
            array_len(&data, "orphanedFiles"),
            0,
            "{tag}: 没有残留就不许虚报"
        );
        receipts.push(data);
    }

    // ⭐ 两条路径的 D5 回执必须同形同值（除了 `stemsBasis.renders` 之外 ——
    //    两阶段渲了 4 条，流式渲到第 2 条就停了）。
    let (deferred, streamed) = (&receipts[0], &receipts[1]);
    for key in ["failedTrackId", "failedFileName", "partial"] {
        assert_eq!(deferred[key], streamed[key], "`{key}` 必须一致");
    }
    // `failedPath` 唯一的差别是**目录**（两个批次落在不同目录），文件名必须相同。
    assert_eq!(
        Path::new(deferred["failedPath"].as_str().expect("路径"))
            .file_name()
            .expect("文件名"),
        Path::new(streamed["failedPath"].as_str().expect("路径"))
            .file_name()
            .expect("文件名"),
        "`failedPath` 的文件名部分必须一致"
    );
    assert_eq!(
        deferred["resumeFrom"]["trackIds"], streamed["resumeFrom"]["trackIds"],
        "剩余清单必须一致（流式下它就是'还没渲染'的那些）"
    );
    assert_eq!(
        deferred["resumeFrom"]["trackIds"]
            .as_array()
            .expect("数组")
            .len(),
        2,
        "失败那条 + 后面那条 = 2"
    );
    assert!(
        streamed["stemsBasis"]["renders"].as_u64().expect("整数")
            < deferred["stemsBasis"]["renders"].as_u64().expect("整数"),
        "流式在失败处就停了 ⇒ 渲染次数必须更少（如实计价）"
    );
}

/// ⭐ P3⑥：样本峰值超过 0 dBFS 的轨，回执必须逐轨给 `peakWarning`；
/// 不超限的轨**没有这个键**（不是恒报，也不是报一个 `null`）。
///
/// 夹具 = 三轨工程里把 `Lead`（`id(2)`）的轨音量推到 +24 dB：合成器单音的
/// 原峰值是正数，×15.8 后必然越过满量程 ⇒ Lead 的样本峰值 > 1.0；
/// `Pad` / `Bass` 保持 0 dB、峰值 < 1.0。警告只许出现在 Lead 那一行，
/// 且警告不得改变产物（sha256 仍与盘上字节一致 —— 由既有判据同款读法核）。
#[test]
fn a_stem_above_full_scale_carries_a_peak_warning_and_quiet_stems_do_not() {
    let scratch = Scratch::new("peak-warning");
    let out_dir = scratch.stems_dir();
    let mut project = three_track_project();
    project
        .tracks
        .get_mut(&id(2))
        .expect("Lead 轨在夹具里")
        .volume_db = 24.0;
    project.validate().expect("推过满量程的夹具仍须合法");
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.project_path());

    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    let stems = data["stems"].as_array().expect("stems 是数组");
    assert_eq!(stems.len(), 3);
    for row in stems {
        let name = row["name"].as_str().expect("name 是字符串");
        if name == "Lead" {
            let warning = row["peakWarning"]
                .as_object()
                .unwrap_or_else(|| panic!("超 0 dBFS 的轨必须带 peakWarning: {row}"));
            assert_eq!(warning["code"], json!("peakAboveFullScale"));
            assert_eq!(warning["severity"], json!("warning"));
            assert_eq!(warning["blocking"], json!(false));
            assert_eq!(warning["bitDepth"], json!(32));
            let peak = warning["peak"].as_f64().expect("peak 是数字");
            assert!(peak > 1.0, "警告里的样本峰值必须真的超过满量程: {peak}");
            let peak_dbfs = warning["peakDbfs"].as_f64().expect("peakDbfs 是数字");
            assert!(peak_dbfs > 0.0, "peakDbfs 必须为正: {peak_dbfs}");
            // 警告只读不改：回执 sha256 仍须等于盘上字节。
            let path = PathBuf::from(row["path"].as_str().expect("path 是字符串"));
            assert_eq!(
                file_sha256(&path),
                row["sha256"].as_str().expect("sha256 是字符串"),
                "带警告的导出字节不得被警告改动"
            );
        } else {
            assert!(
                row.get("peakWarning").is_none(),
                "不超限的轨不得出现 peakWarning 键: {row}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 线 G ⑪（总线轨 stem 治本）：带总线路由的工程
// ---------------------------------------------------------------------------

/// 带总线路由的夹具：`Lead`/`Pad` → `RoomBus`（无 clip/采样器、推子 −6 dB）→ Master；
/// `Bass` 直达 Master（不喂总线）。总线轨的信号只存在于喂入边的求和里。
fn bus_project() -> YebanProjectV1 {
    let master = id(1);
    let bus = id(5);
    let mut project = YebanProjectV1 {
        id: id(998),
        title: "bus stem fixture".to_owned(),
        bpm: 120.0,
        master_bus_track_id: master,
        ..YebanProjectV1::default()
    };
    project.audio_config.sample_rate = SampleRate::Hz48000;
    project.metadata.created_at_unix_ms = 1_700_000_000_000;
    project.metadata.modified_at_unix_ms = 1_700_000_000_000;
    project.tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    project.tracks.insert(
        bus,
        TrackV3 {
            id: bus,
            name: "RoomBus".to_owned(),
            kind: TrackKind::Midi,
            volume_db: -6.0,
            ..TrackV3::default()
        },
    );
    // (轨, 名, 音高, 目的节点, 边 kind, 边种子)
    let routes = [
        (2_u32, "Lead", 60_u8, bus, RoutingKind::TrackToBus, 50_u32),
        (3, "Pad", 72, bus, RoutingKind::TrackToBus, 51),
        (4, "Bass", 36, master, RoutingKind::TrackToBus, 52),
    ];
    for (seed, name, pitch, destination, kind, edge_seed) in routes {
        let track = id(seed);
        let clip = id(10 + seed);
        let placement = id(20 + seed);
        let note = id(30 + seed);
        let mut params = TrackV3 {
            id: track,
            name: name.to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        };
        params.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: clip,
                start_tick: 0,
                duration_ticks: 1_920,
                loop_config: LoopConfig::default(),
                muted: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        let mut notes = BTreeMap::new();
        notes.insert(note, MidiNote::new(note, 0, pitch, 1_920));
        project.clip_pool.insert(
            clip,
            ClipPoolEntry {
                id: clip,
                name: format!("{name}Clip"),
                content: ClipContent::Midi { notes },
            },
        );
        project.tracks.insert(track, params);
        project.routing_graph.edges.insert(
            id(edge_seed),
            RoutingEdge {
                id: id(edge_seed),
                source_node: track,
                destination_node: destination,
                kind,
                gain_db: None,
                source_lane: None,
                dest_lane: None,
            },
        );
    }
    project.routing_graph.edges.insert(
        id(53),
        RoutingEdge {
            id: id(53),
            source_node: bus,
            destination_node: master,
            kind: RoutingKind::BusToMaster,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project.routing_graph.nodes = vec![id(2), id(3), id(4), bus, master];
    project
        .validate()
        .unwrap_or_else(|error| panic!("总线夹具必须合法: {error}"));
    project
}

/// 读回一个 32-bit Float WAV 的全部交错样本（从盘上字节解，不抄回执）。
fn float_samples(path: &Path) -> Vec<f32> {
    float_samples_of_bytes(&fs::read(path).expect("读分轨产物"))
}

/// 从容器字节解全部交错样本（`render::build` 只产字节不落盘，对照渲染走这条）。
fn float_samples_of_bytes(bytes: &[u8]) -> Vec<f32> {
    let parsed = parse_container(bytes).expect("容器可解析");
    assert!(parsed.format.is_float, "容器必须是浮点");
    bytes[parsed.data]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect()
}

/// ⭐ 线 G ⑪ 判据 1：总线轨**出文件**（不再被空判定/非源节点两道墙拦下），
/// 且只被主总线点名跳过；成本读数 = 4 条分轨 + 1 次基线。
#[test]
fn bus_track_gets_a_stem_and_only_the_master_is_skipped() {
    let scratch = Scratch::new("bus-stem");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&bus_project(), &scratch.project_path());

    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);

    // 合入调解（线 G＋线 F）：F 的 manifest（stems-manifest.json）与分轨同落 outDir，
    // 故期望清单含 manifest；与 F 本线判据（track_ids 等）同口径。
    assert_eq!(
        entries(&out_dir),
        vec![
            "0001.Lead.wav",
            "0002.Pad.wav",
            "0003.Bass.wav",
            "0004.RoomBus.wav",
            "stems-manifest.json"
        ],
        "总线轨必须与源轨一样出文件"
    );
    assert_eq!(data["stemCount"], json!(4));
    assert_eq!(
        data["stemsBasis"]["renders"],
        json!(5),
        "4 条分轨 + 1 次基线"
    );
    let skipped = data["skippedTracks"].as_array().expect("数组");
    assert_eq!(skipped.len(), 1, "只有主总线不出文件: {skipped:?}");
    assert_eq!(skipped[0]["reason"], json!("masterBusTrack"));
    let bus_row = data["stems"]
        .as_array()
        .expect("数组")
        .iter()
        .find(|row| row["name"] == json!("RoomBus"))
        .expect("RoomBus 必须在 stems 里")
        .clone();
    assert_eq!(bus_row["trackId"], json!(id(5).to_canonical_string()));
    // 总线 stem 必须非静音（喂入求和是真信号，不是占位空文件）。
    let samples = float_samples(&out_dir.join("0004.RoomBus.wav"));
    assert!(!samples.is_empty(), "总线 stem 必须有样本");
    let peak = samples.iter().fold(0.0_f32, |acc, s| acc.max(s.abs()));
    assert!(peak > 0.05, "总线 stem 峰值必须显著非零, 实测 {peak}");
}

/// ⭐ 线 G ⑪ 判据 2：总线 stem 的内容 == 混音中该总线的实际信号。
///
/// 对照组不用分轨自身的任何代码：把同一工程里**不喂总线**的 `Bass` 在工程
/// 数据里真静音，走 `render::build` 的母带路径（Float32 容器）渲染 —— 此刻
/// 主总线输出恒等于 RoomBus 的贡献。逐样本比对（容差 1e-6：两条路径的求和
/// 顺序差只许带来末位浮点差）。另加一条可加性核对：总线 stem ≈ Lead stem +
/// Pad stem（两条喂入轨的分轨本身也经总线推子到达主总线）。
#[test]
fn bus_stem_matches_the_bus_signal_in_the_mix() {
    use yeban_mcp::domain::render::{self, RenderRequest, SampleFormat, SampleLimits};

    let scratch = Scratch::new("bus-mix");
    let out_dir = scratch.stems_dir();
    let project = bus_project();
    let project_path = scratch.project_path();
    let (mut dispatcher, auth) = dispatcher_with(&project, &project_path);
    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    let frames = data["stems"][0]["frames"].as_u64().expect("frames");

    let bus_samples = float_samples(&out_dir.join("0004.RoomBus.wav"));
    let lead_samples = float_samples(&out_dir.join("0001.Lead.wav"));
    let pad_samples = float_samples(&out_dir.join("0002.Pad.wav"));
    assert_eq!(bus_samples.len(), lead_samples.len());
    assert_eq!(bus_samples.len(), pad_samples.len());

    // 可加性：总线 stem = 两条喂入轨经总线后的贡献之和。
    let mut max_add_diff = 0.0_f32;
    for (index, ((bus, lead), pad)) in bus_samples
        .iter()
        .zip(lead_samples.iter())
        .zip(pad_samples.iter())
        .enumerate()
    {
        let _ = index;
        max_add_diff = max_add_diff.max((bus - (lead + pad)).abs());
    }
    assert!(
        max_add_diff <= 1e-5,
        "总线 stem 必须等于喂入轨贡献之和, 最大逐样本差 {max_add_diff}"
    );

    // 与混音对照：Bass 真静音的工程走母带渲染路径，主总线输出 == 总线贡献。
    let mut reference_project = bus_project();
    reference_project
        .tracks
        .get_mut(&id(4))
        .expect("Bass 在夹具里")
        .mute = true;
    let assets: BTreeMap<yeban_model::AssetHash, Vec<u8>> = BTreeMap::new();
    let reference_path = scratch.dir.join("reference.wav");
    let artifact = render::build(
        &reference_project,
        &project_path,
        &RenderRequest {
            format_index: 0,
            sample_rate: reference_project.sample_rate(),
            normalize: false,
            frames: Some(frames),
            duration_seconds_bits: None,
            target_lufs_bits: None,
            mastering_clipper_bits: None,
            path: Some(reference_path.clone()),
            contributions: false,
            threads: None,
            sample_format: SampleFormat::Float32,
            sample_limits: SampleLimits::default(),
            start_tick: None,
            end_tick: None,
            adm: render::AdmMetadata::empty(),
        },
        1_760_000_000_000,
        &assets,
    )
    .expect("对照母带渲染必须成功");
    assert_eq!(artifact.frames, frames, "对照渲染帧数与分轨钉死帧数一致");
    let reference_samples = float_samples_of_bytes(&artifact.bytes);
    assert_eq!(reference_samples.len(), bus_samples.len());
    let mut max_mix_diff = 0.0_f32;
    for (bus, reference) in bus_samples.iter().zip(reference_samples.iter()) {
        max_mix_diff = max_mix_diff.max((bus - reference).abs());
    }
    assert!(
        max_mix_diff <= 1e-6,
        "总线 stem 必须与混音中该总线的实际信号逐样本一致, 最大差 {max_mix_diff}"
    );
}

/// ⭐ 线 G ⑪ 判据 3：不喂总线的轨改了内容，总线 stem **逐字节不变**
/// （旁路/直达信号不得漏进总线 stem）；该轨自己的 stem 必须随之改变
/// （证明改动真的生效，不是两次导出都渲染了同一份东西）。
#[test]
fn bus_stem_is_unchanged_when_a_non_feeder_track_changes() {
    let scratch = Scratch::new("bus-isolation");
    let first_dir = scratch.dir.join("first");
    let second_dir = scratch.dir.join("second");
    fs::create_dir_all(&first_dir).expect("建第一目录");
    fs::create_dir_all(&second_dir).expect("建第二目录");
    let project_path = scratch.project_path();

    let (mut dispatcher, auth) = dispatcher_with(&bus_project(), &project_path);
    export(&mut dispatcher, &auth, &first_dir, Value::Null);

    // Bass 的音高 36 → 40（只动不喂总线的那条轨的内容）。
    let mut variant = bus_project();
    let bass_clip = id(14);
    if let ClipContent::Midi { notes } = &mut variant
        .clip_pool
        .get_mut(&bass_clip)
        .expect("Bass 片段在夹具里")
        .content
    {
        for note in notes.values_mut() {
            note.pitch = 40;
        }
    }
    let (mut dispatcher, auth) = dispatcher_with(&variant, &project_path);
    export(&mut dispatcher, &auth, &second_dir, Value::Null);

    assert_eq!(
        file_sha256(&first_dir.join("0004.RoomBus.wav")),
        file_sha256(&second_dir.join("0004.RoomBus.wav")),
        "非喂入轨的内容变化不得进入总线 stem"
    );
    assert_eq!(
        file_sha256(&first_dir.join("0001.Lead.wav")),
        file_sha256(&second_dir.join("0001.Lead.wav")),
        "喂入轨自身未变 ⇒ 其分轨也不变（对照）"
    );
    assert_ne!(
        file_sha256(&first_dir.join("0003.Bass.wav")),
        file_sha256(&second_dir.join("0003.Bass.wav")),
        "Bass 自己的分轨必须随音高改变（改动生效的证据）"
    );
}

/// ⭐ T-FIX-62 / P1-D：目标文件已被占用 ⇒ `CONFLICT`（不是参数错误）。
///
/// 参数本身合法（目录存在、文件名由服务端派生），拒绝的理由是盘上现状
/// 与请求相撞 ⇒ 冲突类错误码 + `conflictingPaths` 点名；且整批拒绝必须
/// 在写任何字节之前发生 —— 既有文件逐字节不动。
#[test]
fn exporting_onto_existing_stem_files_is_a_conflict_not_a_parameter_error() {
    let scratch = Scratch::new("occupied");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    // 第一次导出成功、三条分轨落盘。
    let _ = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    let lead_before = file_sha256(&out_dir.join("0001.Lead.wav"));

    // 第二次同目录导出：目标全被占用 ⇒ 整批拒绝。
    let response = call(
        &mut dispatcher,
        &auth,
        json!({"outDir": out_dir.display().to_string()}),
    );
    assert_eq!(response["status"], "error", "{response}");
    assert_eq!(
        response["error"]["code"],
        json!("CONFLICT"),
        "占用冲突必须是 CONFLICT 类: {response}"
    );
    let paths = response["error"]["data"]["conflictingPaths"]
        .as_array()
        .expect("conflictingPaths 必须是数组");
    assert!(!paths.is_empty(), "必须点名冲突落点: {response}");
    assert_eq!(
        file_sha256(&out_dir.join("0001.Lead.wav")),
        lead_before,
        "冲突拒绝不得改动既有文件"
    );
}

/// T-FIX-2003536：中文名保留、同名轨靠序号去重且不覆盖、空名轨可读回退，
/// 且回执逐条列明每轨**实际落盘**的文件名。
///
/// 夹具三条源轨改为：两条同名中文「主唱」+ 一条只剩点号的空名轨。
/// 预期三个互不相同、各自落盘的 WAV：`0001.主唱.wav`、`0002.主唱.wav`、
/// `0003.track.wav`。同名轨的序号前缀是唯一判据（⛔ 不做隐式 ` (1)` 去重）。
#[test]
fn chinese_duplicate_and_empty_track_names_are_deduped_and_reported() {
    let scratch = Scratch::new("names-dedup");
    let out_dir = scratch.stems_dir();
    let mut project = three_track_project();
    project.tracks.get_mut(&id(2)).expect("Lead").name = "主唱".to_owned();
    project.tracks.get_mut(&id(3)).expect("Pad").name = "主唱".to_owned();
    project.tracks.get_mut(&id(4)).expect("Bass").name = "...".to_owned();

    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.project_path());
    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);

    // 1. 三条都要落盘，文件名互不相同 —— 同名轨不得互相覆盖。
    let wavs: Vec<String> = entries(&out_dir)
        .into_iter()
        .filter(|name| name.ends_with(".wav"))
        .collect();
    assert_eq!(
        wavs,
        vec!["0001.主唱.wav", "0002.主唱.wav", "0003.track.wav"],
        "中文名原样保留、同名靠序号去重、空名回退 track: {wavs:?}"
    );
    let unique: std::collections::BTreeSet<&String> = wavs.iter().collect();
    assert_eq!(unique.len(), wavs.len(), "文件名必须互不相同（不覆盖）");

    // 2. 每条都是有效、非空的 32-bit Float WAV（落盘核对，不是回抄响应）。
    for name in &wavs {
        let bytes = fs::read(out_dir.join(name)).expect("分轨文件必须存在");
        assert!(
            bytes.len() > 44,
            "{name} 必须是非空 WAV: {} 字节",
            bytes.len()
        );
        assert_eq!(&bytes[0..4], b"RIFF", "{name} 必须是 RIFF 容器");
        assert_eq!(&bytes[8..12], b"WAVE", "{name} 必须是 WAVE 容器");
        let sha = file_sha256(&out_dir.join(name));
        assert_eq!(sha.len(), 64, "{name} 的 sha256 必须是 64 位 hex");
    }

    // 3. 回执逐条列明每轨的实际落盘文件名，且与盘上集合一一对应。
    let stems = data["stems"].as_array().expect("stems 是数组");
    assert_eq!(stems.len(), 3, "三条源轨各出一条 stem: {data}");
    let reported: Vec<String> = stems
        .iter()
        .map(|row| {
            row["fileName"]
                .as_str()
                .expect("每条 stem 必须带 fileName")
                .to_owned()
        })
        .collect();
    let mut reported_sorted = reported.clone();
    reported_sorted.sort();
    assert_eq!(
        reported_sorted, wavs,
        "回执 fileName 必须与盘上实际文件一一对应: {reported:?} vs {wavs:?}"
    );

    // 4. 同名两条轨的字节各自独立存在（不是同一个文件被列两次）。
    assert!(
        out_dir.join("0001.主唱.wav").exists() && out_dir.join("0002.主唱.wav").exists(),
        "两条同名轨必须各自落盘"
    );
}

/// ⭐ T-FIX-1932：manifest 里的每条 stem 标 `trackKind`；字节互不重复时没有
/// `duplicateOf` 键；两条轨渲染字节逐字相同时，后来者在 manifest 里标出首条轨。
#[test]
fn manifest_marks_track_kind_and_duplicate_of() {
    let scratch = Scratch::new("manifest-kind");
    let out_dir = scratch.stems_dir();
    // 复本轨：与 Lead 同音（48）、同拍（0..1920）⇒ 渲染字节理应与 Lead 逐字节相同。
    let mut project = three_track_project();
    let mut twin = project.tracks.get(&id(2)).expect("Lead 在夹具里").clone();
    twin.id = id(7);
    twin.name = "LeadTwin".to_owned();
    project.tracks.insert(id(7), twin);
    project.routing_graph.nodes.push(id(7));
    project.routing_graph.edges.insert(
        id(47),
        RoutingEdge {
            id: id(47),
            source_node: id(7),
            destination_node: id(1),
            kind: RoutingKind::TrackToBus,
            gain_db: None,
            source_lane: None,
            dest_lane: None,
        },
    );
    project
        .validate()
        .unwrap_or_else(|error| panic!("复本轨夹具必须合法: {error}"));
    let (mut dispatcher, auth) = dispatcher_with(&project, &scratch.project_path());

    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    assert_eq!(data["stemCount"], json!(4));

    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(out_dir.join("stems-manifest.json")).expect("读 manifest"),
    )
    .expect("manifest 是合法 JSON");
    let batch = manifest["stems"].as_array().expect("数组");
    assert_eq!(batch.len(), 4, "四条源轨 ⇒ 四条 stem: {batch:?}");
    for row in batch {
        assert_eq!(
            row["trackKind"],
            json!("Midi"),
            "源轨的 trackKind 必须是 Midi: {row}"
        );
    }
    let lead = batch
        .iter()
        .find(|row| row["name"] == json!("Lead"))
        .expect("Lead 必须在 manifest 里");
    assert!(
        lead.get("duplicateOf").is_none(),
        "首条不许出现 duplicateOf: {lead}"
    );
    let twin_row = batch
        .iter()
        .find(|row| row["name"] == json!("LeadTwin"))
        .expect("LeadTwin 必须在 manifest 里");
    assert_eq!(
        twin_row["duplicateOf"],
        json!(id(2).to_canonical_string()),
        "复本轨必须标出首条轨（Lead）: {twin_row}"
    );
}

/// ⭐ T-FIX-1932：trap 预置生成的鼓总线（AuxReturn）缺省不导，且源鼓轨的 stem
/// 与它逐字节相同（证明"不导"没有丢信号 —— 总线只是源轨的复本）。
#[test]
fn generated_drum_aux_bus_is_skipped_by_default_and_never_duplicates_stem_bytes() {
    let scratch = Scratch::new("drum-aux-bus");
    let out_dir = scratch.stems_dir();
    let (mut dispatcher, auth) = dispatcher_with(&three_track_project(), &scratch.project_path());

    // 先在夹具工程里生成 trap 鼓组（新建 "Trap Drums" MIDI 鼓轨 + "Trap Drum Bus" AuxReturn 总线）。
    let generated = call_tool(
        &mut dispatcher,
        &auth,
        "yeban_generate_drum_pattern",
        json!({ "style": "trap", "autoMerge": true }),
    )
    .result
    .expect("必须有 result");
    assert_eq!(
        generated["status"],
        json!("success"),
        "生成 trap 鼓组必须成功: {generated}"
    );
    let bus_id = generated["data"]["busTrackId"]
        .as_str()
        .expect("trap 必须带鼓总线");
    let bus_track_id = EntityId::from_str(bus_id).expect("合法 bus id");

    // 缺省导出：鼓总线不占序号、不出文件，在 skippedTracks 里以 auxReturnBus 点名。
    let data = export(&mut dispatcher, &auth, &out_dir, Value::Null);
    let skipped = data["skippedTracks"].as_array().expect("数组");
    let bus_skip = skipped
        .iter()
        .find(|row| row["trackId"] == json!(bus_track_id.to_canonical_string()))
        .expect("鼓总线必须在 skippedTracks 里");
    assert_eq!(bus_skip["reason"], json!("auxReturnBus"));
    assert_eq!(bus_skip["name"], json!("Trap Drum Bus"));

    // 源鼓轨出了文件；且盘上不存在与它逐字节相同的文件（总线没有偷偷再出一份）。
    let stems = data["stems"].as_array().expect("数组");
    assert!(
        stems.iter().any(|row| row["name"] == json!("Trap Drums")),
        "源鼓轨必须在 stems 里: {stems:?}"
    );
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for name in entries(&out_dir) {
        if !name.ends_with(".wav") {
            continue;
        }
        let hash = file_sha256(&out_dir.join(&name));
        if let Some(first) = seen.insert(hash, name.clone()) {
            panic!("{name} 与 {first} 逐字节重复（鼓总线偷偷又出了一份 stem）");
        }
    }

    // 显式包含总线时它才出文件（includeBuses:true 的反向口径）。
    let out_dir2 = scratch.dir.join("stems-included");
    fs::create_dir_all(&out_dir2).expect("建第二输出目录");
    let data2 = export(
        &mut dispatcher,
        &auth,
        &out_dir2,
        json!({ "includeBuses": true }),
    );
    let stems2 = data2["stems"].as_array().expect("数组");
    assert!(
        stems2
            .iter()
            .any(|row| row["trackId"] == json!(bus_track_id.to_canonical_string())),
        "includeBuses:true 时鼓总线必须出文件: {stems2:?}"
    );
}
