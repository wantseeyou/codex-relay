use crate::{config::Store, sessions, Session};
use serde::Serialize;
use std::time::Duration;
use tauri::{ipc::Channel, AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

/// 更新包仅在本进程中暂存；前端不能指定地址、签名或安装内容。
#[derive(Default)]
pub struct UpdateState {
    /// 只串行化更新操作，网络请求不占用配置锁。
    pending: tauri::async_runtime::Mutex<Option<PreparedUpdate>>,
}

/// 同一次检查的发布信息和已验签安装包，等待本机操作完成后再安装。
struct PreparedUpdate {
    /// 由当前平台的更新器解析，安装时再次校验签名与版本。
    update: Update,
    /// 下载和验签均完成的包内容，安装失败后由下次检查重新获取。
    bytes: Vec<u8>,
}

/// 向界面提供当前平台可安装的版本信息。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// 服务端发布且高于当前安装版本的版本号。
    version: String,
}

/// 报告下载字节数及验签阶段，不把下载完成当作签名验证成功。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    /// downloading 或 verifying；只有命令成功返回后才能安装。
    stage: &'static str,
    /// 本次下载累计字节数。
    downloaded: u64,
    /// 服务端声明的包大小，未知时为空。
    total: Option<u64>,
}

/// 从固定 HTTPS 发布端点检查并下载新版本；无更新返回空，验签成功才返回版本号。
#[tauri::command]
pub async fn check_update(
    app: AppHandle,
    state: State<'_, UpdateState>,
    on_progress: Channel<UpdateProgress>,
) -> Result<Option<UpdateInfo>, String> {
    let mut pending = state.pending.try_lock().map_err(|_| "正在检查或安装更新")?;
    // 重新检查时丢弃上一轮暂存包，避免失败后装入旧版本。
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
    let Some(update) = update else {
        return Ok(None);
    };
    // 开发进程不能启动正式版安装器；macOS 裸二进制的父目录也绝不能当作应用包替换。
    if tauri::is_dev() {
        return Err("开发模式不安装更新，请使用安装版".into());
    }
    #[cfg(target_os = "macos")]
    if !is_app_executable(&std::env::current_exe().map_err(|_| "无法确定当前应用位置")?) {
        return Err("请从已安装的 Codex Rrelay.app 启动后更新".into());
    }
    if update.download_url.scheme() != "https" {
        return Err("更新包地址必须使用 HTTPS".into());
    }
    let info = UpdateInfo {
        version: update.version.clone(),
    };
    *pending = Some(download_update(update, on_progress).await?);
    Ok(Some(info))
}

#[cfg(target_os = "macos")]
// macOS 更新器会整体替换 .app，只允许标准应用包内的可执行文件走自动更新。
fn is_app_executable(path: &std::path::Path) -> bool {
    path.parent().is_some_and(|dir| {
        dir.ends_with("Contents/MacOS")
            && dir
                .ancestors()
                .nth(2)
                .and_then(|p| p.extension())
                .is_some_and(|ext| ext == "app")
    })
}

// 在后台完成下载和签名校验，不因用户切换页面而中断，也不提前锁定配置操作。
async fn download_update(
    mut update: Update,
    on_progress: Channel<UpdateProgress>,
) -> Result<PreparedUpdate, String> {
    update.timeout = Some(Duration::from_secs(300));
    let mut downloaded = 0u64;
    // 窗口关闭时进度通道可能已释放，通知失败不改变下载结果和验签要求。
    let _ = on_progress.send(UpdateProgress {
        stage: "downloading",
        downloaded,
        total: None,
    });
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
    Ok(PreparedUpdate { update, bytes })
}

// 与验证和迁移保持相同的取锁顺序；无已验证连接时，更新仍不要求服务可用。
fn lock_for_install(store: &Store, session: &Session) -> Result<std::fs::File, String> {
    let verified = session
        .settings
        .try_lock()
        .map_err(|_| "请等待当前操作完成")?;
    let lock = store.lock()?;
    // 未恢复时本次验证的连接可能只在内存中，不能因自动重启而丢失。
    if verified.is_some() && sessions::has_pending(&store.data_dir)? {
        return Err("存在未完成的变更，请先通过“处理会话”恢复再更新".into());
    }
    Ok(lock)
}

/// 只安装已验签的本机暂存包；与配置和会话事务互斥，不调用 Codex 的重启流程。
#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    store: State<'_, Store>,
    session: State<'_, Session>,
    state: State<'_, UpdateState>,
) -> Result<(), String> {
    let mut pending = state.pending.try_lock().map_err(|_| "正在检查或安装更新")?;
    let PreparedUpdate { update, bytes } =
        pending.take().ok_or("没有已校验的更新包，请重新检查")?;
    // 只在替换程序时持有跨实例配置锁，不阻塞启动验证和用户在下载期间的操作。
    let _lock = lock_for_install(&store, &session)?;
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

    // 用单次回环响应隔离清单和安装包请求，不访问真实发布服务。
    fn serve_once(
        listener: TcpListener,
        content_type: &'static str,
        body: String,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 4096];
            stream.read(&mut request).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        })
    }

    // 用固定测试公钥和本地 HTTP 响应验证真实 updater 协议，不连接 GitHub 或安装程序。
    fn checked_update(version: &str, signature: &str) -> Option<Update> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let body = json!({"version": version, "url": format!("{endpoint}/package"), "signature": signature}).to_string();
        let server = serve_once(listener, "application/json", body);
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
                .no_proxy()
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
    // 校验后台下载进度和签名边界，只有未被篡改且版本匹配的包才能进入安装阶段。
    fn background_download_only_prepares_verified_bytes() {
        let fixture: Value =
            serde_json::from_str(include_str!("testdata/updater-signature.json")).unwrap();
        let signature = fixture["signature"].as_str().unwrap();
        let package = "codex-relay-updater-test\n";
        for (version, body, valid) in [
            ("9.9.9", package, true),
            ("9.9.9", "tampered\n", false),
            ("9.9.10", package, false),
        ] {
            let mut update = checked_update(version, signature).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            update.download_url = format!("http://{}/package", listener.local_addr().unwrap())
                .parse()
                .unwrap();
            let server = serve_once(listener, "application/octet-stream", body.into());
            let (tx, rx) = std::sync::mpsc::channel();
            let progress = Channel::new(move |msg| {
                tx.send(msg.deserialize::<Value>().unwrap()).unwrap();
                Ok(())
            });
            let result = tauri::async_runtime::block_on(download_update(update, progress));
            server.join().unwrap();
            let events = rx.try_iter().collect::<Vec<_>>();
            assert_eq!(events.last().unwrap()["stage"], "verifying");
            assert!(events.iter().any(|event| event["stage"] == "downloading"
                && event["downloaded"] == body.len()
                && event["total"] == body.len()));
            if valid {
                let prepared = result.unwrap();
                assert_eq!(prepared.bytes, package.as_bytes());
                assert_eq!(prepared.update.version, version);
            } else {
                assert!(result.err().unwrap().contains("签名校验失败"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    // 防止开发或裸二进制运行时将构建目录当作可替换的应用包。
    fn only_macos_app_bundles_can_be_replaced() {
        use std::path::Path;
        assert!(is_app_executable(Path::new(
            "/Applications/Codex Rrelay.app/Contents/MacOS/codex-relay"
        )));
        assert!(!is_app_executable(Path::new("/target/release/codex-relay")));
        assert!(!is_app_executable(Path::new(
            "/target/Contents/MacOS/codex-relay"
        )));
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
        let session = Session::default();
        let guard = lock_for_install(&store, &session).unwrap();
        assert!(store.lock().is_err());
        drop(guard);
        assert!(store.lock().is_ok());
    }

    #[test]
    // 验证或恢复途中不能安装，恢复完成后释放限制；无 Key 时仍可升级。
    fn install_preserves_uncommitted_connection_during_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            data_dir: dir.path().join("data"),
            codex_home: dir.path().join("codex"),
            config_path: dir.path().join("codex/config.toml"),
        };
        let journal = store.data_dir.join("session-backups/test");
        std::fs::create_dir_all(&journal).unwrap();
        let path = journal.join("journal.json");
        std::fs::write(&path, r#"{"state":"prepared"}"#).unwrap();
        let session = Session::default();
        assert!(lock_for_install(&store, &session).is_ok());
        let mut verified = session.settings.try_lock().unwrap();
        assert!(lock_for_install(&store, &session).is_err());
        *verified = Some(crate::config::Settings::default());
        drop(verified);
        assert!(lock_for_install(&store, &session)
            .unwrap_err()
            .contains("恢复"));
        std::fs::write(path, r#"{"state":"rolled_back"}"#).unwrap();
        assert!(lock_for_install(&store, &session).is_ok());
    }
}
