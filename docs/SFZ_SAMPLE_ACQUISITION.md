# SFZ 采样外取一步到位（登记式素材）

**为什么仓库里没有 `.wav`**：`assets/samples/manifest.json` 的 `policy` 是**登记式
（registry-only）**——官方仓库不随包分发任何采样字节。按当前清单 `counts`（登记口径 =
`items[]` 实有行）：**20 593 个登记文件 / 9 844 166 882 字节（9.168 GiB）**；上游口径
（含 911 个排除项、217 669 988 字节）为 **21 504 个文件 / 10 061 836 870 字节（9.371 GiB）**
——两个口径各自独立，⛔ 不可相加或互换。这个体量超过 GitHub 单次 push 上限，也不该让
每次 clone 背素材。清单里 30 件乐器只登记**指针 + 摘要**（`repo` + `pin` 或 `archive.url`
+ 每条文件的 `sha256`）。

> **历史读数（只作沿革，不是现文口径）**：本文早期快照曾写 20 594 个登记文件 /
> 9 844 170 377 字节。`counts_reconciled_note` 记录了对账结果——生成器旧值
> `files_registered=20594` 与 `items[]` 实有 20 593 差 1 条（`karoryfer-big-rusty-drums`
> 的 `file_count` 4814 而 `items[]` 4813），派生计数按「登记事实 = `items[]`」对齐；
> 上面那组现值才是当前清单读数。

**由此产生的静默缺口（G4）**：直接 `yeban_load_sfz` 一份采样未落地的 SFZ，`status`
仍是 `success`（文本确实解析、registry 确实注册了），但 `data.warnings[]` 会点名
`sfzSamplesUnreadable`；绑到采样器轨后 `yeban_render_master` **整轨数字静音**。
这里要按两条腿分述：引擎采样器链对 `NO_SAMPLE` 区域**静音**并计入 `silent_region_count`
（`export_wav.rs:481-482`）；CLI `--sfz` 旁路则对缺样本回退 **440 Hz 正弦**，并在回执写
`fallback=sine(missing=N)`（`export_wav.rs:482-485`；`cli.rs:508`、`:8975-8981`，T-FIX-2003195）。
要出声，必须先按下面的步骤把字节取回来；CLI 旁路的正弦只是提示音，不是采样器链行为。

## 1. 取一个乐器（有 repo+pin 的 28 款：其中 26 款纯 git、2 款 Karoryfer 同时有 archive）

清单字段：`instruments[].repo` + `pin`（提交 SHA）+ `prefix`；每个文件的落点 =
`items[].relative_path`（= `assets/samples/<prefix>/<仓库内路径>`，上游树是**整体镜像**，
SFZ 的 `sample=` 相对路径因此天然对得上）。

```bash
id=aliexpress-erhu                      # instruments[].id
# 从清单读 repo / pin / prefix
read -r repo pin prefix <<<"$(python3 -c "
import json; m=json.load(open('assets/samples/manifest.json'))
i=[x for x in m['instruments'] if x['id']=='$id'][0]
print(i['repo'], i['pin'], i['prefix'])")"
git clone --bare --single-branch "https://github.com/$repo" "/tmp/$id.git"
git --git-dir="/tmp/$id.git" archive "$pin" | tar -xc "assets/samples/$prefix"
```

## 2. 取一个乐器（archive 溯源形态，4 款：2 个 FreePats 风琴 + 2 个 Karoryfer，其中 2 个 Karoryfer 与第 1 节重叠）

这 4 款要走归档形态的原因**不同**：2 个 FreePats 风琴的 `repo`/`pin` 为 `null`（只有
html 溯源页），2 个 Karoryfer 虽有 repo+pin、但归档成员路径 ≠ 镜像路径。四款都按
`instruments[].archive = {asset, url, bytes, sha256}` 处理：先下载**整个压缩包**并按登记的
`sha256`/字节校验，再解出成员放进 `relative_root`。生成器当年的成员映射原文见
`docs/ledger/samples-attribution-notes.md` §转换规则与附录。

注意：4 款中的 2 个 Karoryfer（karoryfer-emilyguitar、karoryfer-meatbass）同时有 repo+pin，已计入第 1 节的 28 款；按 `provenance_form` 计，26 款纯 git + 4 款 archive = 30 件乐器，第 1 节的 28 是 repo+pin 口径（含这 2 款重叠），不要把 28 与 4 相加。

## 3. 校验（无论哪种形态，落地后都必须做）

逐文件比 sha256（判据来自 `items[]`，⛔ 不接受"看起来能用"）：

```bash
python3 - assets/samples/manifest.json <instrument-id> <<'EOF'
import hashlib, json, pathlib, sys
m = json.load(open(sys.argv[1])); tgt = sys.argv[2]
ok = bad = miss = 0
for it in m["items"]:
    if it["instrument"] != tgt:
        continue
    p = pathlib.Path(it["relative_path"])
    if not p.exists():
        miss += 1; continue
    if hashlib.sha256(p.read_bytes()).hexdigest() == it["sha256"]:
        ok += 1
    else:
        bad += 1
print(f"{tgt}: ok={ok} 摘要不符={bad} 仍缺失={miss}")
EOF
```

三条判据：`仍缺失=0`、`摘要不符=0`，然后**重跑** `yeban_load_sfz`——它每次装载都真的
重读磁盘（`sampleFailures` / `sampleSources` 逐字反映现状），警告消失才算取到位。

## 4. 未完成的事（如实登记，不冒充已交付）

- **拉取/校验脚本已提升到 `scripts/dev/`（N3 已关闭）**：`fetch-samples.py`（默认按
  instrument 归档取、`--per-file` 逐文件取）、`verify-samples.sh`（库根 → 清单 → 完整
  instrument → SFZ 探测 → WAV 自检 → 阴性对照的六步验收）、`verify-samples-bytes.py`
  （逐文件 `sha256` / `size_bytes` 比对）。本文第 1–3 节的命令保留为**可复制的最小形态**，
  不是"脚本不存在"的替代。
- **`optional=true` 门禁不因缺文件报错**：这是登记式策略的**设计**，不是漏洞；
  它也正是"载入成功但静音"曾经无人察觉的土壤——现在由 `data.warnings[]` 补上点名。
- **30 款 ≠ 规范要求的 323 款**（差 293，`counts_note`），开箱音色的覆盖面是另一条缺口。

## 5. 采样根边界与缺样本告警口径（T-FIX-266）

`resolve_sample_path` 的沙箱根是 **instrument 根（库根）**，不是 SFZ 文件所在的目录。
现行口径是「先归约、再前缀判定、缺文件时复核最近祖先」：

- **库根判定**：从 SFZ 父目录向上找最近的、名字为 `Programs`（大小写不敏感）的祖先，
  取其父目录为根；`Samples/` 未安装时根仍然成立（样本包缺失不能把合法声明误判成逃逸）。
  找不到 `Programs` 祖先时退回 SFZ 父目录，**不扩大**到任意上级。
  （`crates/yeban-sfz/src/instrument.rs:1874-1896`）
- **相对路径基准不变**：仍按 SFZ 父目录拼接，所以 `Programs/../Samples/x.wav` 可读。
  拼接后对**整条路径**做 `.` / `..` 归约（`normalize_dot_components`，⛔ 不碰文件系统），
  再以规范化后的根做**逐组件前缀判定**（`starts_with`：`/root` 不会误配 `/rootx`）。
  归约后越出根 ⇒ `SampleEscape`，**即使文件当前不存在**也不洗成"缺文件"。
  （`instrument.rs:2102-2124`、`:2172-2188`）
- **符号链接与缺失路径**：候选存在时 `canonicalize` 后再做一次同一前缀判定（链接指向根外
  ⇒ `SampleEscape`）；候选因 `NotFound` 无法规范化时，取**最近的存在祖先** `canonicalize`，
  对祖先做同一前缀判定（**祖先复核**），通过才把词法候选原样交回，由缺样本诊断按
  `NotFound` 处理。（`instrument.rs:2125-2169`）
- **词法层的三档**：NUL ⇒ `SampleInvalidPath`；Windows **盘符绝对**（`C:/x`）⇒
  `SampleAbsolutePath`；Windows **盘符相对**（`C:x`）⇒ `SampleEscape`。库根外**不存在**的
  绝对路径报 `SampleAbsolutePath`，与相对 `../` 逃逸分开登记。
- `yeban_sfz::instrument::validate_sample_path`（`:1907-1950`）仍在**解析期**拦裸 `..` /
  绝对 / 盘符相对 / NUL（`sample_path_checked`，`:2293`）；读取前的收口走的是
  `resolve_sample_under_roots`，两者**不串联**——前者是 opcode 校验，后者是读取前解析。
  ⛔ 不是把沙箱放宽成"任意上级目录"。
- **外取落点不变**：仍按 `assets/samples/<prefix>/<仓库内路径>` 整体镜像安装，
  `Programs/` 与 `Samples/` 保持上游相对关系（见第 1 节）；缺样本时重新取字节、
  重跑装载即可。

`apply_preset` 的 `samplerBinding` 告警按 ADR-0024 的 sample 告警口径聚合：
同一缺失样本只报一次，一条告警带 `count`（去重后的个数）、最多 5 条 `examples`、
`hint` 与 `blocking: false`，不再按 region 逐条平铺。
