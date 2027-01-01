"use strict";

const updateInterval = 30 * 60 * 1000;
const retryMinutes = 5;
const idleCheckInterval = 2000;
let updateTimer;
let updating = false;

// 网络阶段允许继续使用配置和阅读器，只有安装时才独占窗口。
window.renderUpdaterAccess = function renderUpdaterAccess() {
  $("check-update").disabled = busy || updating;
};

// 更新反馈独立于配置反馈，检查失败不会阻塞原有功能。
function updateMessage(text, tone = "") {
  if ($("update-status").textContent === text && $("update-status").dataset.tone === tone) return;
  $("update-status").textContent = text;
  $("update-status").dataset.tone = tone;
}

// 下载结束后仍有签名校验，只有后端返回已备好的版本才可进入安装。
function showUpdateProgress(progress) {
  if (progress.stage === "verifying") {
    updateMessage("正在校验更新签名…");
  } else if (progress.stage === "downloading") {
    const size = progress.total > 0
      ? Math.min(100, Math.floor(progress.downloaded / progress.total * 100)) + "%"
      : (progress.downloaded / 1024 / 1024).toFixed(1) + " MB";
    updateMessage(progress.downloaded ? "正在下载更新 · " + size : "正在下载更新…");
  }
}

// 仅在已有安装包时等待空闲。检查与加锁之间不让出执行权，防止新操作插入。
async function installWhenIdle(version) {
  while (true) {
    let waitFor;
    if (busy || document.querySelector("dialog[open]")) waitFor = "操作结束";
    else if (recoveryPending) waitFor = "恢复未完成的操作";
    else if (hasUnsavedChanges()) waitFor = "保存或撤销修改";
    else break;
    updateMessage(version + " 已就绪，" + waitFor + "后自动安装。");
    await new Promise((resolve) => window.setTimeout(resolve, idleCheckInterval));
  }
  busy = true;
  $("open-history").disabled = true;
  renderAccess();
  updateMessage("正在安装 " + version + "，即将重启 Codex Rrelay…");
  try {
    await invoke("install_update");
    // 成功后保持锁定，等待本机安装器重启 Relay。
  } catch (error) {
    busy = false;
    $("open-history").disabled = false;
    renderAccess();
    throw error;
  }
}

// 启动、恢复联网、定时和手动检查共享一次更新流程，不依赖公司服务或 Key。
async function checkUpdate() {
  if (updating) return;
  updating = true;
  window.clearTimeout(updateTimer);
  window.renderUpdaterAccess();
  updateMessage("正在检查更新…");
  let delay = updateInterval;
  let receiving = true;
  try {
    const channel = new window.__TAURI__.core.Channel();
    channel.onmessage = (progress) => {
      if (receiving) showUpdateProgress(progress);
    };
    const update = await invoke("check_update", { onProgress: channel });
    receiving = false;
    if (update) {
      await installWhenIdle(update.version);
      return;
    }
    updateMessage("已是最新版本");
  } catch (error) {
    receiving = false;
    delay = retryMinutes * 60 * 1000;
    const detail = typeof error === "string" ? error : error.message;
    updateMessage(detail + "。" + retryMinutes + " 分钟后自动重试。", "error");
  }
  updating = false;
  window.renderUpdaterAccess();
  updateTimer = window.setTimeout(checkUpdate, delay);
}

$("check-update").addEventListener("click", checkUpdate);
window.addEventListener("online", checkUpdate);
checkUpdate();
