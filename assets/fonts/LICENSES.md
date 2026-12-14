# 界面字体许可与登记说明 (Font Licenses & Registry)

本目录 (`assets/fonts/`) 是**界面字体**的落点: 许可与署名文档在这里
(本文件 + [`OFL-1.1.md`](OFL-1.1.md)), 机器可读的登记在 [`manifest.json`](manifest.json),
根指针在 [`../../assets/manifest.json`](../manifest.json) 的 `category: "fonts"` 一条。

## 0. 登记的三处更正 (2026-10-08 / 2026-12-12 / 2026-12-14)

**2026-10-08**: 本文件此前写着「Inter 4.0+」「JetBrains Mono 2.304+」两支族, 并在末尾写
「所有字体文件的完整原始许可证文本保留于字体所在目录中」。当时的**事实**是: 这个目录里
**一个字体文件都没有** (只有本文件), 而 `crates/yeban-app/ui/tokens.slint` 的 `font-ui`
用的是 **macOS 系统族 `PingFang SC`**。也就是说旧文本是**没有载体的登记**。负责人下令
「打包字体」后按**实际在树里的字节**重写: 「Inter」删除 (从未有字节、`.slint` 侧从未引用),
「JetBrains Mono」兑现, 「Noto Serif SC」新增。

**2026-12-12**: 元素 id 盘点核实 `UiSerifText` **零实例化、零 Rust 引用**, 唯一历史使用点
`arrangement_view.slint:563` 属于早已不在活树的死文件, 组件删除。

**2026-12-14 (T-FIX-2019373 F2)**: 衬线族**从界面与构建里整族移除**。组件既已零实例化,
`tokens.slint` 的 `font-serif` token、`NotoSerifSC-Regular-subset.otf` 的 import 与九语
ch02 的衬线句就都成了「随二进制分发但永远渲染不出一像素」的空转 —— manifest 还一处说它在用、
另一处说活界面无渲染, 是一条自相矛盾的假账。token / import / 手册句一起删掉。
那 8.9 MB 字节已由 mega142 组装 `git rm` 删除, manifest 的 `bundled: false` 条目同步删除。

## 1. 随仓库分发的字体 (bundled — 字节在树里)

| # | 族内名 (name ID 1) | 字重 | 文件 | 字节 | sha256 |
| -: | :--- | ---: | :--- | ---: | :--- |
| 1 | `JetBrains Mono` | Regular / 400 | [`JetBrainsMono-Regular.ttf`](JetBrainsMono-Regular.ttf) | 273900 | `a0bf60ef0f83c5ed4d7a75d45838548b1f6873372dfac88f71804491898d138f` |
| 2 | `JetBrains Mono` | Bold / 700 | [`JetBrainsMono-Bold.ttf`](JetBrainsMono-Bold.ttf) | 277828 | `5590990c82e097397517f275f430af4546e1c45cff408bde4255dad142479dcb` |

上游来源 (可复算):

| # | 上游 URL | 上游 sha256 | 上游字节 | 本仓文件的变换 |
| -: | :--- | :--- | ---: | :--- |
| 1 | `https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip` (内含 `fonts/ttf/JetBrainsMono-Regular.ttf`) | zip: `6f6376c6ed2960ea8a963cd7387ec9d76e3f629125bc33d1fdcd7eb7012f7bbf` | zip: 5622857 | **无**: 解出来的那个 `.ttf` 一位未改 |
| 2 | 同上 ZIP (内含 `fonts/ttf/JetBrainsMono-Bold.ttf`) | 同上: `6f6376c6ed2960ea8a963cd7387ec9d76e3f629125bc33d1fdcd7eb7012f7bbf` | zip: 5622857 | **无**: 同一次解包，本仓 `JetBrainsMono-Regular.ttf` 的 sha256 与该 ZIP 同名文件逐位相等，Bold 出自同一份字节 |

该族是 **OFL-1.1**, 因此 `commercial_usable: true`。OFL-1.1 允许打包、嵌入、修改与
**商用再分发**; 唯一的实质义务是**随附版权声明与许可文本** —— 那段文字在
[`OFL-1.1.md`](OFL-1.1.md), 上游原文逐字节带全。上游 OFL 版权行里**没有**
"with Reserved Font Name …" 子句 ⇒ RFN 义务不触发, 未修改的副本可继续用原族名。

`JetBrains Mono` 的版本 = **2.304** (上游 ZIP 的 tag 即 `v2.304`)。

## 2. 打包哪几档字重 (Regular 400 + Bold 700)

机器读数 (对 `crates/yeban-app/ui/**` 搜, 2026-12-14 复核):

- 数值字面 `font-weight` 共 **197** 处: `400`×88 / `500`×1 / `600`×49 / `700`×53 / `800`×6;
  另有 5 处走 token (`Tokens.font-weight-regular` / `-medium` / `-semibold`) 与 1 处
  `line.level` 三元表达式 —— 这些都在 `font-ui` 支上, 与打包族无关。
- `font-family: Tokens.font-mono` 共 **186** 处; `UiMonoText` 实例 **79** 个;
  走带条 BPM 输入框一处 (`transport_bar.slint:1540`, `bpm-input := ImeAwareTextInput`)。

也就是说: 旧文写的「全仓只有 5 处 `font-weight`、`UiMonoText` 36 处、打包族只被请求 400」
是三处**假读数** —— 5 处只是 `tokens.slint` 里那几条定义, 36 是更早的实例数,
「只请求 400」在等宽文本块上根本不成立: 选中片段矩阵的已填格、和弦/调号读数、
BPM 与拍号、左侧面板与下方面板的选中行, 一共 **10 处**显式请求 600 或 800。

当前口径 (2026-12-14, T-FIX-2019480):

1. **打包 Regular 400 与 Bold 700 两支真字面。** Slint 按字体自身 OS/2 表里的字重挑字面,
   700 的请求命中的是真 Bold —— 不是合成加粗 (笔画会糊), 也不会掉到系统兜底族 (advance width
   变了, 数值列立刻对不齐)。
2. **把等宽文本上的 600 / 800 收敛到 700。** 10 处 (clip_matrix 4 处 600:400 三元、
   left_panel 2、lower_dock 2、transport_bar 1、modals 1) 改成 700:
   600 (semibold) 与 800 (extrabold) 在 9–13 px 的等宽读数上与 700 的观感差别不足一档,
   而多打包一支字面要多 270 KB 且没有任何使用点。**不**把强调收敛到 400 ——
   那才是真会降低可读性的做法 (选中格与未选中格只剩颜色差, 数值列的高亮消失)。
3. **钉死**: `scripts/gates/check_font_weights.py` 解析每个文本元素最终落在哪个族
   (含组件继承: `UiMonoText` 的实例继承 mono 族), 收集它请求的字重 (三元两支都算,
   token 解析成整数), 只允许 manifest 里该族已打包的字重; 同时核 manifest 的
   字节大小、sha256 与 `tokens.slint` 的 import 三面对账。临时把某处改成 900 即红,
   还原即绿。该脚本已接入 `ci.yml` 与 `scripts/gates/run-gates.sh light`。

若日后 `UiMonoText` 要加 `font-weight-regular` 之外的档位 (比如 500 Medium), **必须同时**
补打包对应字面并在此登记, 否则守卫直接红。Italic / 变量轴同理, 一并省略 (无使用点)。

## 3. `Noto Serif SC` 为什么从界面移除 (族移除记录, 字节已删)

原文件: `assets/fonts/NotoSerifSC-Regular-subset.otf` (8888964 字节, sha256
`4293341c25ff2cf9220025114289088184a367e784f9655db4773e07770f5f55`), 上游是
`Serif/SubsetOTF/SC/NotoSerifSC-Regular.otf` (11625800 字节 = 11.09 MiB, 超本仓单文件
10 MiB 上限, 当时用 `pyftsubset` 删掉 CJK Ext A (`U+3400–U+4DBF`) 与 Ext B+ (`U+20000` 以上)
才塞进来, 保留 24119 / 30928 个码位, GB2312 的 7445 个字符一个不缺)。

移除的理由不是体积, 而是**没有任何活的使用点**:

- `tokens.slint` 的 `font-serif: "Noto Serif SC"` 只被 `UiSerifText` 消费;
- `UiSerifText` 在 2026-12-12 的盘点里被核实为零实例化、零 Rust 引用 (见 §0);
- 于是这 8.9 MB 是「嵌进二进制、却永远渲染不出一像素」的字节。

**字节已删**: mega142 组装已 `git rm assets/fonts/NotoSerifSC-Regular-subset.otf`,
并同步删除 `assets/fonts/manifest.json` 里 id=font-noto-serif-sc-regular-subset 条目。
本节只留移除记录。

若要重新引入衬线角色: 先恢复一个**活实例** (真在活 `.slint` 树里把某个组件的
`font-family` 指向该族), 再按本节上面的口径重新打包子集, 并在 §6 登记 SC 子集边界 ——
上游 SC 子集只有简体字形, TC / JP / KR 缺字走系统 fallback, **不是**乱码方块, 但也
**不是**衬线。带三份区域子集要多花约 25 MB, 与当前 UI 无关。

## 4. Slint 怎么用上它 (注册路径)

注册走 Slint 的**编译期**路径, **不是**运行时 API:

```slint
// crates/yeban-app/ui/tokens.slint 文件末尾
import "../../../assets/fonts/JetBrainsMono-Regular.ttf";
```

- 语法出处: `i-slint-compiler-1.18.1/parser/document.rs:296-299` 的 `/// import "something.ttf";`,
  以及 `pathutils.rs:14-16` 的 `is_font_file` (`.ttf` / `.ttc` / `.otf` 三种后缀);
- 收集: `object_tree.rs:237-260` 把字体 import 记进 `Document.custom_fonts`;
- 生成: `passes/collect_custom_fonts.rs` 为每个导出根生成
  `RegisterCustomFontByMemory` (嵌入) 或 `RegisterCustomFontByPath` (按路径) ——
  `passes.rs:364-371` 按 `embed_resources` 选;
- 本仓走**嵌入**: `slint-build` 的默认 `EmbedResourcesKind::EmbedFiles` 映射成
  `EmbedAllResources` ⇒ **字节进二进制**, 运行时**不**依赖 `assets/fonts/` 还在磁盘上;
- **不需要**新的 Rust 依赖: `yeban-app` 既有 `slint` / `slint-build` 依赖就够。
  运行时那条路 (`slint::fontique_011::shared_collection()`) 要开
  `unstable-fontique-011` cargo feature, 本仓**没有**用它。

⇒ `.slint` 里的 `Tokens.font-mono` 指向**随仓库分发的**族, 与装机字体集合无关
(这正是打包要买的性质: Linux/CI 上也有同一族, 于是
`crates/yeban-app/tests/golden/linux/**` 那 5 张基准的"等宽族"那一半**不再**是空转)。

## 5. 本目录的机器可读登记

[`manifest.json`](manifest.json) 由 `scripts/gates/validate_schemas.py --repo-assets` 校验:
结构对 `schemas/assets.manifest.schema.json`, 每条 `items[]` 的 sha256 / size_bytes
**对磁盘重算**, 许可必须落在 `licence_whitelist` 内 (`["OFL-1.1"]`, 是根清单
`assets/manifest.json` 里 `fonts.allowed_licenses` 的子集), `commercial_usable` 不得为 false。
该脚本同时做**未登记资产扫描**: `assets/fonts/` 下任何非 `.md` / 非 `.json` 的文件
都必须在清单里 —— 现在只有一个字体文件, 它在清单里; 两个文档文件按规则豁免。

> 注意: `.md` 豁免意味着**许可文档本身不在 sha256 对账范围内**。这是扫描器刻意的口径
> (文档不是"资产"), 本文件据此把上游 OFL 原文的核验写进 §1 —— 核验是手工做的,
> 不是门禁做的。

## 6. 界面族的**请求**口径与三平台回退 (F3, 2026-12-14)

**默认**: `tokens.slint` 的 `font-ui` 是 `PingFang SC` —— 那是 **macOS 的系统族**, 也是默认值。
**平台覆盖**: 启动时 `host/roll_editing.rs` 在 Linux 上把它改成 `Noto Sans CJK SC`,
在 Windows 上改成 `Microsoft YaHei UI`; macOS 保持 `PingFang SC`。三个族**都没有打包**,
全靠系统装了这些字体 (这是负责人已接受的界面外观, 打包一支 CJK 无衬线要再花 8–10 MB
并替换掉那套外观, 收益与代价不匹配)。

**因此它们是「请求族」, 不是保证**: 系统里没有该族时, 由 Slint 的字体栈
(fontique → 系统字体匹配) 与操作系统回退到某个可用的族 (早先的实测口径是落到
`[SansSerif, SystemUi]` 两个泛型家族), 字形可能缺字或形状不同。应用**不提供**字体选择,
也没有加回退族的入口: CLI 无 `--font` / `--scale`, 设置里没有字体项, MCP 没有对应工具,
TUI 的字号归终端管。

唯一的**打包**族是 `font-mono` 的 `JetBrains Mono` (§1), 三平台共用同一份字节。
