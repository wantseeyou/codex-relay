"use strict";

// 阅读器独立于配置页面，关闭时释放正文和索引，不保存浏览记录。
(() => {
  const dialog = $("history-dialog");
  $("history-version").textContent = "v" + $("app-version").textContent;
  const list = $("thread-list");
  const messages = $("messages");
  const filters = ["all", "active", "archived"];
  const views = ["all", "chat", "changes"];
  const narrow = window.matchMedia?.("(max-width: 1040px)");
  const pageSize = 60;
  let scope = "all";
  let view = "all";
  let turns = [];
  let anchors = [];
  let currentTurn = -1;
  let threads = [];
  let filtered = [];
  let selected = null;
  let listRequest = 0;
  let readRequest = 0;
  let blocks = [];
  let matches = [];
  let cursor = 0;
  let matchTotal = 0;
  let marked = null;

  // 只插入纯文本，避免会话中的 HTML、图片地址或脚本在本机执行。
  function node(tag, text, className) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    element.textContent = text;
    return element;
  }

  // 今天突出时间，旧记录显示日期；悬停可查看完整的本地日期与时间。
  function timestamp(date, detail = false) {
    if (!Number.isFinite(date.getTime())) return node("time", "");
    const today = new Date();
    const day = date.toLocaleDateString("zh-CN", {
      year: today.getFullYear() !== date.getFullYear() ? "numeric" : undefined,
      month: "2-digit", day: "2-digit",
    });
    const clock = date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
    const time = node("time", detail ? day + " " + clock :
      date.toDateString() === today.toDateString() ? clock : day);
    time.title = date.toLocaleString("zh-CN");
    return time;
  }

  // 每次只创建一屏以上的按钮，滚动时继续加载；筛选始终覆盖全部会话。
  function appendThreads(count = pageSize) {
    const start = list.children.length;
    for (const thread of filtered.slice(start, start + count)) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "thread-row";
      button.setAttribute("aria-pressed", String(thread === selected));
      button.title = [thread.title, thread.cwd, thread.id].filter(Boolean).join("\n");
      const meta = document.createElement("span");
      const project = thread.cwd.split(/[\\/]/).filter(Boolean).at(-1) || "本机会话";
      if (thread.archived) meta.append(node("small", "已归档"));
      meta.append(node("span", project), timestamp(thread.date));
      button.append(node("strong", thread.title), meta);
      button.addEventListener("click", () => showThread(thread));
      list.append(button);
    }
  }

  // 消息和查找结果共用同一份文本；切换会话时立即移除上一份内容。
  function resetReader(thread, status) {
    ++readRequest;
    selected = thread;
    messages.replaceChildren();
    $("thread-body").hidden = true;
    $("outline-list").replaceChildren();
    turns = [];
    anchors = [];
    currentTurn = -1;
    if (!thread) toggleList(true);
    $("thread-state").hidden = false;
    $("thread-status").textContent = status;
    $("thread-warning").hidden = true;
    $("thread-header").hidden = !thread;
    $("thread-title").textContent = thread?.title || "";
    $("thread-title").title = [thread?.title, thread?.id].filter(Boolean).join("\n");
    $("thread-path").textContent = thread?.cwd || thread?.id || "";
    $("thread-path").title = $("thread-path").textContent;
    $("message-count").textContent = "";
    $("message-search").value = "";
    $("message-search").disabled = true;
    $("thread-find").hidden = true;
    $("search-toggle").setAttribute("aria-expanded", "false");
    blocks = [];
    matches = [];
    marked = null;
    matchTotal = 0;
    moveMatch(0);
  }

  // 搜索和归档筛选只处理内存摘要，不因输入每个字符而解压一份新历史。
  function filterThreads(openFirst = false) {
    const term = $("thread-search").value.trim().toLowerCase();
    filtered = threads.filter((thread) =>
      (scope === "all" || thread.archived === (scope === "archived")) &&
      (!term || [thread.title, thread.cwd, thread.id].some((s) => s.toLowerCase().includes(term))));
    for (const name of filters) $("filter-" + name).setAttribute("aria-pressed", String(name === scope));
    $("history-count").textContent = String(filtered.length);
    list.replaceChildren();
    list.scrollTop = 0;
    // 刷新或清除筛选后，保留正在阅读的会话在列表中的位置。
    const position = filtered.findIndex((thread) => thread.id === selected?.id);
    appendThreads(Math.max(pageSize, position + 1));
    list.children[position]?.scrollIntoView({ block: "nearest" });
    if (!filtered.length) {
      const empty = !threads.length ? "未找到本机 Codex 会话" : "没有匹配的会话";
      resetReader(null, empty);
    } else if (openFirst) {
      showThread(filtered[position] || filtered[0]);
    } else if (!filtered.includes(selected)) {
      resetReader(null, "选择左侧会话查看对话");
    }
  }

  // 收起左栏可为长命令腾出空间；没有选中会话时始终保留列表入口。
  function toggleList(show) {
    $("thread-sidebar").hidden = !show;
    dialog.dataset.list = show ? "shown" : "hidden";
    $("thread-toggle").setAttribute("aria-expanded", String(show));
  }

  // 窄窗口用浮层显示目录，跳转后不再遮挡原文。
  function toggleOutline(show) {
    $("thread-outline").hidden = !show;
    $("outline-toggle").setAttribute("aria-expanded", String(show));
    if (show && anchors.length) syncOutline();
  }

  // 查找只作用于当前视图，关闭时恢复日志预览。
  function toggleFind(show) {
    if ($("message-search").disabled) return;
    $("thread-find").hidden = !show;
    $("search-toggle").setAttribute("aria-expanded", String(show));
    if (show) $("message-search").focus();
    else {
      $("message-search").value = "";
      findText();
      messages.focus();
    }
  }

  // 以原始消息位置交织命令和进展，不用时间戳排序，以保留并发调用的发起顺序。
  function groupTurns({ messages, steps = [] }) {
    const groups = [];
    let group;
    let next = 0;
    for (let i = 0; i <= messages.length; i++) {
      while (next < steps.length && steps[next].after === i) {
        if (!group) groups.push(group = { items: [] });
        group.items.push(steps[next++]);
      }
      const message = messages[i];
      if (!message) break;
      if (message.role === "user") groups.push(group = { question: message, items: [] });
      else {
        if (!group) groups.push(group = { items: [] });
        group.items.push(message);
      }
    }
    return groups;
  }

  // 用易读的精度区分毫秒、秒和较长的执行过程。
  function duration(ms) {
    if (!Number.isFinite(ms) || ms < 0) return "";
    if (ms < 1000) return ms + "ms";
    if (ms < 60000) return Number((ms / 1000).toFixed(1)) + "s";
    const minutes = Math.floor(ms / 60000);
    return (minutes >= 60 ? Math.floor(minutes / 60) + "h " : "") +
      minutes % 60 + "m " + Math.floor(ms / 1000) % 60 + "s";
  }

  // 单独统计真实的工具步骤，推理占位和进展不计入调用数。
  function isCall(item) {
    return ["command", "tool", "change"].includes(item.kind);
  }

  // 仅缩写会话用量，接近进位时避免显示 1000K 或 1000M；精确值保留在悬停提示。
  function tokenCount(tokens) {
    const units = ["", "K", "M", "B"];
    let unit = 0;
    let value = tokens;
    while (unit < units.length - 1 && value >= 1000) {
      unit++;
      value = Math.round(tokens / (1000 ** unit / 100)) / 100;
    }
    const count = node("span", value + units[unit] + " Tokens");
    count.title = tokens.toLocaleString("en-US") + " Tokens";
    count.setAttribute("aria-label", count.title);
    return count;
  }

  // 只展示文件中有依据的时间、模型和累计用量。
  function showStats({ steps = [], startedAt, endedAt, tokens, model }) {
    const stats = $("message-count");
    const start = new Date(startedAt);
    const end = new Date(endedAt);
    const elapsed = duration(end - start);
    const values = [];
    if (elapsed) {
      const first = timestamp(start, true).textContent;
      const last = timestamp(end, true).textContent;
      values.push(first + " → " + (start.toDateString() === end.toDateString() ? last.slice(-5) : last) + " (" + elapsed + ")");
    }
    values.push(turns.filter((turn) => turn.question).length + " 次提问", steps.filter(isCall).length + " 次工具调用");
    if (model) values.push(model);
    stats.replaceChildren(...values.map((value) => node("span", value)));
    if (Number.isFinite(tokens)) stats.append(tokenCount(tokens));
  }

  // 区分实际消息和状态快照，原文以纯文本展示，查找命中时再展开。
  function renderInstructions(item) {
    const row = node("details", "", "instructions");
    const heading = node("summary", "");
    heading.append(icon("chevron"), node("strong", item.title));
    if (item.title.endsWith(".md")) heading.append(node("span", "会话指令", "context-source"));
    else if (item.source) heading.append(node("span", item.source, "context-source"));
    heading.append(node("span", Array.from(item.input).length.toLocaleString("en-US") + " 字符"),
      timestamp(new Date(item.timestamp), true));
    const element = node("pre", item.input);
    blocks.push({ element, text: item.input });
    row.append(heading, element);
    return row;
  }

  // 对话标题和执行过程沿用同一个身份与时间样式。
  function articleFor(item, model) {
    const user = item.role === "user";
    const article = node("article", "", user ? "user-message" : "agent-message");
    const heading = node("div", "", "author");
    if (!user) heading.append(node("span", "", "avatar"), node("strong", "Codex"));
    if (item.progress) heading.append(node("small", "进展"));
    heading.append(timestamp(new Date(item.timestamp), true));
    if (!user && model) heading.append(node("span", model, "message-model"));
    article.append(heading);
    return article;
  }

  // 保留消息中的代码块和换行，不解析外部链接。
  function appendText(parent, message) {
    let first;
    const pieces = message.text.split(/^`{3}[^\n]*\n([\s\S]*?)^`{3}[ \t]*\r?$/gm);
    pieces.forEach((piece, index) => {
      const text = piece.replace(/^\n+|\n+$/g, "");
      if (!text) return;
      const element = node(index % 2 ? "pre" : "p", text);
      first ||= element;
      blocks.push({ element, text });
      parent.append(element);
    });
    return first;
  }

  // 长输出只将前几行放入页面，展开或查找时仍可使用全文。
  function appendLog(parent, label, text, patch = false) {
    if (!text) return;
    const section = node("section", "", patch ? "log diff" : "log");
    const heading = node("span", label);
    const preview = text.slice(0, 720).split("\n", 7).join("\n");
    const element = node("pre", "");
    section.append(heading, element);
    const expand = node("button", "显示全部", "text-button");
    expand.type = "button";
    let full = preview.length === text.length;
    // 保留用户的展开选择，离开命中位置时恢复原预览。
    const reset = () => {
      const value = full ? text : preview + "…";
      if (patch) {
        element.replaceChildren();
        for (const line of value.split(/(?<=\n)/)) {
          const type = line.startsWith("+") ? "added" : line.startsWith("-") ? "removed" : "";
          element.append(node("span", line, type));
        }
      } else element.textContent = value;
      expand.hidden = false;
      expand.textContent = full ? "收起" : "显示全部";
    };
    if (!full) {
      expand.addEventListener("click", () => { full = !full; reset(); });
      section.append(expand);
    }
    reset();
    blocks.push({ element, text, reset, expand });
    parent.append(section);
  }

  // 操作标题区分失败、中断和未记录状态，参数和返回值都只是可选择的文本。
  function renderStep(step) {
    if (step.kind === "reasoning") return node("div", "推理　思考内容不可见", "reasoning");
    const row = node("details", "", "operation");
    row.dataset.status = step.status;
    const line = node("summary", "");
    const title = node("code", step.title);
    title.title = step.title;
    blocks.push({ element: title, text: step.title });
    const label = { command: "运行", tool: "调用", change: "改动", event: "事件" }[step.kind];
    line.append(node("b", label), title);
    if (step.status === "failed" || step.status === "aborted") {
      const code = step.exitCode != null ? " · exit " + step.exitCode : "";
      line.append(node("span", step.status === "aborted" ? "中断" : "失败" + code, "failure"));
    }
    const elapsed = duration(step.durationMs ?? (Date.parse(step.endedAt) - Date.parse(step.timestamp)));
    if (elapsed) line.append(node("time", elapsed));
    if (step.output) line.append(node("span", step.output.trimEnd().split("\n").length + " 行", "line-count"));
    row.append(line);
    if (step.patch || step.input || step.output) {
      line.append(icon("chevron"));
      appendLog(row, "文件差异", step.patch, true);
      if (view !== "changes") appendLog(row, "参数", step.input);
      appendLog(row, "输出", step.output);
      row.open = view === "changes";
    } else line.className = "no-detail";
    return row;
  }

  // 一轮内的中间消息跟随原始操作顺序，折起执行过程仍可直接看到最终答复。
  function renderProcess(items, start, end) {
    const run = node("details", "", "process");
    run.open = true;
    const heading = node("summary", "");
    const steps = items.filter(isCall);
    const commands = steps.filter((step) => step.kind === "command").length;
    const files = new Set(steps.filter((step) => step.status === "ok").flatMap((step) => step.files || []));
    const failed = items.filter((item) => item.status === "failed").length;
    heading.append(icon("chevron"), node("b", view === "changes" ? "文件改动" : "执行过程"));
    heading.append(node("span", steps.length + " 步"));
    if (commands) heading.append(node("span", commands + " 条命令"));
    if (files.size) heading.append(node("span", files.size + " 个文件"));
    if (failed) {
      const locate = node("button", failed + " 个失败", "failure");
      locate.type = "button";
      locate.title = "定位下一处失败";
      let next = 0;
      // 在长时间线中直接跳到出错的命令，不触发外层摘要的折叠动作。
      locate.addEventListener("click", (event) => {
        event.preventDefault();
        const row = failures[next];
        run.open = row.open = true;
        row.scrollIntoView({ block: "start" });
        next = (next + 1) % failures.length;
      });
      heading.append(locate);
    }
    const elapsed = duration(Date.parse(end) - Date.parse(start));
    if (elapsed && elapsed !== "0ms" && view === "all") heading.append(node("span", elapsed));
    const list = node("div", "", "timeline");
    const failures = [];
    for (const item of items) {
      if (item.kind) {
        const row = item.kind === "instructions" ? renderInstructions(item) : renderStep(item);
        list.append(row);
        if (item.status === "failed") failures.push(row);
      } else {
        const progress = node("div", "", "progress-note");
        progress.append(timestamp(new Date(item.timestamp), true));
        appendText(progress, item);
        list.append(progress);
      }
    }
    run.append(heading, list);
    return run;
  }

  // 目录为问题、结果各留一个跳转目标，便于跳过很长的执行记录。
  function addAnchor(turn, top, reply, items) {
    const entry = node("div", "", "outline-entry");
    const index = anchors.length;
    const question = turn.question;
    const title = question?.text.split("## My request:").at(-1).trim().slice(0, 140) || "会话记录";
    const prompt = node("button", "");
    prompt.append(node("small", String(index + 1).padStart(2, "0") + "　" +
      timestamp(new Date(question?.timestamp || items[0]?.timestamp), true).textContent), node("span", title));
    entry.append(prompt);
    // 每个目录项分别定位提问开头和答复开头。
    const jump = (target) => {
      if (narrow?.matches) toggleOutline(false);
      target.scrollIntoView({ block: "start" });
      highlight(index);
    };
    prompt.addEventListener("click", () => jump(top));
    const answer = items.findLast((item) => item.role === "assistant" && !item.progress);
    const total = items.filter(isCall).length;
    if (answer || total) {
      const summary = node("button", "", "outline-reply");
      const info = node("small", "Codex" + (total ? " · " + total + " 步" : ""));
      const failures = items.filter((item) => item.status === "failed").length;
      if (failures) info.append(node("span", " · " + failures + " 个失败", "failure"));
      summary.append(info);
      if (answer) summary.append(node("span", answer.text.slice(0, 120)));
      summary.addEventListener("click", () => jump(reply || top));
      entry.append(summary);
    }
    anchors.push({ turn, top, entry });
    $("outline-list").append(entry);
  }

  // 始终高亮当前提问，不改变正文滚动位置。
  function highlight(index) {
    if (index === currentTurn || !anchors[index]) return;
    if (anchors[currentTurn]) anchors[currentTurn].entry.dataset.current = "false";
    currentTurn = index;
    const entry = anchors[index].entry;
    entry.dataset.current = "true";
    if (!$("thread-outline").hidden) entry.scrollIntoView({ block: "nearest" });
  }

  // 目录按正文顺序排列，用二分定位当前问题，避免长会话逐项测量。
  function syncOutline() {
    if (!anchors.length) return;
    const edge = messages.getBoundingClientRect().top + 36;
    let lo = 0, hi = anchors.length;
    while (lo + 1 < hi) {
      const mid = (lo + hi) >> 1;
      if (anchors[mid].top.getBoundingClientRect().top <= edge) lo = mid;
      else hi = mid;
    }
    if (messages.scrollTop > 0 && messages.scrollTop + messages.clientHeight >= messages.scrollHeight - 2) lo = anchors.length - 1;
    highlight(lo);
  }

  // 三种视图复用同一份内存投影，切换时不重新打开或解压会话。
  function renderView() {
    blocks = [];
    marked = null;
    matchTotal = 0;
    anchors = [];
    currentTurn = -1;
    for (const name of views) $("view-" + name).setAttribute("aria-pressed", String(name === view));
    messages.replaceChildren();
    $("outline-list").replaceChildren();
    for (const turn of turns) {
      const items = turn.items.filter((item) => view === "all" ||
        (view === "chat" ? item.role === "assistant" : item.kind === "change"));
      let top, reply;
      if (turn.question && view !== "changes") {
        top = articleFor(turn.question);
        appendText(top, turn.question);
        messages.append(top);
      }
      const model = turn.question?.model || items.find((item) => item.model)?.model;
      for (let i = 0; i < items.length;) {
        const first = items[i];
        // 指令跟随原始顺序独立呈现，不挂到上一轮执行过程，也不为它生成目录项。
        if (first.kind === "instructions") {
          messages.append(renderInstructions(first));
          i++;
          continue;
        }
        const article = articleFor(first, model);
        top ||= article;
        if (view !== "chat" && (first.kind || first.progress)) {
          const begin = i;
          // 工具间的环境变化就地折叠，避免每次状态更新都割断本轮执行统计。
          while (i < items.length && (items[i].kind || items[i].progress)) i++;
          while (items[i - 1]?.kind === "instructions") i--;
          const run = items.slice(begin, i);
          const start = begin === 0 ? turn.question?.timestamp ?? first.timestamp : first.timestamp;
          const end = (items[i]?.role && items[i].timestamp) || run.at(-1).endedAt || run.at(-1).timestamp;
          if (run.some((item) => item.kind)) article.append(renderProcess(run, start, end));
          else for (const item of run) appendText(article, item);
        }
        if (items[i]?.role === "assistant") {
          const message = items[i++];
          const body = appendText(article, message);
          if (!message.progress) reply = body;
        }
        messages.append(article);
        reply ||= article;
      }
      if (top) addAnchor(turn, top, reply, items);
    }
    $("outline-count").textContent = String(anchors.length);
    $("thread-body").hidden = !messages.children.length;
    $("thread-state").hidden = !!messages.children.length;
    $("thread-status").textContent = view === "changes" ? "这段会话没有文件改动记录" : "这段会话没有可显示的对话";
    $("message-search").disabled = !turns.length;
    messages.scrollTop = 0;
    highlight(0);
    if ($("message-search").value.trim()) findText();
    else { matches = []; moveMatch(0); }
  }

  // 选中后再读取正文。快速切换或关闭时，先前请求的迟到结果不得覆盖当前页面。
  async function showThread(thread) {
    resetReader(thread, "正在读取对话…");
    const request = readRequest;
    for (const [index, button] of Array.from(list.children).entries())
      button.setAttribute("aria-pressed", String(filtered[index] === thread));
    try {
      const data = await invoke("read_history", { rolloutId: thread.rolloutId });
      if (request !== readRequest) return;
      $("thread-warning").hidden = !data.incomplete;
      if (data.cwd) $("thread-path").title = $("thread-path").textContent = data.cwd;
      turns = groupTurns(data);
      showStats(data);
      renderView();
    } catch (error) {
      if (request !== readRequest) return;
      $("thread-status").textContent = typeof error === "string" ? error : "读取失败，请刷新后重试";
    }
  }

  // 刷新重建列表与当前正文，保留仍存在的选择；列表失败不会影响密钥验证。
  async function loadThreads() {
    const request = ++listRequest;
    const previous = selected;
    resetReader(null, "正在读取本机会话…");
    $("history-refresh").disabled = true;
    $("history-warning").hidden = true;
    list.replaceChildren();
    threads = filtered = [];
    $("history-count").textContent = "";
    try {
      const data = await invoke("list_history");
      if (request !== listRequest) return;
      $("history-warning").textContent = data.warnings.join("；");
      $("history-warning").hidden = !data.warnings.length;
      threads = data.threads.map((item) => ({
        ...item,
        title: item.title || "未命名会话 · " + item.id.slice(-8),
        date: new Date(item.updatedAt),
      })).sort((a, b) => (b.date.getTime() || 0) - (a.date.getTime() || 0) || b.id.localeCompare(a.id));
      selected = previous;
      filterThreads(true);
    } catch (error) {
      if (request !== listRequest) return;
      $("thread-status").textContent = typeof error === "string" ? error : "读取列表失败，请刷新后重试";
    } finally {
      if (request === listRequest) $("history-refresh").disabled = false;
    }
  }

  // 离开命中项后恢复预览，避免一次搜索展开所有命令的大段输出。
  function clearMark() {
    if (marked?.reset) marked.reset();
    else if (marked) marked.element.textContent = marked.text;
    marked = null;
  }

  // 只为当前段落创建高亮节点。超长输出即使命中数万次也只标记当前位置。
  function moveMatch(step) {
    clearMark();
    if (matchTotal) {
      cursor = (cursor + step + matchTotal) % matchTotal;
      const { block, start, offsets } = matches.find((hit) => hit.start + hit.offsets.length > cursor);
      const { element, text, expand } = block;
      marked = block;
      if (expand) expand.hidden = true;
      const index = cursor - start;
      const length = $("message-search").value.trim().length;
      const begin = offsets.length > 128 ? index : 0;
      const end = offsets.length > 128 ? index + 1 : offsets.length;
      let last = 0, current;
      element.replaceChildren();
      for (let n = begin; n < end; n++) {
        const offset = offsets[n];
        const mark = node("mark", text.slice(offset, offset + length));
        element.append(document.createTextNode(text.slice(last, offset)), mark);
        if (n === index) current = mark;
        last = offset + length;
      }
      element.append(document.createTextNode(text.slice(last)));
      current.className = "current-match";
      // 命中可能在两层折叠的命令输出内，先展开再滚动到原文。
      for (let parent = element.parentElement; parent; parent = parent.parentElement) {
        if (parent.tagName === "DETAILS") parent.open = true;
      }
      current.scrollIntoView({ block: "center" });
    }
    $("match-count").textContent = !$("message-search").value.trim() ? "" :
      matchTotal ? (cursor + 1) + "/" + matchTotal : "无匹配";
    $("match-prev").hidden = $("match-next").hidden = matchTotal < 2;
  }

  // 在原文中检索普通文本，避免大小写转换改变 Unicode 字符长度导致索引错位。
  function findText() {
    const term = $("message-search").value.trim();
    cursor = matchTotal = 0;
    matches = [];
    if (term) {
      const pattern = new RegExp(term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "giu");
      for (const block of blocks) {
        const offsets = [];
        let match;
        while ((match = pattern.exec(block.text))) offsets.push(match.index);
        if (offsets.length) matches.push({ block, start: matchTotal, offsets });
        matchTotal += offsets.length;
      }
    }
    moveMatch(0);
  }

  // 使用全窗口原生对话框隔离配置交互，返回时保留草稿和原验证状态。
  function openHistory() {
    dialog.showModal();
    $("thread-search").focus();
    loadThreads();
  }

  $("open-history").addEventListener("click", openHistory);
  $("history-nav").addEventListener("click", openHistory);
  $("history-back").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => {
    ++listRequest;
    resetReader(null, "");
    list.replaceChildren();
    threads = filtered = [];
    $("thread-search").value = "";
    scope = "all";
    view = "all";
    toggleOutline(!narrow?.matches);
    $(verified ? "history-nav" : "open-history").focus();
  });
  $("history-refresh").addEventListener("click", loadThreads);
  $("thread-search").addEventListener("input", () => filterThreads());
  for (const name of filters) $("filter-" + name).addEventListener("click", () => {
    scope = name;
    filterThreads(true);
  });
  list.addEventListener("scroll", () => {
    if (list.scrollTop + list.clientHeight >= list.scrollHeight - 180) appendThreads();
  });
  $("thread-toggle").addEventListener("click", () => toggleList($("thread-sidebar").hidden));
  $("outline-toggle").addEventListener("click", () => toggleOutline($("thread-outline").hidden));
  toggleOutline(!narrow?.matches);
  narrow?.addEventListener("change", () => toggleOutline(!narrow.matches));
  messages.addEventListener("scroll", syncOutline);
  for (const name of views) $("view-" + name).addEventListener("click", () => {
    if (view === name || !turns.length) return;
    const previous = messages.scrollTop > 0 && anchors[currentTurn]?.turn;
    view = name;
    renderView();
    const target = anchors.find((anchor) => anchor.turn === previous);
    if (target && !matchTotal) target.top.scrollIntoView({ block: "start" });
  });
  $("search-toggle").addEventListener("click", () => toggleFind($("thread-find").hidden));
  $("message-search").addEventListener("input", findText);
  $("match-prev").addEventListener("click", () => moveMatch(-1));
  $("match-next").addEventListener("click", () => moveMatch(1));
  dialog.addEventListener("keydown", (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
      event.preventDefault();
      toggleFind(true);
    } else if (event.key === "Escape" && !$("thread-find").hidden) {
      event.preventDefault();
      toggleFind(false);
    } else if (event.target === $("message-search") && event.key === "Enter") {
      event.preventDefault();
      moveMatch(event.shiftKey ? -1 : 1);
    }
  });
})();
