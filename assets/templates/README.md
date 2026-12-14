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

当前随仓库提供 7 个零下载开箱即用工厂模板（全部仅使用内置鼓机、合成器与物理建模乐器，已预配均衡、压缩、声相与混响）：

- `入门/键盘/单轨键盘入门.yeban`：单条 MIDI 键盘轨（90 BPM，4/4），预置双振荡器音色、Channel Strip 与 Room Reverb。
- `入门/鼓机/鼓机入门.yeban`：单条 MIDI 鼓机轨（100 BPM，4/4），预置 GM 鼓键位与鼓组电平、Channel Strip 与短混响。
- `国风/国风流行/国风弹拨骨架.yeban`：五轨国风流行骨架（92 BPM），含流行鼓、Sub Bass、物理建模弹拨弦、马林巴与温暖铺底。
- `流行/抒情流行/流行抒情骨架.yeban`：四轨流行抒情骨架（76 BPM），含柔和流行鼓、Sub Bass、温暖风琴与弹拨分解和弦。
- `电子/Lo-Fi/Lo-Fi 节奏骨架.yeban`：四轨 Lo-Fi 骨架（84 BPM），含颗粒感 Lo-Fi 鼓组、Sub Bass、温暖模拟铺底与微尘弹拨。
- `电子/Synthwave/合成器浪潮骨架.yeban`：四轨 Synthwave 骨架（112 BPM），含 909 鼓机、Sub Bass、复古模拟铺底与主奏合成器。
- `电子/Techno/Techno 律动骨架.yeban`：三轨 Techno 骨架（130 BPM），含 909 鼓机、Sub Bass 与清脆玻璃弹拨序列。

所有模板都没有片段内容，只保留轨道、设备参数、声相、路由与电平；从「从模板新建」打开即未命名副本，不写回本文件。
