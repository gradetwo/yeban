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

### F1 — No device at startup: the only prompt is a 4-second toast, then nothing

- What happens: `EngineHost::open_device` fails, the app degrades to
  control-surface-driven mode (wall-clock pump moves the playhead, no
  sound). The failure is shown only as a non-error toast
  (`crates/yeban-app/src/main.rs:562-612`):
  "没有可用的音频输出设备 · 播放将静音；编辑、渲染与导出不受影响".
- Why the user is stuck: the toast is non-error, so the Slint timer
  dismisses it after 4 seconds (`crates/yeban-app/ui/app.slint:1857-1872`,
  `interval: 4s`, only when `!toast-is-error`). The engine-error banner
  is NOT set on this path — it is only written when a snapshot publish
  fails (`crates/yeban-app/src/host.rs:8124-8152`, `apply_engine_error`),
  and publishing succeeds in control-driven mode. After 4 seconds there is
  no persistent indicator anywhere in the main window: pressing play moves
  the playhead with no sound and no prompt.
- The only persistent surface is the Settings → Audio status line
  ("音频输出未接线（控制面驱动：编辑与导出照常，播放无声）",
  `crates/yeban-app/src/host.rs:4714`), which the user only sees if they
  open that panel. Nothing ever tells the user to open it.
- The toast also names no next step: no "打开设置 → 音频换一台设备",
  no "插上设备后重新打开工程", no "检查设备是否被占用".
- Suggested issue title: "No-device startup toast vanishes after 4s; no
  persistent indicator and no recovery action".

### F2 — Named device missing at startup: the toast does not name the device

- What happens: the user previously picked a named device (e.g. "USB
  Audio"); at startup it is gone. The engine returns
  `DeviceError::NamedOutputDeviceUnavailable`, whose message names the
  device and explicitly refuses silent fallback to the default
  (`crates/yeban-engine/src/device.rs:668-680`).
- Why the user is stuck: the startup toast matches only the
  `SampleRateMismatch` arm and falls through to the generic arm
  (`crates/yeban-app/src/main.rs:600-606`), so the UI shows the same
  generic "没有可用的音频输出设备" text as F1. The device name survives
  only in the terminal log (`cli::emit`) and in the Settings panel, where
  the missing selection is kept visible as "XXX（未连接）"
  (`crates/yeban-app/src/host.rs:4668-4690`). A user who never opens the
  panel cannot tell which device is missing, or whether the problem is
  "no device at all" vs "my USB box is unplugged".
- Suggested issue title: "Startup toast swallows the named-device name;
  user cannot tell which device is missing".

### F3 — Device unplugged mid-session: rebuild retries are log-only, and after an audio-service restart recovery is impossible and unannounced

- What happens: the endpoint watch (`ProductionLoop::watch_device`,
  `crates/yeban-app/src/host.rs:8739-8900`, 1 Hz) detects
  `DefaultChanged` / `DeviceGone` / `Invalidated` and rebuilds the stream
  on the same expectation, with exponential backoff (1s → 30s). Every
  outcome is reported only via `eprintln!` (`DEVICE-ENDPOINT action=reopen
  ok=0/1 ...`). No toast, no banner, no status-line change.
- Why the user is stuck: while rebuilds fail (device still unplugged),
  playback is silent for minutes with no UI indication at all. When the
  rebuild succeeds, sound silently resumes (or silently moves to another
  device — see F4). The user cannot distinguish "the app is broken" from
  "the device is still gone" from "it will come back on its own".
- Worst sub-case, documented in the code itself: after the Windows audio
  service restarts, rebuild fails permanently with `RPC_E_CHANGED_MODE`
  (`0x80010106`) because cpal 0.18.2 caches the `IMMDeviceEnumerator` in
  a process-level `OnceLock` (`crates/yeban-engine/src/device.rs:1594-1650`
  backend docs; `crates/yeban-app/src/host.rs:8739` watch docs: "本票不声称
  端点变更后自动恢复出声"). The only fix is restarting the app, and
  nothing in the UI ever says so. The user is left with a permanently
  silent session and no next step.
- Suggested issue title: "Endpoint-watch rebuild failures are log-only;
  after audiosrv restart playback is silently dead with no prompt".

### F4 — Default device changes mid-session: sound silently moves to another device

- What happens: the user is on "系统默认"; they plug in headphones or
  switch to Bluetooth. The watch detects `EndpointHealth::DefaultChanged`
  and rebuilds the stream on the new default (`crates/yeban-engine/src/
  device.rs:140-260`, `EndpointHealth` enum). The rebuild is silent by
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

### F5 — Device busy (occupied by another program) is indistinguishable from "no device"

- What happens: cpal reports the device as busy / unavailable
  (`Backend` error). The startup toast (F1) and the humanized banner
  (`humanize_engine_error`, `crates/yeban-app/src/host.rs:8160-8190`)
  both collapse "busy" and "missing" into one sentence. The banner text
  does mention "（可能被其它程序占用）", but that banner is only reached
  via publish failure, not via the startup open-device failure — so at
  startup the user sees the generic text with no mention of occupancy.
- Why the user is stuck: the two causes have different fixes (close the
  occupying program / pick another device vs plug a device in), but the
  prompt gives neither. The code comment itself notes cpal text cannot
  reliably distinguish the two (`crates/yeban-app/src/host.rs:8195-8205`) —
  that is exactly why the prompt should offer both actions instead of
  none.
- Suggested issue title: "Device-busy vs no-device collapsed into one
  prompt with no action for either cause".

## Paths that are handled well (evidence they were checked, not findings)

- **Record start with no input device**: `RecordError::Source` surfaces
  via `apply_record_outcome` (`crates/yeban-app/src/host.rs:10848-10866`)
  as an error toast (persistent until dismissed): "录音没能开始：
  打开录音输入源失败：…。检查一下录音设备是否可用，然后按一次「录音」
  重试。" — names the failure and gives a concrete next step.
- **Input device lost mid-record**: the T-FIX-508 watchdog stops the
  recording and toasts "录音已停止：输入设备连续没有送来帧（可能被拔掉，
  或音频服务重启了）。这条 take 没有保存，检查设备后再按一次「录音」
  重试。" (`crates/yeban-app/src/host.rs:10853-10854`). Actionable and
  persistent.
- **Settings panel, missing selection kept visible**: a selected-but-gone
  device is shown as "XXX（未连接）" and never silently replaced by the
  default (`crates/yeban-app/src/host.rs:4668-4690`, pinned by test
  `audio_device_choices_keep_a_missing_selection_visible`). Enumeration
  failures are surfaced in the panel status line instead of being swallowed
  (`audio_panel_enumeration_notice`, `crates/yeban-app/src/host.rs:4786-4815`,
  T-FIX-1910).
- **Sample-rate mismatch**: since T-FIX-72, negotiation accepts the device
  rate and converts in real time instead of refusing
  (`crates/yeban-engine/src/device.rs:1112-1130`, `negotiate`). The
  conversion is disclosed in the Settings status line ("工程 48000 Hz 实时
  转换中", `crates/yeban-app/src/host.rs:4725-4728`) and in the terminal
  device line ("采样率转换: 工程 X Hz → 设备 Y Hz",
  `crates/yeban-app/src/engine_host.rs:497-521`). No user action is
  needed (pitch and speed stay correct), so the lack of a proactive prompt
  is not counted as a finding — but note the disclosure only exists in
  the panel and the terminal, never in the main window.

## Observations (not "cannot judge the next step", recorded for completeness)

- **O1 — The actionable rate-mismatch message is now unreachable.** The
  startup toast has a `SampleRateMismatch` arm with concrete actions
  ("请换用支持 {want_rate} Hz 的输出设备，或把工程采样率改为
  {device_rate} Hz", `crates/yeban-app/src/main.rs:600-603`), but
  `negotiate` no longer returns that error since T-FIX-72
  (`crates/yeban-engine/src/device.rs:736-744`). The only rate-mismatch
  copy with recovery steps can no longer be reached; the live path is the
  silent conversion above.
- **O2 — Record-start failure embeds raw English backend text.** The
  actionable toast ("录音没能开始：…") interpolates the raw
  `RecordError::Source` string, which for a missing input device is the
  English cpal text "no default input device available"
  (`crates/yeban-engine/src/device.rs:657-660`). The next step is given,
  so this is polish, not a blocker.
- **O3 — Device prompts are hard-coded Chinese.** All toast/banner/status
  strings cited above are literal Chinese in Rust source
  (`crates/yeban-app/src/main.rs`, `crates/yeban-app/src/host.rs`). Other
  dynamic messages in the same files use a nine-language table (e.g.
  `stems_no_project_message`, `crates/yeban-app/src/host.rs:17128-17140`);
  the device prompts do not. A non-Chinese-locale user cannot read the
  next step even where one is given.
- **O4 — Input unplug while not recording needs no prompt.** No input
  stream is open, so there is nothing to report; not a gap.

## Scenario table

| # | Scenario | User sees | Can they tell the next step? |
|---|----------|-----------|------------------------------|
| a | No output device at startup | 4s toast, then nothing persistent | No — F1, F5 |
| a | Named device missing at startup | Generic toast, name swallowed | No — F2 |
| b | Selected device unplugged mid-session | Nothing in UI; log-only retries | No — F3 |
| b | Input device lost mid-record | Persistent error toast with retry steps | Yes |
| c | Default device changes | Sound silently moves device | No — F4 |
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
