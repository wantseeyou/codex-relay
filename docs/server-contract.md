# 公司接口兼容要求

客户端直连同一基础地址，例如 `http://192.168.6.97:8881/v1`。认证使用 `Authorization: Bearer <API_KEY>`。额外的 `x-openai-actor-authorization: codex-relay-image-generation` 仅满足已核对 Codex 版本的客户端能力判断；服务端应接受或忽略该头，仍必须校验真实 Key。

## 模型和对话

- `GET /v1/models` 返回 `data` 数组，条目至少含 `id`。
- 对话使用 Codex 所需的 `POST /v1/responses` 及流式响应；不需要本地代理转换。
- 可选型号以当前 Key 的模型接口为准。可提供 `display_name`、`input_modalities`、`context_window`、`max_context_window`、`supported_reasoning_levels`、`default_reasoning_level` 和 `tool_mode`。已收录的 GPT 按精确型号固定官方窗口、推理档位、默认等级、多代理参数及速度，服务的稀疏或冲突声明不会使这些能力缺失。
- 未收录的型号仍可选择，按接口、同服务已有目录和保存设置补全已知能力，不附加官方加速档位。未知 GPT 不设置窗口。GPT 默认启用图片输入，可手动关闭；未指定工具模式时使用 `code_mode_only`。非 GPT 不强加这些默认值。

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

## 推理、加速与远程压缩

以桌面内核 `0.180.0-alpha.5` 和 Relay 生成的公司配置进行本机回环验证：

- 6.3 Astra 的 `ultra` 需要目录中的多代理参数，普通 Responses 请求中观测到 `reasoning.effort = "xhigh"`；持续模式在配置中是 `persistent`，在请求中是 `"disabled"`。服务需接受这些值，不能据此把用户选择判定为丢失。
- Fast 请求带 `service_tier = "priority"`，Ultrafast 请求带 `"ultrafast"`。验收加速需分别检查请求值和上游实际返回档位，不能只看开关。
- 选中任意已收录 GPT 时，`[model_providers.custom.capabilities]` 固定写入 `remote_compaction = "v2"`，对同一 Provider 全部模型生效。压缩走 `POST /v1/responses`，输入含 `compaction_trigger`；服务需返回 `compaction` 项，并允许后续会话继续使用该项。只选其他模型时沿用手动开关，关闭写入 `"unsupported"`。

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
