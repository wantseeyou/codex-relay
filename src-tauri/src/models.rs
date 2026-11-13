use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    /// 上游模型标识。
    pub id: String,
    /// 官方菜单显示名；未收录模型显示实际模型 ID。
    #[serde(default)]
    pub display_name: String,
    /// 名称、窗口及推理参数是否来自随包官方目录。
    #[serde(default)]
    pub official_metadata: bool,
    /// 是否显示在 Codex 模型列表中。
    #[serde(default)]
    pub selected: bool,
    /// 上游是否接受图片输入。
    #[serde(default)]
    pub image_input: bool,
    /// 图片能力是否已经由接口或用户确认。
    #[serde(default)]
    pub image_capability_known: bool,
    /// 上游明确提供的上下文窗口。
    pub context_window: Option<u64>,
    /// 官方允许的最大上下文窗口，区别于默认窗口。
    pub max_context_window: Option<u64>,
    /// 官方模型支持的多代理协议版本。
    pub multi_agent_version: Option<String>,
    /// 官方 Ultra 模式下使用的子代理推理等级。
    pub multi_agent_reasoning_effort: Option<String>,
    /// 上游明确支持的推理强度。
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    /// 上游明确指定的默认推理强度。
    #[serde(default)]
    pub default_reasoning_level: Option<String>,
}

// 验证并规范化 API 基础地址，裸地址默认使用 /v1。
pub fn normalize_url(input: &str) -> Result<String, String> {
    let mut url = reqwest::Url::parse(input.trim()).map_err(|_| "请输入有效的 API 地址")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("API 地址必须使用 http 或 https".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("API 地址不能包含账号、密码、查询参数或片段".into());
    }
    if url.path().is_empty() || url.path() == "/" {
        url.set_path("/v1");
    }
    let path = url.path().trim_end_matches('/');
    if path.ends_with("/models") || path.ends_with("/responses") {
        return Err("请填写 API 基础地址，不要包含 /models 或 /responses".into());
    }
    Ok(url.to_string().trim_end_matches('/').to_string())
}

// 获取模型列表，仅接受当前地址的响应，不跟随跳转转发密钥。
pub async fn fetch(base_url: String, api_key: String) -> Result<Vec<Model>, String> {
    let base_url = normalize_url(&base_url)?;
    if api_key.trim().is_empty() {
        return Err("请先填写 API Key".into());
    }
    if api_key.trim().chars().any(char::is_control) {
        return Err("API Key 不能包含换行或控制字符".into());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "无法创建网络客户端")?;
    let response = client
        .get(format!("{base_url}/models"))
        .bearer_auth(api_key.trim())
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "连接超时，请检查地址和网络"
            } else {
                "无法连接服务，请检查地址、证书和网络"
            }
        })?;
    if !response.status().is_success() {
        return Err(format!(
            "Key 验证失败（HTTP {}），请检查 Key 和服务权限",
            response.status().as_u16()
        ));
    }
    const MAX_RESPONSE: usize = 8 * 1024 * 1024;
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE as u64)
    {
        return Err("模型列表响应超过 8 MiB".into());
    }
    let mut response = response;
    let mut bytes = Vec::new();
    // 有界流读取避免未知长度的响应耗尽内存。
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取模型列表失败")? {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err("模型列表响应超过 8 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_models(&bytes)
}

// 解析模型标识和接口明确声明的能力，不猜测未知模型的图片能力或窗口。
pub fn parse_models(bytes: &[u8]) -> Result<Vec<Model>, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|_| "服务没有返回有效的模型 JSON")?;
    let rows = root
        .get("data")
        .and_then(Value::as_array)
        .ok_or("模型响应缺少 data 数组")?;
    if rows.len() > 5000 {
        return Err("模型数量超过 5000，请缩小服务端返回范围".into());
    }
    let mut ids = BTreeSet::new();
    let mut models = Vec::new();
    for row in rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty()
            || id.len() > 512
            || id.chars().any(char::is_control)
            || !ids.insert(id.to_string())
        {
            continue;
        }
        if [
            "gpt-image-",
            "dall-e-",
            "text-embedding-",
            "whisper-",
            "tts-",
        ]
        .iter()
        .any(|prefix| id.starts_with(prefix))
        {
            continue;
        }
        let modalities = row
            .get("input_modalities")
            .or_else(|| row.pointer("/architecture/input_modalities"))
            .and_then(Value::as_array);
        let levels = row
            .get("supported_reasoning_levels")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(|value| {
                        value
                            .as_str()
                            .or_else(|| value.get("effort").and_then(Value::as_str))
                    })
                    .filter(|level| {
                        [
                            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
                        ]
                        .contains(level)
                    })
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        models.push(Model {
            id: id.to_string(),
            display_name: row
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string(),
            official_metadata: false,
            selected: false,
            image_input: modalities
                .is_some_and(|items| items.iter().any(|value| value.as_str() == Some("image"))),
            image_capability_known: modalities.is_some(),
            context_window: row
                .get("context_window")
                .or_else(|| row.get("context_length"))
                .and_then(Value::as_u64)
                .filter(|size| *size > 0 && *size <= i64::MAX as u64),
            max_context_window: row.get("max_context_window").and_then(Value::as_u64),
            multi_agent_version: row
                .get("multi_agent_version")
                .and_then(Value::as_str)
                .map(str::to_string),
            multi_agent_reasoning_effort: row
                .get("multi_agent_reasoning_effort")
                .and_then(Value::as_str)
                .map(str::to_string),
            reasoning_levels: levels,
            default_reasoning_level: row
                .get("default_reasoning_level")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    if models.is_empty() {
        return Err("接口未返回可用的对话模型".into());
    }
    Ok(models)
}

// 从现有 Codex 目录读取已明确配置的模型能力。
pub fn parse_catalog(text: &str) -> Result<Vec<Model>, String> {
    let root: Value = serde_json::from_str(text).map_err(|_| "现有模型目录不是有效的 JSON")?;
    let rows = root
        .get("models")
        .and_then(Value::as_array)
        .ok_or("现有模型目录缺少 models 数组")?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<Value> = rows
        .iter()
        .map(|row| {
            let mut row = row.clone();
            if let Some(slug) = row.get("slug").cloned() {
                row["id"] = slug;
            }
            row
        })
        .collect();
    parse_models(&serde_json::to_vec(&json!({"data": rows})).map_err(|_| "无法读取现有模型目录")?)
}

// 仅补全接口未声明的能力，明确的接口声明优先。
pub fn inherit_metadata(model: &mut Model, previous: &Model) {
    if !model.image_capability_known && previous.image_capability_known {
        model.image_input = previous.image_input;
        model.image_capability_known = true;
    }
}

// 按精确模型 ID 使用官方显示名、窗口与推理参数，未知模型不猜测。
pub fn use_official_metadata(model: &mut Model, official: Option<&Model>) {
    model.official_metadata = official.is_some();
    model.display_name =
        official.map_or_else(|| model.id.clone(), |entry| entry.display_name.clone());
    model.context_window = official.and_then(|entry| entry.context_window);
    model.max_context_window = official.and_then(|entry| entry.max_context_window);
    model.multi_agent_version = official.and_then(|entry| entry.multi_agent_version.clone());
    model.multi_agent_reasoning_effort =
        official.and_then(|entry| entry.multi_agent_reasoning_effort.clone());
    model.reasoning_levels = official
        .map(|entry| entry.reasoning_levels.clone())
        .unwrap_or_default();
    model.default_reasoning_level =
        official.and_then(|entry| entry.default_reasoning_level.clone());
}

// 为选中的模型构建 Codex 原生目录，保留官方基础指令。
pub fn catalog(models: &[Model], auto_review_model: Option<&str>) -> Value {
    let rows: Vec<Value> = models.iter().filter(|model| model.selected).enumerate().map(|(index, model)| {
        let levels: Vec<Value> = model.reasoning_levels.iter().map(|level| json!({"effort": level, "description": level})).collect();
        let mut value = json!({
            "slug": model.id, "display_name": model.display_name,
            "supported_reasoning_levels": levels, "shell_type": "unified_exec",
            "visibility": "list", "supported_in_api": true, "priority": index,
            "support_verbosity": false, "supports_reasoning_summary_parameter": false,
            "truncation_policy": {"mode": "bytes", "limit": 10000},
            "experimental_supported_tools": [],
            "input_modalities": if model.image_input { vec!["text", "image"] } else { vec!["text"] },
            "base_instructions": include_str!("../assets/codex-prompt.md")
        });
        let default_level = model.default_reasoning_level.as_ref()
            .filter(|level| model.reasoning_levels.contains(level))
            .or_else(|| model.reasoning_levels.iter().find(|level| level.as_str() == "medium"))
            .or_else(|| model.reasoning_levels.first());
        if let Some(level) = default_level {
            value["default_reasoning_level"] = json!(level);
        }
        if let Some(window) = model.context_window {
            value["context_window"] = json!(window);
        }
        if let Some(window) = model.max_context_window {
            value["max_context_window"] = json!(window);
        }
        if let Some(version) = &model.multi_agent_version {
            value["multi_agent_version"] = json!(version);
        }
        if let Some(effort) = &model.multi_agent_reasoning_effort {
            value["multi_agent_reasoning_effort"] = json!(effort);
        }
        value["auto_review_model_override"] = json!(auto_review_model.unwrap_or(&model.id));
        value
    }).collect();
    json!({"models": rows})
}
