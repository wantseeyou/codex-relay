#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::Command;

// 识别官方客户端、CLI 和独立会话服务的发行文件名，排除本配置工具。
#[cfg(any(target_os = "macos", test))]
fn is_session_writer(name: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    matches!(name, "codex" | "Codex")
        || name == "codex-app-server"
        || name.starts_with("codex-app-server-")
        || name.starts_with("codex-aarch64-")
        || name.starts_with("codex-x86_64-")
}

pub struct Client {
    /// macOS bundle 路径或 Windows 应用启动信息。
    target: String,
}

#[cfg(target_os = "macos")]
impl Client {
    // 优先选择正在运行的客户端，再查找标准安装目录。
    pub fn discover() -> Result<Self, String> {
        let user_apps = dirs::home_dir()
            .ok_or("无法确定用户目录")?
            .join("Applications");
        let paths: Vec<_> = [
            PathBuf::from("/Applications/Codex.app"),
            user_apps.join("Codex.app"),
            PathBuf::from("/Applications/ChatGPT.app"),
            user_apps.join("ChatGPT.app"),
        ]
        .into_iter()
        .filter(|path| path.join("Contents/Info.plist").is_file())
        .collect();
        if paths.is_empty() {
            return Err("未找到 Codex 或 ChatGPT，请安装到 Applications 后重试".into());
        }
        let output = Command::new("/usr/bin/osascript")
            .args([
                "-l",
                "JavaScript",
                "-e",
                include_str!("../scripts/quit-macos.js"),
                "--",
                "discover",
            ])
            .args(&paths)
            .output()
            .map_err(|_| "无法识别客户端")?;
        if !output.status.success() {
            return Err("无法识别客户端".into());
        }
        Ok(Self {
            target: String::from_utf8_lossy(&output.stdout).trim().into(),
        })
    }

    // 正常退出并确认客户端及其会话服务已停止，超时不修改配置。
    pub fn stop(&self) -> Result<bool, String> {
        let state = self.state("stop").map_err(|_| {
            "客户端未在 20 秒内正常退出，配置和会话尚未修改；请结束任务后重试".to_string()
        })?;
        self.wait_for_services()?;
        Ok(state != "not_running")
    }

    // 等待应用目录内的会话服务退出，不将常驻崩溃报告程序当作客户端。
    fn wait_for_services(&self) -> Result<(), String> {
        let root = std::fs::canonicalize(&self.target).map_err(|_| "无法定位客户端")?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let output = Command::new("/bin/ps")
                .args(["-axo", "comm="])
                .output()
                .map_err(|_| "无法检查客户端后台服务")?;
            if !output.status.success() {
                return Err("无法检查客户端后台服务".into());
            }
            let alive = String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                let path = std::path::Path::new(line.trim());
                path.starts_with(&root)
                    && !path.file_name().is_some_and(|name| {
                        name == "browser_crashpad_handler" || name == "chrome_crashpad_handler"
                    })
            });
            if !alive {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                return Err("客户端后台服务仍在运行，配置和会话尚未修改；请完全退出后重试".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }

    // 会话迁移与登录恢复前检查写入进程；仅使用 CLI 时不要求安装桌面版。
    pub fn ensure_no_session_writers() -> Result<(), String> {
        let output = Command::new("/bin/ps")
            .args(["-axo", "comm="])
            .output()
            .map_err(|_| "无法检查其他 Codex 进程")?;
        if !output.status.success() {
            return Err("无法检查其他 Codex 进程".into());
        }
        if String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            std::path::Path::new(line.trim())
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_session_writer)
        }) {
            return Err(
                "还有 Codex 命令行或编辑器后端在运行，请关闭后再应用；配置和会话尚未修改".into(),
            );
        }
        Ok(())
    }

    // 打开同一个客户端并确认它已进入运行状态。
    pub fn start(&self) -> Result<(), String> {
        let status = Command::new("/usr/bin/open")
            .arg("-a")
            .arg(&self.target)
            .status()
            .map_err(|_| "无法启动客户端")?;
        if !status.success() {
            return Err("客户端启动失败，请手动打开".into());
        }
        self.state("started")
            .map(|_| ())
            .map_err(|_| "客户端已收到启动请求，但尚未确认运行，请手动检查".into())
    }

    // 通过 AppKit 读取实时应用状态，路径仅作为参数传递。
    fn state(&self, action: &str) -> Result<String, String> {
        let output = Command::new("/usr/bin/osascript")
            .args([
                "-l",
                "JavaScript",
                "-e",
                include_str!("../scripts/quit-macos.js"),
                "--",
                action,
                &self.target,
            ])
            .output()
            .map_err(|_| "无法调用系统应用服务")?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().into())
        } else {
            Err("客户端状态检查失败".into())
        }
    }
}

#[cfg(target_os = "windows")]
impl Client {
    // 记录已注册应用身份或实际运行路径，关闭后仍可启动同一客户端。
    pub fn discover() -> Result<Self, String> {
        Ok(Self {
            target: Self::command("discover", "")?,
        })
    }

    // 先请求正常退出，再按原句柄结束残留进程，确认停止后才允许修改会话。
    pub fn stop(&self) -> Result<bool, String> {
        match Self::command("stop", &self.target)?.as_str() {
            "stopped" => Ok(true),
            "not_running" => Ok(false),
            _ => Err("客户端退出状态无效，配置和会话尚未修改".into()),
        }
    }

    // 进程检查不依赖安装路径，也不会启动或关闭客户端。
    pub fn ensure_no_session_writers() -> Result<(), String> {
        Self::command("quiescent", "").map(|_| ())
    }

    // 使用先前记录的身份启动客户端并等待进程出现。
    pub fn start(&self) -> Result<(), String> {
        Self::command("start", &self.target).map(|_| ())
    }

    // 使用临时脚本与独立参数调用 PowerShell，避免插值执行路径内容。
    fn command(action: &str, target: &str) -> Result<String, String> {
        use std::os::windows::process::CommandExt;
        let dir = tempfile::tempdir().map_err(|_| "无法创建客户端控制脚本")?;
        let script = dir.path().join("client.ps1");
        std::fs::write(&script, include_bytes!("../scripts/restart-windows.ps1"))
            .map_err(|_| "无法保存客户端控制脚本")?;
        std::fs::write(
            dir.path().join("windows-client.cs"),
            include_bytes!("../scripts/windows-client.cs"),
        )
        .map_err(|_| "无法保存 Windows 原生客户端控制代码")?;
        let target_file = dir.path().join("target.json");
        std::fs::write(&target_file, target).map_err(|_| "无法保存客户端启动信息")?;
        let output = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script)
            .args(["-Action", action, "-TargetFile"])
            .arg(&target_file)
            .creation_flags(0x08000000)
            .output()
            .map_err(|_| "无法启动 Windows 应用控制服务")?;
        if !output.status.success() {
            let message = match action {
                "stop" => "客户端未能正常退出，配置和会话尚未修改；请结束任务后重试",
                "start" => "客户端启动未确认，请手动打开 Codex",
                "quiescent" => {
                    "还有 Codex 命令行或编辑器后端在运行，请关闭后再应用；配置和会话尚未修改"
                }
                _ => "未找到已安装的 Codex 或 ChatGPT",
            };
            let report = String::from_utf8_lossy(&output.stdout);
            let detail = serde_json::from_str::<serde_json::Value>(report.trim())
                .ok()
                .and_then(|report| {
                    let error = report.get("error")?.as_str()?;
                    Some(
                        match report.get("code").and_then(serde_json::Value::as_i64) {
                            Some(code) => format!("{error}；错误码：{code}"),
                            None => error.into(),
                        },
                    )
                })
                .unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).trim().into());
            if detail.contains("run the configurator without administrator privileges") {
                return Err(format!(
                    "Windows 未允许管理员身份激活 MSIX 客户端，请退出本工具并以普通权限重新打开（{detail}）"
                ));
            }
            if detail.contains("MSIX activation timed out") {
                return Err(format!(
                    "Windows 注册应用激活在 20 秒内未响应，请检查 Codex 是否挂起后重试（{detail}）"
                ));
            }
            return Err(format!("{message}（Windows {action}：{detail}）"));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().into())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl Client {
    // 明确提示不支持的目标平台。
    pub fn discover() -> Result<Self, String> {
        Err("仅支持 Windows 和 macOS".into())
    }
    // 不在未知平台上执行退出操作。
    pub fn stop(&self) -> Result<bool, String> {
        Err("不支持的平台".into())
    }
    // 不允许未知平台写入会话。
    pub fn ensure_no_session_writers() -> Result<(), String> {
        Err("不支持的平台".into())
    }
    // 不在未知平台上执行启动操作。
    pub fn start(&self) -> Result<(), String> {
        Err("不支持的平台".into())
    }
}
