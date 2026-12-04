# 工厂工程模板（随应用分发）

本目录是夜半的**工厂模板目录**：存进这里的 `.yeban` 工程文件就是模板，
用户在「文件 → 从模板新建…」里能直接选用（照 Logic Pro 的模板机制：
模板不是新格式，就是存进模板目录的工程文件）。

发布包内路径与源码树不同，但目录结构相同：

- macOS `.app`：`Contents/Resources/assets/templates/`
- Linux `.deb`：`/usr/share/yeban/assets/templates/`
- 源码树直跑：`assets/templates/`

## 目录结构（三级分类）

```text
assets/templates/
  <曲风>/
    <子曲风>/
      <模板名>.yeban
```

- 只认恰好三级深度的 `.yeban` 文件；其它深度与其它后缀不进选择器。
- 同名判定以三级路径为准：不同子曲风下可以同名。
- 从模板新建打开的是未命名副本，编辑永不回写这里的文件。

当前随仓库提供两个入门模板：

- `入门/键盘/单轨键盘入门.yeban`：单条 MIDI 键盘轨，预置双振荡器音色、
  Channel Strip（EQ＋压缩）与 Room Reverb，轨道 −6 dB，主总线 −1 dB，
  90 BPM、4/4，节拍器开启。
- `入门/鼓机/鼓机入门.yeban`：单条 MIDI 鼓机轨，预置 GM 鼓键位与鼓组电平、
  Channel Strip（EQ＋压缩）与短混响，轨道 −3 dB，主总线 −1 dB，
  100 BPM、4/4，节拍器开启。

两个模板都没有片段内容，只保留轨道、设备参数、路由与电平；从「从模板新建」
打开即未命名副本，不写回本文件。
