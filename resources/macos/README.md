# `resources/macos/`

macOS 打包模板与平台资源。

## `Info.plist`

`scripts/dev/bundle-macos.sh` 以本文件为模板，写入 `target/Yeban.app/Contents/Info.plist`，
再用 `plutil -replace` 覆盖两个版本键（`CFBundleShortVersionString` / `CFBundleVersion`）。

## 应用图标：当前是**已登记缺口**（T-FIX-2019719，审计 R1738-2 F5）

- 现状：`Info.plist` **没有** `CFBundleIconFile` / `CFBundleIconName`，仓内也**没有** `.icns`；
  `bundle-macos.sh` 只把 `assets/templates` 拷进 `Contents/Resources/`（脚本头注释写着
  "目前为空, 留给图标/资源"），`package-macos-dmg.sh` 不打图标。⇒ macOS 包在 Dock / Finder
  里显示**通用可执行图标**，不是夜半图标。
- 为什么没顺手补：`.icns` 必须由 **macOS 侧**的 `iconutil` 从一套 `icon_*.png` 生成
  （本机是 Linux 构建环境，`iconutil` 不存在），且图标源在 `assets/brand/png/yeban-icon-{dark,light}.png`
  的尺寸档里没有 1024×1024 母版，需要先定母版再生成，属于设计决策，不在登记单里替设计拍板。
- 补法（照做即可）：
  1. 取 `assets/brand` 的图标母版导出 16/32/64/128/256/512/1024 的 `icon_*.png` 到
     `iconset/`（命名按 `iconutil` 要求：`icon_16x16.png`、`icon_16x16@2x.png` …）。
  2. 在 macOS 上 `iconutil -c icns iconset -o resources/macos/Yeban.icns`，把 `.icns` 入库。
  3. `bundle-macos.sh` 增加 `cp resources/macos/Yeban.icns "$bundle/Contents/Resources/"`，
     `Info.plist` 加 `<key>CFBundleIconFile</key><string>Yeban</string>`；`package-macos-dmg.sh`
     不用改（DMG 自动继承 app 图标）。
  4. 补完后把本节改成"已接入"，并在 `THIRD_PARTY_LICENSES.md` 侧确认无新增第三方素材。
