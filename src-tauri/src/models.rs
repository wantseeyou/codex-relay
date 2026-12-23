use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// 官方未收录模型且未设置覆盖值时，模型目录的默认截断预算。
pub const DEFAULT_MODEL_TRUNCATION_TOKEN_LIMIT: u32 = 10_000;

/// 当前接口返回的模型及其可继承能力，不以随包目录限制模型准入。
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    /// 上游模型标识。
    pub id: String,
    /// 模型显示名，缺失时使用实际模型 ID。
    #[serde(default)]
    pub display_name: String,
    /// 是否匹配随包官方目录；命中的 GPT 固定使用该型号的推理、速度和窗口。
    #[serde(default)]
    pub official_metadata: bool,
    /// 是否显示在 Codex 模型列表中。
    #[serde(default)]
    pub selected: bool,
    /// 写入目录的有效图片输入能力，手动选择优先，GPT 默认启用。
    #[serde(default)]
    pub image_input: bool,
    /// 用户明确选择的图片能力；空值采用 GPT 默认值或非 GPT 的已知能力。
    #[serde(default)]
    pub image_input_override: Option<bool>,
    /// 图片能力是否已由接口、已有配置或默认规则确定。
    #[serde(default)]
    pub image_capability_known: bool,
    /// 模型默认上下文窗口；GPT 仅采用随包官方目录，其他模型采用已声明能力。
    pub context_window: Option<u64>,
    /// 模型最大上下文窗口；GPT 未被官方目录收录时不设置。
    pub max_context_window: Option<u64>,
    /// 官方模型目录的截断 tokens 预算，与根工具输出覆盖项相互独立。
    #[serde(default)]
    pub truncation_token_limit: Option<u32>,
    /// 模型支持的多代理协议版本。
    pub multi_agent_version: Option<String>,
    /// 模型 Ultra 模式下使用的子代理推理等级。
    pub multi_agent_reasoning_effort: Option<String>,
    /// 可选推理等级，已收录的 GPT 以官方列表和顺序为准。
    #[serde(default)]
    pub reasoning_levels: Vec<String>,
    /// 区分未声明和明确不支持推理，避免空列表被旧配置覆盖。
    #[serde(default)]
    pub reasoning_levels_known: bool,
    /// 官方支持的额外速度档位，使用 config.toml 的 priority / ultrafast 标识。
    #[serde(default)]
    pub service_tiers: Vec<String>,
    /// 工具调用模式，缺失时 GPT 使用 Code Mode，其他模型跟随客户端。
    #[serde(default)]
    pub tool_mode: Option<String>,
    /// 目录默认推理强度，独立于用户在根配置中指定的等级。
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
                            "none",
                            "minimal",
                            "low",
                            "medium",
                            "high",
                            "xhigh",
                            "max",
                            "ultra",
                            "persistent",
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
                .unwrap_or_default()
                .to_string(),
            official_metadata: false,
            selected: false,
            image_input: modalities
                .is_some_and(|items| items.iter().any(|value| value.as_str() == Some("image"))),
            image_input_override: None,
            image_capability_known: modalities.is_some(),
            context_window: row
                .get("context_window")
                .or_else(|| row.get("context_length"))
                .and_then(Value::as_u64)
                .filter(|size| *size > 0 && *size <= i64::MAX as u64),
            max_context_window: row
                .get("max_context_window")
                .and_then(Value::as_u64)
                .filter(|size| *size > 0 && *size <= i64::MAX as u64),
            truncation_token_limit: row
                .pointer("/truncation_policy/limit")
                .and_then(Value::as_u64)
                .and_then(|limit| u32::try_from(limit).ok())
                .filter(|limit| *limit > 0),
            multi_agent_version: row
                .get("multi_agent_version")
                .and_then(Value::as_str)
                .map(str::to_string),
            multi_agent_reasoning_effort: row
                .get("multi_agent_reasoning_effort")
                .and_then(Value::as_str)
                .map(str::to_string),
            reasoning_levels: levels,
            reasoning_levels_known: row
                .get("supported_reasoning_levels")
                .is_some_and(Value::is_array),
            service_tiers: row["additional_speed_tiers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|tier| match tier.as_str()? {
                    "fast" => Some("priority".into()),
                    "ultrafast" => Some("ultrafast".into()),
                    _ => None,
                })
                .collect(),
            tool_mode: row
                .get("tool_mode")
                .and_then(Value::as_str)
                .filter(|mode| matches!(*mode, "direct" | "code_mode" | "code_mode_only"))
                .map(str::to_string),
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

// 继承阶段只补全缺失字段，保留接口明确的空推理列表和仅文字声明。
pub fn inherit_metadata(model: &mut Model, previous: &Model) {
    if model.display_name.is_empty() && !previous.display_name.is_empty() {
        model.display_name = previous.display_name.clone();
    }
    if !model.image_capability_known && previous.image_capability_known {
        model.image_input = previous.image_input;
        model.image_capability_known = true;
    }
    model.context_window = model.context_window.or(previous.context_window);
    model.max_context_window = model.max_context_window.or(previous.max_context_window);
    if model.multi_agent_version.is_none() {
        model.multi_agent_version = previous.multi_agent_version.clone();
    }
    if model.multi_agent_reasoning_effort.is_none() {
        model.multi_agent_reasoning_effort = previous.multi_agent_reasoning_effort.clone();
    }
    // 旧设置没有 known 标记，非空支持列表仍代表已有的明确配置。
    if !model.reasoning_levels_known && model.reasoning_levels.is_empty() {
        model.reasoning_levels = previous.reasoning_levels.clone();
        model.reasoning_levels_known =
            previous.reasoning_levels_known || !previous.reasoning_levels.is_empty();
    }
    if model.default_reasoning_level.is_none() {
        model.default_reasoning_level = previous
            .default_reasoning_level
            .as_ref()
            .filter(|level| model.reasoning_levels.contains(level))
            .cloned();
    }
    if model.tool_mode.is_none() {
        model.tool_mode = previous.tool_mode.clone();
    }
}

// 精确匹配官方 GPT 型号；旧目录和服务端的残缺档位不能改变公司预设。
fn complete_metadata(model: &mut Model, official: Option<&Model>) {
    model.official_metadata = official.is_some();
    if let Some(official) = official {
        inherit_metadata(model, official);
    }
    // 额外速度只由随包表授权；未知型号不继承相似型号或历史目录的速度、窗口和预算。
    model.service_tiers.clear();
    if model.id.starts_with("gpt-") {
        model.context_window = official.and_then(|row| row.context_window);
        model.max_context_window = official.and_then(|row| row.max_context_window);
        model.truncation_token_limit = official.and_then(|row| row.truncation_token_limit);
        if let Some(row) = official {
            model.reasoning_levels.clone_from(&row.reasoning_levels);
            model.reasoning_levels_known = true;
            model
                .default_reasoning_level
                .clone_from(&row.default_reasoning_level);
            model
                .multi_agent_version
                .clone_from(&row.multi_agent_version);
            model
                .multi_agent_reasoning_effort
                .clone_from(&row.multi_agent_reasoning_effort);
            model.service_tiers.clone_from(&row.service_tiers);
        }
    }
    if model.display_name.is_empty() {
        model.display_name = model.id.clone();
    }
    if model.id.starts_with("gpt-") && model.tool_mode.is_none() {
        model.tool_mode = Some("code_mode_only".into());
    }
    // 手动勾选/取消优先于接口和历史目录，未操作的 GPT 默认启用；非 GPT 保留已知能力。
    model.image_input = model
        .image_input_override
        .unwrap_or_else(|| model.id.starts_with("gpt-") || model.image_input);
    if model.image_input_override.is_some() || model.id.starts_with("gpt-") {
        model.image_capability_known = true;
    }
}

// 复验、预览和应用共用同一份随包能力表，不增加服务未返回的模型。
pub fn apply_official_capabilities(models: &mut [Model]) -> Result<(), String> {
    let official = parse_models(include_bytes!("../assets/model-capabilities.json"))?;
    let official: BTreeMap<_, _> = official
        .iter()
        .map(|model| (model.id.as_str(), model))
        .collect();
    for model in models {
        complete_metadata(model, official.get(model.id.as_str()).copied());
    }
    Ok(())
}

// 为选中的模型构建原生目录，统一使用 tokens 预算并保留基础指令。
pub fn catalog(
    models: &[Model],
    auto_review_model: Option<&str>,
    model_truncation_token_limit: Option<u32>,
) -> Value {
    let rows: Vec<Value> = models.iter().filter(|model| model.selected).enumerate().map(|(index, model)| {
        let output_limit = model_truncation_token_limit.or(model.truncation_token_limit)
            .unwrap_or(DEFAULT_MODEL_TRUNCATION_TOKEN_LIMIT);
        let levels: Vec<Value> = model.reasoning_levels.iter().map(|level| json!({"effort": level, "description": level})).collect();
        let mut value = json!({
            "slug": model.id, "display_name": model.display_name,
            "supported_reasoning_levels": levels, "shell_type": "unified_exec",
            "visibility": "list", "supported_in_api": true, "priority": index,
            "support_verbosity": false, "supports_reasoning_summary_parameter": false,
            "truncation_policy": {"mode": "tokens", "limit": output_limit},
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
        // 新内核按 service_tiers 校验请求，旧版选择器读取 additional_speed_tiers。
        if !model.service_tiers.is_empty() {
            let mut tiers = Vec::new();
            let mut speeds = Vec::new();
            for tier in &model.service_tiers {
                let (speed, name) = match tier.as_str() {
                    "priority" => ("fast", "Fast"),
                    "ultrafast" => ("ultrafast", "Ultrafast"),
                    _ => continue,
                };
                speeds.push(speed);
                tiers.push(json!({"id":tier, "name":name, "description":name}));
            }
            value["service_tiers"] = json!(tiers);
            value["additional_speed_tiers"] = json!(speeds);
        }
        if let Some(mode) = &model.tool_mode {
            value["tool_mode"] = json!(mode);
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
