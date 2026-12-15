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

## 维护

后续新增模型时手动从官方目录提取能力字段，更新 `src-tauri/assets/model-capabilities.json` 及其提交来源，再执行配置回归测试。上游仅决定当前 Key 可以选择哪些模型；未收录 GPT 不继承其他型号的窗口。

推理档位、默认档位、多代理版本、工具模式和图片输入也保存在官方表中。GPT-6.2 Astra/Sol 均支持 `low`、`medium`、`high`、`xhigh`、`max`、`ultra`，默认 `low`；上游明确声明的其他能力仍优先。

GPT-6.3 Astra 支持 `low / medium / high / xhigh / max / ultra / persistent`，默认 `low`，多代理版本 `v2`、子代理等级 `xhigh`、工具模式 `code_mode_only`。持续模式是客户端选项；Codex 0.177.4 发给 Responses API 的实际等级为 `disabled`。6.3 Astra 的空列表沿用历史补全规则；非空列表保留原有档位和默认值，并固定补入一次 `persistent`，不受接口、当前目录或保存标记限制。此规则仅匹配 `gpt-6.3-astra`，其他型号及其明确空列表保持原规则。
