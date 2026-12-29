# 工厂预制（系统预制，只读）

覆盖夜半支持的全部 210 套乐器、音源与混音链预制（含 133 套零下载内置预制与 77 套 SFZ 采样乐器多风格预制），全部经过参数校验与真实音频离线渲染听感调优，开箱即用。宏旋钮映射共 438 条真实参数绑定；5 套 internal 混音链（Bus Multiband Glue、Commercial Master、Rock Guitar Wall、Ethereal Shimmer FDN Space、Vocal MicroShift + De-Esser）不带宏，其余每套均含宏控制。`draft` 字段缺省即 `false`（序列化时省略），55 套文件未显式写该字段，与显式 `draft: false` 等义。格式见 `crates/yeban-model/src/preset.rs`（格式 v1，单份上限 64 KiB）。

## 覆盖范围（共 210 套）

- **零下载内置合成器预制（62 套，`yeban-synth`）**：
  - **影视配乐 / 氛围 / 管弦合成（8 套）**：Cinematic Dark Drone、Epic Braam Brass、Ethereal Vocal Choir、Bamboo Flute Lead、Dark Bowed Cello、Sci-Fi Tension Arp、Cinematic Sub Drop、Tension Riser Sweep。
  - **TB-303 Acid 系列（4 套）**：303 Acid Squelch、303 Acid Square、303 Acid Distorted、303 Acid Liquid。
  - **经典电钢与复古键琴系列（8 套）**：Warm Electric Piano、Lo-Fi Rhodes EP、Rhodes Mk I Suitcase、Wurlitzer 200A Bark、DX7 80s Ballad EP、Neo-Soul Velvet EP、CP-80 Electric Grand、Lo-Fi Warped Tape Keys。
  - **经典与现代电子主音/铺底/和弦（29 套）**：Minimoog Mono Lead、CS-80 Blade Brass、90s Rave Hoover、Future Bass Lush Chords、Modern Pluck Lead、Melodic Techno Lead、Deep House Chord Stab、Hyperpop Glitch Lead、Ethereal Shimmer Pad、Erhu Bowed String（国风二胡弓弦感主音）、Juno-106 Lush Pad、Juno-106 Pop Pluck、Prophet-5 Poly Keys、OB-Xa Stadium Brass、B3 Gospel Organ、Tropical Pop Pluck、80s Synthwave Lead、Dreamy Bell Keys、70s String Machine，以及 Warm Analog Pad、Hollow Lead、Warm Organ、FM Bell、Glass Pluck、Supersaw Lead、Funk Clavinet、Analog Brass Stab、Dream Shoegaze Pad、Clean Chorus Synth Guitar。
  - **经典与现代电子贝斯（13 套）**：Sub Bass、Acid Bass、Reese Bass、Moog Funk Bass、FM Slap Bass、UKG Organ Bass、Wobble Sub Bass、Juno-106 Chorus Bass、M1 House Organ Bass、Cyberpunk Rolling Bass、Neuro DnB Bass、UK Drill 808 Bass、Dubstep Growl Bass。
- **零下载内置物理建模预制（34 套，`yeban-modal`）**：
  - **国风与世界民族弹拨/打击乐（19 套）**：Guzheng Silk Pluck、Guqin Deep Silk、Pipa Crisp Pluck、Yangqin Dulcimer、Bianzhong Bronze Bell、Sitar Jawari Pluck、Shamisen Bachi Pluck、African Djembe Drum、Gamelan Bronze Bar、Kalimba Warm Tine、Handpan Ambient Shell、Tabla Dayan Bayan、Taiko Thunder Drum、Cajon Wood Box、Tubular Bells Chime、Koto Silk Pluck、Oud Arabic Lute、Banjo Bluegrass Twang、Ukulele Island Strum。
  - **色彩打击与管弦基础（8 套）**：Plucked String、Marimba Bar、Concert Timpani、Glass Plate、Concert Harp、Jazz Vibraphone、Celesta Music Box、Caribbean Steel Pan。
  - **零下载物理建模吉他与贝斯（7 套）**：Steel Acoustic Guitar、Nylon Classical Guitar、Clean/Crunch/Ambient Electric Guitar、Upright Plucked Bass、Fretless Woody Bass。
- **零下载内置合成鼓机预制（26 套，`yeban-drums`）**：基于 14 声部合成鼓机与 Anatomy 三层底鼓，系统覆盖多风格 808（Trap、Boom Bap Dusty、Drill Sliding Sub、R&B Smooth Pocket、Phonk Cowbell Grit、Electro 80s Crisp）、909（Techno、Classic House、Acid Rave Punch、Industrial Hard、UK Garage 2-Step、Trance Punch）、经典复古鼓机（LinnDrum 80s Pop、TR-707 Chicago House、CR-78 Vintage Groove、TR-606 Minimal、Oberheim DMX Hip-Hop）、现代流派鼓组（DnB Jungle Break、Afrobeats Warm Groove、Amapiano Log Drum、Reggaeton Dembow、Bossa Latin、Synthwave Gated、Rock/Metal Tight）及 Lo-Fi Dusty、Pop Punchy。
- **零下载纯 Track/Bus 混音与母带链（11 套，`internal`）**：Vocal Pop Bright、Vocal Rap Punchy、Vocal Podcast Clean、Drum Bus Glue、Lo-Fi Tape Bus、Master Polish Warm、Bus Multiband Glue (3-Band LR4)、Commercial Master (M/S + MB + 4x True-Peak)、Rock Guitar Wall (4x12 V30 Amp+Cab)、Ethereal Shimmer 8x8 FDN Space、Vocal MicroShift + De-Esser + EMT Plate（`scope: "track"`，不覆盖轨道已有乐器，只加载通道条、效果链、发送、宏与混音参数；后五套不带宏）。
- **外部 SFZ 采样乐器预制（77 套）**：覆盖 `assets/samples/manifest.json` 登记的全部 30 款 SFZ 乐器默认预制，并针对 15 款高频常用乐器深度扩展多风格音色：
  - **电吉他（`karoryfer-emilyguitar`、`freepats-fsbs-dist2`，共 12 套）**：Clean Room、Jazz Hollow、Funk Strat、Indie Chorus、Blues Edge、Ambient Shimmer、Crunch Room、Blues Overdrive、Classic Rock Rhythm、Modern Metal Tight、Punk Raw、Singing Solo Lead。
  - **木吉他/古典吉他（`freepats-spanish-classical-guitar`，共 4 套）**：Warm Room、Intimate Fingerpick、Pop Strum Bright、Lo-Fi Vintage。
  - **贝斯（`freepats-electric-bass-yr`、`karoryfer-pastabass`、`karoryfer-black-and-blue-basses`、`dsmolken-double-bass`，共 12 套）**：Punchy、Motown Warm、Funk Slap、Rock Pick、Tight Groove、Neo-Soul Muted、Disco Bright、Deep、Dub Sub、Fuzz Grit、Warm Hall Arco、Jazz Club Pizz。
  - **原声真鼓（`virtuosity-drums-basic`，共 5 套）**：Studio、Funk Dry、Rock Arena、Jazz Warm、Lo-Fi Break。
  - **钢琴（`salamander-grand`，共 5 套）**：Warm Room、Pop Bright、Lo-Fi Intimate Felt、Jazz Club、Cinematic Hall。
  - **管弦 / 管乐 / 风琴 / 二胡多风格变体（共 27 套）**：`vsco2ce`（3 套）、`vcsl`（3 套）、`karoryfer-bigcat-cello`（3 套）、`ixox-flute`（3 套）、`karoryfer-bear-sax`（3 套）、`mtg-solo-sax`（3 套）、`aliexpress-erhu`（3 套）、`freepats-drawbar-organ`（3 套）、`freepats-percussive-organ`（3 套）。
  - **其余 12 款民族/合唱/打击/特色采样乐器**：各含 1 套经耳听调校的默认预制。

## 设计约定

- 标识：`sys:<乐器 slug>:<预制名>`；每款乐器均绑定默认预制，加载乐器时 `track.preset.autoLoad` 缺省 `true` 即自动应用完整通道条、混响/延迟发送与声相（`mix.pan`）。
- 通道条、空间效果与宏控制：每套预制均包含针对音色特征调校的 HPF、四段参数 EQ、动态 EQ（按需）、压缩、声场宽度与低频单声道收束（`mono_below_hz`）、饱和、混响（Room/Plate/Hall/Spring）与延迟/Aux 发送；除上述 5 套无宏的 internal 混音链外，每套还包含绑定真实参数映射的宏观旋钮（`macros`）。
- 内置预制中 128 套与 5 套本地真鼓预制均经 `preset-audit` 真实离线渲染与听感复核，零削波（0 clip）、零静音、响度与立体声相位健康；新增登记的 5 套 internal 混音链的 `preset-audit` 复核状态未在此登记。

## 采样库依赖（77 套 SFZ 预制）

内置的 133 套 `yeban-synth` / `yeban-modal` / `yeban-drums` / `internal` 预制不依赖外部采样库，始终可用；其余 77 套 SFZ 预制的 `instrument_sfz` 指向 `assets/samples/…`（约 10.3 GiB，不随安装包分发）。采样库缺失时：

- `yeban_list_presets` 仍正常返回全部 133 套内置预制，并在顶层返回 `sampleLibraryMissing` 提示与下载动作；
- 桌面 App 的「文件 → 原生预设库...」面板支持一键下载采样库，下载完成后就地刷新出全部 210 套预制。
