# 官方 demo 预置封面

这里放夜半 8 首官方 demo 的真实封面，随应用资源分发。选择页打开时
`startup_chooser` 先查下载缓存，再查本目录，路径口径固定为
`<歌名>.png` / `<歌名>.jpg`（与 `demo_download::DEMOS` 的 `cover` 字段一致）。

- 来源：`gradetwo/yeban-extras` 仓库 `demos/<歌名>/<歌名>.png|jpg`（Git LFS）。
- 处理：只做等比缩放（最长边 640）与 PNG optimize / JPEG quality 88，不裁剪、
  不换图，保留原始画面的全部内容。
- 许可：与 yeban-extras 中的 demo 美术资源同许可；再分发随夜半 GPLv3 包。
- 损坏 / 缺失：运行时必须显示「封面读不了：原因」与卡片红色徽标，⛔ 不许静默
  回落到彩色圆盘占位冒充“本来没封面”。
- 校验：见同目录 `SHA256SUMS`。
