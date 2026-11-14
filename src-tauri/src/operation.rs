use crate::config::atomic_write;
use serde::Serialize;
use std::{fs, path::Path};
use tauri::ipc::Channel;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    /// 当前步骤的用户可读名称。
    label: String,
    /// pending、running、success、failed 或 skipped。
    status: String,
    /// 已完成内容或失败、跳过原因。
    detail: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// 操作名称。
    title: String,
    /// 整体执行状态。
    state: String,
    /// 已完成步骤的百分比，不代表剩余时间。
    percent: usize,
    /// 按执行顺序展示的步骤。
    steps: Vec<Step>,
    /// 当前进度、成功结果或具体错误。
    message: String,
    /// 本次操作的本机诊断文件。
    log_path: String,
    /// 诊断写入失败不会改变实际业务提交结果。
    log_warning: Option<String>,
}

pub struct Progress {
    /// 当前操作状态，不含配置、密钥或聊天正文。
    snapshot: Snapshot,
    /// 本次调用独占的界面进度通道。
    channel: Channel<Snapshot>,
}

impl Progress {
    // 在执行前建立私有诊断文件，确保失败也能定位具体步骤。
    pub fn new(
        data_dir: &Path,
        title: &str,
        labels: &[&str],
        channel: Channel<Snapshot>,
    ) -> Result<Self, String> {
        let directory = data_dir.join("operation-logs");
        fs::create_dir_all(&directory).map_err(|_| "无法创建本机诊断目录，操作尚未开始")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
                .map_err(|_| "无法保护本机诊断目录，操作尚未开始")?;
        }
        let log = tempfile::Builder::new()
            .prefix("operation-")
            .suffix(".json")
            .tempfile_in(directory)
            .map_err(|_| "无法建立本机诊断文件，操作尚未开始")?;
        let snapshot = Snapshot {
            title: title.into(),
            state: "running".into(),
            percent: 0,
            steps: labels
                .iter()
                .map(|label| Step {
                    label: (*label).into(),
                    status: "pending".into(),
                    detail: String::new(),
                })
                .collect(),
            message: "准备开始".into(),
            log_path: log.path().to_string_lossy().into(),
            log_warning: None,
        };
        let (file, path) = log.keep().map_err(|_| "无法保留本机诊断记录")?;
        drop(file);
        atomic_write(
            &path,
            &serde_json::to_vec_pretty(&snapshot).map_err(|_| "无法生成本机诊断记录")?,
        )?;
        let mut progress = Self { snapshot, channel };
        progress.publish();
        Ok(progress)
    }

    // 将上一运行步骤标为成功，并开始下一步骤。
    pub fn step(&mut self, index: usize, detail: &str) {
        self.finish_running();
        self.snapshot.steps[index].status = "running".into();
        self.snapshot.steps[index].detail = detail.into();
        self.snapshot.message = detail.into();
        self.update_percent();
        self.publish();
    }

    // 明确记录无需执行的步骤，避免将跳过显示为已经执行。
    pub fn skip(&mut self, index: usize, detail: &str) {
        self.finish_running();
        self.snapshot.steps[index].status = "skipped".into();
        self.snapshot.steps[index].detail = detail.into();
        self.snapshot.message = detail.into();
        self.update_percent();
        self.publish();
    }

    // 记录成功或失败终态，失败后剩余步骤保持未执行。
    pub fn finish<T>(&mut self, result: &Result<T, String>, success: &str) {
        match result {
            Ok(_) => {
                self.finish_running();
                self.snapshot.state = "success".into();
                self.snapshot.message = success.into();
                self.update_percent();
            }
            Err(error) => {
                self.snapshot.state = "failed".into();
                self.snapshot.message = error.clone();
                for step in &mut self.snapshot.steps {
                    if step.status == "running" {
                        step.status = "failed".into();
                        step.detail = error.clone();
                    } else if step.status == "pending" {
                        step.status = "skipped".into();
                        step.detail = "前置步骤失败，未执行".into();
                    }
                }
            }
        }
        self.publish();
    }

    // 只完成实际进入的步骤，不推测后续操作结果。
    fn finish_running(&mut self) {
        for step in &mut self.snapshot.steps {
            if step.status == "running" {
                step.status = "success".into();
            }
        }
    }

    // 按完成或主动跳过的步骤计算进度，失败时不调用。
    fn update_percent(&mut self) {
        let completed = self
            .snapshot
            .steps
            .iter()
            .filter(|step| matches!(step.status.as_str(), "success" | "skipped"))
            .count();
        self.snapshot.percent = completed * 100 / self.snapshot.steps.len().max(1);
    }

    // 先保存脱敏状态再通知界面，界面断开不打断已经开始的事务。
    fn publish(&mut self) {
        let result = serde_json::to_vec_pretty(&self.snapshot)
            .map_err(|_| "无法序列化诊断状态".to_string())
            .and_then(|bytes| atomic_write(Path::new(&self.snapshot.log_path), &bytes));
        if let Err(error) = result {
            self.snapshot.log_warning = Some(format!("诊断记录保存失败：{error}"));
            eprintln!("诊断记录保存失败：{error}");
        }
        if self.channel.send(self.snapshot.clone()).is_err() {
            eprintln!("进度通道已断开，操作结果保留在本机诊断文件中");
        }
    }
}
