//! 读取 Windows 系统（IE/WinINET）代理设置。
//!
//! Tauri 的 HTTP 插件走 Rust 侧 reqwest，不会读取系统代理设置，而 WebView2 会。
//! 用户开启代理（Clash、v2ray 等）后，软件内的请求仍按直连发出，一旦直连受限，
//! 就会表现为「接口获取失败」。这里把系统代理读出来交给前端，由前端在请求时显式带上，
//! 让软件内的网络行为与浏览器保持一致。

use serde::Serialize;

/// 当前用户系统代理设置
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemProxyInfo {
    /// 系统代理开关（注册表 ProxyEnable）
    pub enabled: bool,
    /// 规范化后的代理地址，如 `http://127.0.0.1:7897`；无可用地址时为 None
    pub server: Option<String>,
    /// PAC 脚本地址；本应用不解析 PAC，仅用于向用户说明当前是「脚本模式」
    pub auto_config_url: Option<String>,
}

const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

impl SystemProxyInfo {
    fn disabled() -> Self {
        Self {
            enabled: false,
            server: None,
            auto_config_url: None,
        }
    }
}

/// 把注册表里的 `ProxyServer` 规范成带协议的地址。
///
/// 注册表有两种写法：
/// - `127.0.0.1:7897`
/// - `http=127.0.0.1:7897;https=127.0.0.1:7897;socks=127.0.0.1:7898`
///
/// HTTP 插件只支持 http 代理，因此按 https → http → 首个可用项的顺序取值；
/// 只有 socks 项时返回 None（宁可不走代理，也不把一个用不了的地址交给上层）。
fn normalize_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let pick_scheme = |scheme: &str| -> Option<String> {
        trimmed
            .split(';')
            .filter_map(|entry| entry.split_once('='))
            .find(|(name, value)| {
                name.trim().eq_ignore_ascii_case(scheme) && !value.trim().is_empty()
            })
            .map(|(_, value)| value.trim().to_string())
    };

    let candidate = if trimmed.contains('=') {
        // 只认 http/https 项：socks 项交给 reqwest 也用不了，宁可退回直连
        pick_scheme("https").or_else(|| pick_scheme("http"))?
    } else {
        trimmed.to_string()
    };

    let lower = candidate.to_ascii_lowercase();
    if lower.starts_with("socks") {
        return None;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(candidate);
    }
    Some(format!("http://{candidate}"))
}

#[cfg(windows)]
fn read_system_proxy() -> SystemProxyInfo {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey(INTERNET_SETTINGS) {
        Ok(key) => key,
        Err(error) => {
            log::debug!("[SystemProxy] 读取系统代理失败: {error}");
            return SystemProxyInfo::disabled();
        }
    };

    // ProxyEnable 一般是 DWORD，个别工具有写字符串的情况，两种都兼容
    let enabled = key
        .get_value::<u32, _>("ProxyEnable")
        .map(|value| value != 0)
        .unwrap_or_else(|_| {
            key.get_value::<String, _>("ProxyEnable")
                .map(|value| {
                    let value = value.trim().to_ascii_lowercase();
                    value == "1" || value == "true"
                })
                .unwrap_or(false)
        });
    let server = key
        .get_value::<String, _>("ProxyServer")
        .ok()
        .and_then(|raw| normalize_proxy_server(&raw));
    let auto_config_url = key
        .get_value::<String, _>("AutoConfigURL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());

    SystemProxyInfo {
        enabled,
        server,
        auto_config_url,
    }
}

#[cfg(not(windows))]
fn read_system_proxy() -> SystemProxyInfo {
    SystemProxyInfo::disabled()
}

/// 读取当前用户的系统代理设置。
#[tauri::command]
pub fn get_system_proxy() -> SystemProxyInfo {
    let info = read_system_proxy();
    log::debug!(
        "[SystemProxy] 系统代理: enabled={}, server={:?}",
        info.enabled,
        info.server
    );
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_bare_host_port() {
        assert_eq!(
            normalize_proxy_server(" 127.0.0.1:7897 "),
            Some("http://127.0.0.1:7897".to_string())
        );
    }

    #[test]
    fn keeps_existing_scheme() {
        assert_eq!(
            normalize_proxy_server("http://127.0.0.1:7897"),
            Some("http://127.0.0.1:7897".to_string())
        );
    }

    #[test]
    fn prefers_https_entry_over_socks() {
        assert_eq!(
            normalize_proxy_server("http=127.0.0.1:8080;socks=127.0.0.1:1080"),
            Some("http://127.0.0.1:8080".to_string())
        );
        assert_eq!(
            normalize_proxy_server("http=127.0.0.1:8080;https=127.0.0.1:8443"),
            Some("http://127.0.0.1:8443".to_string())
        );
    }

    #[test]
    fn ignores_socks_only_and_empty_values() {
        assert_eq!(normalize_proxy_server("socks=127.0.0.1:1080"), None);
        assert_eq!(normalize_proxy_server("   "), None);
    }
}
