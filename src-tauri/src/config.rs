use crate::{
    models::{self, Model},
    restart::Client,
    sessions,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use toml_edit::{value, DocumentMut, Item, Table, TableLike};

pub const PROVIDER: &str = "codex_relay_company";
const CONNECTION_FIELDS: &[&str] = &[
    "model_provider",
    "model",
    "model_catalog_json",
    "openai_base_url",
    "model_context_window",
    "model_auto_compact_token_limit",
    "model_auto_compact_token_limit_scope",
    "model_reasoning_effort",
];
const AGENT_FIELDS: &[&str] = &[
    "default_subagent_model",
    "default_subagent_reasoning_effort",
    "max_concurrent_threads_per_session",
    "max_threads",
];

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Advanced {
    /// 子代理默认模型，空值跟随主模型。
    pub subagent_model: Option<String>,
    /// 子代理推理等级，空值使用客户端默认值。
    pub subagent_reasoning: Option<String>,
    /// 单会话子代理并发上限，空值使用客户端默认值。
    pub max_threads: Option<u32>,
    /// 自动审批使用的模型，空值使用主模型；不改变审批权限。
    pub auto_review_model: Option<String>,
    /// 公司服务支持 Responses V2 压缩时才启用。
    pub remote_compaction: bool,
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
    /// 主模型推理强度，空值沿用官方模型默认等级。
    #[serde(default)]
    pub default_reasoning: Option<String>,
    /// 默认折叠的高级接入选项。
    #[serde(default)]
    pub advanced: Advanced,
}

impl Default for Settings {
    // 为新用户提供公司默认地址，不预填密钥或虚构模型。
    fn default() -> Self {
        Self {
            base_url: "http://192.168.6.97:8881/v1".into(),
            api_key: String::new(),
            models: Vec::new(),
            default_model: String::new(),
            default_reasoning: None,
            advanced: Advanced::default(),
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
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
    /// 会话迁移及客户端启动结果。
    pub message: String,
}

#[derive(Serialize)]
pub struct Verification {
    /// 已通过接口验证并保存的设置。
    pub settings: Settings,
    /// 原模型目录导入失败时的非阻断提示。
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
    /// 将要执行的会话迁移方向。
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

// 用同目录临时文件原子替换，写入前限制文件权限。
pub fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), String> {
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
    file.persist(path)
        .map_err(|_| "无法替换配置文件，请检查权限或文件占用")?;
    Ok(())
}

// 区分文件缺失和读取失败，避免将损坏文件当作新配置覆盖。
fn read_optional(path: &Path) -> Result<Option<String>, String> {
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
    if provider == PROVIDER || provider == "custom" {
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

// 验证保存字段，应用公司配置时再要求有效 Key 和至少一个模型。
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
    if applying {
        if settings.api_key.is_empty() {
            return Err("请先填写 API Key".into());
        }
        if !settings
            .models
            .iter()
            .any(|model| model.selected && model.id == settings.default_model)
        {
            return Err("请先获取模型，并选择一个展示模型作为默认模型".into());
        }
        if let Some(level) = &settings.default_reasoning {
            if !settings.models.iter().any(|model| {
                model.id == settings.default_model && model.reasoning_levels.contains(level)
            }) {
                return Err("默认模型的官方参数不支持该思考强度".into());
            }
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
        if settings.advanced.max_threads == Some(0) {
            return Err("子代理并发上限必须大于 0，留空使用 Codex 默认值".into());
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
                return Err("所选子代理模型的官方参数不支持该推理等级".into());
            }
        }
    }
    Ok(settings)
}

impl Store {
    // 为读取或写入操作取得跨进程锁，防止多个实例互相覆盖。
    fn lock(&self) -> Result<fs::File, String> {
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
            None => Ok(Saved::default()),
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

    // 保存已通过接口验证的 Key，合并模型选择与现有目录能力。
    pub fn accept_verified_key(
        &self,
        api_key: String,
        mut models: Vec<Model>,
    ) -> Result<Verification, String> {
        let _lock = self.lock()?;
        let mut saved = self.load()?;
        let doc = parse(&read_optional(&self.config_path)?.unwrap_or_default())?;
        let mut existing = Vec::new();
        let mut warning = None;
        if current(&doc) == "company" {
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
        let known = models::parse_models(include_bytes!("../assets/model-capabilities.json"))?;
        let known: BTreeMap<_, _> = known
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
                    && (existing.contains_key(model.id.as_str())
                        || current_model == Some(model.id.as_str())));
            if let Some(old) = previous.get(model.id.as_str()) {
                models::inherit_metadata(model, old);
            }
            if let Some(old) = existing.get(model.id.as_str()) {
                models::inherit_metadata(model, old);
            }
            if let Some(official) = known.get(model.id.as_str()) {
                models::inherit_metadata(model, official);
            }
            models::use_official_metadata(model, known.get(model.id.as_str()).copied());
        }
        if first_setup && current(&doc) == "company" {
            saved.settings.default_model = current_model.unwrap_or_default().into();
            saved.settings.default_reasoning = doc
                .get("model_reasoning_effort")
                .and_then(Item::as_str)
                .map(str::to_string);
        }
        if !models
            .iter()
            .any(|model| model.selected && model.id == saved.settings.default_model)
        {
            saved.settings.default_model = models
                .iter()
                .find(|model| model.selected)
                .map(|model| model.id.clone())
                .unwrap_or_default();
        }
        if !models.iter().any(|model| {
            model.id == saved.settings.default_model
                && saved
                    .settings
                    .default_reasoning
                    .as_ref()
                    .is_some_and(|level| model.reasoning_levels.contains(level))
        }) {
            saved.settings.default_reasoning = None;
        }
        saved.settings.api_key = api_key;
        saved.settings.models = models;
        saved.settings = validated(saved.settings, false)?;
        if sessions::has_pending(&self.data_dir)? {
            let recovery =
                "检测到未完成的会话迁移。本次验证暂不写入设置，点击应用后先恢复上次操作。";
            warning = Some(
                warning.map_or_else(|| recovery.to_string(), |text| format!("{text} {recovery}")),
            );
        } else {
            self.persist(&saved)?;
        }
        Ok(Verification {
            settings: saved.settings,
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
            for key in [
                "openai_base_url",
                "model_context_window",
                "model_auto_compact_token_limit",
                "model_auto_compact_token_limit_scope",
                "model_reasoning_effort",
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
            let provider = doc
                .get("model_providers")
                .and_then(|item| item.get(PROVIDER));
            if provider.is_some()
                && provider
                    .and_then(|item| item.get("name"))
                    .and_then(Item::as_str)
                    != Some("Codex Relay")
            {
                return Err("专属 Provider 名称已被其他配置占用，已停止修改".into());
            }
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
            ))
            .map_err(|_| "无法创建模型目录")?;
            catalog = Some((catalog_path.clone(), catalog_bytes));
            doc["model_provider"] = value(PROVIDER);
            doc["model"] = value(&saved.settings.default_model);
            if let Some(level) = &saved.settings.default_reasoning {
                doc["model_reasoning_effort"] = value(level);
            }
            doc["model_catalog_json"] = value(catalog_path.to_string_lossy().to_string());
            table(&mut doc, "features")?.insert("image_generation", value(true));
            let provider = table(&mut doc, "model_providers")?
                .entry(PROVIDER)
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or("专属 Provider 不是配置表，已停止修改")?;
            provider.insert("name", value("Codex Relay"));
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
            provider.insert("requires_openai_auth", value(false));
            provider.insert("experimental_bearer_token", value(&saved.settings.api_key));
            let capabilities = provider
                .entry("capabilities")
                .or_insert(Item::Table(Table::new()))
                .as_table_like_mut()
                .ok_or("专属 Provider 能力不是配置表，已停止修改")?;
            capabilities.insert(
                "remote_compaction",
                value(if saved.settings.advanced.remote_compaction {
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
            restore_child(&mut doc, &baseline, "model_providers", PROVIDER)?;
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
            sessions: if profile == "company" {
                "应用时关闭 Codex，将本机 openai / custom 历史切换为公司会话，然后重新打开。"
            } else {
                "应用时关闭 Codex，将本机公司 / custom 历史切换为 openai 会话，然后重新打开。"
            }
            .into(),
        })
    }

    // 与应用共用跨进程锁；未完成迁移必须先通过应用流程恢复。
    pub fn restart_only(&self) -> Result<String, String> {
        let _lock = self.lock()?;
        if sessions::has_pending(&self.data_dir)? {
            return Err("存在未完成的会话迁移，请点击应用以恢复后再启动 Codex".into());
        }
        crate::restart::restart()
    }

    // 验证输入后关闭客户端，恢复未完成操作，再应用配置和会话并启动。
    pub fn apply_and_restart(
        &self,
        profile: &str,
        settings: Settings,
    ) -> Result<ApplyResult, String> {
        let message = {
            let _lock = self.lock()?;
            self.prepare(profile, settings.clone())?;
            let client = Client::discover()?;
            client.stop()?;
            client.ensure_no_session_writers()?;
            let writer_guard = sessions::lock_idle_home(&self.codex_home)?;
            sessions::recover(&self.data_dir)?;
            let (count, backup) = self.apply_stopped(profile, settings)?;
            drop(writer_guard);
            let summary = format!(
                "配置已应用，已迁移 {count} 个会话文件。备份：{}。",
                backup.display()
            );
            match client.start() {
                Ok(()) => format!("{summary} Codex 已重新打开"),
                Err(error) => format!("{summary} {error}；无需再次应用配置"),
            }
        };
        Ok(ApplyResult {
            view: self.view()?,
            message,
        })
    }

    // 仅在客户端退出且持有配置锁时执行，文件与数据库共用恢复日志。
    fn apply_stopped(&self, profile: &str, settings: Settings) -> Result<(usize, PathBuf), String> {
        let prepared = self.prepare(profile, settings)?;
        let doc = parse(prepared.original.as_deref().unwrap_or_default())?;
        let sqlite_home = doc
            .get("sqlite_home")
            .and_then(Item::as_str)
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("CODEX_SQLITE_HOME")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| self.codex_home.clone());
        if !sqlite_home.is_absolute() {
            return Err("sqlite_home 必须使用绝对路径才能迁移会话，客户端保持关闭".into());
        }
        let mut migration = sessions::Migration::prepare(
            &self.data_dir,
            &self.codex_home,
            &sqlite_home,
            if profile == "company" {
                PROVIDER
            } else {
                "openai"
            },
        )?;
        if let Some((path, bytes)) = &prepared.catalog {
            migration.stage(path, bytes)?;
        }
        if let Some(text) = &prepared.original {
            let initial_backup = self.data_dir.join("original-config.toml");
            if !initial_backup.exists() {
                migration.stage(&initial_backup, text.as_bytes())?;
            }
            migration.stage(&self.data_dir.join("previous-config.toml"), text.as_bytes())?;
        }
        migration.stage(
            &self.data_dir.join("settings.json"),
            &serde_json::to_vec_pretty(&prepared.saved).map_err(|_| "无法保存设置")?,
        )?;
        if prepared.original.as_deref() != Some(prepared.content.as_str()) {
            migration.stage(&self.config_path, prepared.content.as_bytes())?;
        }
        if read_optional(&self.config_path)? != prepared.original {
            return Err("配置被其他程序修改，请重新应用；客户端保持关闭".into());
        }
        migration.commit()
    }
}
