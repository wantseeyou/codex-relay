# 第三方内容

`src-tauri/assets/codex-prompt.md` 原样来自 OpenAI Codex 的 `codex-rs/models-manager/prompt.md`，版本 `c0cc9fc820`，按 Apache License 2.0 使用。许可证保存在同目录的 `CODEX-LICENSE`。该文件用于保留自定义模型目录所需的 Codex 基础指令。

本项目参考了 Codex++ 的行为进行分析，未复制其实现代码。依赖包遵循各自许可证。

`src-tauri/assets/model-capabilities.json` 从 OpenAI Codex 提交 `6c0cee502d215e5df2dd9a303cf2e252229c9e12`（2026-11-17）的 `codex-rs/models-manager/models.json` 提取模型标识、显示名、默认/最大上下文窗口、推理等级、多代理参数、`input_modalities`、`tool_mode` 及 `truncation_policy`，按 Apache License 2.0 使用。GPT 窗口和默认目录截断参数按模型 ID 精确采用官方值；目录截断允许独立用户覆盖，根工具预算另行设置。其他能力仅在接口和已有配置缺失时补全，不限制可用模型名单。公司 GPT 的通用图片输入与 Code Mode 默认值由配置器另外管理，接口的明确声明优先。
