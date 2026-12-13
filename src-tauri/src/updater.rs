use crate::config::Store;
use serde::Serialize;
use std::time::Duration;
use tauri::{ipc::Channel, AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

/// 保存本次检查确认的更新，安装时不接受前端传入的下载地址或签名。
#[derive(Default)]
pub struct UpdateState {
    /// 检查与安装串行化；下载失败仍保留更新，允许重试。
    pending: tauri::async_runtime::Mutex<Option<Update>>,
}

/// 向界面提供当前平台可安装的版本信息。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// 服务端发布且高于当前安装版本的版本号。
    version: String,
}

/// 报告下载字节数及安装阶段，不把下载完成当作签名验证成功。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    /// downloading、verifying 或 installing。
    stage: &'static str,
    /// 本次下载累计字节数。
    downloaded: u64,
    /// 服务端声明的包大小，未知时为空。
    total: Option<u64>,
}

/// 从固定 HTTPS 发布端点检查更新；无需服务 Key，不影响配置验证。
#[tauri::command]
pub async fn check_update(
    app: AppHandle,
    state: State<'_, UpdateState>,
) -> Result<Option<UpdateInfo>, String> {
    let mut pending = state.pending.try_lock().map_err(|_| "正在检查或安装更新")?;
    // 失败时清除旧检查，避免界面把旧版本当成本次服务端结果。
    *pending = None;
    let builder = app.updater_builder().timeout(Duration::from_secs(20));
    // Windows 插件会在尝试启动安装器前清理 UI；启动失败时需保留窗口以便重试。
    // 安装器成功启动后插件会退出进程，操作系统负责释放本工具资源。
    #[cfg(target_os = "windows")]
    let builder = builder.on_before_exit(|| {});
    let update = builder
        .build()
        .map_err(|error| format!("无法初始化更新：{error}"))?
        .check()
        .await
        .map_err(|error| format!("检查更新失败，请确认能访问 GitHub 后重试：{error}"))?;
    let info = update.as_ref().map(|update| UpdateInfo {
        version: update.version.clone(),
    });
    *pending = update;
    Ok(info)
}

/// 下载并验签后替换 Relay；与配置和会话操作互斥，下载失败不替换程序。
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    store: State<'_, Store>,
    state: State<'_, UpdateState>,
    on_progress: Channel<UpdateProgress>,
) -> Result<(), String> {
    let pending = state.pending.try_lock().map_err(|_| "正在检查或安装更新")?;
    let mut update = pending.as_ref().ok_or("请先检查更新")?.clone();
    // 跨实例复用配置锁，避免替换程序时中断正在提交的配置或会话事务。
    let _lock = store.lock()?;
    update.timeout = Some(Duration::from_secs(300));
    let mut downloaded = 0u64;
    let bytes = update
        .download(
            |length, total| {
                downloaded += length as u64;
                let _ = on_progress.send(UpdateProgress {
                    stage: "downloading",
                    downloaded,
                    total,
                });
            },
            || {
                let _ = on_progress.send(UpdateProgress {
                    stage: "verifying",
                    downloaded: 0,
                    total: None,
                });
            },
        )
        .await
        .map_err(|error| format!("下载或签名校验失败，可重试更新：{error}"))?;
    let _ = on_progress.send(UpdateProgress {
        stage: "installing",
        downloaded: bytes.len() as u64,
        total: Some(bytes.len() as u64),
    });
    // Windows 安装器负责退出和重开；macOS 安装完成后仅重启 Relay。
    update
        .install(bytes)
        .map_err(|error| format!("安装更新失败，请重试或下载安装包：{error}"))?;
    // macOS 新实例可能先于旧进程退出，先释放锁以免启动配置读取误报占用。
    drop(_lock);
    #[cfg(not(target_os = "windows"))]
    app.restart();
    #[cfg(target_os = "windows")]
    let _ = app;
    #[allow(unreachable_code)]
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    // 用固定测试公钥和本地 HTTP 响应验证真实 updater 协议，不连接 GitHub 或安装程序。
    fn checked_update(version: &str, signature: &str) -> Option<Update> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let body = json!({"version": version, "url": format!("{endpoint}/package"), "signature": signature}).to_string();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 4096];
            stream.read(&mut request).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let fixture: Value =
            serde_json::from_str(include_str!("testdata/updater-signature.json")).unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().plugins.0.insert(
            "updater".into(),
            json!({
                "pubkey": fixture["pubkey"], "requireSignedVersion": true,
                "dangerousInsecureTransportProtocol": true, "endpoints": [endpoint],
            }),
        );
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();
        let result = tauri::async_runtime::block_on(
            app.updater_builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap()
                .check(),
        )
        .unwrap();
        server.join().unwrap();
        result
    }

    #[test]
    // 正确包通过验证，篡改内容、错误签名和签名版本错配均被拒绝。
    fn update_signature_and_version_are_enforced() {
        let fixture: Value =
            serde_json::from_str(include_str!("testdata/updater-signature.json")).unwrap();
        let signature = fixture["signature"].as_str().unwrap();
        let update = checked_update("9.9.9", signature).unwrap();
        assert!(update.verify(b"codex-relay-updater-test\n").is_ok());
        assert!(update.verify(b"tampered\n").is_err());
        let mismatch = checked_update("9.9.10", signature).unwrap();
        assert!(mismatch.verify(b"codex-relay-updater-test\n").is_err());
        let invalid = checked_update("9.9.9", "invalid").unwrap();
        assert!(invalid.verify(b"codex-relay-updater-test\n").is_err());
    }

    #[test]
    // 旧版本不会触发升级，保留标准版本比较而不允许降级。
    fn older_releases_are_not_offered() {
        assert!(checked_update("0.0.1", "unused").is_none());
    }

    #[test]
    // 安装与配置共用跨进程锁，锁释放前拒绝另一实例修改。
    fn update_lock_excludes_configuration_operations() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            data_dir: dir.path().join("data"),
            codex_home: dir.path().join("codex"),
            config_path: dir.path().join("codex/config.toml"),
        };
        let guard = store.lock().unwrap();
        assert!(store.lock().is_err());
        drop(guard);
        assert!(store.lock().is_ok());
    }
}
