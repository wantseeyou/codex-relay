#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod config;
mod models;
mod restart;
mod sessions;
use config::{Advanced, ApplyResult, Preview, Settings, Store, Verification, View};
use std::{collections::BTreeSet, path::PathBuf};
use tauri::Manager;

#[derive(Default)]
struct Session {
    /// 仅保存本次启动已验证的连接与模型，不持久化验证状态。
    settings: tauri::async_runtime::Mutex<Option<Settings>>,
}

// 读取实际配置归属与已保存设置。
#[tauri::command]
fn get_state(store: tauri::State<'_, Store>) -> Result<View, String> {
    store.view()
}

// 修改 Key 时立即锁定后续操作，必须重新验证。
#[tauri::command]
async fn lock_session(session: tauri::State<'_, Session>) -> Result<(), String> {
    *session.settings.lock().await = None;
    Ok(())
}

// 用公司模型接口验证 Key，成功后保存并开放配置页。
#[tauri::command]
async fn verify_key(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    api_key: String,
) -> Result<Verification, String> {
    let mut verified = session.settings.lock().await;
    *verified = None;
    let base_url = store.view()?.settings.base_url;
    let models = models::fetch(base_url, api_key.clone()).await?;
    let result = store.accept_verified_key(api_key, models)?;
    *verified = Some(result.settings.clone());
    Ok(result)
}

// 仅允许选择本次验证返回的模型，供预览与应用共用。
fn selected_settings(
    mut settings: Settings,
    profile: &str,
    model_ids: Vec<String>,
    default_model: String,
    default_reasoning: Option<String>,
    advanced: Advanced,
) -> Result<Settings, String> {
    settings.advanced = advanced;
    settings.default_model = default_model;
    settings.default_reasoning = default_reasoning;
    if profile == "company" {
        let ids: BTreeSet<_> = model_ids.iter().collect();
        let available: BTreeSet<_> = settings.models.iter().map(|model| &model.id).collect();
        if !ids.is_subset(&available) {
            return Err("模型列表已变化，请重新验证 Key".into());
        }
        for model in &mut settings.models {
            model.selected = ids.contains(&model.id);
        }
    }
    Ok(settings)
}

// 预览最新配置的合并结果，凭证在本机后端脱敏后才返回界面。
#[tauri::command]
async fn preview_config(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    profile: String,
    model_ids: Vec<String>,
    default_model: String,
    default_reasoning: Option<String>,
    advanced: Advanced,
) -> Result<Preview, String> {
    let verified = session.settings.lock().await;
    let settings = selected_settings(
        verified.clone().ok_or("请先验证 API Key")?,
        &profile,
        model_ids,
        default_model,
        default_reasoning,
        advanced,
    )?;
    store.preview(&profile, settings)
}

// 应用选择的配置并保留已有无关设置。
#[tauri::command]
async fn apply_config(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    profile: String,
    model_ids: Vec<String>,
    default_model: String,
    default_reasoning: Option<String>,
    advanced: Advanced,
) -> Result<ApplyResult, String> {
    let mut verified = session.settings.lock().await;
    let settings = selected_settings(
        verified.clone().ok_or("请先验证 API Key")?,
        &profile,
        model_ids,
        default_model,
        default_reasoning,
        advanced,
    )?;
    let store = store.inner().clone();
    let result =
        tauri::async_runtime::spawn_blocking(move || store.apply_and_restart(&profile, settings))
            .await
            .map_err(|_| {
                "应用任务异常终止；请保持 Codex 关闭，重新打开工具后再次应用以恢复".to_string()
            })??;
    *verified = Some(result.view.settings.clone());
    Ok(result)
}

// 等待客户端正常退出后重新启动。
#[tauri::command]
async fn restart_codex(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
) -> Result<String, String> {
    let verified = session.settings.lock().await;
    if verified.is_none() {
        return Err("请先验证 API Key".into());
    }
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || store.restart_only())
        .await
        .map_err(|_| "重启任务异常终止".to_string())?
}

// 初始化用户目录并注册本机操作。
fn main() {
    let result = tauri::Builder::default()
        .manage(Session::default())
        .setup(|app| {
            let data_dir = std::env::var_os("CODEX_RELAY_DATA_DIR")
                .map(PathBuf::from)
                .unwrap_or(app.path().app_data_dir()?);
            let codex_home = std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| dirs::home_dir().map(|path| path.join(".codex")))
                .ok_or("无法确定 Codex 配置目录")?;
            if !data_dir.is_absolute() || !codex_home.is_absolute() {
                return Err("配置目录必须是绝对路径".into());
            }
            let config_path = codex_home.join("config.toml");
            let config_path = if config_path.is_symlink() {
                std::fs::canonicalize(config_path)?
            } else {
                config_path
            };
            app.manage(Store {
                data_dir,
                config_path,
                codex_home,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            lock_session,
            verify_key,
            preview_config,
            apply_config,
            restart_codex
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("Pty-Codex-Relay 启动失败：{error}");
        std::process::exit(1);
    }
}
