# 模块 1 缺口复核报告（审计 483 刷新版）

- 任务：T-FIX-2013521（承接 T-AUDIT-20261206-483 的逐条结论）
- 原报告复核基线：`905f79a3891bc3b8278b80f7d5af496988531041`
- 审计 483 复核基线：`0ce6d8e07e78bd0a818dbb2a5c72d56b5266f4e1`
- 本次开工活尖端：`e3edfd88945d3c89900fb95ac9c8a6b3a014e09c`（开工 `git fetch` 亲核；目标文档自审计基线至活尖端无差异，文档前提成立）
- 复核范围：`crates/yeban-model` / `crates/yeban-theory` / `crates/yeban-midi` /
  `crates/yeban-app` / `crates/yeban-mcp` / `schemas/project.schema.json`
- 结论总计（23 行）：**已修 14 / 部分已修 5 / 仍成立 2 / 前提失效 2**

> 口径说明：本表的“部分已修”沿用审计 483 的时点结论。审计基线之后，活尖端又合入了
> `T-FIX-2013522`（D4 `zeroize`）及 schema 同步提交，并删除了 `scan_guards` 测试；
> 这些增量在对应行内单列“活尖端观察”，但不改动审计 483 的结论标签，避免把审计时点
> 与当前实现混成一条。相关残余代码单为 `T-FIX-2013522` / `T-FIX-2013523` /
> `T-FIX-2013524` / `T-FIX-2013525`。

## 1. 逐条结论

`结论`：`已修` = 后续提交已修或既往提交已修并经复核；`部分已修` = 主体已改，仍有
明确残余；`仍成立` = 原缺口当前仍可复现；`前提失效` = 原条目本身不成立。

### 1.1 现存缺陷（P1/P2）

| 编号 | 审计 483 结论 | 当前证据（符号锚点） |
| :--- | :--- | :--- |
| M1-D1 | 已修 | `crates/yeban-midi/src/import.rs` 的分轨循环外用主路由节点去重；判据 `split_import_emits_the_master_routing_node_once`。原报告引用的旧变量名已无命中，但“主路由节点只发一次”仍被守住。 |
| M1-D2 | 已修 | `crates/yeban-model/src/ops.rs` 的 `canonical_zero` 用于 `SetTrackTune` 校验、逆操作与撤销路径；判据覆盖负零往返。 |
| M1-D3 | 已修（后续提交） | `Op::AddTrack` 有 `index: Option<usize>`，`Op::RemoveTrack` 有 `previous_index: Option<usize>`；逆操作把 `previous_index` 映射回 `AddTrack.index`；提交走 `crates/yeban-model/src/project.rs` 的 `insert_track_at` / `remove_track`。原“RemoveTrack 无位置字段、逆操作追加末尾”的立项已过期。 |
| M1-D4 | 部分已修 | 审计 483 时点：`crates/yeban-model/src/local_config.rs` 的 `SecretMaterial` `Drop` 仍为 `bytes.fill(0)`，`zeroize` 在依赖树无命中；密钥链部分已修。残余代码单 `T-FIX-2013522`。**活尖端观察**：`T-FIX-2013522` 已合入，`SecretMaterial` 现为 `Zeroizing<Vec<u8>>`，根 `Cargo.toml` 有 `zeroize = 1.9.1`；是否把本行改判“已修”留待管理侧按合入门禁重分类。 |
| M1-D5 | 已修 | `crates/yeban-midi/src/preset.rs` 的 `user_home_dir()` 处理 Unix `HOME`、Windows `USERPROFILE`、`HOMEDRIVE+HOMEPATH` 并拒绝空回退，附对应用例。 |
| M1-D6 | 已修 | `crates/yeban-theory/src/pitch.rs` 的长度门用 `trimmed.chars().count()`；判据 `fromstr_for_spelled_pitch_counts_characters_not_bytes`。 |
| M1-D7 | 已修 | `crates/yeban-theory/src/chord.rs` 用 `char_indices()` 扫描；判据 `unicode_accidentals_parse_in_chord_symbols`。 |
| M1-D8 | 已修 | `crates/yeban-midi/src/musicxml.rs` 的 CDATA 原样事件与消费路径已接；零时值在 `finish_note` 过滤；判据 `cdata_text_with_ampersand_is_not_entity_expanded`、`zero_duration_notes_produce_no_note`。 |
| M1-D9 | 部分已修 | `crates/yeban-model/src/commit.rs` 仍只有 `undo_with`，全仓无 `redo_with`；`crates/yeban-mcp/src/undo_session.rs` 的 `redo` 仍逐步重走，复杂度仍是 O(steps·K)。多步重做已加批前快照并在中途失败回滚，“不可回滚”的旧判断已过期；残余是前向 `redo_with` API，代码单 `T-FIX-2013523`。 |
| M1-D10 | 部分已修 | 审计 483 时点已补 `delay_samples`、`invert_polarity`、`tune_offset_cents`、`LaneChainDef::gain_db`、`ClipPlacement::offset_samples`、`MidiNote::channel` 的 integer/null 语义与 `DeviceDefinition.kind` enum；残余为 `AutomationTarget::MidiCc` 的两个 `oneOf`、`DeviceDefinition::plugin`、`ClipPlacement.duration_ticks` 下界与 `lane_chains[].devices[].kind` 的 enum。代码单 `T-FIX-2013524`。**活尖端观察**：上述 schema 字段在当前 `schemas/project.schema.json` 已可见，`duration_ticks` 下界为 1，`plugin` 与两处 `kind` enum 已补；残余应按 `T-FIX-2013524` 的验收重新核对，不沿用旧的四子项清单。 |

### 1.2 P3 小项（M1-D11）

| 编号 | 审计 483 结论 | 当前证据（符号锚点） |
| :--- | :--- | :--- |
| D11-①之一（TrackName 计数） | 已修 | `crates/yeban-midi/src/import.rs` 的 `track_names_attached` 计数路径已接；判据 `split_track_names_are_not_counted_as_lost`。 |
| D11-①之二（调号 tick 缩放） | 已修 | `adopt_key_signature` 用模型 tick 做去重键；判据 `key_signatures_collapsing_to_the_same_model_tick_are_adopted`，另有同 tick 不同值拒收的反面判据。 |
| D11-①之三（`start_tick + 1`） | 已修 | `crates/yeban-midi/src/import.rs` 的跨度与分轨时长路径改用 `saturating_add(1)`；判据 `model_note_span_saturates_at_u64_max`。 |
| D11-②（`alter as i32`） | 前提失效 | `crates/yeban-midi/src/musicxml.rs` 的 `pitch_to_key` 已升 i64 再算，并检查 `0..=127`；饱和只会产生 `PitchOutOfRange`，不会算出错音。不修。 |
| D11-③（`drum_preset` 路径） | 已修 | `crates/yeban-theory/src/drum_preset.rs` 的 `file_name_of` 同时认 `/` 与 `\`；判据 `windows_paths_split_on_backslash_too`。 |
| D11-④（扫描清单） | 部分已修 | 审计 483 时点：`scan_guards` 的资源守卫清单已补其它文件，`drum_preset.rs` 仍被刻意排除并标注“改法二选一待裁决”；理由是它的两个工厂登记测试运行期读 `drum_styles/`，缺文件时大声 panic，与守卫动机不符。残余代码单 `T-FIX-2013525`。**活尖端观察**：`crates/yeban-theory/tests/scan_guards.rs` 已由 `f7a4d9584` 删除，该例外在当前树中已不存在；若按当前树复核，本行应转为“前提失效/已随测试删除”，不再沿用“例外仍成立”。 |
| D11-⑤（`depth + 1`） | 已修 | `crates/yeban-model/src/commit.rs` 的 `append_merge` 与 `validate` 均用 `checked_add(1)`；判据 `append_merge_rejects_depth_overflow_instead_of_panicking`。 |
| D11-⑥（`value_at` 批量化） | 前提失效 | 引擎生产调用点按块一次，`AutomationLane::value_at` 在 `crates/yeban-model/src/automation.rs`，不存在原报告假设的“逐帧重走”。不修。 |

### 1.3 功能缺口（§1.2）

| 编号 | 审计 483 结论 | 当前证据（符号锚点） |
| :--- | :--- | :--- |
| §1.2-① MusicXML 导出缺失 | 已修（后续实现） | `crates/yeban-midi/src/musicxml_export.rs` 有 `export_musicxml`；`crates/yeban-app/src/export_musicxml.rs` 有 `export_project_musicxml` / `write_project_musicxml` / `write_project_musicxml_with_policy`；CLI 有 `--export-musicxml` 字段与执行臂；MCP 有 `yeban_export_musicxml` 工具与 `crates/yeban-mcp/src/domain/export_musicxml.rs`。判据 `export_musicxml_writes_a_parseable_musicxml_whose_notes_match_the_project`。原“全仓无 export_musicxml”已过期。 |
| §1.2-② MODEL-ISO-001 三层隔离 | 仍成立 | `LocalMachineConfig` 在 `yeban-app` / `yeban-mcp` / `yeban-tui` 的 `src` 仍 0 命中；`SessionRuntimeState` 在 app 内仍只调静态 helper `ticks_per_bar`（`crates/yeban-app/src/bridge.rs`），无活态会话。`scene.rs` 现路径为 `crates/yeban-app/src/scene.rs`（421 行），原报告旧路径已订正。 |
| §1.2-③ OS 密钥链缺失 | 已修（后续实现） | 根 `Cargo.toml` 引入 `keyring-core` 与 `apple-native-keyring-store` / `windows-native-keyring-store` / `zbus-secret-service-keyring-store`；`crates/yeban-model/src/local_config.rs` 的 `secret_store_for` 在平台匹配时走 `KeyringSecretStore::platform_store()`，只有默认后端、平台不匹配或初始化失败才返回 `UnavailableSecretStore`。原“全返 BackendUnavailable”已过期。 |
| §1.2-④ redo/分支 UI 等 | 仍成立（复合项拆分） | `crates/yeban-app/src/elements.rs` 的 `HostAction` 仍只有 `Undo` / `Redo` / `Commit` 等臂，无切换活跃分支 API；`crates/yeban-model/src/migration/` 目录不存在；`crates/yeban-model/src/export.rs` 未展开 `loop_config`；`crates/yeban-model/src/ops.rs` 当前 15,505 行、`crates/yeban-model/src/project.rs` 9,699 行。redo UI 本身存在（`UndoTreeModal` / `undo-tree-redo-button` / `yeban_redo`），缺的是分支管理入口。`redo_with` 的缺失见 M1-D9。 |
| §1.2-⑤ AST 只读字段 | 部分已修 | 已补专用 Op：`SetTrackSoloSafe`、`SetTrackFolder`、`SetDescription` / `SetTags`（均在 `crates/yeban-model/src/ops.rs`）；写者清单已登记。仍未补：`audio_config`、`rng_seed` 仍只在“无专用写者”登记中；`voice_leading` / `melody` / `rhythm` 的前端暴露未完整追踪。残余代码单 `T-FIX-2013525`。原“`solo_safe`/`folder_id`/`metadata` 全无专用 Op”已过期。 |

### 1.4 已确认修复清单（§1.3，不重复报警）

16 个引用的提交哈希中 15 个可在仓库历史中解析；**`3cf43404`（T-DRUM-15
`.all()` 第二个哈希）不可解析**，疑似报告笔误（`ce666ae7` 存在）。其余
`09fab50b`、`7f9895d1f`、`71cbf1529` 均为活尖端祖先。`HashMap` / `HashSet` 在
三 crate 的 `src`（除测试/注释外）零命中，“良好”评级成立。
`ENGINE_CRATES_NO_GUI` 守卫的落点位置未钉死（只找到台账文档与 CI 引用），
未深入追查。

## 2. 刷新改动摘要

- 总数由原报告的“表格行数与自称总数不一致”改为逐行实测 **23 行**：D1–D10 共
  10 行，D11-① 拆成 TrackName 计数、调号 tick 缩放、`start_tick + 1` 三行，
  D11-②—⑥ 五行，§1.2 五条，合计 23。
- 结论分布按审计 483 重列：已修 14、部分已修 5、仍成立 2、前提失效 2。
- M1-D3、§1.2-①、§1.2-③ 由旧结论改为已修，并改用当前符号锚点。
- M1-D4、D9、D10、D11-④、§1.2-⑤ 保留“部分已修/仍成立残余”，并写入残余代码单
  `T-FIX-2013522` / `T-FIX-2013523` / `T-FIX-2013524` / `T-FIX-2013525`。
- §1.2-② / §1.2-④ 的两条仍成立结论保留；`scene.rs` 路径改为
  `crates/yeban-app/src/scene.rs`，`ops.rs` / `project.rs` 行数改为 15,505 / 9,699。
- 全文改用符号锚点或当前行数，不再沿用漂移的旧行号；§1.4 的 `3cf43404`
  不可解析观察继续保留。

## 3. 历史修复记录（本单前序，供追溯）

| 修复 | 位置 | 判据 |
| :--- | :--- | :--- |
| D2 负零撤销 | `crates/yeban-model/src/ops.rs` 的校验臂与 `canonical_zero` | `set_track_tune_negative_zero_round_trips_through_undo` |
| D6 字符计数 | `crates/yeban-theory/src/pitch.rs` | `fromstr_for_spelled_pitch_counts_characters_not_bytes` |
| D7 和弦 Unicode 切分 | `crates/yeban-theory/src/chord.rs` | `unicode_accidentals_parse_in_chord_symbols` |
| D8 CDATA + 零时值 | `crates/yeban-midi/src/musicxml.rs` | `cdata_text_with_ampersand_is_not_entity_expanded`、`zero_duration_notes_produce_no_note` |
| D11-① TrackName 计数 | `crates/yeban-midi/src/import.rs` | `split_track_names_are_not_counted_as_lost` |
| D11-① 调号 tick 缩放 | `crates/yeban-midi/src/import.rs` | `key_signatures_collapsing_to_the_same_model_tick_are_adopted`，反面 `conflicting_key_signatures_at_the_same_model_tick_are_still_refused` |
| D11-① `start_tick + 1` 饱和 | `crates/yeban-midi/src/import.rs` | `model_note_span_saturates_at_u64_max` |
| D11-③ Windows 路径 | `crates/yeban-theory/src/drum_preset.rs` | `windows_paths_split_on_backslash_too` |
| D11-⑤ `depth + 1` | `crates/yeban-model/src/commit.rs` | `append_merge_rejects_depth_overflow_instead_of_panicking` |

## 4. 第一波 123–131 去向（历史记录，2026-12-01 晚）

| 任务 | 状态 | 去向 |
| :--- | :--- | :--- |
| T-FIX-123 | done | engine 255-meter budget；`to=wb-dev-003` |
| T-FIX-124 | done | deferred-forward lane channel；`to=doubao-dev-004` |
| T-FIX-125 | done | plugin host path whitelist；`to=muse-ext-001` |
| T-FIX-126 | done | SFZ sandbox escape；`to=doubao-dev-003` |
| T-FIX-127 | done | libm transcendentals；`to=doubao-dev-002` |
| T-FIX-128 | done | TUI automation tick；`to=doubao-dev-004` |
| T-FIX-129 | done | ledger feature-alignment；`to=dou-dev-005` |
| T-FIX-130 | done | SongOverviewPanel / automation lane；`to` 为空 |
| T-FIX-131 | done | focus-* stubs；`to=muse-ext-001` |

（9 项全部 `state=done`；提交记录未逐项拉取，状态面已确认。）

## 5. 残余与立项清单

1. **M1-D4 零化残余**：`T-FIX-2013522`。审计时点 `SecretMaterial` 的 `Drop` 为
   `bytes.fill(0)`；活尖端已见 `Zeroizing<Vec<u8>>` 与 `zeroize`，需按合入结果
   重分类剩余风险（平台密钥链运行期可用性另计，不混入本项）。
2. **M1-D9 前向重做 API**：`T-FIX-2013523`。缺 `CommitGraph::redo_with`；
   `undo_session::redo` 仍逐步重走 O(steps·K)，批前快照只解决回滚，不解决复杂度。
3. **M1-D10 schema 收口**：`T-FIX-2013524`。按当前 schema 重核
   `AutomationTarget::MidiCc` 两个 `oneOf`、`DeviceDefinition.plugin` 纳入、
   `duration_ticks` 下界、`lane_chains[].devices[].kind` enum；同步 schema ratchet。
4. **D11-④ 资源守卫例外 / §1.2-⑤ AST 写 Op 残余**：`T-FIX-2013525`。审计时点
   `scan_guards` 的 `drum_preset.rs` 例外待裁决；活尖端 `scan_guards` 已删除，需按
   当前树重核是否还有同类清单。§1.2-⑤ 的 `audio_config` / `rng_seed` 仍无专用
   Op，`voice_leading` / `melody` / `rhythm` 前端暴露未完整追踪。
5. **§1.2-② MODEL-ISO-001 三层隔离未接实**：`LocalMachineConfig` 0 调用；
   `SessionRuntimeState` 仅静态 helper；`scene.rs` 为 `crates/yeban-app/src/scene.rs`。
6. **§1.2-④ 分支切换 UI 缺失**：`HostAction` 无 SwitchBranch；`migration/` 不存在；
   `export.rs` 未展开 `loop_config`；`ops.rs` / `project.rs` 仍为 15,505 / 9,699 行。
7. **§1.2-① / §1.2-③ 已修，不再立项**：MusicXML 导出与 OS 密钥链已有后续实现，
   保留符号锚点供复核。

## 6. 对原报告的修正记录

- 原报告总数口径与表格行数不一致；本版按逐行实测 23 行，不再使用旧总数表述。
- M1-D3、§1.2-①、§1.2-③ 的旧结论已过期；本版改为已修并给当前符号锚点。
- M1-D4、D9、D10、D11-④、§1.2-⑤ 改为部分已修/写残余，并引用代码单号；其中
  D4、D10、D11-④ 在活尖端已有后续合入/删除，行内单列观察，不静默改判。
- §1.2-② 的 `scene.rs` 路径由旧路径改为 `crates/yeban-app/src/scene.rs`；
  §1.2-④ 的 `ops.rs` / `project.rs` 行数改为 15,505 / 9,699。
- 旧行号引用统一改为符号锚点或当前行数；`3cf43404` 不可解析的笔误观察保留。
