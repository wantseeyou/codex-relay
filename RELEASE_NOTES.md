# Pty-Codex-Relay 1.0.7

- 新增自动更新：启动检查 GitHub Release，支持手动检查和点击下载安装。
- 显示下载、签名校验和安装状态；失败可重试，检查失败不影响配置功能。
- 更新仅重启 Relay，不重启 Codex、不迁移会话、不更改已应用的配置。
- 更新包必须通过内置公钥和版本绑定签名验证，不接受未签名或被修改的包。
- 版本标签自动构建 Windows x64 和 macOS Apple Silicon，双平台通过后一起发布完整安装包及更新清单。

## 安装

1.0.6 及更早版本需最后手动安装一次本版本，后续直接在软件内更新。

- Windows x64：运行 `Pty-Codex-Relay_1.0.7_x64-setup.exe`，沿用原安装目录并保留工具数据。
- macOS Apple Silicon：打开 DMG，将应用安装到可写目录后运行，不要直接在 DMG 内使用自动更新。
- 软件必须能访问 GitHub 及其发布文件域名。

macOS 为 ad-hoc 签名，尚未 Apple 公证；Windows 未配置系统代码签名。自动更新的 Tauri 签名已独立配置，不消除系统的首次安装安全提示。
