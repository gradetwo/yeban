# 模块 1 缺口复核报告（第二波重派）

- 任务：T-FIX-2004085（hub seq 65415，定向 muse-ext-001）
- 复核基线：`905f79a3891bc3b8278b80f7d5af496988531041`（`git ls-remote origin main`
  亲核的活尖端；原报告基线 `09fab50be` 已过时，全部结论以活尖端为准）
- 复核范围：`crates/yeban-model` / `crates/yeban-theory` / `crates/yeban-midi` /
  `schemas/project.schema.json`
- 结论总计（22 项）：**已修复（既往提交）2 / 仍成立→本单已修 8（含 1 项部分修）/
  仍成立（立项证据）9 / 前提失效 2**（D11-② 部分失效、D11-⑥ 完全失效；§1.3
  一组另计已核实）
- 交付形态：复核报告 + 小修补丁（本文件同批提交）。建议立项的 10 项**未当场经
  hub 上报**，证据列在 §5，自驱轮次或管理侧可直接据此立项。

## 1. 逐条结论

`结论`：`已修` = 既往提交已修（本单验证）；`已修（本单）` = 仍成立，本单给补丁；
`立项` = 仍成立，大/有设计裁量，不硬造补丁，给立项证据；
`前提失效` = 报告条目本身不成立。

### 1.1 现存缺陷（P1/P2）

| 编号 | 结论 | 证据（活尖端） | 处理 |
| :--- | :--- | :--- | :--- |
| M1-D1 | 已修 | `import.rs` 分轨循环外已用 `master_node_pending` 去重；回归判据 `split_import_emits_the_master_routing_node_once`（`import.rs:6320`）绿；修复提交 `7f9895d1f`（T-FIX-1010，祖先于尖端） | — |
| M1-D2 | 已修（本单） | `ops.rs:1501` `same_f64` 逐位比较，`SetTrackTune` 校验臂（`ops.rs:2565`）未归一化 `-0.0`；复现 `set_track_tune_negative_zero_round_trips_through_undo` 红（`OpStateMismatch { op: "SetTrackTune" }`）→ 绿 | 校验臂内 `canonical_zero` 归一化 + 文档修正（`ops.rs:1337` 原把旧行为写成"有意"） |
| M1-D3 | 立项 | `ops.rs:837-842` `RemoveTrack` 只带 `track_id` + `previous_track`；逆操作是 plain `AddTrack`（`:3209`）→ `insert_track` 追加到 `track_order` 末尾（`project.rs:3010-3011`）；`remove_track` 用 `retain` 丢位置（`:3023`） | 需 `order_index` 字段（op 对 + 序列化设计），见 §5-1 |
| M1-D4 | 立项 | `local_config.rs:328-337` `Drop for SecretMaterial` 只有 `self.bytes.fill(0)`，文档自认"不是密码学意义上的擦除保证"；工作区 `zeroize` 0 命中；`secret_store_for()` 返回 `BackendUnavailable` | 需引入 `zeroize` 依赖（人类审批），见 §5-2 |
| M1-D5 | 已修 | `preset.rs:425` `user_home_dir()` 已处理 Unix `HOME` / Windows `USERPROFILE`→`HOME`→`HOMEDRIVE+HOMEPATH` 并拒绝空回退；修复提交 `71cbf1529`（T-FIX-297，祖先于尖端）；报告引用的 `env::var("HOME").unwrap_or_default()` 在 `preset.rs` 已不存在 | — |
| M1-D6 | 已修（本单） | `pitch.rs:188` 长度门用 `trimmed.len()`（字节数）；复现 `fromstr_for_spelled_pitch_counts_characters_not_bytes` 红 → 绿 | 改为 `trimmed.chars().count()` |
| M1-D7 | 已修（本单） | `chord.rs:397-408` 是 `split_at` 字节扫描（报告"`.bytes()` 循环"表述不精确，失效机制一致：`♯` 首字节 `0xE2` 触发 `break`，后缀剩 `♯m7`）；复现 `unicode_accidentals_parse_in_chord_symbols` 红 → 绿 | 改为 `char_indices()` + `ch.len_utf8()` 累加 |
| M1-D8 | 已修（本单） | (i) `musicxml.rs:1206` `finish_note` 无 `duration == 0` 过滤；(ii) tokenizer（`:599`）把 CDATA 发成 `Event::Text`，`push_text`（`:1261`）对 `&` 做实体展开；两复现（`cdata_text_with_ampersand_is_not_entity_expanded`、`zero_duration_notes_produce_no_note`）红 → 绿 | 新增 `Event::Cdata` 原样追加；`finish_note` 在算出 `duration` 后 `== 0` 直接返回（不进 notes、不动光标） |
| M1-D9 | 立项 | `commit.rs` 只有 `undo_with`（`:1027`，带游标缓存），无 `redo_with`；`undo_session::redo`（`:752`）每步 `ops_backwards_from(&head, index, 1)` 重走（O(steps·K)），原地应用、中途失败不可回滚 | 需前向 `redo_with` API 设计（图谱无子节点索引），见 §5-3 |
| M1-D10 | 立项 | 全部子项核实：`AutomationTarget::MidiCc`（`project.rs:653`）缺于两个 `oneOf`；schema 缺 `delay_samples`/`invert_polarity`/`tune_offset_cents`、`DeviceDefinition::plugin`（0 命中）、`LaneChainDef::gain_db`、`ClipPlacement::offset_samples`；`MidiNote::channel` 为 `Option<u8>`（`music.rs:211`）但 schema 只认 integer，且 ratchet 判据 `schema_ratchet.rs:1505` 钉住 integer；`ClipPlacement.validate()` 拒 `duration_ticks == 0`（`project.rs:1267`）但 schema 下界写 0；`lane_chains[].devices[].kind` 无 enum（描述自认 deliberate） | 同步 schema JSON + 校准 ratchet，面广且含 deliberate 设计点，见 §5-4 |

### 1.2 P3 小项（M1-D11..16）

| 编号 | 结论 | 证据（活尖端） | 处理 |
| :--- | :--- | :--- | :--- |
| D11-①之（TrackName 计数） | 已修（本单） | 分轨采纳的 FF 03 轨名只进 `TrackV3::name`，不进 attached 计数（`import.rs:2130` 的 match 只有 InstrumentName/ProgramName 两臂）；复现 `split_track_names_are_not_counted_as_lost` 红（`dropped: 3` vs 应为 `1`）→ 绿。⚠ 首版补丁曾重复记账（指挥采纳已把唯一名字全部同名事件记落地），被既存判据 `split_track_naming_follows_the_adr_0013_fallback_chain` 拦下；修正为仅当指挥采纳互斥全丢（`dropped == read`）时才减分轨 attached | 增加 `track_names_attached` 计数并在 `count_losses` 中按上述条件扣除 |
| D11-①之二（调号 tick 缩放） | 已修（本单） | `adopt_key_signature`（`import.rs:1225`）用未缩放 SMF tick 做去重键；PPQ 1920 下 tick 0/1 同值调号应合并采纳；复现 `key_signatures_collapsing_to_the_same_model_tick_are_adopted` 红 → 绿；另补反面判据 `conflicting_key_signatures_at_the_same_model_tick_are_still_refused`（同 tick 不同值仍拒收，不静默取后者） | 去重键改为（模型 tick，值）三元组（`BTreeSet`） |
| D11-①之三（`start_tick + 1`） | 已修（本单） | `model_note_span`（`import.rs:648`）与分轨时长（`:2148`）的 `start_tick + 1` 在 `u64::MAX` 处溢出；复现 `model_note_span_saturates_at_u64_max` 红（debug panic）→ 绿 | 两处改为 `saturating_add(1)` |
| D11-②（`alter as i32`） | 前提部分失效 | `pitch_to_key`（`musicxml.rs:1454`）用 i64 运算且值域检查 `0..=127`；饱和只能产生 `PitchOutOfRange` 错误，算不出错音 | 不修 |
| D11-③（drum_preset 路径） | 已修（本单） | `drum_preset.rs:3900`、`:3927` 只 `rsplit('/')`；复现 `windows_paths_split_on_backslash_too` 红 → 绿 | 新增 `file_name_of`（`/` 与 `\` 都认），两处共用 |
| D11-④（扫描清单） | 已修（本单，部分） | 报告称"3 处漏列"不精确：实为 5 处生产文件清单，4 处漏列 + 1 处已有。`scan_guards.rs` 循环守卫清单（已补两文件，钉数 76/73/1/2 不变，直接绿）；`scan_guards.rs` 资源守卫清单（已补 `drum_gen.rs`，`drum_preset.rs` 见下）；`determinism_digests.rs` 两处清单（`assert_ne`/`assert_eq`，已补两文件，7/7 绿）；`assertion_bounds_audit.rs` 清单**本来就有两文件**，无需改 | `drum_preset.rs` 未进资源守卫清单：它的两个工厂登记测试（`factory_sources_match_the_drum_styles_directory`、`format_doc_factory_counts_match_the_style_directory`）按设计在运行期读 `drum_styles/` 目录（核对内嵌登记与 shipped 文件），缺文件时大声 panic、从不静默跳过，与该守卫的动机（"读不到夹具就 SKIP 的真空"）不符，加进来必红（实测 4 处命中）。已在 `scan_guards.rs` 该清单处留注释；改法二选一待裁决，见 §5-5 |
| D11-⑤（`depth + 1`） | 已修（本单） | `append_merge`（`commit.rs:714`）裸 `depth + 1`；复现 `append_merge_rejects_depth_overflow_instead_of_panicking` 红（debug panic）→ 绿。另核：`validate` 已用 `checked_add`（`:524`）；加载路径 `decode_history_dag → validate()` 会拒收篡改图谱（判据内断言），本修复守的是不走 decode 的 API 路径 | 改为 `checked_add(1)`，溢出返回与本函数其它退化父集同错的 `OpStateMismatch` |
| D11-⑥（`value_at` 批量化） | 前提失效 | 生产调用点全部按块一次：`begin_block`（`automation.rs:590`、`:1019`，每块求一次曲线值 + 平滑器插值）、`table_at`（`:2341`，每块建一次 CC 表）、`snap_to_start`（`:421`，构造/复位时一次）；`:2537` 是测试内调用。无逐帧重走，`values_at` 批量化无可省之处 | 不修、不立项 |

### 1.3 功能缺口（§1.2）

| 编号 | 结论 | 证据（活尖端） |
| :--- | :--- | :--- |
| §1.2-① MusicXML 导出缺失 | 仍成立（表述修正） | 全仓无 `export_musicxml`/`export_mxl`，仍成立；但报告"0 调用"不成立——`yeban-app/src/import_musicxml.rs` 调 `parse_musicxml`/`parse_mxl`，`score_to_notes` 除该文件外无调用者，且仍无 `MusicXmlScore -> Vec<Op>` 规划器 |
| §1.2-② MODEL-ISO-001 三层隔离 | 仍成立（表述修正） | `LocalMachineConfig` 跨 app/mcp/tui 0 调用（已核）；`SessionRuntimeState` 在 app 内只调静态 helper `ticks_per_bar`（`bridge.rs:1121`、`:9088`），无活态会话；`scene.rs:143-145` 静态占位已核。报告"仅接 yeban-mcp"未完全证实（MCP 活态使用未核） |
| §1.2-③ OS 密钥链缺失 | 仍成立 | `secret_store_for()` 返回 `BackendUnavailable`（已核）；阻塞于新增第三方依赖人类审批 |
| §1.2-④ redo/分支 UI 等 | 仍成立（复合项拆分） | `redo_with` 见 D9；分支切换 UI 缺失——`HostAction` 只有 Undo/Redo/Commit，无切换活跃分支 API（`elements.rs:6193`）；`crates/yeban-model/src/migration/` 不存在；`export.rs` 未展开 `loop_config`；`ops.rs` 现 13,001 行、`project.rs` 8,569 行（报告称 12,048/7,988，已过时）。但 redo UI 本身存在（`UndoTreeModal` + `undo-tree-redo-button` + `yeban_redo`），缺的只是分支管理入口 |
| §1.2-⑤ AST 只读字段 | 仍成立（带 nuance） | `solo_safe`/`folder_id`/`rng_seed`/`metadata`/`audio_config` 只能经整条 `TrackV3` 在 `AddTrack` 创建时设定，无专用 Op；`ops.rs` 内仅有的 `solo_safe = true` 写入是测试夹具（`:11756`、`:12122`）；`voice_leading`/`melody`/`rhythm` 前端暴露未核 |

### 1.4 已确认修复清单（§1.3，不重复报警）

16 个引用的提交哈希中 15 个可在仓库历史中解析；**`3cf43404`（T-DRUM-15
`.all()` 第二个哈希）不可解析**，疑似报告笔误（`ce666ae7` 存在）。其余
`09fab50b`、`7f9895d1f`、`71cbf1529` 均为活尖端祖先。`HashMap`/`HashSet` 在
三 crate 的 `src`（除测试/注释外）零命中，"良好"评级成立。
`ENGINE_CRATES_NO_GUI` 守卫的落点位置未钉死（只找到台账文档与 CI 引用），
未深入追查。

## 2. 本单修复清单（红 → 绿，全部实测）

| 修复 | 位置 | 红判据 → 绿 |
| :--- | :--- | :--- |
| D2 `-0.0` 撤销 | `ops.rs` 校验臂 + `canonical_zero` | `set_track_tune_negative_zero_round_trips_through_undo` |
| D6 字符计数 | `pitch.rs:188` | `fromstr_for_spelled_pitch_counts_characters_not_bytes` |
| D7 和弦 Unicode 切分 | `chord.rs:397-408` | `unicode_accidentals_parse_in_chord_symbols` |
| D8 CDATA + 零时值 | `musicxml.rs`（`Event::Cdata`、`finish_note`） | `cdata_text_with_ampersand_is_not_entity_expanded`、`zero_duration_notes_produce_no_note` |
| D11-① TrackName 计数 | `import.rs`（`track_names_attached`） | `split_track_names_are_not_counted_as_lost` |
| D11-① 调号 tick 缩放 | `import.rs`（`adopt_key_signature`） | `key_signatures_collapsing_to_the_same_model_tick_are_adopted` + 反面 `conflicting_key_signatures_at_the_same_model_tick_are_still_refused` |
| D11-① `start_tick + 1` 饱和 | `import.rs:648`、`:2148` | `model_note_span_saturates_at_u64_max` |
| D11-③ Windows 路径 | `drum_preset.rs`（`file_name_of`） | `windows_paths_split_on_backslash_too` |
| D11-④ 扫描清单 | `scan_guards.rs`（两清单）、`determinism_digests.rs`（两清单） | `scan_guards` 3/3、`determinism_digests` 7/7（循环守卫钉数 76/73/1/2 不变） |
| D11-⑤ `depth + 1` | `commit.rs:714` | `append_merge_rejects_depth_overflow_instead_of_panicking`（含 `validate()` 拒收篡改图谱断言） |
| 附带：FORMAT.md 计数既存红 | `drum_styles/FORMAT.md`（19→20，3 处） | `format_doc_factory_counts_match_the_style_directory`（基线 298/1 → 302/0 的一部分） |

红日志与绿日志见交付包 `logs/`（`red-*.log`、`green-repro.log`、
`green-D11-keytick.log`、`green-D11-keyconflict.log`、`scan-guards-after-add.log`）。

## 3. 测试结果

- 基线（改前，`--lib`）：model 360 通过 / 4 失败；theory 298 通过 / 1 失败；
  midi 261 通过 / 0 失败。
- 最终（改后，`--no-fail-fast` 三 crate 全目标）：**1406 通过 / 8 失败**。
  - model lib 362/4、theory lib **302/0**、midi lib **267/0**；其余集成目标全绿。
  - 8 个失败**全部是尖端既存**，与本单无关：
    - model 5 个（lib 4 个 history-cap + `model_isolation` 1 个 frozen-bytes
      970 vs 934）：干净基线 worktree（`905f79a38` 未改动）复现同一失败；
      修复已由 T-ISS-MX4M6ZE3（提交 `3f2070b46`）交付并 approved/collected，
      尚未合入 main，**勿重复修、勿重复立项**。
    - midi `smf_contract` 3 个（字节钉死哈希过期）：干净基线 worktree 复现
      **字节相同的失败**（`logs/baseline-smf-contract.log`）；属 pin 类判据，
      按 AGENTS.md §7 在 main 上修，见 §5-6。
- `cargo fmt --check` 通过；`cargo clippy -p yeban-model -p yeban-theory
  -p yeban-midi --all-targets -- -D warnings` 通过。
- 未跑：`cargo test -p yeban-app`（§5.8 8 GB 门槛，本机 6 GB cgroup，冷编译
  OOM；CI 判）；`cargo test --workspace`（§5.2 禁止）。

## 4. 第一波 123–131 去向（hub 管理面鲜核，2026-12-01 晚）

| 任务 | 状态 | 去向 |
| :--- | :--- | :--- |
| T-FIX-123 | done | engine 255-meter budget；`to=wb-dev-003` |
| T-FIX-124 | done | deferred-forward lane channel；`to=doubao-dev-004` |
| T-FIX-125 | done | plugin host path whitelist；`to=muse-ext-001` |
| T-FIX-126 | done | SFZ sandbox escape；`to=doubao-dev-003` |
| T-FIX-127 | done | libm transcendentals；`to=doubao-dev-002` |
| T-FIX-128 | done | TUI automation tick；`to=doubao-dev-004` |
| T-FIX-129 | done | ledger feature-alignment.md:220；`to=dou-dev-005` |
| T-FIX-130 | done | SongOverviewPanel/automation lane；`to` 为空 |
| T-FIX-131 | done | focus-* stubs；`to=muse-ext-001` |

（9 项全部 `state=done`；提交记录未逐项拉取，能查到哪步算哪步——状态面已确认。）

## 5. 建议立项清单（未当场上报，证据如下）

1. **D3 RemoveTrack 撤销丢 `track_order` 位置**：`ops.rs:837-842`（`RemoveTrack`
   无 `order_index`）、`project.rs:3010-3011`（`insert_track` 追加末尾）、
   `:3023`（`remove_track` 用 `retain`）。修复需 op 对 + 序列化设计。
2. **D4 `SecretMaterial` 零化可被 DSE 消除**：`local_config.rs:328-337`
   （`fill(0)` 无屏障；文档自认非密码学保证）。修复需引入 `zeroize`
   （`ZeroizeOnDrop`），依赖须人类审批。
3. **D9 缺 `CommitGraph::redo_with`**：`commit.rs` 只有 `undo_with`（`:1027`）；
   `undo_session::redo`（`crates/yeban-mcp/src/undo_session.rs:752`）逐步重走
   O(steps·K) 且非原子。修复需前向 API 设计（图谱无子节点索引）。
4. **D10 schema 契约漂移**：见 §1.1 D10 行全部子项（`MidiCc`、`delay_samples`、
   `invert_polarity`、`tune_offset_cents`、`plugin`、`gain_db`、`offset_samples`、
   `channel` null、`duration_ticks` 下界、`kind` enum）。面广且 `kind` 缺 enum
   是 deliberate 设计，需人类裁决后再同步 schema + ratchet。
5. **§1.2-① MusicXML 导出缺失**：全仓无 `export_musicxml`/`export_mxl`，无
   `MusicXmlScore -> Vec<Op>` 规划器（`import_musicxml.rs` 的解析调用已存在，
   勿再称"0 调用"）。
6. **§1.2-② MODEL-ISO-001 三层隔离未接实**：`LocalMachineConfig` 0 调用；
   `SessionRuntimeState` 仅静态 helper 调用；`scene.rs:143-145` 静态占位。
7. **§1.2-③ OS 密钥链缺失**：`secret_store_for()` 全返 `BackendUnavailable`；
   阻塞于新增第三方依赖人类审批。
8. **§1.2-④ 分支切换 UI 缺失**（复合项其余子项同列）：`HostAction` 无
   SwitchBranch（`elements.rs:6193`）；`migration/` 不存在；`export.rs` 未展开
   `loop_config`；`ops.rs`/`project.rs` God 文件拆分（13,001/8,569 行）。
9. **§1.2-⑤ AST 只读字段**：`solo_safe`/`folder_id`/`rng_seed`/`metadata`/
   `audio_config` 无专用写 Op；`voice_leading`/`melody`/`rhythm` 未暴露前端。
10. **D11-④ 资源守卫清单的 `drum_preset.rs` 例外裁决**：两个工厂登记测试
    按设计读 `drum_styles/`（`drum_preset.rs:4556`、`:4587` 的
    `std::fs::read_dir`）；二选一：重构两测试脱离运行期 fs，或给
    `no_criterion_reads_a_runtime_external_resource` 加窄例外（仅此两测试，
    其 fail-loud 行为与守卫动机不冲突）。
11. （观察，非立项）**`smf_contract` 3 个字节钉死红**：`smf_contract.rs:1788`、
    `:1961` 及 volume/pan 判据；干净基线复现字节相同。属 pin 类判据，管理侧
    在 main 上裁决（重钉或修导出变化）。

## 6. 对原报告的修正记录

- D7 代码形态：实为 `split_at` 字节扫描，非简单 `.bytes()` 循环（失效机制一致）。
- D11-④ "3 处漏列"不精确：实为 5 处清单，4 处漏列（`scan_guards`×2、
  `determinism_digests`×2）+ 1 处（`assertion_bounds_audit`）本来就有。
- §1.2-① "0 调用"不成立（见 §1.3 行）；§1.2-② "仅接 yeban-mcp"未完全证实；
  §1.3 `3cf43404` 不可解析。
- D11-② `alter as i32` 与 D11-⑥ `value_at` 批量化：前提失效（见表）。
- 报告引用的行号多处已漂移（如 `ops.rs` 12,048 行 → 现 13,001 行），结论均按
  活尖端符号重核，未按行号盲信。
