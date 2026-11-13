# Pty-Codex-Relay

轻量 Codex 配置器，面向 Windows x64 与 Apple Silicon Mac。先验证 Key，再选择官方/公司配置、勾选模型、应用或重启客户端。

公司默认地址为 `http://192.168.6.97:8881/v1`。请求由 Codex 直接发送到公司现有服务；本工具不启动路由、网关或中转服务。

## 使用

1. 首次打开填写 API Key，点击“验证并进入”。通过公司模型接口验证后才保存 Key；以后每次打开自动复验，失败时停留在入口。修改 Key 也需要重新验证，不能跳过。
2. 在配置下拉框选择公司或官方。新用户默认公司，现有 `model_provider = "custom"` 识别为公司；现有官方配置保持官方。
3. 公司模式直接勾选展示模型并点击“应用”。保留仍被勾选的原默认模型，否则自动使用第一个已选模型；官方模式隐藏模型列表，已是官方时不改文件。
4. 等待 Codex 当前任务结束，再点击重启。官方模式仍需要用户在 Codex 中完成官方登录。公司服务不可用或 Key 未通过验证时，两种模式都无法进入，这是当前入口规则。

图片能力优先取公司接口的明确声明，其次保留已有配置，最后使用随程序提供的已核对官方模型能力表，仅精确匹配模型 ID。未知模型不会猜测；公司使用同名但能力不同的模型时，必须返回真实 `input_modalities` 覆盖默认信息。旧目录损坏时会提示导入失败，但不阻塞有效 Key 进入或恢复官方。内置图片仍受 Codex 版本、功能开关、套餐与实际图片接口兼容性限制。

MCP 等设置直接保留在现有 `config.toml`，没有单独管理界面。新用户从最小配置开始。不读写 `auth.json`。

## 文件与恢复

默认读取 `~/.codex/config.toml`，支持启动环境中的 `CODEX_HOME`。只管理 `model_provider`、`model`、`model_catalog_json`、`features.image_generation` 和专属 Provider `codex_relay_company`。切回官方时恢复原有官方字段；没有官方快照时清除推理地址改写，使用官方默认值。其他 Provider、MCP、权限和 hooks 保留。

本工具数据位于系统用户应用数据目录，包含 `settings.json`、两份轮换的模型目录、首次配置备份 `original-config.toml` 和最近一次应用前备份 `previous-config.toml`。主界面“当前配置”文字的悬浮提示显示实际路径。

API Key 按 Codex 支持的 `experimental_bearer_token` 格式保存，在配置、工具设置及备份中为明文。macOS 的工具目录和文件权限分别为 0700、0600；Windows 使用当前用户应用数据目录的权限。不把这些文件上传或发给他人。日志和错误提示不输出 Key。

需要回滚时，先退出 Codex，将备份复制回显示的配置路径，然后重新打开 Codex。恢复整个备份会同时恢复备份时的其他设置；正常切换按钮只恢复本工具管理的字段。

仅管理基础 `config.toml`；启动参数、其他 profile 或环境变量可能覆盖它。客户端升级后需要重新验证内置图片能力。模型目录只记录接口声明的上下文窗口，不猜测未知模型窗口；全局已有窗口设置仍按 Codex 自身规则生效。

## 构建

构建机需要 Node.js 22+、rustup，以及 Tauri 所需的平台工具链。`rust-toolchain.toml` 固定 Rust 1.99.1，与本地验证和 CI 一致。用户安装成品时不需要 Node、Rust 或 Python。

```sh
npm ci --ignore-scripts
npm run check
npm run check:version
cargo fmt --manifest-path src-tauri/Cargo.toml --check
npm run dev
npm run build -- --bundles app,dmg
```

Windows 在 Windows 构建机运行 `npm run build -- --bundles nsis`。两平台构建流程见 `.github/workflows/build.yml`；推送 main、提交 PR 或手动运行时构建两平台安装包。推送 `v1.0.0` 等版本标签后，校验源码版本与标签一致，两平台全部成功才发布 GitHub Release，并附上 SHA-256 校验文件。

macOS 包位于 `src-tauri/target/release/bundle/`。当前为本地开发签名；正式外部分发仍需 Apple Developer 签名、公证及 Windows 代码签名配置。

隔离验证可设置 `CODEX_HOME` 和 `CODEX_RELAY_DATA_DIR` 为两个绝对路径，不会改到真实配置。

公司接口要求见 [server-contract.md](docs/server-contract.md)。

## 验证状态

2026-11-14 的 0.1.1 新增 Key 验证入口、每次启动自动复验、修改后重新锁定和下拉配置页。8 项临时检查通过：首次配置、custom 识别与图片能力继承、官方原样保留及往返恢复、失效模型清理、错误输入不覆盖、首次选择官方、旧目录损坏恢复、官方已知图片能力及接口声明优先。

6 组页面脚本隔离检查通过，覆盖首次入口、启动自动复验、修改 Key 后锁定/验证失败/验证成功、官方隐藏模型、启动验证失败及再次启动复验。Mac 桌面实测空 Key、错误 Key 被拒绝，以及公司正式 Key 验证保存、custom 识别、模型继承、修改 Key 重新锁定、官方模式显示、重开后自动验证并进入。公司返回 12 个条目，过滤图片专用模型后显示 7 个可选条目，保留已有 5 个选择。

2026-11-13 已在 Apple Silicon Mac 验证配置保存、模型获取与选择、公司/官方切换及实际文件写入；10 项临时配置检查通过，覆盖 MCP 保留、无效输入、目录轮换、权限和官方恢复。另以用户提供的 Key 只读验证公司正式接口：`/models` 和 `/v1/models` 均返回 HTTP 200、12 个模型；真实响应解析检查通过，过滤图片专用模型后显示 7 个可选条目。接口未声明图片输入能力，仍需用户按实际能力确认。临时测试不随源码保留。

已用本机 ChatGPT 26.1111.21308 内置的 Codex CLI 0.169.0-alpha.11.1，直连临时模拟上游，验证原生图片工具注册、生成与改图 JSON 请求、两张图片落盘及关闭开关后隐藏工具；未启用图片补丁或本地网关。该结果不代表公司真实图片接口已通过。

Windows 已提供构建配置和平台实现，尚未在 Windows 真机构建或验证。客户端重启未在当前聊天运行期间触发；公司真实对话、生图和改图需使用有效 Key 联调。
