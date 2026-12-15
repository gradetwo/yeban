# SFZ 记谱注册表（手工维护的口径文档）

> **状态**：手工维护的口径文档。唯一事实源是 `assets/samples/**/*.sfz` 与
> `assets/samples/manifest.json`，生成器在 `scripts/dev/sfz_notation_registry.py`，
> 只写 CSV 与 report（`docs/ledger/sfz-notation-registry.csv` 与
> `docs/ledger/sfz-notation-registry-report.md`），不写本文件。

## 口径

- `docs/ledger/sfz-notation-registry.csv`：CSV 列固定为
  `instrument,sfz_path,sample_path,resolution_mode,written_key,spelling,octave_shift,sample_root_midi,evidence_source,verdict`。
- 覆盖范围：至少覆盖所有在 `key` / `lokey` / `hikey` / `pitch_keycenter` 中使用音名写法的 SFZ；
  本仓当前这类 SFZ 为 3 个（Discord GM Sitar 的三个文件），注册表 525 行。
  其中 234 行来自 `105-Sitar/Sitar.sfz` 对 `105-Sitar.sfz` 的近重复镜像：两文件同为 78 个 region，
  `pitch_keycenter` / `lokey` / `hikey` 三元组序列逐条一致（首条 `c2 / c0 / c#2`，末条 `g5 / g5 / c7`），
  逐行 `sample_path` 也相同，只是 `sample=` 前缀写法不同（前者裸写 `Str01.flac`，后者写 `105-Sitar/Str01.flac`）；
  去掉这个镜像文件后剩 291 行。全表 `sample_path` 只有 45 个不同的样本文件（`Str01..26`、`Ssld01..19`），
  region 数多于样本文件数是正常的复用。**「525 行」是文件×region×音名键的行数口径，既不等于 525 个互不相同的样本，也不等于 291 个。**
- 1,394 个只有数字写法、没有音名写法的 SFZ 不计入本注册表；它们不能提供八度拼写证据，
  只在报告中计数（全库数字 key 声明 77,167 个）。
- `resolution_mode`：记录 sample 引用落到 manifest 路径的方式（`manifest-exact` / `manifest-casefold` / `manifest-unique-basename` / `manifest-unique-basename-global`）。`manifest-unique-basename*` 是 basename 唯一回退，不能当作精确路径证据。
  `manifest-exact` 的「精确」是对**解析后**的 manifest id 精确，不是对 SFZ 原文 `sample=` 字面串精确：解析器从 SFZ 所在目录起逐级拼父目录，再与扁平化后的 manifest id 比对。因此 `105-Sitar.sfz` 的 `sample=105-Sitar/Str01.flac` 与 `105-Sitar/Sitar.sfz` 的 `sample=Str01.flac` 会落到同一个 manifest id（`.../Melodic/105-Sitar/Str01.flac`），两者都判 `manifest-exact`。本仓当前 468 行 `manifest-exact` 即这两个文件各 234 行。反例是 `SitarSliding.sfz` 的 57 行（19 个 region × `pitch_keycenter` / `lokey` / `hikey` 3 个音名键；19 是 region 数，不是表行数）：该文件 19 个 region 的 `sample=IndianStrings/Sitar/SsldNN.flac` 相对路径在 manifest 中不存在，按 basename 唯一回退到 `105-Sitar/SsldNN.flac`，判 `manifest-unique-basename`。按 SFZ 相对路径铺字节与按 manifest id 铺字节可能落到不同路径，验收时不得把 `manifest-exact` 当作 SFZ 相对路径的证据。
- `spelling`：只允许 `name` / `number`。数字写法一律 `number`，不得用作八度证据。
- `octave_shift`：只允许 `-24` / `-12` / `0` / `+12` / `+24` 或 `null`（未判定）。
- `sample_root_midi`：只取 WAV `smpl` 的 `dwMIDIUnityNote`；没有音频字节或没有该字段时为 `null`。
  字节证据见下节 `--sample-root`：FLAC/OGG/MP3/AIF 无可读嵌入根音，写 `null` 并按格式原因计数。
- `verdict`：
  - `match`：`written_key` 能换算 MIDI，且与 WAV root 精确相等；必须有 WAV `smpl` 证据，
    且字节 sha256 与 manifest 一致。
  - `mismatch`：有 WAV root，但与 `written_key` 不相等；`octave_shift` 仅在差值为
    `-24/-12/+12/+24` 半音时填写，否则为 `null`。
  - `unverified`：没有 WAV root、数字写法、音名缺八度，或证据不足。`unverified` 不是通过。
  - 无字节、无嵌入根音、数字写法一律 `unverified` 并按原因单独计数，禁止并入 `match`。
  - 换算用 IPN 音名标准，C4=60：`midi = (octave + 1) * 12 + 音级`（C=0、D=2、E=4、F=5、G=7、A=9、B=11，
    `#`+1、`b`-1）；`match/mismatch` 必须附 `written_key` 与 `sample_root_midi` 的换算证据。
- 本仓是 registry-only 形态（manifest 只有指针，没有 WAV/FLAC/OGG/MP3/AIF 字节），
  因此当前 525 行全部为 `unverified`，`match`/`mismatch` 均为 0；这是诚实的未知，不是审计通过。

## 字节核对（--sample-root）

生成器/校验器接受 `--sample-root <path>`，或等价环境变量
`SFZ_NOTATION_SAMPLE_ROOT`（命令行优先于环境变量；两者都不给时为干净基线，不读仓库外字节）。
sample root 按仓库布局镜像：sample `assets/samples/<instrument>/.../x.wav`
从 `<sample-root>/assets/samples/<instrument>/.../x.wav` 读取。取回的字节放在仓库外，
不提交进仓库、不进补丁包，registry-only 口径不变。

- sha 门禁：同一 `sample_path` 的字节 sha256 必须与 manifest 一致才可作证据；
  不一致或缺字节响亮列出（报告 `Sample-root 字节核对` 节与汇总计数），该行保持 `unverified`。
- 根音来源（逐格式）：
  - WAV：读 `smpl` 块 `dwMIDIUnityNote`（块内偏移 12）；无 smpl 或块过短时为 `null`，原因 `no-smpl-chunk`。
  - FLAC/OGG/MP3/AIF：无可读嵌入根音元数据，写 `null`，原因 `non-wav-no-root-metadata`。
  - 不从文件名臆造根音。
- `unverified` 原因（汇总中按原因计数）：`no-audio-bytes`（未提供 sample root 且仓内无字节）、
  `sample-root-missing`（已提供 root 但缺该文件字节）、`sha256-mismatch`、
  `no-smpl-chunk`、`non-wav-no-root-metadata`、
  `number-spelling-not-octave-evidence`、`name-without-octave`。
- 证明：合成 WAV 夹具（带 smpl，测试生成物，不冒充真实采样）覆盖 `match` 与 `mismatch` 两条路径；
  见 `scripts/dev/test_sfz_notation_registry.py` 的 `SampleRootTests`，另有 sha 不一致红对照
  （篡改 match 行背后的字节后 `check --sample-root` 必须报错）。
- 真实字节核对：以 discord-gm-sitar 为例，从上游 `sfzinstruments/Discord-SFZ-GM-Bank`
  取回 45 个 `.flac`（`105-Sitar/Str01..26`、`Ssld01..19`），逐项对 manifest sha256；
  其样本均为 FLAC，故即使 sha 通过也无嵌入根音，行保持 `unverified`
  （原因 `non-wav-no-root-metadata`）；`match/mismatch` 的实测证明由合成 WAV 夹具完成。

## 生成与校验

```bash
python3 scripts/dev/sfz_notation_registry.py generate
python3 scripts/dev/sfz_notation_registry.py check
python3 scripts/dev/sfz_notation_registry.py check --red-control
python3 scripts/dev/sfz_notation_registry.py generate --sample-root /path/to/sample-root
python3 scripts/dev/sfz_notation_registry.py check --sample-root /path/to/sample-root
python3 -m unittest scripts/dev/test_sfz_notation_registry.py -v
```

`generate` 同时写 `docs/ledger/sfz-notation-registry.csv` 和
`docs/ledger/sfz-notation-registry-report.md`；CSV 是生成物，无 `--sample-root` 重跑必须字节一致。
`check --red-control` 会向校验器种入缺文件、非法 `octave_shift`、无证据 `match` 三类坏行，
三者都必须令校验失败。`check --sample-root` 另做字节复核：存在的字节 sha 必须与 manifest 一致，
`match/mismatch` 行必须有字节、有 sha、有 WAV smpl root 且换算一致。

## 不在本单范围

不修改 SFZ 装载器八度行为、不修改采样 SFZ 内容、不把 `unverified`
当作八度正确、不把注册表缺失降级成逐文件缺失盘点。核对用字节只取验收所需乐器、
不下载全库，不提交进仓库。
