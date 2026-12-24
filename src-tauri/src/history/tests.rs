use super::*;
use serde_json::json;
use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};

const FIRST: &str = "00000000-0000-4000-8000-000000000001";
const OTHER: &str = "00000000-0000-4000-8000-000000000002";
const NEW: &str = "00000000-0000-4000-8000-000000000003";

// 将 SQLite 和 Codex 历史都固定到隔离目录，避免继承真实的数据库环境变量。
fn setup() -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().to_path_buf();
    let config_path = home.join("config.toml");
    fs::write(&config_path, format!("sqlite_home = '{}'", home.display())).unwrap();
    (
        directory,
        Store {
            config_path,
            data_dir: home.join("relay"),
            codex_home: home,
        },
    )
}

// 生成与原生文件名一致的普通或压缩历史。
fn write_rollout(store: &Store, root: &str, id: &str, compressed: bool, data: &str) -> PathBuf {
    let directory = store.codex_home.join(root);
    fs::create_dir_all(&directory).unwrap();
    let suffix = if compressed { "jsonl.zst" } else { "jsonl" };
    let path = directory.join(format!("rollout-2026-12-24T10-20-30-{id}.{suffix}"));
    if compressed {
        fs::write(&path, zstd::encode_all(data.as_bytes(), 1).unwrap()).unwrap();
    } else {
        fs::write(&path, data).unwrap();
    }
    path
}

// 走真实命令序列化边界，不注册任何已验证的 Session。
#[test]
fn offline_ipc_lists_and_reads_without_credentials_or_writes() {
    let (_dir, store) = setup();
    let data = r#"{"type":"session_meta","payload":{"cwd":"/work/demo"}}
{"type":"event_msg","payload":{"type":"user_message","message":"仅本地可见"}}
{"type":"event_msg","payload":{"type":"exec_command_end","call_id":"a","command":["test"],"exit_code":1,"aggregated_output":"失败详情"}}"#;
    let file = write_rollout(&store, "sessions/2026/12/24", FIRST, false, data);
    let app = mock_builder()
        .manage(store.clone())
        .manage(History::default())
        .invoke_handler(tauri::generate_handler![list_history, read_history])
        .build(mock_context(noop_assets()))
        .unwrap();
    let webview = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let call = |name: &str, args: Value| {
        get_ipc_response(
            &webview,
            tauri::webview::InvokeRequest {
                cmd: name.to_owned(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: tauri::ipc::InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.into(),
            },
        )
        .map(|body| body.deserialize::<Value>().unwrap())
    };
    assert!(call("read_history", json!({"rolloutId":FIRST})).is_err());
    let list = call("list_history", json!({})).unwrap();
    assert_eq!(list["threads"][0]["rolloutId"], FIRST);
    assert_eq!(list["threads"][0]["updatedAt"], "2026-12-24T10:20:30");
    assert!(!list.to_string().contains("仅本地可见"));
    assert!(call("read_history", json!({"rolloutId":"../config.toml"})).is_err());
    let result = call("read_history", json!({"rolloutId":FIRST})).unwrap();
    assert_eq!(result["messages"][0]["text"], "仅本地可见");
    assert_eq!(result["steps"][0]["source"], "session_meta");
    assert!(result["steps"][0]["input"]
        .as_str()
        .unwrap()
        .contains("/work/demo"));
    assert_eq!(result["steps"][1]["exitCode"], 1);
    assert_eq!(result["steps"][1]["output"], "失败详情");
    assert_eq!(result["cwd"], "/work/demo");
    assert_eq!(fs::read_to_string(file).unwrap(), data);
    assert!(!store.data_dir.exists());
}

// 无索引时可浏览；重命名、压缩过渡副本和不可用的状态库不能导致丢失会话。
#[test]
fn catalog_keeps_unindexed_archives_and_reports_bad_indexes() {
    let (_dir, store) = setup();
    assert!(catalog(&store).0.threads.is_empty());
    let normal = write_rollout(&store, "sessions/2026", FIRST, false, "");
    write_rollout(&store, "sessions/2026", FIRST, true, "");
    write_rollout(&store, "archived_sessions", OTHER, true, "");
    fs::write(store.codex_home.join("sessions/ignore.jsonl"), "{}").unwrap();
    fs::write(store.codex_home.join("session_index.jsonl"),format!(
        "{{\"id\":\"{FIRST}\",\"thread_name\":\"旧标题\"}}\n{{\"id\":\"{FIRST}\",\"thread_name\":\"最后的名称\"}}\n{{"
    )).unwrap();
    fs::write(store.codex_home.join("state_5.sqlite"), "bad database").unwrap();
    let (list, files) = catalog(&store);
    assert_eq!(list.warnings.len(), 2);
    assert_eq!(list.threads.len(), 2);
    assert_eq!(files[FIRST], fs::canonicalize(normal).unwrap());
    assert!(list
        .threads
        .iter()
        .any(|t| !t.archived && t.title == "最后的名称"));
    assert!(list.threads.iter().any(|t| t.archived && t.id == OTHER));
    assert!(conversation(&files, OTHER).unwrap().messages.is_empty());
}

// 回退版本只展示一次，以状态库指定的版本为准，分支不包含来源后续的消息。
#[test]
fn current_revision_reads_only_inherited_compressed_prefix() {
    let (_dir, store) = setup();
    let prefix = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"分支起点\"}}\r\n";
    let later = r#"{"type":"event_msg","payload":{"type":"agent_message","message":"不应展示"}}"#;
    write_rollout(
        &store,
        "archived_sessions",
        FIRST,
        true,
        &format!("{prefix}{later}"),
    );
    let meta = json!({"type":"session_meta","payload":{"id":FIRST,"history_base":{"thread_id":FIRST,"end_byte_offset":prefix.len()}}});
    let current = write_rollout(
        &store,
        "sessions",
        &format!("{FIRST}_{NEW}"),
        false,
        &format!(
            "{meta}\n{}\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"当前回复"}}"#
        ),
    );
    write_rollout(
        &store,
        "archived_sessions",
        &format!("{FIRST}_{OTHER}"),
        false,
        later,
    );
    let db = Connection::open(store.codex_home.join("state_5.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY,rollout_path TEXT,cwd TEXT,updated_at INTEGER,title TEXT,name TEXT);").unwrap();
    db.execute("INSERT INTO threads (id,rollout_path,cwd,updated_at,title,name) VALUES(?1,?2,'/work',1700000000,'初始','自定义标题')",rusqlite::params![FIRST,current.to_str()]).unwrap();
    let (list, files) = catalog(&store);
    assert!(list.warnings.is_empty());
    assert_eq!(list.threads.len(), 1);
    let thread = &list.threads[0];
    assert_eq!(thread.id, FIRST);
    assert_eq!(thread.rollout_id, NEW);
    assert_eq!(thread.title, "自定义标题");
    assert_eq!(thread.cwd, "/work");
    assert_eq!(thread.updated_at, "2023-11-14T22:13:20Z");
    assert!(!thread.archived);
    let history = conversation(&files, NEW).unwrap();
    assert!(!history.incomplete);
    assert_eq!(
        history
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["分支起点", "当前回复"]
    );
}

// 新版完成项和旧版事件均可能双写，不能误删同一来源连续两次相同的真实提问。
#[test]
fn visible_messages_exclude_scaffolding_and_merge_native_duplicates() {
    let (_dir, store) = setup();
    let data = r##"{"type":"response_item","payload":{"type":"message","role":"developer","content":"开发者规则"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions ..."},{"type":"input_text","text":"<environment_context>..."}]}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"问题"},{"type":"input_image","image_url":"data:image/png;base64,不可见"}]}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"问题"},{"type":"local_image","path":"不可见"}]}}}
{"type":"response_item","payload":{"type":"function_call_output","output":"不可见"}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"Reasoning","content":"不可见"}}}
{"timestamp":"2026-12-24T01:02:03Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","phase":"commentary","content":[{"type":"Text","text":"进展"}]}}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"进展"}]}}
{"type":"event_msg","payload":{"type":"user_message","message":"继续"}}
{"type":"event_msg","payload":{"type":"user_message","message":"继续"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"一"},{"type":"output_text","text":"二"}]}}
{"type":"event_msg","payload":{"type":"agent_message","message":"一\n二"}}
{"type":"event_msg","pay"##;
    write_rollout(&store, "sessions", FIRST, false, data);
    let history = conversation(&catalog(&store).1, FIRST).unwrap();
    assert!(history.incomplete);
    assert_eq!(
        history
            .messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["问题\n[图片]", "进展", "继续", "继续", "一\n二"]
    );
    assert_eq!(history.messages[0].role, "user");
    assert_eq!(history.messages[1].role, "assistant");
    assert_eq!(history.messages[1].timestamp, "2026-12-24T01:02:03Z");
    assert!(history.messages[1].progress);
}

// 缺失、循环引用和损坏压缩包只影响对应的会话，正常内容仍可读取。
#[test]
fn missing_or_cyclic_history_does_not_block_other_files() {
    let (_dir, store) = setup();
    let meta = json!({"type":"session_meta","payload":{"history_base":{"thread_id":OTHER,"end_byte_offset":900}}});
    let body = format!(
        "{meta}\n{}\n",
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"仍可读取"}}"#
    );
    write_rollout(&store, "sessions", FIRST, false, &body);
    let missing = conversation(&catalog(&store).1, FIRST).unwrap();
    assert!(missing.incomplete);
    assert_eq!(missing.messages.len(), 1);
    write_rollout(&store, "sessions", OTHER, false, &body);
    let broken = write_rollout(&store, "sessions", NEW, true, "");
    fs::write(&broken, "invalid zstd").unwrap();
    let files = catalog(&store).1;
    let cycle = conversation(&files, OTHER).unwrap();
    assert!(cycle.incomplete);
    assert_eq!(cycle.messages.len(), 1);
    assert!(conversation(&files, NEW).is_err());
    fs::remove_file(broken).unwrap();
    assert!(conversation(&files, NEW).is_err());
}

// 拒绝目录外的符号链接以及列出后才被替换的文件。
#[cfg(unix)]
#[test]
fn links_are_excluded_before_and_after_listing() {
    use std::os::unix::fs::symlink;
    let (_dir, store) = setup();
    let path = write_rollout(&store, "sessions", FIRST, false, "");
    let files = catalog(&store).1;
    fs::remove_file(&path).unwrap();
    symlink(&store.config_path, &path).unwrap();
    symlink(
        &store.codex_home,
        store.codex_home.join("archived_sessions"),
    )
    .unwrap();
    assert!(catalog(&store).0.threads.is_empty());
    assert!(conversation(&files, FIRST).is_err());
}

// 单行超限不能中断后面的对话；图文问题不能吞掉下一条独立的纯文本提问。
#[test]
fn oversized_record_skips_to_next_line_and_distinct_user_messages_survive() {
    let (_dir, store) = setup();
    let mut data = "x".repeat(16 * 1024 * 1024);
    data.push_str(r#"
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"分析截图"},{"type":"input_text","text":"图片上下文"},{"type":"input_image","image_url":"data:..."}]}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"分析截图"},{"type":"local_image","path":"hidden"}]}}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_image","image_url":"data:..."}]}}
{"type":"event_msg","payload":{"type":"user_message","message":"再看上一个问题"}}
"#);
    write_rollout(&store, "sessions", FIRST, false, &data);
    let history = conversation(&catalog(&store).1, FIRST).unwrap();
    assert!(history.incomplete);
    assert_eq!(history.messages.len(), 3);
    assert_eq!(history.messages[0].text, "分析截图\n[图片]");
    assert_eq!(history.messages[2].text, "再看上一个问题");
}

// 验证真实 IPC 依赖的驼峰字段、只读目录和压缩/普通两种文件格式。
fn read_trace(data: &str, compressed: bool) -> Value {
    let (_dir, store) = setup();
    write_rollout(&store, "archived_sessions", FIRST, compressed, data);
    let history = conversation(&catalog(&store).1, FIRST).unwrap();
    assert!(!history.incomplete);
    serde_json::to_value(history).unwrap()
}

// 截图对应的 exec 包装、双写推理和多条子命令，不能丢失失败结果或泄漏不可见内容。
#[test]
fn compressed_timeline_preserves_commands_between_messages() {
    let data = r#"{"type":"turn_context","timestamp":"2026-12-24T12:01:01Z","payload":{"model":"sample"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"\n问题"},{"type":"input_text","text":"<image name=\"a\">"},{"type":"input_image","image_url":"隐藏"},{"type":"input_text","text":"</image>"}]}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"id":"q","type":"UserMessage","content":[{"type":"text","text":"\n问题"},{"type":"local_image","path":"隐藏"}]}}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"id":"r","type":"Reasoning","summary_text":["隐藏"],"raw_content":["隐藏"]}}}
{"type":"response_item","payload":{"type":"reasoning","id":"r","encrypted_content":"隐藏"}}
{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","input":"run_tests()","call_id":"batch","encrypted_content":"隐藏"}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","id":"exec-A","command":["/bin/zsh","-lc","cargo check"],"duration":{"secs":1,"nanos":350000000},"aggregated_output":"ok","status":"completed","exit_code":0}}}
{"type":"event_msg","payload":{"type":"item_completed","started_at_ms":100,"completed_at_ms":102,"item":{"type":"CommandExecution","id":"exec-B","command":["cargo","test"],"aggregated_output":"test failed","status":"failed","exit_code":1}}}
{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"batch","output":[{"type":"input_text","text":"包装结果"}]}}
{"type":"event_msg","payload":{"type":"agent_message","message":"正在处理","phase":"commentary"}}
{"type":"token_usage_record","payload":{"thread_token_usage":{"total_tokens":90}}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":130}}}}
{"type":"event_msg","payload":{"type":"agent_message","message":"已完成"}}
{"type":"event_msg","timestamp":"2026-12-24T12:01:07Z","payload":{"type":"task_complete","last_agent_message":"已完成"}}"#;
    let history = read_trace(data, true);
    assert_eq!(history["messages"].as_array().unwrap().len(), 3);
    assert_eq!(history["messages"][0]["text"], "\n问题\n[图片]");
    assert_eq!(history["messages"][1]["progress"], true);
    assert_eq!(history["messages"][2]["model"], "sample");
    assert_eq!(history["startedAt"], "2026-12-24T12:01:01Z");
    assert_eq!(history["endedAt"], "2026-12-24T12:01:07Z");
    assert_eq!(history["tokens"], 130);
    assert!(!history.to_string().contains("隐藏"));
    let steps = history["steps"].as_array().unwrap();
    assert_eq!(steps[0]["source"], "turn_context");
    assert_eq!(steps[0]["after"], 0);
    let steps = &steps[1..];
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[0]["kind"], "reasoning");
    assert_eq!(steps[1]["after"], 1);
    assert_eq!(steps[1]["title"], "cargo check");
    assert!(steps[1]["input"].as_str().unwrap().contains("run_tests()"));
    assert_eq!(steps[1]["durationMs"], 1350);
    assert_eq!(steps[1]["output"], "ok");
    assert_eq!(steps[2]["title"], "cargo test");
    assert_eq!(steps[2]["exitCode"], 1);
    assert_eq!(steps[2]["status"], "failed");
    assert_eq!(steps[2]["output"], "test failed");
    assert_eq!(steps[2]["durationMs"], 2);
}

// 原生完成先后顺序与调用发起顺序不同，相同 ID 的迟到事件只补齐原步骤。
#[test]
fn parallel_tools_keep_their_own_results_and_legacy_compatibility() {
    let data = r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"test\"}","call_id":"a"}}
{"type":"response_item","payload":{"type":"function_call","name":"lookup","arguments":"{}","call_id":"b"}}
{"type":"event_msg","payload":{"type":"mcp_tool_call_end","call_id":"b","invocation":{"server":"demo","tool":"query","arguments":{"q":"test"}},"result":{"Ok":{"content":[{"type":"text","text":"拒绝访问"},{"type":"image","data":"秘密"}],"isError":true}}}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"b","output":"包装结果"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"a","output":"old"}}
{"type":"event_msg","payload":{"type":"exec_command_end","call_id":"a","command":["test"],"exit_code":7,"aggregated_output":"native"}}
{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c","arguments":"{\"command\":[\"echo\",\"hi\"]}"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"{\"output\":\"失败\",\"metadata\":{\"exit_code\":2}}"}}
{"type":"response_item","payload":{"type":"function_call","name":"shell_command","call_id":"d","arguments":"{\"command\":\"ls\"}"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"d","output":"Process exited with code 3\nOutput:\n内容"}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"McpToolCall","id":"e","server":"work","tool":"lookup","arguments":{},"status":"failed","error":{"message":"服务不可用"}}}}"#;
    let history = read_trace(data, false);
    let steps = history["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[0]["output"], "native");
    assert_eq!(steps[0]["exitCode"], 7);
    assert_eq!(steps[1]["title"], "demo.query");
    assert_eq!(steps[1]["input"], r#"{"q":"test"}"#);
    assert_eq!(steps[1]["output"], "拒绝访问\n[图片]");
    assert!(!history.to_string().contains("秘密"));
    assert_eq!(steps[2]["title"], "echo hi");
    assert_eq!(steps[2]["output"], "失败");
    assert_eq!(steps[2]["exitCode"], 2);
    assert_eq!(steps[3]["exitCode"], 3);
    assert_eq!(steps[4]["output"], "服务不可用");
    assert!(steps.iter().all(|s| s["status"] == "failed"));
}

// 成功改动、未生效补丁和只有旧版原始参数的记录均可独立分析。
#[test]
fn patches_preserve_moved_files_contents_and_rejections() {
    let data = r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"p","name":"apply_patch","input":"*** Update File: a.rs\n-old\n+new"}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"FileChange","id":"file-p","status":"completed","changes":{"a.rs":{"type":"update","unified_diff":"-old\n+new","move_path":"moved.rs"},"b.rs":{"type":"add","content":"added"}}}}}
{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"p","output":"done"}}
{"type":"event_msg","payload":{"type":"patch_apply_end","call_id":"f","success":false,"changes":{"d.rs":{"type":"delete","content":"deleted"}},"stderr":"权限不足"}}
{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"q","name":"apply_patch","input":"*** Add File: test.rs\n+new"}}
{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"q","output":"apply_patch verification failed: missing file"}}"#;
    let history = read_trace(data, false);
    let steps = history["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert!(steps.iter().all(|s| s["kind"] == "change"));
    assert_eq!(steps[0]["files"].as_array().unwrap().len(), 2);
    let patch = steps[0]["patch"].as_str().unwrap();
    assert!(patch.contains("moved.rs\n-old\n+new"));
    assert!(patch.contains("b.rs\nadded"));
    assert_eq!(steps[0]["status"], "ok");
    assert_eq!(steps[1]["status"], "failed");
    assert_eq!(steps[1]["output"], "权限不足");
    assert!(steps[1]["patch"].as_str().unwrap().contains("deleted"));
    assert_eq!(steps[2]["status"], "failed");
    assert_eq!(steps[2]["files"][0], "test.rs");
}

// 中断和缺失事件不绑定后续轮次，兼容收尾事件单独保留最后答复的旧格式。
#[test]
fn interrupted_and_partial_turns_keep_their_visible_results() {
    let data = r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","input":"check","call_id":"a"}}
{"type":"event_msg","payload":{"type":"turn_aborted"}}
{"type":"event_msg","payload":{"type":"task_started"}}
{"type":"event_msg","payload":{"type":"user_message","message":"继续"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"orphan","output":[{"type":"input_text","text":"仅剩的输出"}]}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"DynamicToolCall","id":"d","tool":"check","content_items":[{"type":"inputText","text":"真实结果"}],"success":true}}}
{"type":"event_msg","payload":{"type":"error","message":"超时"}}
{"type":"event_msg","payload":{"type":"task_complete","last_agent_message":"已返回"}} "#;
    let history = read_trace(data, false);
    let steps = history["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 5);
    assert_eq!(steps[0]["status"], "aborted");
    assert_eq!(steps[1]["kind"], "event");
    assert_eq!(steps[2]["after"], 1);
    assert_eq!(steps[2]["output"], "仅剩的输出");
    assert_eq!(steps[3]["output"], "真实结果");
    assert_eq!(steps[4]["output"], "超时");
    assert_eq!(history["messages"][1]["text"], "已返回");
}

// 工作区指令和环境可与真实提问共用一条记录，后续状态快照不能重复显示原文。
#[test]
fn workspace_instructions_are_visible_once_without_changing_message_positions() {
    let data = r##"{"type":"response_item","timestamp":"2026-12-24T07:56:23Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /demo\n\n<INSTRUCTIONS>\n使用中文\n</INSTRUCTIONS>"},{"type":"input_text","text":"<environment_context>工作目录</environment_context>"},{"type":"input_text","text":"检查 AGENTS.md"}]}}
{"type":"world_state","payload":{"state":{"agents_md":{"text":"使用中文","directory":"/demo"},"other":{"text":"隐藏"}}}}
{"type":"event_msg","payload":{"type":"user_message","message":"检查 AGENTS.md"}}
{"type":"event_msg","payload":{"type":"exec_command_end","call_id":"cmd","command":["test"],"exit_code":0}}
{"type":"event_msg","payload":{"type":"agent_message","message":"第一轮答复"}}
{"type":"world_state","payload":{"full":true,"state":{"agents_md":{"text":"使用中文"}}}}
{"type":"response_item","payload":{"type":"message","role":"user","content":"# AGENTS.md instructions\n\n<INSTRUCTIONS>\n新规则\n</INSTRUCTIONS>"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"继续"}]}}"##;
    let result = read_trace(data, true);
    let messages = result["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["text"], "检查 AGENTS.md");
    assert_eq!(messages[2]["text"], "继续");
    let steps = result["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[0]["kind"], "instructions");
    assert_eq!(steps[0]["title"], "AGENTS.md");
    assert_eq!(steps[0]["timestamp"], "2026-12-24T07:56:23Z");
    assert_eq!(steps[0]["after"], 0);
    assert_eq!(
        steps[0]["input"],
        "# AGENTS.md instructions for /demo\n\n<INSTRUCTIONS>\n使用中文\n</INSTRUCTIONS>"
    );
    assert_eq!(steps[1]["title"], "环境信息");
    assert_eq!(
        steps[1]["input"],
        "<environment_context>工作目录</environment_context>"
    );
    assert_eq!(steps[1]["after"], 0);
    assert_eq!(steps[2]["kind"], "command");
    assert_eq!(steps[2]["after"], 1);
    assert_eq!(steps[3]["after"], 2);
    assert!(steps[3]["input"].as_str().unwrap().contains("新规则"));
    assert!(!result.to_string().contains("隐藏"));
}

// 同样的工作区标记出现在开发者指令中时，保留其原始角色，不当作用户的 AGENTS.md。
#[test]
fn instructions_distinguish_snapshots_and_legacy_user_blocks() {
    let data = r##"{"type":"world_state","payload":{"state":{"agents_md":{"text":"仅保留在快照中的规则"}}}}
{"type":"world_state","payload":{"state":{"agents_md":{"text":"仅保留在快照中的规则"}}}}
{"type":"world_state","payload":{"state":{"agents_md":{}}}}
{"type":"response_item","payload":{"type":"message","role":"developer","content":"# AGENTS.md instructions\n开发者规则","encrypted_content":"隐藏"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":"<user_instructions>旧版用户指令</user_instructions>"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENT.md instructions\n\n<INSTRUCTIONS>\n子目录\n</INSTRUCTIONS>"}]}}"##;
    let result = read_trace(data, false);
    assert_eq!(result["messages"], json!([]));
    let steps = result["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[0]["title"], "AGENTS.md · 状态快照");
    assert_eq!(steps[0]["input"], "仅保留在快照中的规则");
    assert_eq!(steps[1]["source"], "developer");
    assert_eq!(steps[1]["input"], "# AGENTS.md instructions\n开发者规则");
    assert_eq!(steps[2]["title"], "用户指令");
    assert_eq!(steps[3]["title"], "AGENT.md");
    assert!(!result.to_string().contains("隐藏"));
}

// 同一条会话同时保留基础配置、显式角色消息、环境和工具定义，不重复计算为提问或命令。
#[test]
fn recorded_context_keeps_roles_order_and_safe_scope() {
    let data = r#"{"type":"session_meta","payload":{"cwd":"/demo","base_instructions":{"text":"基础文本","provenance":"不展示"},"creator_user_id":"不展示"}}
{"type":"response_item","payload":{"type":"message","role":"system","content":[{"type":"input_text","text":"系统第一段"},{"type":"text","text":"系统第二段"},{"type":"input_image","image_url":"不展示"}]}}
{"type":"response_item","payload":{"type":"additional_tools","role":"developer","tools":[{"name":"query","description":"定义而非调用"}]}}
{"type":"response_item","timestamp":"2026-12-24T10:10:02Z","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"<rule>演示指令</rule>"}],"encrypted_content":"不展示"}}
{"type":"world_state","payload":{"state":{"environments":{"filesystem":"sandbox"},"permissions":{"instructions":"只读","api_key":"不展示"},"unsupported":"不展示"}}}
{"type":"turn_context","payload":{"model":"sample","cwd":"/changed","sandbox_policy":{"type":"read-only"},"approval_policy":"never","user_instructions":"每轮规则","developer_instructions":"每轮开发规则","unrelated_field":"不展示"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n<cwd>/changed</cwd>\n</environment_context>"},{"type":"input_text","text":"普通问题"}]}}
{"type":"event_msg","payload":{"type":"user_message","message":"普通问题"}}
{"type":"response_item","payload":{"type":"message","role":"developer","content":"后续指令"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"最终答复"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":"<turn_aborted>中断</turn_aborted>"}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":32066580}}}}"#;
    let history = read_trace(data, true);
    assert_eq!(history["messages"].as_array().unwrap().len(), 2);
    assert_eq!(history["messages"][0]["text"], "普通问题");
    assert_eq!(history["messages"][1]["text"], "最终答复");
    assert_eq!(history["tokens"], 32_066_580);
    let steps = history["steps"].as_array().unwrap();
    assert!(steps.iter().all(|s| s["kind"] == "instructions"));
    let sources: Vec<_> = steps
        .iter()
        .map(|s| s["source"].as_str().unwrap())
        .collect();
    assert_eq!(
        sources,
        [
            "base_instructions",
            "session_meta",
            "system",
            "additional_tools",
            "developer",
            "world_state",
            "developer_instructions",
            "user_instructions",
            "turn_context",
            "user",
            "developer",
            "user"
        ]
    );
    assert_eq!(steps[0]["input"], "基础文本");
    assert_eq!(steps[2]["input"], "系统第一段\n系统第二段\n[图片]");
    assert_eq!(steps[3]["title"], "工具定义");
    assert!(steps[3]["input"].as_str().unwrap().contains("定义而非调用"));
    assert_eq!(steps[4]["timestamp"], "2026-12-24T10:10:02Z");
    assert_eq!(steps[4]["input"], "<rule>演示指令</rule>");
    assert!(steps[5]["input"].as_str().unwrap().contains("只读"));
    assert!(steps[8]["input"].as_str().unwrap().contains("read-only"));
    assert_eq!(steps[9]["title"], "环境信息");
    assert_eq!(steps[10]["after"], 1);
    assert_eq!(steps[11]["after"], 2);
    assert!(!history.to_string().contains("不展示"));
}

// 压缩前后的上下文分开展示；加密块和推理绝不能被当成可见文本或新问题。
#[test]
fn compacted_context_contains_only_readable_messages_and_retains_old_formats() {
    let data = r#"{"type":"session_meta","payload":{"base_instructions":"旧版基础提示词"}}
{"type":"event_msg","payload":{"type":"system_message","message":"旧版系统消息"}}
{"type":"event_msg","payload":{"type":"item_completed","item":{"type":"DeveloperMessage","content":[{"type":"Text","text":"显式开发者消息"}]}}}
{"type":"response_item","payload":{"type":"agent_message","content":[{"type":"text","text":"协作消息"}]}}
{"type":"compacted","payload":{"message":"压缩记录","replacement_history":[{"type":"message","role":"developer","content":[{"type":"input_text","text":"保留的规则"},{"type":"reasoning","text":"不展示"},{"encrypted_content":"不展示"},{"type":"input_image","image_url":"不展示"}]},{"type":"message","role":"user","content":"旧问题"},{"type":"message","role":"reasoning","content":"不展示"},{"type":"reasoning","content":"不展示"},{"type":"compaction","encrypted_content":"不展示"}]}}
{"type":"event_msg","payload":{"type":"user_message","message":"新问题"}}"#;
    let history = read_trace(data, false);
    assert_eq!(history["messages"].as_array().unwrap().len(), 1);
    assert_eq!(history["messages"][0]["text"], "新问题");
    let steps = history["steps"].as_array().unwrap();
    assert_eq!(steps[0]["input"], "旧版基础提示词");
    assert_eq!(steps[1]["source"], "system");
    assert_eq!(steps[2]["source"], "developer");
    assert_eq!(steps[3]["input"], "协作消息");
    assert_eq!(steps[4]["source"], "compacted");
    let text = steps[4]["input"].as_str().unwrap();
    assert!(
        text.contains("压缩记录") && text.contains("保留的规则\n[图片]") && text.contains("旧问题")
    );
    assert!(!history.to_string().contains("不展示"));
}
