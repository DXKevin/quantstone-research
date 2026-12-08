//! Same-origin write protection and explicit LAN Host allowlist.
use axum::{
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;
fn allowed(headers: &HeaderMap, method: &Method, hosts: &[String]) -> bool {
    let Some(host) = headers.get("host").and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return false;
    };
    if !hosts
        .iter()
        .any(|h| h.eq_ignore_ascii_case(authority.host()))
    {
        return false;
    }
    if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        if headers
            .get("sec-fetch-site")
            .is_some_and(|s| s == "cross-site")
        {
            return false;
        }
        if let Some(origin) = headers.get("origin") {
            let Ok(origin) = origin.to_str() else {
                return false;
            };
            if origin != format!("http://{host}") && origin != format!("https://{host}") {
                return false;
            }
        }
    }
    true
}
pub async fn guard(request: Request, next: Next) -> Response {
    let hosts = std::env::var("QS_ALLOWED_HOSTS")
        .unwrap_or("localhost,127.0.0.1,[::1]".into())
        .split(',')
        .map(|s| s.trim().to_owned())
        .collect::<Vec<_>>();
    if !allowed(request.headers(), request.method(), &hosts) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"detail":"请求来源或 Host 不允许"})),
        )
            .into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("x-content-type-options", "nosniff".parse().unwrap());
    response
        .headers_mut()
        .insert("x-frame-options", "SAMEORIGIN".parse().unwrap());
    response
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_clients_and_same_origin_browser_writes() {
        let mut h = HeaderMap::new();
        h.insert("host", "192.168.1.57:8010".parse().unwrap());
        let hosts = vec!["192.168.1.57".into()];
        assert!(allowed(&h, &Method::POST, &hosts));
        h.insert("origin", "http://192.168.1.57:8010".parse().unwrap());
        assert!(allowed(&h, &Method::POST, &hosts));
        h.insert("origin", "http://attacker.invalid".parse().unwrap());
        assert!(!allowed(&h, &Method::POST, &hosts));
        h.remove("origin");
        h.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!allowed(&h, &Method::DELETE, &hosts));
        h.remove("sec-fetch-site");
        h.insert("host", "attacker.invalid:8010".parse().unwrap());
        assert!(!allowed(&h, &Method::GET, &hosts));
    }
}
