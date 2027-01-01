# Rustream 1.1.1 🦀

Rust 原生 HLS 视频下载器。以 M3U8Downloader 2.0 的功能与交互为迁移基线，全新的独立应用，不调用 N_m3u8DL-CLI。FFmpeg 仅处理已经由 Rust 下载完成的本地分片，执行无损 MP4 封装。

> 只下载、解析和保存有权访问及保存的内容。不提供 DRM、登录验证或权限绕过功能。

## 下载与运行

下载 [Windows x64 安装包（1.1.1，未签名）](https://github.com/OnceNever/Rustream/releases/download/v1.1.1/Rustream_1.1.1_x64-setup.exe)，或在 [GitHub Releases](https://github.com/OnceNever/Rustream/releases) 查看所有版本。也可以从源码构建后直接运行 target/release/rustream-desktop.exe。FFmpeg 仍需单独安装并在设置中指定路径。详见 [更新日志](CHANGELOG.md)。

## Windows 本地开发

前置环境：Windows 10/11 x64、Rust stable（MSVC）、Microsoft C++ Build Tools 与 Windows SDK、Node.js（LTS）、npm、WebView2 Runtime，以及 FFmpeg。详见 [Tauri 前置要求](https://v2.tauri.app/zh-cn/start/prerequisites/)。

在项目根目录运行：

```powershell
npm ci
cargo test -p rustream-core
npm run desktop
```

应用「设置 → 下载器」中指定 FFmpeg。默认使用 PATH 中的 ffmpeg（也可通过 RUSTREAM_FFMPEG 或应用设置指定完整程序路径）。请使用现代完整构建而非旧 N_m3u8DL 的裁剪版本。选中本机可用的 FFmpeg 后不需要 N_m3u8DL。Windows 可运行 `npm run package` 构建 NSIS 安装包，构建产物在 `target/release/bundle/nsis/`（Cargo 环境自定义 target 路径时以实际输出为准）。

### 本地集成测试

普通逻辑测试：

```powershell
cargo test -p rustream-core
npm run build
```

真实下载集成测试需要 FFmpeg（生成只含测试色块的无声 HLS 素材，使用 libx264 编码）。测试服务器只监听本机回环地址，不请求任何外部视频或解析接口。

```powershell
$env:RUSTREAM_FFMPEG = 'C:\path\to\ffmpeg.exe'
cargo test -p rustream-core -- --include-ignored
```

覆盖：三种解析请求方式、嵌套 JSON、文件名清理、队列恢复、调度和排序、并行与取消、下载 TS、主清单线路、fMP4 初始化分片、AES-128、HTTP Range、队列暂停、成功替换、失败保护原文件、跨进程续传、损坏分片修复、独立音轨恢复及签名更新。

## 使用

- 新建任务：粘贴页面 URL 后解析，选择线路；M3U8 直链支持批量粘贴，一行一条并去重。无 .m3u8 后缀的 HLS URL 可使用「按直链添加」。
- 下载：选择保存路径，文件名留空自动命名；运行期间展示分片、速度、总速度、重试和超时。支持 1～5 个任务并发。
- 队列支持置顶、上移、下移、单独暂停等待、取消、重试、重新解析和复制地址。暂停队列后，正在下载的任务会继续，等待中的任务需点击「启动队列」才会开始。
- 分片续传：退出后请保留保存目录中的 .rustream-任务ID 文件夹，其中可能有已解密的媒体。重启后点击「启动队列」，失败任务点击「重试」。程序重新获取清单，校验视频、音轨和初始化分片的 SHA-256，仅下载缺失或损坏的分片。未完成的单片从头下载。签名变化时分轨抽样校验，旧版缓存缺少结构信息时也会抽样比对。抽样需要额外请求，不能排除未抽中位置的变化。新版清单中路径、普通查询参数、序列或轨道信息变化时停止复用，链接过期时保留缓存，暂不自动重新解析。
- 空队列正常退出再打开后，新任务会自动开始。手动暂停会保留到下次启动。若重启时有未完成任务，队列会等待手动启动。升级时，旧版空队列的暂停标记会被忽略。
- 历史：最近 200 条成功/失败/取消记录，支持搜索、打开文件/目录以及移除记录。移除记录不删除视频。
- 设置：支持 GET、POST_FORM、POST_JSON、URL 参数名、自定义附加参数与请求头、嵌套 JSON 线路路径和状态码验证、测试接口，解析请求头与媒体请求头分开管理。
- 界面快捷键：Ctrl + N、Ctrl + F（历史页）、Esc（取消解析/关闭提示）以及 Enter / Shift + Enter。

## 本地数据与安全

Rustream 使用独立的 Tauri 应用数据目录。Windows 一般为 `%APPDATA%\com.rustream.desktop`（实际位置见「设置 → 关于」），不会读取、写入或覆盖旧 C# 项目的真实数据。将旧版接口配置手动录入新应用；旧历史与队列原样保留在旧项目中，第一版不自动导入。

配置、历史与未完成队列保持在本地 JSON 中，写入采用同目录安全临时文件再原子替换。损坏或不兼容配置报错，不静默覆盖。任务输出使用保存目录内独立的 `.rustream-*` 暂存目录；退出或失败保留缓存，完成、主动取消或移除失败任务时清理。输出文件通过成功检查之后才发布，覆盖需要用户确认，重启后不沿用覆盖确认。如果发布失败且能够保留新文件，将在诊断提示独立暂存目录以便恢复。持久化队列恢复后需点击「启动队列」才继续下载。日志只记录本地任务 ID 与状态、统计信息，不写入完整 URL 或原始响应；配置、历史与队列包含任务链接，仍须妥善保管。

## 范围与限制

- 支持结束的 HLS VOD：TS、fMP4/CMAF 初始化分片、主/媒体清单、最高带宽普通线路、默认独立音轨、相对 URI、HTTP(S) 重定向、字节范围、常见不连续标记、使用服务端合法提供密钥的标准 AES-128。
- 不支持持续直播录制、LL-HLS 部分分片、SAMPLE-AES/DRM、I-frame-only 主清单、复杂多音轨或字幕选择。直接 MP4/任意非 HLS 文件下载不在第一版范围。
- 媒体凭据（包括 Cookie/Authorization）仅发到最初媒体 URL 的同源请求；跨源只携带允许的普通请求头。解析 API 禁止自动重定向，若服务改址请填写新地址。
- 分片线程预算按任务并发上限均分；原生引擎每个任务再限制最多 32 个请求，加密分片最多 8 个并发；普通资源 256 MiB、加密资源 64 MiB、清单 4 MiB、10 万分片上限，避免无限消耗内存或磁盘。每次启动 snapshot 下载配置。失败重试带退避。
- N_m3u8DL-CLI 的任意额外参数不再支持。常用 maxThreads、timeOut、retryCount 对应 Rustream 结构化设置。workDir、saveName 已由应用管理，MP4 faststart 默认启用；noMerge/enableParseOnly、速度限制和任意外部 CLI 参数不直接兼容。
- FFmpeg 只读本地生成的清单与分片，以 `-c copy` 无损重新封装，不转码。若原始编码不适合 MP4 或时间线损坏，会明确报失败，不发布空文件。

## 工程结构

```
Rustream/
  Cargo.toml
  Cargo.lock
  crates/rustream-core/
    src/model.rs       配置和任务领域模型
    src/parser.rs      视频页面解析接口与路径映射
    src/hls.rs         HLS 解析、并发下载、取消/重试
    src/resume.rs      续传缓存、完整性检查与清理
    src/mux.rs         MediaMuxer 和 FFmpeg 实现
    src/app.rs         队列调度、状态、持久化
    src/store.rs       原子 JSON 写入、文件名保护、日志
    tests/             本地回环集成测试
  src-tauri/           Tauri IPC、生命周期、原生能力
  src/                 Vue 界面
  docs/                首版迁移验收与架构说明
```

后续替换 FFmpeg：`DownloadEngine` 实现独立于任务调度，`MediaMuxer` 目前实现 `FfmpegMuxer`，接入原生 Rust muxer 时保留同一 API，不需要修改任务表与界面。先保证兼容性，再逐步使用原生实现与 FFmpeg 兜底。
