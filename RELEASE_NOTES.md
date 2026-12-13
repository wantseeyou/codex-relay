# Pty-Codex-Relay 1.0.8

- 手工补齐 `gpt-6.3-astra` 的推理档位：`low`、`medium`、`high`、`xhigh`、`max`、`ultra`；没有明确默认值时保持 `medium`。
- 接口或旧目录的档位缺失、空列表均可补齐；已有非空列表及明确默认值继续优先使用。
- 仅处理该型号的推理档位，不推测上下文窗口，不影响其他型号。

## 更新后使用

1.0.7 可直接在 Relay 点击“检查更新”→“更新并重启 Relay”。更早版本需先手动安装支持自动更新的版本。

升级后点击“应用配置”写入新模型目录；Codex 重新加载配置后显示六档。升级本身不应用配置、不重启 Codex、不处理会话。

Windows x64 与 macOS Apple Silicon 安装包随本版本发布。macOS 尚未 Apple 公证，Windows 未配置系统代码签名；Tauri 自动更新签名继续沿用原密钥。
