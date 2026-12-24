//! 仅处理模型列表的只读请求，验证和保存仍由调用方负责。
use std::error::Error;
use std::future::Future;
use std::io::{self, ErrorKind};
use std::net::IpAddr;
use std::time::Duration;
use tokio::time::{sleep_until, Instant};

const TIMEOUT: &str = "连接超时，请检查公司网络或 VPN 后重试";
const LOCAL_ACCESS: &str = "内网连接失败。请确认已连接公司网络，并在「系统设置 → 隐私与安全性 → 本地网络」允许 Codex Rrelay 后重新验证。";

// 只有建立内网连接时的短暂失败可以等待；收到响应后不能重复提交验证。
#[derive(Debug, PartialEq)]
enum Failure {
    LocalNetwork,
    Stop(&'static str),
}

// 只判断地址本身，不额外查询 DNS，也不改变系统代理或路由。
fn local_address(host: &str) -> bool {
    match host.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => ip.is_unique_local() || ip.is_unicast_link_local(),
        Err(_) => host.ends_with(".local"),
    }
}

// 区分系统返回的网络错误与握手失败，不向界面回传 URL、请求头或底层错误原文。
fn connection_failure(url: &reqwest::Url, kind: Option<ErrorKind>) -> Failure {
    let mac_lan = cfg!(target_os = "macos") && url.host_str().is_some_and(local_address);
    match kind {
        Some(ErrorKind::ConnectionRefused) => {
            Failure::Stop("服务拒绝连接，请检查端口和服务是否已启动")
        }
        // 本地网络许可刷新期间，macOS 会暂报无路由；明确拒绝权限时直接提示用户。
        Some(ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable) if mac_lan => {
            Failure::LocalNetwork
        }
        Some(ErrorKind::PermissionDenied) if mac_lan => Failure::Stop(LOCAL_ACCESS),
        Some(ErrorKind::PermissionDenied) => Failure::Stop("系统阻止了连接，请检查网络访问权限"),
        Some(
            ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown,
        ) => Failure::Stop("无法到达服务，请检查公司网络或 VPN"),
        _ if url.scheme() == "https" => {
            Failure::Stop("无法建立 HTTPS 连接，请检查服务地址、网络和证书")
        }
        _ => Failure::Stop("无法连接服务，请检查地址和网络"),
    }
}

// reqwest 将系统连接错误包在多层来源中；不依据系统语言匹配错误文案。
fn classify(error: reqwest::Error) -> Failure {
    if error.is_timeout() {
        return Failure::Stop(TIMEOUT);
    }
    let Some(url) = error.url().filter(|_| error.is_connect()) else {
        return Failure::Stop("模型请求失败，请检查服务和网络后重试");
    };
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(io) = cause.downcast_ref::<io::Error>() {
            return connection_failure(url, Some(io.kind()));
        }
        source = cause.source();
    }
    connection_failure(url, None)
}

// macOS 刷新本地网络许可有时超过十秒。短暂失败先快速恢复，随后拉开间隔，共用原有的 20 秒预算。
async fn with_local_retry<T, F: Future<Output = Result<T, Failure>>>(
    mut send: impl FnMut(Duration) -> F,
) -> Result<T, String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut delays = [1, 2, 4, 5, 5].into_iter().map(Duration::from_secs);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(TIMEOUT.into());
        }
        match send(remaining).await {
            Ok(response) => return Ok(response),
            Err(Failure::Stop(message)) => return Err(message.into()),
            Err(Failure::LocalNetwork) => {
                let delay = delays.next().ok_or(LOCAL_ACCESS)?;
                let retry_at = Instant::now() + delay;
                sleep_until(retry_at.min(deadline)).await;
            }
        }
    }
}

// 全程固定用户所选地址；不跟随跳转，HTTP 鉴权失败、限流和服务异常均直接返回。
pub(super) async fn request_models(
    base_url: &str,
    api_key: &str,
) -> Result<reqwest::Response, String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "无法创建网络客户端")?;
    let endpoint = format!("{base_url}/models");
    let response = with_local_retry(|remaining| {
        let request = client
            .get(&endpoint)
            .bearer_auth(api_key)
            .timeout(remaining);
        async move { request.send().await.map_err(classify) }
    })
    .await?;
    let status = response.status().as_u16();
    match status {
        200..=299 => Ok(response),
        401 | 403 => Err(format!(
            "Key 验证失败（HTTP {status}），请检查 Key 和服务权限"
        )),
        429 => Err("服务请求过多（HTTP 429），请稍后重试".into()),
        500..=599 => Err(format!("服务暂时不可用（HTTP {status}），请稍后重试")),
        _ => Err(format!("模型接口返回 HTTP {status}，请检查服务地址")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::ready;

    // 用独立虚拟时钟覆盖真实的重试时间窗，不让测试等待系统权限或依赖本机网络。
    fn run<T>(task: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(task)
    }

    // 内网权限的短暂不可用和端口关闭必须分开处理，公网及回环地址不走 macOS 权限重试。
    #[test]
    fn only_lan_connection_errors_can_wait_for_local_permission() {
        for host in [
            "192.168.6.97",
            "172.18.88.3",
            "10.0.0.1",
            "[fd00::1]",
            "server.local",
        ] {
            let url = reqwest::Url::parse(&format!("http://{host}/v1/models")).unwrap();
            for kind in [ErrorKind::HostUnreachable, ErrorKind::NetworkUnreachable] {
                assert_eq!(
                    connection_failure(&url, Some(kind)) == Failure::LocalNetwork,
                    cfg!(target_os = "macos")
                );
            }
            for kind in [
                ErrorKind::ConnectionRefused,
                ErrorKind::NetworkDown,
                ErrorKind::PermissionDenied,
            ] {
                assert_ne!(connection_failure(&url, Some(kind)), Failure::LocalNetwork);
            }
            assert_ne!(connection_failure(&url, None), Failure::LocalNetwork);
        }
        for host in ["127.0.0.1", "[::1]", "api.example.org", "192.0.2.1"] {
            assert!(!local_address(host));
        }
    }

    // 复现换包后第十一秒才恢复路由的情况，恢复后沿用剩余预算成功完成验证。
    #[test]
    fn temporary_lan_failure_recovers_once() {
        let mut budgets = Vec::new();
        let response = run(with_local_retry(|remaining| {
            budgets.push(remaining);
            ready(if remaining > Duration::from_secs(9) {
                Err(Failure::LocalNetwork)
            } else {
                Ok("models")
            })
        }));
        assert_eq!(response.unwrap(), "models");
        assert_eq!(budgets[0], Duration::from_secs(20));
        assert_eq!(
            budgets
                .iter()
                .filter(|budget| **budget <= Duration::from_secs(9))
                .count(),
            1
        );
        assert!(budgets.windows(2).all(|pair| pair[1] < pair[0]));
    }

    // 权限一直不可用时停止并告知设置入口；超时等确定性错误不能继续请求。
    #[test]
    fn persistent_lan_failure_stops_with_guidance() {
        let mut calls = 0;
        let result = run(with_local_retry(|_| {
            calls += 1;
            ready(Err::<(), _>(Failure::LocalNetwork))
        }));
        assert_eq!(calls, 6);
        assert!(result.unwrap_err().contains("隐私与安全性 → 本地网络"));
        calls = 0;
        let result = run(with_local_retry(|_| {
            calls += 1;
            ready(Err::<(), _>(Failure::Stop(TIMEOUT)))
        }));
        assert_eq!(calls, 1);
        assert_eq!(result.unwrap_err(), TIMEOUT);
    }

    // 当前尝试已用完预算时，不再发出下一次连接。
    #[test]
    fn slow_connect_cannot_restart_the_timeout() {
        let mut calls = 0;
        let result = run(with_local_retry(|_| {
            calls += 1;
            async {
                tokio::time::sleep(Duration::from_millis(19_500)).await;
                Err::<(), _>(Failure::LocalNetwork)
            }
        }));
        assert_eq!(calls, 1);
        assert_eq!(result.unwrap_err(), TIMEOUT);
    }
}
