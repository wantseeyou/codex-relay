//! 将模型调用和客户端完成事件合并为按发起顺序排列的本机执行记录。
use super::{Body, Record};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

mod context;

/// 仅在读取当前会话期间关联双写事件；界面只接收展示所需的字段。
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Trace {
    /// 每一步用前置消息数定位，不依赖可能相同或缺失的时间戳。
    pub(super) steps: Vec<Step>,
    /// 最近一次记录的模型名。
    pub(super) model: String,
    /// 线程累计用量；没有原始计数时不推算。
    tokens: Option<u64>,
    /// 首条带时间的记录。
    started_at: String,
    /// 最后一条带时间的记录。
    ended_at: String,
    /// 已发起的调用及独立完成项，供迟到或乱序的结果回填。
    #[serde(skip)]
    calls: HashMap<String, usize>,
    /// 尚未收到输出的包装调用，只有明确归属时才合并无共同 ID 的子操作。
    #[serde(skip)]
    open: Vec<(String, usize)>,
    /// 完成事件和模型记录共享 ID，只保留一次不可见占位。
    #[serde(skip)]
    reasoning: HashSet<String>,
    /// 最近的工作区指令，用于跳过压缩和恢复时重复写入的状态快照。
    #[serde(skip)]
    last_instructions: Option<usize>,
}

/// 一条会话上下文、命令、工具、文件操作或无正文的推理占位。
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Step {
    /// 本步骤之前的可见消息条数。
    after: usize,
    /// instructions、command、tool、change、reasoning 或 event。
    kind: &'static str,
    /// 短标题，完整参数单独保留。
    title: String,
    /// 上下文的原始角色或数据来源，不把状态快照误作真实消息。
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    /// 历史指令原文、原始调用或客户端实际执行的命令。
    input: String,
    /// 工具返回的可见文本，不包含图片数据。
    output: String,
    /// 从文件变更事件或补丁参数提取的差异。
    patch: String,
    /// 涉及的路径，供按轮次去重计数。
    files: Vec<String>,
    /// 记录的原生状态，未知或缺失时不标为成功。
    status: &'static str,
    /// 只有记录提供的退出码才展示。
    exit_code: Option<i64>,
    /// 原生计时，单位毫秒。
    duration_ms: Option<u64>,
    /// 调用开始时间，独立事件取事件时间。
    timestamp: String,
    /// 工具返回时间，原生计时缺失时供界面计算时间差。
    ended_at: String,
    /// 已收到结构化操作，后续子命令必须保留自己的输出和状态。
    #[serde(skip)]
    native: bool,
    /// 代码执行器可以派生不同 ID 的命令、工具和补丁，普通调用只按 ID 关联。
    #[serde(skip)]
    wrapper: bool,
}

// 仅取协议中的文本和附件位置，避免把 base64 图片及工具内部元数据送到界面。
fn visible(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().map(visible).collect::<Vec<_>>().join("\n"),
        Value::Object(_) if value.get("text").is_some() => visible(&value["text"]),
        Value::Object(_) if value.get("output").is_some() => visible(&value["output"]),
        Value::Object(_) if value.get("content").is_some() => visible(&value["content"]),
        Value::Object(_) if value.get("type").is_some() => match value["type"].as_str() {
            Some("image" | "input_image" | "output_image" | "image_url") => "[图片]".into(),
            _ => String::new(),
        },
        _ => value.to_string(),
    }
}

// shell 包装只在标题中去掉，非 shell 命令保留全部参数。
fn command(value: &Value) -> String {
    let Some(args) = value.as_array() else {
        return visible(value);
    };
    if args.len() >= 3 && matches!(args[1].as_str(), Some("-lc" | "-c" | "/c" | "-Command")) {
        return visible(&args[2]);
    }
    args.iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

// 旧版命令把退出码嵌在输出头中，不将正文里提及的错误当成本次失败。
fn output_code(output: &str) -> Option<i64> {
    output.lines().take(6).find_map(|line| {
        line.strip_prefix("Process exited with code ")
            .or_else(|| line.strip_prefix("Exit code: "))?
            .trim()
            .parse()
            .ok()
    })
}

impl Step {
    // 从显式的补丁操作提取文件名；只记录路径，不再打开工作区文件。
    fn patch_input(&mut self, patch: String) {
        self.kind = "change";
        self.files = patch
            .lines()
            .filter_map(|line| {
                ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                    .iter()
                    .find_map(|prefix| line.strip_prefix(prefix))
                    .map(str::to_owned)
            })
            .collect();
        self.title = self.files.join("、");
        if self.title.is_empty() {
            self.title = "apply_patch".into();
        }
        self.patch = patch;
    }

    // 用原生实际差异替代包装脚本，支持新增、删除、更新和移动。
    fn changes(&mut self, data: &Value) {
        self.kind = "change";
        if let Some(files) = data["changes"]
            .as_object()
            .filter(|files| !files.is_empty())
        {
            self.files = files.keys().cloned().collect();
            self.title = self.files.join("、");
            self.patch = files
                .iter()
                .map(|(path, change)| {
                    let action = match change["type"].as_str() {
                        Some("add") => "新增",
                        Some("delete") => "删除",
                        _ => "更新",
                    };
                    let moved = change["move_path"]
                        .as_str()
                        .map(|to| format!(" → {to}"))
                        .unwrap_or_default();
                    let diff = change["unified_diff"]
                        .as_str()
                        .or_else(|| change["content"].as_str())
                        .unwrap_or_default();
                    format!("{action} {path}{moved}\n{diff}")
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        self.output = [visible(&data["stdout"]), visible(&data["stderr"])]
            .join("\n")
            .trim()
            .into();
    }

    // 先占据调用发起时的位置，参数可能是 JSON 字符串，也可能是原始脚本。
    fn start(&mut self, data: &Value) {
        let name = data["name"].as_str().unwrap_or("工具");
        self.wrapper = matches!(name, "exec" | "apply_patch");
        let args = data.get("arguments").unwrap_or(&data["input"]);
        self.input = args
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| args.to_string());
        let parsed = serde_json::from_str::<Value>(&self.input).ok();
        let params = parsed.as_ref().unwrap_or(args);
        match name {
            "apply_patch" => {
                let patch = params["patch"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| std::mem::take(&mut self.input));
                self.patch_input(patch);
            }
            "exec_command" | "shell_command" | "shell" | "exec" => {
                self.kind = "command";
                self.title = command(params.get("cmd").unwrap_or(&params["command"]));
                if self.title.is_empty() {
                    self.title = self.input.lines().next().unwrap_or(name).into();
                }
            }
            _ => {
                self.title = match data["namespace"].as_str().filter(|s| !s.is_empty()) {
                    Some(namespace) => format!("{namespace}.{name}"),
                    None => name.to_owned(),
                };
            }
        }
        self.title.truncate(self.title.floor_char_boundary(400));
    }

    // 以实际完成状态和计时为准，不使用模型生成调用时的 completed 判断成功。
    fn complete(&mut self, kind: &str, data: &Value, payload: &Value) {
        self.native = true;
        self.exit_code = data["exit_code"].as_i64().or(self.exit_code);
        self.duration_ms = data["duration_ms"]
            .as_u64()
            .or_else(|| {
                data["duration"]["secs"]
                    .as_u64()?
                    .checked_mul(1000)?
                    .checked_add(data["duration"]["nanos"].as_u64().unwrap_or(0) / 1_000_000)
            })
            .or_else(|| {
                payload["completed_at_ms"]
                    .as_u64()?
                    .checked_sub(payload["started_at_ms"].as_u64()?)
            });
        let result = data["result"].get("Ok").unwrap_or(&data["result"]);
        self.status = match data["status"].as_str() {
            Some("declined" | "interrupted" | "cancelled" | "canceled" | "aborted") => "aborted",
            Some("failed" | "error" | "rejected") => "failed",
            _ if self.exit_code.is_some_and(|code| code != 0)
                || data["success"] == false
                || result["isError"] == true
                || !result["Err"].is_null()
                || !data["error"].is_null() =>
            {
                "failed"
            }
            Some("completed" | "success" | "succeeded") => "ok",
            _ if self.exit_code == Some(0) || data["success"] == true || !result.is_null() => "ok",
            _ => self.status,
        };
        let previous = std::mem::take(&mut self.output);
        match kind {
            "CommandExecution" | "exec_command_end" => {
                self.kind = "command";
                let cmd = command(&data["command"]);
                self.title = cmd.lines().next().unwrap_or("命令").into();
                if self.input.is_empty() {
                    self.input = cmd;
                } else if !cmd.is_empty() && !self.input.contains(&cmd) {
                    self.input = format!("{cmd}\n\n调用参数\n{}", self.input);
                }
                self.output = visible(&data["aggregated_output"]);
            }
            "McpToolCall" | "mcp_tool_call_end" => {
                self.kind = "tool";
                let call = data.get("invocation").unwrap_or(data);
                self.title = format!("{}.{}", visible(&call["server"]), visible(&call["tool"]));
                if !call["arguments"].is_null() {
                    self.input = call["arguments"].to_string();
                }
                self.output = visible(
                    data["error"]
                        .get("message")
                        .or_else(|| result.get("Err"))
                        .unwrap_or(result),
                );
            }
            "DynamicToolCall" | "CollabAgentToolCall" => {
                self.title = visible(&data["tool"]);
                if self.input.is_empty() {
                    self.input = data["prompt"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| data["arguments"].to_string());
                }
                self.output = visible(data.get("content_items").unwrap_or(&data["error"]));
            }
            "FileChange" | "patch_apply_end" => self.changes(data),
            "ImageView" | "view_image_tool_call" => {
                self.kind = "tool";
                self.title = "查看图片".into();
                self.input = visible(&data["path"]);
            }
            "WebSearch" | "web_search_call" | "web_search_end" => {
                self.kind = "tool";
                self.title = "网页搜索".into();
                self.input = data["query"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| data["action"].to_string());
                self.output = visible(&data["results"]);
            }
            "Extension" => {
                self.kind = "tool";
                self.title = data["kind"].as_str().unwrap_or("扩展工具").into();
                if let Some(query) = data["query"].as_str() {
                    self.input = query.into();
                }
                self.output = visible(&data["results"]);
            }
            _ => {}
        }
        self.title.truncate(self.title.floor_char_boundary(400));
        if self.output.is_empty() {
            self.output = previous;
        }
    }

    // 原生输出通常比包装层完整；只有无原生输出时才用模型收到的结果补全。
    fn finish(&mut self, data: &Value, timestamp: &str) {
        self.ended_at = timestamp.into();
        if !self.native || self.output.is_empty() {
            // 旧版 shell 把输出和退出码编码为一个 JSON 字符串，普通 JSON 原文不能误拆。
            let raw = &data["output"];
            let envelope = raw
                .as_str()
                .filter(|s| s.starts_with('{'))
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .filter(|v| v["metadata"].is_object() && v["output"].is_string());
            let value = envelope.as_ref().unwrap_or(raw);
            let output = visible(value);
            self.exit_code = self
                .exit_code
                .or_else(|| value["metadata"]["exit_code"].as_i64())
                .or_else(|| output_code(&output));
            if self.exit_code.is_some_and(|n| n != 0)
                || output.starts_with("Script failed")
                || output.starts_with("apply_patch verification failed")
                || data["is_error"] == true
                || data["success"] == false
            {
                self.status = "failed";
            }
            self.output = output;
        }
        if self.status.is_empty() {
            self.status = "ok";
        }
    }
}

impl Trace {
    // 未知时间留空，避免把文件更新时间当成某个操作的时间。
    fn add(&mut self, after: usize, timestamp: &str, kind: &'static str) -> usize {
        self.steps.push(Step {
            after,
            timestamp: timestamp.into(),
            kind,
            ..Step::default()
        });
        self.steps.len() - 1
    }

    // 仅当外层调用唯一且仍未结束时才吸收客户端生成的独立 ID，避免并发串线。
    fn native_index(&mut self, id: &str, after: usize, timestamp: &str) -> usize {
        if let Some(index) = self.calls.get(id) {
            return *index;
        }
        let index = match self.open.as_slice() {
            [(_, index)] if self.steps[*index].wrapper && !self.steps[*index].native => *index,
            _ => self.add(after, timestamp, "tool"),
        };
        if !id.is_empty() {
            self.calls.insert(id.to_owned(), index);
        }
        index
    }

    // 先按事件类型筛选，只解码有展示意义的载荷，绝不读取推理正文。
    pub(super) fn observe(&mut self, record: &Record<'_>, line: &[u8], after: usize) {
        let timestamp = record.timestamp.unwrap_or_default();
        if !timestamp.is_empty() {
            if self.started_at.is_empty() {
                self.started_at = timestamp.into();
            }
            self.ended_at = timestamp.into();
        }
        let body = record.payload;
        let item = if record.kind == "event_msg" && body.kind == Some("item_completed") {
            let Some(item) = body
                .item
                .and_then(|raw| serde_json::from_str::<Body>(raw.get()).ok())
            else {
                return;
            };
            item
        } else {
            body
        };
        let kind = match record.kind {
            "token_usage_record"
            | "turn_context"
            | "world_state"
            | "compacted"
            | "dynamic_tools_updated" => record.kind,
            "event_msg" | "response_item" => item.kind.unwrap_or_default(),
            _ => return,
        };
        match kind {
            "Reasoning" | "reasoning" | "agent_reasoning" => {
                if item.id.is_none_or(|id| self.reasoning.insert(id.into())) {
                    self.add(after, timestamp, "reasoning");
                }
                return;
            }
            "task_complete" | "turn_aborted" | "task_started" => {
                // 上一轮缺少输出时也不能让新一轮的命令被挂回去。
                if kind == "turn_aborted" {
                    for (_, index) in &self.open {
                        self.steps[*index].status = "aborted";
                    }
                    let index = self.add(after, timestamp, "event");
                    self.steps[index].title = "本轮已中断".into();
                    self.steps[index].status = "aborted";
                }
                self.open.clear();
                if kind == "task_started" {
                    self.calls.clear();
                }
                return;
            }
            "turn_context"
            | "world_state"
            | "compacted"
            | "dynamic_tools_updated"
            | "additional_tools"
            | "tool_search_output"
            | "token_usage_record"
            | "token_count"
            | "function_call"
            | "custom_tool_call"
            | "function_call_output"
            | "custom_tool_call_output"
            | "CommandExecution"
            | "exec_command_end"
            | "FileChange"
            | "patch_apply_end"
            | "McpToolCall"
            | "mcp_tool_call_end"
            | "WebSearch"
            | "web_search_call"
            | "web_search_end"
            | "ImageView"
            | "view_image_tool_call"
            | "Extension"
            | "DynamicToolCall"
            | "CollabAgentToolCall"
            | "FunctionCallOutput"
            | "Plan"
            | "error"
            | "context_compacted"
            | "ContextCompaction" => {}
            _ => return,
        }
        let Ok(row) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let payload = &row["payload"];
        let data = if body.kind == Some("item_completed") {
            &payload["item"]
        } else {
            payload
        };
        let id = data["call_id"]
            .as_str()
            .or_else(|| data["id"].as_str())
            .unwrap_or_default();
        match kind {
            "world_state" => self.snapshot(&data["state"], after, timestamp),
            "compacted" => self.compacted(data, after, timestamp),
            "additional_tools" => self.tools(&data["tools"], after, timestamp, "additional_tools"),
            "tool_search_output" => {
                self.tools(&data["tools"], after, timestamp, "tool_search_output")
            }
            "dynamic_tools_updated" => {
                self.tools(&data["tools"], after, timestamp, "dynamic_tools_updated")
            }
            "turn_context" | "token_usage_record" | "token_count" => {
                if kind == "turn_context" {
                    self.metadata(data, after, timestamp, "turn_context");
                }
                if let Some(model) = data["model"].as_str() {
                    self.model = model.into();
                }
                self.tokens = data["thread_token_usage"]["total_tokens"]
                    .as_u64()
                    .or_else(|| data["info"]["total_token_usage"]["total_tokens"].as_u64())
                    .or(self.tokens);
            }
            "function_call" | "custom_tool_call" => {
                if self.calls.contains_key(id) {
                    return;
                }
                let index = self.add(after, timestamp, "tool");
                self.steps[index].start(data);
                if !id.is_empty() {
                    self.calls.insert(id.into(), index);
                    self.open.push((id.into(), index));
                }
            }
            "function_call_output" | "custom_tool_call_output" | "FunctionCallOutput" => {
                if id.is_empty() {
                    return;
                }
                let index = if let Some(&index) = self.calls.get(id) {
                    index
                } else {
                    // 分支起点可能只保留工具的结果，不丢掉孤立但有明确归属的输出。
                    let index = self.add(after, timestamp, "tool");
                    self.steps[index].title = data["name"].as_str().unwrap_or("工具结果").into();
                    self.calls.insert(id.into(), index);
                    index
                };
                self.open.retain(|(key, _)| key != id);
                self.steps[index].finish(data, timestamp);
            }
            "error" | "context_compacted" | "ContextCompaction" | "Plan" => {
                let index = self.add(after, timestamp, "event");
                let step = &mut self.steps[index];
                if kind == "error" {
                    step.title = "执行出错".into();
                    step.status = "failed";
                    step.output = visible(&data["message"]);
                } else if kind == "Plan" {
                    step.title = "执行计划".into();
                    step.output = visible(&data["text"]);
                } else {
                    step.title = "上下文已压缩".into();
                }
            }
            _ => {
                let index = self.native_index(id, after, timestamp);
                self.steps[index].complete(kind, data, payload);
            }
        }
    }
}
