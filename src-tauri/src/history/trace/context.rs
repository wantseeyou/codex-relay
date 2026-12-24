//! 只读展示历史中实际保存的可见上下文，区分模型消息、客户端设置与状态快照。
use super::{Trace, Value};
use crate::history::visible_part;

// 结构化上下文只选择模型配置和环境字段，不把整条会话元数据传给界面。
fn selected(data: &Value, fields: &[&str]) -> Value {
    let mut result = serde_json::Map::new();
    for &field in fields {
        if !data[field].is_null() {
            result.insert(field.into(), data[field].clone());
        }
    }
    Value::Object(result)
}

// 只格式化选中的结构化字段；嵌套的内部载荷和二进制附件不能作为普通上下文展开。
fn structured(mut value: Value) -> String {
    // 清除嵌套元数据，不解析或执行文本中碰巧出现的 JSON。
    fn filter(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.retain(|key, _| {
                    !matches!(
                        key.as_str(),
                        "encrypted_content"
                            | "raw_content"
                            | "reasoning"
                            | "image_url"
                            | "image_base64"
                            | "api_key"
                            | "access_token"
                            | "refresh_token"
                            | "authorization"
                            | "password"
                            | "internal_chat_message_metadata_passthrough"
                    )
                });
                map.values_mut().for_each(filter);
            }
            Value::Array(items) => items.iter_mut().for_each(filter),
            _ => {}
        }
    }
    filter(&mut value);
    format!("{value:#}")
}

// 压缩记录可以混合旧版纯文本与新版片段；不把未知角色、加密载荷当作消息正文。
fn compacted_message(item: &Value) -> String {
    if !matches!(
        item["role"].as_str(),
        Some("system" | "developer" | "user" | "assistant" | "agent" | "tool") | None
    ) {
        return String::new();
    }
    match &item["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                visible_part(
                    part["type"].as_str()?,
                    part["text"].as_str().map(str::to_owned),
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

impl Trace {
    // 复用时间线定位，但不产生提问、答复或工具计数。仅工作区规则参与 AGENTS 快照去重。
    pub(in crate::history) fn context(
        &mut self,
        after: usize,
        timestamp: &str,
        title: &str,
        source: &'static str,
        text: String,
    ) {
        if text.trim().is_empty() {
            return;
        }
        let index = self.add(after, timestamp, "instructions");
        let step = &mut self.steps[index];
        step.title = title.into();
        step.source = Some(source);
        step.input = text;
        if matches!(title, "AGENTS.md" | "AGENT.md" | "AGENTS.md · 状态快照") {
            self.last_instructions = Some(index);
        }
    }

    // 兼容基础指令的纯字符串和 {text, provenance} 两种格式，不能用当前配置回填旧记录。
    pub(in crate::history) fn metadata(
        &mut self,
        data: &Value,
        after: usize,
        timestamp: &str,
        source: &'static str,
    ) {
        for (key, title) in [
            ("base_instructions", "基础提示词"),
            ("instructions", "基础提示词"),
            ("system_prompt", "系统提示词"),
            ("system_instructions", "系统提示词"),
            ("developer_instructions", "开发者指令"),
            ("user_instructions", "用户指令"),
        ] {
            let value = &data[key];
            if let Some(text) = value.as_str().or_else(|| value["text"].as_str()) {
                self.context(after, timestamp, title, key, text.into());
            }
        }
        self.tools(&data["dynamic_tools"], after, timestamp, "dynamic_tools");
        let settings = selected(
            data,
            &[
                "cwd",
                "runtime_workspace_roots",
                "workspace_roots",
                "originator",
                "cli_version",
                "model_provider",
                "model",
                "effort",
                "summary",
                "context_window",
                "current_date",
                "timezone",
                "shell",
                "approval_policy",
                "approvals_reviewer",
                "permission_profile",
                "active_permission_profile",
                "sandbox_policy",
                "network_access",
                "collaboration_mode",
                "multi_agent_version",
                "disabled_plugin_ids",
                "direct_only_tool_namespaces",
                "personality",
                "truncation_policy",
                "realtime_active",
                "environment_context",
            ],
        );
        if settings.as_object().is_some_and(|s| !s.is_empty()) {
            let title = if source == "session_meta" {
                "会话环境"
            } else {
                "轮次配置"
            };
            self.context(after, timestamp, title, source, structured(settings));
        }
    }

    // 工具声明属于模型可用的上下文，不是已执行的调用；空列表也可表示动态工具被清空。
    pub(super) fn tools(
        &mut self,
        tools: &Value,
        after: usize,
        timestamp: &str,
        source: &'static str,
    ) {
        if tools.is_array() || tools.is_object() {
            self.context(
                after,
                timestamp,
                "工具定义",
                source,
                structured(tools.clone()),
            );
        }
    }

    // 保留原始消息与快照的区别；快照中重复出现的工作区规则不需要再展示一次。
    pub(super) fn snapshot(&mut self, state: &Value, after: usize, timestamp: &str) {
        const REPLACEMENT: &str =
            "These AGENTS.md instructions replace all previously provided AGENTS.md instructions.";
        if let Some(text) = state["agents_md"]["text"].as_str() {
            let last = self.last_instructions.map(|index| {
                let raw = self.steps[index].input.trim();
                let content = raw
                    .split_once("<INSTRUCTIONS>")
                    .and_then(|(_, value)| value.strip_suffix("</INSTRUCTIONS>"))
                    .unwrap_or(raw)
                    .trim();
                content.strip_prefix(REPLACEMENT).unwrap_or(content).trim()
            });
            if last != Some(text.trim()) {
                self.context(
                    after,
                    timestamp,
                    "AGENTS.md · 状态快照",
                    "world_state",
                    text.into(),
                );
            }
        }
        let snapshot = selected(
            state,
            &[
                "environments",
                "environment_context",
                "environments_instructions",
                "permissions",
                "model",
                "managed_developer_instructions",
                "collaboration_mode",
                "context_window_guidance",
                "multi_agent_mode",
                "skills",
                "host_skills",
                "cloud_skills",
                "apps_instructions",
                "plugins_instructions",
                "top_level_tools",
                "tools",
                "command_sessions",
                "realtime",
                "persistent_mode",
                "git_attribution",
            ],
        );
        if snapshot.as_object().is_some_and(|s| !s.is_empty()) {
            self.context(
                after,
                timestamp,
                "状态快照",
                "world_state",
                structured(snapshot),
            );
        }
    }

    // 压缩后的替换历史只在折叠区内列出可读消息，不把旧提问重新插入对话。
    pub(super) fn compacted(&mut self, data: &Value, after: usize, timestamp: &str) {
        let mut parts = Vec::new();
        if let Some(message) = data["message"].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(message.to_owned());
        }
        if let Some(items) = data["replacement_history"].as_array() {
            for item in items {
                let text = match item["type"].as_str() {
                    Some("message" | "agent_message") => compacted_message(item),
                    Some("additional_tools") => structured(item["tools"].clone()),
                    Some("compaction") if item["encrypted_content"].is_string() => {
                        parts.push("[加密的压缩内容]".into());
                        continue;
                    }
                    _ => continue,
                };
                if !text.is_empty() {
                    let role = item["role"].as_str().unwrap_or("agent");
                    parts.push(format!("[{role}]\n{text}"));
                }
            }
        }
        self.context(
            after,
            timestamp,
            "压缩后的上下文",
            "compacted",
            parts.join("\n\n"),
        );
    }
}
