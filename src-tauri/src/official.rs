use crate::{
    config::{atomic_write, private_temp, read_optional, Store},
    restart::Client,
    sessions, Session,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const PROXY_KEYS: [&str; 4] = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];
type Proxy = BTreeMap<String, String>;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const PROXY_CONFLICT: &str = "代理已被其他程序修改，请重新读取后再保存";

/// 登录原文仅供本机文件恢复和备份，不实现调试打印或 IPC 序列化。
struct LoginFile {
    /// 用户选中的原文件，按字节原样保存。
    data: Vec<u8>,
    /// 仅用于本机展示的昵称或邮箱，不用于判断账号权限。
    name: Option<String>,
    /// 文件是否还含有其他账号，防止单账号备份夹带其他登录。
    multiple: bool,
}

// 只处理小型普通文件，避免替换符号链接、管道或误选的大文件。
fn local_file(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() && info.len() <= MAX_FILE_BYTES => Ok(Some(info)),
        Ok(_) => Err("仅支持不超过 1 MiB 的普通文件，不会覆盖链接或目录".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("无法检查本地文件，请检查访问权限".into()),
    }
}

// 仅读取 ID 声明中可展示的字段。名称来自本机缓存，登录是否有效仍由 Codex 判断。
fn account_name(identity: &str) -> Result<Option<String>, String> {
    let invalid = "登录文件中的账号信息不完整，请在 Codex 重新登录";
    let mut parts = identity.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid.into());
    };
    if header.is_empty() || signature.is_empty() {
        return Err(invalid.into());
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload).map_err(|_| invalid)?;
    let claims: serde_json::Value = serde_json::from_slice(&decoded).map_err(|_| invalid)?;
    if !claims.is_object() {
        return Err(invalid.into());
    }
    let profile = &claims["https://api.openai.com/profile"];
    let name = [
        &claims["name"],
        &profile["name"],
        &claims["email"],
        &profile["email"],
    ]
    .into_iter()
    .filter_map(serde_json::Value::as_str)
    .map(str::trim)
    .find(|text| !text.is_empty() && text.len() <= 320 && !text.chars().any(char::is_control))
    .map(str::to_owned);
    Ok(name)
}

// 只接收 ChatGPT 登录文件，不发送请求，也不将文件内容带入错误或页面。
fn login_backup(source: &Path) -> Result<LoginFile, String> {
    local_file(source)?.ok_or("所选文件不存在")?;
    let data = fs::read(source).map_err(|_| "无法读取所选文件")?;
    let root: serde_json::Value =
        serde_json::from_slice(&data).map_err(|_| "所选文件不是有效的 JSON")?;
    if (!root["auth_mode"].is_null() && root["auth_mode"] != "chatgpt")
        || [
            "OPENAI_API_KEY",
            "personal_access_token",
            "bedrock_api_key",
            "bedrock_access_keys",
        ]
        .iter()
        .any(|key| !root[*key].is_null())
        || !["id_token", "access_token", "refresh_token"]
            .iter()
            .all(|key| {
                root["tokens"][*key]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty())
            })
    {
        return Err("请选择 Codex 使用 ChatGPT 登录后保存的 auth.json，不支持 API Key 文件".into());
    }
    let name = account_name(root["tokens"]["id_token"].as_str().unwrap_or_default())?;
    let multiple = !root["other_sessions"].is_null()
        && !root["other_sessions"].as_array().is_some_and(Vec::is_empty);
    Ok(LoginFile {
        data,
        name,
        multiple,
    })
}

impl Store {
    // 恢复和备份均以 CODEX_HOME 为准，不能从页面指定凭据来源。
    fn saved_login(&self) -> Result<LoginFile, String> {
        self.file_login_profile()?;
        let path = self.codex_home.join("auth.json");
        if !path.try_exists().map_err(|_| "无法检查本机登录文件")? {
            return Err("未找到本机 auth.json".into());
        }
        login_backup(&path).map_err(|_| "未识别到可用的 ChatGPT 登录文件".into())
    }

    // 只导出确认时的个人文件快照；选址期间账号发生变化或目标已存在时不写入。
    pub(crate) fn backup_login(
        &self,
        choose: impl FnOnce(Option<&str>) -> Option<PathBuf>,
    ) -> Result<String, String> {
        let login = self.saved_login()?;
        if login.multiple {
            return Err("auth.json 包含多个账号，为避免同时导出其他登录，已停止备份".into());
        }
        let Some(path) = choose(login.name.as_deref()) else {
            return Ok("已取消备份".into());
        };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            return Err("请保存为新的 .json 文件".into());
        }
        let _guard = self.lock()?;
        if self.saved_login()?.data != login.data {
            return Err("登录文件已变化，请重新确认账号再备份".into());
        }
        // 即使系统选择器已提示替换，也不覆盖已有登录、历史备份或链接。
        private_temp(&path, &login.data)?
            .persist_noclobber(&path)
            .map_err(|error| {
                if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                    "文件已存在，请选择新的备份文件名"
                } else {
                    "无法保存登录备份，请检查文件夹权限"
                }
            })?;
        Ok("已备份当前 auth.json，请妥善保管，勿分享给他人".into())
    }

    // 选择与确认期间不占文件锁；写入前重新核验登录策略和目标状态，避免覆盖新登录。
    pub(crate) fn restore_login(
        &self,
        source: &Path,
        confirm: impl FnOnce(bool) -> Result<bool, String>,
    ) -> Result<String, String> {
        self.ensure_official_login()?;
        let path = self.codex_home.join("auth.json");
        let before = local_file(&path)?;
        let data = login_backup(source)?.data;
        if !confirm(before.is_some())? {
            return Ok("已取消导入，登录文件未修改".into());
        }
        let _guard = self.lock()?;
        if sessions::has_pending(&self.data_dir)? {
            return Err("存在未完成的配置变更，请先通过“处理会话”恢复".into());
        }
        self.ensure_official_login()?;
        // 与 Codex 的文件存储共用 auth.lock，不能与客户端的登录刷新交错。
        let lock_path = self.codex_home.join("auth.lock");
        local_file(&lock_path)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|_| "无法打开 Codex 登录锁")?;
        lock.try_lock()
            .map_err(|_| "Codex 正在更新登录，请退出后重试")?;
        let stamp = |info: &fs::Metadata| (info.len(), info.modified().ok());
        if local_file(&path)?.as_ref().map(stamp) != before.as_ref().map(stamp) {
            return Err("登录文件在确认期间已变化，请重新导入".into());
        }
        if before.is_some() {
            let original = fs::read(&path).map_err(|_| "无法备份当前登录文件，已停止导入")?;
            if original == data {
                return Ok("登录文件与当前文件相同，无需替换".into());
            }
            // 只保留上一份，备份失败时不替换当前文件；不把凭据带入 Relay 的配置或日志。
            let backup = self.codex_home.join("auth.relay-backup.json");
            local_file(&backup)?;
            atomic_write(&backup, &original)?;
        }
        atomic_write(&path, &data)?;
        Ok("已导入 auth.json，请重新打开 Codex 确认账号".into())
    }
}

// 仅向已验证的本机页面返回显示名称，不返回原文件、账号 ID 或其他身份字段。
#[tauri::command]
pub async fn read_account(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
) -> Result<String, String> {
    let verified = session.settings.lock().await;
    verified.as_ref().ok_or("请先验证 API Key")?;
    let _guard = store.lock()?;
    Ok(store
        .saved_login()?
        .name
        .unwrap_or_else(|| "已保存登录，未提供名称".into()))
}

// 当前账号的敏感备份只允许用户明确确认并通过系统对话框指定本机新文件。
#[tauri::command]
pub async fn export_auth(
    window: tauri::WebviewWindow,
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
) -> Result<String, String> {
    let verified = session.settings.lock().await;
    verified.as_ref().ok_or("请先验证 API Key")?;
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.backup_login(|name| {
            let label = name.unwrap_or("未提供名称");
            let result = MessageDialog::new()
                .set_parent(&window)
                .set_level(MessageLevel::Warning)
                .set_title("备份本人的 auth.json？")
                .set_description(format!("当前账号：{label}\n备份含明文登录凭据。仅保存到本机私人目录，不要放入共享或云同步文件夹。"))
                .set_buttons(MessageButtons::OkCancel)
                .show();
            if result != MessageDialogResult::Ok {
                return None;
            }
            FileDialog::new()
                .set_parent(&window)
                .set_title("选择新的本机备份文件")
                .set_directory(&store.codex_home)
                .set_file_name("auth-backup.json")
                .add_filter("JSON", &["json"])
                .save_file()
        })
    })
    .await
    .map_err(|_| "备份中断，请检查目标文件".to_string())?
}

// 文件路径仅来自系统选择器；页面不能指定文件或取得任何登录内容。
#[tauri::command]
pub async fn import_auth(
    window: tauri::WebviewWindow,
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
) -> Result<String, String> {
    let verified = session.settings.lock().await;
    verified.as_ref().ok_or("请先验证 API Key")?;
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.ensure_official_login()?;
        let Some(source) = FileDialog::new()
            .set_parent(&window)
            .set_title("选择你自己的 Codex 登录备份")
            .set_directory(&store.codex_home)
            .add_filter("auth.json", &["json"])
            .pick_file()
        else {
            return Ok("已取消选择文件".into());
        };
        store.restore_login(&source, |exists| {
            let notice = if exists {
                "将替换此 Codex 的 auth.json（包括已保存的账号），并在同目录保留上一份 auth.relay-backup.json。"
            } else {
                "将在此 Codex 的配置目录创建 auth.json。"
            };
            let result = MessageDialog::new()
                .set_parent(&window)
                .set_level(MessageLevel::Warning)
                .set_title("导入官方账号？")
                .set_description(format!("{notice}\n只使用你本人的登录备份。请先退出 Codex、CLI 和编辑器后端。"))
                .set_buttons(MessageButtons::OkCancel)
                .show();
            if result != MessageDialogResult::Ok {
                return Ok(false);
            }
            Client::ensure_no_session_writers()
                .map_err(|_| "无法确认 Codex 已退出。请关闭 Codex、CLI 和编辑器后端后重试")?;
            Ok(true)
        })
    })
    .await
    .map_err(|_| "导入异常中断，请检查 Codex 登录文件".to_string())?
}

// 仅允许可直接展示的代理地址与绕过列表，拒绝凭据、变量展开和换行注入。
fn validate_proxy(key: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }
    if key == "NO_PROXY" {
        if value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".,-_:*/[] ".contains(c))
        {
            return Ok(());
        }
        return Err("NO_PROXY 仅支持逗号分隔的主机名、IP 和网段".into());
    }
    let valid = !value
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "@?#$%'\"\\`".contains(c))
        && value.contains("://")
        && reqwest::Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
                && url.host().is_some()
                && matches!(url.path(), "" | "/")
                && url.port() != Some(0)
        });
    if !valid {
        return Err(format!(
            "{key} 需要不含账号密码的 HTTP、HTTPS 或 SOCKS5 代理地址"
        ));
    }
    Ok(())
}

// 不展开变量；遇到跨行赋值时停止，避免读写其他字符串里形似代理的行。
fn single_line(value: &str) -> bool {
    let mut quoted = None;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (None, '#') => break,
            (None, '"' | '\'') => quoted = Some(c),
            (Some(q), _) if q == c => quoted = None,
            (_, '\\') if quoted != Some('\'') => {
                if chars.next().is_none() {
                    return false;
                }
            }
            _ => {}
        }
    }
    quoted.is_none()
}

// 解析并按原行更新四项代理。保留其他变量、键名大小写、注释和换行，不向页面返回源文件。
fn edit_proxy(text: &str, changes: Option<&Proxy>) -> Result<(Proxy, String), String> {
    let mut values = Proxy::new();
    let mut output = String::with_capacity(text.len());
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let Some((name, rhs)) = body.split_once('=') else {
            output.push_str(line);
            continue;
        };
        let name = name.trim_start_matches('\u{feff}').trim();
        if name.starts_with('#') {
            output.push_str(line);
            continue;
        }
        let key = name
            .strip_prefix("export")
            .and_then(|rest| rest.strip_prefix(char::is_whitespace))
            .unwrap_or(name)
            .trim()
            .to_ascii_uppercase();
        let rhs = rhs.trim_start();
        if !single_line(rhs) {
            return Err(".env 包含多行值，请直接在文件中编辑代理".into());
        }
        if !PROXY_KEYS.contains(&key.as_str()) {
            output.push_str(line);
            continue;
        }
        let (raw, comment) = rhs.split_at(rhs.find('#').unwrap_or(rhs.len()));
        let raw = raw.trim_end();
        let value = if raw.starts_with(['"', '\'']) {
            raw[1..]
                .strip_suffix(raw.as_bytes()[0] as char)
                .ok_or("代理值引号不完整，请检查 .env")?
        } else {
            raw
        };
        validate_proxy(&key, value)?;
        if values.insert(key.clone(), value.into()).is_some() {
            return Err(format!(".env 中有重复的 {key}，请先合并后重新读取"));
        }
        let Some(next) = changes
            .and_then(|map| map.get(&key))
            .filter(|s| *s != value)
        else {
            output.push_str(line);
            continue;
        };
        if !next.is_empty() {
            let start = body.len() - rhs.len();
            output.push_str(&body[..start]);
            if next.contains(' ') || raw.starts_with(['"', '\'']) {
                output.push_str(&format!("\"{next}\""));
            } else {
                output.push_str(next);
            }
            if !comment.is_empty() {
                output.push(' ');
            }
        }
        if !next.is_empty() || !comment.is_empty() {
            output.push_str(comment);
            output.push_str(&line[body.len()..]);
        }
    }
    for key in PROXY_KEYS {
        if values.contains_key(key) {
            continue;
        }
        values.insert(key.into(), String::new());
        if let Some(value) = changes
            .and_then(|map| map.get(key))
            .filter(|s| !s.is_empty())
        {
            if !output.is_empty() && !output.ends_with('\n') {
                output.push_str(newline);
            }
            output.push_str(&format!("{key}=\"{value}\"{newline}"));
        }
    }
    Ok((values, output))
}

impl Store {
    // 代理是 CODEX_HOME 的共享配置，读写独立于配置切换，未保存的表单不触碰文件。
    pub(crate) fn proxy_settings(&self, update: Option<(&Proxy, &Proxy)>) -> Result<Proxy, String> {
        let _guard = self.lock()?;
        let path = self.codex_home.join(".env");
        local_file(&path)?;
        let original = read_optional(&path)?;
        let text = original.as_deref().unwrap_or_default();
        if let Some((_, next)) = update {
            if next.len() != PROXY_KEYS.len() {
                return Err("代理设置字段不完整".into());
            }
            for key in PROXY_KEYS {
                validate_proxy(key, next.get(key).ok_or("代理设置字段不完整")?)?;
            }
        }
        let (current, output) = edit_proxy(text, update.map(|(_, next)| next))?;
        let Some((expected, next)) = update else {
            return Ok(current);
        };
        // 在最新文件上合并无关修改；代理自身已变或写入前又有编辑时拒绝覆盖。
        if &current != expected || read_optional(&path)? != original {
            return Err(PROXY_CONFLICT.into());
        }
        if output.len() as u64 > MAX_FILE_BYTES {
            return Err("保存后 .env 超过 1 MiB，已停止写入".into());
        }
        if output != text {
            atomic_write(&path, output.as_bytes())?;
        }
        Ok(next.clone())
    }
}

// 通过公司 Key 验证后才允许读取可展示的四个代理字段。
#[tauri::command]
pub async fn read_proxy(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
) -> Result<Proxy, String> {
    let verified = session.settings.lock().await;
    verified.as_ref().ok_or("请先验证 API Key")?;
    store.proxy_settings(None)
}

// 独立保存代理，不修改认证文件、系统代理或当前配置归属。
#[tauri::command]
pub async fn save_proxy(
    store: tauri::State<'_, Store>,
    session: tauri::State<'_, Session>,
    expected: Proxy,
    proxy: Proxy,
) -> Result<Proxy, String> {
    let verified = session.settings.lock().await;
    verified.as_ref().ok_or("请先验证 API Key")?;
    store.proxy_settings(Some((&expected, &proxy)))
}
