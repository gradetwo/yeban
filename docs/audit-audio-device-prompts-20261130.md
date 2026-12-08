# Audit: audio-device-missing prompts (read-only)

RECEIPT
base: 7284085640440e97912d97f05a31aeeeed30c010
branch: work-T-FIX-2002376
commit: cae35b4e43804cc802c51553ddcabef6a8c8f088
box: local-vm
fmt: not-run (read-only audit; no code changes)
clippy: not-run (read-only audit; no code changes)
tests: not-run (read-only audit; no code changes)
logs: evidence-audit-20261130.log
flags: read-only, no-build, no-full-tests

> The authoritative delivery receipt is the standalone RECEIPT.md shipped
> with this submission, which carries the final delivery commit hash. The
> report body itself contains no other key-style header lines.

## 2026-12-07 current-status review (append-only)

This dated section re-reviews the 2026-11-30 audit against live tip
`3a06e8b2b8c18303cf7f68735ba0b21c6c140de3`. It does not rewrite the historical
findings below, and it does not claim those findings never stood.

- **F2 — resolved** by `7680ae85cecc8a4c85f00317a4e32a291bcd98e2`: the startup
  toast now has a `DeviceError::NamedOutputDeviceUnavailable` branch that names
  the requested device, lists the currently available output devices, and points
  to Settings → Audio as the next step.
- **F3 log-only — resolved** by `6be3b3fa581f73f552d67e74329f0fc548d2ff96`:
  `device_watch_user_notice` and `apply_device_watch_notice` now put endpoint
  changes, reopen success, and reopen failure into the audio status line and a
  toast, rather than leaving them only in `eprintln!`.
- **F3 worst sub-case — superseded.** Windows 输出现已改由自研 WASAPI 输出后端
  (`crates/yeban-engine/src/device/wasapi_output.rs`) 承担；该后端每次枚举、打开、
  重建都新建一个 `IMMDeviceEnumerator`，因此 `audiosrv` 重启后不再永久静音，
  “只能重启应用”不再是唯一恢复口径。cpal 进程级 `OnceLock` 边界现在只覆盖输入腿、
  测试音协商与非 Windows 的 cpal 输出腿；它 **不是** Windows 输出现况。
- **F4 silent default switch — resolved for `DefaultChanged`.** The watch now
  writes “系统默认音频设备已变化，正在切换输出…” to the status line and shows a
  toast. The other half still stands: when the user pinned a named device, a
  system-default change does not rebuild that stream.
- **F1 and F5 — still open.** No-device startup still relies on a non-error toast,
  and busy-vs-missing is still collapsed at startup. The follow-up fix order is
  `T-FIX-2014002`（“修复启动无音频设备提示消失且忙/缺不分”，审计 476 F1/F5），
  dispatched separately by management; this documentation ticket does not change
  code for it.
- **Anchor and receipt provenance.** All `file:line` anchors in the historical
  body have been replaced with file + symbol/selector anchors. The historical
  receipt's delivery commit is not verifiable in current `main` history; no
  replacement hash is fabricated (see O-01 below).


## Scope and method

- Baseline: yeban `origin/main` at `7284085640440e97912d97f05a31aeeeed30c010`
  (verified with `git ls-remote origin main` at audit time).
- Method: read-only static audit only — text search, targeted file reads, no
  code changes, no builds, no full test runs.
- Question answered: for each of the four scenarios — (a) no audio device at
  all, (b) the selected device is unplugged / disappears, (c) the default
  device changes mid-session, (d) device sample rate differs from the
  project — what does the user actually see, and can they tell what to do
  next?
- Coverage: output device paths are fully traced (startup, settings panel,
  endpoint watch, toast/banner surfaces). Input device paths are traced for
  record-start failure and mid-record loss. Not covered: live reproduction
  on real hardware (no device was unplugged during this audit; all
  conclusions are code-reading, pinned by the cited tests), Windows
  WASAPI-only branches (read, not executed), the TUI/headless front-ends,
  and non-Chinese locales (all device prompts found are hard-coded Chinese;
  see observation O3).

## Verdict

5 paths where the user cannot tell what to do next. The common shape: the
failure is handled correctly at the engine layer (no panic, no silent
fallback to the wrong device), but the user-facing surface either vanishes
after 4 seconds, never reaches the UI at all, or names no device and no
action. The record path is the counterexample — it does this right.

## Findings: paths where the user cannot judge the next step

### F1 — No device at startup: the only prompt is a 4-second toast, then nothing — *still open (2026-12-07)*

- What happens: `EngineHost::open_device` fails, the app degrades to
  control-surface-driven mode (wall-clock pump moves the playhead, no
  sound). The failure is shown only as a non-error toast
  (`crates/yeban-app/src/main.rs`（启动 `open_device` 失败 toast 分支）):
  "没有可用的音频输出设备 · 播放将静音；编辑、渲染与导出不受影响".
- Why the user is stuck: the toast is non-error, so the Slint timer
  dismisses it after 4 seconds (`crates/yeban-app/ui/app.slint` toast timer,
  `interval: 4s`, only when `!toast-is-error`). The engine-error banner
  is NOT set on this path — it is only written when a snapshot publish
  fails (`crates/yeban-app/src/host.rs`, `apply_engine_error`), and publishing
  succeeds in control-driven mode. After 4 seconds there is
  no persistent indicator anywhere in the main window: pressing play moves
  the playhead with no sound and no prompt.
- The only persistent surface is the Settings → Audio status line
  ("音频输出未接线（控制面驱动：编辑与导出照常，播放无声）",
  `crates/yeban-app/src/host.rs`（`audio_device_status_line`）), which the user only sees if they
  open that panel. Nothing ever tells the user to open it.
- The toast also names no next step: no "打开设置 → 音频换一台设备",
  no "插上设备后重新打开工程", no "检查设备是否被占用".
- Suggested issue title: "No-device startup toast vanishes after 4s; no
  persistent indicator and no recovery action".

### F2 — Named device missing at startup: the toast does not name the device — *historical; resolved by `7680ae85c`*
> **2026-12-07 status:** fixed; the current startup toast names the device, lists available devices, and points to Settings → Audio. The text below is the 2026-11-30 historical state.

- What happens: the user previously picked a named device (e.g. "USB
  Audio"); at startup it is gone. The engine returns
  `DeviceError::NamedOutputDeviceUnavailable`, whose message names the
  device and explicitly refuses silent fallback to the default
  (`crates/yeban-engine/src/device.rs`（`DeviceError::NamedOutputDeviceUnavailable`）).
- Why the user is stuck: the startup toast matches only the
  `SampleRateMismatch` arm and falls through to the generic arm
  (`crates/yeban-app/src/main.rs`（启动 toast 的 `DeviceError` 分流）), so the UI shows the same
  generic "没有可用的音频输出设备" text as F1. The device name survives
  only in the terminal log (`cli::emit`) and in the Settings panel, where
  the missing selection is kept visible as "XXX（未连接）"
  (`crates/yeban-app/src/host.rs`; test
  `audio_device_choices_keep_a_missing_selection_visible`). A user who never opens the
  panel cannot tell which device is missing, or whether the problem is
  "no device at all" vs "my USB box is unplugged".
- Suggested issue title: "Startup toast swallows the named-device name;
  user cannot tell which device is missing".

### F3 — Device unplugged mid-session: rebuild retries are log-only, and after an audio-service restart recovery is impossible and unannounced — *historical; log-only resolved by `6be3b3fa5`, worst sub-case superseded*
> **2026-12-07 status:** log-only no longer current; endpoint changes now reach the status line and toast. The Windows worst sub-case is superseded by the in-house WASAPI leg (see the status review above). The text below is the 2026-11-30 historical state.

- What happens: the endpoint watch (`ProductionLoop::watch_device`,
  `crates/yeban-app/src/host.rs`, 1 Hz) detects
  `DefaultChanged` / `DeviceGone` / `Invalidated` and rebuilds the stream
  on the same expectation, with exponential backoff (1s → 30s). Every
  outcome is reported only via `eprintln!` (`DEVICE-ENDPOINT action=reopen
  ok=0/1 ...`). No toast, no banner, no status-line change.
- Why the user is stuck: while rebuilds fail (device still unplugged),
  playback is silent for minutes with no UI indication at all. When the
  rebuild succeeds, sound silently resumes (or silently moves to another
  device — see F4). The user cannot distinguish "the app is broken" from
  "the device is still gone" from "it will come back on its own".
- Worst sub-case **as read on 2026-11-30; superseded on 2026-12-07**:
  after the Windows audio service restarted, the then-used cpal 0.18.2 leg
  failed with `RPC_E_CHANGED_MODE` (`0x80010106`) because cpal caches the
  `IMMDeviceEnumerator` in a process-level `OnceLock` (cpal boundary recorded
  in `crates/yeban-engine/src/device/wasapi_output.rs` module docs). Restarting
  the app was then the only recovery, and the UI did not say so. That is
  **not** the current Windows-output state: the in-house WASAPI leg creates a
  fresh enumerator per rebuild and recovers after `audiosrv`; see the
  2026-12-07 status review above.
- Suggested issue title: "Endpoint-watch rebuild failures are log-only;
  after audiosrv restart playback is silently dead with no prompt".

### F4 — Default device changes mid-session: sound silently moves to another device — *historical; default-change prompt resolved, pinned-device half still stands*
> **2026-12-07 status:** `DefaultChanged` now shows “正在切换输出…” in the status line and a toast; the pinned-named-device no-rebuild half still stands. The text below is the 2026-11-30 historical state.

- What happens: the user is on "系统默认"; they plug in headphones or
  switch to Bluetooth. The watch detects `EndpointHealth::DefaultChanged`
  and rebuilds the stream on the new default (`crates/yeban-engine/src/device.rs`（`EndpointHealth` 枚举）. The rebuild is silent by
  design — no prompt on success.
- Why the user is stuck: the sound output moves (e.g. speakers →
  headphones, or the reverse) with no notice. A user who expected sound
  from the previously-used device hears nothing from it and has no signal
  that the app deliberately followed the system default, nor any hint that
  picking a named device in Settings → Audio would pin the output.
  (The named-device case is correct by design — no rebuild when the user
  pinned a device — so this finding applies only to the "系统默认" choice.)
- Suggested issue title: "Default-endpoint switch moves output silently;
  no notice that sound followed the system default".

### F5 — Device busy (occupied by another program) is indistinguishable from "no device" — *still open (2026-12-07)*

- What happens: cpal reports the device as busy / unavailable
  (`Backend` error). The startup toast (F1) and the humanized banner
  (`humanize_engine_error`, `crates/yeban-app/src/host.rs`（`humanize_engine_error`）)
  both collapse "busy" and "missing" into one sentence. The banner text
  does mention "（可能被其它程序占用）", but that banner is only reached
  via publish failure, not via the startup open-device failure — so at
  startup the user sees the generic text with no mention of occupancy.
- Why the user is stuck: the two causes have different fixes (close the
  occupying program / pick another device vs plug a device in), but the
  prompt gives neither. The code comment itself notes cpal text cannot
  reliably distinguish the two (`crates/yeban-app/src/host.rs`（`humanize_engine_error` 注释）) —
  that is exactly why the prompt should offer both actions instead of
  none.
- Suggested issue title: "Device-busy vs no-device collapsed into one
  prompt with no action for either cause".

## Paths that are handled well (evidence they were checked, not findings)

- **Record start with no input device**: `RecordError::Source` surfaces
  via `apply_record_outcome` (`crates/yeban-app/src/host.rs`（`apply_record_outcome`）)
  as an error toast (persistent until dismissed): "录音没能开始：
  打开录音输入源失败：…。检查一下录音设备是否可用，然后按一次「录音」
  重试。" — names the failure and gives a concrete next step.
- **Input device lost mid-record**: the T-FIX-508 watchdog stops the
  recording and toasts "录音已停止：输入设备连续没有送来帧（可能被拔掉，
  或音频服务重启了）。这条 take 没有保存，检查设备后再按一次「录音」
  重试。" (`crates/yeban-app/src/host.rs`（`apply_record_outcome` 的录音中断提示）). Actionable and
  persistent.
- **Settings panel, missing selection kept visible**: a selected-but-gone
  device is shown as "XXX（未连接）" and never silently replaced by the
  default (`crates/yeban-app/src/host.rs`; test
  `audio_device_choices_keep_a_missing_selection_visible`). Enumeration
  failures are surfaced in the panel status line instead of being swallowed
  (`audio_panel_enumeration_notice`, `crates/yeban-app/src/host.rs`, T-FIX-1910).
- **Sample-rate mismatch**: since T-FIX-72, negotiation accepts the device
  rate and converts in real time instead of refusing
  (`crates/yeban-engine/src/device.rs`, `negotiate`). The
  conversion is disclosed in the Settings status line ("工程 48000 Hz 实时
  转换中", `crates/yeban-app/src/host.rs`（`audio_device_status_line` 的转换提示）) and in the terminal
  device line ("采样率转换: 工程 X Hz → 设备 Y Hz",
  `crates/yeban-app/src/engine_host.rs`（`DeviceOpening::status_line`）). No user action is
  needed (pitch and speed stay correct), so the lack of a proactive prompt
  is not counted as a finding — but note the disclosure only exists in
  the panel and the terminal, never in the main window.

## Observations (not "cannot judge the next step", recorded for completeness)

- **O1 — Rate-mismatch startup copy is a retained error branch; `negotiate`
  no longer produces it.** 2026-12-07 review: the live-tip `SampleRateMismatch`
  arm now reads “音频设备采样率 {device_rate} Hz 与工程 {want_rate} Hz 不一致 ·
  已按设备率实时转换（不会静音）；如需原生速率请换用支持 {want_rate} Hz 的输出设备”
  (`crates/yeban-app/src/main.rs` startup `DeviceError` branch). The core
  conclusion stands: since T-FIX-72, `negotiate`
  (`crates/yeban-engine/src/device.rs`) no longer returns this error, so this
  branch is retained for the public API and other callers, not reached by the
  normal startup negotiation path.
- **O2 — Record-start failure embeds raw English backend text.** The
  actionable toast ("录音没能开始：…") interpolates the raw
  `RecordError::Source` string, which for a missing input device is the
  English cpal text "no default input device available"
  (`crates/yeban-engine/src/device.rs`（`RecordError::Source` 的 cpal 文本）). The next step is given,
  so this is polish, not a blocker.
- **O3 — Device prompts are hard-coded Chinese.** All toast/banner/status
  strings cited above are literal Chinese in Rust source
  (`crates/yeban-app/src/main.rs`, `crates/yeban-app/src/host.rs`). Other
  dynamic messages in the same files use a nine-language table (e.g.
  `stems_no_project_message` in `crates/yeban-app/src/host.rs`);
  the device prompts do not. A non-Chinese-locale user cannot read the
  next step even where one is given.
- **O4 — Input unplug while not recording needs no prompt.** No input
  stream is open, so there is nothing to report; not a gap.

- **O-01 — Historical delivery receipt is not verifiable in current `main`.**
  The receipt block at the top records a delivery commit from the 2026-11-30
  audit; that commit is not present in current `main` history. This is recorded
  as a provenance limitation, and no replacement hash is invented.

## Scenario table

| # | Scenario | User sees | Can they tell the next step? |
|---|----------|-----------|------------------------------|
| a | No output device at startup | 4s toast, then nothing persistent | No — F1, F5 |
| a | Named device missing at startup | Toast names the missing device, lists available devices, points to Settings → Audio | Yes — F2 fixed by `7680ae85c` |
| b | Selected device unplugged mid-session | Status line + toast for disconnect, reopen (success/failure); Windows WASAPI rebuilds without permanent mute | Yes — F3 fixed by `6be3b3fa5`; historical worst sub-case superseded |
| b | Input device lost mid-record | Persistent error toast with retry steps | Yes |
| c | Default device changes | Status line + “系统默认音频设备已变化，正在切换输出…” toast | Yes — F4 default-change half fixed; pinned-device half unchanged |
| c | Named device pinned, default changes | Nothing changes (correct) | n/a |
| d | Device rate ≠ project rate | Conversion disclosed only in panel/terminal | Yes (no action needed) |
| — | Record start, no input device | Error toast with retry steps (raw English reason) | Yes, with O2 polish note |

## Evidence commands (all read-only)

```sh
git ls-remote origin main
grep -rn "没有可用的音频输出设备" crates/yeban-app/src/host.rs crates/yeban-app/src/main.rs
grep -rn "DEVICE-ENDPOINT action=reopen" crates/yeban-app/src/host.rs
grep -n "interval: 4s" crates/yeban-app/ui/app.slint
grep -rn "实时转换中" crates/yeban-app/src/host.rs
grep -rn "录音没能开始" crates/yeban-app/src/host.rs
```

Full grep output is in `evidence-audit-20261130.log` in the
submission bundle.
