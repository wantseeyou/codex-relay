# 第三方内容

`src-tauri/assets/codex-prompt.md` 原样来自 OpenAI Codex 的 `codex-rs/models-manager/prompt.md`，版本 `c0cc9fc820`，按 Apache License 2.0 使用。许可证保存在同目录的 `CODEX-LICENSE`。该文件用于保留自定义模型目录所需的 Codex 基础指令。

本项目参考了 Codex++ 的行为进行分析，未复制其实现代码。依赖包遵循各自许可证。

`src-tauri/assets/model-capabilities.json` 从同一 Codex 版本的 `codex-rs/models-manager/models.json` 提取模型标识、显示名、默认/最大上下文窗口、推理等级、多代理参数及 `input_modalities`，按同一许可证使用。名称、窗口与推理参数使用官方目录的精确匹配；图片能力仍以接口声明、已有设置、官方补全的顺序处理。
