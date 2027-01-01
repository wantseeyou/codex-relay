use crate::{config, models, operation, selected_settings};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};
use tauri::ipc::Channel;

#[test]
// 启动尚未完成时不补建窗口；重复唤回后仍是原来的主窗口和已验证的会话。
fn repeat_launch_preserves_main_window_and_session() {
    use tauri::Manager;
    let app = tauri::test::mock_builder()
        .manage(crate::Session::default())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    crate::reveal_main(app.handle()).unwrap();
    assert!(app.webview_windows().is_empty());
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let session = app.state::<crate::Session>();
    *session.settings.blocking_lock() = Some(config::Settings::default());
    window.minimize().unwrap();
    crate::reveal_main(app.handle()).unwrap();
    crate::reveal_main(app.handle()).unwrap();
    assert_eq!(app.webview_windows().len(), 1);
    assert_eq!(app.get_webview_window("main").unwrap(), window);
    assert!(session.settings.blocking_lock().is_some());
}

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
            .accept_verified_key(
                self.store.view().unwrap().settings.base_url,
                "local-test-key".into(),
                models,
            )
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

    // 直接准备旧版目录，避免通过新版应用流程时被自动修复。
    fn legacy_levels(&self, levels: Value, default: Value) {
        let mut catalog = self.catalog();
        catalog["models"][0]["supported_reasoning_levels"] = levels;
        catalog["models"][0]["default_reasoning_level"] = default;
        let path = PathBuf::from(self.config()["model_catalog_json"].as_str().unwrap());
        fs::write(path, serde_json::to_vec(&catalog).unwrap()).unwrap();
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
// 验证 GPT 窗口、推理和多代理固定官方值，接口显示名、工具模式与用户选择仍保留。
fn official_windows_and_gpt_image_defaults_preserve_other_capabilities() {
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
    assert_eq!(model["input_modalities"], json!(["text", "image"]));
    assert_eq!(model["default_reasoning_level"], "low");
    assert_eq!(fixture.config()["model_reasoning_effort"], "high");
    assert_eq!(
        model["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    assert_eq!(model["multi_agent_version"], "v2");
    assert_eq!(model["multi_agent_reasoning_effort"], "xhigh");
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
// 验证空推理列表和随后的稀疏响应都不能清除已收录 GPT 的官方档位。
fn official_gpt_restores_levels_for_empty_and_sparse_responses() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{
        "id":"gpt-6-astra", "supported_reasoning_levels":[], "input_modalities":["text"]
    }]));
    assert_eq!(settings.models[0].reasoning_levels.len(), 6);
    let settings = select(settings, "gpt-6-astra", None);
    fixture.apply("company", settings).unwrap();
    let refreshed = fixture.verify(json!([{"id":"gpt-6-astra"}]));
    assert_eq!(refreshed.models[0].reasoning_levels.len(), 6);
    assert!(refreshed.models[0].image_input);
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
// 验证非默认及未收录的 GPT 也启用工具检索，切换主模型并重新应用后不丢失。
fn gpt_tool_search_survives_model_switch_and_catalog_rotation() {
    let fixture = Fixture::new("");
    let rows = json!([
        {"id":"gpt-6.3-astra"},
        {"id":"gpt-future", "tool_mode":"direct", "supports_search_tool":false},
        {"id":"gpt-image-2"},
        {"id":"gpt-5-image"},
        {"id":"deepseek-flash"}
    ]);
    let mut settings = fixture.verify(rows.clone());
    settings.default_model = "gpt-6.3-astra".into();
    for model in &mut settings.models {
        model.selected = true;
    }
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    let entries: std::collections::BTreeMap<_, _> = catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["slug"].as_str().unwrap(), row))
        .collect();
    assert_eq!(entries["gpt-6.3-astra"]["supports_search_tool"], true);
    assert_eq!(entries["gpt-future"]["supports_search_tool"], true);
    assert_eq!(entries["gpt-future"]["tool_mode"], "direct");
    assert!(!entries.contains_key("gpt-image-2"));
    for id in ["gpt-5-image", "deepseek-flash"] {
        assert!(entries[id].get("supports_search_tool").is_none(), "{id}");
    }

    let mut refreshed = fixture.verify(rows);
    refreshed.default_model = "gpt-future".into();
    fixture.apply("company", refreshed).unwrap();
    assert_eq!(fixture.catalog(), catalog);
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
    advanced.remove("serviceTier");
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
        model.as_object_mut().unwrap().remove("serviceTiers");
        model["pendingReasoningUpgrade"] = json!(true);
    }
    fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let refreshed = fixture.verify(json!([{"id":settings.models[0].id}]));
    assert_eq!(refreshed.models[0].context_window, Some(200000));
    assert_eq!(refreshed.models[0].reasoning_levels, vec!["high"]);
    assert_eq!(refreshed.advanced.model_truncation_token_limit, None);
    assert_eq!(refreshed.advanced.tool_output_token_limit, None);
    assert!(refreshed.advanced.service_tier.is_none());
    assert!(refreshed.models[0].service_tiers.is_empty());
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
        fixture.catalog()["models"][0]["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    fixture.legacy_levels(json!([]), Value::Null);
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
// 验证手工清空官方 GPT 档位后复验自动修复，不丢失用户已选的有效推理等级。
fn official_gpt_repairs_empty_catalog_and_keeps_user_selection() {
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
    assert_eq!(refreshed.models[0].reasoning_levels.len(), 6);
    assert_eq!(refreshed.default_reasoning.as_deref(), Some("high"));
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

#[test]
// 验证新用户从服务清单取得默认地址，首次创建可独立更新的配置文件。
fn service_defaults_are_seeded_and_read_from_configuration() {
    let fixture = Fixture::new("");
    let view = fixture.store.view().unwrap();
    assert_eq!(view.services.len(), 3);
    assert_eq!(view.services[0].name, "帕提亚");
    assert_eq!(view.services[0].url, "http://192.168.6.97:8881/v1");
    assert_eq!(view.services[1].name, "西柚");
    assert_eq!(view.services[1].url, "http://172.18.88.3:8080/v1");
    assert_eq!(view.services[2].name, "西柚深圳");
    assert_eq!(view.services[2].url, "http://172.18.86.94:8080/v1");
    let path = fixture.store.data_dir.join("services.json");
    assert_eq!(view.services_path, path.to_string_lossy());
    let custom = r#"[{"name":"新服务","url":"https://example.test/api/"}]"#;
    fs::write(&path, custom).unwrap();
    let view = fixture.store.view().unwrap();
    assert_eq!(view.services.len(), 1);
    assert_eq!(view.settings.base_url, "https://example.test/api");
    assert_eq!(fs::read_to_string(path).unwrap(), custom);
}

#[test]
// 验证空清单、格式错误、非法地址和重复条目明确报错，不重置用户文件。
fn service_invalid_configuration_is_not_overwritten() {
    for text in [
        "not json",
        "[]",
        r#"[{"url":"http://example.test"}]"#,
        r#"[{"name":" ","url":"http://example.test"}]"#,
        r#"[{"name":"a","url":"file:///tmp/key"}]"#,
        r#"[{"name":"a","url":"http://user:secret@example.test"}]"#,
        r#"[{"name":"a","url":"https://example.test/models"}]"#,
        r#"[{"name":"a","url":"http://example.test?key=secret"}]"#,
        r#"[{"name":"a","url":"http://example.test"},{"name":"b","url":"http://example.test/v1/"}]"#,
        r#"[{"name":"a","url":"http://one.test"},{"name":"a","url":"http://two.test"}]"#,
    ] {
        let fixture = Fixture::new("");
        fs::create_dir_all(&fixture.store.data_dir).unwrap();
        let path = fixture.store.data_dir.join("services.json");
        fs::write(&path, text).unwrap();
        let error = fixture
            .store
            .view()
            .err()
            .expect("invalid services must fail");
        assert!(error.contains("services.json"), "{error}");
        assert!(!error.contains("secret"));
        assert_eq!(fs::read_to_string(path).unwrap(), text);
    }
}

#[test]
// 验证服务选择只能来自清单或旧设置，旧自定义地址不会被静默替换。
fn service_selection_preserves_legacy_and_rejects_unknown_targets() {
    let fixture = Fixture::new("");
    let mut settings = fixture.store.view().unwrap().settings;
    settings.base_url = "https://legacy.test/v1".into();
    settings.api_key = "old-key".into();
    fs::write(
        fixture.store.data_dir.join("settings.json"),
        serde_json::to_vec(&json!({"settings":settings})).unwrap(),
    )
    .unwrap();
    assert_eq!(
        fixture.store.view().unwrap().settings.base_url,
        "https://legacy.test/v1"
    );
    assert_eq!(
        fixture.store.connection_url(None).unwrap(),
        "https://legacy.test/v1"
    );
    assert_eq!(
        fixture
            .store
            .connection_url(Some("http://172.18.88.3:8080"))
            .unwrap(),
        "http://172.18.88.3:8080/v1"
    );
    assert!(fixture
        .store
        .connection_url(Some("https://unknown.test"))
        .is_err());
}

#[test]
// 验证切换服务后保存地址与 Key，预览不写配置，应用才更新真实请求地址。
fn service_switch_persists_and_applies_selected_endpoint() {
    let fixture = Fixture::new("");
    let first = select(
        fixture.verify(json!([{"id":"shared-model","input_modalities":["text","image"]}])),
        "shared-model",
        None,
    );
    fixture.apply("company", first).unwrap();
    let before = fs::read(&fixture.store.config_path).unwrap();
    let result = fixture
        .store
        .accept_verified_key(
            "http://172.18.88.3:8080/v1".into(),
            "xiyou-key".into(),
            models::parse_models(br#"{"data":[{"id":"shared-model"}]}"#).unwrap(),
        )
        .unwrap();
    assert_eq!(result.settings.base_url, "http://172.18.88.3:8080/v1");
    assert_eq!(result.settings.api_key, "xiyou-key");
    assert!(!result.settings.models[0].selected);
    assert!(!result.settings.models[0].image_input);
    let settings = select(result.settings, "shared-model", None);
    let preview = fixture.store.preview("company", settings.clone()).unwrap();
    assert!(preview.content.contains("172.18.88.3:8080/v1"));
    assert!(!preview.content.contains("xiyou-key"));
    assert_eq!(fs::read(&fixture.store.config_path).unwrap(), before);
    fixture.apply("company", settings).unwrap();
    assert_eq!(
        fixture.config()["model_providers"]["custom"]["base_url"],
        "http://172.18.88.3:8080/v1"
    );
    assert_eq!(
        fixture.store.view().unwrap().settings.base_url,
        "http://172.18.88.3:8080/v1"
    );
    let saved = fs::read(fixture.store.data_dir.join("settings.json")).unwrap();
    assert!(fixture
        .store
        .accept_verified_key("https://unknown.test".into(), "bad-key".into(), Vec::new())
        .is_err());
    assert_eq!(
        fs::read(fixture.store.data_dir.join("settings.json")).unwrap(),
        saved
    );
}

#[test]
// 通过隔离 HTTP 服务验证真实请求目标，覆盖成功、鉴权失败和响应损坏不覆盖旧设置。
fn service_http_verification_uses_selected_target_and_preserves_failed_settings() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    for (status, body, expected_error) in [
        (200, r#"{"data":[{"id":"test-model"}]}"#, None),
        (
            401,
            r#"{"error":"unauthorized"}"#,
            Some("Key 验证失败（HTTP 401）"),
        ),
        (403, "forbidden", Some("Key 验证失败（HTTP 403）")),
        (404, "not found", Some("模型接口返回 HTTP 404")),
        (429, "slow down", Some("服务请求过多（HTTP 429）")),
        (503, "maintenance", Some("服务暂时不可用（HTTP 503）")),
        (200, "not json", Some("服务没有返回有效的模型 JSON")),
    ] {
        let fixture = Fixture::new("");
        let old = TcpListener::bind("127.0.0.1:0").unwrap();
        old.set_nonblocking(true).unwrap();
        let selected = TcpListener::bind("127.0.0.1:0").unwrap();
        let old_url = format!("http://{}/v1", old.local_addr().unwrap());
        let selected_url = format!("http://{}/v1", selected.local_addr().unwrap());
        fs::create_dir_all(&fixture.store.data_dir).unwrap();
        fs::write(
            fixture.store.data_dir.join("services.json"),
            serde_json::to_vec(&json!([
                {"name":"旧服务","url":old_url}, {"name":"所选服务","url":selected_url}
            ]))
            .unwrap(),
        )
        .unwrap();
        fixture.verify(json!([{"id":"old-model"}]));
        let saved_path = fixture.store.data_dir.join("settings.json");
        let before = fs::read(&saved_path).unwrap();
        // 单次请求的模拟服务有读超时与大小上限，测试不会触及真实服务或凭证。
        let server = std::thread::spawn(move || {
            let (mut stream, _) = selected.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") && request.len() < 16384 {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.extend_from_slice(&byte);
            }
            write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            String::from_utf8(request).unwrap()
        });
        let url = fixture.store.connection_url(Some(&selected_url)).unwrap();
        let result =
            tauri::async_runtime::block_on(models::fetch(url.clone(), "selected-test-key".into()))
                .and_then(|models| {
                    fixture
                        .store
                        .accept_verified_key(url, "selected-test-key".into(), models)
                });
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /v1/models HTTP/1.1\r\n"));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer selected-test-key\r\n"));
        assert_eq!(
            old.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        if let Some(expected) = expected_error {
            let message = result.err().expect("验证应当失败");
            assert!(message.contains(expected), "{message}");
            assert!(!message.contains("selected-test-key"));
            assert_eq!(fs::read(saved_path).unwrap(), before);
        } else {
            assert!(result.is_ok());
            let saved = fixture.store.view().unwrap().settings;
            assert_eq!(saved.base_url, selected_url);
            assert_eq!(saved.api_key, "selected-test-key");
            assert_eq!(saved.models[0].id, "test-model");
        }
    }
}

#[test]
// 明确区分端口拒绝与证书或密钥错误，不把请求头、地址路径拼入用户提示。
fn service_refused_port_reports_connection_failure_without_secrets() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/private-path", listener.local_addr().unwrap());
    drop(listener);
    let message = tauri::async_runtime::block_on(models::fetch(url, "fixture-key".into()))
        .err()
        .expect("已关闭的本机端口应当拒绝连接");
    assert!(message.contains("拒绝连接"), "{message}");
    assert!(
        !message.contains("证书")
            && !message.contains("fixture-key")
            && !message.contains("private-path")
    );
}

#[test]
// 验证有待恢复事务时新地址、Key 和模型只保存在本次验证结果，不干扰备份恢复。
fn service_pending_recovery_keeps_verified_connection_together() {
    let fixture = Fixture::new("");
    fixture.verify(json!([{"id":"old-model"}]));
    let path = fixture.store.data_dir.join("settings.json");
    let before = fs::read(&path).unwrap();
    let journal = fixture.store.data_dir.join("session-backups/pending");
    fs::create_dir_all(&journal).unwrap();
    fs::write(
        journal.join("journal.json"),
        r#"{"state":"prepared","files":[],"databases":[]}"#,
    )
    .unwrap();
    let result = fixture
        .store
        .accept_verified_key(
            "http://172.18.88.3:8080/v1".into(),
            "pending-test-key".into(),
            models::parse_models(br#"{"data":[{"id":"new-model"}]}"#).unwrap(),
        )
        .unwrap();
    assert!(!result.persisted);
    assert!(result.warning.unwrap().contains("暂不写入"));
    assert_eq!(result.settings.base_url, "http://172.18.88.3:8080/v1");
    assert_eq!(result.settings.api_key, "pending-test-key");
    assert_eq!(result.settings.models[0].id, "new-model");
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
// 验证同地址保留自定义参数，跨地址不把旧服务查询参数或非标准鉴权头带给新服务。
fn service_switch_removes_target_bound_headers_and_query_parameters() {
    for target in ["http://192.168.6.97:8881/v1", "http://172.18.88.3:8080/v1"] {
        let fixture = Fixture::new(
            r#"
model_provider = "custom"
[model_providers.custom]
base_url = "http://192.168.6.97:8881/v1"
request_max_retries = 4
query_params = { api_key = "old-service-secret" }
http_headers = { "X-Auth-Token" = "old-service-token", "X-Tenant" = "old-tenant" }
"#,
        );
        let settings = fixture
            .store
            .accept_verified_key(
                target.into(),
                "target-test-key".into(),
                models::parse_models(br#"{"data":[{"id":"test-model"}]}"#).unwrap(),
            )
            .unwrap()
            .settings;
        fixture
            .apply("company", select(settings, "test-model", None))
            .unwrap();
        let config = fixture.config();
        let provider = &config["model_providers"]["custom"];
        assert_eq!(provider["request_max_retries"], 4);
        assert_eq!(provider["experimental_bearer_token"], "target-test-key");
        assert_eq!(
            provider["http_headers"]["x-openai-actor-authorization"],
            "codex-relay-image-generation"
        );
        if target == "http://192.168.6.97:8881/v1" {
            assert_eq!(provider["query_params"]["api_key"], "old-service-secret");
            assert_eq!(
                provider["http_headers"]["X-Auth-Token"],
                "old-service-token"
            );
        } else {
            assert!(provider.get("query_params").is_none());
            assert!(provider["http_headers"].get("X-Auth-Token").is_none());
            assert!(provider["http_headers"].get("X-Tenant").is_none());
        }
    }
}

#[test]
// 模拟设置已写入但事务未完成的崩溃，验证实际恢复后仍持久化本次验证的新地址、Key 和模型。
fn service_transaction_recovery_preserves_verified_connection_and_restores_baseline() {
    let fixture = Fixture::new("");
    fixture.verify(json!([{"id":"old-model"}]));
    let settings_path = fixture.store.data_dir.join("settings.json");
    let mut interrupted: Value =
        serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    interrupted["settings"]["apiKey"] = json!("interrupted-key");
    interrupted["officialBaseline"] = json!("model = 'interrupted-model'");
    let mut transaction = crate::sessions::Migration::new(&fixture.store.data_dir).unwrap();
    transaction
        .stage(&settings_path, &serde_json::to_vec(&interrupted).unwrap())
        .unwrap();
    let (_, backup) = transaction.commit().unwrap();
    // 回到文件已提交、完成标志尚未保存的时刻，使用真实事务备份而不是伪造校验值。
    let journal_path = backup.join("journal.json");
    let mut journal: Value = serde_json::from_slice(&fs::read(&journal_path).unwrap()).unwrap();
    journal["state"] = json!("prepared");
    fs::write(&journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();
    let verified = fixture
        .store
        .accept_verified_key(
            "http://172.18.88.3:8080/v1".into(),
            "new-verified-key".into(),
            models::parse_models(br#"{"data":[{"id":"new-model"}]}"#).unwrap(),
        )
        .unwrap()
        .settings;
    let settings_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(fixture.store.data_dir.join("settings.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&settings_lock).unwrap();
    let _writer_guard = crate::sessions::lock_idle_home(&fixture.store.codex_home).unwrap();
    fixture.store.recover_verified_settings(&verified).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(settings_path).unwrap()).unwrap();
    assert_eq!(saved["settings"], serde_json::to_value(&verified).unwrap());
    assert!(saved["officialBaseline"].is_null());
    let journal: Value = serde_json::from_slice(&fs::read(journal_path).unwrap()).unwrap();
    assert_eq!(journal["state"], "rolled_back");
}

#[test]
// 验证 6.3 缺失或空档位沿用兼容规则，使用官方七档、默认值与精确窗口。
fn astra63_empty_reasoning_receives_official_capabilities() {
    for row in [
        json!({"id":"gpt-6.3-astra"}),
        json!({"id":"gpt-6.3-astra", "supported_reasoning_levels":[]}),
    ] {
        let fixture = Fixture::new("");
        let settings = fixture.verify(json!([row]));
        assert_eq!(
            settings.models[0].reasoning_levels,
            [
                "low",
                "medium",
                "high",
                "xhigh",
                "max",
                "ultra",
                "persistent"
            ]
        );
        assert!(settings.models[0].reasoning_levels_known);
        let settings = select(settings, "gpt-6.3-astra", None);
        fixture.apply("company", settings).unwrap();
        let model = &fixture.catalog()["models"][0];
        assert_eq!(model["default_reasoning_level"], "low");
        assert_eq!(
            model["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            7
        );
        assert_eq!(model["context_window"], 272000);
        assert_eq!(model["max_context_window"], 872000);
        assert_eq!(model["multi_agent_version"], "v2");
        assert_eq!(model["multi_agent_reasoning_effort"], "xhigh");
        assert_eq!(model["truncation_policy"]["limit"], 10000);
        assert!(fixture.config().get("model_reasoning_effort").is_none());
    }
}

#[test]
// 验证七档均可写入真实配置，非法档位拒绝且不改动已保存配置。
fn astra63_reasoning_choices_are_applied_and_validated() {
    let fixture = Fixture::new("");
    for effort in [
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ] {
        let settings = select(
            fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
            "gpt-6.3-astra",
            Some(effort),
        );
        fixture.apply("company", settings).unwrap();
        assert_eq!(fixture.config()["model_reasoning_effort"], effort);
    }
    let before = fs::read(&fixture.store.config_path).unwrap();
    let settings = select(
        fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
        "gpt-6.3-astra",
        Some("invalid"),
    );
    assert!(fixture.apply("company", settings).is_err());
    assert_eq!(fs::read(&fixture.store.config_path).unwrap(), before);
}

#[test]
// 验证 6.3 覆盖接口的残缺档位和目录默认值，保留用户选择和工具能力。
fn astra63_declared_reasoning_uses_official_levels_and_default() {
    let fixture = Fixture::new("");
    let settings = fixture.verify(
        json!([{"id":"gpt-6.3-astra", "supported_reasoning_levels":["high","max"],
        "default_reasoning_level":"max", "input_modalities":["text"], "tool_mode":"direct"}]),
    );
    assert_eq!(
        settings.models[0].reasoning_levels,
        [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent"
        ]
    );
    assert_eq!(
        settings.models[0].default_reasoning_level.as_deref(),
        Some("low")
    );
    assert!(settings.models[0].image_input);
    assert_eq!(settings.models[0].tool_mode.as_deref(), Some("direct"));
    fixture
        .apply("company", select(settings, "gpt-6.3-astra", Some("max")))
        .unwrap();
    let refreshed = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    assert_eq!(
        refreshed.models[0].reasoning_levels,
        [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent"
        ]
    );
    assert_eq!(refreshed.default_reasoning.as_deref(), Some("max"));
}

#[test]
// 验证旧版保存的空目录可升级补齐，复验保留所选档位且不影响其他型号。
fn astra63_legacy_empty_catalog_is_completed_without_affecting_other_models() {
    let fixture = Fixture::new("");
    let mut settings = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    settings.models[0].reasoning_levels.clear();
    settings.models[0].reasoning_levels_known = false;
    settings.models[0].default_reasoning_level = None;
    let settings = select(settings, "gpt-6.3-astra", None);
    fixture.apply("company", settings).unwrap();
    assert_eq!(
        fixture.catalog()["models"][0]["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    fixture.legacy_levels(json!([]), Value::Null);
    let refreshed = fixture.verify(
        json!([{"id":"gpt-6.3-astra"}, {"id":"gpt-6.3-astra-preview"}, {"id":"gpt-6.3-sol"}]),
    );
    assert_eq!(
        refreshed
            .models
            .iter()
            .find(|model| model.id == "gpt-6.3-astra")
            .unwrap()
            .reasoning_levels
            .len(),
        7
    );
    assert!(refreshed
        .models
        .iter()
        .filter(|model| model.id != "gpt-6.3-astra")
        .all(|model| model.reasoning_levels.is_empty()));
    fixture
        .apply("company", select(refreshed, "gpt-6.3-astra", Some("ultra")))
        .unwrap();
    let refreshed = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    assert_eq!(refreshed.default_reasoning.as_deref(), Some("ultra"));
}

#[test]
// 验证升级保留自定义名称、地址、顺序及已保存的连接和 Key，只追加一次深圳服务。
fn shenzhen_service_upgrade_preserves_custom_entries_and_saved_connection() {
    let fixture = Fixture::new("");
    fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    let before_settings = fs::read(fixture.store.data_dir.join("settings.json")).unwrap();
    let path = fixture.store.data_dir.join("services.json");
    let original = json!([
        {"name":"我的服务", "url":"https://example.test/custom/", "region":"自定义备注"},
        {"name":"西柚", "url":"http://172.18.88.3:8080"}
    ]);
    fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
    let marker = fixture
        .store
        .data_dir
        .join("services-shenzhen-v1.0.9.applied");
    if marker.exists() {
        fs::remove_file(&marker).unwrap();
    }
    let view = fixture.store.view().unwrap();
    assert_eq!(view.services.len(), 3);
    assert_eq!(view.services[0].name, "我的服务");
    assert_eq!(view.services[1].url, "http://172.18.88.3:8080/v1");
    assert_eq!(view.services[2].name, "西柚深圳");
    assert_eq!(view.services[2].url, "http://172.18.86.94:8080/v1");
    assert_eq!(
        fixture
            .store
            .connection_url(Some("http://172.18.86.94:8080/"))
            .unwrap(),
        "http://172.18.86.94:8080/v1"
    );
    let stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(stored[0], original[0]);
    assert_eq!(stored[1], original[1]);
    assert_eq!(
        fs::read(fixture.store.data_dir.join("settings.json")).unwrap(),
        before_settings
    );
    let after = fs::read(&path).unwrap();
    fixture.store.view().unwrap();
    assert_eq!(fs::read(&path).unwrap(), after);
    // 已完成补齐后仍允许用户自行移除，后续启动不再次强加。
    fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(fixture.store.view().unwrap().services.len(), 2);
}

#[test]
// 验证同名或等价地址已存在时不重复添加，也不改写用户维护的服务项目。
fn shenzhen_service_upgrade_respects_existing_name_or_address() {
    for entry in [
        json!({"name":"深圳自定义名称", "url":"http://172.18.86.94:8080/v1/"}),
        json!({"name":"西柚深圳", "url":"https://custom.test/v1"}),
    ] {
        let fixture = Fixture::new("");
        fs::create_dir_all(&fixture.store.data_dir).unwrap();
        let path = fixture.store.data_dir.join("services.json");
        let original = serde_json::to_vec(&json!([entry])).unwrap();
        fs::write(&path, &original).unwrap();
        assert_eq!(fixture.store.view().unwrap().services.len(), 1);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
// 验证损坏的清单不会消耗升级标记，修复后仍能补齐深圳服务。
fn shenzhen_service_upgrade_waits_for_valid_configuration() {
    let fixture = Fixture::new("");
    fs::create_dir_all(&fixture.store.data_dir).unwrap();
    let path = fixture.store.data_dir.join("services.json");
    let marker = fixture
        .store
        .data_dir
        .join("services-shenzhen-v1.0.9.applied");
    fs::write(&path, "invalid JSON").unwrap();
    assert!(fixture.store.view().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "invalid JSON");
    assert!(!marker.exists());
    fs::write(&path, r#"[{"name":"旧服务","url":"https://legacy.test"}]"#).unwrap();
    let view = fixture.store.view().unwrap();
    assert_eq!(view.services.len(), 2);
    assert_eq!(view.services[1].url, "http://172.18.86.94:8080/v1");
    assert!(marker.is_file());
}

#[test]
// 验证升级标记无法读取时明确失败，不在状态未知时覆盖服务清单。
fn shenzhen_service_upgrade_reports_marker_read_failure() {
    let fixture = Fixture::new("");
    fs::create_dir_all(&fixture.store.data_dir).unwrap();
    let path = fixture.store.data_dir.join("services.json");
    let original = r#"[{"name":"旧服务","url":"https://legacy.test"}]"#;
    fs::write(&path, original).unwrap();
    fs::create_dir(
        fixture
            .store
            .data_dir
            .join("services-shenzhen-v1.0.9.applied"),
    )
    .unwrap();
    assert!(fixture.store.view().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
// 验证升级按原文保留未知字段的大整数与高精度小数，避免重序列化损坏用户数据。
fn shenzhen_service_upgrade_preserves_raw_numeric_fields() {
    let fixture = Fixture::new("");
    fs::create_dir_all(&fixture.store.data_dir).unwrap();
    let path = fixture.store.data_dir.join("services.json");
    let entry = r#"{"name":"自定义","url":"https://custom.test","id":18446744073709551617,"weight":0.12345678901234567890123456789}"#;
    fs::write(&path, format!("[{entry}]")).unwrap();
    assert_eq!(fixture.store.view().unwrap().services.len(), 2);
    let stored = fs::read_to_string(&path).unwrap();
    let entries: Vec<Box<serde_json::value::RawValue>> = serde_json::from_str(&stored).unwrap();
    assert_eq!(entries[0].get(), entry);
}

#[test]
// 验证 GPT 的图片默认值覆盖缺失、空列表和旧文字目录，非 GPT 继续采用已知能力。
fn image_defaults_cover_sparse_and_legacy_metadata() {
    for row in [
        json!({"id":"gpt-future"}),
        json!({"id":"gpt-future", "input_modalities":[]}),
        json!({"id":"gpt-future", "input_modalities":["text"]}),
    ] {
        let fixture = Fixture::new("");
        let settings = select(fixture.verify(json!([row])), "gpt-future", None);
        fixture.apply("company", settings).unwrap();
        let mut catalog = fixture.catalog();
        catalog["models"][0]["input_modalities"] = json!(["text"]);
        let path = PathBuf::from(fixture.config()["model_catalog_json"].as_str().unwrap());
        fs::write(path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        let settings = fixture.verify(json!([{"id":"gpt-future"}]));
        assert!(settings.models[0].image_input);
        assert_eq!(settings.models[0].image_input_override, None);
    }
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([
        {"id":"other-unknown"},
        {"id":"other-text", "input_modalities":["text"]},
        {"id":"other-image", "input_modalities":["text","image"]}
    ]));
    assert!(
        !settings
            .models
            .iter()
            .find(|model| model.id == "other-unknown")
            .unwrap()
            .image_input
    );
    assert!(
        !settings
            .models
            .iter()
            .find(|model| model.id == "other-text")
            .unwrap()
            .image_input
    );
    assert!(
        settings
            .models
            .iter()
            .find(|model| model.id == "other-image")
            .unwrap()
            .image_input
    );
}

#[test]
// 验证手动开关进入实际目录并在重新打开、接口刷新后保持，官方配置不受影响。
fn image_overrides_persist_and_control_generated_catalog() {
    let fixture = Fixture::new("model = 'official-model'\n");
    let mut settings = fixture.verify(json!([
        {"id":"gpt-future", "input_modalities":["text","image"]},
        {"id":"other-text", "input_modalities":["text"]}
    ]));
    crate::apply_image_overrides(
        &mut settings,
        Some([("gpt-future".into(), false), ("other-text".into(), true)].into()),
    )
    .unwrap();
    settings
        .models
        .iter_mut()
        .for_each(|model| model.selected = true);
    settings.default_model = "gpt-future".into();
    let before = fs::read(&fixture.store.config_path).unwrap();
    let before_settings = fs::read(fixture.store.data_dir.join("settings.json")).unwrap();
    fixture.store.preview("company", settings.clone()).unwrap();
    assert_eq!(fs::read(&fixture.store.config_path).unwrap(), before);
    assert_eq!(
        fs::read(fixture.store.data_dir.join("settings.json")).unwrap(),
        before_settings
    );
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    assert_eq!(catalog["models"][0]["input_modalities"], json!(["text"]));
    assert_eq!(
        catalog["models"][1]["input_modalities"],
        json!(["text", "image"])
    );
    let reopened = fixture.store.view().unwrap().settings;
    assert_eq!(reopened.models[0].image_input_override, Some(false));
    assert_eq!(reopened.models[1].image_input_override, Some(true));
    for rows in [
        json!([{"id":"gpt-future"}, {"id":"other-text"}]),
        json!([{"id":"gpt-future", "input_modalities":["text","image"]},
               {"id":"other-text", "input_modalities":["text"]}]),
    ] {
        let refreshed = fixture.verify(rows);
        assert!(!refreshed.models[0].image_input);
        assert!(refreshed.models[1].image_input);
        fixture.apply("company", refreshed).unwrap();
        assert_eq!(fixture.catalog(), catalog);
    }
    fixture.apply("official", reopened).unwrap();
    assert_eq!(fixture.config()["model"], "official-model");
    assert!(fixture.config().get("model_catalog_json").is_none());
}

#[test]
// 验证无覆盖参数兼容旧调用、空覆盖不重置选择，未知模型和非布尔值被拒绝。
fn image_override_validation_preserves_existing_contract() {
    let fixture = Fixture::new("");
    let mut settings = fixture.verify(json!([{"id":"gpt-future"}]));
    crate::apply_image_overrides(&mut settings, Some([("gpt-future".into(), false)].into()))
        .unwrap();
    crate::apply_image_overrides(&mut settings, None).unwrap();
    crate::apply_image_overrides(&mut settings, Some(Default::default())).unwrap();
    assert_eq!(settings.models[0].image_input_override, Some(false));
    assert!(crate::apply_image_overrides(
        &mut settings,
        Some([("gpt-future".into(), true), ("unknown".into(), true)].into())
    )
    .is_err());
    assert!(!settings.models[0].image_input);
    assert!(
        serde_json::from_value::<std::collections::BTreeMap<String, bool>>(
            json!({"gpt-future":"true"})
        )
        .is_err()
    );
}

#[test]
// 验证切换服务不会继承同名模型的手动图片选择。
fn image_overrides_do_not_cross_services() {
    let fixture = Fixture::new("");
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-future"}])),
        "gpt-future",
        None,
    );
    crate::apply_image_overrides(&mut settings, Some([("gpt-future".into(), false)].into()))
        .unwrap();
    fixture.apply("company", settings).unwrap();
    let rows = models::parse_models(br#"{"data":[{"id":"gpt-future"}]}"#).unwrap();
    let result = fixture
        .store
        .accept_verified_key(
            "http://172.18.86.94:8080/v1".into(),
            "another-test-key".into(),
            rows,
        )
        .unwrap();
    assert!(result.settings.models[0].image_input);
    assert_eq!(result.settings.models[0].image_input_override, None);
}

#[test]
// 新安装、旧设置和旧预览参数都默认启用 WS，非法取值不能被当成开关。
fn websockets_default_on_for_new_and_legacy_settings() {
    assert!(config::Settings::default().advanced.supports_websockets);
    for advanced in [None, Some(json!({"preserveLogin": true}))] {
        let mut settings = serde_json::to_value(config::Settings::default()).unwrap();
        settings.as_object_mut().unwrap().remove("advanced");
        if let Some(advanced) = advanced {
            settings["advanced"] = advanced;
        }
        let restored: config::Settings = serde_json::from_value(settings).unwrap();
        assert!(restored.advanced.supports_websockets);
    }
    for invalid in [json!("false"), json!(0), json!(null)] {
        assert!(serde_json::from_value::<config::Advanced>(json!({
            "supportsWebsockets": invalid
        }))
        .is_err());
    }
}

#[test]
// 公司预览与应用只改变 custom 的 WS 能力，同服务复验保持选择，切回官方恢复原配置。
fn websockets_preview_apply_and_restore_only_custom() {
    let fixture = Fixture::new(
        "model_provider = 'openai'\n[model_providers.custom]\nsupports_websockets = false\n[model_providers.codex_relay_company]\nsupports_websockets = false\n",
    );
    let original = fixture.config();
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    assert!(settings.advanced.supports_websockets);
    for enabled in [true, false, true] {
        let before = fixture.config();
        settings.advanced.supports_websockets = enabled;
        let preview = fixture.store.preview("company", settings.clone()).unwrap();
        let preview: Value = toml_edit::de::from_str(&preview.content).unwrap();
        assert_eq!(fixture.config(), before);
        fixture.apply("company", settings.clone()).unwrap();
        for doc in [preview, fixture.config()] {
            assert_eq!(doc["model_provider"], "custom");
            let custom = &doc["model_providers"]["custom"];
            assert_eq!(custom["supports_websockets"], enabled);
            assert_eq!(custom["wire_api"], "responses");
            assert_eq!(custom["base_url"], settings.base_url);
            assert_eq!(
                doc["model_providers"][config::LEGACY_PROVIDER],
                original["model_providers"][config::LEGACY_PROVIDER]
            );
        }
        assert_eq!(
            fixture
                .store
                .view()
                .unwrap()
                .settings
                .advanced
                .supports_websockets,
            enabled
        );
        settings = fixture.verify(json!([{"id":"gpt-6-astra"}]));
        assert_eq!(settings.advanced.supports_websockets, enabled);
    }
    fixture.apply("official", settings).unwrap();
    assert_eq!(fixture.config(), original);
}

#[test]
// 旧服务手动关闭 WS 不应改变新服务的默认传输方式。
fn websockets_reset_on_service_change() {
    let fixture = Fixture::new("");
    let mut settings = select(fixture.verify(json!([{"id":"other"}])), "other", None);
    settings.advanced.supports_websockets = false;
    fixture.apply("company", settings).unwrap();
    let url = fixture.store.view().unwrap().services[1].url.clone();
    let models = models::parse_models(br#"{"data":[{"id":"other"}]}"#).unwrap();
    let result = fixture
        .store
        .accept_verified_key(url, "new-test-key".into(), models)
        .unwrap();
    assert!(result.persisted);
    assert!(result.settings.advanced.supports_websockets);
    assert_eq!(
        fixture.config()["model_providers"]["custom"]["supports_websockets"],
        false
    );
}

#[test]
// 验证新用户和缺少新字段的旧设置都默认不启用保留登录，非法值不会被当作开启。
fn preserve_login_defaults_off_and_remains_compatible() {
    assert!(!config::Settings::default().advanced.preserve_login);
    assert!(
        !serde_json::from_value::<config::Advanced>(json!({}))
            .unwrap()
            .preserve_login
    );
    for invalid in [json!(null), json!(1), json!("true")] {
        assert!(serde_json::from_value::<config::Advanced>(json!({
            "preserveLogin": invalid
        }))
        .is_err());
    }
    let fixture = Fixture::new("");
    let settings = fixture.verify(json!([{"id":"gpt-6-astra"}]));
    let path = fixture.store.data_dir.join("settings.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    saved["settings"]["advanced"]
        .as_object_mut()
        .unwrap()
        .remove("preserveLogin");
    fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let settings = select(settings, "gpt-6-astra", None);
    assert!(
        !fixture
            .store
            .view()
            .unwrap()
            .settings
            .advanced
            .preserve_login
    );
    fixture.apply("company", settings).unwrap();
    assert_eq!(
        fixture.config()["model_providers"][config::PROVIDER]["requires_openai_auth"],
        false
    );
}

#[test]
// 验证登录开关独立于远程压缩，预览不写文件，应用始终保留公司 Key 和原始登录文件。
fn preserve_login_applies_and_previews_without_modifying_auth() {
    for preserve in [false, true] {
        for remote in [false, true] {
            let fixture = Fixture::new("[mcp_servers.local]\ncommand = \"local-tool\"\n");
            let auth_path = fixture.store.codex_home.join("auth.json");
            let auth =
                br#"{"tokens":{"access_token":"official-test-only"},"extra":"preserve-exactly"}"#;
            fs::write(&auth_path, auth).unwrap();
            let mut settings = select(
                fixture.verify(json!([{"id":"gpt-future"}])),
                "gpt-future",
                None,
            );
            settings.advanced.preserve_login = preserve;
            settings.advanced.remote_compaction = remote;
            let original = fs::read(&fixture.store.config_path).unwrap();
            let saved = fs::read(fixture.store.data_dir.join("settings.json")).unwrap();
            let preview = fixture.store.preview("company", settings.clone()).unwrap();
            let content: Value = toml_edit::de::from_str(&preview.content).unwrap();
            let provider = &content["model_providers"][config::PROVIDER];
            assert_eq!(provider["requires_openai_auth"], preserve);
            assert!(!preview.content.contains("local-test-key"));
            assert!(!preview.content.contains("official-test-only"));
            assert_eq!(fs::read(&fixture.store.config_path).unwrap(), original);
            assert_eq!(
                fs::read(fixture.store.data_dir.join("settings.json")).unwrap(),
                saved
            );
            assert!(!fixture.store.data_dir.join("models-a.json").exists());
            assert!(!fixture.store.data_dir.join("session-backups").exists());
            fixture.apply("company", settings).unwrap();
            let config = fixture.config();
            let provider = &config["model_providers"][config::PROVIDER];
            assert_eq!(provider["requires_openai_auth"], preserve);
            assert_eq!(provider["experimental_bearer_token"], "local-test-key");
            assert_eq!(
                provider["capabilities"]["remote_compaction"],
                if remote { "v2" } else { "unsupported" }
            );
            assert_eq!(config["mcp_servers"]["local"]["command"], "local-tool");
            assert_eq!(fs::read(&auth_path).unwrap(), auth);
            assert_eq!(
                fixture
                    .store
                    .view()
                    .unwrap()
                    .settings
                    .advanced
                    .preserve_login,
                preserve
            );
            assert_eq!(
                fixture
                    .verify(json!([{"id":"gpt-future"}]))
                    .advanced
                    .preserve_login,
                preserve
            );
        }
    }
}

#[test]
// 验证取消保留登录恢复旧公司模式，切回官方还原原 Provider，登录文件始终不变。
fn preserve_login_can_be_disabled_and_official_config_restored() {
    let fixture = Fixture::new("model_provider = \"openai\"\nmodel = \"official-model\"\n[model_providers.custom]\nname = \"existing\"\nrequires_openai_auth = true\n");
    let original = fixture.config();
    let auth_path = fixture.store.codex_home.join("auth.json");
    let auth = br#"{"auth_mode":"chatgpt","tokens":{"access_token":"official-test-only"}}"#;
    fs::write(&auth_path, auth).unwrap();
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    settings.advanced.preserve_login = true;
    fixture.apply("company", settings.clone()).unwrap();
    assert_eq!(
        fixture.config()["model_providers"][config::PROVIDER]["requires_openai_auth"],
        true
    );
    settings.advanced.preserve_login = false;
    fixture.apply("company", settings.clone()).unwrap();
    assert_eq!(
        fixture.config()["model_providers"][config::PROVIDER]["requires_openai_auth"],
        false
    );
    assert!(
        !fixture
            .store
            .view()
            .unwrap()
            .settings
            .advanced
            .preserve_login
    );
    fixture.apply("official", settings).unwrap();
    assert_eq!(fixture.config(), original);
    assert_eq!(fs::read(auth_path).unwrap(), auth);
}

#[test]
// 验证登录文件缺失或损坏时不创建、不解析或覆盖它，由用户先在 Codex 完成官方登录。
fn preserve_login_does_not_create_or_repair_auth() {
    for auth in [None, Some(b"not-json".as_slice())] {
        let fixture = Fixture::new("");
        let auth_path = fixture.store.codex_home.join("auth.json");
        if let Some(bytes) = auth {
            fs::write(&auth_path, bytes).unwrap();
        }
        let mut settings = select(
            fixture.verify(json!([{"id":"gpt-6-astra"}])),
            "gpt-6-astra",
            None,
        );
        settings.advanced.preserve_login = true;
        fixture.apply("company", settings).unwrap();
        assert_eq!(fs::read(&auth_path).ok().as_deref(), auth);
    }
}

#[test]
// 验证强制 API 登录策略与保留官方登录冲突时明确拒绝，不改配置、设置或官方凭据。
fn preserve_login_rejects_forced_api_login_without_writes() {
    let fixture = Fixture::new("forced_login_method = \"api\"\n");
    let settings = select(
        fixture.verify(json!([{"id":"gpt-6-astra"}])),
        "gpt-6-astra",
        None,
    );
    let original = fs::read(&fixture.store.config_path).unwrap();
    let saved = fs::read(fixture.store.data_dir.join("settings.json")).unwrap();
    let mut enabled = settings.clone();
    enabled.advanced.preserve_login = true;
    assert!(fixture
        .store
        .preview("company", enabled.clone())
        .err()
        .unwrap()
        .contains("forced_login_method"));
    assert!(fixture
        .apply("company", enabled)
        .unwrap_err()
        .contains("forced_login_method"));
    assert_eq!(fs::read(&fixture.store.config_path).unwrap(), original);
    assert_eq!(
        fs::read(fixture.store.data_dir.join("settings.json")).unwrap(),
        saved
    );
    assert!(!fixture.store.codex_home.join("auth.json").exists());
    assert!(!fixture.store.data_dir.join("session-backups").exists());
    fixture.apply("company", settings).unwrap();
    assert_eq!(fixture.config()["forced_login_method"], "api");
}

#[test]
// 验证接口和旧目录接受两种 persistent 表达，非法值不进入可选档位。
fn persistent_reasoning_survives_api_and_catalog_parsing() {
    for levels in [
        json!(["high", "persistent", "disabled", "invalid"]),
        json!([{"effort":"high"}, {"effort":"persistent"}, {"effort":"disabled"}, {}]),
    ] {
        let row = json!({"id":"company-model", "supported_reasoning_levels":levels,
            "default_reasoning_level":"persistent"});
        let models =
            models::parse_models(&serde_json::to_vec(&json!({"data":[row]})).unwrap()).unwrap();
        assert_eq!(models[0].reasoning_levels, ["high", "persistent"]);
        assert_eq!(
            models[0].default_reasoning_level.as_deref(),
            Some("persistent")
        );
        let imported = models::parse_catalog(
            &json!({"models":[{
                "slug":"company-model", "supported_reasoning_levels":levels,
                "default_reasoning_level":"persistent"
            }]})
            .to_string(),
        )
        .unwrap();
        assert_eq!(imported[0].reasoning_levels, models[0].reasoning_levels);
        assert_eq!(
            imported[0].default_reasoning_level,
            models[0].default_reasoning_level
        );
    }
}

#[test]
// 验证持续模式从选择到落盘、重开复验均保持，公司认证和图片能力不要求登录。
fn persistent_company_config_survives_reopen_without_login() {
    let fixture = Fixture::new("");
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
        "gpt-6.3-astra",
        Some("persistent"),
    );
    settings.advanced.subagent_reasoning = Some("persistent".into());
    fixture.apply("company", settings).unwrap();
    let config = fixture.config();
    assert_eq!(config["model_reasoning_effort"], "persistent");
    assert_eq!(
        config["agents"]["default_subagent_reasoning_effort"],
        "persistent"
    );
    assert_eq!(
        config["model_providers"]["custom"]["requires_openai_auth"],
        false
    );
    assert_eq!(
        config["model_providers"]["custom"]["experimental_bearer_token"],
        "local-test-key"
    );
    assert_eq!(config["features"]["image_generation"], true);
    assert_eq!(
        fixture.catalog()["models"][0]["input_modalities"],
        json!(["text", "image"])
    );
    assert!(!fixture.store.codex_home.join("auth.json").exists());
    let reopened = fixture.store.view().unwrap().settings;
    assert_eq!(reopened.default_reasoning.as_deref(), Some("persistent"));
    assert!(!reopened.advanced.preserve_login);
    let refreshed = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    assert_eq!(refreshed.default_reasoning.as_deref(), Some("persistent"));
    assert_eq!(
        refreshed.advanced.subagent_reasoning.as_deref(),
        Some("persistent")
    );
    fixture.apply("company", refreshed).unwrap();
    assert_eq!(fixture.config()["model_reasoning_effort"], "persistent");
    let imported = models::parse_catalog(&fixture.catalog().to_string()).unwrap();
    assert!(imported[0]
        .reasoning_levels
        .iter()
        .any(|level| level == "persistent"));
}

#[test]
// 验证旧自动六档在有无已应用目录时均可升级，保留用户选择并支持重复复验。
fn astra63_legacy_six_levels_upgrade_on_sparse_refresh() {
    for applied in [false, true] {
        let fixture = Fixture::new("");
        let mut settings = select(
            fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
            "gpt-6.3-astra",
            Some("ultra"),
        );
        let model = &mut settings.models[0];
        model.official_metadata = false;
        model.reasoning_levels = ["low", "medium", "high", "xhigh", "max", "ultra"]
            .map(str::to_string)
            .to_vec();
        model.default_reasoning_level = Some("medium".into());
        if applied {
            fixture.apply("company", settings).unwrap();
            fixture.legacy_levels(
                json!(["low", "medium", "high", "xhigh", "max", "ultra"]),
                json!("medium"),
            );
        } else {
            let path = fixture.store.data_dir.join("settings.json");
            let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            saved["settings"] = serde_json::to_value(settings).unwrap();
            fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
        }
        for _ in 0..2 {
            let settings = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
            assert!(settings.models[0]
                .reasoning_levels
                .iter()
                .any(|level| level == "persistent"));
            assert_eq!(
                settings.models[0].default_reasoning_level.as_deref(),
                Some("low")
            );
            assert_eq!(settings.default_reasoning.as_deref(), Some("ultra"));
            // 复验会先保存设置而不应用目录，再次打开不能被尚未替换的六档目录降级。
            let settings = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
            assert!(settings.models[0]
                .reasoning_levels
                .iter()
                .any(|level| level == "persistent"));
            fixture.apply("company", settings).unwrap();
        }
    }
}

#[test]
// 验证接口、手工目录和已保存的档位统一按官方表修复，不重置用户选择。
fn astra63_forces_persistent_from_api_catalog_and_saved_settings() {
    for scenario in ["api", "catalog", "new_saved"] {
        let fixture = Fixture::new("");
        let mut settings = select(
            fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
            "gpt-6.3-astra",
            Some("high"),
        );
        let levels = json!(["low", "medium", "high", "xhigh", "max", "ultra"]);
        settings.models[0].official_metadata = scenario == "new_saved";
        settings.models[0].reasoning_levels = serde_json::from_value(levels.clone()).unwrap();
        settings.models[0].default_reasoning_level = Some("medium".into());
        fixture.apply("company", settings).unwrap();
        if scenario == "catalog" {
            let mut catalog = fixture.catalog();
            catalog["models"][0]["supported_reasoning_levels"] = json!([{"effort":"high"}]);
            catalog["models"][0]["default_reasoning_level"] = json!("high");
            let path = fixture.config()["model_catalog_json"]
                .as_str()
                .unwrap()
                .to_string();
            fs::write(path, serde_json::to_vec(&catalog).unwrap()).unwrap();
        }
        let response = if scenario == "api" {
            json!([{"id":"gpt-6.3-astra", "supported_reasoning_levels":levels}])
        } else {
            json!([{"id":"gpt-6.3-astra"}])
        };
        let settings = fixture.verify(response);
        let expected = [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent",
        ];
        assert_eq!(settings.models[0].reasoning_levels, expected);
        assert_eq!(
            settings.models[0].default_reasoning_level.as_deref(),
            Some("low")
        );
        assert_eq!(settings.default_reasoning.as_deref(), Some("high"));
        fixture.apply("company", settings).unwrap();
        let refreshed = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
        assert_eq!(refreshed.models[0].reasoning_levels, expected);
    }
}

#[test]
// 验证回退至手工旧目录后，复验恢复官方默认值及持续模式。
fn astra63_catalog_edits_restore_defaults_and_persistent() {
    let fixture = Fixture::new("");
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
        "gpt-6.3-astra",
        Some("high"),
    );
    settings.models[0].official_metadata = false;
    settings.models[0].reasoning_levels = ["low", "medium", "high", "xhigh", "max", "ultra"]
        .map(str::to_string)
        .to_vec();
    settings.models[0].default_reasoning_level = Some("medium".into());
    fixture.apply("company", settings).unwrap();
    fixture.legacy_levels(
        json!(["low", "medium", "high", "xhigh", "max", "ultra"]),
        json!("medium"),
    );
    let legacy_catalog = fixture.catalog();
    let settings = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    fixture.apply("company", settings).unwrap();
    let catalog_path = fixture.config()["model_catalog_json"]
        .as_str()
        .unwrap()
        .to_string();
    fs::write(catalog_path, serde_json::to_vec(&legacy_catalog).unwrap()).unwrap();
    let refreshed = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    assert_eq!(
        refreshed.models[0].reasoning_levels,
        [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent"
        ]
    );
    assert_eq!(
        refreshed.models[0].default_reasoning_level.as_deref(),
        Some("low")
    );
    assert_eq!(refreshed.default_reasoning.as_deref(), Some("high"));
}

#[test]
// 验证已标记官方能力且默认 low 的旧六档也补入持续模式，复验、重开和应用均不重复或丢失。
fn astra63_persistent_is_forced_without_legacy_upgrade_flags() {
    let fixture = Fixture::new("");
    let mut settings = select(
        fixture.verify(json!([{"id":"gpt-6.3-astra"}])),
        "gpt-6.3-astra",
        Some("low"),
    );
    settings.models[0]
        .reasoning_levels
        .retain(|level| level != "persistent");
    assert!(settings.models[0].official_metadata);
    assert_eq!(
        settings.models[0].default_reasoning_level.as_deref(),
        Some("low")
    );
    assert_eq!(settings.models[0].reasoning_levels.len(), 6);
    fixture.apply("company", settings).unwrap();

    let expected = [
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ];
    let settings = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
    assert_eq!(settings.models[0].reasoning_levels, expected);
    assert_eq!(settings.default_reasoning.as_deref(), Some("low"));
    assert!(settings.models[0].official_metadata);
    assert_eq!(
        fixture.store.view().unwrap().settings.models[0].reasoning_levels,
        expected
    );

    // 旧目录尚未应用且接口再次声明六档时，仍只补一次，不要求旧版迁移标记。
    let response = json!([{"id":"gpt-6.3-astra",
        "supported_reasoning_levels":["low", "medium", "high", "xhigh", "max", "ultra"],
        "default_reasoning_level":"low"}]);
    let settings = fixture.verify(response.clone());
    assert_eq!(settings.models[0].reasoning_levels, expected);
    assert_eq!(
        settings.models[0].default_reasoning_level.as_deref(),
        Some("low")
    );
    let mut settings = select(settings, "gpt-6.3-astra", Some("persistent"));
    settings.advanced.subagent_reasoning = Some("persistent".into());
    fixture.apply("company", settings).unwrap();
    let catalog = models::parse_catalog(&fixture.catalog().to_string()).unwrap();
    assert_eq!(catalog[0].reasoning_levels, expected);
    assert_eq!(fixture.config()["model_reasoning_effort"], "persistent");
    assert_eq!(
        fixture.config()["agents"]["default_subagent_reasoning_effort"],
        "persistent"
    );

    let refreshed = fixture.verify(response);
    assert_eq!(refreshed.models[0].reasoning_levels, expected);
    assert_eq!(refreshed.default_reasoning.as_deref(), Some("persistent"));
    assert_eq!(
        refreshed.advanced.subagent_reasoning.as_deref(),
        Some("persistent")
    );
}

#[test]
// 验证所有随包 GPT 的精确档位和速度矩阵，未知型号及其他供应商不继承加速能力。
fn official_gpt_capability_matrix_overrides_partial_service_metadata() {
    let fixture = Fixture::new("");
    let matrix = [
        ("gpt-6.3-astra", 7, 1),
        ("gpt-6.2-sol", 6, 2),
        ("gpt-6.2-astra", 6, 2),
        ("gpt-6.1-sol", 6, 2),
        ("gpt-6.1-terra", 6, 1),
        ("gpt-6-astra", 6, 2),
        ("gpt-6-sol", 6, 1),
        ("gpt-6-luna", 5, 1),
        ("gpt-5.6-sol", 6, 1),
        ("gpt-5.6-terra", 6, 1),
        ("gpt-5.6-luna", 5, 1),
        ("gpt-5.5", 4, 1),
        ("gpt-daybreak-blue-latest", 6, 0),
        ("gpt-daybreak-red-latest", 6, 0),
        ("gpt-6.3-astra-preview", 0, 0),
        ("other-model", 0, 0),
    ];
    let rows: Vec<_> = matrix
        .iter()
        .map(|(id, _, _)| {
            json!({
                "id":id, "supported_reasoning_levels":[], "additional_speed_tiers":["ultrafast"]
            })
        })
        .collect();
    let mut settings = fixture.verify(json!(rows));
    settings.default_model = "other-model".into();
    for model in &mut settings.models {
        model.selected = true;
    }
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    let entries = catalog["models"].as_array().unwrap();
    assert_eq!(entries.len(), matrix.len());
    let efforts = [
        "low",
        "medium",
        "high",
        "xhigh",
        "max",
        "ultra",
        "persistent",
    ];
    for (id, count, speeds) in matrix {
        let entry = entries.iter().find(|row| row["slug"] == id).unwrap();
        let actual: Vec<_> = entry["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["effort"].as_str().unwrap())
            .collect();
        assert_eq!(actual, efforts[..count], "{id}");
        if speeds == 0 {
            assert!(entry.get("service_tiers").is_none(), "{id}");
            assert!(entry.get("additional_speed_tiers").is_none(), "{id}");
        } else {
            assert_eq!(
                entry["additional_speed_tiers"],
                json!(&["fast", "ultrafast"][..speeds]),
                "{id}"
            );
            let tiers: Vec<_> = entry["service_tiers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect();
            assert_eq!(tiers, ["priority", "ultrafast"][..speeds], "{id}");
        }
    }
    // 压缩影响整个服务，即使默认模型本身不是官方 GPT。
    assert_eq!(
        fixture.config()["model_providers"]["custom"]["capabilities"]["remote_compaction"],
        "v2"
    );
    assert!(fixture.config().get("service_tier").is_none());
}

#[test]
// 验证速度和思考等级独立提交，复验可恢复，取消加速或切回官方不会残留公司配置。
fn speed_and_compaction_preview_apply_and_restore() {
    let fixture = Fixture::new("service_tier = 'flex'\n");
    for (id, tier, level) in [
        ("gpt-6.3-astra", "priority", "persistent"),
        ("gpt-6.2-sol", "ultrafast", "ultra"),
    ] {
        let mut settings = select(fixture.verify(json!([{"id":id}])), id, Some(level));
        settings.advanced.service_tier = Some(tier.into());
        let preview = fixture.store.preview("company", settings.clone()).unwrap();
        let doc: Value = toml_edit::de::from_str(&preview.content).unwrap();
        assert_eq!(doc["service_tier"], tier);
        assert_eq!(doc["model_reasoning_effort"], level);
        assert_eq!(
            doc["model_providers"]["custom"]["capabilities"]["remote_compaction"],
            "v2"
        );
        fixture.apply("company", settings).unwrap();
        assert_eq!(fixture.config()["service_tier"], tier);
        assert_eq!(fixture.config()["model_reasoning_effort"], level);
        let mut refreshed = fixture.verify(json!([{"id":id,"supported_reasoning_levels":["low"]}]));
        assert_eq!(refreshed.advanced.service_tier.as_deref(), Some(tier));
        assert_eq!(refreshed.default_reasoning.as_deref(), Some(level));
        assert!(!refreshed.advanced.remote_compaction);
        refreshed.advanced.service_tier = None;
        fixture.apply("company", refreshed.clone()).unwrap();
        assert!(fixture.config().get("service_tier").is_none());
        fixture.apply("official", refreshed).unwrap();
        assert_eq!(fixture.config()["service_tier"], "flex");
    }
}

#[test]
// 验证非法或跨模型速度不落盘，默认模型下线和切换服务均清除已选速度。
fn unsupported_or_stale_service_tiers_are_not_applied() {
    let fixture = Fixture::new("");
    for (id, tier) in [
        ("gpt-6.3-astra", "ultrafast"),
        ("gpt-6.2-sol", "fast"),
        ("other", "priority"),
    ] {
        let mut settings = select(fixture.verify(json!([{"id":id}])), id, None);
        settings.advanced.service_tier = Some(tier.into());
        assert!(fixture.store.preview("company", settings.clone()).is_err());
        assert!(fixture.apply("company", settings).is_err());
        assert_eq!(fs::read_to_string(&fixture.store.config_path).unwrap(), "");
    }
    for switch in [false, true] {
        let mut settings = select(
            fixture.verify(json!([{"id":"gpt-6.2-sol"}])),
            "gpt-6.2-sol",
            None,
        );
        settings.advanced.service_tier = Some("ultrafast".into());
        fixture.apply("company", settings).unwrap();
        let refreshed = if switch {
            fixture
                .store
                .accept_verified_key(
                    "http://172.18.86.94:8080/v1".into(),
                    "test".into(),
                    models::parse_models(br#"{"data":[{"id":"gpt-6.2-sol"}]}"#).unwrap(),
                )
                .unwrap()
                .settings
        } else {
            fixture.verify(json!([{"id":"gpt-6.3-astra"}]))
        };
        assert_eq!(refreshed.advanced.service_tier, None);
    }
}

#[test]
// 验证同一服务刷新只改变上游返回的可选集合，官方能力表不新增、过滤或重命名型号。
fn upstream_owns_model_ids_and_official_metadata_only_controls_capabilities() {
    let fixture = Fixture::new("");
    let mut settings = fixture.verify(json!([
        {"id":"gpt-6.3-astra","display_name":"公司 Astra","supported_reasoning_levels":["low"]},
        {"id":"deepseek-flash","supported_reasoning_levels":["high"]},
        {"id":"gpt-company-preview"}
    ]));
    assert_eq!(settings.models.len(), 3);
    settings.default_model = "deepseek-flash".into();
    for model in &mut settings.models {
        model.selected = true;
    }
    fixture.apply("company", settings).unwrap();
    let catalog = fixture.catalog();
    let rows = catalog["models"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["slug"], "deepseek-flash");
    assert_eq!(
        rows[0]["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(rows[1]["slug"], "gpt-6.3-astra");
    assert_eq!(rows[1]["display_name"], "公司 Astra");
    assert_eq!(
        rows[1]["supported_reasoning_levels"]
            .as_array()
            .unwrap()
            .len(),
        7
    );
    assert_eq!(rows[2]["slug"], "gpt-company-preview");
    assert_eq!(rows[2]["supported_reasoning_levels"], json!([]));
    assert!(rows.iter().all(|row| row["visibility"] == "list"));
    let refreshed = fixture.verify(json!([{"id":"deepseek-flash"},{"id":"gpt-6.2-sol"}]));
    assert_eq!(
        refreshed
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["deepseek-flash", "gpt-6.2-sol"]
    );
    assert!(refreshed.models[0].selected);
    assert!(!refreshed.models[1].selected);
    assert_eq!(refreshed.models[1].service_tiers, ["priority", "ultrafast"]);
    // 仅重新验证不会改写上一次应用的目录。
    assert_eq!(fixture.catalog(), catalog);
}

#[test]
// 验证子代理默认上限在预览、应用和清空时一致，明确修改可保存，切回官方恢复原值。
fn company_concurrency_defaults_to_three_and_restores_official_value() {
    let fixture = Fixture::new("[agents]\nmax_concurrent_threads_per_session = 9\n");
    let key = "max_concurrent_threads_per_session";
    let rows = json!([{"id":"gpt-6.3-astra"}]);
    assert_eq!(
        fixture.store.view().unwrap().settings.advanced.max_threads,
        Some(3)
    );
    let mut settings = select(fixture.verify(rows.clone()), "gpt-6.3-astra", None);
    assert_eq!(settings.advanced.max_threads, Some(3));
    for (choice, expected) in [(Some(3), 3), (Some(7), 7), (None, 3)] {
        settings.advanced.max_threads = choice;
        let preview = fixture.store.preview("company", settings.clone()).unwrap();
        let content: Value = toml_edit::de::from_str(&preview.content).unwrap();
        assert_eq!(content["agents"][key], expected);
        fixture.apply("company", settings).unwrap();
        assert_eq!(fixture.config()["agents"][key], expected);
        settings = fixture.verify(rows.clone());
        assert_eq!(settings.advanced.max_threads, Some(expected));
    }
    let mut invalid = settings.clone();
    invalid.advanced.max_threads = Some(0);
    assert!(fixture.apply("company", invalid).is_err());
    assert_eq!(fixture.config()["agents"][key], 3);
    fixture.apply("official", settings).unwrap();
    assert_eq!(fixture.config()["agents"][key], 9);
}

#[test]
// 验证旧版缺失或空的并发上限升级为 3，已有的 Relay 或公司配置值继续有效。
fn upgrade_concurrency_keeps_explicit_company_limits() {
    for (old, expected) in [(None, 3), (Some(Value::Null), 3), (Some(json!(6)), 6)] {
        let fixture = Fixture::new("");
        let rows = json!([{"id":"gpt-6.3-astra"}]);
        fixture.verify(rows.clone());
        let path = fixture.store.data_dir.join("settings.json");
        let mut saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let advanced = saved["settings"]["advanced"].as_object_mut().unwrap();
        if let Some(limit) = old {
            advanced.insert("maxThreads".into(), limit);
        } else {
            advanced.remove("maxThreads");
        }
        fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let migrated = fixture.verify(rows);
        assert_eq!(migrated.advanced.max_threads, Some(expected));
        assert_eq!(
            fixture.store.view().unwrap().settings.advanced.max_threads,
            Some(expected)
        );
    }
    for (manual, expected) in [
        ("[agents]\nmax_threads = 4",4),
        ("[agents]\nmax_concurrent_threads_per_session = 5",5),
        ("[agents]\nmax_concurrent_threads_per_session = 5\n[features.multi_agent_v2]\nmax_concurrent_threads_per_session = 8",8),
    ] {
        let fixture = Fixture::new(&format!("model_provider = 'custom'\n{manual}\n"));
        let settings = fixture.verify(json!([{"id":"gpt-6.3-astra"}]));
        assert_eq!(settings.advanced.max_threads, Some(expected));
    }
}

// 仅使用无效占位内容模拟 Codex 的登录文件结构，不依赖本机账号。
const LOGIN_SAMPLE: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"id_token":"sample.eyJuYW1lIjoiUmVsYXkifQ.example","access_token":"example-access","refresh_token":"example-refresh"},"extra":42}"#;

#[test]
// 页面只取得账号名称，优先用昵称，无昵称时兼容 Codex 的两种邮箱字段。
fn official_account_exposes_only_the_local_display_name() {
    use crate::official::read_account;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use tauri::Manager;
    let fixture = Fixture::new("");
    let auth = fixture.store.codex_home.join("auth.json");
    let app = tauri::test::mock_builder()
        .manage(fixture.store.clone())
        .manage(crate::Session::default())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    tauri::async_runtime::block_on(async {
        assert!(read_account(app.state(), app.state())
            .await
            .unwrap_err()
            .contains("验证"));
        *app.state::<crate::Session>().settings.lock().await = Some(config::Settings::default());
        assert!(read_account(app.state(), app.state()).await.is_err());
        for (claims, label) in [
            (
                json!({"name":" 示例账号 ", "email":"demo@example.invalid"}),
                "示例账号",
            ),
            (
                json!({"name":"", "email":"demo@example.invalid"}),
                "demo@example.invalid",
            ),
            (
                json!({"https://api.openai.com/profile":{"email":"me@example.invalid"}}),
                "me@example.invalid",
            ),
            (json!({"name":"bad\nlabel"}), "已保存登录，未提供名称"),
        ] {
            let mut sample: Value = serde_json::from_str(LOGIN_SAMPLE).unwrap();
            sample["tokens"]["id_token"] = json!(format!(
                "sample.{}.example",
                URL_SAFE_NO_PAD.encode(claims.to_string())
            ));
            fs::write(&auth, sample.to_string()).unwrap();
            assert_eq!(read_account(app.state(), app.state()).await.unwrap(), label);
        }
        fs::write(
            &fixture.store.config_path,
            "cli_auth_credentials_store = 'keyring'",
        )
        .unwrap();
        assert!(read_account(app.state(), app.state()).await.is_err());
    });
}

#[test]
// 只导出本人当前文件，取消、目标冲突、多账号或选址期间切换登录均不得产生意外备份。
fn official_backup_is_private_exact_and_restorable() {
    let fixture = Fixture::new("");
    let store = &fixture.store;
    let auth = store.codex_home.join("auth.json");
    let dest = fixture._directory.path().join("auth-backup.json");
    fs::write(&auth, LOGIN_SAMPLE).unwrap();
    fs::write(store.codex_home.join(".env"), "NO_PROXY=localhost").unwrap();
    store.backup_login(|_| None).unwrap();
    assert!(!dest.exists());
    store
        .backup_login(|name| {
            assert_eq!(name, Some("Relay"));
            Some(dest.clone())
        })
        .unwrap();
    assert_eq!(fs::read_to_string(&dest).unwrap(), LOGIN_SAMPLE);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::write(&auth, "other").unwrap();
    store.restore_login(&dest, |_| Ok(true)).unwrap();
    assert_eq!(fs::read_to_string(&auth).unwrap(), LOGIN_SAMPLE);
    fs::write(&dest, "previous").unwrap();
    assert!(store.backup_login(|_| Some(dest.clone())).is_err());
    assert_eq!(fs::read_to_string(dest).unwrap(), "previous");
    assert!(store
        .backup_login(|_| Some(store.config_path.clone()))
        .is_err());
    let stale = fixture._directory.path().join("stale.json");
    assert!(store
        .backup_login(|_| {
            fs::write(&auth, LOGIN_SAMPLE.replace("42", "43")).unwrap();
            Some(stale.clone())
        })
        .is_err());
    let mut multi: Value = serde_json::from_str(LOGIN_SAMPLE).unwrap();
    multi["other_sessions"] = json!([{}]);
    fs::write(&auth, multi.to_string()).unwrap();
    assert!(store
        .backup_login(|_| Some(stale.clone()))
        .unwrap_err()
        .contains("多个账号"));
    assert!(!stale.exists());
}

#[test]
// 官方登录必须经过确认；保留原文和一份可恢复备份，重复导入不轮换备份。
fn official_login_restores_only_after_confirmation() {
    let fixture =
        Fixture::new("cli_auth_credentials_store = 'file'\nforced_login_method = 'chatgpt'");
    let store = &fixture.store;
    let source = fixture._directory.path().join("auth.json");
    let target = store.codex_home.join("auth.json");
    let backup = store.codex_home.join("auth.relay-backup.json");
    fs::write(&source, LOGIN_SAMPLE).unwrap();
    store.restore_login(&source, |exists| Ok(exists)).unwrap();
    assert!(!target.exists());
    store.restore_login(&source, |exists| Ok(!exists)).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), LOGIN_SAMPLE);
    assert!(!backup.exists());
    fs::write(&target, "previous").unwrap();
    let result = store.restore_login(&source, |exists| Ok(exists)).unwrap();
    assert!(!result.contains("example-access"));
    assert_eq!(fs::read_to_string(&target).unwrap(), LOGIN_SAMPLE);
    store.restore_login(&source, |_| Ok(true)).unwrap();
    assert_eq!(fs::read_to_string(&backup).unwrap(), "previous");
    assert!(!store.data_dir.join("settings.json").exists());
    assert!(!store.codex_home.join(".env").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
// 错误格式、登录策略冲突和写入中途变更都不能覆盖用户的登录。
fn official_login_rejects_incompatible_or_stale_imports() {
    let fixture = Fixture::new("");
    let store = &fixture.store;
    let source = fixture._directory.path().join("auth.json");
    let target = store.codex_home.join("auth.json");
    fs::write(&target, "initial").unwrap();
    assert!(store.restore_login(&source, |_| Ok(true)).is_err());
    for invalid in [
        "{",
        "[]",
        r#"{"OPENAI_API_KEY":"example-private"}"#,
        r#"{"auth_mode":"chatgpt","tokens":{}}"#,
    ] {
        fs::write(&source, invalid).unwrap();
        let err = store.restore_login(&source, |_| Ok(true)).unwrap_err();
        assert!(!err.contains("example-private"));
    }
    fs::write(&source, LOGIN_SAMPLE).unwrap();
    for config in [
        "model_provider = 'custom'",
        "openai_base_url = 'https://example.invalid'",
        "forced_login_method = 'api'",
        "cli_auth_credentials_store = 'keyring'",
        "cli_auth_credentials_store = 'auto'",
        "cli_auth_credentials_store = 'ephemeral'",
    ] {
        fs::write(&store.config_path, config).unwrap();
        assert!(store.restore_login(&source, |_| Ok(true)).is_err());
        assert_eq!(fs::read_to_string(&store.config_path).unwrap(), config);
    }
    fs::write(&store.config_path, "").unwrap();
    assert!(store
        .restore_login(&source, |_| Err("客户端仍在运行".into()))
        .is_err());
    assert!(store
        .restore_login(&source, |_| {
            fs::write(&store.config_path, "model_provider = 'custom'").unwrap();
            Ok(true)
        })
        .is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "initial");
    fs::write(&store.config_path, "").unwrap();
    assert!(store
        .restore_login(&source, |_| {
            fs::write(&target, "changed-during-dialog").unwrap();
            Ok(true)
        })
        .is_err());
    let lock = fs::File::create(store.codex_home.join("auth.lock")).unwrap();
    lock.lock().unwrap();
    assert!(store
        .restore_login(&source, |_| Ok(true))
        .unwrap_err()
        .contains("正在更新"));
    drop(lock);
    fs::create_dir(store.codex_home.join("auth.relay-backup.json")).unwrap();
    assert!(store.restore_login(&source, |_| Ok(true)).is_err());
    assert_eq!(fs::read_to_string(target).unwrap(), "changed-during-dialog");
}

#[test]
// 在最新磁盘内容上只合并代理更新，保留行尾注释、大小写、换行、无关字段和当前登录。
fn official_proxy_merges_edits_without_exposing_other_values() {
    let fixture = Fixture::new("model_provider = 'custom'");
    let store = &fixture.store;
    let path = store.codex_home.join(".env");
    let auth = store.codex_home.join("auth.json");
    fs::write(&auth, "unchanged").unwrap();
    let text = "# keep\r\nTOKEN=hidden\r\nexport http_proxy = 'http://localhost:8' # local\r\nHTTPS_PROXY=http://localhost:9\r\nNO_PROXY=localhost,127.0.0.1,::1\r\n";
    fs::write(&path, text).unwrap();
    let saved = store.proxy_settings(None).unwrap();
    assert_eq!(saved.len(), 4);
    assert!(!serde_json::to_string(&saved).unwrap().contains("hidden"));
    assert_eq!(saved["HTTP_PROXY"], "http://localhost:8");
    assert_eq!(saved["ALL_PROXY"], "");
    let mut next = saved.clone();
    next.insert("HTTP_PROXY".into(), "http://127.0.0.1:7890".into());
    next.insert("HTTPS_PROXY".into(), String::new());
    next.insert("ALL_PROXY".into(), "socks5h://[::1]:1080".into());
    next.insert(
        "NO_PROXY".into(),
        "localhost, ::1,*.example.org,10.0.0.0/8".into(),
    );
    fs::write(&path, format!("{text}OTHER=preserved")).unwrap();
    store.proxy_settings(Some((&saved, &next))).unwrap();
    assert_eq!(store.proxy_settings(None).unwrap(), next);
    let actual = fs::read_to_string(&path).unwrap();
    assert!(actual.starts_with("# keep\r\nTOKEN=hidden\r\nexport http_proxy = "));
    assert!(actual.contains(" # local\r\n"));
    assert!(actual.contains("OTHER=preserved\r\n"));
    assert!(!actual.contains("HTTPS_PROXY"));
    assert_eq!(fs::read_to_string(auth).unwrap(), "unchanged");
    assert_eq!(fixture.config()["model_provider"], "custom");
    assert!(store
        .proxy_settings(Some((&saved, &saved)))
        .unwrap_err()
        .contains("重新读取"));
    assert_eq!(fs::read_to_string(path).unwrap(), actual);
}

#[test]
// 代理读取和保存都必须经过验证；缺失时按需创建，清空后重新读取为空。
fn official_proxy_commands_require_verification_and_round_trip() {
    use tauri::Manager;
    let fixture = Fixture::new("");
    let path = fixture.store.codex_home.join(".env");
    let app = tauri::test::mock_builder()
        .manage(fixture.store.clone())
        .manage(crate::Session::default())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    tauri::async_runtime::block_on(async {
        use crate::official::{read_proxy, save_proxy};
        assert!(read_proxy(app.state(), app.state()).await.is_err());
        assert!(save_proxy(
            app.state(),
            app.state(),
            Default::default(),
            Default::default()
        )
        .await
        .is_err());
        *app.state::<crate::Session>().settings.lock().await = Some(config::Settings::default());
        let blank = read_proxy(app.state(), app.state()).await.unwrap();
        assert!(!path.exists());
        let mut next = blank.clone();
        next.insert("HTTPS_PROXY".into(), "https://localhost:9876".into());
        save_proxy(app.state(), app.state(), blank.clone(), next.clone())
            .await
            .unwrap();
        assert_eq!(read_proxy(app.state(), app.state()).await.unwrap(), next);
        save_proxy(app.state(), app.state(), next, blank.clone())
            .await
            .unwrap();
        assert_eq!(read_proxy(app.state(), app.state()).await.unwrap(), blank);
        assert_eq!(fs::read_to_string(path).unwrap(), "");
    });
}

#[test]
// 代理 URL 带凭据、重复项、多行值和变量注入均拒绝，错误不包含文件正文。
fn official_proxy_rejects_unsafe_inputs() {
    let fixture = Fixture::new("");
    let store = &fixture.store;
    let path = store.codex_home.join(".env");
    let blank = store.proxy_settings(None).unwrap();
    for (key, value) in [
        ("HTTP_PROXY", "http://user:example-private@localhost:8"),
        ("HTTP_PROXY", "http://localhost:99999"),
        ("ALL_PROXY", "file:///tmp/proxy"),
        ("HTTPS_PROXY", "http://localhost:8\nOTHER=example-private"),
        ("NO_PROXY", "localhost\r\nOTHER=example-private"),
        ("OTHER", "unexpected"),
    ] {
        let mut next = blank.clone();
        next.insert(key.into(), value.into());
        let err = store.proxy_settings(Some((&blank, &next))).unwrap_err();
        assert!(!err.contains("example-private"));
        assert!(!path.exists());
    }
    for text in [
        "HTTP_PROXY=http://user:example-private@127.0.0.1:8",
        "NO_PROXY=localhost\nno_proxy=127.0.0.1",
        "OTHER='example-private\nHTTP_PROXY=http://localhost:8\n'",
        "OTHER=\"example\\\"private\nHTTP_PROXY=http://localhost:8\n\"",
        "ALL_PROXY=${PROXY}",
    ] {
        fs::write(&path, text).unwrap();
        assert!(!store
            .proxy_settings(None)
            .unwrap_err()
            .contains("example-private"));
        assert!(store.proxy_settings(Some((&blank, &blank))).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[cfg(unix)]
#[test]
// 不能用原子替换破坏已有的凭据或代理链接。
fn official_files_do_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new("");
    let store = &fixture.store;
    let source = fixture._directory.path().join("auth.json");
    fs::write(&source, LOGIN_SAMPLE).unwrap();
    symlink(&source, store.codex_home.join("auth.json")).unwrap();
    symlink(&source, store.codex_home.join(".env")).unwrap();
    assert!(store.restore_login(&source, |_| Ok(true)).is_err());
    assert!(store.proxy_settings(None).is_err());
    assert_eq!(fs::read_to_string(source).unwrap(), LOGIN_SAMPLE);
}
