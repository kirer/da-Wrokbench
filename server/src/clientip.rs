//! 请求来源 IP 提取（含反向代理下的真实 IP 解析）。
//!
//! 从 api.rs 拆出：只有受信代理（回环或 WORKBENCH_TRUSTED_PROXIES 网段）才采信
//! X-Forwarded-For / X-Real-IP，否则任何人都能伪造来源绕过按 IP 的限流。
//! 注意：若反向代理未主动覆盖 X-Real-IP，仅在 X-Forwarded-For 完全缺失时才会回退读取
//! X-Real-IP；生产反代务必由代理层覆盖写入 X-Real-IP（例如 `proxy_set_header X-Real-IP $remote_addr;`）。

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use std::net::IpAddr;

const MAX_XFF_HOPS: usize = 32;

/// 登录/Webhook 入口的来源地址。取不到 peer（Unix socket、内嵌测试）时统一
/// 记成 "unknown"，不返回错误——限流不能成为拒绝服务的新入口。
pub struct ClientIp(String);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0.ip());
        let xff_headers: Vec<Option<&str>> = parts
            .headers
            .get_all("x-forwarded-for")
            .iter()
            .map(|value| value.to_str().ok())
            .collect();
        let x_real_ip = parts
            .headers
            .get("x-real-ip")
            .and_then(|value| value.to_str().ok());
        let client = resolve_client_ip_headers(peer, &xff_headers, x_real_ip, trusted_proxies());
        Ok(ClientIp(client))
    }
}

impl ClientIp {
    pub(crate) fn key(&self, route: &str) -> String {
        format!("{route}:{}", self.0)
    }
}

#[cfg(test)]
pub(crate) fn resolve_client_ip(
    peer: Option<IpAddr>,
    xff: Option<&str>,
    x_real_ip: Option<&str>,
    trusted: &[(IpAddr, u8)],
) -> String {
    match xff {
        Some(value) => resolve_client_ip_headers(peer, &[Some(value)], x_real_ip, trusted),
        None => resolve_client_ip_headers(peer, &[], x_real_ip, trusted),
    }
}

pub(crate) fn resolve_client_ip_headers(
    peer: Option<IpAddr>,
    xff_headers: &[Option<&str>],
    x_real_ip: Option<&str>,
    trusted: &[(IpAddr, u8)],
) -> String {
    let Some(peer_ip) = peer else {
        return "unknown".to_string();
    };
    if !ip_is_trusted(&peer_ip, trusted) {
        return peer_ip.to_string();
    }
    if !xff_headers.is_empty() {
        let mut trusted_hop: Option<IpAddr> = None;
        let mut remaining_hops = MAX_XFF_HOPS;
        'outer: for header in xff_headers.iter().rev() {
            let Some(xff_raw) = header else {
                // 非 UTF-8 XFF 头按非法跳立即停止向左追溯，且绝不回退 X-Real-IP。
                break;
            };
            for part in xff_raw.rsplit(',') {
                if remaining_hops == 0 {
                    break 'outer;
                }
                remaining_hops -= 1;
                let trimmed = part.trim();
                let Ok(ip) = trimmed.parse::<IpAddr>() else {
                    // 非法/伪造项立即中断向左追溯，绝不采信更左侧由客户端伪造的条目。
                    break 'outer;
                };
                if ip_is_trusted(&ip, trusted) {
                    trusted_hop = Some(ip);
                } else {
                    return ip.to_string();
                }
            }
        }
        return trusted_hop.unwrap_or(peer_ip).to_string();
    }
    // 仅在 X-Forwarded-For 请求头完全缺失时才兜底读取 X-Real-IP；
    // 生产反代必须显式覆盖 X-Real-IP，避免客户端直接透传伪造头。
    if let Some(real_ip) = x_real_ip
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| value.parse::<IpAddr>().ok())
    {
        return real_ip.to_string();
    }
    peer_ip.to_string()
}

/// 解析 WORKBENCH_TRUSTED_PROXIES（逗号分隔，支持 ip 或 ip/prefix）。
fn parse_trusted_proxies(raw: &str) -> Vec<(IpAddr, u8)> {
    raw.split(',')
        .filter_map(|item| {
            let item = item.trim();
            if item.is_empty() {
                return None;
            }
            let (ip_part, prefix) = match item.split_once('/') {
                Some((ip, prefix)) => (ip, prefix.parse::<u8>().ok()?),
                None => (item, if item.contains(':') { 128 } else { 32 }),
            };
            let ip: IpAddr = ip_part.parse().ok()?;
            let max_prefix = if ip.is_ipv6() { 128 } else { 32 };
            if prefix > max_prefix {
                return None;
            }
            Some((ip, prefix))
        })
        .collect()
}

fn trusted_proxies() -> &'static Vec<(IpAddr, u8)> {
    static CACHE: std::sync::OnceLock<Vec<(IpAddr, u8)>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        std::env::var("WORKBENCH_TRUSTED_PROXIES")
            .ok()
            .map(|value| parse_trusted_proxies(&value))
            .unwrap_or_default()
    })
}

fn ip_in_net(ip: &IpAddr, net: &IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            let bits = prefix.min(32) as u32;
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            (u32::from(*a) & mask) == (u32::from(*b) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            let bits = prefix.min(128) as u32;
            let shift = 128u32.saturating_sub(bits);
            let mask = if shift >= 128 { 0 } else { u128::MAX << shift };
            (u128::from(*a) & mask) == (u128::from(*b) & mask)
        }
        _ => false,
    }
}

fn ip_is_trusted(ip: &IpAddr, trusted: &[(IpAddr, u8)]) -> bool {
    if ip.is_loopback() {
        return true;
    }
    trusted
        .iter()
        .any(|(net, prefix)| ip_in_net(ip, net, *prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn untrusted_peer_ignores_forwarded_headers() {
        let resolved = resolve_client_ip(
            Some(ip("203.0.113.5")),
            Some("1.2.3.4"),
            Some("5.6.7.8"),
            &[],
        );
        assert_eq!(resolved, "203.0.113.5");
    }

    #[test]
    fn single_hop_proxy_uses_rightmost_non_trusted_ip_ignoring_spoofed_left() {
        let resolved = resolve_client_ip(
            Some(ip("127.0.0.1")),
            Some("9.9.9.9, 198.51.100.42"),
            None,
            &[],
        );
        assert_eq!(resolved, "198.51.100.42");
    }

    #[test]
    fn multi_hop_trusted_proxies_are_skipped_right_to_left() {
        let trusted = parse_trusted_proxies("10.0.0.0/8, 172.16.0.0/12");
        let resolved = resolve_client_ip(
            Some(ip("172.16.0.10")),
            Some("8.8.8.8, 198.51.100.77, 10.1.2.3"),
            None,
            &trusted,
        );
        assert_eq!(resolved, "198.51.100.77");
    }

    #[test]
    fn invalid_xff_stops_traversal_and_ignores_x_real_ip() {
        let resolved = resolve_client_ip(
            Some(ip("127.0.0.1")),
            Some("198.51.100.1, not-an-ip"),
            Some("198.51.100.99"),
            &[],
        );
        assert_eq!(resolved, "127.0.0.1");
    }

    #[test]
    fn trusted_peer_with_forged_x_real_ip_and_valid_xff_prefers_xff() {
        let resolved = resolve_client_ip(
            Some(ip("127.0.0.1")),
            Some("198.51.100.42"),
            Some("1.1.1.1"),
            &[],
        );
        assert_eq!(resolved, "198.51.100.42");
    }

    #[test]
    fn x_real_ip_fallback_only_when_xff_header_is_absent() {
        let resolved = resolve_client_ip(
            Some(ip("127.0.0.1")),
            None,
            Some("198.51.100.55"),
            &[],
        );
        assert_eq!(resolved, "198.51.100.55");
    }

    #[test]
    fn cidr_prefix_bounds_reject_invalid_masks() {
        let parsed = parse_trusted_proxies("10.0.0.1/33, ::1/129, 10.0.0.0/8, fd00::/64");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], (ip("10.0.0.0"), 8));
        assert_eq!(parsed[1], (ip("fd00::"), 64));
    }

    #[tokio::test]
    async fn multiple_xff_headers_and_non_utf8_xff_cannot_bypass_rate_limit() {
        use axum::http::{HeaderValue, Request};

        let mut req = Request::builder()
            .uri("/auth/mock")
            .header("x-forwarded-for", "9.9.9.9")
            .header("x-forwarded-for", "198.51.100.88")
            .header("x-real-ip", "1.1.1.1")
            .body(())
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                12345,
            ))));
        let (mut parts, _) = req.into_parts();
        let extracted = ClientIp::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        assert_eq!(extracted.key("auth"), "auth:198.51.100.88");

        // 非 UTF-8 的 X-Forwarded-For 头存在时，绝不能退回 X-Real-IP。
        let mut req2 = Request::builder()
            .uri("/auth/mock")
            .header("x-real-ip", "1.1.1.1")
            .body(())
            .unwrap();
        req2.headers_mut()
            .append("x-forwarded-for", HeaderValue::from_bytes(b"\xff\xfe").unwrap());
        req2.extensions_mut()
            .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                12346,
            ))));
        let (mut parts2, _) = req2.into_parts();
        let extracted2 = ClientIp::from_request_parts(&mut parts2, &())
            .await
            .unwrap();
        assert_eq!(extracted2.key("auth"), "auth:127.0.0.1");
    }
}
