"use strict";
const $ = (id) => document.getElementById(id);
const labels = {
  company: "公司配置",
  official: "官方配置",
  other: "其他配置",
  unconfigured: "尚未配置",
};
let settings = { baseUrl: "", apiKey: "", models: [], defaultModel: "" };
let services = [];
let busy = false;
let ready = false;
let verified = false;
let currentProfile = "unconfigured";
let operation = null;
let operationTrigger = null;
let operationId = 0;
const stepLabels = {
  pending: "待处理",
  running: "处理中",
  success: "已完成",
  failed: "失败",
  skipped: "未执行",
};

// 统一显示操作结果，文本不作为 HTML 插入。
function message(text, tone = "") {
  $("feedback").textContent = text;
  $("feedback").dataset.tone = tone;
}

// 通过桌面 IPC 调用本机功能。
async function invoke(command, args = {}) {
  if (!window.__TAURI__) throw new Error("请使用桌面应用打开");
  return window.__TAURI__.core.invoke(command, args);
}

// 验证期间锁定输入，未通过验证时隐藏整个配置页。
function renderAccess() {
  $("key-screen").hidden = verified;
  $("home-screen").hidden = !verified;
  document.querySelectorAll("button,input,select").forEach((element) => {
    element.disabled =
      busy || !ready || (!verified && $("home-screen").contains(element));
  });
  $("start-sessions").disabled =
    busy || !ready || !verified || !$("session-profile").value;
  $("close-operation").disabled = busy;
  window.renderUpdaterAccess?.();
}

// 执行单个操作并展示明确的失败原因。
async function perform(action, pending) {
  if (busy) return;
  busy = true;
  renderAccess();
  message(pending);
  try {
    await action();
  } catch (error) {
    message(
      typeof error === "string" ? error : error.message || "操作失败",
      "error",
    );
  } finally {
    busy = false;
    renderAccess();
  }
}

// 显示本机回传的有序步骤及完成比例，诊断文本仅作为文本插入。
function renderOperation() {
  $("operation-title").textContent = operation.title;
  $("operation-message").textContent = operation.message;
  $("operation-message").dataset.tone = operation.state;
  $("operation-progress").value = operation.percent;
  $("operation-percent").textContent =
    operation.percent + "% · " +
    (operation.incomplete
      ? "本机已返回完成，部分步骤结果未回传"
      : "按已完成步骤计算，非预计耗时");
  $("operation-steps").replaceChildren(...operation.steps.map((step) => {
    const row = document.createElement("li");
    const unknown = operation.incomplete &&
      (step.status === "pending" || step.status === "running");
    row.dataset.status = unknown ? "unknown" : step.status;
    const heading = document.createElement("div");
    heading.className = "step-heading";
    const label = document.createElement("span");
    label.textContent = step.label;
    const status = document.createElement("small");
    status.textContent = unknown ? "未回传结果" : stepLabels[step.status];
    heading.append(label, status);
    const detail = document.createElement("p");
    detail.className = "hint step-detail";
    detail.textContent = unknown
      ? "本机已确认操作完成，此步骤的最终状态未回传。"
      : step.detail;
    detail.hidden = !detail.textContent;
    row.append(heading, detail);
    return row;
  }));
  $("operation-log-path").textContent = operation.logPath ||
    (operation.state === "running"
      ? "正在等待本机提供诊断文件路径。"
      : "未获取到本机诊断文件路径。");
  $("operation-log-warning").textContent = operation.logWarning
    ? "诊断记录提示：" + operation.logWarning : "";
  $("operation-log-warning").hidden = !operation.logWarning;
  $("operation-dialog").dataset.state = operation.state;
}

// 在进度缺失或调用失败时结束弹层，不推测尚未回传的步骤结果。
function finishOperation(state, text, receivedProgress) {
  if (state === "failed") {
    let failed = false;
    operation.steps = operation.steps.map((step) => {
      if (step.status === "failed") failed = true;
      if (step.status === "running") {
        failed = true;
        return { ...step, status: "failed", detail: text };
      }
      return step.status === "pending"
        ? { ...step, status: "skipped", detail: "操作已停止，此步骤未执行。" }
        : step;
    });
    if (!failed) operation.steps.push({
      label: "接收本机结果",
      status: "failed",
      detail: text,
    });
  } else if (!receivedProgress) {
    operation.steps = [{
      label: "确认本机结果",
      status: "success",
      detail: "本机已返回完成，未回传逐步进度。",
    }];
    operation.percent = 100;
  } else {
    operation.incomplete = operation.steps.some((step) =>
      step.status === "pending" || step.status === "running");
  }
  operation.state = state;
  operation.message = text;
  renderOperation();
}

// 为独立操作接入进度通道，并在本机调用结束后解锁关闭按钮。
async function runOperation(title, command, args = {}, onComplete) {
  if (busy) return;
  operationTrigger = document.activeElement;
  busy = true;
  operation = {
    title,
    state: "running",
    percent: 0,
    steps: [{ label: "连接本机操作", status: "running", detail: "正在等待本机进度…" }],
    message: "正在开始处理，请保持本窗口打开。",
    logPath: "",
    logWarning: null,
  };
  let receivedProgress = false;
  const currentOperationId = ++operationId;
  let settled = false;
  let invocationFailed = false;
  $("operation-details").open = false;
  renderOperation();
  renderAccess();
  $("operation-dialog").setAttribute("aria-busy", "true");
  $("operation-dialog").showModal();
  $("operation-title").focus();
  message(title + "，请稍候…");
  try {
    if (!window.__TAURI__?.core?.Channel)
      throw new Error("无法建立本机进度通道，请重新打开桌面应用后重试");
    const channel = new window.__TAURI__.core.Channel();
    channel.onmessage = (snapshot) => {
      if (currentOperationId !== operationId ||
          (settled && (snapshot.state === "running" ||
            (invocationFailed && snapshot.state !== "failed")))) return;
      receivedProgress = true;
      operation = snapshot;
      renderOperation();
      if (settled) {
        message(snapshot.message, snapshot.state === "failed" ? "error" : "success");
        if (snapshot.state === "failed") $("operation-details").open = true;
      }
    };
    const result = await invoke(command, { ...args, onProgress: channel });
    settled = true;
    if (onComplete) onComplete(result);
    const text = (typeof result === "string" ? result : result.message) || "操作完成";
    if (operation.state === "running") finishOperation("success", text, receivedProgress);
    message(operation.message, operation.state === "failed" ? "error" : "success");
  } catch (error) {
    settled = true;
    invocationFailed = true;
    const text = typeof error === "string" ? error : error.message || "操作失败";
    finishOperation("failed", text, receivedProgress);
    message(text, "error");
    $("operation-details").open = true;
  } finally {
    busy = false;
    renderAccess();
    $("operation-dialog").setAttribute("aria-busy", "false");
    $("close-operation").focus();
  }
}

// 显示实际配置状态，不将下拉选择当作已经应用。
function renderCurrent(view) {
  currentProfile = view.current;
  $("current-label").textContent =
    "当前：" + (labels[view.current] || "其他配置");
  $("current-label").title =
    "配置文件：" + view.configPath + "；备份目录：" + view.backupPath;
}

// 保留仍被勾选的默认模型，否则使用第一个已选模型。
function renderSelection() {
  const selected = settings.models.filter((model) => model.selected);
  const defaultModel = selected.some(
    (model) => model.id === settings.defaultModel,
  )
    ? settings.defaultModel
    : selected[0]?.id || "";
  if (settings.defaultModel !== defaultModel) settings.defaultReasoning = null;
  settings.defaultModel = defaultModel;
  $("default-model").replaceChildren(...selected.map(model => new Option(model.displayName || model.id, model.id)));
  $("default-model").value = defaultModel;
  const model = selected.find(model => model.id === defaultModel);
  const reasoning = $("default-reasoning");
  reasoning.replaceChildren(new Option("使用模型默认等级" + (model?.defaultReasoningLevel ? "（" + model.defaultReasoningLevel + "）" : ""), ""));
  (model?.reasoningLevels || []).forEach(level => reasoning.append(new Option(level === "persistent" ? "持续模式（persistent）" : level, level)));
  if (!model?.reasoningLevels.includes(settings.defaultReasoning)) settings.defaultReasoning = null;
  reasoning.value = settings.defaultReasoning || "";
  $("model-count").textContent = "已选 " + selected.length + " 个";
  const imageReady = selected.some((model) => model.imageInput);
  $("models-hint").textContent = selected.length
    ? "默认模型：" +
      defaultModel +
      (imageReady
        ? "。图片能力按勾选结果写入，点击应用后生效。"
        : "。内置图片工具需要支持图片输入的模型。")
    : "请至少选择一个模型。";
  renderAdvanced();
}

// 分别选择展示模型与图片输入能力，避免图片勾选误触模型选择。
function renderModels() {
  const list = $("model-list");
  list.replaceChildren();
  settings.models.forEach((model) => {
    const row = document.createElement("div");
    row.className = "model-row";
    const selection = document.createElement("label");
    selection.className = "model-selection";
    const check = document.createElement("input");
    check.type = "checkbox";
    check.checked = model.selected;
    check.addEventListener("change", () => {
      model.selected = check.checked;
      renderSelection();
    });
    const copy = document.createElement("span");
    copy.className = "model-copy";
    const name = document.createElement("span");
    name.textContent = model.displayName || model.id;
    copy.append(name);
    const metadata = document.createElement("small");
    metadata.textContent = model.contextWindow
      ? model.id + " · 上下文窗口 " + model.contextWindow.toLocaleString()
      : model.id + " · 窗口未声明";
    copy.append(metadata);
    selection.append(check, copy);
    const capability = document.createElement("label");
    capability.className = "model-image";
    const imageCheck = document.createElement("input");
    imageCheck.type = "checkbox";
    imageCheck.checked = model.imageInput;
    imageCheck.setAttribute("aria-label", model.id + " 支持图片");
    imageCheck.addEventListener("change", () => {
      model.imageInput = imageCheck.checked;
      model.imageInputOverride = imageCheck.checked;
      model.imageCapabilityKnown = true;
      renderSelection();
    });
    const imageLabel = document.createElement("span");
    imageLabel.textContent = "支持图片";
    capability.append(imageCheck, imageLabel);
    row.append(selection, capability);
    list.append(row);
  });
  renderSelection();
}

// 官方模式隐藏模型选择，公司模式直接显示。
function renderProfile() {
  const company = $("profile").value === "company";
  $("company-settings").hidden = !company;
  $("official-hint").hidden = company;
}

// 为高级模型选项显示接口实际可用的模型，并提示失效的历史选择。
function renderModelOptions(id, label, selected) {
  const select = $(id);
  select.replaceChildren(new Option(label, ""));
  settings.models.forEach((model) => {
    select.append(new Option(model.displayName || model.id, model.id));
  });
  if (selected && !settings.models.some((model) => model.id === selected)) {
    select.append(new Option(selected + "（已不可用）", selected));
  }
  select.value = selected || "";
}

// 展示默认收起的高级选项，推理等级来自已合并的模型能力。
function renderAdvanced() {
  const advanced = settings.advanced;
  renderModelOptions(
    "subagent-model",
    "跟随主模型（默认）",
    advanced.subagentModel,
  );
  renderModelOptions(
    "auto-review-model",
    "主模型自己审批（默认）",
    advanced.autoReviewModel,
  );
  const selected = settings.models.filter((model) => model.selected);
  const mainId = selected.some((model) => model.id === settings.defaultModel)
    ? settings.defaultModel
    : selected[0]?.id;
  const model = settings.models.find(
    (model) => model.id === (advanced.subagentModel || mainId),
  );
  const reasoning = $("subagent-reasoning");
  reasoning.replaceChildren(new Option("使用默认等级", ""));
  (model?.reasoningLevels || []).forEach((level) =>
    reasoning.append(new Option(level === "persistent" ? "持续模式（persistent）" : level, level)),
  );
  if (
    advanced.subagentReasoning &&
    !model?.reasoningLevels.includes(advanced.subagentReasoning)
  ) {
    reasoning.append(
      new Option(
        advanced.subagentReasoning + "（当前模型不支持）",
        advanced.subagentReasoning,
      ),
    );
  }
  reasoning.value = advanced.subagentReasoning || "";
  $("max-threads").value = advanced.maxThreads ?? "";
  $("model-truncation-token-limit").value = advanced.modelTruncationTokenLimit ?? "";
  $("tool-output-token-limit").value = advanced.toolOutputTokenLimit ?? "";
  $("remote-compaction").checked = advanced.remoteCompaction;
  $("preserve-login").checked = advanced.preserveLogin === true;
}

// 从当前界面提取统一的预览或应用参数。
function configSelection() {
  if (!verified) throw new Error("请先验证 API Key");
  const profile = $("profile").value;
  const modelIds = settings.models
    .filter((model) => model.selected)
    .map((model) => model.id);
  if (profile === "company" && !modelIds.length)
    throw new Error("请至少选择一个模型");
  const advanced = settings.advanced;
  if (profile === "company") {
    for (const [value, label] of [
      [advanced.modelTruncationTokenLimit, "模型目录截断上限"],
      [advanced.toolOutputTokenLimit, "工具输出上限"],
    ]) {
      if (
        value != null &&
        (!Number.isInteger(value) || value < 1 || value > 4294967295)
      )
        throw new Error(label + "必须是正整数，或留空使用默认值");
    }
    if (
      advanced.maxThreads !== null &&
      (!Number.isInteger(advanced.maxThreads) ||
        advanced.maxThreads < 1 ||
        advanced.maxThreads > 4294967295)
    )
      throw new Error("子代理并发上限必须是正整数，或留空使用默认值");
    if (
      [advanced.subagentModel, advanced.autoReviewModel].some(
        (id) => id && !modelIds.includes(id),
      )
    )
      throw new Error("请在模型列表中勾选高级选项使用的模型");
  }
  const imageOverrides = Object.fromEntries(settings.models
    .filter((model) => model.imageInputOverride != null)
    .map((model) => [model.id, model.imageInputOverride]));
  return { profile, modelIds, imageOverrides, defaultModel: settings.defaultModel, defaultReasoning: settings.defaultReasoning || null, advanced };
}

// 从配置生成服务选项，保留清单外的旧地址，避免把已有 Key 自动发往新服务。
function renderServices(view) {
  services = [...view.services];
  if (!services.some((service) => service.url === settings.baseUrl)) {
    services.push({ name: "已保存的服务（配置外）", url: settings.baseUrl });
  }
  $("service").replaceChildren(...services.map((service) => new Option(service.name, service.url)));
  $("service").value = settings.baseUrl;
  $("service").title = "服务配置：" + view.servicesPath;
  renderService();
}

// 同时显示所选地址与验证对象，让用户能辨认 Key 正在连接的服务。
function renderService() {
  const service = services.find((service) => service.url === $("service").value);
  $("service-address").textContent = $("service").value;
  $("verified-service").textContent = (service?.name || "服务") + " · Key 已验证";
}

// 每次进入配置页前验证 Key，仅成功后保存并开放下一步。
async function verify() {
  verified = false;
  renderAccess();
  const apiKey = $("api-key").value.trim();
  if (!apiKey) throw new Error("请输入 API Key");
  const baseUrl = $("service").value;
  if (!baseUrl) throw new Error("请选择服务");
  const result = await invoke("verify_key", { apiKey, baseUrl });
  settings = result.settings;
  $("verification-warning").textContent = result.warning || "";
  $("verification-warning").hidden = !result.warning;
  $("api-key").value = settings.apiKey;
  $("api-key").type = "password";
  $("reveal-key").textContent = "显示";
  $("reveal-key").setAttribute("aria-label", "显示 Key");
  $("reveal-key").setAttribute("aria-pressed", "false");
  renderModels();
  renderProfile();
  verified = true;
  message("验证通过，选择配置后点击应用", "success");
}

// 启动时读取状态并自动复验已保存的 Key，新用户默认公司配置。
async function load() {
  const view = await invoke("get_state");
  settings = view.settings;
  $("api-key").value = settings.apiKey;
  renderServices(view);
  $("profile").value = view.current === "official" ? "official" : "company";
  renderCurrent(view);
  ready = true;
  if (settings.apiKey.trim()) {
    message("正在验证已保存的 Key…");
    await verify();
  } else {
    message("请选择服务并填写 Key，验证通过后继续");
  }
}

$("service").addEventListener("change", () =>
  perform(async () => {
    verified = false;
    // 不跨服务复用凭证，避免用户只换地址就误发原服务的 Key。
    $("api-key").value = "";
    $("api-key").type = "password";
    $("reveal-key").textContent = "显示";
    $("reveal-key").setAttribute("aria-label", "显示 Key");
    $("reveal-key").setAttribute("aria-pressed", "false");
    renderService();
    renderAccess();
    await invoke("lock_session");
    message("已切换服务，请输入该服务的 Key 并重新验证");
  }, "正在切换服务…"),
);
$("reveal-key").addEventListener("click", () => {
  const show = $("api-key").type === "password";
  $("api-key").type = show ? "text" : "password";
  $("reveal-key").textContent = show ? "隐藏" : "显示";
  $("reveal-key").setAttribute("aria-label", show ? "隐藏 Key" : "显示 Key");
  $("reveal-key").setAttribute("aria-pressed", String(show));
});
$("key-form").addEventListener("submit", (event) => {
  event.preventDefault();
  perform(verify, "正在验证 Key…");
});
$("change-key").addEventListener("click", () =>
  perform(async () => {
    verified = false;
    renderAccess();
    await invoke("lock_session");
    $("api-key").type = "password";
    message("可切换服务或修改 Key，验证通过后才能继续");
  }, "正在锁定配置…"),
);
$("profile").addEventListener("change", () => {
  renderProfile();
  message("已选择" + labels[$("profile").value] + "，点击应用后生效");
});
$("default-model").addEventListener("change", () => {
  settings.defaultModel = $("default-model").value;
  settings.defaultReasoning = null;
  renderSelection();
});
$("default-reasoning").addEventListener("change", () => {
  settings.defaultReasoning = $("default-reasoning").value || null;
});
$("subagent-model").addEventListener("change", () => {
  settings.advanced.subagentModel = $("subagent-model").value || null;
  settings.advanced.subagentReasoning = null;
  renderAdvanced();
});
$("subagent-reasoning").addEventListener("change", () => {
  settings.advanced.subagentReasoning = $("subagent-reasoning").value || null;
});
$("auto-review-model").addEventListener("change", () => {
  settings.advanced.autoReviewModel = $("auto-review-model").value || null;
});
$("max-threads").addEventListener("input", () => {
  settings.advanced.maxThreads =
    $("max-threads").value === "" ? null : Number($("max-threads").value);
});
$("model-truncation-token-limit").addEventListener("input", () => {
  settings.advanced.modelTruncationTokenLimit =
    $("model-truncation-token-limit").value === "" ? null : Number($("model-truncation-token-limit").value);
});
$("tool-output-token-limit").addEventListener("input", () => {
  settings.advanced.toolOutputTokenLimit =
    $("tool-output-token-limit").value === "" ? null : Number($("tool-output-token-limit").value);
});
$("remote-compaction").addEventListener("change", () => {
  settings.advanced.remoteCompaction = $("remote-compaction").checked;
});
$("preserve-login").addEventListener("change", () => {
  settings.advanced.preserveLogin = $("preserve-login").checked;
});
$("apply").addEventListener("click", () => {
  if (busy) return;
  try {
    const selection = configSelection();
    runOperation("应用配置", "apply_config", selection, (result) => {
      if (selection.profile === "company") {
        settings = result.view.settings;
        renderModels();
      }
      renderCurrent(result.view);
    });
  } catch (error) {
    message(error.message || "无法应用配置", "error");
  }
});
$("preview").addEventListener("click", () =>
  perform(async () => {
    const preview = await invoke("preview_config", configSelection());
    $("preview-path").textContent = preview.configPath;
    $("preview-status").textContent = preview.changed
      ? "以下是按当前选择合并后的配置，其他设置保留。"
      : "当前配置无需修改。";
    $("preview-content").textContent = preview.content || "（空配置）";
    $("preview-dialog").showModal();
    message("预览已生成，配置尚未写入");
  }, "正在读取最新配置并生成预览…"),
);
$("close-preview").addEventListener("click", () => $("preview-dialog").close());
$("preview-dialog").addEventListener("close", () => {
  $("preview-content").textContent = "";
  $("preview").focus();
});
$("restart").addEventListener("click", () => {
  if (!verified) return;
  runOperation("重启 Codex", "restart_codex");
});
$("sessions").addEventListener("click", () => {
  if (busy || !verified) return;
  $("session-profile").value =
    currentProfile === "company" || currentProfile === "official" ? currentProfile : "";
  $("session-current").textContent =
    "当前已应用：" + (labels[currentProfile] || "其他配置") + "。" +
    (currentProfile === "company" || currentProfile === "official"
      ? "会话归属默认跟随此配置，可单独修改。"
      : "请单独选择本次会话归属。");
  renderAccess();
  $("sessions-dialog").showModal();
});
$("session-profile").addEventListener("change", renderAccess);
$("close-sessions").addEventListener("click", () => $("sessions-dialog").close());
$("sessions-dialog").addEventListener("close", () => $("sessions").focus());
$("start-sessions").addEventListener("click", () => {
  const profile = $("session-profile").value;
  if (busy || !verified || (profile !== "company" && profile !== "official")) return;
  $("sessions-dialog").close();
  runOperation("处理会话", "migrate_sessions", { profile });
});
$("operation-dialog").addEventListener("cancel", (event) => {
  if (busy) event.preventDefault();
});
$("close-operation").addEventListener("click", () => {
  if (!busy) $("operation-dialog").close();
});
$("operation-dialog").addEventListener("close", () => operationTrigger?.focus());
perform(load, "正在读取配置…");
