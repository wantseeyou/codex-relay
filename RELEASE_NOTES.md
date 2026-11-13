# Pty-Codex-Relay 1.0.0

面向 Windows x64 和 Apple Silicon Mac 的轻量 Codex 配置器。

- 首次验证 API Key，每次启动自动复验；修改 Key 后重新验证。
- 下拉切换官方或公司配置，公司模式勾选可用模型。
- 应用配置并按需重启 Codex，保留已有 MCP、hooks 等配置。
- 直接连接公司现有服务，不启动本地路由或网关。
- 保留原生图片工具配置；公司真实生图及改图接口仍需联调。

## 安装

- Windows x64：下载 `.exe` 并运行安装。
- Apple Silicon Mac（macOS 12+）：下载 `.dmg`，打开后将应用拖入 Applications。
- `SHA256SUMS.txt` 提供安装包的 SHA-256 校验值。

Mac 为 ad-hoc 签名，尚未 Apple 公证；Windows 未配置代码签名。系统可能提示无法验证开发者。安装成品无需 Node.js、Rust 或 Python。

首次使用需能访问公司网络，填写个人 API Key。安装包不包含任何员工 Key。Windows 交互仍需在实际设备验收。
