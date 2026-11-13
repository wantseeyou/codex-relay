#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::process::Command;

// 向标准应用目录中的客户端发送正常退出请求，不强制终止任务。
#[cfg(target_os = "macos")]
pub fn restart() -> Result<String, String> {
    use std::path::PathBuf;
    let user_apps = dirs::home_dir()
        .ok_or("无法确定用户目录")?
        .join("Applications");
    let candidates = [
        PathBuf::from("/Applications/Codex.app"),
        user_apps.join("Codex.app"),
        PathBuf::from("/Applications/ChatGPT.app"),
        user_apps.join("ChatGPT.app"),
    ];
    let path = candidates
        .into_iter()
        .find(|path| path.join("Contents/Info.plist").is_file())
        .ok_or("未找到 Codex 或 ChatGPT，请安装到 Applications 后重试，或手动重启")?;
    let output = Command::new("/usr/bin/osascript")
        .args([
            "-l",
            "JavaScript",
            "-e",
            include_str!("../scripts/quit-macos.js"),
            "--",
        ])
        .arg(&path)
        .output()
        .map_err(|_| "无法请求客户端退出")?;
    if !output.status.success() {
        return Err("客户端未能在 20 秒内正常退出，请结束任务并手动退出后重试".into());
    }
    let output = Command::new("/usr/bin/open")
        .arg("-a")
        .arg(&path)
        .output()
        .map_err(|_| "无法启动客户端")?;
    if !output.status.success() {
        return Err("客户端启动失败，请手动打开".into());
    }
    Ok(format!(
        "已请求启动 {}",
        path.file_stem().unwrap_or_default().to_string_lossy()
    ))
}

// 使用已注册的 Windows 应用身份或运行路径重启客户端。
#[cfg(target_os = "windows")]
pub fn restart() -> Result<String, String> {
    use std::{io::Write, os::windows::process::CommandExt, process::Stdio};
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "-"])
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "无法启动 Windows 应用控制服务")?;
    child
        .stdin
        .take()
        .ok_or("无法发送重启指令")?
        .write_all(include_bytes!("../scripts/restart-windows.ps1"))
        .map_err(|_| "发送重启指令失败")?;
    let output = child.wait_with_output().map_err(|_| "无法获取重启结果")?;
    if !output.status.success() {
        return Err(
            "无法正常重启：请确认已安装 Codex、结束正在执行的任务，并手动退出后重试".into(),
        );
    }
    Ok("已请求启动 Codex".into())
}

// 明确提示首版不支持的平台。
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn restart() -> Result<String, String> {
    Err("首版仅支持 Windows 和 macOS 重启".into())
}
