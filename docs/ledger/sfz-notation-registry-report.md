# SFZ 记谱注册表报告

本文件由 `scripts/dev/sfz_notation_registry.py generate` 生成，不要手工编辑。

## 对账

- 扫描 SFZ 文件：1397
- 含音名写法（`key/lokey/hikey/pitch_keycenter`）的 SFZ：3
- 仅数字写法、不进入注册表的 SFZ：1394
- 音名声明数：525
- 全库数字 key 声明（仅计数，不进入注册表）：77167
- 解析到的 region：65362
- 无 key 声明的 region：37064
- 注册表行数：525
- match：0
- mismatch：0
- unverified：525
- 未解析 sample：0
- 未解析 key/opcode：0
- 无 sample 的 region：0
- `*silence` region：241
- 四项计数（未解析 sample、未解析 key/opcode、无 sample 的 region、`*silence` region）为全库统计，覆盖全部 1397 个 SFZ（含仅数字写法文件）；注册表行仅含音名写法声明。
- 未识别 header：0

`match + mismatch + unverified = registry_rows`。`unverified` 不是通过。

## Sample 路径解析模式

`resolution_mode` 记录 SFZ 的 `sample` 引用如何落到 manifest 路径：`manifest-exact` 为精确命中；`manifest-casefold` 为大小写归一；`manifest-unique-basename` / `manifest-unique-basename-global` 为按 basename 唯一回退。回退行的 `sample_path` 是 manifest 路径，不是 SFZ 里的字面引用。

- `manifest-exact`：468 行。
- `manifest-unique-basename`：57 行。
- basename 唯一回退：57 行，涉及 1 个 SFZ：`assets/samples/discord-gm-sitar/Discord GM/Melodic/105-Sitar/SitarSliding.sfz`。
- 回退行不能当作“精确路径”证据；例如 SitarSliding 的 `IndianStrings/Sitar/SsldNN.flac` 回退到 `105-Sitar/SsldNN.flac` 时，`resolution_mode` 必须显示 `manifest-unique-basename`。

## Mismatch 可立线清单

当前为 0 行：本仓没有音频字节，所有行都无法取得 WAV `smpl` root。

## Sample-root 字节核对

- sample root：`未提供（干净基线：不读仓库外字节）`
- sha 已核对（去重 sample）：0；通过：0；不一致：0；缺字节：45
- 根音来源（逐格式）：WAV 取 `smpl` 块 `dwMIDIUnityNote`（块内偏移 12）；FLAC/OGG/MP3/AIF 无可读嵌入根音，写 `null`，原因 `non-wav-no-root-metadata`；WAV 无 smpl 时原因 `no-smpl-chunk`。
- sha256 必须与 manifest 一致才可作证据；不一致的字节已拒绝，见下表。
- sha 不一致：无。
- 缺字节：未提供 sample root，不逐项列出（见 `no-audio-bytes` 原因计数）。

## Unverified 原因汇总

- `no-audio-bytes`：525 行。没有提供 --sample-root，仓库里也没有音频字节。
- 未进入注册表的 region：无 sample、`*silence`、sample 无 manifest 条目；数量见上表。

## 未解析 sample（响亮列出）

无。

## 未解析 key/opcode（响亮列出）

无。

## 未识别 header

无。

## 未解析宏

- `$mg_open_lo`
- `$mg_open_hi`
- `$mg_ho_lo`
- `$mg_ho_hi`
- `$mg_qo_lo`
- `$mg_qo_hi`
- `$mg_lc_lo`
- `$mg_lc_hi`
- `$ht_cl_lo`
- `$ht_cl_hi`
- `$ht_lc_lo`
- `$ht_lc_hi`
- `$ht_ho_lo`
- `$ht_ho_hi`
- `$ht_open_lo`
- `$ht_open_hi`
- `$PERC_TAMB_KEY`
- `$PERC_COWBELL_KEY`
- `$PERC_VIBRAS_KEY`
- `$PERC_BONGOH_KEY`
- `$PERC_BONGOL_KEY`
- `$PERC_CONGAHM_KEY`
- `$PERC_CONGAHO_KEY`
- `$PERC_CONGAL_KEY`
- `$PERC_AGOGOH_KEY`
- `$PERC_AGOGOL_KEY`
- `$PERC_CABASA_KEY`
- `$PERC_MARACAS_KEY`
- `$PERC_GUIROS_KEY`
- `$PERC_GUIROF_KEY`
- `$PERC_CLAVES_KEY`
- `$PERC_TRIANGLEM_KEY`
- `$PERC_TRIANGLEO_KEY`
- `$PERC_SHAKER_KEY`
- `$PERC_JINGLEBELL_KEY`
- `$PERC_BELLTREE_KEY`
- `$PERC_WHISTLES_KEY`
- `$PERC_WHISTLEL_KEY`
- `$HH_34_KEY`
- `$HH_34_LOCC`
- `$HH_34_HICC`
- `$HH_HALF_KEY`
- `$HH_HALF_LOCC`
- `$HH_HALF_HICC`
- `$HH_CLOSED_LOCC`
- `$HH_CLOSED_HICC`
- `$SNARE_STICKSHOT2_KEY`
- `$SNARE_MUTED_KEY`
- `$SNARE_HALFOPEN_KEY`
- `$SNARE_CROSSSTICK_KEY`
- `$SNARE_BUZZ_KEY`
- `$SNARE_FLAM_KEY`
- `$SNARE_ROLL_KEY`
- `$HH_OPEN_KEY`
- `$HH_OPEN_LOCC`
- `$HH_OPEN_HICC`
- `$HH_SPLASH_KEY`
- `$LTOM_MUTED_KEY`
- `$LTOM_HALFOPEN_KEY`
- `$PERC_TIMBH_KEY`
- `$PERC_TIMBL_KEY`
- `$PERC_WBLOCKH_KEY`
- `$PERC_WBLOCKL_KEY`
- `$PERC_CUICAM_KEY`
- `$PERC_CUICAO_KEY`
