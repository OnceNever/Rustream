# 更新日志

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
