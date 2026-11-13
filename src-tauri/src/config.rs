use crate::models::{self, Model};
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
}

impl Default for Settings {
    // 为新用户提供公司默认地址，不预填密钥或虚构模型。
    fn default() -> Self {
        Self {
            base_url: "http://192.168.6.97:8881/v1".into(),
            api_key: String::new(),
            models: Vec::new(),
            default_model: String::new(),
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
pub struct Verification {
    /// 已通过接口验证并保存的设置。
    pub settings: Settings,
    /// 原模型目录导入失败时的非阻断提示。
    pub warning: Option<String>,
}

pub struct Store {
    /// 本工具的用户数据目录。
    pub data_dir: PathBuf,
    /// Codex 配置文件路径。
    pub config_path: PathBuf,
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
        }
        if first_setup && current(&doc) == "company" {
            saved.settings.default_model = current_model.unwrap_or_default().into();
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
        saved.settings.api_key = api_key;
        saved.settings.models = models;
        saved.settings = validated(saved.settings, false)?;
        self.persist(&saved)?;
        Ok(Verification {
            settings: saved.settings,
            warning,
        })
    }

    // 合并公司接入字段或恢复官方字段，不读取或改写 MCP、auth.json。
    pub fn apply(&self, profile: &str, settings: Settings) -> Result<(), String> {
        if !matches!(profile, "company" | "official") {
            return Err("未知配置类型".into());
        }
        let _lock = self.lock()?;
        let original = read_optional(&self.config_path)?;
        let mut doc = parse(original.as_deref().unwrap_or_default())?;
        if profile == "official" && original.is_some() && current(&doc) == "official" {
            return Ok(());
        }
        let mut saved = self.load()?;
        if profile == "company" {
            saved.settings = validated(settings, true)?;
        }
        if current(&doc) == "official" {
            saved.official_baseline = Some(doc.to_string());
        }
        if profile == "company" {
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
            let catalog = serde_json::to_vec_pretty(&models::catalog(&saved.settings.models))
                .map_err(|_| "无法创建模型目录")?;
            atomic_write(&catalog_path, &catalog)?;
            doc["model_provider"] = value(PROVIDER);
            doc["model"] = value(&saved.settings.default_model);
            doc["model_catalog_json"] = value(catalog_path.to_string_lossy().to_string());
            table(&mut doc, "features")?.insert("image_generation", value(true));
            let mut provider = Table::new();
            provider["name"] = value("Codex Relay");
            provider["base_url"] = value(&saved.settings.base_url);
            provider["wire_api"] = value("responses");
            provider["requires_openai_auth"] = value(false);
            provider["experimental_bearer_token"] = value(&saved.settings.api_key);
            let mut headers = Table::new();
            headers["x-openai-actor-authorization"] = value("codex-relay-image-generation");
            provider["http_headers"] = Item::Table(headers);
            table(&mut doc, "model_providers")?.insert(PROVIDER, Item::Table(provider));
        } else {
            let baseline = parse(saved.official_baseline.as_deref().unwrap_or_default())?;
            for key in [
                "model_provider",
                "model",
                "model_catalog_json",
                "openai_base_url",
            ] {
                restore_root(&mut doc, &baseline, key);
            }
            restore_child(&mut doc, &baseline, "model_providers", PROVIDER)?;
            if current(&parse(original.as_deref().unwrap_or_default())?) == "company" {
                restore_child(&mut doc, &baseline, "features", "image_generation")?;
            }
        }
        if let Some(text) = &original {
            let initial_backup = self.data_dir.join("original-config.toml");
            if !initial_backup.exists() {
                atomic_write(&initial_backup, text.as_bytes())?;
            }
            atomic_write(&self.data_dir.join("previous-config.toml"), text.as_bytes())?;
        }
        // 先保留恢复依据，再切换配置；失败时当前配置归属仍从实际文件读取。
        self.persist(&saved)?;
        if read_optional(&self.config_path)? != original {
            return Err("配置被其他程序修改，请重新应用".into());
        }
        atomic_write(&self.config_path, doc.to_string().as_bytes())
    }
}
