"use strict";
let updateInfo = null;
let checkingUpdate = false;

// 软件更新不依赖 Key 验证，但替换程序期间禁止配置和会话操作。
window.renderUpdaterAccess = function renderUpdaterAccess() {
  $("check-update").disabled = busy || checkingUpdate;
  $("install-update").disabled = busy || checkingUpdate || !updateInfo;
};

// 更新反馈独立于配置反馈，检查失败不会阻塞原有功能。
function updateMessage(text, tone = "") {
  $("update-status").textContent = text;
  $("update-status").dataset.tone = tone;
}

// 启动和手动检查共用同一路径，失败后可以重新检查。
async function checkUpdate() {
  if (checkingUpdate) return;
  checkingUpdate = true;
  updateInfo = null;
  $("install-update").hidden = true;
  window.renderUpdaterAccess();
  updateMessage("正在检查更新…");
  try {
    updateInfo = await invoke("check_update");
    updateMessage(updateInfo
      ? "发现新版本 " + updateInfo.version + "，更新仅重启本应用，不影响 Codex 会话。"
      : "已是最新版本");
    $("install-update").hidden = !updateInfo;
  } catch (error) {
    updateMessage(typeof error === "string" ? error : error.message, "error");
  } finally {
    checkingUpdate = false;
    window.renderUpdaterAccess();
  }
}

// 用户点击后才下载和安装；失败保留更新入口，后台检查不会触发安装。
async function installUpdate() {
  if (busy || checkingUpdate || !updateInfo) return;
  busy = true;
  $("open-history").disabled = true;
  renderAccess();
  updateMessage("准备下载 " + updateInfo.version + "…");
  let receiving = true;
  try {
    const channel = new window.__TAURI__.core.Channel();
    channel.onmessage = (progress) => {
      if (!receiving) return;
      if (progress.stage === "downloading") {
        const size = progress.total > 0
          ? Math.min(100, Math.floor(progress.downloaded / progress.total * 100)) + "%"
          : (progress.downloaded / 1024 / 1024).toFixed(1) + " MB";
        updateMessage("正在下载更新 · " + size);
      } else if (progress.stage === "verifying") {
        updateMessage("正在校验更新签名…");
      } else if (progress.stage === "installing") {
        updateMessage("正在安装，即将重启 Codex Rrelay…");
      }
    };
    await invoke("install_update", { onProgress: channel });
    // 成功后保持禁用，等待安装器或本机后端重启，避免再次触发安装。
  } catch (error) {
    busy = false;
    $("open-history").disabled = false;
    renderAccess();
    updateMessage(typeof error === "string" ? error : error.message, "error");
  } finally {
    receiving = false;
  }
}

$("check-update").addEventListener("click", () => { if (!busy) checkUpdate(); });
$("install-update").addEventListener("click", installUpdate);
// 与配置启动并行；启动检查不等待网络上的 Key 验证，也不锁定配置控件。
checkUpdate();
