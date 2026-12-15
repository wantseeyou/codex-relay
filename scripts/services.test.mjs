import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { setImmediate } from "node:timers/promises";
import test from "node:test";
import vm from "node:vm";

const html = await readFile(new URL("../ui/index.html", import.meta.url), "utf8");
const script = await readFile(new URL("../ui/app.js", import.meta.url), "utf8");
const updaterScript = await readFile(new URL("../ui/updater.js", import.meta.url), "utf8");
const services = [
  { name: "帕提亚", url: "http://192.168.6.97:8881/v1" },
  { name: "西柚", url: "http://172.18.88.3:8080/v1" },
  { name: "西柚深圳", url: "http://172.18.86.94:8080/v1" },
];

// 提供验证入口需要的 DOM 行为，事件仍由真实页面脚本注册和处理。
class Element {
  // 保存控件值和事件，避免测试依赖外部浏览器或网络。
  constructor(id = "") {
    Object.assign(this, { id, value: "", textContent: "", hidden: false, disabled: false,
      type: "password", dataset: {}, children: [], listeners: {} });
  }
  // 注册页面实际使用的事件处理器。
  addEventListener(name, listener) { this.listeners[name] = listener; }
  // 保留可访问性属性以便使用相同的生产渲染路径。
  setAttribute(name, value) { this[name] = value; }
  // 用生产脚本生成的选项替换当前控件内容。
  replaceChildren(...children) { this.children = children; }
  // 向列表追加模型或选项。
  append(...children) { this.children.push(...children); }
  // 记录预览弹层打开状态，验证提交参数后正常显示结果。
  showModal() { this.open = true; }
  // 接受操作弹层的焦点管理，让应用按钮走完整的生产事件路径。
  focus() {}
  // 区分配置页内外控件，验证未授权配置不能操作。
  contains(element) { return this.id === "home-screen" && homeIds.has(element.id); }
  // 触发真实事件并等待异步 IPC 与界面更新结束。
  async fire(name) {
    this.listeners[name]?.({ preventDefault() {} });
    await setImmediate();
  }
}
const homeIds = new Set([...html.split('id="home-screen"')[1].split("</section>")[0]
  .matchAll(/id="([^"]+)"/g)].map((match) => match[1]));

// 启动完整页面脚本，仅替换本机 IPC，返回控件和调用记录。
async function start({ baseUrl = services[0].url, apiKey = "", list = services, failure = false, update = null, updateError = null, installError = null, holdCheck = false, holdInstall = false, models = [], defaultReasoning = null, advanced = { maxThreads: null } } = {}) {
  const elements = new Map([...html.matchAll(/id="([^"]+)"/g)]
    .map((match) => [match[1], new Element(match[1])]));
  const calls = [];
  let releaseCheck, releaseInstall, updateChannel;
  const checkGate = new Promise((resolve) => { releaseCheck = resolve; });
  const installGate = new Promise((resolve) => { releaseInstall = resolve; });
  const settings = { baseUrl, apiKey, models, defaultModel: models.find((model) => model.selected)?.id || "", defaultReasoning, advanced };
  const view = { settings, services: list, servicesPath: "/isolated/services.json", current: "unconfigured" };
  const context = vm.createContext({
    document: { getElementById: (id) => elements.get(id),
      querySelectorAll: () => [...elements.values()], createElement: () => new Element() },
    Option: class extends Element {
      // 与浏览器选项一致保存名称和地址供生产脚本选择。
      constructor(text, value) { super(); this.textContent = text; this.value = value; }
    },
    window: { __TAURI__: { core: {
      Channel: class {
        // 保留真实进度回调接口，让测试控制阶段和时序。
        onmessage = null;
      }, invoke: async (command, args) => {
      calls.push({ command, args: structuredClone(Object.fromEntries(Object.entries(args).filter(([key]) => key !== "onProgress"))) });
      if (command === "check_update") {
        if (holdCheck) await checkGate;
        if (updateError) throw updateError;
        return structuredClone(update);
      }
      if (command === "install_update") {
        updateChannel = args.onProgress;
        if (holdInstall) await installGate;
        if (installError) throw installError;
        return;
      }
      if (command === "get_state") return structuredClone(view);
      if (command === "preview_config") return { configPath: "/isolated/config.toml", content: "", changed: true };
      if (command === "apply_config") {
        settings.advanced = structuredClone(args.advanced);
        settings.defaultReasoning = args.defaultReasoning;
        settings.defaultModel = args.defaultModel;
        return { view: { ...structuredClone(view), current: args.profile }, message: "配置已应用" };
      }
      if (command === "verify_key") {
        if (failure) throw "Key 验证失败（HTTP 401）";
        return { settings: { ...structuredClone(settings), baseUrl: args.baseUrl, apiKey: args.apiKey } };
      }
    } } } },
  });
  vm.runInContext(script, context);
  vm.runInContext(updaterScript, context);
  await setImmediate();
  return { elements, calls, context, releaseCheck, releaseInstall, progress: (value) => updateChannel.onmessage(value) };
}

test("首次入口显示配置中的名称和地址", async () => {
  const { elements } = await start();
  assert.deepEqual(elements.get("service").children.map((option) => option.textContent), ["帕提亚", "西柚", "西柚深圳"]);
  assert.equal(elements.get("service").value, services[0].url);
  assert.match(elements.get("service-address").textContent, /192\.168\.6\.97:8881/);
  assert.equal(elements.get("home-screen").hidden, true);
});

test("重开后向保存的服务自动复验而非默认服务", async () => {
  const { calls, elements } = await start({ baseUrl: services[1].url, apiKey: "xiyou-key" });
  assert.deepEqual(calls.find((call) => call.command === "verify_key").args,
    { baseUrl: services[1].url, apiKey: "xiyou-key" });
  assert.equal(elements.get("service").value, services[1].url);
  assert.equal(elements.get("home-screen").hidden, false);
  assert.match(elements.get("verified-service").textContent, /西柚/);
});

test("换服务清除原 Key 并锁定，重新输入后才向新地址验证", async () => {
  const { elements, calls } = await start({ apiKey: "pty-key" });
  await elements.get("change-key").fire("click");
  elements.get("service").value = services[1].url;
  await elements.get("service").fire("change");
  assert.equal(elements.get("api-key").value, "");
  assert.equal(elements.get("home-screen").hidden, true);
  assert.match(elements.get("service-address").textContent, /172\.18\.88\.3:8080/);
  assert.equal(calls.filter((call) => call.command === "verify_key").length, 1);
  elements.get("api-key").value = "xiyou-key";
  await elements.get("key-form").fire("submit");
  assert.deepEqual(calls.filter((call) => call.command === "verify_key").at(-1).args,
    { baseUrl: services[1].url, apiKey: "xiyou-key" });
  assert.equal(elements.get("home-screen").hidden, false);
});

test("验证失败保留选择并禁止进入配置页", async () => {
  const { elements } = await start({ baseUrl: services[1].url, apiKey: "wrong", failure: true });
  assert.equal(elements.get("service").value, services[1].url);
  assert.equal(elements.get("key-screen").hidden, false);
  assert.equal(elements.get("apply").disabled, true);
  assert.match(elements.get("feedback").textContent, /401/);
});

test("清单外旧地址保留为明确的已保存服务，不把旧 Key 发往新服务", async () => {
  const url = "https://legacy.test/v1";
  const { calls, elements } = await start({ baseUrl: url, apiKey: "old-key" });
  assert.equal(elements.get("service").value, url);
  assert.match(elements.get("service").children.at(-1).textContent, /已保存/);
  assert.equal(calls.find((call) => call.command === "verify_key").args.baseUrl, url);
});

test("没有 Key 也自动检查更新，当前版本不显示安装入口", async () => {
  const { elements, calls } = await start();
  assert.equal(calls.filter((call) => call.command === "check_update").length, 1);
  assert.equal(calls.some((call) => call.command === "verify_key"), false);
  assert.equal(elements.get("update-status").textContent, "已是最新版本");
  assert.equal(elements.get("install-update").hidden, true);
});

test("发现新版本仅提示，不自动安装；安装点击重复时仅调用一次", async () => {
  const { elements, calls, releaseInstall } = await start({ update: { version: "1.0.8" }, holdInstall: true });
  assert.match(elements.get("update-status").textContent, /1\.0\.8/);
  assert.equal(elements.get("install-update").hidden, false);
  assert.equal(calls.some((call) => call.command === "install_update"), false);
  await elements.get("install-update").fire("click");
  await elements.get("install-update").fire("click");
  assert.equal(calls.filter((call) => call.command === "install_update").length, 1);
  assert.equal(elements.get("api-key").disabled, true);
  releaseInstall(); await setImmediate();
  assert.equal(elements.get("install-update").disabled, true);
  assert.equal(calls.some((call) => ["restart_codex", "migrate_sessions", "apply_config"].includes(call.command)), false);
});

test("检查失败不影响 Key 和配置操作，手动检查可重试", async () => {
  const { elements, calls } = await start({ updateError: "GitHub 不可达" });
  assert.match(elements.get("update-status").textContent, /GitHub 不可达/);
  assert.equal(elements.get("api-key").disabled, false);
  await elements.get("check-update").fire("click");
  assert.equal(calls.filter((call) => call.command === "check_update").length, 2);
  assert.equal(elements.get("install-update").hidden, true);
});

test("慢检查不阻塞配置加载，重复检查不并发请求", async () => {
  const { elements, calls, releaseCheck } = await start({ holdCheck: true });
  assert.equal(elements.get("api-key").disabled, false);
  assert.equal(elements.get("check-update").disabled, true);
  await elements.get("check-update").fire("click");
  assert.equal(calls.filter((call) => call.command === "check_update").length, 1);
  releaseCheck(); await setImmediate();
  assert.equal(elements.get("check-update").disabled, false);
});

test("下载、校验和安装进度分别显示，签名或安装失败后恢复重试", async () => {
  const { elements, progress, releaseInstall } = await start({
    update: { version: "1.0.8" }, installError: "签名校验失败", holdInstall: true,
  });
  await elements.get("install-update").fire("click");
  progress({ stage: "downloading", downloaded: 50, total: 100 });
  assert.match(elements.get("update-status").textContent, /50%/);
  progress({ stage: "downloading", downloaded: 1048576, total: null });
  assert.match(elements.get("update-status").textContent, /1\.0 MB/);
  progress({ stage: "verifying" });
  assert.match(elements.get("update-status").textContent, /校验/);
  progress({ stage: "installing" });
  assert.match(elements.get("update-status").textContent, /即将重启/);
  releaseInstall(); await setImmediate();
  assert.equal(elements.get("update-status").textContent, "签名校验失败");
  assert.equal(elements.get("install-update").disabled, false);
  assert.equal(elements.get("api-key").disabled, false);
});

test("切换西柚深圳时清除旧 Key，新 Key 仅发往深圳地址", async () => {
  const { elements, calls } = await start({ apiKey: "old-test-key" });
  await elements.get("change-key").fire("click");
  elements.get("service").value = services[2].url;
  await elements.get("service").fire("change");
  assert.equal(elements.get("api-key").value, "");
  assert.equal(elements.get("home-screen").hidden, true);
  assert.match(elements.get("service-address").textContent, /172\.18\.86\.94:8080\/v1/);
  assert.equal(calls.filter((call) => call.command === "verify_key").length, 1);
  elements.get("api-key").value = "shenzhen-test-key";
  await elements.get("key-form").fire("submit");
  assert.deepEqual(calls.filter((call) => call.command === "verify_key").at(-1).args,
    { baseUrl: "http://172.18.86.94:8080/v1", apiKey: "shenzhen-test-key" });
});


// 构造后端验证返回的模型状态，前端测试只验证真实控件和提交参数。
function imageModel(id, enabled, override = null) {
  return { id, selected: true, imageInput: enabled, imageInputOverride: override,
    imageCapabilityKnown: true, reasoningLevels: [] };
}

test("图片开关独立于模型选择，GPT 可取消、其他模型可开启并提交覆盖值", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [
    imageModel("gpt-future", true), imageModel("other-text", false),
  ] });
  const rows = elements.get("model-list").children;
  const gptImage = rows[0].children[1].children[0];
  const otherImage = rows[1].children[1].children[0];
  assert.equal(gptImage.checked, true);
  assert.equal(otherImage.checked, false);
  assert.equal(gptImage["aria-label"], "gpt-future 支持图片");
  gptImage.checked = false; await gptImage.fire("change");
  otherImage.checked = true; await otherImage.fire("change");
  assert.equal(rows[0].children[0].children[0].checked, true);
  assert.equal(rows[1].children[0].children[0].checked, true);
  await elements.get("preview").fire("click");
  const args = calls.find((call) => call.command === "preview_config").args;
  assert.deepEqual(args.modelIds, ["gpt-future", "other-text"]);
  assert.deepEqual(args.imageOverrides, { "gpt-future": false, "other-text": true });
  assert.equal(elements.get("preview-dialog").open, true);
});

test("打开页面不把默认值变成手动覆盖，已有手动选择在重新渲染后仍提交", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [
    imageModel("gpt-default", true), imageModel("gpt-disabled", false, false),
    imageModel("other-image", true, true),
  ] });
  assert.equal(elements.get("model-list").children[1].children[1].children[0].checked, false);
  await elements.get("preview").fire("click");
  assert.deepEqual(calls.find((call) => call.command === "preview_config").args.imageOverrides,
    { "gpt-disabled": false, "other-image": true });
});


test("保留登录态在高级选项的远程压缩下方，旧设置和新页面均默认不勾选", async () => {
  const advancedHtml = html.split('id="advanced-options"')[1].split("</details>")[0];
  assert.ok(advancedHtml.indexOf('id="remote-compaction"') < advancedHtml.indexOf('id="preserve-login"'));
  assert.doesNotMatch(advancedHtml.match(/<input[^>]*id="preserve-login"[^>]*>/)[0], /\bchecked\b/);
  assert.match(advancedHtml, /默认关闭/);
  const { elements, calls } = await start({ apiKey: "test-key", models: [imageModel("gpt-future", true)] });
  assert.equal(elements.get("preserve-login").checked, false);
  assert.equal(elements.get("advanced-options").open, undefined);
  await elements.get("preview").fire("click");
  assert.notEqual(calls.find((call) => call.command === "preview_config").args.advanced.preserveLogin, true);
});

test("保留登录态与远程压缩独立，开启和取消都通过真实预览与应用事件提交", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [imageModel("gpt-future", true)],
    advanced: { maxThreads: null, remoteCompaction: false, preserveLogin: false } });
  elements.get("preserve-login").checked = true;
  await elements.get("preserve-login").fire("change");
  await elements.get("preview").fire("click");
  let advanced = calls.find((call) => call.command === "preview_config").args.advanced;
  assert.equal(advanced.preserveLogin, true);
  assert.equal(advanced.remoteCompaction, false);
  await elements.get("apply").fire("click");
  assert.equal(calls.find((call) => call.command === "apply_config").args.advanced.preserveLogin, true);
  assert.equal(elements.get("preserve-login").checked, true);
  assert.equal(elements.get("operation-message").textContent, "配置已应用");
  elements.get("remote-compaction").checked = true;
  await elements.get("remote-compaction").fire("change");
  elements.get("preserve-login").checked = false;
  await elements.get("preserve-login").fire("change");
  await elements.get("apply").fire("click");
  advanced = calls.filter((call) => call.command === "apply_config").at(-1).args.advanced;
  assert.equal(advanced.preserveLogin, false);
  assert.equal(advanced.remoteCompaction, true);
});

test("保留登录态恢复已保存选择，模型重绘和同服务复验不重置；官方模式隐藏公司开关", async () => {
  const { elements } = await start({ apiKey: "test-key", models: [imageModel("gpt-future", true)],
    advanced: { maxThreads: null, preserveLogin: true } });
  assert.equal(elements.get("preserve-login").checked, true);
  await elements.get("default-model").fire("change");
  assert.equal(elements.get("preserve-login").checked, true);
  await elements.get("change-key").fire("click");
  await elements.get("key-form").fire("submit");
  assert.equal(elements.get("preserve-login").checked, true);
  elements.get("profile").value = "official";
  await elements.get("profile").fire("change");
  assert.equal(elements.get("company-settings").hidden, true);
});


test("持续模式可选并通过预览、应用、复验保存，无需保留登录态", async () => {
  const model = { ...imageModel("gpt-6.3-astra", true),
    reasoningLevels: ["low", "medium", "high", "xhigh", "max", "ultra", "persistent"], defaultReasoningLevel: "low" };
  const { elements, calls } = await start({ apiKey: "test-key", models: [model],
    advanced: { maxThreads: null, preserveLogin: false } });
  const reasoning = elements.get("default-reasoning");
  assert.equal(reasoning.value, "");
  assert.match(reasoning.children[0].textContent, /low/);
  assert.equal(reasoning.children.at(-1).textContent, "持续模式（persistent）");
  reasoning.value = "persistent";
  await reasoning.fire("change");
  const subagentReasoning = elements.get("subagent-reasoning");
  subagentReasoning.value = "persistent";
  await subagentReasoning.fire("change");
  await elements.get("preview").fire("click");
  await elements.get("apply").fire("click");
  for (const command of ["preview_config", "apply_config"]) {
    const args = calls.find((call) => call.command === command).args;
    assert.equal(args.defaultReasoning, "persistent");
    assert.equal(args.advanced.subagentReasoning, "persistent");
    assert.equal(args.advanced.preserveLogin, false);
  }
  await elements.get("change-key").fire("click");
  await elements.get("key-form").fire("submit");
  assert.equal(reasoning.value, "persistent");
  assert.equal(elements.get("preserve-login").checked, false);
});

test("重开恢复持续模式，切换到不支持的模型后清除选择", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", defaultReasoning: "persistent", models: [
    { ...imageModel("gpt-6.3-astra", true), reasoningLevels: ["low", "persistent"] },
    { ...imageModel("other-model", false), reasoningLevels: ["high"] },
  ] });
  assert.equal(elements.get("default-reasoning").value, "persistent");
  elements.get("default-model").value = "other-model";
  await elements.get("default-model").fire("change");
  assert.equal(elements.get("default-reasoning").value, "");
  assert.equal(elements.get("default-reasoning").children.some((option) => option.value === "persistent"), false);
  await elements.get("preview").fire("click");
  assert.equal(calls.find((call) => call.command === "preview_config").args.defaultReasoning, null);
});
