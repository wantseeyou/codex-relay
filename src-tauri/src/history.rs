//! 只读浏览本机 Codex 对话。与需要验证 Key、关闭客户端的归属迁移相互独立。
use crate::{config::Store, sessions};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{value::RawValue, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, ErrorKind, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::{async_runtime, State};
use walkdir::WalkDir;

mod trace;

type Files = HashMap<String, PathBuf>;

/// 只在进程内保留上次扫描出的文件位置，不缓存对话正文。
#[derive(Default)]
pub struct History {
    /// 快照按物理 rollout ID 寻址，前端不能指定任意本地路径。
    files: async_runtime::Mutex<Arc<Files>>,
}

/// 供界面按时间、项目和归档状态筛选的轻量会话摘要。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    /// Codex 线程 ID，恢复历史版本后仍保持不变。
    id: String,
    /// 当前历史文件的 ID，用于读取选中的版本。
    rollout_id: String,
    /// 当前线程名称，缺失时为空。
    title: String,
    /// 线程工作目录；无索引时留空。
    cwd: String,
    /// 索引更新时间，缺失时使用文件名中的本地创建时间。
    updated_at: String,
    /// 由文件实际所在目录决定，不受数据库同步延迟影响。
    archived: bool,
}

/// 本次扫描的可用会话及不影响阅读的局部错误。
#[derive(Default, Serialize)]
pub struct Catalog {
    /// 每个本地线程只展示当前版本。
    threads: Vec<Summary>,
    /// 缺失的可选索引不算错误；无法读取时提示用户。
    warnings: Vec<&'static str>,
}

/// 本地对话中可见的单条消息，不包含工具载荷或内部推理。
#[derive(Serialize)]
pub struct Message {
    /// user 或 assistant，分别用于用户提问和 Codex 回复。
    role: &'static str,
    /// 原始时间戳，旧记录可能缺失。
    timestamp: String,
    /// 可选择和检索的纯文本。
    text: String,
    /// 区分中途进展与最终答复。
    progress: bool,
    /// 当轮实际使用的模型，历史未记录时留空。
    model: String,
}

/// 当前所选线程的对话投影，按文件记录顺序排列。
#[derive(Default, Serialize)]
pub struct Conversation {
    /// 消息按继承的历史、当前对话的先后顺序排列。
    messages: Vec<Message>,
    /// 时间线只引用消息位置，不重复存储对话文本。
    #[serde(flatten)]
    trace: trace::Trace,
    /// 无数据库时从会话首行补充工作目录。
    cwd: String,
    /// 有损坏记录、过大行或缺失的分支前缀时提示内容不完整。
    incomplete: bool,
    /// 仅用于合并相邻的双写消息，不跨会话持久化。
    #[serde(skip)]
    last_event: Option<bool>,
}

// 回退后的文件名为「线程 ID_物理 ID」，旧版本仍可能被分支引用，不能作为新会话重复列出。
fn rollout_ids(path: &Path) -> Option<(&str, &str)> {
    let name = path.file_name()?.to_str()?.strip_prefix("rollout-")?;
    let stem = name
        .strip_suffix(".jsonl.zst")
        .or_else(|| name.strip_suffix(".jsonl"))?;
    let ids = stem.get(20..)?;
    let (thread, rollout) = ids.split_once('_').unwrap_or((ids, ids));
    let valid = |id: &str| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| match i {
                8 | 13 | 18 | 23 => b == b'-',
                _ => b.is_ascii_hexdigit(),
            })
    };
    (valid(thread) && valid(rollout)).then_some((thread, rollout))
}

// 仅枚举目录，不打开每份历史；压缩切换期间优先保留仍可追加的普通文件。
fn discover(root: &Path, files: &mut Files, entries: &mut HashMap<String, Summary>) -> bool {
    let mut complete = true;
    for entry in WalkDir::new(root).follow_root_links(false) {
        let file = match entry {
            Ok(entry) if entry.file_type().is_file() => entry,
            Ok(_) => continue,
            Err(error)
                if error.depth() == 0
                    && error
                        .io_error()
                        .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                continue
            }
            Err(_) => {
                complete = false;
                continue;
            }
        };
        let Some((id, rollout)) = rollout_ids(file.path()) else {
            continue;
        };
        let date = created_at(file.path());
        // 索引损坏或缺失时按文件时间选最新版本，所有旧文件仍留在只读路径表中。
        if entries
            .get(id)
            .is_none_or(|current| date > current.updated_at)
        {
            entries.insert(
                id.to_owned(),
                Summary {
                    id: id.to_owned(),
                    rollout_id: rollout.to_owned(),
                    archived: false,
                    title: String::new(),
                    cwd: String::new(),
                    updated_at: date,
                },
            );
        }
        if !files.contains_key(rollout) || file.path().extension().is_some_and(|e| e == "jsonl") {
            files.insert(rollout.to_owned(), file.into_path());
        }
    }
    complete
}

// 文件名记录本地时间，不能附加 UTC 标记导致列表跨日。
fn created_at(path: &Path) -> String {
    let Some(stamp) = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.get(8..27))
    else {
        return String::new();
    };
    match stamp.split_once('T') {
        Some((day, time)) => format!("{day}T{}", time.replace('-', ":")),
        None => String::new(),
    }
}

// 名称索引为追加格式，重命名以后以最后一条完整记录为准。
fn read_names(home: &Path, entries: &mut HashMap<String, Summary>) -> Result<(), ()> {
    let path = home.join("session_index.jsonl");
    if path.is_symlink() {
        return Err(());
    }
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(()),
    };
    let mut complete = true;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|_| ())?;
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            complete = false;
            continue;
        };
        let Some(entry) = row["id"].as_str().and_then(|id| entries.get_mut(id)) else {
            continue;
        };
        if let Some(name) = row["thread_name"].as_str().filter(|s| !s.trim().is_empty()) {
            entry.title = name.trim().chars().take(180).collect();
        }
        if let Some(date) = row["updated_at"].as_str() {
            entry.updated_at = date.to_string();
        }
    }
    complete.then_some(()).ok_or(())
}

// 只选择版本号最高的原生状态库，不把日志库、远程目录或备份当成会话源。
fn state_db(home: &Path) -> Result<Option<PathBuf>, ()> {
    if !home.is_absolute() {
        return Err(());
    }
    let mut latest = None;
    for item in fs::read_dir(home).map_err(|_| ())? {
        let item = item.map_err(|_| ())?;
        let name = item.file_name();
        let Some(version) = name
            .to_str()
            .and_then(|s| s.strip_prefix("state_"))
            .and_then(|s| s.strip_suffix(".sqlite"))
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if item.file_type().map_err(|_| ())?.is_file()
            && latest.as_ref().is_none_or(|(v, _)| version > *v)
        {
            latest = Some((version, item.path()));
        }
    }
    Ok(latest.map(|(_, path)| path))
}

// 按本机文件 ID 走 threads 主键批量取摘要，查询上限等于候选数，不读取整段提示或会话正文。
fn enrich(
    path: &Path,
    files: &Files,
    entries: &mut HashMap<String, Summary>,
) -> rusqlite::Result<()> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(500))?;
    let columns = db
        .prepare("PRAGMA table_info(threads)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    // 旧版没有单独的 name 和子代理昵称；只在固定白名单内选择列。
    let name = if columns.contains("name") {
        "name"
    } else {
        "NULL"
    };
    let nickname = if columns.contains("agent_nickname") {
        "agent_nickname"
    } else {
        "NULL"
    };
    let ids = Value::from_iter(entries.keys().cloned()).to_string();
    let mut query = db.prepare(&format!(
        "SELECT id, rollout_path, cwd, datetime(updated_at, 'unixepoch') || 'Z',
         substr(COALESCE(NULLIF(trim({name}), ''), NULLIF(trim(title), ''), {nickname}), 1, 180)
         FROM threads WHERE id IN (SELECT value FROM json_each(?1)) LIMIT json_array_length(?1)"
    ))?;
    let mut rows = query.query([ids])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let file: String = row.get(1)?;
        let Some(entry) = entries.get_mut(&id) else {
            continue;
        };
        // 索引中的路径可能已经过期或跨设备，只用它匹配本次发现的版本，绝不直接打开。
        if let Some((owner, current)) = rollout_ids(Path::new(&file)) {
            if owner == id && files.contains_key(current) {
                entry.rollout_id = current.to_owned();
            }
        }
        entry.cwd = row.get(2)?;
        if let Some(date) = row.get::<_, Option<String>>(3)? {
            entry.updated_at = date.replacen(' ', "T", 1);
        }
        if let Some(title) = row.get::<_, Option<String>>(4)? {
            entry.title = title;
        }
    }
    Ok(())
}

// 以磁盘历史为准，元数据失效时仍让用户打开普通和归档会话。
fn catalog(store: &Store) -> (Catalog, Files) {
    let mut result = Catalog::default();
    let mut files = Files::new();
    // 先解析受信任的 CODEX_HOME 本身，兼容 macOS 的 /var 别名及 Windows 长路径前缀。
    let home = match fs::canonicalize(&store.codex_home) {
        Ok(path) => path,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                result.warnings.push("无法访问 Codex 目录");
            }
            return (result, files);
        }
    };
    let mut entries = HashMap::new();
    let active = discover(&home.join("sessions"), &mut files, &mut entries);
    let archived = home.join("archived_sessions");
    if !discover(&archived, &mut files, &mut entries) || !active {
        result.warnings.push("部分会话目录无法读取");
    }
    if files.is_empty() {
        return (result, files);
    }
    if read_names(&home, &mut entries).is_err() {
        result.warnings.push("部分会话名称无法读取");
    }
    let db = store
        .sqlite_home()
        .map_err(|_| ())
        .and_then(|home| state_db(&home));
    let failed = match db {
        Ok(Some(path)) => enrich(&path, &files, &mut entries).is_err(),
        Ok(None) => false,
        Err(_) => true,
    };
    if failed {
        result
            .warnings
            .push("本机索引不可用，部分标题、项目或时间可能缺失");
    }
    for entry in entries.values_mut() {
        entry.archived = files[&entry.rollout_id].starts_with(&archived);
    }
    result.threads = entries.into_values().collect();
    (result, files)
}

/// 列出当前 CODEX_HOME 的本地线程，独立于服务连接与验证状态。
#[tauri::command]
pub async fn list_history(
    store: State<'_, Store>,
    history: State<'_, History>,
) -> Result<Catalog, String> {
    let store = store.inner().clone();
    // 串行刷新，避免关闭后立即重开时旧扫描覆盖新路径；正在解压的分支仍持有原快照。
    let mut snapshot = history.files.lock().await;
    let (catalog, files) = async_runtime::spawn_blocking(move || catalog(&store))
        .await
        .map_err(|_| "读取本机会话列表失败")?;
    *snapshot = Arc::new(files);
    Ok(catalog)
}

/// 先识别记录类型，跳过无关事件和内部推理。
#[derive(Deserialize)]
struct Record<'a> {
    /// 原生 JSONL 行类型。
    #[serde(rename = "type")]
    kind: &'a str,
    /// 可选的消息产生时间。
    timestamp: Option<&'a str>,
    /// 只解析对话所需的字段。
    #[serde(borrow)]
    payload: Body<'a>,
}

/// 新旧版 Codex 共用的消息字段；内容在确认是可见对话后才解析。
#[derive(Clone, Copy, Deserialize)]
struct Body<'a> {
    /// 事件名或完成项类型。
    #[serde(rename = "type")]
    kind: Option<&'a str>,
    /// 结构化完成项和模型副本的共同标识。
    id: Option<&'a str>,
    /// response_item 的发送者。
    role: Option<&'a str>,
    /// 回复阶段，旧记录缺失时作为普通回复。
    phase: Option<&'a str>,
    /// 旧版事件的纯文本消息。
    message: Option<&'a RawValue>,
    /// 少数导出的会话只在任务收尾事件保留最终答复。
    last_agent_message: Option<&'a RawValue>,
    /// 新版完成项中嵌套的消息。
    item: Option<&'a RawValue>,
    /// 文本和图片组成的消息片段。
    content: Option<&'a RawValue>,
}

/// 只反序列化片段类型和原文，跳过图片地址、文件路径及二进制内容。
#[derive(Deserialize)]
struct Part<'a> {
    /// 新旧格式的文本或附件类型。
    #[serde(rename = "type")]
    kind: &'a str,
    /// 仅文本片段携带的可见原文。
    text: Option<String>,
}

// 原始消息和压缩后的替换历史使用相同的正文范围，未知片段不能按普通文本展示。
fn visible_part(kind: &str, text: Option<String>) -> Option<String> {
    match kind {
        "input_text" | "output_text" | "text" | "Text" => text,
        "image" | "localImage" | "local_image" | "input_image" | "output_image" => {
            Some("[图片]".into())
        }
        _ => None,
    }
}

// 保留多段原文与图片位置，兼容纯字符串消息，不读取附件或访问外部链接。
fn message_parts(raw: &RawValue) -> Option<Vec<String>> {
    if raw.get().starts_with('"') {
        return Some(vec![serde_json::from_str(raw.get()).ok()?]);
    }
    let content = serde_json::from_str::<Vec<Part>>(raw.get()).ok()?;
    Some(
        content
            .into_iter()
            .filter_map(|part| visible_part(part.kind, part.text))
            .collect(),
    )
}

// 按 Codex 的片段标记区分注入内容和用户提问；保留标签原文供搜索与核对。
fn user_context(text: &str) -> Option<&'static str> {
    let part = text.trim_start();
    if part.starts_with("# AGENTS.md instructions") {
        return Some("AGENTS.md");
    }
    if part.starts_with("# AGENT.md instructions") {
        return Some("AGENT.md");
    }
    let title = match part.strip_prefix('<')?.split_once('>')?.0 {
        "user_instructions" => "用户指令",
        "environment_context" | "environments_instructions" => "环境信息",
        "turn_aborted" => "中断说明",
        "skills_instructions" => "技能说明",
        "plugins_instructions" | "apps_instructions" | "catalog_apps_instructions" => "插件与应用",
        "tools" => "工具定义",
        "collaboration_mode" | "multi_agent_mode" => "协作模式",
        "context_window" | "context_window_guidance" => "上下文窗口",
        _ => return None,
    };
    Some(title)
}

// 将模型上下文从双写的对话中分离，保留原始角色和时序，不改变消息计数。
fn project(record: &Record<'_>, trace: &mut trace::Trace, after: usize) -> Option<(Message, bool)> {
    let event = record.kind == "event_msg";
    let mut data = record.payload;
    let role = match (record.kind, data.kind?) {
        ("event_msg", "user_message") => "user",
        ("event_msg", "agent_message") => "assistant",
        ("event_msg", "developer_message") => "developer",
        ("event_msg", "system_message") => "system",
        ("event_msg", "task_complete") => {
            data.message = data.last_agent_message;
            "assistant"
        }
        ("event_msg", "item_completed") => {
            data = serde_json::from_str(data.item?.get()).ok()?;
            match data.kind? {
                "UserMessage" => "user",
                "AgentMessage" => "assistant",
                "DeveloperMessage" => "developer",
                "SystemMessage" => "system",
                _ => return None,
            }
        }
        ("response_item", "message") => data.role?,
        ("response_item", "agent_message") => "agent",
        _ => return None,
    };
    let timestamp = record.timestamp.unwrap_or_default();
    let parts = message_parts(data.content.or(data.message)?)?;
    let parts = match role {
        "assistant" => parts,
        "user" => parts
            .into_iter()
            .filter_map(|text| {
                if let Some(title) = user_context(&text) {
                    trace.context(after, timestamp, title, "user", text);
                    return None;
                }
                // 图片标签包含本机路径；图片位置已有独立占位。
                let part = text.trim();
                if part == "</image>" || part.starts_with("<image ") && part.ends_with('>') {
                    return None;
                }
                Some(text)
            })
            .collect(),
        _ => {
            let (title, source) = match role {
                "system" => ("系统提示词", "system"),
                "developer" => ("开发者指令", "developer"),
                "agent" => ("Agent 消息", "agent"),
                "tool" => ("工具消息", "tool"),
                _ => return None,
            };
            trace.context(after, timestamp, title, source, parts.join("\n"));
            return None;
        }
    };
    let text = parts.join("\n");
    if text.trim().is_empty() {
        return None;
    }
    Some((
        Message {
            role: if role == "user" { "user" } else { "assistant" },
            timestamp: timestamp.to_owned(),
            progress: data.phase == Some("commentary"),
            model: trace.model.clone(),
            text,
        },
        event,
    ))
}

// 图片输入的模型副本可能附带额外路径说明，仍须核对问题原文，避免误合并相邻的两次提问。
fn mirrors(event: &Message, response: &Message) -> bool {
    if event.role != response.role {
        return false;
    }
    if event.text == response.text {
        return true;
    }
    let question = event.text.split("[图片]").next().unwrap_or_default().trim();
    event.role == "user"
        && response.text.contains("[图片]")
        && !question.is_empty()
        && response.text.trim_start().starts_with(question)
}

impl Conversation {
    // 相同消息可能同时写入事件和模型输入；只合并相邻的不同来源，保留真实的重复提问。
    fn push(&mut self, message: Message, event: bool) {
        if let Some(previous) = self
            .messages
            .last_mut()
            .filter(|_| self.last_event == Some(!event))
        {
            let duplicate = if event {
                mirrors(&message, previous)
            } else {
                mirrors(previous, &message)
            };
            if duplicate {
                if event {
                    *previous = message;
                }
                self.last_event = None;
                return;
            }
        }
        self.messages.push(message);
        self.last_event = Some(event);
    }

    // 分支只继承来源文件指定的解压字节前缀，不展示分叉之后的其他对话。
    fn read(
        &mut self,
        files: &Files,
        id: &str,
        end: Option<u64>,
        visited: &mut HashSet<String>,
    ) -> Result<(), String> {
        const MAX_LINE: u64 = 16 * 1024 * 1024;
        if visited.len() >= 64 || !visited.insert(id.to_owned()) {
            return Err("分支历史引用异常".into());
        }
        let path = files.get(id).ok_or("会话不存在，请刷新列表")?;
        // 扫描后文件可能被移动或替换，重新核对真实路径，拒绝目录和文件符号链接。
        if fs::canonicalize(path).as_ref().ok() != Some(path) {
            return Err("会话文件已移走或不可访问，请刷新列表".into());
        }
        let mut reader = sessions::reader(path)?.take(end.unwrap_or(u64::MAX));
        let mut line = Vec::new();
        let mut first = true;
        loop {
            line.clear();
            let size = (&mut reader)
                .take(MAX_LINE)
                .read_until(b'\n', &mut line)
                .map_err(|_| "会话文件读取失败，请检查文件是否完整")?;
            if size == 0 {
                break;
            }
            if size as u64 == MAX_LINE && !line.ends_with(b"\n") {
                // 含超大附件的记录可能占用数百 MB，跳至下一行后仍能查看后续对话。
                reader.skip_until(b'\n').map_err(|_| "无法跳过过大的记录")?;
                self.incomplete = true;
                continue;
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<Record>(&line) else {
                // Codex 正在追加的末行不一定已写完，不能因此丢弃此前的消息。
                self.incomplete = true;
                continue;
            };
            if first && record.kind == "session_meta" {
                let meta: Value = serde_json::from_slice(&line).map_err(|_| "会话元数据无效")?;
                let payload = &meta["payload"];
                if self.cwd.is_empty() {
                    self.cwd = payload["cwd"].as_str().unwrap_or_default().to_owned();
                }
                let base = &payload["history_base"];
                if !base.is_null() {
                    match (base["thread_id"].as_str(), base["end_byte_offset"].as_u64()) {
                        (_, Some(0)) => {}
                        (Some(parent), Some(limit)) => {
                            if self.read(files, parent, Some(limit), visited).is_err() {
                                self.incomplete = true;
                            }
                        }
                        _ => self.incomplete = true,
                    }
                }
                // 先继承分叉点之前的记录，再加入当前会话的基础指令，避免倒置历史。
                self.trace.metadata(
                    payload,
                    self.messages.len(),
                    record.timestamp.unwrap_or_default(),
                    "session_meta",
                );
            } else {
                self.trace.observe(&record, &line, self.messages.len());
                if let Some((message, event)) =
                    project(&record, &mut self.trace, self.messages.len())
                {
                    // 任务收尾还会复述已写入的最终消息，不把它误计为第二次答复。
                    let repeated = record.payload.kind == Some("task_complete")
                        && self
                            .messages
                            .last()
                            .is_some_and(|last| mirrors(last, &message));
                    if !repeated {
                        self.push(message, event);
                    }
                }
            }
            first = false;
        }
        self.incomplete |= end.is_some() && reader.limit() > 0;
        Ok(())
    }
}

// 只打开当前选中的会话及其显式继承的历史，不修改原始文件、数据库或设置。
fn conversation(files: &Files, id: &str) -> Result<Conversation, String> {
    let mut result = Conversation::default();
    result.read(files, id, None, &mut HashSet::new())?;
    Ok(result)
}

/// 按最近一次本地扫描得到的物理 ID 读取对话，调用方不提供文件路径或 API Key。
#[tauri::command]
pub async fn read_history(
    history: State<'_, History>,
    rollout_id: String,
) -> Result<Conversation, String> {
    let files = history.files.lock().await.clone();
    async_runtime::spawn_blocking(move || conversation(&files, &rollout_id))
        .await
        .map_err(|_| "读取会话内容失败")?
}

#[cfg(test)]
mod tests;
