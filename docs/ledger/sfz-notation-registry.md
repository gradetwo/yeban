# SFZ 记谱注册表（生成物）

> **状态**：生成物；不要手工编辑。唯一事实源是 `assets/samples/**/*.sfz` 与
> `assets/samples/manifest.json`，生成器在 `scripts/dev/sfz_notation_registry.py`。

## 口径

- `assets/samples/sfz-notation-registry.csv`：CSV 列固定为
  `instrument,sfz_path,sample_path,written_key,spelling,octave_shift,sample_root_midi,evidence_source,verdict`。
- 覆盖范围：至少覆盖所有在 `key` / `lokey` / `hikey` / `pitch_keycenter` 中使用音名写法的 SFZ；
  本仓当前这类 SFZ 为 3 个（Discord GM Sitar 的三个文件），注册表 525 行。
- 1,394 个只有数字写法、没有音名写法的 SFZ 不计入本注册表；它们不能提供八度拼写证据，
  只在报告中计数（全库数字 key 声明 77,167 个）。
- `spelling`：只允许 `name` / `number`。数字写法一律 `number`，不得用作八度证据。
- `octave_shift`：只允许 `-24` / `-12` / `0` / `+12` / `+24` 或 `null`（未判定）。
- `sample_root_midi`：只取 WAV `smpl` 的 `dwMIDIUnityNote`；没有音频字节或没有该字段时为 `null`。
- `verdict`：
  - `match`：`written_key` 能换算 MIDI，且与 WAV root 精确相等；必须有 WAV `smpl` 证据。
  - `mismatch`：有 WAV root，但与 `written_key` 不相等；`octave_shift` 仅在差值为
    `-24/-12/+12/+24` 半音时填写，否则为 `null`。
  - `unverified`：没有 WAV root、数字写法、音名缺八度，或证据不足。`unverified` 不是通过。
- 本仓是 registry-only 形态（manifest 只有指针，没有 WAV/FLAC/OGG/MP3/AIF 字节），
  因此当前 525 行全部为 `unverified`，`match`/`mismatch` 均为 0；这是诚实的未知，不是审计通过。

## 生成与校验

```bash
python3 scripts/dev/sfz_notation_registry.py generate
python3 scripts/dev/sfz_notation_registry.py check
python3 scripts/dev/sfz_notation_registry.py check --red-control
```

`generate` 同时写 `assets/samples/sfz-notation-registry.csv` 和
`assets/samples/sfz-notation-registry-report.md`；CSV 是生成物，重跑必须字节一致。
`check --red-control` 会向校验器种入缺文件、非法 `octave_shift`、无证据 `match` 三类坏行，
三者都必须令校验失败。

## 不在本单范围

不修改 SFZ 装载器八度行为、不修改采样 SFZ 内容、不下载音频字节、不把 `unverified`
当作八度正确、不把注册表缺失降级成逐文件缺失盘点。
