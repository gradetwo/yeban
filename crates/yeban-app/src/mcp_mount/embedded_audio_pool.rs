//! ⭐ 任务单 `#292`：**内嵌 MCP 挂载必须把会话 CAS 池带进 `Domain`**。

use serde_json::{Value, json};

use yeban_mcp::security::Channel;
use yeban_model::{AssetHash, ClipPlacement, LoopConfig, Op, TrackKind};
use yeban_render::dither::PcmBuffer;
use yeban_render::rf64::PcmFormat;
use yeban_render::wav::write_plain_wav;

use super::embedded_digest::{
    END_TICK, FRAMES, SAMPLE_RATE, add_track, empty_project, fixed, mcp_pcm_payload,
};
use super::embedded_sfz_tools::{Scratch, call_tool};
use super::session_dispatcher;
use crate::import_audio::{AudioImportOptions, import_audio_file};
use crate::undo::{UndoPort, UndoSession};

/// 注入时钟（与内嵌装配的既有夹具同一个值）。
const NOW_MS: u64 = 1_760_000_000_000;
/// 素材帧数：1 秒 @ 48 kHz（工程末端 2 秒 ⇒ 后半截是静音，可用于段能量对账）。
const ASSET_FRAMES: usize = 48_000;
/// 24-bit 量化尺度 `2^(bits-1)`。
const I24_SCALE: f64 = 8_388_608.0;

/// 现造一份**后半截反相的常量电平** WAV（左右同值，峰 0.5）。
fn write_asset(scratch: &Scratch) -> std::path::PathBuf {
    let path = scratch.join("take.wav");
    let samples: Vec<f32> = (0..ASSET_FRAMES)
        .flat_map(|index| {
            let value = if index < ASSET_FRAMES / 2 { 0.5 } else { -0.5 };
            [value, value]
        })
        .collect();
    write_plain_wav(
        &path,
        &PcmFormat::float(2, SAMPLE_RATE, 32),
        &PcmBuffer::Float32(samples),
    )
    .expect("写夹具 WAV");
    path
}

/// 母带前 1 秒的**段 RMS**（24-bit 整数码 ⇒ `[-1,1)` 尺度）。
fn segment_rms(payload: &[u8]) -> f64 {
    let mut sum = 0.0_f64;
    let mut count = 0_u64;
    for chunk in payload.as_chunks::<3>().0 {
        let raw = i32::from_le_bytes([chunk[0], chunk[1], chunk[2], 0]);
        let extended = (raw << 8) >> 8; // 24-bit 符号扩展
        let value = f64::from(extended) / I24_SCALE;
        sum += value * value;
        count += 1;
    }
    assert!(count > 0, "母带必须带载荷");
    (sum / f64::from(u32::try_from(count).expect("样本数放得进 u32"))).sqrt()
}

/// 渲染一次：**内嵌装配**（生产符号）＋ `yeban_render_master`。
fn mount_and_render(
    project: &yeban_model::YebanProjectV1,
    assets: Vec<(AssetHash, Vec<u8>)>,
    scratch: &Scratch,
    tag: &str,
) -> Value {
    let session_path = scratch.join(&format!("{tag}.session.yeban"));
    let mut dispatcher = session_dispatcher(project, &session_path, false, assets)
        .expect("内嵌会话装配（生产路径的同一个符号）");
    let out = scratch.join(&format!("{tag}.master.wav"));
    let result = call_tool(
        &mut dispatcher,
        Channel::Http,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": SAMPLE_RATE,
            "frames": FRAMES,
            "normalize": false,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(result["status"], "success", "{tag}: 渲染必须成功: {result}");
    result
}

/// ⭐ 判据 ①②③④：GUI 导入的音频 ⇒ 经内嵌 MCP 导出 ⇒ 真的进母带。
#[test]
fn the_embedded_mount_carries_the_session_asset_pool_into_the_render() {
    let scratch = Scratch::new("292-pool");
    let wav = write_asset(&scratch);

    let mut project = empty_project();
    let track = add_track(&mut project, 2, TrackKind::Audio, "Audio");
    let session = UndoSession::open("<test:292>", "yeban-app", project, NOW_MS).expect("开会话");
    let port = UndoPort::new(session);
    let report = import_audio_file(&port, &wav, &AudioImportOptions::default(), NOW_MS)
        .expect("GUI 导入必须成功");
    port.replace_assets([(report.asset.clone(), report.bytes.clone())]);
    // ⭐ 资产索引已由导入本身在同一提交里声明（T-FIX-2015987：以前这里要
    // 另发一条 `Op::SetAsset` 手动补登，否则素材池永远「字节数未知」）。
    port.commit_ops(
        NOW_MS,
        "place imported audio clip",
        vec![Op::AddClipPlacement {
            track_id: track,
            placement: ClipPlacement {
                id: fixed(40),
                clip_id: report.clip_id,
                start_tick: 0,
                duration_ticks: END_TICK,
                loop_config: LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        }],
    )
    .expect("摆放必须被接受");

    let result = mount_and_render(&port.project(), port.assets(), &scratch, "with-pool");
    let data = &result["data"];

    assert_eq!(
        data["unsupported"],
        json!([]),
        "池被带进会话 ⇒ 不该再有 unsupported: {data}"
    );
    assert_eq!(data["audio"]["clipsRendered"], 1, "{data}");
    assert_eq!(data["audio"]["assets"][0]["bytesPresent"], true, "{data}");
    assert_eq!(data["sources"][0]["audioClipsUnrendered"], 0, "{data}");
    assert_eq!(data["sources"][0]["audioClips"], 1, "{data}");

    let payload = mcp_pcm_payload(&scratch.join("with-pool.master.wav"));
    let frames = payload.len() / 3 / 2;
    let head = segment_rms(&payload[..(frames.min(48_000) * 6)]);
    let tail = segment_rms(&payload[(frames.min(48_000) * 6)..]);
    println!(
        "### #292 导出读数: unsupported={} clipsRendered={} bytesPresent={} \
peakAfter={} sha256={} digest={} rms[0,1s)={head:.4} rms[1,2s)={tail:.6}",
        data["unsupported"],
        data["audio"]["clipsRendered"],
        data["audio"]["assets"][0]["bytesPresent"],
        data["peak"]["after"],
        data["sha256"],
        data["masterDigest"],
    );
    assert!(
        head > 0.1,
        "前 1 秒的段 RMS 只有 {head} —— 音频片段没进母带（只报了读数）"
    );
}

/// ⭐ 回归（T-FIX-2015987 / ISS-MXFM3N3S-CAC929）：GUI 导入 WAV 必须在同一提交里
/// 声明资产索引，否则素材池行永远「字节数未知」（`asset_pool_rows` 只读
/// `project.assets` 的 `byte_len`）。
#[test]
fn gui_audio_import_declares_the_asset_index_in_the_same_commit() {
    let scratch = Scratch::new("292-asset-index");
    let wav = write_asset(&scratch);

    let project = empty_project();
    let session =
        UndoSession::open("<test:292-index>", "yeban-app", project, NOW_MS).expect("开会话");
    let port = UndoPort::new(session);
    let report = import_audio_file(&port, &wav, &AudioImportOptions::default(), NOW_MS)
        .expect("GUI 导入必须成功");
    assert!(report.created, "首次导入必须新建片段");
    assert!(report.commit.is_some(), "新建片段必须有提交");

    let project = port.project();
    let meta = project.assets.get(&report.asset).unwrap_or_else(|| {
        panic!(
            "导入必须在同一提交里声明资产索引，否则素材池行永远「字节数未知」；实测索引键={:?}",
            project.assets.keys().collect::<Vec<_>>()
        )
    });
    assert_eq!(meta.hash, report.asset, "索引项必须自指");
    assert_eq!(
        meta.byte_len,
        u64::try_from(report.bytes.len()).expect("字节数放得进 u64"),
        "索引项的 byte_len 必须等于源字节长度"
    );
    assert_eq!(
        meta.license, "user-imported",
        "许可口径与 import_logic 的导入口径同款"
    );
    assert_eq!(
        meta.original_path, "take.wav",
        "original_path 只留文件名（⛔ 不把导入机的临时目录钉进工程）"
    );
    assert_eq!(
        meta.frames,
        Some(report.facts.frames),
        "帧数填本次解码实测值"
    );
    assert_eq!(
        meta.sample_rate,
        Some(report.facts.sample_rate),
        "采样率填本次解码实测值"
    );

    // ⭐ 幂等重导不重复建片段，但会修好修复前导入留下的缺失索引：先删索引
    // 模拟旧工程，再导一次同一份文件。
    let removed = meta.clone();
    port.commit_ops(
        NOW_MS,
        "simulate a pre-fix project without the asset index",
        vec![Op::RemoveAsset {
            asset_hash: report.asset.clone(),
            previous_asset: removed,
        }],
    )
    .expect("删索引必须被接受");
    assert!(
        !port.project().assets.contains_key(&report.asset),
        "索引必须已删掉"
    );
    let second = import_audio_file(&port, &wav, &AudioImportOptions::default(), NOW_MS)
        .expect("重导必须成功");
    assert!(!second.created, "同一份内容重导不得重复建片段");
    assert!(second.commit.is_some(), "修索引本身就是一次提交");
    assert_eq!(second.clip_id, report.clip_id, "重导必须复用同一片段");
    assert!(
        port.project().assets.contains_key(&report.asset),
        "重导必须把缺失的资产索引修回来"
    );
}

/// ⭐ 判据 ⑤：**无音频片段**的工程 ⇒ 带池与不带池的 `sha256` 相同。
#[test]
fn a_project_without_audio_clips_is_byte_identical_with_and_without_the_pool() {
    let scratch = Scratch::new("292-control");
    let wav = write_asset(&scratch);
    let bytes = std::fs::read(&wav).expect("读夹具 WAV");
    let hash = AssetHash::of_bytes(&bytes);
    let mut project = empty_project();
    let _track = add_track(&mut project, 2, TrackKind::Audio, "Audio");
    project.validate().expect("夹具合法");

    let carried = mount_and_render(&project, vec![(hash, bytes)], &scratch, "carried");
    let mut dispatcher = yeban_mcp::Dispatcher::new(
        yeban_mcp::security::BearerToken::generate().token,
        yeban_mcp::security::ScopeSet::all(),
        yeban_mcp::security::RunMode::Production,
    );
    dispatcher
        .domain_mut()
        .open_in_memory(scratch.join("empty.session.yeban"), project, false)
        .expect("空池会话");
    let out = scratch.join("empty.master.wav");
    let empty = call_tool(
        &mut dispatcher,
        Channel::Http,
        "yeban_render_master",
        json!({
            "format": "wav",
            "sampleRate": SAMPLE_RATE,
            "frames": FRAMES,
            "normalize": false,
            "path": out.display().to_string(),
        }),
    );
    assert_eq!(empty["status"], "success", "{empty}");

    let carried = &carried["data"];
    let empty = &empty["data"];
    assert_eq!(carried["unsupported"], json!([]), "{carried}");
    assert_eq!(
        carried["sha256"], empty["sha256"],
        "没有音频片段的工程不该因为池里有字节就改变母带字节"
    );
    assert_eq!(carried["masterDigest"], empty["masterDigest"]);
}
