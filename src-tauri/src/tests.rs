use crate::{config, models, operation, selected_settings};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};
use tauri::ipc::Channel;

/// 为配置回归检查提供独立目录，避免接触用户的 Codex 配置或会话。
struct Fixture {
    /// 随测试结束自动删除的文件目录。
    _directory: tempfile::TempDir,
    /// 只读写隔离目录的真实配置存储。
    store: config::Store,
}

impl Fixture {
    // 在临时目录建立可重复执行的配置场景。
    fn new(original: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let codex_home = directory.path().join("codex");
        fs::create_dir(&codex_home).unwrap();
        let config_path = codex_home.join("config.toml");
        fs::write(&config_path, original).unwrap();
        Self {
            store: config::Store {
                data_dir: directory.path().join("relay"),
                config_path,
                codex_home,
            },
            _directory: directory,
        }
    }

    // 从模拟接口响应进入真实的 Key 验证后合并流程。
    fn verify(&self, rows: Value) -> config::Settings {
        let models =
            models::parse_models(&serde_json::to_vec(&json!({"data": rows})).unwrap()).unwrap();
        self.store
            .accept_verified_key("local-test-key".into(), models)
            .unwrap()
            .settings
    }

    // 通过真实配置事务保存设置，不运行客户端生命周期操作。
    fn apply(&self, profile: &str, settings: config::Settings) -> Result<(), String> {
        let mut progress = operation::Progress::new(
            &self.store.data_dir,
            "配置回归检查",
            &["检查配置", "准备备份", "保存配置", "确认结果"],
            Channel::new(|_| Ok(())),
        )?;
        self.store
            .apply_only(profile, settings, &mut progress)
            .map(|_| ())
    }

    // 读取实际落盘的 TOML 供断言使用。
    fn config(&self) -> Value {
        toml_edit::de::from_str(&fs::read_to_string(&self.store.config_path).unwrap()).unwrap()
    }

    // 根据实际配置的目录路径读取程序生成的模型目录。
    fn catalog(&self) -> Value {
        let config = self.config();
        let path = PathBuf::from(config["model_catalog_json"].as_str().unwrap());
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }
}

// 使用生产的选择校验流程选择一个模型及其推理等级。
fn select(settings: config::Settings, id: &str, reasoning: Option<&str>) -> config::Settings {
    let advanced = settings.advanced.clone();
    selected_settings(
        settings,
        "company",
        vec![id.into()],
        id.into(),
        reasoning.map(str::to_string),
        advanced,
    )
    .unwrap()
}

// 设置独立的根工具预算，不改动模型目录截断设置。
fn budget(settings: &mut config::Settings, limit: Value) {
    settings.advanced.tool_output_token_limit = serde_json::from_value(limit).unwrap();
}

#[test]
// 验证新用户的目录默认一万 tokens、根工具预算默认两万，并保留 Codex 基础指令。
fn default_budget_is_ten_thousand_tokens() {
    let fixture = Fixture::new("");
    let settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    assert_eq!(
        catalog["models"][0]["truncation_policy"],
        json!({"mode":"tokens","limit":10000})
    );
    assert!(!catalog["models"][0]["base_instructions"]
        .as_str()
        .unwrap()
        .is_empty());
    assert_eq!(fixture.config()["tool_output_token_limit"], 20000);
    let saved = fixture.store.view().unwrap().settings;
    assert_eq!(saved.advanced.tool_output_token_limit, Some(20000));
    assert_eq!(saved.advanced.model_truncation_token_limit, None);
}

#[test]
// 验证首次接管的已有根预算优先于新用户默认值，避免覆盖手工配置。
fn existing_company_budget_overrides_new_user_default() {
    for limit in [7000, 50000] {
        let fixture = Fixture::new(&format!(
            "model_provider = 'custom'\ntool_output_token_limit = {limit}\n"
        ));
        assert_eq!(
            fixture
                .store
                .view()
                .unwrap()
                .settings
                .advanced
                .tool_output_token_limit,
            Some(20000)
        );
        let settings = select(
            fixture.verify(json!([{"id":"gpt-6-astra"}])),
            "gpt-6-astra",
            None,
        );
        assert_eq!(settings.advanced.tool_output_token_limit, Some(limit));
        fixture.apply("company", settings).unwrap();
        assert_eq!(fixture.config()["tool_output_token_limit"], limit);
        assert_eq!(
            fixture.catalog()["models"][0]["truncation_policy"]["limit"],
            10000
        );
    }
}

#[test]
// 验证根工具预算独立持久化，不联动模型目录截断值。
fn root_budget_persists_without_changing_catalog_truncation() {
    for limit in [1, 10000, 20000, 50000, u32::MAX] {
        let fixture = Fixture::new("");
        let mut settings = select(
            fixture.verify(json!([{"id":"gpt-6-astra"}])),
            "gpt-6-astra",
            None,
        );
        budget(&mut settings, json!(limit));
        fixture.apply("company", settings).unwrap();
        assert_eq!(fixture.config()["tool_output_token_limit"], limit);
        assert_eq!(
            fixture.catalog()["models"][0]["truncation_policy"],
            json!({"mode":"tokens","limit":10000})
        );
        let saved = serde_json::to_value(fixture.store.view().unwrap().settings).unwrap();
        assert_eq!(saved["advanced"]["toolOutputTokenLimit"], limit);
        let refreshed =
            serde_json::to_value(fixture.verify(json!([{"id":"gpt-6-astra"}]))).unwrap();
        assert_eq!(refreshed["advanced"]["toolOutputTokenLimit"], limit);
    }
}

#[test]
// 验证清空根预算只移除根字段，保留独立目录截断值。
fn clearing_root_budget_preserves_catalog_truncation() {
    let fixture = Fixture::new("");
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    settings.advanced.model_truncation_token_limit = Some(30000);
    budget(&mut settings, json!(20000));
    fixture.apply("company", settings.clone()).unwrap();
    budget(&mut settings, Value::Null);
    fixture.apply("company", settings).unwrap();
    assert!(fixture.config().get("tool_output_token_limit").is_none());
    assert_eq!(
        fixture.catalog()["models"][0]["truncation_policy"]["limit"],
        30000
    );
}

#[test]
// 验证非法预算被拒绝，原配置不会因验证失败而改变。
fn invalid_budgets_do_not_modify_config() {
    let fixture = Fixture::new("# 保留原配置\n");
    let initial = fs::read(&fixture.store.config_path).unwrap();
    let settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    let mut zero = settings.clone();
    budget(&mut zero, json!(0));
    assert!(fixture.store.preview("company", zero.clone()).is_err());
    assert!(fixture.apply("company", zero).is_err());
    for value in [json!(-1), json!(1.5), json!(4294967296_u64), json!("20000")] {
        assert!(
            serde_json::from_value::<config::Advanced>(json!({"toolOutputTokenLimit":value}))
                .is_err()
        );
    }
    let mut invalid = settings.clone();
    invalid.advanced.model_truncation_token_limit = Some(0);
    assert!(fixture.store.preview("company", invalid.clone()).is_err());
    assert!(fixture.apply("company", invalid).is_err());
    for value in [json!(-1), json!(1.5), json!(4294967296_u64), json!("30000")] {
        assert!(serde_json::from_value::<config::Advanced>(
            json!({"modelTruncationTokenLimit":value})
        )
        .is_err());
    }
    assert_eq!(fs::read(&fixture.store.config_path).unwrap(), initial);
}

#[test]
// 验证预算预览可读、凭证仍脱敏，且预览不落盘配置或目录。
fn preview_shows_budget_without_exposing_credentials_or_writing_files() {
    let fixture = Fixture::new("# 预览前的原文\n");
    let original = fs::read(&fixture.store.config_path).unwrap();
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    budget(&mut settings, json!(20000));
    let preview = fixture.store.preview("company", settings).unwrap();
    let parsed: Value = toml_edit::de::from_str(&preview.content).unwrap();
    assert_eq!(parsed["tool_output_token_limit"], 20000);
    assert!(!preview.content.contains("local-test-key"));
    assert_eq!(fs::read(&fixture.store.config_path).unwrap(), original);
    assert!(!fixture.store.data_dir.join("models-a.json").exists());
    assert!(!fixture.store.data_dir.join("previous-config.toml").exists());
}

#[test]
// 验证公司预算不会污染官方配置，同时保留不相关的 MCP 设置。
fn switching_to_official_restores_original_budget_and_unrelated_settings() {
    for original in [
        "tool_output_token_limit = 7000\n[mcp_servers.demo]\ncommand = 'demo'\n[features]\nimage_generation = false\n",
        "[mcp_servers.demo]\ncommand = 'demo'\n[features]\nimage_generation = false\n",
    ] {
        let fixture = Fixture::new(original);
        let baseline = fixture.config();
        let mut settings = select(fixture.verify(json!([{"id":"gpt-6-astra"}])), "gpt-6-astra", None);
        budget(&mut settings, json!(20000));
        fixture.apply("company", settings.clone()).unwrap();
        assert_eq!(fixture.config()["features"]["image_generation"], true);
        fixture.apply("official", settings).unwrap();
        let restored = fixture.config();
        assert_eq!(restored.get("tool_output_token_limit"), baseline.get("tool_output_token_limit"));
        assert_eq!(restored["mcp_servers"], baseline["mcp_servers"]);
        assert_eq!(restored["features"], baseline["features"]);
    }
}

#[test]
// 验证已有公司配置中的手工预算可被新界面接管。
fn existing_company_budget_is_imported() {
    let fixture = Fixture::new("model_provider = 'custom'\ntool_output_token_limit = 20000\n");
    let settings = fixture.verify(json!([{"id":"gpt-6-astra"}]));
    assert_eq!(
        serde_json::to_value(settings).unwrap()["advanced"]["toolOutputTokenLimit"],
        20000
    );
}

#[test]
// 验证上游新 GPT 无需内置白名单即可选用，并获得通用生图工具配置。
fn unknown_gpt_is_usable_with_generic_image_and_code_mode_defaults() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{"id":"gpt-future-company"}]));
    assert_eq!(settings.models.len(), 1);
    let settings = select(settings, "gpt-future-company", None);
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    let model = &catalog["models"][0];
    assert_eq!(model["slug"], "gpt-future-company");
    assert_eq!(model["tool_mode"], "code_mode_only");
    assert_eq!(model["input_modalities"], json!(["text", "image"]));
    assert!(model.get("context_window").is_none());
    assert_eq!(model["supported_reasoning_levels"], json!([]));
}

#[test]
// 验证 GPT 窗口固定官方值，接口明确的其他能力仍保留。
fn official_windows_override_upstream_limits_without_changing_other_capabilities() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{
        "id":"gpt-6-astra", "display_name":"公司 Astra", "context_window":128000,
        "max_context_window":256000, "input_modalities":["text"],
        "supported_reasoning_levels":["low","high"], "default_reasoning_level":"high",
        "multi_agent_version":"v1", "multi_agent_reasoning_effort":"high", "tool_mode":"direct"
    }]));
    let settings = select(settings, "gpt-6-astra", Some("high"));
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    let model = &catalog["models"][0];
    assert_eq!(model["display_name"], "公司 Astra");
    assert_eq!(model["context_window"], 272000);
    assert_eq!(model["max_context_window"], 872000);
    assert_eq!(model["input_modalities"], json!(["text"]));
    assert_eq!(model["default_reasoning_level"], "high");
    assert_eq!(
        model["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(model["multi_agent_version"], "v1");
    assert_eq!(model["tool_mode"], "direct");
}

#[test]
// 验证未知 GPT 不采纳上游窗口，其他推理声明仍可使用。
fn unknown_gpt_ignores_upstream_windows_and_retains_reasoning_selection() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{
        "id":"gpt-future-company", "display_name":"公司新模型", "context_window":640000,
        "max_context_window":900000, "input_modalities":["text","image"],
        "supported_reasoning_levels":["high","max"], "default_reasoning_level":"max"
    }]));
    let settings = select(settings, "gpt-future-company", Some("max"));
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    assert!(catalog["models"][0].get("context_window").is_none());
    assert!(catalog["models"][0].get("max_context_window").is_none());
    assert_eq!(catalog["models"][0]["default_reasoning_level"], "max");
    assert_eq!(fixture.config()["model_reasoning_effort"], "max");
}

#[test]
// 验证明确的空推理列表优先于内置能力，并在稀疏响应复验后继续保留。
fn explicit_empty_reasoning_levels_are_not_replaced_on_refresh() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{
        "id":"gpt-6-astra", "supported_reasoning_levels":[], "input_modalities":["text"]
    }]));
    assert!(settings.models[0].reasoning_levels.is_empty());
    let settings = select(settings, "gpt-6-astra", None);
    fixture.apply("company", settings).unwrap();
    let refreshed = fixture.verify(json!([{"id":"gpt-6-astra"}]));
    assert!(refreshed.models[0].reasoning_levels.is_empty());
    assert!(!refreshed.models[0].image_input);
}

#[test]
// 验证非 GPT 模型保持接口能力，不被通用规则强加图片或 Code Mode。
fn non_gpt_models_keep_their_declared_tool_capabilities() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{
        "id":"deepseek-flash", "input_modalities":["text"], "supported_reasoning_levels":[]
    }]));
    let settings = select(settings, "deepseek-flash", None);
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    assert_eq!(catalog["models"][0]["input_modalities"], json!(["text"]));
    assert!(catalog["models"][0].get("tool_mode").is_none());
}

#[test]
// 验证导入用户目录、轮换文件、再次复验和应用时保留六个模型的能力配置。
fn imported_catalog_survives_refresh_and_repeated_apply() {
    let fixture = Fixture::new("");
    let reference: Value =
        serde_json::from_str(include_str!("testdata/company-model-catalog.json")).unwrap();
    let reference_path = fixture.store.codex_home.join("existing-models.json");
    fs::write(&reference_path, serde_json::to_vec(&reference).unwrap()).unwrap();
    let mut original = toml_edit::DocumentMut::new();
    original["model_provider"] = toml_edit::value("custom");
    original["model"] = toml_edit::value("gpt-6.2-astra");
    original["model_catalog_json"] = toml_edit::value(reference_path.to_str().unwrap());
    fs::write(&fixture.store.config_path, original.to_string()).unwrap();
    let rows: Value = reference["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| json!({"id":row["slug"]}))
        .collect();
    let settings = fixture.verify(rows.clone());
    assert_eq!(settings.models.len(), 6);
    assert!(settings.models.iter().all(|model| model.selected));
    fixture.apply("company", settings).unwrap();
    let first_path = fixture.config()["model_catalog_json"].clone();
    let mut settings = fixture.verify(rows);
    budget(&mut settings, json!(50000));
    settings.advanced.model_truncation_token_limit = Some(20000);
    fixture.apply("company", settings).unwrap();
    assert_ne!(fixture.config()["model_catalog_json"], first_path);
    let catalog = fixture.catalog();
    for expected in reference["models"].as_array().unwrap() {
        let actual = catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["slug"] == expected["slug"])
            .unwrap();
        for key in [
            "display_name",
            "context_window",
            "max_context_window",
            "default_reasoning_level",
            "multi_agent_version",
            "multi_agent_reasoning_effort",
            "tool_mode",
            "input_modalities",
        ] {
            let expected_value = if key == "context_window" && expected["slug"] == "gpt-6.1-sol" {
                Some(json!(500000))
            } else {
                expected.get(key).cloned()
            };
            assert_eq!(
                actual.get(key),
                expected_value.as_ref(),
                "{}: {key}",
                expected["slug"]
            );
        }
        assert_eq!(
            actual["truncation_policy"],
            json!({"mode":"tokens","limit":20000})
        );
    }
}

#[test]
// 验证当前目录中的手工能力优先于旧设置，而上游模型集合仍限制可选项。
fn current_catalog_overrides_old_saved_metadata_without_adding_stale_models() {
    let fixture = Fixture::new("");
    let settings = select(
        fixture.verify(json!([{
            "id":"company-future-model", "context_window":128000, "tool_mode":"direct"
        }])),
        "company-future-model",
        None,
    );
    fixture.apply("company", settings).unwrap();
    let mut catalog = fixture.catalog();
    catalog["models"][0]["context_window"] = json!(256000);
    catalog["models"][0]["tool_mode"] = json!("code_mode_only");
    let path = PathBuf::from(fixture.config()["model_catalog_json"].as_str().unwrap());
    fs::write(path, serde_json::to_vec(&catalog).unwrap()).unwrap();
    let refreshed = fixture.verify(json!([{"id":"company-future-model"}]));
    assert_eq!(refreshed.models[0].context_window, Some(256000));
    let settings = select(refreshed, "company-future-model", None);
    fixture.apply("company", settings).unwrap();
    assert_eq!(
        fixture.catalog()["models"][0]["tool_mode"],
        "code_mode_only"
    );
    let changed = fixture.verify(json!([{"id":"deepseek-flash"}]));
    assert_eq!(changed.models.len(), 1);
    assert_eq!(changed.models[0].id, "deepseek-flash");
    assert!(selected_settings(
        changed.clone(),
        "company",
        vec!["company-future-model".into()],
        "company-future-model".into(),
        None,
        changed.advanced
    )
    .is_err());
}

#[test]
// 验证旧版设置缺少新增字段时仍能读取，并沿用已保存的模型能力。
fn old_saved_settings_remain_compatible() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{
        "id":"company-future-model", "context_window":200000, "supported_reasoning_levels":["high"]
    }]));
    let path = fixture.store.data_dir.join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let advanced = saved["settings"]["advanced"].as_object_mut().unwrap();
    advanced.remove("toolOutputTokenLimit");
    advanced.remove("modelTruncationTokenLimit");
    for model in saved["settings"]["models"].as_array_mut().unwrap() {
        model
            .as_object_mut()
            .unwrap()
            .remove("truncationTokenLimit");
        model
            .as_object_mut()
            .unwrap()
            .remove("reasoningLevelsKnown");
        model.as_object_mut().unwrap().remove("toolMode");
    }
    fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let refreshed = fixture.verify(json!([{"id":settings.models[0].id}]));
    assert_eq!(refreshed.models[0].context_window, Some(200000));
    assert_eq!(refreshed.models[0].reasoning_levels, vec!["high"]);
    assert_eq!(refreshed.advanced.model_truncation_token_limit, None);
    assert_eq!(refreshed.advanced.tool_output_token_limit, None);
}

#[test]
// 验证所有支持的工具模式与显式显示名均优先于 GPT 通用规则。
fn explicit_tool_modes_and_id_display_names_are_preserved() {
    for mode in ["direct", "code_mode", "code_mode_only"] {
        let fixture = Fixture::new("");
        let settings = select(
            fixture.verify(json!([{
                "id":"gpt-6-astra", "display_name":"gpt-6-astra", "tool_mode":mode
            }])),
            "gpt-6-astra",
            None,
        );
        fixture.apply("company", settings).unwrap();
        let catalog = fixture.catalog();
        assert_eq!(catalog["models"][0]["tool_mode"], mode);
        assert_eq!(catalog["models"][0]["display_name"], "gpt-6-astra");
    }
}

#[test]
// 验证接口只返回模型 ID 时，官方精确参数表提供最新窗口、推理和多代理能力。
fn current_official_models_receive_bundled_capabilities() {
    for (id, window) in [
        ("gpt-6.2-astra", 272000),
        ("gpt-6.2-sol", 500000),
        ("gpt-6.1-sol", 500000),
    ] {
        let fixture = Fixture::new("");
        let settings = fixture.verify(json!([{"id":id}]));
        assert_eq!(settings.models.len(), 1);
        assert!(settings.models[0].official_metadata);
        let settings = select(settings, id, Some("ultra"));
        fixture.apply("company", settings).unwrap();
        let catalog = fixture.catalog();
        let model = &catalog["models"][0];
        assert_eq!(model["context_window"], window, "{id}");
        assert_eq!(model["max_context_window"], 872000, "{id}");
        assert_eq!(model["default_reasoning_level"], "low", "{id}");
        assert_eq!(
            model["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|level| level["effort"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["low", "medium", "high", "xhigh", "max", "ultra"],
            "{id}"
        );
        assert_eq!(model["multi_agent_version"], "v2", "{id}");
        assert_eq!(model["multi_agent_reasoning_effort"], "xhigh", "{id}");
        assert_eq!(model["tool_mode"], "code_mode_only", "{id}");
        assert_eq!(model["input_modalities"], json!(["text", "image"]), "{id}");
        assert_eq!(fixture.config()["model_reasoning_effort"], "ultra");
    }
}

#[test]
// 验证旧版生成的未知空档位不会挡住后来补入的官方能力，重复应用后仍可选档。
fn official_update_completes_previously_unknown_catalog_reasoning() {
    let fixture = Fixture::new("");
    let mut settings = fixture.verify(json!([{"id":"gpt-6.2-astra"}]));
    let model = &mut settings.models[0];
    model.official_metadata = false;
    model.context_window = None;
    model.max_context_window = None;
    model.reasoning_levels.clear();
    model.reasoning_levels_known = false;
    model.default_reasoning_level = None;
    model.multi_agent_version = None;
    model.multi_agent_reasoning_effort = None;
    let settings = select(settings, "gpt-6.2-astra", None);
    fixture.apply("company", settings).unwrap();
    assert_eq!(
        fixture.catalog()["models"][0]["supported_reasoning_levels"],
        json!([])
    );
    for _ in 0..2 {
        let refreshed = fixture.verify(json!([{"id":"gpt-6.2-astra"}]));
        assert_eq!(refreshed.models[0].reasoning_levels.len(), 6);
        assert_eq!(refreshed.models[0].context_window, Some(272000));
        let settings = select(refreshed, "gpt-6.2-astra", Some("high"));
        fixture.apply("company", settings).unwrap();
        assert_eq!(fixture.config()["model_reasoning_effort"], "high");
    }
}

#[test]
// 验证手工清空已有档位仍表示不支持推理，不被官方回填重新启用。
fn explicit_catalog_empty_reasoning_remains_authoritative() {
    let fixture = Fixture::new("");
    let settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        Some("high"),
    );
    fixture.apply("company", settings).unwrap();
    let mut catalog = fixture.catalog();
    catalog["models"][0]["supported_reasoning_levels"] = json!([]);
    catalog["models"][0]
        .as_object_mut()
        .unwrap()
        .remove("default_reasoning_level");
    let path = PathBuf::from(fixture.config()["model_catalog_json"].as_str().unwrap());
    fs::write(path, serde_json::to_vec(&catalog).unwrap()).unwrap();
    let refreshed = fixture.verify(json!([{"id":"gpt-6-astra"}]));
    assert!(refreshed.models[0].reasoning_levels_known);
    assert!(refreshed.models[0].reasoning_levels.is_empty());
    assert!(refreshed.default_reasoning.is_none());
}

#[test]
// 验证两个预算分别设置、持久化、清空和复验，修改任一项都不会联动另一项。
fn independent_catalog_and_root_budgets_survive_apply_and_refresh() {
    for (root, truncation) in [
        (None, None),
        (Some(20000), None),
        (None, Some(30000)),
        (Some(20000), Some(30000)),
        (Some(1), Some(u32::MAX)),
    ] {
        let fixture = Fixture::new("");
        let mut settings = select(
            fixture.verify(json!([{"id":"gpt-6.2-astra"}])),
            "gpt-6.2-astra",
            None,
        );
        settings.advanced.tool_output_token_limit = root;
        settings.advanced.model_truncation_token_limit = truncation;
        fixture.apply("company", settings).unwrap();
        assert_eq!(
            fixture
                .config()
                .get("tool_output_token_limit")
                .and_then(Value::as_u64),
            root.map(u64::from)
        );
        assert_eq!(
            fixture.catalog()["models"][0]["truncation_policy"],
            json!({"mode":"tokens","limit":truncation.unwrap_or(10000)})
        );
        let mut refreshed = fixture.verify(json!([{"id":"gpt-6.2-astra"}]));
        assert_eq!(refreshed.advanced.tool_output_token_limit, root);
        assert_eq!(refreshed.advanced.model_truncation_token_limit, truncation);
        refreshed.advanced.model_truncation_token_limit = None;
        fixture.apply("company", refreshed).unwrap();
        assert_eq!(
            fixture
                .config()
                .get("tool_output_token_limit")
                .and_then(Value::as_u64),
            root.map(u64::from)
        );
        assert_eq!(
            fixture.catalog()["models"][0]["truncation_policy"]["limit"],
            10000
        );
    }
}

#[test]
// 验证不同 GPT 使用各自的官方窗口，预览/应用传入或旧目录中的窗口都不能覆盖。
fn official_context_limits_ignore_submitted_and_existing_overrides() {
    for (id, window, maximum) in [
        ("gpt-6.2-astra", 272000, 872000),
        ("gpt-6.2-sol", 500000, 872000),
        ("gpt-5.5", 272000, 272000),
        ("gpt-daybreak-red-latest", 372000, 372000),
    ] {
        let fixture = Fixture::new("");
        let mut settings = select(
            fixture.verify(json!([{"id":id,"context_window":123,"max_context_window":456}])),
            id,
            None,
        );
        settings.models[0].context_window = Some(111);
        settings.models[0].max_context_window = Some(222);
        fixture.apply("company", settings).unwrap();
        assert_eq!(
            fixture.catalog()["models"][0]["context_window"],
            window,
            "{id}"
        );
        assert_eq!(
            fixture.catalog()["models"][0]["max_context_window"],
            maximum,
            "{id}"
        );
        let mut catalog = fixture.catalog();
        catalog["models"][0]["context_window"] = json!(333);
        catalog["models"][0]["max_context_window"] = json!(444);
        let path = PathBuf::from(fixture.config()["model_catalog_json"].as_str().unwrap());
        fs::write(path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        let refreshed = fixture.verify(json!([{"id":id}]));
        assert_eq!(refreshed.models[0].context_window, Some(window), "{id}");
        assert_eq!(
            refreshed.models[0].max_context_window,
            Some(maximum),
            "{id}"
        );
    }
}

#[test]
// 验证非 GPT 模型保持自己的窗口声明，不被 GPT 官方表覆盖。
fn non_gpt_context_limits_remain_declared_by_provider() {
    let fixture = Fixture::new("");
    let settings = select(
        fixture.verify(
            json!([{"id":"deepseek-flash","context_window":128000,"max_context_window":256000}]),
        ),
        "deepseek-flash",
        None,
    );
    fixture.apply("company", settings).unwrap();
    assert_eq!(fixture.catalog()["models"][0]["context_window"], 128000);
    assert_eq!(fixture.catalog()["models"][0]["max_context_window"], 256000);
}
