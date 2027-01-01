use crate::{
    models::{self, Model},
    operation::Progress,
    restart::Client,
    sessions,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use toml_edit::{value, DocumentMut, Item, Table, TableLike};

pub const PROVIDER: &str = "custom";
pub const LEGACY_PROVIDER: &str = "codex_relay_company";
/// 新用户的根工具输出预算，模型目录截断仍独立设置。
const DEFAULT_TOOL_OUTPUT_TOKEN_LIMIT: u32 = 20_000;
/// 公司配置中每个会话默认允许的并发子代理数。
const DEFAULT_MAX_THREADS: u32 = 3;
const CONNECTION_FIELDS: &[&str] = &[
    "model_provider",
    "model",
    "model_catalog_json",
    "openai_base_url",
    "model_context_window",
    "model_auto_compact_token_limit",
    "model_auto_compact_token_limit_scope",
    "model_reasoning_effort",
    "service_tier",
    "tool_output_token_limit",
];
const AGENT_FIELDS: &[&str] = &[
    "default_subagent_model",
    "default_subagent_reasoning_effort",
    "max_concurrent_threads_per_session",
    "max_threads",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Advanced {
    /// 子代理默认模型，空值跟随主模型。
    pub subagent_model: Option<String>,
    /// 子代理推理等级，空值使用客户端默认值。
    pub subagent_reasoning: Option<String>,
    /// 单会话子代理并发上限，未设置或清空时采用公司的默认并发数。
    pub max_threads: Option<u32>,
    /// 自动审批使用的模型，空值使用主模型；不改变审批权限。
    pub auto_review_model: Option<String>,
    /// 模型目录截断 tokens 上限，空值采用对应官方模型默认值，通常为一万。
    pub model_truncation_token_limit: Option<u32>,
    /// config.toml 的独立工具输出预算，新用户默认两万；空值移除根覆盖项。
    pub tool_output_token_limit: Option<u32>,
    /// 主模型额外速度，留空使用标准速度，切回官方时恢复原值。
    pub service_tier: Option<String>,
    /// 公司服务是否支持 Responses WebSocket 传输，缺省开启。
    pub supports_websockets: bool,
    /// 非预设模型的手动压缩偏好；选中官方 GPT 时整个公司服务固定使用 V2。
    pub remote_compaction: bool,
    /// 公司模式继续识别已有官方登录；默认关闭，不修改登录文件。
    pub preserve_login: bool,
}

impl Default for Advanced {
    // 新用户和缺少字段的旧设置共用默认值，显式保存的关闭选择不被覆盖。
    fn default() -> Self {
        Self {
            subagent_model: None,
            subagent_reasoning: None,
            max_threads: None,
            auto_review_model: None,
            model_truncation_token_limit: None,
            tool_output_token_limit: None,
            service_tier: None,
            supports_websockets: true,
            remote_compaction: false,
            preserve_login: false,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// 公司 API 基础地址。
    pub base_url: String,
    /// 公司 API 密钥，仅持久化到用户配置目录。
    pub api_key: String,
    /// 获取到的模型与展示选择。
    pub models: Vec<Model>,
    /// 应用配置时使用的默认模型。
    pub default_model: String,
    /// 主模型推理强度，空值沿用模型默认等级。
    #[serde(default)]
    pub default_reasoning: Option<String>,
    /// 公司配置独有的高级接入选项。
    #[serde(default)]
    pub advanced: Advanced,
}

impl Default for Settings {
    // 新用户地址由服务清单提供，不预填密钥或虚构模型。
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: String::new(),
            models: Vec::new(),
            default_model: String::new(),
            default_reasoning: None,
            advanced: Advanced {
                max_threads: Some(DEFAULT_MAX_THREADS),
                tool_output_token_limit: Some(DEFAULT_TOOL_OUTPUT_TOKEN_LIMIT),
                ..Advanced::default()
            },
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    /// 用户保存的公司接入设置。
    #[serde(default)]
    settings: Settings,
    /// 切离官方模式前的配置，用于按字段恢复原值。
    official_baseline: Option<String>,
}

/// 首页可选择的服务，文件中仅需维护名称和 API 基础地址。
#[derive(Clone, Serialize, Deserialize)]
pub struct Service {
    /// 下拉框显示名称，同一清单内唯一。
    pub name: String,
    /// HTTP(S) 基础地址，根路径自动补全 /v1。
    pub url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// 从可编辑配置文件读取的服务列表。
    pub services: Vec<Service>,
    /// 服务配置文件位置，便于维护名称和地址。
    pub services_path: String,
    /// 已保存的接入设置。
    pub settings: Settings,
    /// 从现有文件读取的实际配置归属。
    pub current: String,
    /// Codex 当前配置文件位置。
    pub config_path: String,
    /// 本工具备份目录位置。
    pub backup_path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    /// 应用后的真实配置与保存设置。
    pub view: View,
    /// 本次配置保存的结果说明。
    pub message: String,
}

#[derive(Serialize)]
pub struct Verification {
    /// 已通过接口验证的设置，恢复事务前可能仅保存在本次会话。
    pub settings: Settings,
    /// 连接是否已落盘；有未完成的事务时不能自动重启丢弃本次验证结果。
    pub persisted: bool,
    /// 模型目录导入失败或等待恢复事务时的非阻断提示。
    pub warning: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 将要写入的配置文件路径。
    pub config_path: String,
    /// 合并后仅供查看的脱敏配置。
    pub content: String,
    /// 本次操作是否会改变当前配置。
    pub changed: bool,
    /// 应用配置与会话处理的操作边界。
    pub sessions: String,
}

struct PreparedConfig {
    /// 本次合并前从磁盘读取的原文。
    original: Option<String>,
    /// 保留原有字段后生成的配置原文。
    content: String,
    /// 应用成功后使用的接入与恢复设置。
    saved: Saved,
    /// 公司模式需要写入的模型目录及其内容。
    catalog: Option<(PathBuf, Vec<u8>)>,
}

#[derive(Clone)]
pub struct Store {
    /// 本工具的用户数据目录。
    pub data_dir: PathBuf,
    /// Codex 配置文件路径。
    pub config_path: PathBuf,
    /// 会话所在目录，独立于可能通过符号链接保存的配置文件。
    pub codex_home: PathBuf,
}

// 创建仅当前用户可访问的工具目录。
fn private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|_| "无法创建配置目录")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|_| "无法保护配置目录权限")?;
    }
    Ok(())
}

// 在目标目录准备私有临时文件，供原子替换与禁止覆盖的登录备份共用。
pub(crate) fn private_temp(
    path: &Path,
    contents: &[u8],
) -> Result<tempfile::NamedTempFile, String> {
    let parent = path.parent().ok_or("配置路径没有父目录")?;
    fs::create_dir_all(parent).map_err(|_| "无法创建文件目录")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法创建临时配置文件")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| "无法保护配置文件权限")?;
    }
    file.write_all(contents)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| "配置写入失败，原文件未替换")?;
    Ok(file)
}

// 只在内容完整写入后原子替换目标文件。
pub fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), String> {
    private_temp(path, contents)?
        .persist(path)
        .map_err(|_| "无法替换配置文件，请检查权限或文件占用")?;
    Ok(())
}

// 区分文件缺失和读取失败，避免将损坏文件当作新配置覆盖。
pub(crate) fn read_optional(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("无法读取配置文件，请检查权限和文件编码".into()),
    }
}

// 解析现有 TOML；错误内容不进入界面或日志，以免暴露密钥。
fn parse(text: &str) -> Result<DocumentMut, String> {
    text.parse()
        .map_err(|_| "现有 config.toml 不是有效的 TOML，已停止修改".into())
}

// 隐藏预览中的凭证、环境变量、启动参数、请求头及 URL 认证信息。
fn redact_preview(item: &mut serde_json::Value) {
    match item {
        serde_json::Value::Object(table) => {
            for (key, child) in table {
                let name = key.to_ascii_lowercase();
                // 输出预算是公开数值，预览应保留它，凭证 token 仍按原规则隐藏。
                if name == "tool_output_token_limit" && child.is_number() {
                    continue;
                }
                if [
                    "key",
                    "token",
                    "secret",
                    "password",
                    "authorization",
                    "credential",
                    "headers",
                ]
                .iter()
                .any(|part| name.contains(part))
                    || matches!(name.as_str(), "env" | "args" | "notify" | "command")
                {
                    *child = serde_json::Value::String("[已隐藏]".into());
                } else {
                    redact_preview(child);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                redact_preview(child);
            }
        }
        serde_json::Value::String(text) => {
            if let Ok(mut url) = reqwest::Url::parse(text) {
                if matches!(url.scheme(), "http" | "https") {
                    let _ = url.set_username("");
                    let _ = url.set_password(None);
                    url.set_query(None);
                    url.set_fragment(None);
                    *text = url.to_string();
                }
            }
        }
        _ => {}
    }
}

// 识别已有 custom 公司配置、本工具配置和官方连接。
fn current(doc: &DocumentMut) -> &'static str {
    let provider = doc
        .get("model_provider")
        .and_then(Item::as_str)
        .unwrap_or("openai");
    if matches!(provider, PROVIDER | LEGACY_PROVIDER) {
        "company"
    } else if provider == "openai" && doc.get("openai_base_url").is_none() {
        "official"
    } else {
        "other"
    }
}

// 获取已有配置表或新建表，不覆盖同名非表值。
fn table<'a>(doc: &'a mut DocumentMut, key: &str) -> Result<&'a mut dyn TableLike, String> {
    doc.as_table_mut()
        .entry(key)
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or_else(|| format!("现有 {key} 不是配置表，已停止修改"))
}

// 按原有存在性恢复一个根字段。
fn restore_root(doc: &mut DocumentMut, baseline: &DocumentMut, key: &str) {
    if let Some(item) = baseline.get(key) {
        doc[key] = item.clone();
    } else {
        doc.remove(key);
    }
}

// 恢复本工具管理的嵌套字段，其他字段和注释保持原样。
fn restore_child(
    doc: &mut DocumentMut,
    baseline: &DocumentMut,
    parent: &str,
    key: &str,
) -> Result<(), String> {
    let old = baseline.get(parent).and_then(|item| item.get(key)).cloned();
    if old.is_some() || doc.get(parent).is_some() {
        let target = table(doc, parent)?;
        if let Some(item) = old {
            target.insert(key, item);
        } else {
            target.remove(key);
        }
        if target.is_empty() && baseline.get(parent).is_none() {
            doc.remove(parent);
        }
    }
    Ok(())
}

// 恢复 V2 并发覆盖项，不改变同表中的启用状态与其他设置。
fn restore_agent_limit(doc: &mut DocumentMut, baseline: &DocumentMut) -> Result<(), String> {
    let key = "max_concurrent_threads_per_session";
    let old = baseline
        .get("features")
        .and_then(|item| item.get("multi_agent_v2"))
        .and_then(|item| item.get(key))
        .cloned();
    let current = doc
        .get_mut("features")
        .and_then(|item| item.get_mut("multi_agent_v2"))
        .and_then(Item::as_table_like_mut);
    if let Some(target) = current {
        if let Some(value) = old {
            target.insert(key, value);
        } else {
            target.remove(key);
        }
    } else if let Some(value) = old {
        let target = table(doc, "features")?
            .entry("multi_agent_v2")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or("现有 multi_agent_v2 配置无法合并，已停止修改")?;
        target.insert(key, value);
    }
    Ok(())
}

// 校验保存字段并固定 GPT 官方能力，应用公司配置时再要求有效 Key 和至少一个模型。
fn validated(mut settings: Settings, applying: bool) -> Result<Settings, String> {
    settings.base_url = models::normalize_url(&settings.base_url)?;
    settings.api_key = settings.api_key.trim().to_string();
    if settings.api_key.chars().any(char::is_control) {
        return Err("API Key 不能包含换行或控制字符".into());
    }
    if settings.models.len() > 5000 {
        return Err("模型数量超过限制".into());
    }
    let mut ids = std::collections::BTreeSet::new();
    for model in &settings.models {
        if model.id.is_empty()
            || model.id.len() > 512
            || model.id.chars().any(char::is_control)
            || !ids.insert(&model.id)
        {
            return Err("模型列表包含无效或重复标识".into());
        }
    }
    models::apply_official_capabilities(&mut settings.models)?;
    // 旧版保存的 null、缺失字段和手动清空均使用同一默认值，不能覆盖已设的并发数。
    settings
        .advanced
        .max_threads
        .get_or_insert(DEFAULT_MAX_THREADS);
    if applying {
        if settings.api_key.is_empty() {
            return Err("请先填写 API Key".into());
        }
        let main = settings
            .models
            .iter()
            .find(|model| model.selected && model.id == settings.default_model)
            .ok_or("请先获取模型，并选择一个展示模型作为默认模型")?;
        if settings
            .default_reasoning
            .as_ref()
            .is_some_and(|level| !main.reasoning_levels.contains(level))
        {
            return Err("默认模型不支持该思考强度".into());
        }
        if settings
            .advanced
            .service_tier
            .as_ref()
            .is_some_and(|tier| !main.service_tiers.contains(tier))
        {
            return Err("默认模型不支持该响应速度".into());
        }
        for id in [
            &settings.advanced.subagent_model,
            &settings.advanced.auto_review_model,
        ]
        .into_iter()
        .flatten()
        {
            if !settings
                .models
                .iter()
                .any(|model| model.selected && &model.id == id)
            {
                return Err("高级选项中的模型必须在当前列表中勾选".into());
            }
        }
        if settings.advanced.model_truncation_token_limit == Some(0) {
            return Err("模型目录截断上限必须大于 0，留空使用官方默认值".into());
        }
        if settings.advanced.tool_output_token_limit == Some(0) {
            return Err("工具输出上限必须大于 0，留空移除根覆盖项".into());
        }
        if settings.advanced.max_threads == Some(0) {
            return Err("子代理并发上限必须大于 0，留空恢复默认值".into());
        }
        if let Some(level) = &settings.advanced.subagent_reasoning {
            let id = settings
                .advanced
                .subagent_model
                .as_ref()
                .unwrap_or(&settings.default_model);
            if !settings
                .models
                .iter()
                .any(|model| &model.id == id && model.reasoning_levels.contains(level))
            {
                return Err("所选子代理模型不支持该推理等级".into());
            }
        }
    }
    Ok(settings)
}

impl Store {
    // 浏览与迁移遵循同一数据库目录优先级，避免自定义目录下的会话丢失标题。
    pub(crate) fn sqlite_home(&self) -> Result<PathBuf, String> {
        let doc = parse(&read_optional(&self.config_path)?.unwrap_or_default())?;
        Ok(doc
            .get("sqlite_home")
            .and_then(Item::as_str)
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("CODEX_SQLITE_HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| self.codex_home.clone()))
    }

    // 判断本机登录文件能否代表当前账号，避免把钥匙串模式遗留的旧文件当成当前登录。
    pub(crate) fn file_login_profile(&self) -> Result<&'static str, String> {
        let original = read_optional(&self.config_path)?;
        let doc = parse(original.as_deref().unwrap_or_default())?;
        if doc
            .get("forced_login_method")
            .is_some_and(|item| item.as_str() != Some("chatgpt"))
        {
            return Err("当前登录策略不允许使用 ChatGPT 账号，请先检查 forced_login_method".into());
        }
        if doc
            .get("cli_auth_credentials_store")
            .is_some_and(|item| item.as_str() != Some("file"))
        {
            return Err(
                "当前不是文件登录模式，请在 Codex 管理账号（cli_auth_credentials_store）".into(),
            );
        }
        Ok(if original.is_some() {
            current(&doc)
        } else {
            "unconfigured"
        })
    }

    // 只向已应用官方配置的 Codex 恢复账号，不改写用户的登录策略。
    pub(crate) fn ensure_official_login(&self) -> Result<(), String> {
        if self.file_login_profile()? != "official" {
            return Err("请先应用官方配置，再导入 auth.json".into());
        }
        Ok(())
    }

    // 为读取或写入操作取得跨进程锁，防止多个实例互相覆盖。
    pub(crate) fn lock(&self) -> Result<fs::File, String> {
        private_dir(&self.data_dir)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.data_dir.join("settings.lock"))
            .map_err(|_| "无法打开配置锁")?;
        file.try_lock_exclusive()
            .map_err(|_| "另一实例正在操作配置，请稍后重试")?;
        Ok(file)
    }

    // 读取本工具设置，损坏的数据不自动重置。
    fn load(&self) -> Result<Saved, String> {
        match read_optional(&self.data_dir.join("settings.json"))? {
            Some(text) => {
                serde_json::from_str(&text).map_err(|_| "已保存的设置损坏，请保留文件并检查".into())
            }
            None => {
                let mut saved = Saved::default();
                saved.settings.base_url = self.services()?[0].url.clone();
                Ok(saved)
            }
        }
    }

    // 首次复制服务清单，一次性补齐深圳服务；后续保留用户删改，损坏时不覆盖。
    fn services(&self) -> Result<Vec<Service>, String> {
        let path = self.data_dir.join("services.json");
        let result = (|| {
            let text = match read_optional(&path)? {
                Some(text) => text,
                None => {
                    let defaults = include_str!("../assets/services.json");
                    atomic_write(&path, defaults.as_bytes())?;
                    defaults.into()
                }
            };
            let mut services: Vec<Service> =
                serde_json::from_str(&text).map_err(|_| "需要包含 name、url 的 JSON 数组")?;
            if services.is_empty() {
                return Err("至少需要一个服务".into());
            }
            let mut names = BTreeSet::new();
            let mut urls = BTreeSet::new();
            for service in &mut services {
                service.name = service.name.trim().to_string();
                if service.name.is_empty() || service.name.chars().any(char::is_control) {
                    return Err("服务名称不能为空或包含控制字符".into());
                }
                service.url = models::normalize_url(&service.url)?;
                if !names.insert(service.name.clone()) || !urls.insert(service.url.clone()) {
                    return Err("服务名称或地址重复".into());
                }
            }
            let migration = self.data_dir.join("services-shenzhen-v1.0.9.applied");
            if read_optional(&migration)?.is_none() {
                let defaults: Vec<Service> =
                    serde_json::from_str(include_str!("../assets/services.json"))
                        .map_err(|_| "随包服务清单格式错误")?;
                let mut addition = defaults
                    .into_iter()
                    .find(|service| service.name == "西柚深圳")
                    .ok_or("随包清单缺少西柚深圳服务")?;
                addition.url = models::normalize_url(&addition.url)?;
                // 名称或标准化地址冲突时保留用户已有项目，不能覆盖地址或产生重复条目。
                if !names.contains(&addition.name) && !urls.contains(&addition.url) {
                    // 原条目保留 JSON 原文，避免未知字段的大整数或小数在迁移时丢失精度。
                    let mut entries: Vec<Box<serde_json::value::RawValue>> =
                        serde_json::from_str(&text).map_err(|_| "无法合并服务配置")?;
                    entries.push(
                        serde_json::value::to_raw_value(&addition)
                            .map_err(|_| "无法生成新增服务")?,
                    );
                    if read_optional(&path)?.as_deref() != Some(text.as_str()) {
                        return Err("服务清单在升级期间发生变化，请重新打开软件".into());
                    }
                    atomic_write(
                        &path,
                        &serde_json::to_vec_pretty(&entries).map_err(|_| "无法生成服务清单")?,
                    )?;
                    services.push(addition);
                }
                // 先保存清单再标记；标记失败时下次按名称/地址去重重试，不重复添加。
                // 完成标记后允许用户自行移除深圳项目，不在每次启动时强行恢复。
                atomic_write(&migration, b"1\n")?;
            }
            Ok(services)
        })();
        result.map_err(|error: String| format!("服务配置 {}：{error}", path.display()))
    }

    // 限制 Key 的目标为清单服务或已保存地址，兼容旧版自定义地址。
    pub fn connection_url(&self, requested: Option<&str>) -> Result<String, String> {
        let _lock = self.lock()?;
        let saved = self.load()?;
        self.resolve_service_url(
            requested.unwrap_or(&saved.settings.base_url),
            &saved.settings,
        )
    }

    // 验证目标时重新读取清单，防止界面或并发实例提交未知地址。
    fn resolve_service_url(&self, requested: &str, saved: &Settings) -> Result<String, String> {
        let url = models::normalize_url(requested)?;
        let services = self.services()?;
        if services.iter().any(|service| service.url == url)
            || models::normalize_url(&saved.base_url).ok().as_ref() == Some(&url)
        {
            Ok(url)
        } else {
            Err("所选服务不在 services.json 中，请更新配置并重新打开软件".into())
        }
    }

    // 保存本工具设置，不触碰 Codex 当前配置。
    fn persist(&self, saved: &Saved) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(saved).map_err(|_| "无法序列化设置")?;
        atomic_write(&self.data_dir.join("settings.json"), &bytes)
    }

    // 返回从磁盘读取的实际配置和保存值。
    pub fn view(&self) -> Result<View, String> {
        let _lock = self.lock()?;
        let saved = self.load()?;
        let original = read_optional(&self.config_path)?;
        let doc = parse(original.as_deref().unwrap_or_default())?;
        Ok(View {
            services: self.services()?,
            services_path: self.data_dir.join("services.json").to_string_lossy().into(),
            settings: saved.settings,
            current: if original.is_none() {
                "unconfigured"
            } else {
                current(&doc)
            }
            .into(),
            config_path: self.config_path.to_string_lossy().into(),
            backup_path: self.data_dir.to_string_lossy().into(),
        })
    }

    // 保存同一次验证的地址与 Key；只从同一服务合并模型选择和目录能力。
    pub fn accept_verified_key(
        &self,
        base_url: String,
        api_key: String,
        mut models: Vec<Model>,
    ) -> Result<Verification, String> {
        let _lock = self.lock()?;
        let mut saved = self.load()?;
        let base_url = self.resolve_service_url(&base_url, &saved.settings)?;
        // 同名模型在不同服务可能有不同能力，切换时不沿用原服务的模型和协议开关。
        let same_saved_service = models::normalize_url(&saved.settings.base_url)? == base_url;
        if !same_saved_service {
            saved.settings.models.clear();
            saved.settings.default_model.clear();
            saved.settings.default_reasoning = None;
            saved.settings.advanced.subagent_model = None;
            saved.settings.advanced.subagent_reasoning = None;
            saved.settings.advanced.auto_review_model = None;
            saved.settings.advanced.supports_websockets = Advanced::default().supports_websockets;
            saved.settings.advanced.remote_compaction = false;
            saved.settings.advanced.service_tier = None;
        }
        saved.settings.base_url = base_url.clone();
        let doc = parse(&read_optional(&self.config_path)?.unwrap_or_default())?;
        let provider = doc.get("model_provider").and_then(Item::as_str);
        let same_service = provider
            .and_then(|id| {
                doc.get("model_providers")
                    .and_then(|providers| providers.get(id))
            })
            .and_then(|provider| provider.get("base_url"))
            .and_then(Item::as_str)
            .map(|url| models::normalize_url(url).is_ok_and(|url| url == base_url))
            // 旧版目录可能缺少 Provider 地址；仅未切换服务时沿用既有导入行为。
            .unwrap_or(same_saved_service);
        let mut existing = Vec::new();
        let mut warning = None;
        if current(&doc) == "company" && same_service {
            if let Some(path) = doc.get("model_catalog_json").and_then(Item::as_str) {
                let path = self
                    .config_path
                    .parent()
                    .ok_or("配置路径没有父目录")?
                    .join(path);
                match read_optional(&path)
                    .and_then(|text| models::parse_catalog(&text.ok_or("原模型目录文件不存在")?))
                {
                    Ok(models) => existing = models,
                    Err(error) => {
                        warning = Some(format!(
                            "Key 已验证；{error}，未导入旧目录。可重新选择模型或切回官方。"
                        ))
                    }
                }
            }
        }
        let previous: BTreeMap<_, _> = saved
            .settings
            .models
            .iter()
            .map(|model| (model.id.as_str(), model))
            .collect();
        let existing: BTreeMap<_, _> = existing
            .iter()
            .map(|model| (model.id.as_str(), model))
            .collect();
        let current_model = doc.get("model").and_then(Item::as_str);
        let first_setup = saved.settings.models.is_empty();
        for model in &mut models {
            model.selected = previous
                .get(model.id.as_str())
                .is_some_and(|old| old.selected)
                || (first_setup
                    && current(&doc) == "company"
                    && same_service
                    && (existing.contains_key(model.id.as_str())
                        || current_model == Some(model.id.as_str())));
            // 先合并同一服务的展示名、工具等属性，随后统一固定官方 GPT 能力。
            if let Some(old) = existing.get(model.id.as_str()) {
                models::inherit_metadata(model, old);
            }
            if let Some(old) = previous.get(model.id.as_str()) {
                models::inherit_metadata(model, old);
            }
            // 只继承同一服务中用户明确保存的选择，旧目录的 text 不代表用户手动取消。
            model.image_input_override = previous
                .get(model.id.as_str())
                .and_then(|old| old.image_input_override);
        }
        // 首次接管或从旧版未设置状态升级时，按 Codex 优先级保留同一公司服务的手动上限。
        if current(&doc) == "company"
            && same_service
            && (first_setup || saved.settings.advanced.max_threads.is_none())
        {
            let key = "max_concurrent_threads_per_session";
            let agents = doc.get("agents");
            if let Some(item) = doc
                .get("features")
                .and_then(|features| features.get("multi_agent_v2"))
                .and_then(|v2| v2.get(key))
                .or_else(|| {
                    agents.and_then(|table| table.get(key).or_else(|| table.get("max_threads")))
                })
            {
                let limit = item
                    .as_integer()
                    .and_then(|limit| u32::try_from(limit).ok())
                    .filter(|limit| *limit > 0)
                    .ok_or("现有子代理并发上限必须是大于 0 的整数")?;
                saved.settings.advanced.max_threads = Some(limit);
            }
        }
        // 接管旧版尚未管理的手工预算，避免第一次使用新选项就覆盖用户已有值。
        if current(&doc) == "company"
            && (first_setup || saved.settings.advanced.tool_output_token_limit.is_none())
        {
            if let Some(item) = doc.get("tool_output_token_limit") {
                let limit = item
                    .as_integer()
                    .and_then(|limit| u32::try_from(limit).ok())
                    .filter(|limit| *limit > 0)
                    .ok_or("现有工具输出上限必须是大于 0 的整数")?;
                saved.settings.advanced.tool_output_token_limit = Some(limit);
            }
        }
        if first_setup && current(&doc) == "company" && same_service {
            saved.settings.default_model = current_model.unwrap_or_default().into();
            saved.settings.default_reasoning = doc
                .get("model_reasoning_effort")
                .and_then(Item::as_str)
                .map(str::to_string);
        }
        saved.settings.api_key = api_key;
        saved.settings.models = models;
        saved.settings = validated(saved.settings, false)?;
        // 先按官方档位校准再检查历史选择，避免接口只返回部分等级时误删 Ultra 等选择。
        let settings = &mut saved.settings;
        let main = settings
            .models
            .iter()
            .find(|model| model.selected && model.id == settings.default_model);
        if main.is_none() {
            settings.default_model = settings
                .models
                .iter()
                .find(|model| model.selected)
                .map(|model| model.id.clone())
                .unwrap_or_default();
            // 原默认模型下线时不自动把加速请求转给替补型号。
            settings.advanced.service_tier = None;
        }
        let main = settings
            .models
            .iter()
            .find(|model| model.id == settings.default_model);
        if settings
            .default_reasoning
            .as_ref()
            .is_some_and(|level| !main.is_some_and(|model| model.reasoning_levels.contains(level)))
        {
            settings.default_reasoning = None;
        }
        if settings
            .advanced
            .service_tier
            .as_ref()
            .is_some_and(|tier| !main.is_some_and(|model| model.service_tiers.contains(tier)))
        {
            settings.advanced.service_tier = None;
        }
        let pending_recovery = sessions::has_pending(&self.data_dir)?;
        if pending_recovery {
            let recovery =
                "检测到未完成的会话迁移。本次验证暂不写入设置，点击“处理会话”后先恢复上次操作。";
            warning = Some(
                warning.map_or_else(|| recovery.to_string(), |text| format!("{text} {recovery}")),
            );
        } else {
            self.persist(&saved)?;
        }
        Ok(Verification {
            settings: saved.settings,
            persisted: !pending_recovery,
            warning,
        })
    }

    // 基于最新配置生成合并结果，预览和应用共用且不在此处写文件。
    fn prepare(&self, profile: &str, settings: Settings) -> Result<PreparedConfig, String> {
        if !matches!(profile, "company" | "official") {
            return Err("未知配置类型".into());
        }
        let original = read_optional(&self.config_path)?;
        let mut doc = parse(original.as_deref().unwrap_or_default())?;
        let mut saved = self.load()?;
        saved.settings = validated(settings, profile == "company")?;
        if profile == "official" && original.is_some() && current(&doc) == "official" {
            return Ok(PreparedConfig {
                original,
                content: doc.to_string(),
                saved,
                catalog: None,
            });
        }
        let mut catalog = None;
        if current(&doc) == "official" {
            saved.official_baseline = Some(doc.to_string());
        }
        if profile == "company" {
            // Codex 会按强制 API 登录策略注销已有官方账号，不能在保留登录时继续沿用。
            if saved.settings.advanced.preserve_login
                && doc.get("forced_login_method").and_then(Item::as_str) == Some("api")
            {
                return Err("当前配置强制 API Key 登录，无法保留官方登录态。请先移除 forced_login_method = \"api\" 并在 Codex 完成官方登录，再开启此选项".into());
            }
            for key in [
                "openai_base_url",
                "model_context_window",
                "model_auto_compact_token_limit",
                "model_auto_compact_token_limit_scope",
                "model_reasoning_effort",
                "service_tier",
                "tool_output_token_limit",
                "profile",
            ] {
                doc.remove(key);
            }
            let agents = table(&mut doc, "agents")?;
            for key in AGENT_FIELDS {
                agents.remove(key);
            }
            if let Some(model) = &saved.settings.advanced.subagent_model {
                agents.insert("default_subagent_model", value(model));
            }
            if let Some(level) = &saved.settings.advanced.subagent_reasoning {
                agents.insert("default_subagent_reasoning_effort", value(level));
            }
            if let Some(limit) = saved.settings.advanced.max_threads {
                agents.insert(
                    "max_concurrent_threads_per_session",
                    value(i64::from(limit)),
                );
            }
            if agents.is_empty() {
                doc.remove("agents");
            }
            if let Some(v2) = doc
                .get_mut("features")
                .and_then(|item| item.get_mut("multi_agent_v2"))
                .and_then(Item::as_table_like_mut)
            {
                v2.remove("max_concurrent_threads_per_session");
            }
            let legacy_provider = doc
                .get("model_providers")
                .and_then(|item| item.get(LEGACY_PROVIDER))
                .cloned();
            let catalog_a = self.data_dir.join("models-a.json");
            let catalog_b = self.data_dir.join("models-b.json");
            let catalog_path =
                if doc.get("model_catalog_json").and_then(Item::as_str) == catalog_a.to_str() {
                    catalog_b
                } else {
                    catalog_a
                };
            let catalog_bytes = serde_json::to_vec_pretty(&models::catalog(
                &saved.settings.models,
                saved.settings.advanced.auto_review_model.as_deref(),
                saved.settings.advanced.model_truncation_token_limit,
            ))
            .map_err(|_| "无法创建模型目录")?;
            catalog = Some((catalog_path.clone(), catalog_bytes));
            doc["model_provider"] = value(PROVIDER);
            doc["model"] = value(&saved.settings.default_model);
            if let Some(level) = &saved.settings.default_reasoning {
                doc["model_reasoning_effort"] = value(level);
            }
            if let Some(tier) = &saved.settings.advanced.service_tier {
                doc["service_tier"] = value(tier);
            }
            if let Some(limit) = saved.settings.advanced.tool_output_token_limit {
                doc["tool_output_token_limit"] = value(i64::from(limit));
            }
            doc["model_catalog_json"] = value(catalog_path.to_string_lossy().to_string());
            table(&mut doc, "features")?.insert("image_generation", value(true));
            let provider = table(&mut doc, "model_providers")?
                .entry(PROVIDER)
                .or_insert(legacy_provider.unwrap_or(Item::Table(Table::new())))
                .as_table_like_mut()
                .ok_or("专属 Provider 不是配置表，已停止修改")?;
            let same_target = provider
                .get("base_url")
                .and_then(Item::as_str)
                .and_then(|url| models::normalize_url(url).ok())
                .is_some_and(|url| url == saved.settings.base_url);
            // 自定义 Header 与查询参数可能包含凭证；目标不同或不明时不能带到新服务。
            if !same_target {
                provider.remove("http_headers");
                provider.remove("query_params");
            }
            provider.insert("name", value("custom"));
            for key in [
                "env_key",
                "env_key_instructions",
                "auth",
                "aws",
                "gateway_oauth",
                "env_http_headers",
            ] {
                provider.remove(key);
            }
            provider.insert("base_url", value(&saved.settings.base_url));
            provider.insert("wire_api", value("responses"));
            // WS 只声明当前 Provider 的传输能力，仍使用原 HTTP(S) 地址和 Responses 协议。
            provider.insert(
                "supports_websockets",
                value(saved.settings.advanced.supports_websockets),
            );
            // Provider 独立 Key 优先于官方登录；此标记仅让客户端继续识别已有账号。
            // 不删除 auth.json，关闭时恢复原有公司模式，避免丢失用户登录凭据。
            provider.insert(
                "requires_openai_auth",
                value(saved.settings.advanced.preserve_login),
            );
            provider.insert("experimental_bearer_token", value(&saved.settings.api_key));
            let capabilities = provider
                .entry("capabilities")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or("专属 Provider 能力不是配置表，已停止修改")?;
            // 压缩协议属于 Provider 而非单个模型，不覆盖用户对其他模型保存的手动偏好。
            let fixed_v2 = saved.settings.models.iter().any(|model| {
                model.selected && model.official_metadata && model.id.starts_with("gpt-")
            });
            capabilities.insert(
                "remote_compaction",
                value(if fixed_v2 || saved.settings.advanced.remote_compaction {
                    "v2"
                } else {
                    "unsupported"
                }),
            );
            let headers = provider
                .entry("http_headers")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or("专属 Provider 请求头不是配置表，已停止修改")?;
            let credentials: Vec<_> = headers
                .iter()
                .filter(|(key, _)| {
                    matches!(
                        key.to_ascii_lowercase().as_str(),
                        "authorization" | "proxy-authorization" | "x-api-key" | "api-key"
                    )
                })
                .map(|(key, _)| key.to_string())
                .collect();
            for key in credentials {
                headers.remove(&key);
            }
            headers.insert(
                "x-openai-actor-authorization",
                value("codex-relay-image-generation"),
            );
        } else {
            let baseline = parse(saved.official_baseline.as_deref().unwrap_or_default())?;
            for key in CONNECTION_FIELDS {
                restore_root(&mut doc, &baseline, key);
            }
            for key in AGENT_FIELDS {
                restore_child(&mut doc, &baseline, "agents", key)?;
            }
            restore_agent_limit(&mut doc, &baseline)?;
            if saved.official_baseline.is_some() {
                restore_child(&mut doc, &baseline, "model_providers", PROVIDER)?;
            }
            if current(&parse(original.as_deref().unwrap_or_default())?) == "company" {
                restore_child(&mut doc, &baseline, "features", "image_generation")?;
            }
        }
        Ok(PreparedConfig {
            original,
            content: doc.to_string(),
            saved,
            catalog,
        })
    }

    // 返回最新合并结果的脱敏预览，不保存配置、设置、目录或备份。
    pub fn preview(&self, profile: &str, settings: Settings) -> Result<Preview, String> {
        let _lock = self.lock()?;
        let prepared = self.prepare(profile, settings)?;
        let mut doc: serde_json::Value =
            toml_edit::de::from_str(&prepared.content).map_err(|_| "无法生成配置预览")?;
        redact_preview(&mut doc);
        Ok(Preview {
            config_path: self.config_path.to_string_lossy().into(),
            content: toml_edit::ser::to_string_pretty(&doc).map_err(|_| "无法生成脱敏预览")?,
            changed: prepared.original.as_deref() != Some(prepared.content.as_str()),
            sessions: "应用只保存配置；不会关闭或重启 Codex，也不会修改会话。需要切换历史归属时，请单独使用“处理会话”。".into(),
        })
    }

    // 仅重启客户端，既不应用配置也不迁移会话。
    pub fn restart_only(&self, progress: &mut Progress) -> Result<String, String> {
        progress.step(0, "检查客户端和未完成的操作");
        let _lock = self.lock()?;
        if sessions::has_pending(&self.data_dir)? {
            return Err("存在未完成的文件或会话变更，请先点击“处理会话”恢复，再重启 Codex".into());
        }
        let client = Client::discover()?;
        progress.step(1, "关闭 Codex 并确认所属进程退出");
        let stopped = client.stop()?;
        if !stopped {
            progress.skip(1, "Codex 未运行，无需关闭");
        }
        progress.step(2, "从原路径打开 Codex 并确认运行状态");
        client.start()?;
        Ok(if stopped {
            "Codex 已重新打开；配置和会话未修改"
        } else {
            "Codex 已打开；配置和会话未修改"
        }
        .into())
    }

    // 只保存配置文件，使用独立文件事务，不关闭客户端或扫描历史。
    pub fn apply_only(
        &self,
        profile: &str,
        settings: Settings,
        progress: &mut Progress,
    ) -> Result<ApplyResult, String> {
        progress.step(0, "重新读取最新配置并验证模型选择");
        let backup = {
            let _lock = self.lock()?;
            if sessions::has_pending(&self.data_dir)? {
                return Err(
                    "存在未完成的文件或会话变更，请先点击“处理会话”恢复，再应用配置".into(),
                );
            }
            let prepared = self.prepare(profile, settings)?;
            progress.step(1, "备份原配置并准备模型目录和设置");
            let mut transaction = sessions::Migration::new(&self.data_dir)?;
            if let Some((path, bytes)) = &prepared.catalog {
                transaction.stage(path, bytes)?;
            }
            if let Some(text) = &prepared.original {
                let initial_backup = self.data_dir.join("original-config.toml");
                if !initial_backup.exists() {
                    transaction.stage(&initial_backup, text.as_bytes())?;
                }
                transaction.stage(&self.data_dir.join("previous-config.toml"), text.as_bytes())?;
            }
            transaction.stage(
                &self.data_dir.join("settings.json"),
                &serde_json::to_vec_pretty(&prepared.saved).map_err(|_| "无法保存设置")?,
            )?;
            if prepared.original.as_deref() != Some(prepared.content.as_str()) {
                transaction.stage(&self.config_path, prepared.content.as_bytes())?;
            }
            progress.step(2, "检查外部修改后提交配置；失败时恢复本次变更");
            if read_optional(&self.config_path)? != prepared.original {
                return Err("配置被其他程序修改，请重新应用".into());
            }
            transaction.commit()?.1
        };
        progress.step(3, "读取已保存的配置状态");
        Ok(ApplyResult {
            view: self
                .view()
                .map_err(|error| format!("配置已保存，但读取结果失败：{error}"))?,
            message: format!(
                "配置已应用，重启 Codex 后使用新配置。会话未修改。备份：{}",
                backup.display()
            ),
        })
    }

    // 客户端退出且持有工具和会话写锁后恢复事务，保留本次已验证的完整连接而非仅 Key。
    pub(crate) fn recover_verified_settings(
        &self,
        verified_settings: &Settings,
    ) -> Result<(), String> {
        sessions::recover(&self.data_dir)?;
        let mut saved = self.load()?;
        // 先恢复官方快照等事务状态，再成对保存地址、Key 和模型，防止新 Key 配上旧地址。
        saved.settings = verified_settings.clone();
        self.persist(&saved)
    }

    // 独立关闭客户端并切换历史归属，完成后保持关闭，不应用模型设置。
    pub fn migrate_only(
        &self,
        profile: &str,
        verified_settings: &Settings,
        progress: &mut Progress,
    ) -> Result<String, String> {
        progress.step(0, "检查会话目标归属与操作锁");
        let target = match profile {
            "company" => PROVIDER,
            "official" => "openai",
            _ => return Err("会话目标只能是公司配置或官方配置".into()),
        };
        let _lock = self.lock()?;
        let client = Client::discover()?;
        progress.step(1, "关闭 Codex 并确认所属进程退出；完成后不会自动打开");
        if !client.stop()? {
            progress.skip(1, "Codex 未运行，无需关闭；完成后保持关闭");
        }
        progress.step(2, "检查其他写入进程并取得会话写锁");
        Client::ensure_no_session_writers()?;
        let _writer_guard = sessions::lock_idle_home(&self.codex_home)?;
        if sessions::has_pending(&self.data_dir)? {
            progress.step(3, "按备份恢复上次未完成的变更");
            self.recover_verified_settings(verified_settings)?;
        } else {
            progress.skip(3, "没有未完成的变更，无需恢复");
        }
        progress.step(4, "读取活动和归档历史，备份文件并校验索引");
        let sqlite_home = self.sqlite_home()?;
        if !sqlite_home.is_absolute() {
            return Err("sqlite_home 必须使用绝对路径才能迁移会话，客户端保持关闭".into());
        }
        let migration =
            sessions::Migration::prepare(&self.data_dir, &self.codex_home, &sqlite_home, target)?;
        progress.step(
            5,
            &format!(
                "提交 {} 个会话文件及对应索引；失败时恢复本次变更",
                migration.session_count
            ),
        );
        let (count, backup) = migration.commit()?;
        Ok(format!(
            "已将 {count} 个会话文件处理为{}。Codex 保持关闭，可点击“重启 Codex”打开。备份：{}",
            if profile == "company" {
                "公司会话"
            } else {
                "官方会话"
            },
            backup.display()
        ))
    }
}
