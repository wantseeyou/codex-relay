# 官方模型参数

2026-12-15 增补 GPT-6.3 Astra，来源为 OpenAI Codex 提交 `cb44e038f36b16ccc2141c81b10e7dd42917e0da` 的 [models.json](https://github.com/openai/codex/blob/cb44e038f36b16ccc2141c81b10e7dd42917e0da/codex-rs/models-manager/models.json)，在该模型条目的 `source` 中单独标注。其余模型保留原记录，不随本次刷新。

其余参数核对日期：2026-11-18。来源为 OpenAI Codex 提交 `6c0cee502d215e5df2dd9a303cf2e252229c9e12`（2026-11-17）的 [models.json](https://github.com/openai/codex/blob/6c0cee502d215e5df2dd9a303cf2e252229c9e12/codex-rs/models-manager/models.json)。

## 窗口与截断

单位均为 tokens。GPT 的窗口字段按对应官方模型生成，不使用上游或历史覆盖，不为未知型号推测窗口。目录截断可独立调整；留空使用下表的官方默认值。

| 模型 | 默认上下文窗口 | 最大上下文窗口 | 默认目录截断 |
| --- | ---: | ---: | ---: |
| `gpt-6.3-astra` | 272000 | 872000 | 10000 |
| `gpt-6.2-sol` | 500000 | 872000 | 10000 |
| `gpt-6.2-astra` | 272000 | 872000 | 10000 |
| `gpt-6-astra` | 272000 | 872000 | 10000 |
| `gpt-6.1-sol` | 500000 | 872000 | 10000 |
| `gpt-6.1-terra` | 500000 | 872000 | 10000 |
| `gpt-6-sol` | 272000 | 872000 | 10000 |
| `gpt-6-luna` | 272000 | 872000 | 10000 |
| `gpt-5.6-sol` | 272000 | 872000 | 10000 |
| `gpt-5.6-terra` | 272000 | 872000 | 10000 |
| `gpt-5.6-luna` | 272000 | 872000 | 10000 |
| `gpt-daybreak-blue-latest` | 272000 | 872000 | 10000 |
| `gpt-daybreak-red-latest` | 372000 | 372000 | 10000 |
| `gpt-5.5` | 272000 | 272000 | 10000 |

## 两个独立预算

- `advanced.modelTruncationTokenLimit` 仅覆盖模型 JSON 的 `truncation_policy.limit`，目录模式为 `tokens`。
- `advanced.toolOutputTokenLimit` 仅写入 TOML 的 `tool_output_token_limit`；新用户默认 20000，已有明确设置继续保留，留空删除根覆盖项。
- 两项均允许正整数，可以分别为 30000 与 20000；修改或清空一项不会改变另一项。
- 旧版保存的 `toolOutputTokenLimit` 保留为根覆盖值，不再同时改变目录截断。

这里的独立指配置器分别保存两个字段。Codex 在运行时合并配置，若设置了 `tool_output_token_limit`，会优先用根字段覆盖模型的截断预算；目录文件仍保留单独设置的值。清空根字段后，模型目录预算才作为默认值生效。

## 官网 API 上限与 Codex 目录字段

GPT-6.2 Astra/Sol 的官网 API 模型页列出 1050000 上下文、128000 最大输出；这两项不是工具输出截断预算。此配置器生成 Codex 模型目录，因此使用官方 Codex `context_window` / `max_context_window`，不把 API 总上下文或最大输出值填进截断字段。来源：[Astra](https://developers.openai.com/api/docs/models/gpt-6.2-astra)、[Sol](https://developers.openai.com/api/docs/models/gpt-6.2-sol)。

## 思考强度和速度按型号固定

随包表的推理等级、默认等级和多代理参数按 [Codex rust-v0.180.0-alpha.5 的模型目录](https://github.com/openai/codex/blob/rust-v0.180.0-alpha.5/codex-rs/models-manager/models.json) 核对。表只提供能力，不构造模型列表。服务响应中的 ID 必须精确匹配，`gpt-6.3-astra-preview` 不继承 `gpt-6.3-astra` 的档位。用户显式选择的有效推理等级优先于目录默认等级。

- 上表的 GPT 均支持 `low / medium / high / xhigh`。除 5.5 外再加 `max`，除 5.5 和两个 Luna 外再加 `ultra`。只有 6.3 Astra 再加 `persistent`，共七档，默认 `low`。
- 两个 Daybreak 不声明额外速度；其他型号支持 Fast。另按 [OpenAI 速度说明](https://learn.chatgpt.com/docs/agent-configuration/speed) 为 `gpt-6.2-sol`、`gpt-6.2-astra`、`gpt-6.1-sol`、`gpt-6-astra` 提供 Ultrafast。模型支持不等于当前服务或账号一定能加速。
- 生成的目录同时声明 `service_tiers` 和兼容字段 `additional_speed_tiers`。只有用户选定额外速度才写入 TOML 根字段 `service_tier`，不自动开启加速。

## 维护

更新官方模型能力时，同步修改 `src-tauri/assets/model-capabilities.json` 的对应条目、来源和型号矩阵测试。服务返回新 ID 时可直接展示，不需要先加入此表。表随 Relay 发布，不在启动时联网下载或覆盖用户选择。
