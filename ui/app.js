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
let profile = "company";
let savedSelection = null;
let recoveryPending = false;
let advancedOpen = false;
let modelRows = [];
const proxyKeys = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];
let savedProxy = null;
let hasAccount = false;
const modelControls = $("model-controls");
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
  $("sidebar").hidden = !verified;
  $("statusbar").hidden = !verified;
  // 验证页独占窗口，但仍可更新软件，并就近显示连接错误。
  const updateHost = verified ? $("sidebar") : $("key-header");
  const statusHost = verified ? $("statusbar") : $("key-status");
  if ($("update-panel").parentElement !== updateHost) updateHost.append($("update-panel"));
  if ($("feedback").parentElement !== statusHost) statusHost.append($("feedback"));
  document.querySelectorAll("button,input,select").forEach((element) => {
    // 本地阅读不等待启动复验，后台验证完成也不能改写会话页的可用状态。
    if (element.id === "open-history" || $("history-dialog").contains(element)) return;
    element.disabled =
      busy || !ready || (!verified && $("home-screen").contains(element));
  });
  $("verified-service").hidden = !verified;
  for (const id of ["models-nav", "advanced-nav", "change-key", "history-nav", "sessions", "restart"])
    $(id).disabled = busy || !verified;
  $("advanced-nav").disabled = busy || !verified || profile !== "company";
  $("remote-compaction").disabled = busy || !verified || fixedCompaction();
  $("start-sessions").disabled =
    busy || !ready || !verified || !$("session-profile").value;
  $("close-operation").disabled = busy;
  renderOfficialAccess();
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

// 显示实际配置状态，不将正在编辑的方案当作已经应用。
function renderCurrent(view) {
  currentProfile = view.current;
  $("current-label").textContent =
    "当前：" + (labels[view.current] || "其他配置");
  $("current-label").title =
    "配置文件：" + view.configPath + "；备份目录：" + view.backupPath;
}

// 装饰图标仅引用本地 SVG，不将服务端的模型名拼入 HTML。
function icon(id) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const use = document.createElementNS(svg.namespaceURI, "use");
  use.setAttribute("href", "#" + id);
  svg.setAttribute("aria-hidden", "true");
  svg.append(use);
  return svg;
}

// 有任意收录 GPT 被勾选时，整个公司 Provider 固定启用压缩。
function fixedCompaction() {
  return settings.models.some((model) =>
    model.selected && model.officialMetadata && model.id.startsWith("gpt-"));
}

// 锁定期间仅显示有效压缩状态，不改写非预设模型的手动偏好。
function renderCompaction() {
  const fixed = fixedCompaction();
  const enabled = fixed || settings.advanced.remoteCompaction === true;
  $("remote-compaction").checked = enabled;
  $("remote-compaction").disabled = busy || !verified || fixed;
  $("remote-fixed").hidden = !fixed;
  $("remote-hint").textContent = fixed
    ? "已勾选官方目录中的 GPT，所有公司模型共用 V2 远程压缩。"
    : "公司服务需支持 Responses V2，关闭后由客户端生成摘要。";
  $("compaction-status").title = $("remote-hint").textContent;
  $("compaction-label").textContent = fixed ? "远程压缩 V2 · 固定开启"
    : enabled ? "远程压缩 V2 · 已开启" : "远程压缩 · 已关闭";
}

// 一次展示全部有效档位；点击只切换选中态，保留键盘焦点。
function renderChoices(id, choices, selected, change) {
  const group = $(id);
  const buttons = choices.map(([value, label, title]) => {
    const button = document.createElement("button");
    button.type = "button";
    button.value = value;
    button.textContent = label;
    if (title) button.title = title;
    if (value === "priority" || value === "ultrafast") button.prepend(icon("bolt"));
    button.setAttribute("aria-pressed", String(value === selected));
    button.addEventListener("click", () => {
      change(value || null);
      for (const item of buttons) item.setAttribute("aria-pressed", String(item === button));
    });
    return button;
  });
  group.replaceChildren(...buttons);
}

// 根据默认模型生成推理和速度选项，Ultra 与 Fast 可独立选择。
function renderTiers(model) {
  const levels = model.reasoningLevels || [];
  const tiers = model.serviceTiers || [];
  if (!levels.includes(settings.defaultReasoning)) settings.defaultReasoning = null;
  if (!tiers.includes(settings.advanced.serviceTier)) settings.advanced.serviceTier = null;
  // 没有可选能力时只隐藏对应控件，模型本身仍可作为主模型或子代理。
  $("reasoning-row").hidden = !levels.length;
  $("speed-label").hidden = !tiers.length;
  $("service-tier").hidden = !tiers.length;
  const defaultLevel = model.defaultReasoningLevel;
  const reasoning = [["", defaultLevel ? "默认 · " + defaultLevel : "默认"]];
  for (const level of levels) {
    const label = level === "persistent" ? "持续模式"
      : level === "xhigh" ? "XHigh" : level[0].toUpperCase() + level.slice(1);
    reasoning.push([level, label, level === "persistent" ? "持续模式（persistent）" : level]);
  }
  renderChoices("default-reasoning", reasoning, settings.defaultReasoning || "",
    (value) => { settings.defaultReasoning = value; });
  const speeds = [["", "标准", "不指定额外速度档位"]];
  if (tiers.includes("priority")) speeds.push(["priority", "Fast", "请求优先处理，实际提速由上游决定。Codex 闪电按钮还需要账号权限和「保留登录态」。"]);
  if (tiers.includes("ultrafast")) speeds.push(["ultrafast", "Ultrafast", "需服务端支持 Ultrafast"]);
  renderChoices("service-tier", speeds, settings.advanced.serviceTier || "",
    (value) => { settings.advanced.serviceTier = value; });
}

// 搜索仅改变可见行，不改变勾选范围和应用时的默认模型。
function filterModels() {
  const term = $("model-search").value.trim().toLowerCase();
  for (const { model, row } of modelRows) {
    row.hidden = !model.id.toLowerCase().includes(term) &&
      !(model.displayName || "").toLowerCase().includes(term);
  }
  $("no-matches").hidden = modelRows.some(({ row }) => !row.hidden);
}

// 默认模型下线或被取消时回退到已选项，不沿用上一型号的加速或推理选择。
function renderSelection(next = settings.defaultModel) {
  const selected = modelRows.filter(({ model }) => model.selected);
  const main = selected.find(({ model }) => model.id === next) || selected[0];
  const id = main?.model.id || "";
  if (settings.defaultModel !== id) {
    settings.defaultReasoning = null;
    settings.advanced.serviceTier = null;
    $("model-list").scrollTop = 0;
  }
  settings.defaultModel = id;
  for (const { model, row, check, action } of modelRows) {
    const active = model.id === id;
    check.checked = model.selected;
    row.dataset.active = String(active);
    action.textContent = active ? "默认模型" : "设为默认";
    action.setAttribute("aria-label", model.id + " " + action.textContent);
    action.setAttribute("aria-pressed", String(active));
  }
  modelControls.hidden = !main;
  // 复验后可能没有选中项；保留控件在文档中，便于重新选择和同步压缩状态。
  if (!main) $("model-options").append(modelControls);
  if (main) {
    main.row.append(modelControls);
    renderTiers(main.model);
  }
  $("model-count").textContent = "上游 " + modelRows.length + " 个模型 · 已选 " + selected.length + " 个";
  $("models-hint").hidden = !!main;
  $("models-hint").textContent = "勾选要在 Codex 中显示的模型，点击模型名可设为默认。";
  renderAdvanced();
}

// 展示模型、默认模型和图片能力是三项独立选择；点击名称可直接勾选并设为默认。
function createModelRow(model) {
  const row = document.createElement("div");
  row.className = "model-row";
  const selection = document.createElement("div");
  selection.className = "model-selection";
  const check = document.createElement("input");
  check.type = "checkbox";
  check.setAttribute("aria-label", "在 Codex 中显示 " + model.id);
  check.addEventListener("change", () => {
    model.selected = check.checked;
    renderSelection();
  });
  const copy = document.createElement("button");
  copy.type = "button";
  copy.className = "model-copy";
  copy.title = "设为默认模型：" + model.id;
  const glyph = document.createElement("span");
  glyph.className = "model-icon";
  const family = model.id.split("-").at(-1);
  const symbols = { astra: "star", sol: "sun", terra: "globe", luna: "moon" };
  const symbol = model.officialMetadata && Object.hasOwn(symbols, family) ? symbols[family] : "cube";
  glyph.dataset.symbol = symbol;
  glyph.append(icon(symbol));
  const title = document.createElement("span");
  title.className = "model-name";
  const name = document.createElement("strong");
  name.textContent = model.displayName || model.id;
  const metadata = document.createElement("small");
  metadata.textContent = model.id;
  metadata.hidden = name.textContent === model.id;
  title.append(name, metadata);
  copy.append(glyph, title);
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
  });
  const imageLabel = document.createElement("span");
  imageLabel.textContent = "图片输入";
  capability.append(imageCheck, imageLabel);

  const context = document.createElement("span");
  context.className = "model-context";
  context.textContent = model.contextWindow
    ? (model.contextWindow % 1000 === 0 ? model.contextWindow / 1000 + "K"
      : model.contextWindow.toLocaleString()) + " 上下文"
    : "窗口未声明";
  if (model.maxContextWindow) context.title = "最大上下文：" + model.maxContextWindow.toLocaleString();
  const action = document.createElement("button");
  action.type = "button";
  action.className = "model-action";
  // 设为默认同时保证目标在目录中，避免产生未勾选的默认模型。
  const activate = () => {
    if (settings.defaultModel === model.id) return;
    model.selected = true;
    renderSelection(model.id);
  };
  copy.addEventListener("click", activate);
  action.addEventListener("click", activate);
  row.append(selection, capability, context, action);
  return { model, row, check, action };
}

// 仅在验证或应用返回新目录时重建行，按 GPT 版本倒序展示，不改变写入顺序。
function renderModels() {
  $("model-search").value = "";
  const order = new Intl.Collator("en", { numeric: true });
  // 型号只来自本次服务响应，官方表不参与增删、过滤或替换。
  const sorted = [...settings.models].sort((a, b) => {
    const first = /^gpt-\d/.test(a.id);
    const second = /^gpt-\d/.test(b.id);
    if (first !== second) return first ? -1 : 1;
    return first ? order.compare(b.id, a.id) : 0;
  });
  // 已下线的型号不再出现在下拉框；只调整当前编辑状态，应用前不改 Codex 配置。
  const advanced = settings.advanced;
  if (advanced.subagentModel && !sorted.some((model) => model.id === advanced.subagentModel)) {
    advanced.subagentModel = null;
    advanced.subagentReasoning = null;
  }
  if (advanced.autoReviewModel && !sorted.some((model) => model.id === advanced.autoReviewModel))
    advanced.autoReviewModel = null;
  modelRows = sorted.map(createModelRow);
  $("model-list").replaceChildren(...modelRows.map(({ row }) => row));
  filterModels();
  renderSelection();
}

// 切换编辑页不应用配置；官方模式不展示公司模型的高级参数。
function renderProfile() {
  const company = profile === "company";
  $("advanced-nav").disabled = busy || !verified || !company;
  $("profile-company").setAttribute("aria-pressed", String(company));
  $("profile-official").setAttribute("aria-pressed", String(!company));
  $("models-nav").setAttribute("aria-pressed", String(verified && !advancedOpen));
  $("advanced-nav").setAttribute("aria-pressed", String(verified && advancedOpen));
  $("company-settings").hidden = !company;
  $("official-settings").hidden = company;
  renderOfficialAccess();
  $("model-heading").hidden = advancedOpen;
  $("current-label").hidden = advancedOpen;
  $("advanced-heading").hidden = !advancedOpen;
  $("profile-toolbar").hidden = advancedOpen;
  $("model-options").hidden = advancedOpen;
  $("model-count").hidden = !company;
  $("search-box").hidden = !company;
  $("advanced-options").hidden = !advancedOpen;
}

// 仅比较代理输入，不把本地代理和账号带入模型配置或公司请求。
function proxyChanged() {
  return savedProxy !== null && proxyKeys.some((key) => $(key).value !== savedProxy[key]);
}

// 账号只能在官方配置生效后导入；代理单独保存，切换配置不改变磁盘内容。
function renderOfficialAccess() {
  const locked = busy || !verified || profile !== "official";
  const applied = currentProfile === "official";
  $("import-auth").disabled = locked || !applied;
  $("export-auth").disabled = locked || !hasAccount;
  $("auth-hint").textContent = applied
    ? "退出 Codex 后导入本人的登录备份，或直接在 Codex 中登录。"
    : "先应用官方配置，再退出 Codex 并导入本人的备份。";
  const dirty = proxyChanged();
  for (const key of proxyKeys) $(key).disabled = locked || !savedProxy;
  $("reload-proxy").disabled = locked;
  $("reload-proxy").textContent = dirty ? "放弃修改并重读" : "重新读取";
  $("save-proxy").disabled = locked || !dirty;
  $("proxy-dirty").hidden = !dirty;
}

// 页面只接收本机账号名称，登录文件缺失时仍可导入本人备份。
async function readAccount() {
  const label = $("account-name");
  try {
    label.textContent = await invoke("read_account");
    hasAccount = true;
  } catch (error) {
    label.textContent = typeof error === "string" ? error : "无法读取账号名称";
    hasAccount = false;
  }
  label.title = label.textContent;
  label.dataset.empty = String(!hasAccount);
}

// 回到官方页时同步当前账号，但不能用磁盘值覆盖尚未保存的代理输入。
async function readOfficial() {
  await readAccount();
  if (!proxyChanged()) await readProxy();
}

// 从本机读取四个代理字段；加载失败不允许用空表单覆盖文件，也不阻止账号导入。
async function readProxy() {
  try {
    savedProxy = await invoke("read_proxy");
    for (const key of proxyKeys) $(key).value = savedProxy[key];
    $("proxy-error").hidden = true;
  } catch (error) {
    $("proxy-error").textContent = typeof error === "string" ? error : "无法读取 Codex 的 .env";
    $("proxy-error").hidden = false;
    savedProxy = null;
    for (const key of proxyKeys) $(key).value = "";
  }
}

// 高级模型选项只采用本次验证返回的上游列表。
function renderModelOptions(id, label, selected) {
  const select = $(id);
  select.replaceChildren(new Option(label, ""));
  for (const { model } of modelRows) {
    select.append(new Option(model.displayName || model.id, model.id));
  }
  select.value = selected || "";
}

// 高级页与模型列表共享选择，子代理使用其自身模型的推理等级。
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
  const model = settings.models.find(
    (model) => model.id === (advanced.subagentModel || settings.defaultModel),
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
    // 切换或刷新型号后不继续展示已经失效的推理档位。
    advanced.subagentReasoning = null;
  }
  reasoning.value = advanced.subagentReasoning || "";
  $("max-threads").value = advanced.maxThreads ?? "";
  $("model-truncation-token-limit").value = advanced.modelTruncationTokenLimit ?? "";
  $("tool-output-token-limit").value = advanced.toolOutputTokenLimit ?? "";
  // 兼容没有 WS 字段的旧设置，不能把用户手动关闭的 false 当成缺省值。
  advanced.supportsWebsockets ??= true;
  $("supports-websockets").checked = advanced.supportsWebsockets;
  renderCompaction();
  $("preserve-login").checked = advanced.preserveLogin === true;
}

// 提取可编辑的配置值，预览、应用与未保存判断共用，不包含 Key。
function selectionValues(source = settings) {
  const modelIds = source.models
    .filter((model) => model.selected)
    .map((model) => model.id);
  const imageOverrides = Object.fromEntries(source.models
    .filter((model) => model.imageInputOverride != null)
    .map((model) => [model.id, model.imageInputOverride]));
  return { profile, modelIds, imageOverrides, defaultModel: source.defaultModel,
    defaultReasoning: source.defaultReasoning || null, advanced: source.advanced };
}

// 自动更新会重启窗口；未提交的连接、代理或模型选择都需要保留到用户处理完毕。
function hasUnsavedChanges() {
  return proxyChanged() ||
    (ready && ($("service").value !== settings.baseUrl || $("api-key").value !== settings.apiKey)) ||
    (savedSelection !== null && savedSelection !== JSON.stringify(selectionValues()));
}

// 仅在提交时校验，用户编辑到一半的空选项也能参与未保存判断。
function configSelection() {
  if (!verified) throw new Error("请先验证 API Key");
  const selection = selectionValues();
  const { modelIds, advanced } = selection;
  if (profile === "company" && !modelIds.length)
    throw new Error("请至少选择一个模型");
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
  return selection;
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

// 通过验证后开放配置；存在待恢复事务时，新连接只在本次会话里可用。
async function verify() {
  verified = false;
  renderAccess();
  const apiKey = $("api-key").value.trim();
  if (!apiKey) throw new Error("请输入 API Key");
  const baseUrl = $("service").value;
  if (!baseUrl) throw new Error("请选择服务");
  const result = await invoke("verify_key", { apiKey, baseUrl });
  settings = result.settings;
  recoveryPending = result.persisted === false;
  $("verification-warning").textContent = result.warning || "";
  $("verification-warning").hidden = !result.warning;
  $("api-key").value = settings.apiKey;
  $("api-key").type = "password";
  $("reveal-key").textContent = "显示";
  $("reveal-key").setAttribute("aria-label", "显示 Key");
  $("reveal-key").setAttribute("aria-pressed", "false");
  renderModels();
  savedSelection = JSON.stringify(selectionValues());
  verified = true;
  advancedOpen = false;
  renderProfile();
  if (profile === "official") await readOfficial();
  message("应用仅保存配置，重启 Codex 后生效。");
}

// 启动时读取状态并自动复验已保存的 Key，新用户默认公司配置。
async function load() {
  const view = await invoke("get_state");
  settings = view.settings;
  $("api-key").value = settings.apiKey;
  renderServices(view);
  profile = view.current === "official" ? "official" : "company";
  renderCurrent(view);
  ready = true;
  if (settings.apiKey.trim()) {
    message("正在验证已保存的 Key…");
    await verify();
  } else {
    message("");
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
    renderProfile();
    $("api-key").type = "password";
    message("");
  }, "正在锁定配置…"),
);
$("model-search").addEventListener("input", filterModels);
$("models-nav").addEventListener("click", () => {
  advancedOpen = false;
  renderProfile();
});
$("advanced-nav").addEventListener("click", () => {
  advancedOpen = true;
  renderProfile();
});
for (const target of ["company", "official"]) {
  $("profile-" + target).addEventListener("click", () => {
    profile = target;
    advancedOpen = false;
    renderProfile();
    const status = "已选择" + labels[profile] + "，点击应用后生效";
    if (profile === "official") perform(readOfficial, status);
    else message(status);
  });
}
for (const action of ["import", "export"]) {
  const button = $(action + "-auth");
  button.addEventListener("click", () => {
    if (button.disabled) return;
    perform(async () => {
      // 选择和确认在系统对话框完成，发生外部登录变化时也要刷新名称。
      try {
        message(await invoke(action + "_auth"));
      } finally {
        await readAccount();
      }
    }, action === "import" ? "请选择你自己的 auth.json…" : "请确认要备份的账号…");
  });
}
$("reload-proxy").addEventListener("click", () => perform(readProxy, ""));
$("proxy-form").addEventListener("input", renderOfficialAccess);
$("proxy-form").addEventListener("submit", (event) => {
  event.preventDefault();
  if ($("save-proxy").disabled) return;
  perform(async () => {
    const proxy = Object.fromEntries(proxyKeys.map((key) => [key, $(key).value.trim()]));
    savedProxy = await invoke("save_proxy", { expected: savedProxy, proxy });
    for (const key of proxyKeys) $(key).value = savedProxy[key];
    message("代理已保存到 .env，重启 Codex 后生效。", "success");
  }, "正在保存本地代理…");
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
$("supports-websockets").addEventListener("change", () => {
  settings.advanced.supportsWebsockets = $("supports-websockets").checked;
});
$("remote-compaction").addEventListener("change", () => {
  if (!fixedCompaction()) settings.advanced.remoteCompaction = $("remote-compaction").checked;
  renderCompaction();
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
      } else {
        // 官方模式也保存高级选项，用实际保存值回填留空后恢复的默认并发数。
        settings.advanced = result.view.settings.advanced;
        renderAdvanced();
      }
      recoveryPending = false;
      // 应用官方配置不会提交公司模型的勾选变化，以实际保存的选择为准。
      savedSelection = JSON.stringify(selectionValues(result.view.settings));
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
  runOperation("处理会话", "migrate_sessions", { profile }, () => {
    // 恢复成功后才能确认本次验证的服务和 Key 已写入设置。
    recoveryPending = false;
  });
});
$("operation-dialog").addEventListener("cancel", (event) => {
  if (busy) event.preventDefault();
});
$("close-operation").addEventListener("click", () => {
  if (!busy) $("operation-dialog").close();
});
$("operation-dialog").addEventListener("close", () => operationTrigger?.focus());
perform(load, "正在读取配置…");
