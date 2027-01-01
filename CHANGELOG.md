# 更新日志

## v1.1.1 · 2027-01-01

### 分片级断点续传

- 下载中选择「保存并退出」，重启后点击「启动队列」。Rustream 会校验本地分片，复用完整分片，补下载缺失、损坏或未完成的分片。
- 下载或合并失败后，可在原任务上点击「重试」。任务诊断显示复用、本次下载和损坏的分片数。
- 支持 TS、fMP4 初始化分片、独立音轨、HTTP Range 和普通 AES-128 点播。兼容 1.1.0 测试版缓存。

### 缓存与签名更新

保留保存目录中的 `.rustream-*` 文件夹。完成、主动取消或移除失败任务时会清理缓存。1.0.1 已删除的分片无法恢复。

签名变化时会检查清单结构，并额外请求少量分片比对内容。旧版缓存缺少结构信息时也会抽样。抽样无法排除未抽中位置的变化。校验不通过时保留缓存，过期地址仍需重新解析。

### Windows 安装

下载 [Rustream_1.1.1_x64-setup.exe](https://github.com/OnceNever/Rustream/releases/download/v1.1.1/Rustream_1.1.1_x64-setup.exe)，适用于 Windows 10 / 11 x64。安装包未签名，不包含 FFmpeg。请另行安装 FFmpeg 并在设置中选择程序路径，已有用户可继续使用原配置。

## v1.0.1 · 2026-12-27

- 修复空队列正常退出后，新任务需要手动启动的问题。升级时忽略旧版空队列留下的暂停标记。
- 单独保存手动暂停状态。重启后恢复的未完成任务仍需手动启动，暂停期间添加任务会显示操作提示。

### Windows 安装

下载 [Rustream_1.0.1_x64-setup.exe](https://github.com/OnceNever/Rustream/releases/download/v1.0.1/Rustream_1.0.1_x64-setup.exe)，适用于 Windows 10 / 11 x64。安装包未签名，不包含 FFmpeg。已有用户可继续使用原来的 FFmpeg 路径。

## v1.0.0 · 2026-12-27

Rustream 首个公开版本：基于 M3U8Downloader 2.0 的功能迁移，使用 Rust + Tauri 2 + Vue 3 重新实现，不再依赖 N_m3u8DL-CLI。

### 新增与优化

- Rust 原生 HLS 下载引擎，支持多线路主清单、M3U8 直链及批量直链、TS / fMP4、HTTP Range 和标准 AES-128（仅限有权访问的内容）。
- 支持自定义 GET、POST 表单和 JSON 视频解析接口；可配置请求头、参数、嵌套 JSON 字段路径、状态码验证和接口测试。
- 下载队列管理：1～5 个任务并发、任务排序、暂停等待、暂停派发、取消、重试、进度、速度与诊断。
- 支持本地任务恢复、最近 200 条下载历史、搜索、日志脱敏、文件命名和覆盖确认。
- 使用独立 FFmpeg 封装为 MP4，无需调用旧下载器。采用独立 MediaMuxer 接口，便于后续替换为 Rust 原生封装。
- 全新桌面界面：新建任务、下载队列、历史记录和设置四个页面。

### Windows 下载与运行

- 下载 [Rustream_1.0.0_x64-setup.exe](https://github.com/OnceNever/Rustream/releases/download/v1.0.0/Rustream_1.0.0_x64-setup.exe)，支持 Windows 10 / 11 x64。
- 安装包不包含 FFmpeg。请另行安装支持 HLS 和 MP4 的现代 FFmpeg，并在「设置 → 下载器」中选择其路径，或将其添加到 PATH。
- 安装包尚未进行代码签名；已验证 Windows release EXE 启动与安装包生成，安装/卸载和所有桌面交互仍待进一步人工验收。

### 已验证

- Rust 7 项单元测试、2 项本地 HLS 集成测试全部通过。
- Vue + TypeScript 类型检查、生产构建、Windows Tauri 发布版编译与启动通过。
- NSIS x64 安装包生成成功。

### 首版限制

- 尚不支持直播录制、DRM、SAMPLE-AES 或分片级断点续传。
- 不直接兼容旧 N_m3u8DL-CLI 任意额外命令行参数；常用并发、请求超时与重试改为结构化设置。
- 新旧应用使用独立的配置与任务数据，不自动迁移旧数据。

仅下载和保存你有权访问及保存的内容。
