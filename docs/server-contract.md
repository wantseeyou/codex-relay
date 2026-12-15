# 公司接口兼容要求

客户端直连同一基础地址，例如 `http://192.168.6.97:8881/v1`。认证使用 `Authorization: Bearer <API_KEY>`。额外的 `x-openai-actor-authorization: codex-relay-image-generation` 仅满足已核对 Codex 版本的客户端能力判断；服务端应接受或忽略该头，仍必须校验真实 Key。

## 模型和对话

- `GET /v1/models` 返回 `data` 数组，条目至少含 `id`。
- 对话使用 Codex 所需的 `POST /v1/responses` 及流式响应；不需要本地代理转换。
- 模型可用名单始终取自此接口。建议在条目中提供 `input_modalities`、`context_window`、`max_context_window`、`supported_reasoning_levels`、`default_reasoning_level` 和 `tool_mode`。GPT 默认/最大上下文窗口仅使用精确匹配的官方参数，不采用接口或历史窗口；未知 GPT 等待手动更新官方表。其他能力接口声明优先，再补全当前目录、已保存配置和官方参数；`gpt-6.3-astra` 固定补入 `persistent`。除 6.3 Astra 沿用空档位补全规则外，上游或手工明确的空推理列表不会被补回；本工具旧版把未知档位写成空数组时，依照保存快照中的未知标记允许新的官方表补全。官方参数表随应用版本维护，已同步 OpenAI Codex `6c0cee502d`（2026-11-17），包含 GPT-6.2 Astra/Sol；6.3 Astra 单独按 `cb44e038f3`（2026-12-15 核对）补入。缺少声明的 GPT 模型默认启用图片输入和 `code_mode_only`，非 GPT 模型不强加这些默认值；仅文字模型应明确返回 `["text"]`，其他工具模式应返回 `direct` 或 `code_mode`。未知 GPT 窗口不设置，推理等级不猜测。默认推理强度取有效默认值，否则取支持集合中的 `medium` 或首项；没有声明时不填。

```json
{
  "data": [{
    "id": "company-chat-model",
    "input_modalities": ["text", "image"],
    "context_window": 128000,
    "supported_reasoning_levels": ["low", "medium", "high"],
    "default_reasoning_level": "medium"
  }]
}
```

以上窗口和强度为格式示例，部署时必须替换为真实值。

模型目录 `truncation_policy.limit` 与 TOML 根字段 `tool_output_token_limit` 使用两个独立高级选项，均不代表模型上下文窗口。目录留空时采用官方默认的一万 tokens；根选项新用户默认 20000，已有明确设置继续保留，留空时移除该根覆盖项。官方模型参数与维护规则见 [official-model-parameters.md](official-model-parameters.md)。

## 持续模式

模型目录和 Relay 设置使用 `persistent`；Codex 0.177.4 在 `POST /v1/responses` 中将其转换为 `reasoning.effort = "disabled"`。公司服务必须接受该值及对应语义，不能静默降为 `high` 或 `ultra`。本地持续执行无需官方账号，桌面入口另受客户端功能开关控制。

`gpt-6.3-astra` 缺失或空档位时从官方表补齐七档；非空档位列表保留原有内容，并固定补入一次 `persistent`。服务接口、已有目录和保存设置均不能隐藏该型号的持续模式选项，其他型号仍遵循接口声明。此规则只开放客户端选项，公司服务仍需支持 `disabled`。历史六档迁移条件见 [README](../README.md)。

## 原生生成和改图

已核对 Codex c0cc9fc820 的内置工具固定请求 `gpt-image-2`，服务端把该名称映射到有权限的实际图片模型。生成与改图均为 `POST application/json`；不能只接受 multipart 改图。

`POST /v1/images/generations`：

```json
{
  "model": "gpt-image-2",
  "prompt": "A small cat",
  "background": "opaque",
  "quality": "auto",
  "size": "auto"
}
```

`POST /v1/images/edits` 在相同字段上增加：

```json
{"images": [{"image_url": "<包含 MIME 类型与 Base64 图片内容的 data URL>"}]}
```

引用图片也可能使用 `file_id`；若服务不支持，应明确返回错误。透明图片使用 `background=transparent`。两类请求均直接返回完整 JSON，不是 SSE：

```json
{"created": 1794560000, "data": [{"b64_json": "<真实图片的 Base64>"}]}
```

内置工具取第一张图片。若实际供应商仅返回 URL，由公司现有服务下载并转换；配置器不承担这一职责。错误按 HTTP 状态返回，不得把错误字符串放进 `b64_json`。

## 联调验收

先验证模型获取、普通对话，再从 Codex 聊天中调用内置 `image_gen` 生成一张图片并引用它改图，确认结果显示与保存正常。检查公司服务收到的模型映射、认证和图片请求；不得把 Key 写进日志。只查看模型列表或本地模拟成功，不代表真实生图链路通过。
