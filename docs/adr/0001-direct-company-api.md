---
status: accepted
---

# Codex 直连公司现有 API

2026-11-13 确认：使用轻量配置器保存和切换官方、自定义配置，保留 Codex 内置 image_gen；员工电脑不运行本地网关，也不新增独立中转服务。用户允许在公司现有 API 服务中处理图片兼容，因此将模型名映射和协议适配放在现有服务端，减少客户端的常驻组件与维护成本。首版覆盖 Windows x64 和 Apple Silicon Mac。

2026-11-14 更新：界面改为 Key 验证入口和配置页。每次启动验证保存的 Key，修改后必须重新验证；验证状态仅在内存中保存，应用及重启命令也检查验证状态。配置页使用官方/公司下拉框，公司模式直接展示模型复选框，底部仅保留应用和重启。新用户默认公司，已有 custom 识别为公司，已有官方配置保持不变。不增加生图模型选择。

2026-12-14 更新：图片能力改为每模型可手动勾选，GPT 默认启用，非 GPT 继承已知能力。用户保存的手动选择优先于接口及旧目录，同服务复验保持、跨服务不继承；生成目录只写有效的 `text` 或 `text,image`。该设置声明客户端图片输入能力，不替代上游对真实图片请求的支持。旧目录导入失败单独提示，不阻断 Key 验证成功后的官方恢复。

2026-12-15 更新：参考 CC Switch 主分支 `4da6f08a5` 增加默认关闭的“保留登录态”。公司 Provider 保留显式 `experimental_bearer_token`，仅按开关设置 `requires_openai_auth`，让模型凭据与官方账号身份分开处理。沿用本工具不读写 `auth.json` 的契约，关闭不复制 CC Switch 删除登录文件的行为；开启与 `forced_login_method = "api"` 冲突时拒绝应用。官方账号读取/刷新依赖官方服务，Free 账号的原生生图权限也会生效。

2026-12-15 持续模式修复：透传 `persistent`，补入 6.3 Astra 官方参数并按旧兜底格式迁移历史六档，不以官方登录作为前提。保留 Free 登录会触发客户端缓存套餐的生图限制，关闭开关也不会清除凭据；本工具不通过操作登录文件绕过该条件。

1.0.12 持续模式规则调整：按用户要求，在能力合并完成后为精确型号 `gpt-6.3-astra` 固定补入 `persistent`，接口声明和旧目录不能隐藏该选项；仅追加缺失项，不自动切换已选强度，不影响其他型号。Windows 与 macOS 使用同一逻辑，公司接口仍需接受实际请求值 `disabled`。

MCP 沿用现有 config.toml，定点修改连接字段时保留已有内容，不增加独立管理功能。没有配置文件的新用户从最小配置开始。

## 兼容约束

已核对 Codex++ v2.6.7 和 Codex c0cc9fc820。原始 Codex 源码的 actor authorization 分支允许通过 Provider 配置启用原生图片工具，不依赖本地代理补丁；仍受图片功能开关、缓存套餐、Provider 能力和聊天模型图片输入能力等条件限制。该启用方式依赖具体客户端实现，不能保证未验证的版本可用。

当前内置工具复用聊天 Provider 的地址和认证，固定请求模型 gpt-image-2；生成和编辑图片均使用 JSON，响应要求 created 与 data[].b64_json。公司现有服务需接受这些请求，并按需映射到实际图片模型、转换改图格式与图片结果。actor 占位头不授予服务端权限，服务端须接受或忽略该头，并验证真实 API Key。

依据：Codex [能力判定](../../../codex/codex-rs/model-provider-info/src/lib.rs)、[工具注册](../../../codex/codex-rs/core/src/tools/spec_plan.rs)、[图片工具](../../../codex/codex-rs/ext/image-generation/src/tool.rs)、[图片接口](../../../codex/codex-rs/codex-api/src/endpoint/images.rs)，以及 Codex++ [配置生成](../../../CodexPlusPlus/crates/codex-plus-core/src/relay_config.rs)、[图片适配](../../../CodexPlusPlus/crates/codex-plus-core/src/gateway/images.rs)。

## 验收边界

已实现配置器，并在 Apple Silicon Mac 完成配置保存与切换、模型获取与展示选择及文件保留验证。本机安装版 Codex CLI 0.169.0-alpha.11.1 已通过直连模拟上游的原生生成、改图和图片落盘验证。

尚未完成 Windows 真机验证、客户端重启实测或公司真实图片接口联调。上线前仍需在目标平台确认客户端重启后的配置生效，以及直连公司的真实生成和改图。具体已执行检查见 README 的验证状态；打包成功不代表真实接口已通过。
