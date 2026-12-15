# 登录态、持续模式与公司生图核对

核对日期：2026-12-15（America/Los_Angeles）。以下记录 Relay 1.0.11 发布前的源码调查与本地验证；核对期间未替换安装中的客户端。

## 结论与实现

已修复公司模式的模型能力目录，可在 Relay 中选择持续模式，不要求官方登录。不要为了持续模式强制保留 Free 登录：持续模式的执行不要求官方登录，而缓存的 Free 身份会屏蔽内置生图工具。

“保留登录态”仍用于确实依赖官方身份的功能，默认关闭。若必须同时保留 Free 身份和公司生图，需要单独评估客户端对官方账号权限与公司 Provider 能力的区分；单改 Relay 的认证开关不能解决。

## 代码和验证版本

- `codex/` 从 `c0cc9fc820` 快进到核对时官方 `openai/codex` 主分支 `cb44e038f3`，更新 1785 个提交。原 `origin` 是未同步的个人 fork，本次未改其地址、未推送。
- 原有 3 处本地图片 hook 改动保留。上游图片扩展重构后，将原有判断移到新的工具注册位置；原始改动另保存在 stash `d212e44ad0f122926a1bec24462eb28e3c00e7de`，名称 `pre-official-source-update-2026-12-15`。
- 实际执行验证使用安装版桌面客户端 `26.1209.41427` 自带的 `codex-cli 0.177.4`；同时核对官方源码标签 `rust-v0.177.4` 和当前主分支。未把新源码编译成客户端。

## 持续模式缺失的两个独立条件

### Relay 的能力缺口已修复

当前主分支及 `rust-v0.177.4` 的官方模型目录均为 `gpt-6.3-astra` 声明 `persistent`，且 `supported_in_api = true`。

已修复：

1. [parse_models](../src-tauri/src/models.rs) 接受字符串及对象形式的 `persistent`；`parse_catalog` 共用解析器，导入后不再丢档位。
2. [随包模型表](../src-tauri/assets/model-capabilities.json) 按 `cb44e038f3` 精确补入 `gpt-6.3-astra`：七档、默认 `low`、272000 / 872000 tokens 窗口，以及多代理与工具模式字段。其他型号没有刷新。
3. 旧六档只在当前接口未声明、保存记录符合旧兜底格式且目录未修改时迁移。旧版没有来源记录，完全相同的历史接口声明也符合迁移条件；当前明确声明和其他历史列表仍优先。复验先保存升级状态，应用后清除，避免“复验后未应用就关闭”被旧目录降回六档。
4. 主模型和子代理复用已有强度选项，显示“持续模式（persistent）”；保留登录态默认关闭，提示已有 Free 缓存仍会限制生图。

6.3 Astra 的明确空列表沿用原有补全契约，其他模型的明确空列表继续保留。用户已选择的强度不因默认档位更新而改变；改动只在应用配置时写入 Codex 目录。

### 桌面入口还取决于功能开关

安装包 `webview.asar` 中的 `SN7i` 模块只有在可用档位包含 `persistent` 时才生成持续模式入口；其本地 Codex 模型分支还依赖功能开关 `3693343337`。

执行原打包选择器、替换其输入后的结果：

| 身份输入 | 桌面模型分支开关 | 目录包含 persistent | 持续模式入口 |
| --- | --- | --- | --- |
| API Key | 关闭 | 是 | 无 |
| API Key | 开启 | 否 | 无 |
| API Key | 开启 | 是 | 有 |

未改写安装包或功能开关，也未读取当前桌面会话的实际开关值；真实界面仍需在目录修复后确认。

## 实际客户端的隔离协议验证

每个场景使用独立临时 `HOME`、`CODEX_HOME`、合成 Key/账号数据和回环 mock 服务，账号存储强制为 `file`。未使用真实账号、设置或公司接口。测试进程已退出，临时目录已清理。

通过真实 `app-server` 的 `account/read`、`model/list`、`thread/start`、`turn/start`，检查模型列表及发出的 `/v1/responses` 请求：

| 缓存身份 | preserveLogin | account/read 身份 | 持续模式请求 | image_gen 工具 |
| --- | --- | --- | --- | --- |
| 无登录文件 | 关闭 | 无 | 已发出 | 有 |
| Free（合成） | 关闭 | 无 | 已发出 | 无 |
| Free（合成） | 开启 | ChatGPT | 已发出 | 无 |
| Plus（合成） | 开启 | ChatGPT | 已发出 | 有 |

所有捕获的模型请求均使用显式公司 Bearer Key，并发送到公司 Provider 的模拟地址；合成登录文件保持不变。无登录场景收到 mock 完成事件，`turnStatus = completed`。

本地选择 `persistent` 时，实际请求的 `reasoning.effort` 是 `disabled`，与[官方归一化逻辑](https://github.com/openai/codex/blob/cb44e038f36b16ccc2141c81b10e7dd42917e0da/codex-rs/protocol/src/openai_models/reasoning_effort.rs)一致。公司服务须支持这一请求值及其语义；仅改成 `high` 或 `ultra` 不能视为持续模式。

图片项验证到工具暴露或过滤，没有实际生成图片，也没有验证公司图片服务。

### 关闭开关不等于清除 Free 身份影响

[image_generation_available](https://github.com/openai/codex/blob/cb44e038f36b16ccc2141c81b10e7dd42917e0da/codex-rs/core/src/tools/spec_plan.rs) 先检查认证管理器缓存的套餐并过滤 Free，再判断 Provider。`requires_openai_auth = false` 可以使账户读取不报告官方身份，但不会清除缓存凭据，因此不会解除图片过滤。

这修正了“关闭保留登录态就能恢复生图”的推断。Relay 不读写登录文件的契约继续保持，不通过删除登录文件规避问题。原有本地图片 hook 仅针对显式回环代理，不适用于当前直连公司 API 的配置。

## 官方功能需要分别判断

安装版访问选择器对云端、语音入口检查官方认证；[官方 Apps 功能开关](https://github.com/openai/codex/blob/cb44e038f36b16ccc2141c81b10e7dd42917e0da/codex-rs/features/src/lib.rs)也要求 ChatGPT 认证。保留身份不等于获得所有套餐、组织权限或服务端能力，一个本地开关不能保证全部功能可用。

## 修复后的真实配置验证

用新构建的 Relay 在临时目录连接回环模拟接口，接口只返回 6.3 Astra 的 ID。通过真实桌面控件选中模型、选择持续模式、确认“保留登录态”未勾选并点击应用；实际界面显示正确的窗口、七档、登录提示和成功状态。最终构建另以旧六档设置启动，复验后不应用就退出，再次打开仍可选持续模式，原先选择的 ultra 保留；应用后旧目录替换为七档，待应用标记清除。

随后用 Relay 实际生成的 TOML 和模型目录启动安装版 `app-server`，未手工替换目录或在请求中覆盖思考强度：

| 检查 | 结果 |
| --- | --- |
| `account/read` | `account = null`、`requiresOpenaiAuth = false` |
| `model/list` | 包含完整七档及 `persistent` |
| `thread/start` | 从生成配置读出 `reasoningEffort = persistent` |
| `POST /v1/responses` | 发往隔离公司地址，使用合成公司 Bearer，`reasoning.effort = disabled` |
| 图片工具 | 请求工具定义中存在 `image_gen` |
| 完成事件 | `turnStatus = completed`，模拟回复 OK |
| 登录文件 | 未创建 `auth.json` |

该验证覆盖 Relay 选择、真实落盘、客户端加载和请求发出的链路。已有 Free/Plus 合成身份对照结果见上表；没有调用公司真实对话或图片服务。

## 发布前本地检查与待验证项

通过的检查：

- `cargo test --manifest-path src-tauri/Cargo.toml --locked`：57 项通过，覆盖解析、旧目录、重复复验未应用、应用后的手工改动、保存重开、非法选择、认证开关与原有配置行为。
- `npm run test:ui`：24 项通过，覆盖持续模式标签、主/子代理预览和应用参数、重开与切换模型，以及登录开关行为。
- `npm run check`、`npm run check:version`、`cargo fmt --manifest-path src-tauri/Cargo.toml --check`、`git diff --check` 通过。
- `npm run build -- --config '{"bundle":{"createUpdaterArtifacts":false}}' --bundles app,dmg`：macOS Apple Silicon 本地应用和 DMG 构建通过，未公证；发布产物由 CI 另行构建。
- 官方参考源码快进更新及原有三处修改恢复；`git diff --check` 和三文件 `rustfmt +1.99.1 --check --edition 2024` 通过。新 Codex 源码未全量编译或安装。
- 实际 Relay 界面及安装版 `app-server` 的生成配置验证通过。

公司真实接口对 `disabled` 的支持与实际生图尚未联调。桌面独立持续模式入口仍受功能开关控制，本轮不改客户端开关。已有 Free 登录的生图过滤仍在客户端生效；若要同时保留 Free 身份与公司生图，需要另行确定客户端修改范围，不能靠关闭 Relay 开关解决。本地阶段未构建或实机验证 Windows 安装包；双平台构建由发布 CI 执行。
