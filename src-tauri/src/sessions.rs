use crate::config::{atomic_write, LEGACY_PROVIDER, PROVIDER};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

struct Rollout {
    /// 会话文件的实际位置。
    path: PathBuf,
    /// 文件名中的 rollout ID，恢复版本可能不同于稳定 thread ID。
    id: String,
    /// 原始首行，包含换行符。
    head: Vec<u8>,
    /// 保留所有字段的首行 JSON。
    meta: Value,
    /// 是否需要切换 Provider。
    switch: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct FileChange {
    /// 待替换的绝对路径。
    path: PathBuf,
    /// 原文件备份；空值表示原文件不存在。
    backup: Option<PathBuf>,
    /// 已准备完成的新文件。
    staged: PathBuf,
    /// 替换前校验值。
    before: Option<String>,
    /// 替换后校验值。
    after: String,
}

#[derive(Serialize, Deserialize)]
struct RowChange {
    /// 主键第一部分。
    id: String,
    /// 可选的主键第二部分。
    second: Option<String>,
    /// 字段原值。
    before: Value,
    /// 字段目标值。
    after: Value,
}

#[derive(Serialize, Deserialize)]
struct ColumnChange {
    /// 白名单内的目标表。
    table: String,
    /// 主键列。
    key: String,
    /// 可选的复合主键列。
    second_key: Option<String>,
    /// 白名单内待修改字段。
    column: String,
    /// 本次修改的字段前后值。
    rows: Vec<RowChange>,
}

#[derive(Serialize, Deserialize)]
struct DatabaseChange {
    /// 现有 SQLite 文件位置。
    path: PathBuf,
    /// 完整在线备份，用于人工核查和恢复。
    backup: PathBuf,
    /// 用于定点恢复的行级变更。
    changes: Vec<ColumnChange>,
}

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    /// prepared 在全部提交后才变为 complete，失败恢复后为 rolled_back。
    state: String,
    /// 配置、设置、目录和会话文件的变更。
    files: Vec<FileChange>,
    /// SQLite 的定点变更。
    databases: Vec<DatabaseChange>,
}

pub struct Migration {
    /// 本次独立备份目录。
    pub directory: PathBuf,
    /// 提交日志前自动清理未完成的备份准备。
    staging: Option<tempfile::TempDir>,
    /// 实际切换归属的会话文件数。
    pub session_count: usize,
    /// 可在崩溃后读取的操作记录。
    journal: Journal,
    /// 保持写锁直到本次操作完成。
    connections: Vec<Connection>,
}

// 打开已有数据库，禁止意外创建空库，并对占用给出明确错误。
fn open_db(path: &Path) -> Result<Connection, String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|_| "无法打开会话数据库，请检查权限或客户端版本")?;
    db.busy_timeout(std::time::Duration::from_secs(3))
        .map_err(|_| "无法配置数据库等待")?;
    Ok(db)
}

// 流式计算校验值，不将历史正文载入内存或日志。
fn digest(path: &Path) -> Result<Option<String>, String> {
    let mut input = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("无法读取待迁移文件".into()),
    };
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let size = input.read(&mut buffer).map_err(|_| "无法校验待迁移文件")?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    Ok(Some(format!("{:x}", hash.finalize())))
}

// 读取普通或压缩历史；字节位置始终按解压后的 JSONL 计算。
pub(crate) fn reader(path: &Path) -> Result<BufReader<Box<dyn Read>>, String> {
    let file = fs::File::open(path).map_err(|_| "无法读取会话文件")?;
    let input: Box<dyn Read> = if path.extension().is_some_and(|ext| ext == "zst") {
        Box::new(zstd::stream::read::Decoder::new(file).map_err(|_| "无法解压会话文件")?)
    } else {
        Box::new(file)
    };
    Ok(BufReader::new(input))
}

// 只读取完整元数据首行，限制异常首行的内存占用。
fn header(input: &mut impl BufRead) -> Result<Vec<u8>, String> {
    let mut head = Vec::new();
    input
        .take(8 * 1024 * 1024)
        .read_until(b'\n', &mut head)
        .map_err(|_| "无法读取会话元数据")?;
    if head.last() != Some(&b'\n') {
        return Err("会话首行不完整或过大，已停止迁移".into());
    }
    Ok(head)
}

// 枚举真实目录中的历史文件，不跟随可能越出会话目录的符号链接。
fn collect(dir: &Path, files: &mut Vec<PathBuf>, recursive: bool) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    if dir.is_symlink() {
        return Err("会话或数据库目录包含符号链接，已停止迁移".into());
    }
    for entry in fs::read_dir(dir).map_err(|_| "无法枚举会话目录")? {
        let entry = entry.map_err(|_| "无法读取会话目录项")?;
        let kind = entry.file_type().map_err(|_| "无法检查会话文件类型")?;
        if kind.is_symlink() {
            let path = entry.path();
            let relevant = recursive
                || path
                    .extension()
                    .is_some_and(|ext| matches!(ext.to_str(), Some("db" | "sqlite" | "sqlite3")));
            if relevant {
                return Err("会话或数据库文件包含符号链接，已停止迁移".into());
            }
            continue;
        }
        if kind.is_dir() && recursive {
            collect(&entry.path(), files, true)?;
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

// 按源归属切换官方与公司会话，第三方 Provider 保持原值。
fn managed_source(provider: Option<&str>, target: &str) -> bool {
    let provider = provider.unwrap_or("openai");
    provider != target
        && matches!(provider, "openai" | PROVIDER | LEGACY_PROVIDER)
        && (target == PROVIDER || provider != "openai")
}

// 找到 JSON 正文结束位置，行尾空白也是原生读取器支持的合法偏移。
fn header_boundary(head: &[u8]) -> usize {
    head.iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map_or(0, |index| index + 1)
}

// 按分叉依赖计算最终首行；补空格避免缩短文件导致历史偏移失效。
fn rewrite_head(
    index: usize,
    rollouts: &[Rollout],
    ids: &BTreeMap<String, usize>,
    target: &str,
    visiting: &mut BTreeSet<usize>,
    finished: &mut BTreeMap<usize, Vec<u8>>,
) -> Result<Vec<u8>, String> {
    if let Some(head) = finished.get(&index) {
        return Ok(head.clone());
    }
    if visiting.len() > 512 {
        return Err("会话分叉层级过深，已停止迁移".into());
    }
    if !visiting.insert(index) {
        return Err("会话分叉存在循环引用，已停止迁移".into());
    }
    let rollout = &rollouts[index];
    let mut meta = rollout.meta.clone();
    let mut changed = rollout.switch;
    if rollout.switch {
        meta["payload"]["model_provider"] = json!(target);
    }
    if let Some(base) = meta
        .pointer_mut("/payload/history_base")
        .filter(|base| !base.is_null())
    {
        let parent_id = base
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or("会话分叉缺少来源 ID")?;
        let parent = *ids
            .get(parent_id)
            .ok_or("会话分叉引用的历史文件缺失，已停止迁移")?;
        let parent_head = rewrite_head(parent, rollouts, ids, target, visiting, finished)?;
        let old_len = rollouts[parent].head.len() as u64;
        let offset = base
            .get("end_byte_offset")
            .and_then(Value::as_u64)
            .ok_or("会话分叉缺少有效字节位置")?;
        if offset != 0 && offset < header_boundary(&rollouts[parent].head) as u64 {
            return Err("会话分叉字节位置不完整，已停止迁移".into());
        }
        let delta = parent_head.len() as u64 - old_len;
        if offset > 0 && delta > 0 {
            base["end_byte_offset"] =
                json!(offset.checked_add(delta).ok_or("会话分叉位置超出范围")?);
            changed = true;
        }
    }
    let head = if changed {
        let mut bytes = serde_json::to_vec(&meta).map_err(|_| "无法生成会话元数据")?;
        let boundary = header_boundary(&rollout.head);
        if bytes.len() < boundary {
            bytes.resize(boundary, b' ');
        }
        bytes.extend_from_slice(&rollout.head[boundary..]);
        bytes
    } else {
        rollout.head.clone()
    };
    visiting.remove(&index);
    finished.insert(index, head.clone());
    Ok(head)
}

// 获取现有表的列，未知结构不自动迁移或新建。
fn columns(db: &Connection, table: &str) -> Result<BTreeSet<String>, String> {
    let mut stmt = db
        .prepare(&format!("PRAGMA table_info(\"{table}\")"))
        .map_err(|_| "无法检查会话数据库结构")?;
    let result = stmt
        .query_map([], |row| row.get(1))
        .map_err(|_| "无法读取数据库结构")?
        .collect::<Result<_, _>>()
        .map_err(|_| "无法解析数据库结构".into());
    result
}

// 将要变更的 SQLite 标量转成可验证的操作记录。
fn scalar(value: rusqlite::types::Value) -> rusqlite::Result<Value> {
    match value {
        rusqlite::types::Value::Null => Ok(Value::Null),
        rusqlite::types::Value::Integer(value) => Ok(json!(value)),
        rusqlite::types::Value::Text(value) => Ok(json!(value)),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

impl ColumnChange {
    // 限制恢复日志可访问的表列，防止将日志内容当成任意 SQL 执行。
    fn valid(&self) -> bool {
        matches!(
            (
                self.table.as_str(),
                self.key.as_str(),
                self.second_key.as_deref(),
                self.column.as_str()
            ),
            ("threads", "id", None, "model_provider")
                | (
                    "local_thread_catalog",
                    "thread_id",
                    Some("host_id"),
                    "model_provider"
                )
                | (
                    "local_thread_catalog_metadata",
                    "id",
                    None,
                    "catalog_revision"
                )
                | (
                    "thread_history_projection_state",
                    "thread_id",
                    None,
                    "next_rollout_byte_offset"
                )
                | (
                    "thread_turns",
                    "thread_id",
                    Some("turn_id"),
                    "rollout_byte_offset" | "rollout_end_byte_offset"
                )
        )
    }

    // 一条查询读取目标字段前镜像，完整历史正文不会进入日志。
    fn plan(
        db: &Connection,
        table: &str,
        key: &str,
        second: Option<&str>,
        column: &str,
        filter: &str,
        argument: &str,
        update: impl Fn(&str, &Value) -> Result<Value, String>,
    ) -> Result<Self, String> {
        let available = columns(db, table)?;
        let mut change = Self {
            table: table.into(),
            key: key.into(),
            second_key: second.map(str::to_string),
            column: column.into(),
            rows: Vec::new(),
        };
        if available.is_empty() {
            return Ok(change);
        }
        if !available.contains(key)
            || !available.contains(column)
            || second.is_some_and(|key| !available.contains(key))
        {
            return Err("会话数据库字段与已支持版本不一致，已停止迁移".into());
        }
        let second_sql = second
            .map(|key| format!("CAST(\"{key}\" AS TEXT)"))
            .unwrap_or("NULL".into());
        let sql = format!("SELECT CAST(\"{key}\" AS TEXT), {second_sql}, \"{column}\" FROM \"{table}\" WHERE {filter}");
        let mut stmt = db.prepare(&sql).map_err(|_| "无法规划会话数据库修改")?;
        let rows = stmt
            .query_map([argument], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    scalar(row.get(2)?)?,
                ))
            })
            .map_err(|_| "无法读取会话数据库字段")?;
        for row in rows {
            let (id, second, before) = row.map_err(|_| "会话数据库字段类型不兼容")?;
            let after = update(&id, &before)?;
            if before != after {
                change.rows.push(RowChange {
                    id,
                    second,
                    before,
                    after,
                });
            }
        }
        Ok(change)
    }

    // 以字段前后值进行批量更新或补偿恢复，不覆盖后续外部修改。
    fn execute(&self, db: &Connection, reverse: bool) -> Result<(), String> {
        if self.rows.is_empty() {
            return Ok(());
        }
        if !self.valid() {
            return Err("迁移日志包含不支持的字段，已停止恢复".into());
        }
        let rows = serde_json::to_string(&self.rows).map_err(|_| "无法读取迁移日志")?;
        let cte = "WITH changes AS (SELECT json_extract(value,'$.id') AS id, json_extract(value,'$.second') AS second, json_extract(value,'$.before') AS old, json_extract(value,'$.after') AS new FROM json_each(?1))";
        let join = format!(
            "CAST(t.\"{}\" AS TEXT) = c.id{}",
            self.key,
            self.second_key
                .as_ref()
                .map(|key| format!(" AND CAST(t.\"{key}\" AS TEXT) IS c.second"))
                .unwrap_or_default()
        );
        let allowed = if reverse {
            format!(
                "(t.\"{}\" IS c.new OR t.\"{}\" IS c.old)",
                self.column, self.column
            )
        } else {
            format!("t.\"{}\" IS c.old", self.column)
        };
        let count: i64 = db
            .query_row(
                &format!(
                    "{cte} SELECT COUNT(*) FROM \"{}\" t JOIN changes c ON {join} WHERE {allowed}",
                    self.table
                ),
                [&rows],
                |row| row.get(0),
            )
            .map_err(|_| "无法校验会话数据库前镜像")?;
        if count != self.rows.len() as i64 {
            return Err("会话数据库已被其他程序修改，停止操作以保留外部变更".into());
        }
        let (from, to) = if reverse {
            ("new", "old")
        } else {
            ("old", "new")
        };
        db.execute(&format!("{cte} UPDATE \"{}\" AS t SET \"{}\" = (SELECT c.{to} FROM changes c WHERE {join}) WHERE EXISTS (SELECT 1 FROM changes c WHERE {join} AND t.\"{}\" IS c.{from})", self.table, self.column, self.column), [&rows]).map_err(|_| "无法更新会话数据库")?;
        Ok(())
    }
}

// 流式原子替换并保留权限与修改时间，避免迁移改变历史排序。
fn replace_file(source: &Path, target: &Path) -> Result<(), String> {
    let parent = target.parent().ok_or("迁移文件没有父目录")?;
    fs::create_dir_all(parent).map_err(|_| "无法创建迁移目录")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法创建迁移临时文件")?;
    let mut input = fs::File::open(source).map_err(|_| "无法读取迁移备份")?;
    std::io::copy(&mut input, &mut temp).map_err(|_| "无法写入迁移文件")?;
    let metadata = input.metadata().map_err(|_| "无法读取文件属性")?;
    temp.as_file()
        .set_permissions(metadata.permissions())
        .map_err(|_| "无法保留文件权限")?;
    filetime::set_file_mtime(
        temp.path(),
        filetime::FileTime::from_last_modification_time(&metadata),
    )
    .map_err(|_| "无法保留文件时间")?;
    temp.as_file().sync_all().map_err(|_| "无法同步迁移文件")?;
    temp.persist(target)
        .map_err(|_| "无法替换迁移文件，请检查占用")?;
    Ok(())
}

impl Migration {
    // 为配置文件或会话变更建立可恢复事务，不扫描任何历史。
    pub fn new(data_dir: &Path) -> Result<Self, String> {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "系统时间错误")?
            .as_nanos();
        let root = data_dir.join("session-backups");
        fs::create_dir_all(&root).map_err(|_| "无法创建会话备份目录")?;
        let staging = tempfile::Builder::new()
            .prefix(&format!("{stamp}-"))
            .tempdir_in(&root)
            .map_err(|_| "无法创建本次会话备份目录")?;
        let directory = staging.path().to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
                .map_err(|_| "无法保护会话备份")?;
        }
        Ok(Self {
            directory,
            staging: Some(staging),
            session_count: 0,
            journal: Journal {
                state: "prepared".into(),
                ..Journal::default()
            },
            connections: Vec::new(),
        })
    }

    // 关闭客户端后规划文件和数据库的完整变更，写入前保留可恢复记录。
    pub fn prepare(
        data_dir: &Path,
        home: &Path,
        sqlite_home: &Path,
        target: &str,
    ) -> Result<Self, String> {
        let mut migration = Self::new(data_dir)?;
        let mut paths = Vec::new();
        collect(&home.join("sessions"), &mut paths, true)?;
        collect(&home.join("archived_sessions"), &mut paths, true)?;
        paths.sort();
        let mut rollouts = Vec::new();
        let mut ids = BTreeMap::new();
        for path in paths {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let Some(stem) = name
                .strip_suffix(".jsonl")
                .or_else(|| name.strip_suffix(".jsonl.zst"))
            else {
                continue;
            };
            if !stem.starts_with("rollout-") {
                continue;
            }
            let id = stem
                .get(stem.len().saturating_sub(36)..)
                .ok_or("会话文件名不兼容")?
                .to_string();
            if id.len() != 36 || id.chars().any(|ch| !ch.is_ascii_hexdigit() && ch != '-') {
                return Err("会话文件名缺少 rollout ID，已停止迁移".into());
            }
            if ids.insert(id.clone(), rollouts.len()).is_some() {
                return Err("同一会话存在多份历史文件，已停止迁移".into());
            }
            let head = header(&mut reader(&path)?)?;
            let meta: Value =
                serde_json::from_slice(&head).map_err(|_| "会话元数据损坏，已停止迁移")?;
            if meta.get("type").and_then(Value::as_str) != Some("session_meta")
                || !meta.get("payload").is_some_and(Value::is_object)
            {
                return Err("会话首行格式不兼容，已停止迁移".into());
            }
            let switch = managed_source(
                meta.pointer("/payload/model_provider")
                    .and_then(Value::as_str),
                target,
            );
            migration.session_count += usize::from(switch);
            rollouts.push(Rollout {
                path,
                id,
                head,
                meta,
                switch,
            });
        }
        let mut finished = BTreeMap::new();
        let mut offsets = BTreeMap::<String, (i64, i64)>::new();
        for (index, rollout) in rollouts.iter().enumerate() {
            let head = rewrite_head(
                index,
                &rollouts,
                &ids,
                target,
                &mut BTreeSet::new(),
                &mut finished,
            )?;
            if head == rollout.head {
                continue;
            }
            let delta = (head.len() - rollout.head.len()) as i64;
            if delta > 0 {
                offsets.insert(
                    rollout.id.clone(),
                    (header_boundary(&rollout.head) as i64, delta),
                );
            }
            let before_read = digest(&rollout.path)?;
            let mut input = reader(&rollout.path)?;
            if header(&mut input)? != rollout.head {
                return Err("会话文件在规划期间发生变化，请关闭其他 Codex 进程".into());
            }
            let staged = migration
                .directory
                .join(format!("{}.new", migration.journal.files.len()));
            let file = fs::File::create(&staged).map_err(|_| "无法准备会话文件")?;
            if rollout.path.extension().is_some_and(|ext| ext == "zst") {
                let mut output =
                    zstd::stream::write::Encoder::new(file, 0).map_err(|_| "无法准备压缩会话")?;
                output.write_all(&head).map_err(|_| "无法写入会话首行")?;
                std::io::copy(&mut input, &mut output).map_err(|_| "无法保留会话正文")?;
                output
                    .finish()
                    .map_err(|_| "无法完成会话压缩")?
                    .sync_all()
                    .map_err(|_| "无法保存会话文件")?;
            } else {
                let mut output = file;
                output.write_all(&head).map_err(|_| "无法写入会话首行")?;
                std::io::copy(&mut input, &mut output).map_err(|_| "无法保留会话正文")?;
                output.sync_all().map_err(|_| "无法保存会话文件")?;
            }
            let metadata = fs::metadata(&rollout.path).map_err(|_| "无法读取会话文件属性")?;
            fs::set_permissions(&staged, metadata.permissions())
                .map_err(|_| "无法保留会话文件权限")?;
            filetime::set_file_mtime(
                &staged,
                filetime::FileTime::from_last_modification_time(&metadata),
            )
            .map_err(|_| "无法保留会话排序时间")?;
            migration.add_file(&rollout.path, staged)?;
            if migration
                .journal
                .files
                .last()
                .and_then(|change| change.before.as_ref())
                != before_read.as_ref()
            {
                return Err("会话文件在复制期间发生变化，已停止迁移".into());
            }
        }
        migration.plan_databases(home, sqlite_home, target, &offsets)?;
        Ok(migration)
    }

    // 一次发现相关数据库，保留锁并为字段级恢复记录前后值。
    fn plan_databases(
        &mut self,
        home: &Path,
        sqlite_home: &Path,
        target: &str,
        offsets: &BTreeMap<String, (i64, i64)>,
    ) -> Result<(), String> {
        let mut paths = Vec::new();
        for directory in [
            sqlite_home.to_path_buf(),
            sqlite_home.join("sqlite"),
            home.join("sqlite"),
        ] {
            collect(&directory, &mut paths, false)?;
        }
        paths.retain(|path| {
            path.extension()
                .is_some_and(|ext| matches!(ext.to_str(), Some("db" | "sqlite" | "sqlite3")))
        });
        paths.sort();
        paths.dedup();
        let sources = if target == PROVIDER {
            json!(["openai", LEGACY_PROVIDER])
        } else {
            json!([PROVIDER, LEGACY_PROVIDER])
        }
        .to_string();
        let offset_json = serde_json::to_string(offsets).map_err(|_| "无法规划历史位置")?;
        for path in paths {
            let db = open_db(&path)?;
            let relevant = !columns(&db, "threads")?.is_empty()
                || !columns(&db, "local_thread_catalog")?.is_empty()
                || !columns(&db, "thread_history_projection_state")?.is_empty()
                || !columns(&db, "thread_turns")?.is_empty();
            if !relevant {
                continue;
            }
            db.execute_batch("BEGIN IMMEDIATE")
                .map_err(|_| "会话数据库仍被占用，请关闭其他 Codex 窗口或命令行任务")?;
            let mut changes = Vec::new();
            changes.push(ColumnChange::plan(
                &db,
                "threads",
                "id",
                None,
                "model_provider",
                "COALESCE(model_provider,'openai') IN (SELECT value FROM json_each(?1))",
                &sources,
                |_, _| Ok(json!(target)),
            )?);
            let host_filter = if columns(&db, "local_thread_catalog_hosts")?.contains("host_kind") {
                "host_id IN (SELECT host_id FROM local_thread_catalog_hosts WHERE host_kind='local')"
            } else {
                "host_id='local'"
            };
            let catalog = ColumnChange::plan(&db, "local_thread_catalog", "thread_id", Some("host_id"), "model_provider", &format!("{host_filter} AND COALESCE(model_provider,'openai') IN (SELECT value FROM json_each(?1))"), &sources, |_, _| Ok(json!(target)))?;
            if !catalog.rows.is_empty()
                && columns(&db, "local_thread_catalog_metadata")?.contains("catalog_revision")
            {
                changes.push(ColumnChange::plan(
                    &db,
                    "local_thread_catalog_metadata",
                    "id",
                    None,
                    "catalog_revision",
                    "id=1 AND ?1 IS NOT NULL",
                    "",
                    |_, before| {
                        Ok(json!(before
                            .as_i64()
                            .and_then(|n| n.checked_add(1))
                            .ok_or("目录版本号无效")?))
                    },
                )?);
            }
            changes.push(catalog);
            for (table, second, column) in [
                (
                    "thread_history_projection_state",
                    None,
                    "next_rollout_byte_offset",
                ),
                ("thread_turns", Some("turn_id"), "rollout_byte_offset"),
                ("thread_turns", Some("turn_id"), "rollout_end_byte_offset"),
            ] {
                if offsets.is_empty() || !columns(&db, table)?.contains(column) {
                    continue;
                }
                changes.push(ColumnChange::plan(
                    &db,
                    table,
                    "thread_id",
                    second,
                    column,
                    "thread_id IN (SELECT key FROM json_each(?1))",
                    &offset_json,
                    |id, before| {
                        if before.is_null() || before.as_i64() == Some(0) {
                            return Ok(before.clone());
                        }
                        let (boundary, delta) =
                            offsets.get(id).ok_or("历史位置没有对应的会话文件")?;
                        let offset = before
                            .as_i64()
                            .filter(|n| n >= boundary)
                            .ok_or_else(|| format!(
                                "历史索引字节位置无效，已停止迁移。数据库：{}；字段：{table}.{column}；rollout：{id}；当前位置：{before}；最小有效位置：{boundary}",
                                path.display()
                            ))?;
                        Ok(json!(offset
                            .checked_add(*delta)
                            .ok_or("历史索引字节位置超出范围")?))
                    },
                )?);
            }
            changes.retain(|change| !change.rows.is_empty());
            if changes.is_empty() {
                continue;
            }
            let backup = self
                .directory
                .join(format!("database-{}.sqlite", self.journal.databases.len()));
            open_db(&path)?
                .backup("main", &backup, None)
                .map_err(|_| "无法备份会话数据库")?;
            self.journal.databases.push(DatabaseChange {
                path,
                backup,
                changes,
            });
            self.connections.push(db);
        }
        Ok(())
    }

    // 为已准备的目标文件保存原文件及校验值。
    fn add_file(&mut self, path: &Path, staged: PathBuf) -> Result<(), String> {
        if path.is_symlink() {
            return Err("待修改文件是符号链接，已停止迁移".into());
        }
        let before = digest(path)?;
        let backup = if before.is_some() {
            let backup = self
                .directory
                .join(format!("{}.before", self.journal.files.len()));
            replace_file(path, &backup)?;
            if digest(&backup)? != before {
                return Err("文件在备份期间被修改，已停止迁移".into());
            }
            Some(backup)
        } else {
            None
        };
        let after = digest(&staged)?.ok_or("新文件缺失")?;
        self.journal.files.push(FileChange {
            path: path.into(),
            backup,
            staged,
            before,
            after,
        });
        Ok(())
    }

    // 将配置、设置与模型目录加入同一恢复事务。
    pub fn stage(&mut self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        let staged = self
            .directory
            .join(format!("{}.new", self.journal.files.len()));
        atomic_write(&staged, bytes)?;
        self.add_file(path, staged)
    }

    // 写入操作记录后提交；任何失败都按前镜像恢复，失败恢复留待下一次重试。
    pub fn commit(mut self) -> Result<(usize, PathBuf), String> {
        let journal_path = self.directory.join("journal.json");
        atomic_write(
            &journal_path,
            &serde_json::to_vec_pretty(&self.journal).map_err(|_| "无法记录会话迁移")?,
        )?;
        if let Some(staging) = self.staging.take() {
            self.directory = staging.keep();
        }
        let result = (|| {
            for file in &self.journal.files {
                if digest(&file.path)? != file.before {
                    return Err("文件被其他进程修改，已停止提交".into());
                }
                replace_file(&file.staged, &file.path)?;
            }
            for (db, plan) in self.connections.iter().zip(&self.journal.databases) {
                for change in &plan.changes {
                    change.execute(db, false)?;
                }
            }
            for db in &self.connections {
                db.execute_batch("COMMIT")
                    .map_err(|_| "会话数据库提交失败")?;
            }
            self.journal.state = "complete".into();
            atomic_write(
                &journal_path,
                &serde_json::to_vec_pretty(&self.journal).map_err(|_| "无法记录迁移完成状态")?,
            )
        })();
        self.connections.clear();
        if let Err(error) = result {
            self.journal.state = "prepared".into();
            return match rollback(&self.directory, &mut self.journal) {
                Ok(()) => Err(format!("{error}；本次改动已恢复")),
                Err(recovery) => Err(format!(
                    "{error}；恢复未完成：{recovery}。备份：{}；请保持 Codex 关闭并点击“处理会话”恢复",
                    self.directory.display()
                )),
            };
        }
        Ok((self.session_count, self.directory))
    }
}

// 按字段和值恢复未完成操作，外部新写入内容不会被旧备份覆盖。
fn rollback(directory: &Path, journal: &mut Journal) -> Result<(), String> {
    for plan in &journal.databases {
        let db = open_db(&plan.path)?;
        db.execute_batch("BEGIN IMMEDIATE")
            .map_err(|_| "恢复时数据库仍被占用")?;
        for change in plan.changes.iter().rev() {
            change.execute(&db, true)?;
        }
        db.execute_batch("COMMIT")
            .map_err(|_| "无法提交数据库恢复")?;
    }
    for file in journal.files.iter().rev() {
        let current = digest(&file.path)?;
        if current == file.before {
            continue;
        }
        if current.as_ref() != Some(&file.after) {
            return Err("文件已有后续修改，未覆盖该文件".into());
        }
        if let Some(backup) = &file.backup {
            if digest(backup)? != file.before {
                return Err("恢复备份校验失败".into());
            }
            replace_file(backup, &file.path)?;
        } else {
            fs::remove_file(&file.path).map_err(|_| "无法移除本次新建文件")?;
        }
    }
    journal.state = "rolled_back".into();
    atomic_write(
        &directory.join("journal.json"),
        &serde_json::to_vec_pretty(journal).map_err(|_| "无法记录恢复结果")?,
    )
}

// 处理会话时先恢复上次未完成的操作；必须在客户端退出后调用。
pub fn recover(data_dir: &Path) -> Result<(), String> {
    let root = data_dir.join("session-backups");
    if !root.exists() {
        return Ok(());
    }
    let mut paths = fs::read_dir(root)
        .map_err(|_| "无法检查待恢复记录")?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "无法读取待恢复记录")?;
    paths.sort();
    for path in paths {
        let file = path.join("journal.json");
        if !file.exists() {
            continue;
        }
        let mut journal: Journal =
            serde_json::from_slice(&fs::read(&file).map_err(|_| "无法读取迁移日志")?)
                .map_err(|_| "迁移日志损坏，请保留备份并检查")?;
        if journal.state == "prepared" {
            rollback(&path, &mut journal)?;
        }
    }
    Ok(())
}

// 读取待恢复标记，防止启动复验或单独重启干扰未完成事务。
pub fn has_pending(data_dir: &Path) -> Result<bool, String> {
    let root = data_dir.join("session-backups");
    if !root.exists() {
        return Ok(false);
    }
    #[derive(Deserialize)]
    struct Status {
        /// 只读取日志状态，不加载历史变更列表。
        state: String,
    }
    for entry in fs::read_dir(root).map_err(|_| "无法检查迁移恢复状态")? {
        let file = entry
            .map_err(|_| "无法读取迁移恢复目录")?
            .path()
            .join("journal.json");
        if !file.exists() {
            continue;
        }
        let status: Status =
            serde_json::from_reader(fs::File::open(file).map_err(|_| "无法读取迁移恢复状态")?)
                .map_err(|_| "迁移日志损坏，请保留备份并检查")?;
        if status.state == "prepared" {
            return Ok(true);
        }
    }
    Ok(false)
}

// 沿用原生写入协调锁，确认会话空闲并阻止迁移期间新写入者进入。
pub fn lock_idle_home(home: &Path) -> Result<fs::File, String> {
    let directory = home.join("thread-writer-locks");
    if directory.is_symlink() {
        return Err("会话写锁目录是符号链接，已停止迁移".into());
    }
    fs::create_dir_all(&directory).map_err(|_| "无法创建会话协调目录")?;
    let path = directory.join(".coordination.lock");
    if path.is_symlink() {
        return Err("会话协调锁是符号链接，已停止迁移".into());
    }
    let coordination = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| "无法打开会话协调锁")?;
    coordination
        .try_lock()
        .map_err(|_| "另一个 Codex 进程正在操作会话，请关闭后重试")?;
    for entry in fs::read_dir(&directory).map_err(|_| "无法检查会话写入者")? {
        let entry = entry.map_err(|_| "无法读取会话写锁")?;
        let name = entry.file_name();
        if name == ".coordination.lock" || !name.to_string_lossy().ends_with(".lock") {
            continue;
        }
        if entry.path().is_symlink() {
            return Err("会话写锁是符号链接，已停止迁移".into());
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(entry.path())
            .map_err(|_| "无法检查会话写锁")?;
        file.try_lock()
            .map_err(|_| "仍有活跃会话写入者，请结束其他 Codex 任务后重试")?;
    }
    Ok(coordination)
}
