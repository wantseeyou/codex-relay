# 第三方内容

`src-tauri/assets/codex-prompt.md` 原样来自 OpenAI Codex 的 `codex-rs/models-manager/prompt.md`，版本 `c0cc9fc820`，按 Apache License 2.0 使用。许可证保存在同目录的 `CODEX-LICENSE`。该文件用于保留自定义模型目录所需的 Codex 基础指令。

本项目参考了 Codex++ 的行为进行分析，未复制其实现代码。依赖包遵循各自许可证。

本机会话浏览参考了 [CC Switch 4.0.61 的 Codex 会话管理](https://github.com/farion1231/cc-switch/blob/2773c2fee01245384f3eafdd8cf0339f2baf7248/src-tauri/src/session_manager/providers/codex.rs)的目录、索引与执行过程展示方式，使用本项目的 Rust 读取器和原生界面独立实现。

`src-tauri/assets/model-capabilities.json` 从 OpenAI Codex 提交 `6c0cee502d215e5df2dd9a303cf2e252229c9e12`（2026-11-17）的 `codex-rs/models-manager/models.json` 提取模型标识、显示名、默认/最大上下文窗口、推理等级、多代理参数、`input_modalities`、`tool_mode` 及 `truncation_policy`，按 Apache License 2.0 使用。6.3 Astra 来源为同仓库提交 `cb44e038f36b16ccc2141c81b10e7dd42917e0da`。GPT 的推理、多代理及速度参数另按 [Codex 目录和 OpenAI 速度说明](docs/official-model-parameters.md) 核对。公司服务决定可选型号，用户的图片输入选择、目录截断和根工具预算由配置器单独管理。
