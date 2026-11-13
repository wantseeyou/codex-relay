"use strict";
const $ = (id) => document.getElementById(id);
const labels = {
  company: "公司配置",
  official: "官方配置",
  other: "其他配置",
  unconfigured: "尚未配置",
};
let settings = { baseUrl: "", apiKey: "", models: [], defaultModel: "" };
let busy = false;
let ready = false;
let verified = false;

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

// 显示实际配置状态，不将下拉选择当作已经应用。
function renderCurrent(view) {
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
  reasoning.replaceChildren(new Option("使用官方默认等级" + (model?.defaultReasoningLevel ? "（" + model.defaultReasoningLevel + "）" : ""), ""));
  (model?.reasoningLevels || []).forEach(level => reasoning.append(new Option(level, level)));
  if (!model?.reasoningLevels.includes(settings.defaultReasoning)) settings.defaultReasoning = null;
  reasoning.value = settings.defaultReasoning || "";
  $("model-count").textContent = "已选 " + selected.length + " 个";
  const imageReady = selected.some((model) => model.imageInput);
  $("models-hint").textContent = selected.length
    ? "默认模型：" +
      defaultModel +
      (imageReady
        ? "。标有“支持图片”的模型可启用内置图片工具。"
        : "。内置图片工具需要支持图片输入的模型。")
    : "请至少选择一个模型。";
  renderAdvanced();
}

// 在主界面直接显示模型复选框，能力仅作为说明。
function renderModels() {
  const list = $("model-list");
  list.replaceChildren();
  settings.models.forEach((model) => {
    const row = document.createElement("label");
    row.className = "model-row";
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
    metadata.textContent = model.officialMetadata
      ? model.id + " · 官方窗口 " + model.contextWindow.toLocaleString()
      : model.id + " · 官方目录未收录，窗口不指定";
    copy.append(metadata);
    if (model.imageInput || !model.imageCapabilityKnown) {
      const capability = document.createElement("small");
      capability.textContent = model.imageInput ? "支持图片" : "图片能力待确认";
      copy.append(capability);
    }
    row.append(check, copy);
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

// 展示默认收起的高级选项，推理等级仅来自该模型的官方目录。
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
    reasoning.append(new Option(level, level)),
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
  $("remote-compaction").checked = advanced.remoteCompaction;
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
  return { profile, modelIds, defaultModel: settings.defaultModel, defaultReasoning: settings.defaultReasoning || null, advanced };
}

// 每次进入配置页前验证 Key，仅成功后保存并开放下一步。
async function verify() {
  verified = false;
  renderAccess();
  const apiKey = $("api-key").value.trim();
  if (!apiKey) throw new Error("请输入 API Key");
  const result = await invoke("verify_key", { apiKey });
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
  $("service-address").textContent = "公司服务：" + settings.baseUrl;
  $("profile").value = view.current === "official" ? "official" : "company";
  renderCurrent(view);
  ready = true;
  if (settings.apiKey.trim()) {
    message("正在验证已保存的 Key…");
    await verify();
  } else {
    message("请输入 Key，验证通过后继续");
  }
}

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
    message("修改后需重新验证，验证通过后才能继续");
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
$("remote-compaction").addEventListener("change", () => {
  settings.advanced.remoteCompaction = $("remote-compaction").checked;
});
$("apply").addEventListener("click", () =>
  perform(async () => {
    const selection = configSelection();
    const { profile } = selection;
    const result = await invoke("apply_config", selection);
    const view = result.view;
    if (profile === "company") {
      settings = view.settings;
      renderModels();
    }
    renderCurrent(view);
    message(result.message, "success");
  }, "正在关闭 Codex、备份并切换配置和会话，完成后将自动重新打开…"),
);
$("preview").addEventListener("click", () =>
  perform(async () => {
    const preview = await invoke("preview_config", configSelection());
    $("preview-path").textContent = preview.configPath;
    $("preview-status").textContent = preview.changed
      ? "以下是按当前选择合并后的配置，其他设置保留。"
      : "当前配置无需修改。";
    $("preview-status").textContent += " " + preview.sessions;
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
$("restart").addEventListener("click", () =>
  perform(async () => {
    if (!verified) throw new Error("请先验证 API Key");
    message(await invoke("restart_codex"), "success");
  }, "正在等待 Codex 正常退出…"),
);
perform(load, "正在读取配置…");
