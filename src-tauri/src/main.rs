#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod config;
mod history;
mod models;
mod official;
mod operation;
mod restart;
mod sessions;
#[cfg(test)]
mod tests;
mod updater;
use config::{Advanced, ApplyResult, Preview, Settings, Store, Verification, View};
use operation::{Progress, Snapshot};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use tauri::ipc::Channel;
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

// 修改服务或 Key 时立即锁定后续操作，必须重新验证。
#[tauri::command]
async fn lock_session(session: tauri::State<'_, Session>) -> Result<(), String> {
    *session.settings.lock().await = None;
    Ok(())
}

// 向所选服务验证 Key，成功后成对保存地址和凭证并开放配置页。
#[tauri::command]
async fn verify_key(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    api_key: String,
    base_url: Option<String>,
) -> Result<Verification, String> {
    let mut verified = session.settings.lock().await;
    *verified = None;
    let base_url = store.connection_url(base_url.as_deref())?;
    let models = models::fetch(base_url.clone(), api_key.clone()).await?;
    let result = store.accept_verified_key(base_url, api_key, models)?;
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

// 仅覆盖已验证模型的图片能力，缺省参数兼容旧调用，预览与应用使用相同规则。
fn apply_image_overrides(
    settings: &mut Settings,
    overrides: Option<BTreeMap<String, bool>>,
) -> Result<(), String> {
    let Some(overrides) = overrides else {
        return Ok(());
    };
    let available: BTreeSet<_> = settings.models.iter().map(|model| &model.id).collect();
    if overrides.keys().any(|id| !available.contains(id)) {
        return Err("图片能力包含未知模型，请重新验证 Key".into());
    }
    for model in &mut settings.models {
        if let Some(enabled) = overrides.get(&model.id) {
            model.image_input_override = Some(*enabled);
            model.image_input = *enabled;
            model.image_capability_known = true;
        }
    }
    Ok(())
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
    image_overrides: Option<BTreeMap<String, bool>>,
) -> Result<Preview, String> {
    let verified = session.settings.lock().await;
    let mut settings = selected_settings(
        verified.clone().ok_or("请先验证 API Key")?,
        &profile,
        model_ids,
        default_model,
        default_reasoning,
        advanced,
    )?;
    apply_image_overrides(&mut settings, image_overrides)?;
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
    image_overrides: Option<BTreeMap<String, bool>>,
    on_progress: Channel<Snapshot>,
) -> Result<ApplyResult, String> {
    let mut verified = session.settings.lock().await;
    let mut settings = selected_settings(
        verified.clone().ok_or("请先验证 API Key")?,
        &profile,
        model_ids,
        default_model,
        default_reasoning,
        advanced,
    )?;
    apply_image_overrides(&mut settings, image_overrides)?;
    let store = store.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut progress = Progress::new(
            &store.data_dir,
            "应用配置",
            &["检查配置", "准备备份", "保存配置", "确认结果"],
            on_progress,
        )?;
        let result = store.apply_only(&profile, settings, &mut progress);
        let message = result
            .as_ref()
            .map(|result| result.message.as_str())
            .unwrap_or_default();
        progress.finish(&result, message);
        result
    })
    .await
    .map_err(|_| {
        "应用任务异常终止；请查看本机诊断文件。如有未完成变更，可通过“处理会话”恢复".to_string()
    })??;
    *verified = Some(result.view.settings.clone());
    Ok(result)
}

// 仅执行客户端退出和重新启动，逐步报告状态。
#[tauri::command]
async fn restart_codex(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    on_progress: Channel<Snapshot>,
) -> Result<String, String> {
    let verified = session.settings.lock().await;
    if verified.is_none() {
        return Err("请先验证 API Key".into());
    }
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut progress = Progress::new(
            &store.data_dir,
            "重启 Codex",
            &["检查客户端", "关闭 Codex", "打开 Codex"],
            on_progress,
        )?;
        let result = store.restart_only(&mut progress);
        progress.finish(&result, result.as_deref().unwrap_or_default());
        result
    })
    .await
    .map_err(|_| "重启任务异常终止，请查看本机诊断文件".to_string())?
}

// 单独处理官方与公司会话归属，不应用界面中的模型选择。
#[tauri::command]
async fn migrate_sessions(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    profile: String,
    on_progress: Channel<Snapshot>,
) -> Result<String, String> {
    let verified = session.settings.lock().await;
    let verified_settings = verified.as_ref().ok_or("请先验证 API Key")?.clone();
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut progress = Progress::new(
            &store.data_dir,
            "处理会话",
            &[
                "检查目标归属",
                "关闭 Codex",
                "确认会话空闲",
                "恢复未完成操作",
                "备份并校验历史",
                "保存会话和索引",
            ],
            on_progress,
        )?;
        let result = store.migrate_only(&profile, &verified_settings, &mut progress);
        progress.finish(&result, result.as_deref().unwrap_or_default());
        result
    })
    .await
    .map_err(|_| {
        "会话处理异常终止；请保持 Codex 关闭，再次处理会话以恢复，并查看本机诊断文件".to_string()
    })?
}

// 重复启动只唤回当前窗口，不重建页面或重新验证，保留正在查看的会话和未应用的配置。
fn reveal_main<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> tauri::Result<()> {
    // 同时双击时第一份窗口可能尚未创建，由正常启动流程负责显示。
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "macos")]
        app.show()?;
        window.show()?;
        window.unminimize()?;
        window.set_focus()?;
    }
    Ok(())
}

// 初始化用户目录并注册本机操作。
fn main() {
    let result = tauri::Builder::default()
        // 单实例必须最先注册，后启动的副本不初始化更新器，也不读取或写入用户设置。
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Err(error) = reveal_main(app) {
                eprintln!("无法唤回 Codex Rrelay 主窗口：{error}");
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updater::UpdateState::default())
        .manage(Session::default())
        .manage(history::History::default())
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
            history::list_history,
            history::read_history,
            official::read_account,
            official::export_auth,
            official::import_auth,
            official::read_proxy,
            official::save_proxy,
            preview_config,
            apply_config,
            restart_codex,
            migrate_sessions,
            updater::check_update,
            updater::install_update
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("Codex Rrelay 启动失败：{error}");
        std::process::exit(1);
    }
}
