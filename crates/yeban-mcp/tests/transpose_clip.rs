//! **`ADR-0034` 的判据**：`transposeClip` —— 整片段移调是**一条形态 → N 条 `Op::MoveNote`**
//! 的**展开**（缺的是**寻址粒度**，⛔ 不是新 `Op`）。
//!
//! 本文件钉住 `ADR-0034` D1…D5 的每一条可测断言，⛔ 复制 D4（段级目标调 /
//! in-scale 转调 / 平滑声部连接）—— 那三条是**待人类裁决**的规范缺口，
//! 本层的实现里⛔ 没有任何一处读 `key_signature`。
//!
//! | 判据 | 对象 | 读数 |
//! | :--- | :--- | :--- |
//! | [`transpose_clip_expands_into_one_move_per_note_in_a_single_batch`] | 一次 `yeban_edit_notes`（`autoMerge`） | `data.merge.appliedOps` == 片段的音符数 N ＋ `data.autoMerged: true` ＋ `commitModel: "proposalAutoMerged"` ＋ `data.merge.commit.message` 原样（`mergeCommitMessage` 的效果面，`ADR-0029` D1/D2：一个批 = 一次提交） |
//! | [`every_note_moves_in_pitch_and_nothing_moves_in_time`] | 合并后的 `query_project` | N 条 `pitch` 逐条 `+2`；`startTick` / `durationTicks` / `velocity` / 身份集合**逐字节不变**（D1：`deltaTick` 恒 0） |
//! | [`one_undo_step_reverts_the_whole_transposition`] | 一次 `yeban_undo` | 工程摘要**回到**合并前的值（D2：一步撤销，⛔ N 步） |
//! | [`an_out_of_range_note_rejects_the_whole_batch_without_partial_apply`] | `deltaPitch: 127`（或全零片段时的 `-128`） | `OUT_OF_RANGE` ＋ `data.noteId` ＋ 合并前后摘要一位不动（D3：整批拒绝，⛔ 部分应用） |
//! | [`the_payload_names_no_note_and_rejects_every_illegal_shape`] | 四种非法载荷 | `noteId` ⇒ `unknownTransposeClipField`；缺 `deltaPitch` / `2.5` ⇒ `INVALID_PARAMETER_RANGE`；`128` ⇒ `OUT_OF_RANGE`（D5） |
//! | [`an_empty_midi_clip_expands_to_zero_ops_and_is_not_an_error`] | 空 MIDI 片段的 `compile` | `Ok(vec![])`（D5：`appliedOps: 0` 是**合法**结果，⛔ 不是错误码） |
//! | [`the_form_is_published_on_both_surfaces`] | `tools/list` 的 `ops.items` 分支 | `additionalProperties: false` ＋ `x-envelope.clipId: "required"` ＋ `deltaPitch` 的 `±128` 界（D1 的发布面） |
//! | [`absent_auto_merge_on_edit_notes_proposes_without_merging`] | 两支：不给 `autoMerge` / 给 `false` | 两份回执**同形**（`pendingMerge: true` ＋ 无 `autoMerged` ＋ 无 `merge` ＋ `commitModel: "proposal"`）＋ 音符一位没动 ＋ 留一条 open 提案（`ADR-0029` D2 的缺省侧） |
//! | [`absent_create_on_edit_notes_edits_the_existing_clip_without_new_material`] | 不给 `create` | 片段池条数一位不变 ＋ 既有片段的音符**真的**被改（缺省 = 改既有，⛔ 新建） |
//! | [`absent_placement_on_edit_notes_leaves_the_timeline_untouched`] | 不给 `placement` | 全部摆放逐字段整表不变 ＋ 同一批的音符编辑真的落地（缺省 = ⛔ 摆放） |
//! | [`absent_merge_commit_message_on_edit_notes_falls_back_to_the_proposal_id`] | 不给 `mergeCommitMessage`（`autoMerge: true`） | `data.merge.commit.message` == `"merge proposal {proposalId}"`（缺省文案的唯一真相是同一份回执里的身份） |
//!
//! 复跑读数：`cargo test -p yeban-mcp --test transpose_clip -- --nocapture`

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Value, json};

use yeban_mcp::dispatch::Dispatcher;
use yeban_mcp::domain::notes::{
    ENVELOPE_CLIP_KINDS, NOTE_LEVEL_KINDS, TRANSPOSE_CLIP_FIELDS, TRANSPOSE_CLIP_KIND, compile,
    parse_ops,
};
use yeban_mcp::security::{BearerToken, Channel, RunMode, ScopeSet};
use yeban_model::{ClipContent, EntityId, TrackKind, YebanProjectV1};

/// 注入规范样本工程的分发器（与 `tests/trap_179.rs` 同一形状）。
fn dispatcher() -> (Dispatcher, String, YebanProjectV1) {
    let token = BearerToken::generate().token;
    let authorization = format!("Bearer {}", token.expose());
    let project = yeban_model::samples::filled_project();
    let mut dispatcher = Dispatcher::new(token, ScopeSet::all(), RunMode::Production);
    dispatcher.domain_mut().set_now_ms(1_760_000_000_000);
    dispatcher
        .domain_mut()
        .open_in_memory(
            PathBuf::from("/tmp/yeban-transpose-clip.yeban"),
            project.clone(),
            false,
        )
        .expect("注入规范工程");
    (dispatcher, authorization, project)
}

/// 走 `tools/call` 并返回带内 `ToolResponse`（成功或领域失败）。
macro_rules! mcp {
    ($d:expr, $a:expr, $name:expr, $args:expr $(,)?) => {
        call(&mut $d, &$a, $name, $args)
    };
}

fn call(dispatcher: &mut Dispatcher, auth: &str, name: &str, arguments: Value) -> Value {
    let line = json!({
        "jsonrpc": "2.0",
        "id": "transpose-clip",
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    })
    .to_string();
    let outcome = dispatcher.handle_line(Channel::Http, Some(auth), &line);
    let response = outcome.response.expect("必须有响应");
    assert!(
        response.error.is_none(),
        "{name} 不该有 JSON-RPC 层错误: {:?}",
        response.error
    );
    response.result.expect("必须有 result")
}

/// 一条音符的逐字段读数（**前后同一形状**，因此可以整条比较）。
///
/// 单位：`(身份, start_tick, pitch, duration_ticks, velocity)`。模型的 serde 键名是
/// 蛇形、`ClipContent` 是外标签 ⇒ 本文件的**两份**读数都走**类型**（`YebanProjectV1`
/// 的反序列化对偶 / `MidiNote` 的字段），⛔ 从响应里猜 JSON 字段名。
/// 命名成结构体⛔ 用五位元组：clippy 的 `type_complexity` 在 `-D warnings` 下会
/// 直接把 `Vec<(String, u64, u8, u64, u8)>` 报成编译错误（本轮实测第二条红）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct NoteRow {
    id: String,
    start_tick: u64,
    pitch: u8,
    duration_ticks: u64,
    velocity: u8,
}

/// 样本里**音符最多**的 MIDI 片段：`(音轨身份, 片段身份, 逐音符读数)`。
///
/// 取"最多"是为了让 `appliedOps == N` 这条读数⛔ 恰好落在 1 上（N=1 时
/// "展开"与"一条 `move`"看不出区别）。
fn midi_target(project: &YebanProjectV1) -> (EntityId, EntityId, Vec<NoteRow>) {
    let entry = project
        .clip_pool
        .values()
        .filter(|entry| entry.content.notes().is_some())
        .max_by_key(|entry| entry.content.notes().map_or(0, |notes| notes.len()))
        .expect("样本里必须有带音符的 MIDI 片段");
    let mut rows: Vec<NoteRow> = entry
        .content
        .notes()
        .expect("上面筛过")
        .iter()
        .map(|(id, note)| NoteRow {
            id: id.to_canonical_string(),
            start_tick: note.start_tick,
            pitch: note.pitch,
            duration_ticks: note.duration_ticks,
            velocity: note.velocity,
        })
        .collect();
    rows.sort();
    let track_id = *project
        .tracks
        .iter()
        .find(|(_, track)| {
            track
                .clips
                .values()
                .any(|placement| placement.clip_id == entry.id)
        })
        .or_else(|| {
            project
                .tracks
                .iter()
                .find(|(_, track)| track.kind == TrackKind::Midi)
        })
        .expect("样本里必须有能寻址到该片段的音轨（或一条 MIDI 轨）")
        .0;
    (track_id, entry.id, rows)
}

/// 用 `query_project` 读回**完整工程文档**（`YebanProjectV1`）。
///
/// ⭐ T-FIX-366 之后默认视图是**稀疏**的：`clip_pool` 只给摘要（`content` 缺失），
/// 直接反序列化不成完整工程（`missing field 'content'`）。全量音符必须显式请求
/// `clip_pool.full`（工具 `fields` 选择器写法），再把全量池子叠回稀疏文档上 ——
/// 稀疏默认本身不动（它仍是 `yeban_query_project` 的缺省语义）。
fn read_full_project(auth: &str, dispatcher: &mut Dispatcher) -> YebanProjectV1 {
    let view = call(dispatcher, auth, "yeban_query_project", json!({}));
    assert_eq!(view["status"], "success", "{view}");
    let full = call(
        dispatcher,
        auth,
        "yeban_query_project",
        json!({"fields": ["clip_pool.full"]}),
    );
    assert_eq!(full["status"], "success", "{full}");
    let mut document = view["data"]["project"].clone();
    document["clip_pool"] = full["data"]["project"]["clip_pool"].clone();
    serde_json::from_value(document).expect("视图必须能读回模型类型")
}

/// 从 `query_project` 里读一条片段的逐音符读数（与 [`midi_target`] 同一形状）。
///
/// ⚠ 读数口径 = **把工具返回的 `data.project` 用模型自己的反序列化器读回类型**，
/// ⛔ 从响应里猜 JSON 字段名（`start_tick` 还是 `startTick`、`"Midi"` 那层标签）。
/// 而容器层的双向对偶就是 `YebanProjectV1` 的 serde —— 用它，字段名不会漂移。
/// 全量读数走 [`read_full_project`]（默认视图稀疏，见该函数）。
fn read_back(auth: &str, dispatcher: &mut Dispatcher, clip: &EntityId) -> Vec<NoteRow> {
    let document = read_full_project(auth, dispatcher);
    let notes = document
        .clip_pool
        .get(clip)
        .unwrap_or_else(|| panic!("片段 {clip} 必须还在池里"))
        .content
        .notes()
        .unwrap_or_else(|| panic!("片段必须是 MIDI 且带音符表: {clip}"));
    let mut rows: Vec<NoteRow> = notes
        .iter()
        .map(|(id, note)| NoteRow {
            id: id.to_canonical_string(),
            start_tick: note.start_tick,
            pitch: note.pitch,
            duration_ticks: note.duration_ticks,
            velocity: note.velocity,
        })
        .collect();
    rows.sort();
    rows
}

/// ⭐ 判据 1（D1 + D2）：**一条形态展开成 N 条 `Op::MoveNote`，全在同一个批里**。
#[test]
fn transpose_clip_expands_into_one_move_per_note_in_a_single_batch() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, rows) = midi_target(&project);
    let want = rows.len();
    assert!(
        want > 1,
        "夹具片段必须至少两个音符, 否则测不到展开: {rows:?}"
    );

    let merged = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2}],
            "autoMerge": true,
            "mergeCommitMessage": "整片段 +2 半音",
        }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    // ⚠ `edit_notes` + `autoMerge` 的回执是**两段式**（`ADR-0029` D3）：合并的那半
    // 挂在 `data.merge` 里（`domain/mod.rs:4275`），顶层只有 `data.autoMerged`。
    assert_eq!(merged["data"]["autoMerged"], true, "{merged}");
    assert_eq!(
        merged["data"]["merge"]["merged"], true,
        "一个批 ⇒ 一次提交: {merged}"
    );
    assert_eq!(
        merged["data"]["merge"]["appliedOps"]
            .as_u64()
            .expect("appliedOps") as usize,
        want,
        "`appliedOps` 必须**恰好**等于片段的音符数（一条形态 → N 条 `Op`）"
    );
    // ⭐ `mergeCommitMessage` 的**效果面**（此前全库只证了 `yeban_propose_section` 那一侧）：
    // 值必须原样进合并提交，⛔ 退化成缺省的 `"merge proposal {id}"`。
    assert_eq!(
        merged["data"]["merge"]["commit"]["message"],
        json!("整片段 +2 半音"),
        "`mergeCommitMessage` 必须原样进 `edit_notes` 的合并提交: {merged}"
    );
    // `ADR-0032`：回执自述提交模型。`edit_notes` 是提案类, `autoMerge` 后是
    // `proposalAutoMerged` —— ⛔ 不是 `direct`（那是 `edit_automation` 那一族）。
    assert_eq!(
        merged["data"]["commitModel"], "proposalAutoMerged",
        "{merged}"
    );
    println!(
        "### 逐字：N = {want} / appliedOps = {} / title = {}",
        merged["data"]["merge"]["appliedOps"], merged["data"]["proposal"]["title"]
    );
}

/// ⭐ 判据 2（D1）：**只动音高、⛔ 动时间**，且身份集合一位不变。
#[test]
fn every_note_moves_in_pitch_and_nothing_moves_in_time() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, rows) = midi_target(&project);
    // R93：`midi_target` 只要求"有音符表"（`is_some`），⛔ 要求**非空** ⇒ 空片段时
    // 下面的 `before.len() == rows.len()` 是 0 == 0，`zip` 循环零次迭代 ⇒ 恒绿。
    assert!(
        !rows.is_empty(),
        "夹具片段必须有音符, 否则逐条对齐与 +2 半音的断言会在空集上恒绿: {rows:?}"
    );
    let before = read_back(&auth, &mut dispatcher, &clip);
    assert_eq!(before.len(), rows.len(), "读数口径必须与夹具一致");

    mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2}],
            "autoMerge": true,
        }),
    );
    let after = read_back(&auth, &mut dispatcher, &clip);

    assert_eq!(
        after.len(),
        before.len(),
        "移调⛔ 增删音符: 前 {} 条 / 后 {} 条",
        before.len(),
        after.len()
    );
    for (before_row, after_row) in before.iter().zip(&after) {
        assert_eq!(before_row.id, after_row.id, "身份必须逐条对齐（⛔ 换 id）");
        assert_eq!(
            before_row.start_tick, after_row.start_tick,
            "`deltaTick` 恒 0 ⇒ 起点一位不动"
        );
        assert_eq!(
            before_row.duration_ticks, after_row.duration_ticks,
            "时值⛔ 被波及"
        );
        assert_eq!(before_row.velocity, after_row.velocity, "力度⛔ 被波及");
        assert_eq!(
            i16::from(after_row.pitch) - i16::from(before_row.pitch),
            2,
            "每条都必须恰好 +2 半音（半音级：⛔ 读谱调 ⇒ `C♯` 与 `F` 一样各升两格）"
        );
    }
}

/// ⭐ 判据 3（D2）：**一次 `yeban_undo` 撤销整个转调**（⛔ 需要 N 次）。
#[test]
fn one_undo_step_reverts_the_whole_transposition() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, _) = midi_target(&project);
    let before = read_back(&auth, &mut dispatcher, &clip);

    mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": -5}],
            "autoMerge": true,
        }),
    );
    let moved = read_back(&auth, &mut dispatcher, &clip);
    assert_ne!(moved, before, "夹具必须先真的改动, 否则本判据测的是空气");

    let undone = mcp!(dispatcher, auth, "yeban_undo", json!({}));
    assert_eq!(undone["status"], "success", "{undone}");
    assert_eq!(
        read_back(&auth, &mut dispatcher, &clip),
        before,
        "一步撤销必须把**整批** N 条 `MoveNote` 全部还原"
    );
}

/// ⭐ 判据 4（D3）：**任一条越界 ⇒ 整批 `OUT_OF_RANGE`，⛔ 部分应用**。
#[test]
fn an_out_of_range_note_rejects_the_whole_batch_without_partial_apply() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, rows) = midi_target(&project);
    let before = read_back(&auth, &mut dispatcher, &clip);
    // 取**能进 `i8` 的最远的一端**：`deltaPitch: 127` 对任何 `pitch ≥ 1` 的音符都越界
    // （`1 + 127 = 128 > 127`）；片段全为 `pitch == 0` 时改用 `-128`（`0 - 128 < 0`）。
    // ⛔ 用 `128 - highest` 那种算法：`highest == 0` 时它会算出 `128`，在 `i8` 外 panic。
    let highest = rows.iter().map(|row| row.pitch).max().expect("非空");
    let delta: i8 = if highest > 0 { 127 } else { -128 };

    let rejected = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": delta}],
            "autoMerge": true,
        }),
    );
    // ⚠ 带内失败的信封是 `status:"error"`（⛔ 不是 `"failure"` —— 那是本仓⛔ 存在的词，
    // 全仓 69 处判据都用 `error`，实测本条曾被我自己写错）。
    assert_eq!(rejected["status"], "error", "{rejected}");
    assert_eq!(
        rejected["error"]["code"], "OUT_OF_RANGE",
        "越界必须在**构造期**就报（与逐条 `move` 同一份算式、同一个码）: {rejected}"
    );
    assert!(
        rejected["error"]["data"]["noteId"].is_string(),
        "报文必须点名**是哪一条**越界: {}",
        rejected["error"]["data"]
    );
    assert_eq!(
        read_back(&auth, &mut dispatcher, &clip),
        before,
        "整批拒绝 ⇒ 工程一个字节都不能动"
    );
}

/// ⭐ 判据 5（D5）：四种非法载荷各自响亮。
#[test]
fn the_payload_names_no_note_and_rejects_every_illegal_shape() {
    let ulid = "01J8ZQ00000000000000000999";
    // ① `noteId` —— 那是它**要取代**的写法，必须被点名为未知键。
    let fault = parse_ops(&json!([
        {"kind": TRANSPOSE_CLIP_KIND, "noteId": ulid, "deltaPitch": 2}
    ]))
    .expect_err("`noteId` 不是本形态的键");
    let value = fault.into_result().expect("带内");
    assert_eq!(value["error"]["code"], "INVALID_PARAMETER_RANGE", "{value}");
    assert_eq!(
        value["error"]["data"]["reason"], "unknownTransposeClipField",
        "{value}"
    );
    assert_eq!(
        value["error"]["data"]["supportedFields"],
        serde_json::json!(TRANSPOSE_CLIP_FIELDS),
        "必须逐字公布本形态的键集"
    );

    // ②③④ 缺键 / 非整数 / 出 `i8`：形状错误落 `INVALID_PARAMETER_RANGE`，
    // 区间错误落 `OUT_OF_RANGE`（`read_i8` 与逐条 `move` 用的是同一份算式）。
    for (payload, want_code) in [
        (
            json!({"kind": TRANSPOSE_CLIP_KIND}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            json!({"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2.5}),
            "INVALID_PARAMETER_RANGE",
        ),
        (
            json!({"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 128}),
            "OUT_OF_RANGE",
        ),
    ] {
        let fault =
            parse_ops(&json!([payload.clone()])).expect_err(&format!("必须被拒: {payload}"));
        let value = fault.into_result().expect("带内");
        assert_eq!(value["error"]["code"], want_code, "{payload} ⇒ {value}");
    }

    // 本形态**读**顶层 `clipId`、**读**音符：两张发布清单都必须有它（判据 7 之外再钉一次）。
    assert!(ENVELOPE_CLIP_KINDS.contains(&TRANSPOSE_CLIP_KIND));
    assert!(NOTE_LEVEL_KINDS.contains(&TRANSPOSE_CLIP_KIND));
}

/// ⭐ 判据 6（D5）：**空 MIDI 片段展开成 0 条 `Op`**，是合法结果、⛔ 不是错误。
#[test]
fn an_empty_midi_clip_expands_to_zero_ops_and_is_not_an_error() {
    let (_, _, project) = dispatcher();
    let (track, clip, _) = midi_target(&project);
    // 把那条片段的**内容**换成空音符表（身份、名字、摆放、其余文档逐字节不动）——
    // 用模型自己的构造，⛔ 造假身份。
    let mut document = project.clone();
    let entry = document
        .clip_pool
        .get_mut(&clip)
        .expect("夹具片段必须在池里");
    entry.content = ClipContent::Midi {
        notes: BTreeMap::new(),
    };

    let ops = parse_ops(&json!([{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 7}])).expect("可解析");
    let compiled = compile(&document, &track, &clip, &ops)
        .unwrap_or_else(|fault| panic!("空片段必须能编译, 实际 {fault:?}"));
    assert_eq!(
        compiled.len(),
        0,
        "0 个音符 ⇒ 展开 0 条 `Op`（⛔ 不是错误码）"
    );
}

/// ⭐ 判据 7（D1 的发布面）：`tools/list` 的分支形状与 domain 层同源。
#[test]
fn the_form_is_published_on_both_surfaces() {
    let schema = yeban_mcp::op_schema::ops_items();
    let branch = schema["oneOf"]
        .as_array()
        .expect("oneOf")
        .iter()
        .find(|item| item["properties"]["kind"]["const"] == TRANSPOSE_CLIP_KIND)
        .expect("`transposeClip` 必须有 `oneOf` 分支");
    assert_eq!(
        branch["additionalProperties"], false,
        "本形态**有**键集守卫 ⇒ 分支必须封闭: {branch}"
    );
    assert_eq!(
        branch["x-envelope"]["clipId"], "required",
        "它读顶层 `clipId` ⇒ 广播面必须这么说"
    );
    assert_eq!(
        branch["required"],
        json!(["kind", "deltaPitch"]),
        "{branch}"
    );
    assert_eq!(
        branch["properties"]["deltaPitch"]["minimum"], -128,
        "{branch}"
    );
    assert_eq!(
        branch["properties"]["deltaPitch"]["maximum"], 127,
        "{branch}"
    );
    // 分支描述必须写明"展开成 N 条 `move`"与"半音级", 否则模型只能猜。
    let description = branch["description"].as_str().expect("描述");
    for phrase in ["整片段", "每个", "展开", "半音"] {
        assert!(
            description.contains(phrase),
            "描述必须逐字写出 {phrase}: {description}"
        );
    }
}

/// 一次 `edit_notes`（不给 / 显式给 `autoMerge: false`）的**形状读数**：
/// `(pendingMerge, 有没有 autoMerged 键, 有没有 merge 键, commitModel)`。
///
/// ⛔ 把整份回执拿去逐字节比：`proposalId` 是 `EntityId::new()`（每次都换）、
/// `createdAt` 取 `now_ms` ⇒ 两份必然不同。本函数只取**形状**那四位。
fn merge_shape_signature(response: &Value) -> (bool, bool, bool, String) {
    let data = &response["data"];
    (
        data["pendingMerge"]
            .as_bool()
            .expect("pendingMerge 必须是布尔"),
        data.get("autoMerged").is_some(),
        data.get("merge").is_some(),
        data["commitModel"].as_str().unwrap_or_default().to_owned(),
    )
}

/// ⭐ 判据 8（`autoMerge` 在 `edit_notes` 一侧的**缺省钉**，`ADR-0029` D2）：
/// "不给该键"与"给 `false`"必须同形 —— 只提案、⛔ 合并：回执里既没有 `autoMerged`
/// 也没有 `merge` 键，`pendingMerge: true`、`commitModel: "proposal"`，
/// 且片段音符一位没动。此前本文件的判据 1 只钉了"`true` ⇒ 合并这面"，
/// 效果面登记表因此把 `edit_notes.autoMerge` 记成"缺省侧无钉"。
#[test]
fn absent_auto_merge_on_edit_notes_proposes_without_merging() {
    let cases: [(&str, Option<bool>); 2] = [("不给该键", None), ("显式给 false", Some(false))];
    assert_eq!(
        cases.len(),
        2,
        "两支对照必须都在（R93：⛔ 让空表充当『两侧都钉过』）"
    );

    let mut signatures: Vec<(bool, bool, bool, String)> = Vec::new();
    for (label, auto_merge) in cases {
        let (mut dispatcher, auth, project) = dispatcher();
        let (track, clip, before) = midi_target(&project);
        let mut arguments = json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2}],
        });
        if let Some(value) = auto_merge {
            arguments["autoMerge"] = json!(value);
        }
        let response = mcp!(dispatcher, auth, "yeban_edit_notes", arguments);
        assert_eq!(response["status"], "success", "{label}: {response}");
        signatures.push(merge_shape_signature(&response));
        assert_eq!(
            read_back(&auth, &mut dispatcher, &clip),
            before,
            "`{label}` 必须一位都不合并（移调⛔ 落到工程上）"
        );
        // ⚠ 本文件的 `call()` 返回**整份 result**（`auto_merge.rs` 的 `call()`
        // 替调用方剥掉 `data` ⇒ 同一行代码在那边读得到、在这边读不到，
        // 2026-10-30 run `40983157377` 唯一一条红就是这么来的）。
        // `list_proposals` 的载荷在 `data` 下：`{proposals, openCount, totalCount, …}`。
        let list = mcp!(dispatcher, auth, "yeban_list_proposals", json!({}));
        assert_eq!(
            list["data"]["proposals"]
                .as_array()
                .expect("`data.proposals` 必须是数组")
                .len(),
            1,
            "缺省路径仍然要真的留下一个待合并的提案: {label} / {list}"
        );
        assert_eq!(
            list["data"]["openCount"],
            json!(1),
            "待合并计数必须为 1（提案可发现的那一面）: {label} / {list}"
        );
    }

    let (first, second) = (&signatures[0], &signatures[1]);
    assert_eq!(
        first, second,
        "`edit_notes` 上『不给 autoMerge』与『给 false』必须同形: {signatures:?}"
    );
    assert_eq!(
        first,
        &(true, false, false, "proposal".to_owned()),
        "缺省形状必须是『待合并的提案』：pendingMerge=true / 无 autoMerged / 无 merge / commitModel=proposal"
    );
}

/// 从 `query_project` 里读回**整个工程文档**（与 [`read_back`] 同一反序列化口径，
/// 全量读数走 [`read_full_project`]）。
fn read_project(auth: &str, dispatcher: &mut Dispatcher) -> YebanProjectV1 {
    read_full_project(auth, dispatcher)
}

/// 时间轴上**每一条摆放**的逐字段读数（排序后可直接整表比较）。
///
/// 单位：`(音轨身份, 摆放身份, 片段身份, start_tick, duration_ticks, muted)`。
fn placement_rows(project: &YebanProjectV1) -> Vec<(String, String, String, u64, u64, bool)> {
    let mut rows: Vec<(String, String, String, u64, u64, bool)> = project
        .tracks
        .iter()
        .flat_map(|(track_id, track)| {
            track.clips.values().map(move |placement| {
                (
                    track_id.to_canonical_string(),
                    placement.id.to_canonical_string(),
                    placement.clip_id.to_canonical_string(),
                    placement.start_tick,
                    placement.duration_ticks,
                    placement.muted,
                )
            })
        })
        .collect();
    rows.sort();
    rows
}

/// ⭐ 判据 9（`edit_notes.create` 的**缺省钉**）：不给 `create` ⇒ **改既有片段**，
/// ⛔ 往片段池里加一条新材料。
///
/// 此前全库只有"给了 `create` ⇒ 新建"那一支（`tools_e2e.rs` 的
/// `edit_notes_create_and_place_…`），缺省侧一次都没跑过。本判据钉两件事：
/// 池子条数一位不变（⛔ 悄悄新建），且这条缺省路径**真的改了东西**
/// （否则"没新建"只是拿"什么都没干"换来的，不构成证据）。
#[test]
fn absent_create_on_edit_notes_edits_the_existing_clip_without_new_material() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, _) = midi_target(&project);
    let before_notes = read_back(&auth, &mut dispatcher, &clip);
    assert!(
        !before_notes.is_empty(),
        "夹具片段必须有音符, 否则下面『真的改了』会在空集上恒绿: {clip}"
    );
    let pool_before = read_project(&auth, &mut dispatcher).clip_pool.len();

    let merged = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2}],
            "autoMerge": true,
        }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(merged["data"]["autoMerged"], true, "{merged}");

    let after = read_project(&auth, &mut dispatcher);
    assert_eq!(
        after.clip_pool.len(),
        pool_before,
        "不给 `create` ⇒ 片段池条数必须一位不变 (缺省 = 改既有, ⛔ 新建)"
    );
    assert!(
        after.clip_pool.contains_key(&clip),
        "既有片段必须还在池里: {clip}"
    );
    assert_ne!(
        read_back(&auth, &mut dispatcher, &clip),
        before_notes,
        "不给 `create` 仍然必须真的改到既有片段（否则『没新建』是拿没干活换来的）"
    );
}

/// ⭐ 判据 10（`edit_notes.placement` 的**缺省钉**）：不给 `placement` ⇒ 时间轴一位不动。
///
/// 已证那面是"给了 `placement` ⇒ 摆上去"；缺省侧此前没有断言
/// （`needs_6_…` 里那条"`create: true` 不摆放"是**合并情形**，⛔ 本键的缺省钉）。
/// 本判据用「全表逐字段不变」而不是"这条片段没被摆"，因此也拦得住
/// 顺手挪走／复制已有摆放的实现。
#[test]
fn absent_placement_on_edit_notes_leaves_the_timeline_untouched() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, _) = midi_target(&project);
    // 前态也走 `query_project`：与后态同一条序列化路径，⛔ 拿夹具克隆当基线。
    let before_placements = placement_rows(&read_project(&auth, &mut dispatcher));
    assert!(
        !before_placements.is_empty(),
        "夹具必须已经有摆放, 否则『整表不变』在空表上恒绿"
    );
    let before_notes = read_back(&auth, &mut dispatcher, &clip);

    let merged = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2}],
            "autoMerge": true,
        }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    assert_eq!(merged["data"]["autoMerged"], true, "{merged}");

    assert_eq!(
        placement_rows(&read_project(&auth, &mut dispatcher)),
        before_placements,
        "不给 `placement` ⇒ 全部摆放逐字段一位不动 (缺省 = ⛔ 摆放)"
    );
    assert_ne!(
        read_back(&auth, &mut dispatcher, &clip),
        before_notes,
        "同一批的音符编辑必须真的落地, 否则本判据测的是空气"
    );
}

/// ⭐ 判据 11（`edit_notes.mergeCommitMessage` 的**缺省钉**）：不给该键 ⇒ 落回
/// `"merge proposal {proposalId}"`。
///
/// 已证那面是 [`transpose_clip_expands_into_one_move_per_note_in_a_single_batch`]
/// （给了 ⇒ 原样进提交）。期望值取自**同一份回执**里的 `proposalId`，
/// ⛔ 硬编码字符串（那会把"回显了某个 id"和"用了缺省文案"混成一件事）。
#[test]
fn absent_merge_commit_message_on_edit_notes_falls_back_to_the_proposal_id() {
    let (mut dispatcher, auth, project) = dispatcher();
    let (track, clip, _) = midi_target(&project);

    let merged = mcp!(
        dispatcher,
        auth,
        "yeban_edit_notes",
        json!({
            "trackId": track.to_canonical_string(),
            "clipId": clip.to_canonical_string(),
            "ops": [{"kind": TRANSPOSE_CLIP_KIND, "deltaPitch": 2}],
            "autoMerge": true,
        }),
    );
    assert_eq!(merged["status"], "success", "{merged}");
    let proposal_id = merged["data"]["proposal"]["proposalId"]
        .as_str()
        .expect("自动合并的回执必须回显 proposalId");
    assert_eq!(
        merged["data"]["merge"]["commit"]["message"],
        json!(format!("merge proposal {proposal_id}")),
        "不给 `mergeCommitMessage` ⇒ 信息必须是既有缺省文案（⛔ 空串、⛔ 片段名）: {merged}"
    );
    assert_eq!(
        merged["data"]["commitModel"], "proposalAutoMerged",
        "缺省文案⛔ 改变提交模型: {merged}"
    );
}
