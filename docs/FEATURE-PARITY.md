# M3U8Downloader 2.0 → Rustream 1.0 验收

| 原功能 | Rustream v1 | 验证 |
|---|---|---|
| GET / POST 表单 / POST JSON 解析 | 原生 reqwest | 回环服务 3 种请求 |
| JSON 路径、线路名/URL/时长、返回码 | 保留；支持嵌套字段、通配数组 | 单元测试、集成 |
| 新建、选线路、直链批量、去重 | Vue 新建页 | TypeScript 构建；待 Windows UI 手工验收 |
| 自动命名、保存路径、确认覆盖 | 保留；Rust 侧再次校验 | 单元/成功覆盖/失败保护 |
| 任务并发、暂停派发、取消、排序、重试 | Tokio 原生调度 | 回环下载及恢复测试 |
| 实时进度、速度与诊断 | Rust 实时分片统计 | 回环下载检查分片与最终进度 |
| 最近 200 条历史、本地队列恢复、过滤 | JSON 持久化 | 队列恢复、取消记录测试 |
| 任务/历史操作、快捷键、剪贴板、窗口恢复 | Tauri + Vue | TypeScript 编译；待 Windows UI 验收 |
| FFmpeg 合并、取消清理、成功后提交 | 独立 MediaMuxer；不执行 CLI 下载器 | 生成无声 TS/fMP4/加密/范围分片的真实 MP4 |
| 原生 Rust 下载 | 新增；无 N_m3u8DL-CLI | 回环 HTTP 分片真实下载 |
| 原版任意 CLI 参数 | 不直接兼容，迁移常用参数为结构化设置 | 文档列差异 |
| 分片级断点续传 | 原版无，仍不支持 | 恢复后从头下载 |
| 数据迁移 | 新项目独立目录，不自动导入旧数据 | 原项目未修改 |

## 首版验收路径（Windows）

1. 安装或检查工具链（Rust MSVC、C++/SDK、Node、npm、WebView2、FFmpeg），`npm ci`。
2. `cargo test -p rustream-core`，配置 FFmpeg，执行带真实本地视频素材的集成测试。
3. `npm run build`，`npm run desktop` 启动桌面程序。
4. 界面检查四页：新建/选线路/批量命名；队列筛选、置顶、暂停、取消、重试；历史查询和打开目录；接口设置保存及测试。
5. 用合法、授权的本机测试地址下载。确认成功文件可播放，失败与取消不覆盖同名旧文件。关闭窗口后恢复待办。
6. `npm run package` 输出 Windows 安装包。

云端已完成 Rust core 真实本地 HLS 与 FFmpeg 测试、前端类型检查和构建。云机并非 Windows 且没有 Tauri 所需 GTK/WebKit 开发头文件；Windows 桌面编译、实际 UI 交互和安装包仍需要目标 Windows 环境验证。不要把源代码完成与 Windows 发布包验收混为一谈。

## Windows 本机验收记录（2026-12-27）

- Rust 1.101.0 (MSVC) / Cargo 1.101.0、Visual Studio Build Tools 2026 与 Windows SDK 28000。
- 使用独立 FFmpeg 9.1 完整构建：7 项单元测试 + 2 项真实本地 HLS 集成测试全部通过。
- npm ci、Vue TypeScript 类型检查及 Vite 生产构建通过。
- Tauri Windows release EXE 编译成功并实际启动，窗口可响应。未完成逐项 Windows UI 手工验收。
- 独立可运行文件：项目根目录 Rustream.exe。
- NSIS 3.13 安装包生成成功：release/Rustream_1.0.0_x64-setup.exe。未执行安装/卸载验证；未进行代码签名。
