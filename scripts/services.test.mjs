import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { setImmediate } from "node:timers/promises";
import test from "node:test";
import vm from "node:vm";

const html = await readFile(new URL("../ui/index.html", import.meta.url), "utf8");
const script = await readFile(new URL("../ui/app.js", import.meta.url), "utf8");
const historyScript = await readFile(new URL("../ui/history.js", import.meta.url), "utf8");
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
  // 按 DOM 语义移动共享的更新栏、状态信息和模型控件，不复制旧节点。
  append(...children) {
    for (const child of children) {
      if (child.parentElement) {
        const parent = child.parentElement;
        parent.children = parent.children.filter((item) => item !== child);
      }
      child.parentElement = this;
      this.children.push(child);
    }
  }
  // 在加速选项前放置速度图标。
  prepend(...children) { this.children.unshift(...children); }
  // 记录预览弹层打开状态，验证提交参数后正常显示结果。
  showModal() { this.open = true; }
  // 返回配置时同步触发阅读器的清理逻辑。
  close() { this.open = false; this.listeners.close?.(); }
  // 记录查找时实际定位到的高亮项。
  scrollIntoView() { this.scrolled = true; }
  // 接受操作弹层的焦点管理，让应用按钮走完整的生产事件路径。
  focus() {}
  // 区分配置页内外控件，验证未授权配置不能操作。
  contains(element) {
    return (this.id === "home-screen" && homeIds.has(element.id)) ||
      (this.id === "history-dialog" && historyIds.has(element.id));
  }
  // 触发真实事件并等待异步 IPC 与界面更新结束。
  async fire(name) {
    this.listeners[name]?.({ preventDefault() {} });
    await setImmediate();
  }
}
const homeIds = new Set([...html.split('id="home-screen"')[1].split("</section>")[0]
  .matchAll(/id="([^"]+)"/g)].map((match) => match[1]));
const historyIds = new Set([...html.split('id="history-dialog"')[1].split("</dialog>")[0]
  .matchAll(/id="([^"]+)"/g)].map((match) => match[1]));

// 启动完整页面脚本，隔离本机 IPC 和时钟，不连接发布服务。
async function start({ baseUrl = services[0].url, apiKey = "", list = services, failure = false, persisted = true, update = null, updateError = null, installError = null, holdCheck = false, holdInstall = false, models = [], defaultReasoning = null, advanced = { maxThreads: null }, current = "unconfigured", proxyError = null, saveError = null, account = "示例账号", history, verifyGate, stateError } = {}) {
  const elements = new Map([...html.matchAll(/id="([^"]+)"/g)]
    .map((match) => [match[1], new Element(match[1])]));
  elements.get("app-version").textContent = html.match(/<small id="app-version">([^<]+)<\/small>/)[1];
  const calls = [];
  const events = new Element();
  const timers = new Set();
  // 只推进下一次更新任务，同时检查手动或联网触发没有遗留重复定时器。
  async function tick(delay) {
    assert.equal(timers.size, 1);
    const [timer] = timers;
    assert.equal(timer.ms, delay);
    timers.delete(timer);
    timer.callback();
    await setImmediate();
  }
  let releaseCheck, releaseInstall, updateChannel;
  const checkGate = new Promise((resolve) => { releaseCheck = resolve; });
  const installGate = new Promise((resolve) => { releaseInstall = resolve; });
  const settings = { baseUrl, apiKey, models, defaultModel: models.find((model) => model.selected)?.id || "", defaultReasoning, advanced };
  const view = { settings, services: list, servicesPath: "/isolated/services.json", current };
  let proxy = { HTTP_PROXY: "http://127.0.0.1:7890", HTTPS_PROXY: "", ALL_PROXY: "", NO_PROXY: "localhost,::1" };
  const context = vm.createContext({
    document: { getElementById: (id) => elements.get(id),
      querySelector: (selector) => selector === "dialog[open]" &&
        [...elements.values()].find((el) => el.id.endsWith("-dialog") && el.open),
      querySelectorAll: () => [...elements.values()], createElement: (tag) => Object.assign(new Element(), { tagName: tag.toUpperCase() }),
      createElementNS: () => new Element(), createTextNode: (text) => ({ textContent: text }) },
    Option: class extends Element {
      // 与浏览器选项一致保存名称和地址供生产脚本选择。
      constructor(text, value) { super(); this.textContent = text; this.value = value; }
    },
    window: { addEventListener: events.addEventListener.bind(events),
      // 同一回调的多次调度需要独立句柄，否则测试无法发现重复定时器。
      setTimeout(callback, ms) {
        const timer = { callback, ms };
        timers.add(timer);
        return timer;
      },
      // 仅撤销指定的任务，模拟真实窗口计时器。
      clearTimeout(timer) { timers.delete(timer); },
      __TAURI__: { core: {
      Channel: class {
        // 保留真实进度回调接口，让测试控制阶段和时序。
        onmessage = null;
      }, invoke: async (command, args) => {
      calls.push({ command, args: structuredClone(Object.fromEntries(Object.entries(args).filter(([key]) => key !== "onProgress"))) });
      if (command === "check_update") {
        updateChannel = args.onProgress;
        if (holdCheck) await checkGate;
        if (updateError) throw updateError;
        return structuredClone(typeof update === "function" ? update() : update);
      }
      if (command === "install_update") {
        if (holdInstall) await installGate;
        if (installError) throw installError;
        return;
      }
      if (command === "get_state") {
        if (stateError) throw stateError;
        return structuredClone(view);
      }
      if (command === "list_history" || command === "read_history") return history(command, args);
      if (command === "read_proxy") {
        if (proxyError) throw proxyError;
        return structuredClone(proxy);
      }
      if (command === "save_proxy") {
        if (saveError) throw saveError;
        proxy = structuredClone(args.proxy);
        return structuredClone(proxy);
      }
      if (command === "read_account") {
        if (!account) throw "未找到本机 auth.json";
        return account;
      }
      if (command === "import_auth") {
        if (account) return "已取消导入，登录文件未修改";
        account = "demo@example.invalid";
        return "已导入";
      }
      if (command === "export_auth") return "已备份";
      if (command === "preview_config") return { configPath: "/isolated/config.toml", content: "", changed: true };
      if (command === "apply_config") {
        if (args.profile === "company")
          for (const model of settings.models) model.selected = args.modelIds.includes(model.id);
        settings.advanced = structuredClone(args.advanced);
        settings.advanced.maxThreads ??= 3;
        settings.defaultReasoning = args.defaultReasoning;
        settings.defaultModel = args.defaultModel;
        return { view: { ...structuredClone(view), current: args.profile }, message: "配置已应用" };
      }
      if (command === "verify_key") {
        if (verifyGate) await verifyGate;
        if (failure) throw "Key 验证失败（HTTP 401）";
        return { persisted, settings: { ...structuredClone(settings), baseUrl: args.baseUrl, apiKey: args.apiKey } };
      }
      if (command === "migrate_sessions") return "已处理会话";
    } } } },
  });
  vm.runInContext(script, context);
  vm.runInContext(historyScript, context);
  vm.runInContext(updaterScript, context);
  await setImmediate();
  return { elements, calls, context, events, tick, releaseCheck, releaseInstall,
    progress: (value) => updateChannel.onmessage(value) };
}

test("首次入口显示配置中的名称和地址", async () => {
  const { elements } = await start();
  assert.deepEqual(elements.get("service").children.map((option) => option.textContent), ["帕提亚", "西柚", "西柚深圳"]);
  assert.equal(elements.get("service").value, services[0].url);
  assert.match(elements.get("service-address").textContent, /192\.168\.6\.97:8881/);
  assert.equal(elements.get("home-screen").hidden, true);
});

test("官方账号只在已应用官方配置后允许导入，页面不传递文件路径或登录内容", async () => {
  const { calls, elements } = await start({ apiKey: "test-key", current: "company" });
  assert.equal(calls.some(({ command }) => command === "read_proxy"), false);
  await elements.get("profile-official").fire("click");
  assert.equal(elements.get("official-settings").hidden, false);
  assert.equal(elements.get("advanced-nav").disabled, true);
  assert.equal(elements.get("import-auth").disabled, true);
  await elements.get("import-auth").fire("click");
  assert.equal(calls.some(({ command }) => command === "import_auth"), false);
  await elements.get("apply").fire("click");
  assert.equal(elements.get("import-auth").disabled, false);
  await elements.get("import-auth").fire("click");
  assert.deepEqual(calls.at(-2), { command: "import_auth", args: {} });
  assert.equal(calls.at(-1).command, "read_account");
  assert.equal(elements.get("account-name").textContent, "示例账号");
  assert.match(elements.get("feedback").textContent, /已取消/);
  await elements.get("profile-company").fire("click");
  assert.equal(elements.get("official-settings").hidden, true);
  assert.equal(elements.get("import-auth").disabled, true);
});

test("无登录时不能备份，导入后同步显示名称；导出只调本地对话框，不传路径、凭据或代理", async () => {
  const { calls, elements } = await start({ apiKey: "test-key", current: "official", account: null });
  const button = elements.get("export-auth");
  assert.equal(button.disabled, true);
  assert.match(elements.get("account-name").textContent, /未找到/);
  await button.fire("click");
  assert.equal(calls.some(({ command }) => command === "export_auth"), false);
  await elements.get("import-auth").fire("click");
  assert.equal(elements.get("account-name").textContent, "demo@example.invalid");
  assert.equal(button.disabled, false);
  await button.fire("click");
  assert.deepEqual(calls.at(-2), { command: "export_auth", args: {} });
  assert.equal(elements.get("feedback").textContent, "已备份");
  await elements.get("change-key").fire("click");
  assert.equal(button.disabled, true);
});

test("本地代理保留未保存输入，预览与应用配置不夹带代理；单独保存后可重读", async () => {
  const { calls, elements } = await start({ apiKey: "test-key", current: "official" });
  const field = elements.get("HTTP_PROXY");
  const form = elements.get("proxy-form");
  assert.equal(field.value, "http://127.0.0.1:7890");
  assert.equal(elements.get("save-proxy").disabled, true);
  field.value = "http://localhost:7891";
  await form.fire("input");
  assert.equal(elements.get("save-proxy").disabled, false);
  await elements.get("profile-company").fire("click");
  await elements.get("profile-official").fire("click");
  assert.equal(field.value, "http://localhost:7891");
  await elements.get("preview").fire("click");
  await elements.get("apply").fire("click");
  assert.equal(calls.some(({ command }) => command === "save_proxy"), false);
  assert.equal(JSON.stringify(calls).includes("http://localhost:7891"), false);
  await form.fire("submit");
  const save = calls.find(({ command }) => command === "save_proxy");
  assert.equal(save.args.expected.HTTP_PROXY, "http://127.0.0.1:7890");
  assert.equal(save.args.proxy.HTTP_PROXY, "http://localhost:7891");
  assert.equal(save.args.proxy.NO_PROXY, "localhost,::1");
  assert.equal(elements.get("save-proxy").disabled, true);
  field.value = "";
  await form.fire("input");
  await elements.get("reload-proxy").fire("click");
  assert.equal(field.value, "http://localhost:7891");
  assert.equal(elements.get("proxy-dirty").hidden, true);
});

test("登录验证失败不读取代理；读取错误锁住保存，写入冲突保留草稿", async () => {
  const opts = { apiKey: "test-key", current: "official" };
  const locked = await start({ ...opts, failure: true });
  assert.equal(locked.calls.some(({ command }) => ["read_proxy", "read_account"].includes(command)), false);
  assert.equal(locked.elements.get("import-auth").disabled, true);
  const failed = await start({ ...opts, proxyError: "代理读取失败" });
  assert.equal(failed.elements.get("proxy-error").textContent, "代理读取失败");
  assert.equal(failed.elements.get("HTTP_PROXY").disabled, true);
  assert.equal(failed.elements.get("import-auth").disabled, false);
  const { elements } = await start({ ...opts, saveError: "代理已被其他程序修改" });
  elements.get("ALL_PROXY").value = "socks5://127.0.0.1:7891";
  await elements.get("proxy-form").fire("input");
  await elements.get("proxy-form").fire("submit");
  assert.match(elements.get("feedback").textContent, /其他程序修改/);
  assert.equal(elements.get("ALL_PROXY").value, "socks5://127.0.0.1:7891");
  assert.equal(elements.get("save-proxy").disabled, false);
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

test("没有 Key 也自动检查，已是最新时不安装，保持打开会再次检查", async () => {
  let release = null;
  const { elements, calls, tick } = await start({ update: () => release });
  assert.equal(calls.filter((call) => call.command === "check_update").length, 1);
  assert.equal(calls.some((call) => call.command === "verify_key"), false);
  assert.equal(elements.get("update-status").textContent, "已是最新版本");
  assert.equal(calls.some((call) => call.command === "install_update"), false);
  release = { version: "2.0.0" };
  await tick(30 * 60 * 1000);
  assert.deepEqual(calls.slice(-2).map((call) => call.command), ["check_update", "install_update"]);
});

test("启动发现新版自动安装一次，安装期间重复检查或恢复联网不会影响 Codex", async () => {
  const { elements, calls, events, releaseCheck, releaseInstall } = await start({
    update: { version: "2.0.0" }, holdCheck: true, holdInstall: true,
  });
  releaseCheck(); await setImmediate();
  assert.match(elements.get("update-status").textContent, /2\.0\.0.*即将重启/);
  await elements.get("check-update").fire("click");
  await events.fire("online");
  assert.equal(calls.filter((call) => call.command === "check_update").length, 1);
  assert.equal(calls.filter((call) => call.command === "install_update").length, 1);
  assert.deepEqual(calls.find((call) => call.command === "install_update").args, {});
  assert.equal(elements.get("api-key").disabled, true);
  assert.equal(elements.get("open-history").disabled, true);
  releaseInstall(); await setImmediate();
  assert.equal(elements.get("check-update").disabled, true);
  assert.equal(calls.some((call) => ["restart_codex", "migrate_sessions", "apply_config"].includes(call.command)), false);
});

test("检查失败不影响 Key 和配置操作，手动检查可重试", async () => {
  const { elements, calls } = await start({ updateError: "GitHub 不可达" });
  assert.match(elements.get("update-status").textContent, /GitHub 不可达/);
  assert.equal(elements.get("api-key").disabled, false);
  await elements.get("check-update").fire("click");
  assert.equal(calls.filter((call) => call.command === "check_update").length, 2);
  assert.equal(calls.some((call) => call.command === "install_update"), false);
});

test("慢检查不阻塞配置加载，重复检查不并发请求", async () => {
  const { elements, calls, events, releaseCheck } = await start({ holdCheck: true });
  assert.equal(elements.get("api-key").disabled, false);
  assert.equal(elements.get("check-update").disabled, true);
  await elements.get("check-update").fire("click");
  await events.fire("online");
  assert.equal(calls.filter((call) => call.command === "check_update").length, 1);
  releaseCheck(); await setImmediate();
  assert.equal(elements.get("check-update").disabled, false);
});

test("下载和校验不锁配置，验签失败不安装，延迟进度不会覆盖错误", async () => {
  const { elements, calls, progress, releaseCheck, tick } = await start({
    updateError: "签名校验失败", holdCheck: true,
  });
  progress({ stage: "downloading", downloaded: 50, total: 100 });
  assert.match(elements.get("update-status").textContent, /50%/);
  assert.equal(elements.get("api-key").disabled, false);
  progress({ stage: "downloading", downloaded: 1048576, total: null });
  assert.match(elements.get("update-status").textContent, /1\.0 MB/);
  progress({ stage: "verifying" });
  assert.match(elements.get("update-status").textContent, /校验/);
  releaseCheck(); await setImmediate();
  progress({ stage: "downloading", downloaded: 70, total: 100 });
  assert.match(elements.get("update-status").textContent, /签名校验失败.*自动重试/);
  assert.equal(elements.get("check-update").disabled, false);
  assert.equal(elements.get("api-key").disabled, false);
  await tick(5 * 60 * 1000);
  assert.equal(calls.filter((call) => call.command === "check_update").length, 2);
  assert.equal(calls.some((call) => call.command === "install_update"), false);
});

test("断网后恢复联网立即重新检查并安装，安装失败解锁窗口并定时重试", async () => {
  let online = false;
  const { elements, calls, events, tick } = await start({
    update: () => {
      if (!online) throw "离线";
      return { version: "2.0.0" };
    }, installError: "安装失败",
  });
  assert.match(elements.get("update-status").textContent, /离线/);
  online = true;
  await events.fire("online");
  assert.match(elements.get("update-status").textContent, /安装失败/);
  for (const id of ["check-update", "api-key", "open-history"])
    assert.equal(elements.get(id).disabled, false);
  await tick(5 * 60 * 1000);
  assert.equal(calls.filter((c) => c.command === "install_update").length, 2);
});

test("下载完成遇到启动复验时等待，复验失败也可继续安装，无需 Key", async () => {
  let finish;
  const verifyGate = new Promise((resolve) => { finish = resolve; });
  const { calls, tick } = await start({
    apiKey: "old-key", verifyGate, failure: true, update: { version: "2.0.0" },
  });
  await tick(2000);
  assert.equal(calls.some((c) => c.command === "install_update"), false);
  finish(); await setImmediate();
  await tick(2000);
  assert.equal(calls.at(-1).command, "install_update");
});

test("更新等未应用的高级选项保存和操作弹层关闭后再安装，不重复下载", async () => {
  const { elements, calls, tick, events, releaseCheck } = await start({
    apiKey: "test-key", models: [imageModel("other", false)],
    update: { version: "2.0.0" }, holdCheck: true,
  });
  const ws = elements.get("supports-websockets");
  ws.checked = false; await ws.fire("change");
  releaseCheck(); await setImmediate();
  await events.fire("online");
  await tick(2000);
  assert.match(elements.get("update-status").textContent, /已就绪/);
  assert.equal(elements.get("apply").disabled, false);
  await elements.get("apply").fire("click");
  await tick(2000);
  assert.equal(calls.at(-1).command, "apply_config");
  await elements.get("close-operation").fire("click");
  await tick(2000);
  assert.equal(calls.at(-1).command, "install_update");
  assert.equal(calls.filter((c) => c.command === "check_update").length, 1);
});

test("更新不会丢弃输入中的 Key 和代理，取消修改后无需确认即安装", async () => {
  for (const [opts, id] of [[{}, "api-key"], [{ apiKey: "test-key", current: "official" }, "HTTP_PROXY"]]) {
    const { elements, calls, tick, releaseCheck } = await start({
      ...opts, update: { version: "2.0.0" }, holdCheck: true,
    });
    const field = elements.get(id);
    const original = field.value;
    field.value = "draft";
    releaseCheck(); await setImmediate();
    await tick(2000);
    assert.equal(calls.some((c) => c.command === "install_update"), false);
    field.value = original;
    await tick(2000);
    assert.equal(calls.at(-1).command, "install_update");
  }
});

test("应用官方配置不算保存公司模型勾选，撤销勾选变更后再安装", async () => {
  const { elements, calls, tick, releaseCheck } = await start({
    apiKey: "test-key", models: [imageModel("one", false), imageModel("two", false)],
    update: { version: "2.0.0" }, holdCheck: true,
  });
  const check = elements.get("model-list").children[1].children[0].children[0];
  check.checked = false; await check.fire("change");
  await elements.get("profile-official").fire("click");
  await elements.get("apply").fire("click");
  await elements.get("close-operation").fire("click");
  releaseCheck(); await setImmediate();
  assert.match(elements.get("update-status").textContent, /保存或撤销/);
  assert.equal(calls.some((c) => c.command === "install_update"), false);
  await elements.get("profile-company").fire("click");
  check.checked = true; await check.fire("change");
  await tick(2000);
  assert.equal(calls.some((c) => c.command === "install_update"), false);
  await elements.get("profile-official").fire("click");
  await tick(2000);
  assert.equal(calls.at(-1).command, "install_update");
});

test("应用官方配置后采用后端恢复的默认并发值，不把归一化误判为未保存", async () => {
  const { elements, calls, tick, releaseCheck } = await start({
    apiKey: "test-key", advanced: { maxThreads: 6 }, models: [imageModel("one", false)],
    update: { version: "2.0.0" }, holdCheck: true,
  });
  const limit = elements.get("max-threads");
  limit.value = ""; await limit.fire("input");
  await elements.get("profile-official").fire("click");
  releaseCheck(); await setImmediate();
  await elements.get("apply").fire("click");
  await elements.get("close-operation").fire("click");
  assert.equal(Number(limit.value), 3);
  await tick(2000);
  assert.equal(calls.at(-1).command, "install_update");
});

test("待恢复事务下新验证的连接只在内存里，处理会话完成后才自动安装", async () => {
  const { elements, calls, tick, releaseCheck } = await start({
    persisted: false, update: { version: "2.0.0" }, holdCheck: true, current: "company",
  });
  elements.get("service").value = services[1].url;
  await elements.get("service").fire("change");
  elements.get("api-key").value = "new-key";
  await elements.get("key-form").fire("submit");
  releaseCheck(); await setImmediate();
  assert.match(elements.get("update-status").textContent, /恢复/);
  assert.equal(calls.some((c) => ["install_update", "migrate_sessions"].includes(c.command)), false);
  await elements.get("sessions").fire("click");
  await elements.get("start-sessions").fire("click");
  await elements.get("close-operation").fire("click");
  await tick(2000);
  assert.deepEqual(calls.slice(-2).map((c) => c.command), ["migrate_sessions", "install_update"]);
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


test("公司高级选项默认启用 WS，预览与应用提交同一值，手动关闭后复验保留", async () => {
  const { elements, calls } = await start({
    apiKey: "test-key", models: [officialModel("gpt-6.3-astra", [], [])],
  });
  await elements.get("advanced-nav").fire("click");
  const ws = elements.get("supports-websockets");
  assert.equal(elements.get("advanced-options").hidden, false);
  assert.equal(ws.checked, true);
  assert.equal(ws.disabled, false);
  assert.equal(elements.get("remote-compaction").disabled, true);
  assert.equal(elements.get("preserve-login").checked, false);
  for (const enabled of [true, false]) {
    if (!enabled) {
      ws.checked = false;
      await ws.fire("change");
    }
    await elements.get("preview").fire("click");
    await elements.get("close-preview").fire("click");
    await elements.get("apply").fire("click");
    await elements.get("close-operation").fire("click");
    for (const command of ["preview_config", "apply_config"]) {
      assert.equal(calls.filter((c) => c.command === command).at(-1).args.advanced.supportsWebsockets, enabled);
    }
  }
  await elements.get("change-key").fire("click");
  await elements.get("key-form").fire("submit");
  assert.equal(ws.checked, false);
  await elements.get("profile-official").fire("click");
  assert.equal(elements.get("advanced-nav").disabled, true);
  assert.equal(elements.get("company-settings").hidden, true);
});

test("保留登录态在高级选项的远程压缩下方，旧设置和新页面均默认不勾选", async () => {
  const advancedHtml = html.split('id="advanced-options"')[1].split("</section>")[0];
  assert.ok(advancedHtml.indexOf('id="remote-compaction"') < advancedHtml.indexOf('id="preserve-login"'));
  assert.doesNotMatch(advancedHtml.match(/<input[^>]*id="preserve-login"[^>]*>/)[0], /\bchecked\b/);
  assert.match(advancedHtml, /默认关闭/);
  const { elements, calls } = await start({ apiKey: "test-key", models: [imageModel("gpt-future", true)] });
  assert.equal(elements.get("preserve-login").checked, false);
  assert.equal(elements.get("advanced-options").hidden, true);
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
  await elements.get("model-list").children[0].children[0].children[0].fire("change");
  assert.equal(elements.get("preserve-login").checked, true);
  await elements.get("change-key").fire("click");
  await elements.get("key-form").fire("submit");
  assert.equal(elements.get("preserve-login").checked, true);
  await elements.get("profile-official").fire("click");
  assert.equal(elements.get("company-settings").hidden, true);
});


// 从分段按钮的可访问状态读取当前档位，防止展示和提交内容不一致。
function selectedTier(group) {
  return group.children.find((item) => item["aria-pressed"] === "true")?.value;
}

test("持续模式可选并通过预览、应用、复验保存，无需保留登录态", async () => {
  const model = { ...imageModel("gpt-6.3-astra", true),
    reasoningLevels: ["low", "medium", "high", "xhigh", "max", "ultra", "persistent"], defaultReasoningLevel: "low" };
  const { elements, calls } = await start({ apiKey: "test-key", models: [model],
    advanced: { maxThreads: null, preserveLogin: false } });
  const reasoning = elements.get("default-reasoning");
  assert.equal(selectedTier(reasoning), "");
  assert.match(reasoning.children[0].textContent, /low/);
  assert.equal(reasoning.children.at(-1).textContent, "持续模式");
  await reasoning.children.at(-1).fire("click");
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
  assert.equal(selectedTier(reasoning), "persistent");
  assert.equal(elements.get("preserve-login").checked, false);
});

test("重开恢复持续模式，切换到不支持的模型后清除选择", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", defaultReasoning: "persistent", models: [
    { ...imageModel("gpt-6.3-astra", true), reasoningLevels: ["low", "persistent"] },
    { ...imageModel("other-model", false), reasoningLevels: ["high"] },
  ] });
  assert.equal(selectedTier(elements.get("default-reasoning")), "persistent");
  await elements.get("model-list").children[1].children[3].fire("click");
  assert.equal(selectedTier(elements.get("default-reasoning")), "");
  assert.equal(elements.get("default-reasoning").children.some((option) => option.value === "persistent"), false);
  await elements.get("preview").fire("click");
  assert.equal(calls.find((call) => call.command === "preview_config").args.defaultReasoning, null);
});

// 用官方档位形状覆盖不同模型支持的推理、速度及默认配置。
function officialModel(id, extra, tiers) {
  return { ...imageModel(id, true), officialMetadata: true, defaultReasoningLevel: "low",
    reasoningLevels: ["low", "medium", "high", "xhigh", "max", "ultra", ...extra], serviceTiers: tiers };
}

test("Ultra 与速度独立可选，预览、应用、复验保持 Fast，切换型号后仅展示适用档位", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [
    officialModel("gpt-6.3-astra", ["persistent"], ["priority"]),
    officialModel("gpt-6.2-sol", [], ["priority", "ultrafast"]),
  ] });
  const speed = elements.get("service-tier");
  const effort = elements.get("default-reasoning");
  assert.equal(selectedTier(speed), "");
  assert.deepEqual(speed.children.map((item) => item.value), ["", "priority"]);
  await effort.children.find((item) => item.value === "ultra").fire("click");
  await speed.children[1].fire("click");
  await elements.get("preview").fire("click");
  await elements.get("apply").fire("click");
  for (const name of ["preview_config", "apply_config"]) {
    const args = calls.find((call) => call.command === name).args;
    assert.equal(args.advanced.serviceTier, "priority");
    assert.equal(args.defaultReasoning, "ultra");
  }
  await elements.get("change-key").fire("click");
  await elements.get("key-form").fire("submit");
  assert.equal(selectedTier(speed), "priority");
  assert.equal(selectedTier(effort), "ultra");
  const rows = elements.get("model-list").children;
  await rows[1].children[3].fire("click");
  assert.equal(selectedTier(speed), "");
  assert.equal(selectedTier(effort), "");
  assert.equal(effort.children.some((item) => item.value === "persistent"), false);
  await speed.children.at(-1).fire("click");
  await elements.get("preview").fire("click");
  assert.equal(calls.filter((call) => call.command === "preview_config").at(-1).args.advanced.serviceTier, "ultrafast");
  await rows[0].children[0].children[1].fire("click");
  assert.equal(selectedTier(speed), "");
  assert.equal(speed.children.some((item) => item.value === "ultrafast"), false);
});

test("搜索不丢失勾选，含官方 GPT 时整站压缩锁定 V2，取消勾选恢复原手动偏好", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [
    officialModel("gpt-6.3-astra", ["persistent"], ["priority"]), imageModel("other", false),
  ], advanced: { maxThreads: null, remoteCompaction: false, subagentReasoning: "persistent" } });
  const remote = elements.get("remote-compaction");
  const rows = elements.get("model-list").children;
  const search = elements.get("model-search");
  assert.equal(remote.checked, true);
  assert.equal(remote.disabled, true);
  assert.equal(elements.get("remote-fixed").hidden, false);
  search.value = "OTHER";
  await search.fire("input");
  assert.equal(rows[0].hidden, true);
  assert.equal(rows[1].hidden, false);
  await elements.get("preview").fire("click");
  assert.deepEqual(calls.find((call) => call.command === "preview_config").args.modelIds, ["gpt-6.3-astra", "other"]);
  assert.equal(remote.disabled, true);
  search.value = "";
  await search.fire("input");
  const checkbox = rows[0].children[0].children[0];
  checkbox.checked = false;
  await checkbox.fire("change");
  assert.equal(rows[1].dataset.active, "true");
  assert.equal(remote.checked, false);
  assert.equal(remote.disabled, false);
  assert.equal(elements.get("remote-fixed").hidden, true);
  assert.equal(elements.get("subagent-reasoning").value, "");
  await elements.get("advanced-nav").fire("click");
  assert.equal(elements.get("advanced-options").hidden, false);
  assert.equal(elements.get("profile-toolbar").hidden, true);
  assert.equal(elements.get("current-label").hidden, true);
  await elements.get("models-nav").fire("click");
  assert.equal(elements.get("profile-toolbar").hidden, false);
  await elements.get("profile-official").fire("click");
  assert.equal(elements.get("company-settings").hidden, true);
  assert.equal(elements.get("advanced-nav").disabled, true);
  await elements.get("profile-company").fire("click");
  assert.equal(elements.get("model-options").hidden, false);
});

test("未选模型时拒绝应用，点击名称一并勾选和设为默认，全部取消后可重新选择", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [
    { ...officialModel("gpt-6.3-astra", ["persistent"], ["priority"]), selected: false },
  ] });
  const row = elements.get("model-list").children[0];
  await elements.get("apply").fire("click");
  assert.equal(calls.some((call) => call.command === "apply_config"), false);
  assert.match(elements.get("feedback").textContent, /至少选择/);
  await row.children[0].children[1].fire("click");
  assert.equal(row.children[0].children[0].checked, true);
  assert.equal(elements.get("model-controls").hidden, false);
  row.children[0].children[0].checked = false;
  await row.children[0].children[0].fire("change");
  assert.equal(elements.get("model-controls").hidden, true);
  await row.children[3].fire("click");
  await elements.get("preview").fire("click");
  assert.equal(calls.find((call) => call.command === "preview_config").args.defaultModel, "gpt-6.3-astra");
});

test("可选型号完全来自上游，未知型号仍可选，只隐藏没有声明的推理和加速控件", async () => {
  const { elements, calls } = await start({ apiKey: "test-key", models: [
    officialModel("gpt-6.3-astra", ["persistent"], ["priority"]),
    imageModel("deepseek-flash", false),
  ], advanced: { maxThreads: null, subagentModel: "gpt-6.2-sol", subagentReasoning: "ultra", autoReviewModel: "missing" } });
  const rows = elements.get("model-list").children;
  assert.equal(rows.length, 2);
  assert.equal(elements.get("model-count").textContent, "上游 2 个模型 · 已选 2 个");
  for (const id of ["subagent-model", "auto-review-model"]) {
    assert.deepEqual(elements.get(id).children.map((option) => option.value), ["", "gpt-6.3-astra", "deepseek-flash"]);
  }
  await rows[1].children[3].fire("click");
  assert.equal(elements.get("reasoning-row").hidden, true);
  assert.equal(elements.get("service-tier").hidden, true);
  await elements.get("preview").fire("click");
  const args = calls.find((call) => call.command === "preview_config").args;
  assert.equal(args.defaultModel, "deepseek-flash");
  assert.deepEqual(args.modelIds, ["gpt-6.3-astra", "deepseek-flash"]);
  assert.equal(args.advanced.subagentModel, null);
  assert.equal(args.advanced.autoReviewModel, null);
  assert.equal(args.advanced.serviceTier, null);
  await rows[0].children[3].fire("click");
  assert.equal(elements.get("reasoning-row").hidden, false);
  assert.equal(elements.get("service-tier").hidden, false);
});

test("验证页占满窗口，初次进入和修改密钥均隐藏侧栏，更新和错误信息仍可见", async () => {
  const { elements } = await start();
  assert.equal(elements.get("sidebar").hidden, true);
  assert.equal(elements.get("statusbar").hidden, true);
  assert.equal(elements.get("feedback").parentElement.id, "key-status");
  assert.equal(elements.get("update-panel").parentElement.id, "key-header");
  elements.get("api-key").value = "test-key";
  await elements.get("key-form").fire("submit");
  assert.equal(elements.get("sidebar").hidden, false);
  assert.equal(elements.get("statusbar").hidden, false);
  assert.equal(elements.get("update-panel").parentElement.id, "sidebar");
  assert.equal(elements.get("feedback").parentElement.id, "statusbar");
  await elements.get("advanced-nav").fire("click");
  assert.equal(elements.get("advanced-heading").hidden, false);
  assert.equal(elements.get("profile-toolbar").hidden, true);
  await elements.get("change-key").fire("click");
  assert.equal(elements.get("key-screen").hidden, false);
  assert.equal(elements.get("home-screen").hidden, true);
  assert.equal(elements.get("sidebar").hidden, true);
  assert.equal(elements.get("update-panel").parentElement.id, "key-header");
  await elements.get("key-form").fire("submit");
  assert.equal(elements.get("advanced-options").hidden, true);
  assert.equal(elements.get("profile-toolbar").hidden, false);
});

test("子代理并发显示后端默认 3，允许自定义和清空，非法值不提交", async () => {
  const { elements, calls } = await start({
    apiKey: "test-key", models: [imageModel("company-model", false)], advanced: { maxThreads: 3 },
  });
  await elements.get("advanced-nav").fire("click");
  const limit = elements.get("max-threads");
  assert.equal(Number(limit.value), 3);
  await elements.get("preview").fire("click");
  assert.equal(calls.find((call) => call.command === "preview_config").args.advanced.maxThreads, 3);
  limit.value = "0";
  await limit.fire("input");
  await elements.get("apply").fire("click");
  assert.equal(calls.some((call) => call.command === "apply_config"), false);
  assert.match(elements.get("feedback").textContent, /子代理并发上限/);
  limit.value = "5";
  await limit.fire("input");
  await elements.get("apply").fire("click");
  assert.equal(calls.find((call) => call.command === "apply_config").args.advanced.maxThreads, 5);
  limit.value = "";
  await limit.fire("input");
  await elements.get("preview").fire("click");
  assert.equal(calls.filter((call) => call.command === "preview_config").at(-1).args.advanced.maxThreads, null);
});

const localThreads = [
  { id: "old", rolloutId: "saved", title: "历史记录", archived: true, cwd: "C:\\work\\older", updatedAt: "2026-12-01T00:00:00Z" },
  { id: "latest", rolloutId: "new", title: "本机对话", archived: false, cwd: "/work/widget", updatedAt: "2026-12-24T00:00:00Z" },
];

// 用与 Tauri 相同的字段隔离会话列表、消息内容和异步结果。
function localHistory(command, { rolloutId }) {
  if (command === "list_history") return { threads: localThreads, warnings: [] };
  return { messages: [{ role: "user", text: rolloutId + " <img> 关键词 关键词", timestamp: "2026-12-24T00:00:00Z" }] };
}

test("应用与窗口显示 Codex Rrelay，保留数据目录标识，两种入口均在服务与密钥后", async () => {
  const config = JSON.parse(await readFile(new URL("../src-tauri/tauri.conf.json", import.meta.url)));
  assert.equal(config.productName, "Codex Rrelay");
  assert.equal(config.app.windows[0].title, config.productName);
  assert.equal(config.identifier, "com.coolbin.codex-relay");
  assert.ok(html.includes("<title>" + config.productName + "</title>"));
  assert.match(html, /id="change-key"[^]*?服务与密钥\s*<\/button>\s*<button id="history-nav"/);
  assert.match(html, /id="key-form"[^]*?id="open-history"[^]*?<\/form>/);
});

test("未登录也能读全部、筛选归档、查找正文，返回后保留输入且不能迁移", async () => {
  const { elements: el, calls } = await start({ history: localHistory });
  assert.equal(calls.some((c) => c.command === "list_history"), false);
  el.get("api-key").value = "unsaved";
  assert.equal(el.get("open-history").disabled, false);
  await el.get("open-history").fire("click");
  assert.equal(el.get("history-dialog").open, true);
  assert.equal(el.get("history-count").textContent, "2");
  assert.equal(el.get("thread-title").textContent, "本机对话");
  assert.deepEqual(calls.slice(-2), [{ command: "list_history", args: {} },
    { command: "read_history", args: { rolloutId: "new" } }]);
  const body = el.get("messages").children[0].children[1];
  assert.equal(body.textContent, "new <img> 关键词 关键词");
  el.get("message-search").value = "关键词";
  await el.get("message-search").fire("input");
  assert.equal(el.get("match-count").textContent, "1/2");
  await el.get("match-prev").fire("click");
  assert.equal(el.get("match-count").textContent, "2/2");
  assert.equal(body.children[3].scrolled, true);
  await el.get("filter-archived").fire("click");
  assert.equal(el.get("history-count").textContent, "1");
  assert.equal(el.get("thread-title").textContent, "历史记录");
  assert.equal(el.get("message-search").value, "");
  el.get("thread-search").value = "WIDGET";
  await el.get("thread-search").fire("input");
  assert.equal(el.get("thread-list").children.length, 0);
  await el.get("filter-all").fire("click");
  assert.equal(el.get("thread-title").textContent, "本机对话");
  await el.get("history-back").fire("click");
  assert.equal(el.get("history-dialog").open, false);
  assert.equal(el.get("messages").children.length, 0);
  assert.equal(el.get("api-key").value, "unsaved");
  assert.equal(el.get("sessions").disabled, true);
  assert.equal(el.get("apply").disabled, true);
  assert.equal(calls.some((c) => ["verify_key", "migrate_sessions", "read_account", "apply_config"].includes(c.command)), false);
});

test("配置加载出错或 Key 失效时也可阅读，索引失败可以刷新重试", async () => {
  const locked = await start({ apiKey: "bad", failure: true, history: localHistory });
  assert.equal(locked.elements.get("open-history").disabled, false);
  await locked.elements.get("open-history").fire("click");
  assert.equal(locked.elements.get("messages").children.length, 1);
  let attempt = 0;
  const { elements: el } = await start({ stateError: "服务清单损坏", history: () => {
    if (attempt++ === 0) throw "暂不可读";
    return { threads: [], warnings: [] };
  } });
  assert.equal(el.get("open-history").disabled, false);
  await el.get("open-history").fire("click");
  assert.equal(el.get("thread-status").textContent, "暂不可读");
  assert.equal(el.get("history-refresh").disabled, false);
  await el.get("history-refresh").fire("click");
  assert.match(el.get("thread-status").textContent, /未找到/);
  assert.equal(el.get("feedback").textContent, "服务清单损坏");
});

test("启动复验不阻塞阅读或强制跳走，侧栏返回后仍在原配置页", async () => {
  let release;
  const verifyGate = new Promise((resolve) => { release = resolve; });
  const { elements: el } = await start({ apiKey: "saved", verifyGate, history: localHistory });
  assert.equal(el.get("verify").disabled, true);
  assert.equal(el.get("open-history").disabled, false);
  await el.get("open-history").fire("click");
  release();
  await setImmediate();
  assert.equal(el.get("history-dialog").open, true);
  assert.equal(el.get("message-search").disabled, false);
  await el.get("history-back").fire("click");
  assert.equal(el.get("sidebar").hidden, false);
  await el.get("advanced-nav").fire("click");
  await el.get("history-nav").fire("click");
  await el.get("history-back").fire("click");
  assert.equal(el.get("advanced-heading").hidden, false);
  assert.equal(el.get("sessions").disabled, false);
});

test("快速切换、刷新或关闭后，旧的读取结果不能覆盖当前内容", async () => {
  let release;
  const pending = new Promise((resolve) => { release = resolve; });
  const { elements: el } = await start({ history: (command, args) =>
    args.rolloutId === "new" ? pending : localHistory(command, args) });
  await el.get("open-history").fire("click");
  await el.get("thread-list").children[1].fire("click");
  release(localHistory("read_history", { rolloutId: "late" }));
  await setImmediate();
  assert.equal(el.get("thread-title").textContent, "历史记录");
  assert.match(el.get("messages").children[0].children[1].textContent, /^saved/);
  await el.get("history-refresh").fire("click");
  assert.equal(el.get("thread-title").textContent, "历史记录");
  await el.get("history-back").fire("click");
  assert.equal(el.get("thread-list").children.length, 0);
});

test("会话读取失败可重试；空对话、部分损坏和关闭后的回包有独立状态", async () => {
  let release;
  const pending = new Promise((resolve) => { release = resolve; });
  let reads = 0;
  const { elements: el } = await start({ history: (command, args) => {
    if (command === "list_history") return { threads: localThreads, warnings: ["索引不可用"] };
    reads++;
    if (reads === 1) throw "文件已移动";
    if (reads === 2) return { messages: [], incomplete: true };
    return pending;
  } });
  await el.get("open-history").fire("click");
  assert.equal(el.get("history-warning").textContent, "索引不可用");
  assert.equal(el.get("thread-status").textContent, "文件已移动");
  await el.get("thread-list").children[0].fire("click");
  assert.equal(el.get("thread-warning").hidden, false);
  assert.match(el.get("thread-status").textContent, /没有可显示/);
  await el.get("thread-list").children[1].fire("click");
  await el.get("history-back").fire("click");
  release(localHistory("read_history", { rolloutId: "late" }));
  await setImmediate();
  assert.equal(el.get("messages").children.length, 0);
  assert.equal(el.get("thread-title").textContent, "");
});

// 用同一份 IPC 结果覆盖进展、失败命令、长输出、文件改动和多轮对话。
function timelineHistory(command) {
  if (command === "list_history") return { threads: localThreads, warnings: [] };
  return {
    model: "sample", tokens: 16981, startedAt: "2026-12-24T01:02:00Z", endedAt: "2026-12-24T01:03:06Z",
    messages: [
      { role: "user", text: "检查代码", timestamp: "2026-12-24T01:02:00Z" },
      { role: "assistant", text: "定位中", progress: true },
      { role: "assistant", text: "已修复", timestamp: "2026-12-24T01:02:14Z" },
      { role: "user", text: "确认结果" },
      { role: "assistant", text: "测试通过" },
    ],
    steps: [
      { kind: "reasoning", after: 1 },
      { kind: "command", after: 1, title: "npm test", status: "failed", exitCode: 2, durationMs: 31,
        input: "<script>sample</script>", output: "log\n".repeat(24) + "最后一行 .*" },
      { kind: "change", after: 2, title: "demo.js", patch: "-old\n+new", files: ["demo.js"], status: "ok" },
      { kind: "tool", after: 4, title: "query", input: "参数内容", output: "通过", status: "ok" },
    ],
  };
}

// 测试只按可见元素的类别定位，不依赖执行过程内部的标签层数。
function descendants(root, name) {
  return (root.children || []).flatMap((child) =>
    [...(child.className === name ? [child] : []), ...descendants(child, name)]);
}

// 拼接模拟 DOM 的可见文字，验证每次切换后实际展示的内容。
function content(element) {
  return element.children?.length ? element.children.map(content).join(" ") : element.textContent;
}

test("全部视图交织步骤和回复，失败命令可展开，目录分别定位提问和最终答复", async () => {
  const { elements: el } = await start({ history: timelineHistory });
  await el.get("open-history").fire("click");
  const messages = el.get("messages");
  assert.match(content(el.get("message-count")), /1m 6s.*2 次提问.*3 次工具调用.*sample.*16.98K Tokens/);
  assert.match(content(messages), /检查代码.*执行过程.*2 步.*1 条命令.*1 个文件.*1 个失败.*思考内容不可见.*npm test.*exit 2.*31ms/s);
  assert.match(content(messages), /定位中.*demo.js.*已修复.*确认结果.*query.*测试通过/s);
  assert.equal(descendants(messages, "operation").length, 3);
  const failed = descendants(messages, "operation")[0];
  await descendants(messages, "failure")[0].fire("click");
  assert.equal(failed.open && failed.scrolled, true);
  const section = descendants(messages, "log")[1];
  assert.doesNotMatch(content(section), /最后一行/);
  await section.children.at(-1).fire("click");
  assert.match(content(section), /最后一行/);
  const entries = el.get("outline-list").children;
  assert.equal(entries.length, 2);
  await entries[1].children[0].fire("click");
  assert.equal(messages.children[2].scrolled, true);
  await entries[0].children[1].fire("click");
  assert.equal(messages.children[1].children.at(-1).scrolled, true);
  await el.get("thread-toggle").fire("click");
  assert.equal(el.get("thread-sidebar").hidden, true);
  await el.get("outline-toggle").fire("click");
  assert.equal(el.get("thread-outline").hidden, true);
  await el.get("history-back").fire("click");
  assert.equal(el.get("thread-sidebar").hidden, false);
  assert.equal(el.get("outline-list").children.length, 0);
});

test("查找跨过折叠与预览限制，三种视图切换不重读、不改会话", async () => {
  const { elements: el, calls } = await start({ history: timelineHistory });
  await el.get("open-history").fire("click");
  const messages = el.get("messages");
  const run = descendants(messages, "process")[0];
  const step = descendants(run, "operation")[0];
  run.open = false;
  const search = el.get("message-search");
  await el.get("search-toggle").fire("click");
  search.value = "最后一行 .*";
  await search.fire("input");
  assert.equal(el.get("match-count").textContent, "1/1");
  assert.equal(run.open && step.open, true);
  assert.equal(descendants(step, "current-match")[0].scrolled, true);
  await el.get("view-chat").fire("click");
  assert.equal(el.get("match-count").textContent, "无匹配");
  assert.equal(descendants(messages, "operation").length, 0);
  assert.match(content(messages), /检查代码.*定位中.*已修复.*确认结果.*测试通过/s);
  await el.get("search-toggle").fire("click");
  await el.get("view-changes").fire("click");
  assert.equal(el.get("outline-count").textContent, "1");
  assert.match(content(messages), /demo.js.*-old.*\+new/s);
  assert.doesNotMatch(content(messages), /npm test|确认结果|已修复/);
  assert.equal(descendants(messages, "operation")[0].open, true);
  await el.get("view-all").fire("click");
  assert.equal(calls.filter((c) => c.command === "read_history").length, 1);
  assert.equal(descendants(messages, "operation").length, 3);
});

test("只有工具事件时仍可浏览，空视图保留切回全部的入口", async () => {
  const { elements: el } = await start({ history: (command) =>
    command === "list_history" ? timelineHistory(command) :
      { messages: [], steps: [{ kind: "tool", after: 0, title: "无前置消息", output: "已返回" }] } });
  await el.get("open-history").fire("click");
  assert.match(content(el.get("messages")), /无前置消息.*已返回/s);
  await el.get("view-changes").fire("click");
  assert.match(el.get("thread-status").textContent, /没有文件改动/);
  await el.get("view-chat").fire("click");
  assert.match(el.get("thread-status").textContent, /没有可显示的对话/);
  await el.get("view-all").fire("click");
  assert.equal(el.get("thread-body").hidden, false);
});

test("AGENTS.md 按原位置显示并可查找，不占提问、目录和工具次数", async () => {
  const { elements: el } = await start({ history: (command) => {
    const data = timelineHistory(command);
    if (command === "list_history") return data;
    data.steps.unshift({ kind: "instructions", title: "AGENTS.md", after: 0,
      input: "# AGENTS.md instructions\n\n<INSTRUCTIONS>\n只读历史 <script>示例</script>\n</INSTRUCTIONS>" });
    data.steps.splice(4, 0, { kind: "instructions", title: "AGENTS.md", after: 3, input: "规则更新" });
    return data;
  } });
  await el.get("open-history").fire("click");
  const messages = el.get("messages");
  const rules = descendants(messages, "instructions");
  assert.equal(rules.length, 2);
  assert.equal(messages.children[0], rules[0]);
  assert.match(content(messages), /AGENTS.md.*只读历史.*检查代码.*已修复.*规则更新.*确认结果/s);
  assert.equal(el.get("outline-count").textContent, "2");
  assert.match(content(el.get("message-count")), /2 次提问.*3 次工具调用/);
  assert.equal(rules[0].children[1].children.length, 0);
  await el.get("search-toggle").fire("click");
  el.get("message-search").value = "只读历史";
  await el.get("message-search").fire("input");
  assert.equal(el.get("match-count").textContent, "1/1");
  assert.equal(rules[0].open, true);
  await el.get("view-chat").fire("click");
  assert.equal(el.get("match-count").textContent, "无匹配");
  assert.doesNotMatch(content(messages), /只读历史|规则更新/);
  await el.get("view-changes").fire("click");
  assert.equal(descendants(messages, "instructions").length, 0);
});

test("仅存 AGENTS.md 快照时仍能打开正文，不生成虚假的对话目录", async () => {
  const { elements: el } = await start({ history: (command) => command === "list_history" ?
    timelineHistory(command) : { messages: [], steps: [
      { kind: "instructions", title: "AGENTS.md · 状态快照", input: "历史规则", after: 0 },
    ] } });
  await el.get("open-history").fire("click");
  assert.equal(el.get("thread-body").hidden, false);
  assert.equal(el.get("outline-count").textContent, "0");
  assert.match(content(el.get("messages")), /状态快照.*历史规则/);
  assert.match(content(el.get("message-count")), /0 次提问.*0 次工具调用/);
});

// 用实际统计栏验证进位和舍入，悬停及辅助技术始终能取得原始累计值。
test("会话用量按十进制显示 K / M / B，保留两位以内小数与精确提示", async () => {
  let tokens;
  const { elements: el } = await start({ history: (command, args) => {
    const data = localHistory(command, args);
    if (command === "read_history") data.tokens = tokens;
    return data;
  } });
  await el.get("open-history").fire("click");
  assert.equal(el.get("history-version").textContent, "v" + el.get("app-version").textContent);
  assert.doesNotMatch(content(el.get("message-count")), /Tokens/);
  for (const [value, label] of [
    [0, "0"], [999, "999"], [1000, "1K"], [1200, "1.2K"], [16981, "16.98K"],
    [999_999, "1M"], [1_000_000, "1M"], [32_066_580, "32.07M"], [41_756_183, "41.76M"],
    [1_000_000_000, "1B"], [1_500_000_000, "1.5B"], [4_125_000_000, "4.13B"],
  ]) {
    tokens = value;
    await el.get("thread-list").children[0].fire("click");
    const count = el.get("message-count").children.at(-1);
    assert.equal(count.textContent, label + " Tokens");
    assert.equal(count.title, value.toLocaleString("en-US") + " Tokens");
    assert.equal(count["aria-label"], count.title);
  }
});

test("全部视图按顺序折叠系统、开发者和环境信息，中途指令不拆散执行过程", async () => {
  const { elements: el } = await start({ history: (command) => {
    const data = timelineHistory(command);
    if (command === "list_history") return data;
    data.steps.unshift(
      { kind: "instructions", title: "系统提示词", source: "system", input: "演示系统消息", after: 0 },
      { kind: "instructions", title: "环境信息", source: "user", input: "<environment_context>示例</environment_context>", after: 0 },
    );
    data.steps.splice(4, 0, { kind: "instructions", title: "开发者指令", source: "developer",
      input: "<script>中途更新</script>", after: 1 });
    return data;
  } });
  await el.get("open-history").fire("click");
  const messages = el.get("messages");
  const rows = descendants(messages, "instructions");
  assert.equal(rows.length, 3);
  assert.ok(rows.every((row) => row.tagName === "DETAILS" && !row.open));
  assert.match(content(messages), /演示系统消息.*环境信息.*检查代码.*npm test.*开发者指令.*定位中.*demo.js/s);
  assert.equal(descendants(messages, "process").length, 2);
  assert.equal(el.get("outline-count").textContent, "2");
  assert.match(content(el.get("message-count")), /2 次提问.*3 次工具调用/);
  el.get("message-search").value = "中途更新";
  await el.get("message-search").fire("input");
  assert.equal(el.get("match-count").textContent, "1/1");
  assert.equal(rows[2].open, true);
  assert.equal(descendants(rows[2], "current-match")[0].scrolled, true);
  for (const view of ["chat", "changes"]) {
    await el.get("view-" + view).fire("click");
    assert.equal(descendants(messages, "instructions").length, 0);
    assert.equal(el.get("match-count").textContent, "无匹配");
  }
});
