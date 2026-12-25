# 影盒（CineBox）for Gizlet OS

影盒是一款为 Gizlet OS 掌机设计的视频播放器。你可以直接播放存储卡里的视频，也可以用手机扫码登录百度网盘、夸克网盘，或连接自己的点播源和 LibreTV v2 服务。在海报墙选片，收藏整部剧或单集，从「继续看」恢复进度。

## 使用指南

- **网盘画质**。在「设置 → 网盘默认画质」按左右选择自动、360p、480p、720p、1080p 或原画直连。播放时按 Y，再用 L/R 打开「画质」。切换时重新取流，在支持跳转的视频中恢复进度及暂停状态。手动选择只影响本次播放和同目录连播。原画仅请求网盘提供的原文件，1080p 是独立的转码档。可用性取决于账号、文件、网络和设备解码能力。取不到原画时可手动换档。
- **网络视频**。打开「最近 → 网络视频 · M3U8」添加链接、改名、收藏或删除。手机和掌机连同一 Wi-Fi，在首页按 START 扫码，选择「网络视频 · M3U8」。每行可粘贴一个 HTTP(S) 地址或「名称,地址」。点击「检测清单」检查清单是否可读，再按「添加到掌机」。清单可读不保证每个分片都可播放。最多保存 64 条，重复地址保留原收藏和进度，填入新名称可改名。保存的完整链接只留在本机，请留意带签名链接的有效期。
- **多档 M3U8**。播放时按 Y，在「画质」中按分辨率和码率选择清单提供的档位。单档清单不显示此页。「解码」页可查看实际输入分辨率和编码。支持跳转的点播可续播。网络视频列表不解析 IPTV 频道订阅。
- **显示与播放**。在设置中选紧凑、标准、大号或特大。方向键左右预览，确认保存，返回取消。播放控制栏可跟随界面或单独选择四档大小。自动隐藏支持 2、4、6、8、10 秒和常显。左右跳转范围为 1 到 60 秒。网速仅统计这次播放的上游读取量，缓冲是播放器报告的百分比，掉帧是视频输出端累计值。
- **本地**。进入掌机或第二张卡上的视频目录，选择「扫描为影视库」。支持 MP4、MKV、MOV、M4V、TS、M2TS、WebM，实际播放能力取决于设备解码器。可按电影、剧集、动漫、最近添加筛选。按 Y 刷新。读取同名图片、poster.jpg、folder.png 和本地 NFO，缺图时尝试截帧。可按季、集查看详情和续播。桌面默认从 `~/Videos` 浏览，测试时用 `CINEBOX_VIDEO_ROOTS` 指定冒号分隔的绝对目录。
- **快捷面板**。播放时按 Y，用 L/R 切换选集、解码、播放和音画。音画页可调整倍速、比例、音轨、字幕来源、大小、颜色、位置和时间偏移。支持可解码的内嵌文本及 UTF-8 同名 SRT、ASS。ASS 按纯文本呈现，不解析特效。压制在画面上的字无法调整。设备缺少变速音频滤镜时音调可能变化。
- **后台与定时**。在「播放」页选择后台听剧或小窗。侧栏播放按钮可返回全屏。小窗按 START 进入控制，X 暂停或继续，Y 下一集，确认返回全屏。定时可选本集结束或 15、30、45、60 分钟。息屏由用户主动选择，依赖系统电源服务，按电源键恢复。完整系统后台和媒体按键需要支持 Gizlet 媒体会话的系统与 Runtime 1，例如配套的 v0.7.2。旧版运行时上 FN 保留保存退出行为。
- **剧集缓存**。在选集页选择「剧集缓存」或按 Y，播放点播剧集时也可按 L。首次可选择存储位置，已有影视库时默认使用该目录。通过确认键多选，L/R 翻页，按 START 或选择「开始缓存」。缓存按集数依次执行，退出选择页后仍可继续使用影盒。再次确认正在下载或排队中的集数可以取消该集。下载完成后从「本地 → 剧集缓存」离线观看。请在任务完成前保持应用运行。
- **离线保存范围**。仅保存自己获准下载的内容。支持直连视频文件和未加密的完整 TS 点播列表，多清晰度片单优先选掌机适用的流。账号代理、加密片单和分离音轨片单不提供剧集缓存。独立视频仍可从播放面板保存。临近片尾的下一集预加载不会写入剧集缓存。
- **AirPlay 视频直投**。全屏播放时按右肩键 R，或选择右上角「投屏」。打开列表后影盒会持续查找同一局域网内的 AirPlay 接收端。用方向键选择设备名称，按确认键开始投屏，无需输入地址。搜索时视频继续播放。按返回键关闭列表并停止搜索。若暂时没有设备，确认电视已开启 AirPlay，掌机和电视连接的网络允许设备互访及 Bonjour 服务发现。掌机重新联网后会自动重试，也可以选择「重新搜索」。
- **直投兼容性**。设备出现在列表中表示它发布了 AirPlay 服务。播放还需要接收端支持视频 URL 直投与进度查询。需要额外配对的设备会提示限制。播放本地文件或带鉴权信息的视频时需保持掌机联网。账号 Cookie 留在掌机。LibreTV 账号代理不支持向电视转发。断开时保留最近一次接收端报告的进度，可从掌机继续或重新直投。
- **收藏、隐私与同步**。收藏夹按 Y 可检查整部收藏的更新，首次建立基准。私密播放不写入新进度，退出应用恢复普通模式。同步须在同一可信局域网内主动配对。一台设备在设置中生成配对码，另一台填写完整配对码，三分钟内完成一次交换。内容使用一次性随机密钥加密，较新修改优先，离线后可再次配对合并。同一网盘需匹配账号，带临时密钥的地址不参与同步。不会上传本地视频或发送账号凭证。

## 安装

基准系统为 R36S V30 上的 Gizlet OS `v0.4.59` 及配套 Runtime 1。不同屏幕版本的 R36S 应先核对适用镜像。发行版与板型说明见 [Gizlet OS v0.4.59](https://github.com/gizlet/os/releases/tag/v0.4.59) 和 [R36 板级说明](https://github.com/gizlet/os/blob/v0.4.59/boards/gameconsole/r36/README.md)。

已发布的版本可通过 **Gizlet Store** 安装。旧版安装可在同一商店条目中更新，应用 ID 仍为 `io.github.kidd365.libretv`。手动安装时，将 `./scripts/dev.sh package` 在 `dist/` 下生成的 `.gzl` 通过 SSH 或 TF 卡复制为掌机上的 `/home/CineBox.gzl`，然后在掌机执行以下命令。

```sh
gizlet install /home/CineBox.gzl
gizlet start io.github.kidd365.libretv
```

也可以安装后从 Launcher 选择 **影盒**。

## 支持平台与限制

- **Gizlet OS (`aarch64-unknown-linux-gnu`, `lite`)**：完整支持海报墙发现、百度/夸克网盘扫码登录、局域网伴侣页与 GStreamer 视频解码播放。
- **为何不提供 Windows / macOS 桌面商店包**：影盒的视频解码管线在运行时按需加载 Linux 共享库 `libgizlet_libretv_media.so`，并依赖 Gizlet OS Runtime 1 预置的 GStreamer 1.22（含 HLS / H.264 / AAC / ALSA 插件）与 `libraylib.so.600`，未在桌面端打包数百 MB 的 Windows/macOS GStreamer 运行时依赖，因此商店仅发布 Gizlet OS 掌机包。Linux 桌面仅用于开发预览与回归测试。

## 核心功能

- **自动折叠侧轨与随片微光影院**。采用左侧可折叠图标导航轨（默认紧凑收窄、点击左上角应用图标即可展开完整栏目与名称），大幅释放 4:3 纵向空间，让 4 列 2:3 全出血海报墙单屏完整呈现两排封面；背景随当前频道/影片色调柔和晕染微光，搭配纯白焦点框、顶部「继续看」一键续播条与完整封面宽高比自适应渲染。
- **主页片库与紧凑筛选导航**。首页优先使用上次选过的点播源，否则使用已保存的第一项；片源列表只显示已配置的源。片源切换、分类标签、搜索与 `搜片` 按钮整合进顶部单行工具栏，按 `L2` / `R2` 切换大类，按方向键选择第二行细分分类。
- **英雄选集页与四列剧集网格**。选集详情页顶部直接展示完整封面、片名/年份/清晰度、简介与「继续播放 / 立即播放」大按钮及收藏状态，下方采用紧凑 4 列单键选集网格（每页 16 集、`X` 键直接收藏/取消收藏当前焦点集、高亮上次观看集数），无需在繁琐的多余按钮间左右跳焦。
- **收藏夹与最近记录缩略图卡片**。收藏夹和最近记录条目均展示 2:3 小尺寸封面缩略图，最近播放行下方附带对齐的渐变进度条与已看时长，支持一键直达选集或断点续播。
- **自动画质**。屏幕短边达到 720 像素时优先 720p，其余情况优先 480p。百度和夸克缺少目标档时会请求更低的转码流，最低到 360p。自动选档不会请求原画。
- **点播 HLS**。有多档清晰度时优先选择适合屏幕的一档。仅有高分辨率的普通点播源仍可尝试播放。切换显示设备后，下次打开视频或切集时使用新档位。
- **掌机播放**。点播和网盘都优先使用系统提供的 H.264 硬解，并通过 `playbin3` 的 `native-video` 模式绕过冗余的软件色彩转换和缩放。在 Mali-G31 GPU（OpenGL ES 3.0）上优先走零拷贝 `DMABuf -> EGLImage` 直显通路，次选 GPU 着色器直出 `NV12` / `I420` 平面渲染与硬件缩放（使用双缓冲纹理与 `GL_UNPACK_ROW_LENGTH` 消除 CPU 拷贝与缩放），不可用时自动回退 RGBA。硬解报错会重试软解，低清流在缓冲充足时持续严重掉帧也会从当前进度尝试软解。音画共用 130 毫秒的调度余量，播放中进度保存异步落盘，避免 microSD 同步刷盘阻塞画面。
- **点播缓冲**。普通直连 TS 点播 HLS 在掌机上并行下载后续分片，单片上限 4 MiB，已缓存分片共用 12 MiB，滚动保留最多 8 个待播分片。HLS 播放器保留约 28 秒前向缓冲，在播放页暂停时继续填充。直连 MP4 使用 24 秒、12 MiB 缓冲。
- **网盘播放**。百度和夸克的网盘直连视频采用 14 秒、16 MiB 的缓冲配置，起播和恢复阈值设为 35%。网络变慢时起播可能稍长。网盘 HLS 播放器的前向缓冲目标为 16 秒。普通 TS 点播首片直接读取，同时最多预取后两片，预取预算共 12 MiB。预取失败、超大分片或限流时回到常规读取，30 秒后可再尝试预取。直播、加密、分段字节范围和带初始化片段的播放列表沿用常规读取。优化保留用户选择的画质。
- **百度网盘 / 夸克网盘**。用手机对应 App 扫一扫即可直接登录，支持目录浏览、封面墙/列表切换、盘内中文拼音搜索、播完 3 秒自动连播下一集 / 单集重播和断点续播。
- **全屏播放与自动隐藏 HUD**：视频画面全屏 `640×480` 铺满显示，半透明控制栏播放 4 秒后自动隐藏，随时按 `START` 显示/隐藏而不中断播放，错误页提供详细代理与解码诊断信息。
- **手机扫码配置与一键测源（局域网网页）**：在设置页或按 `START` 打开带随机一次性口令路径的局域网二维码，手机连同一 Wi-Fi 扫码后即可批量粘贴自定义点播源（支持 `名称,链接`、域名、LibreTV JSON、TVBox JSON），在掌机本地并发一键测源、识别 HLS/MP4 可播流并按延迟排序，勾选可用源保存后立即同步到掌机；同时支持粘贴百度/夸克 Cookie、自建 LibreTV 地址或远程片源 JSON 地址。
- **LibreTV v2 与直连片源**：继续完整支持自建 [LibreTV v2.24.1](https://github.com/LibreSpark/LibreTV/tree/v2.24.1) 服务及代理播放，本地自定义点播源与远程片源 JSON 均采用并行聚合搜片。

## 操作

| 按键 | 操作 |
| --- | --- |
| L / R (L1 / R1) | 首页切换栏目，列表和拼音翻页。全屏播放时 L 打开点播剧集缓存，R 搜索电视。快捷面板内切换标签 |
| L2 / R2 | 在「发现」切换上一 / 下一大类，桌面默认对应 `Z` / `C` |
| 方向键 | 在海报墙、网盘封面、剧集和屏幕键盘中移动焦点 |
| A | 确认或切换播放与暂停 |
| B | 返回（在网盘子目录或搜索结果中返回上一级；其他标签页返回「发现」；输入页删除字符；不会退出整个程序） |
| FN | 支持媒体会话时打开系统菜单，旧系统保存进度并退出 |
| X | 搜片或盘内搜索。选集页收藏或取消收藏当前集，收藏夹移除当前项，播放时显示或隐藏信息栏 |
| Y | 刷新当前列表，选集页打开剧集缓存，播放时打开或收起快捷面板 |
| START | 打开「手机扫码配置」局域网页面；全屏播放时显示或隐藏控制栏 |
| 左右方向键 | 在支持跳转的视频中按设置的步长后退或前进，默认 10 秒 |

拼音键盘按音节输入，支持全局搜片及百度/夸克盘内搜索。设置、收藏、观看进度、封面缓存和网盘凭证（`cloud.json`，权限 `0600`）均保存在 `$GIZLET_SAVE_DIR`。收藏再次打开时会向原片源重新获取剧集链接。

## 构建

Linux 或 WSL 上准备 Rust 1.88 或更高版本、Python 3.11、C/C++ 编译工具、Clang、CMake 和 `pkg-config`。桌面预览还需要 X11/OpenGL 开发库及 GStreamer 的开发库和 HLS/H.264/AAC 插件。

```sh
./scripts/dev.sh test
./scripts/dev.sh build
./scripts/dev.sh run
```

打包 `.gzl` 需要 `aarch64-unknown-linux-gnu` Rust 目标、AArch64 C 编译器（在 ARM64 主机上使用系统 `cc`，在 x86_64 主机上使用 `aarch64-linux-gnu-gcc`）、`squashfs-tools` 以及 Gizlet OS Runtime 1。未设置 `GIZLET_RUNTIME_DIR` 时，`./scripts/dev.sh package` 会自动下载并校验 `v0.4.59` 官方 Runtime 镜像并输出到 `dist/`：

```sh
rustup target add aarch64-unknown-linux-gnu
./scripts/dev.sh package
# 或显式传入已解包的 Runtime 目录：
GIZLET_RUNTIME_DIR=/absolute/path/to/extracted-runtime ./scripts/dev.sh package
```

打包器生成带 SHA-256 `CHECKSUMS` 与 `icon.png` 的 `.gzl`，并附 Rust 依赖、字体和拼音数据的许可文件。运行时的 `libraylib.so.600` 和 GStreamer 由 Gizlet OS 提供。

## 验证

新增功能的桌面回归需要一段至少 48 秒、两条音轨的 MP4 样片。脚本使用临时存档，检查中英文字号、选集、暂停、续播、小窗、私密播放、移动文件和模拟拔卡。可以用同样的本地视频根目录运行无界面媒体诊断。

```sh
xvfb-run -a -s '-screen 0 640x480x24 -noreset' python3 tools/playback-check.py target/debug/gizlet-libretv build/sample/dual.mp4 build/review/playback
CINEBOX_VIDEO_ROOTS="$PWD/build/sample" LIBRETV_TEST_AUDIO=1 target/debug/gizlet-libretv --smoke-file build/sample/dual.mp4
```

在 Linux 桌面用 `ffmpeg` 生成一段 22 秒的 H.264/AAC 样片，关键帧间隔为 2 秒。桌面回归还依赖 `xvfb-run`、`xdotool` 和 Python Pillow。

```sh
mkdir -p build/sample
ffmpeg -hide_banner -loglevel error -f lavfi -i 'testsrc2=size=640x480:rate=30' \
  -f lavfi -i 'sine=frequency=440:sample_rate=48000' -t 22 \
  -c:v libx264 -pix_fmt yuv420p -g 60 -sc_threshold 0 -b:v 750k -c:a aac \
  -hls_time 2 -hls_playlist_type vod \
  -hls_segment_filename 'build/sample/segment%02d.ts' build/sample/vod.m3u8
xvfb-run -a -s '-screen 0 640x480x24 -noreset' python3 tools/desktop-check.py \
  target/release/gizlet-libretv build/sample build/review
```

将样片时长改为 1806 秒，输出到单独的目录，即可先开关播放器十次，再测连续播放 30 分钟。测试记录帧数和进程 PSS。

```sh
LP_NUM_THREADS=2 xvfb-run -a -s '-screen 0 640x480x24 -noreset' \
  python3 tools/desktop-check.py target/release/gizlet-libretv build/soak-sample \
  build/review/soak-30min --soak-seconds 1800
```

掌机上可用如下命令检查 Runtime 发行标记和 GStreamer 组件，或针对局域网样片进行无界面解码与跳转测试。`--smoke` 需要至少 9 秒的可跳转点播视频。跳转耗时从提交跳转开始，计到目标附近的视频帧解码出来。

```sh
gizlet run io.github.kidd365.libretv --probe
LIBRETV_TRACE=1 gizlet run io.github.kidd365.libretv --smoke http://HOST:PORT/vod.m3u8
```

安装应用后，把 `tools/handheld-check.sh` 和 `tools/sample-pss.sh` 一起复制到掌机的 `/home`。退出正在运行的影盒，在掌机执行下方命令。`HOST:PORT` 填运行样片 HTTP 服务的电脑地址和端口。开发机可在样片目录运行 `python3 -m http.server 8000`。

```sh
cd /home
sh handheld-check.sh http://HOST:8000/vod.m3u8
```

默认执行 20 次，每轮重开进程。命令打印报告目录，其中包括机型、内核、Runtime、解码器、首帧和跳转中位数及 P95，以及 CLI 与解码相关进程的 PSS 采样。诊断 PSS 统计使用无界面测试。首页和完整播放器的预算按下方真机流程验收。

真机验收按开发计划记录。用录像测量 Launcher 到首页可操作和按播放到首帧的时间。从恢复 shell 执行 `LIBRETV_TRACE=1 gizlet run io.github.kidd365.libretv`，应用日志会记录读档、屏幕就绪、首帧渲染、解码器、跳转耗时和帧统计。稳定播放恒定帧率样片时，用缺失时间戳帧数估算掉帧，并用录像检查画面、音画同步、退出和唤醒。[当前验证结果](VALIDATION.md)

开始测量前，把 `tools/sample-pss.sh` 复制到掌机的 `/home`。应用打开后，在另一个 SSH 会话中记录进程树的 PSS 和系统可用内存。

```sh
pid=$(pgrep -n -x gizlet-libretv)
sh /home/sample-pss.sh "$pid" 60 > /home/libretv-home.csv
sh /home/sample-pss.sh "$pid" 1800 > /home/libretv-playback.csv
```

首页安静显示 30 秒后取样。播放测试保留每秒样本和峰值，同时记录片源、OS 与 Runtime 版本。

掌机运行 `--probe` 时，`gizlet_sans=yes` 表示 rayui 已载入 Runtime 的常规和粗体字体。若界面中文变成问号，可先检查此项。影盒优先使用启动器提供的 `GIZLET_FONT_DIR`，该目录缺失或字体不全时，会从 Runtime 的 GStreamer 插件路径定位同一套系统字体。

## 性能设计

首页读取有上限的观看记录。掌机使用 Runtime 提供的 Gizlet Sans，桌面版可使用 rayui 内置字体。两者均按需生成字形。搜索后按页请求缩略图，解码和下载都在后台执行。播放器共享库随点播才加载，视频由 GStreamer 解码，在原有 raylib 窗口更新同一张纹理。画面输出上限为 640×480。点播最多提前准备两帧等待同步显示，供界面读取的队列只保留最新一帧。软件 H.264 解码最多使用三个工作线程。关闭播放器后，应用尝试将已释放的堆页交还系统。

## 许可与素材说明

本项目源代码采用 [MIT License](LICENSE)。第三方字体许可、拼音词库与商店素材来源记录见 [ASSETS.md](ASSETS.md)。
