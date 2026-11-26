# Demo sampler 引用改绑说明（T-FIX-575）

修复对象：`下一个路口`、`回头路`、`那个午后` 三个 `.yeban` 容器的 `project.json`。
改绑只动 `tracks.*.sampler.path`；`history.dag`、`assets/*` 等 entry 原字节保留。
机器可跑的改绑脚本是 [`tools/repack_sfz_fix.py`](tools/repack_sfz_fix.py)。

## 逐轨表格

| Demo | trackId | 轨道 | 原引用 | 改绑目标 | 依据 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 下一个路口 | `2AWX9SBPG11Y1K35HTNRR22X34` | 尼龙·分解 | `assets/samples/_suite/emily_basic.sfz` | `assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz` | 清单 `karoryfer-emilyguitar` 的真实主 SFZ；原引用就是 `emily_basic`，仅少了包内 `Emilyguitar/` 一层 |
| 下一个路口 | `2BBCMCKC409XAKZM6NWMEWB850` | 尼龙·扫弦 | 同上 | 同上 | 同上 |
| 下一个路口 | `3BBGAFQWS3XB916PYA5W720B67` | 钢琴·长音 | `samples/discord-gm-sitar/Discord GM/Melodic/001-Acoustic Grand Piano.sfz` | `assets/samples/vsco2ce/UprightPiano.sfz` | `discord-gm-sitar` 包内只有 Sitar 一族，没有钢琴；VSCO 2 CE 的立式钢琴是清单内真实 SFZ，钢琴长音可承接 |
| 下一个路口 | `3QWS4PSCRQX581NRXEV268ZQY3` | 贝斯·根音 | `…/034-Electric Bass (finger).sfz` | `assets/samples/karoryfer-pastabass/linguine.sfz` | 清单内 Karoryfer Pastabass（Squier Bass VI 电贝斯，flatwound，33–84 键）音域覆盖该轨 47–54；FreePats FingerBassYR 只有 28/39–45，52 个音符打不中 |
| 下一个路口 | `7MZQ5KNX7XV51N6NJFH72XBHH3` | 二胡·间奏独奏 | `samples/_suite/erhu_nv.sfz` | `assets/samples/aliexpress-erhu/Programs/02-erhu_long.sfz` | 清单 `aliexpress-erhu` 的真实长音程序；原引用为二胡女声/连奏，`02-erhu_long` 是 sus 长音 |
| 回头路 | `1E3TDNFYG6XPBXQ744ZREQMGX0` | 鼓刷军鼓 | `…/Drums/001-Standard Kit.sfz` | `assets/samples/vsco2ce/GM-StylePerc.sfz` | 原曲该轨 MIDI 只有 pitch 38（GM snare）；discord kit 无鼓，VSCO GM StylePerc 在其 keymap 覆盖 38，且与 中国大鼓 共用同一真实依赖 |
| 回头路 | `3VDC1RXJVQYP55T61MMA46V570` | 软底鼓 | 同上 | `assets/samples/vsco2ce/GM-StylePerc.sfz` | 原曲该轨 MIDI 只有 pitch 36（GM kick）；VSCO GM StylePerc 在其 keymap 覆盖 36，避免 Big Rusty `../Samples` 越界不可解析 |
| 回头路 | `2JES362Q19H7BMHMX5F902S8BD` | 贝斯·根音 | `…/034-Electric Bass (finger).sfz` | `assets/samples/karoryfer-pastabass/linguine.sfz` | 同「下一个路口」贝斯 |
| 回头路 | `39V6KRX96PVHDH233MV9007WRD` | 尼龙·扫弦 | `assets/samples/_suite/emily_basic.sfz` | `assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz` | 同 Emily |
| 回头路 | `3EWQAHQGDK9PCQMK5YMWS31Y1E` | 尼龙·分解 | 同上 | 同上 | 同 Emily |
| 回头路 | `7TG55DRGRH7N1BQ8HYQ2F61W7A` | 钢琴·高音点缀 | `…/001-Acoustic Grand Piano.sfz` | `assets/samples/vsco2ce/UprightPiano.sfz` | 同「下一个路口」钢琴 |
| 那个午后 | `0KDCR0MX26KQ77Y67BQ88Q5YY3` | 钢琴·高音点缀 | 同上 | 同上 | 同钢琴 |
| 那个午后 | `255374E0NZ5FEV4QNZQK23MHE5` | 尼龙·分解 | `assets/samples/_suite/emily_basic.sfz` | `assets/samples/karoryfer-emilyguitar/Emilyguitar/emily_basic.sfz` | 同 Emily |
| 那个午后 | `2E1MC63ZC1JG36VSJQ6FCSQ2N1` | 尼龙·扫弦 | 同上 | 同上 | 同 Emily |
| 那个午后 | `4CDP308CA472C3PTY5RE29ARD6` | 二胡·引子与间奏 | `samples/_suite/erhu_nv.sfz` | `assets/samples/aliexpress-erhu/Programs/02-erhu_long.sfz` | 同二胡长音 |
| 那个午后 | `5PB1JRT9YEMW1R8NMBF731AKQ9` | 贝斯·根音 | `…/034-Electric Bass (finger).sfz` | `assets/samples/karoryfer-pastabass/linguine.sfz` | 同贝斯 |

## 保留不动的 vsco2ce 引用

`GM-StylePerc.sfz`（中国大鼓）与 `CelloEnsSusVib.sfz`（大提琴）本来就是
`assets/samples/` 下的真实 SFZ 路径，路径不改。它们的样本字节由音源库补；
依赖事实已登记在 [`dependencies.json`](dependencies.json) 的 `vsco2ce`。

## 审计另外 5 首

- `潮`、`失重`、`失语`、`呢喃`：project.json 没有 `sampler.path`，不存在 `_suite` / `discord-gm` / `vsco2ce` 型悬空引用，无需纳入本单。
- `雨声太吵`：鼓/贝斯引用指向容器内自带样本；两条吉他轨指向
  `assets/samples/karoryfer-emilyguitar/emily_basic.sfz`，少了一层 `Emilyguitar/`。
  这是另单 `ISS-MWX5XJK6-9B9AAD` 的范围，本单只记录、不重复改；新守卫在全量 extras 上会对它报红，不是静默通过。

## 重打包

```bash
# 只验证映射前提（不写文件）
python3 demos/tools/repack_sfz_fix.py --demos demos --check

# 输出到 demos-fixed/，管理侧用这份替换 extras 里的三个容器
python3 demos/tools/repack_sfz_fix.py --demos demos --out demos-fixed
```

脚本按 `(demo, trackId, 原路径)` 精确匹配；原路径对不上就 `MISS` 并退出 1，
⛔ 不做子串替换、⛔ 不新造不存在的路径。
