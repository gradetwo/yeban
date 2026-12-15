# demos/ —— 内置远程 demo 登记

本目录登记应用 demo 选择页的 8 首内置远程 demo。容器本体（`.yeban` 工程）
在 extras 仓 `demos/<歌名>/` 下，本仓只登记事实，不复制容器与样本字节。

## 登记三面（必须逐项闭合）

| 面 | 位置 | 内容 |
|---|---|---|
| 音源依赖事实 | [`dependencies.json`](dependencies.json) | 每首 demo 的 `file` 与所依赖音源 id（对应 `assets/samples/manifest.json` 的 `instruments[].id`） |
| 应用下载登记 | `crates/yeban-app/src/demo_download.rs` 的 `DEMOS` | `dir` / `file` / `cover` / 大小 / SHA-256 |
| 容器改绑工具 | [`tools/repack_sfz_fix.py`](tools/repack_sfz_fix.py)（说明见 [`SFZ_REBIND.md`](SFZ_REBIND.md)） | 悬空 sampler 引用的改绑映射，容器路径必须是已登记 file |

三面由守卫 `scripts/gates/check_demo_registry.py` 机检对账（run-gates light
与 CI checks 直调）：任一面漂移即红并点名。

## 命名口径

每首 demo 的工程文件统一为 `<歌名>/<歌名>.yeban`，不带 `_女声`、`_切片版`
等后缀。当前登记 8 首：下一个路口、回头路、那个午后、雨声太吵、潮、失重、
失语、呢喃。

新增/改名 demo 必须同批更新三面 + 本文件点名，否则守卫红。

## examples 免登记口径

crate `examples/`（`crates/*/examples/*.rs`）是开发判据、截图与基准工具，
不是用户 demo，免登记、不入本目录、守卫不查。用户可见的示例工程只走
上面的 demo 登记。
