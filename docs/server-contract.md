# 公司接口兼容要求

客户端直连同一基础地址，例如 `http://192.168.6.97:8881/v1`。认证使用 `Authorization: Bearer <API_KEY>`。额外的 `x-openai-actor-authorization: codex-relay-image-generation` 仅满足已核对 Codex 版本的客户端能力判断；服务端应接受或忽略该头，仍必须校验真实 Key。

## 模型和对话

- `GET /v1/models` 返回 `data` 数组，条目至少含 `id`。
- 对话使用 Codex 所需的 `POST /v1/responses` 及流式响应；不需要本地代理转换。
- 建议在模型条目中提供 `input_modalities`、`context_window`、`supported_reasoning_levels` 和 `default_reasoning_level`，使配置器无需猜测能力。缺失图片能力时依次沿用已有配置和精确匹配的官方模型能力表；未知模型按未确认图片能力处理。若同名模型与官方能力不同，必须返回真实 `input_modalities`。默认推理强度取接口声明的有效默认值，否则取支持集合中的 `medium` 或首项；没有声明时不填。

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
