//! Native workspace assets are embedded at build time, with no Python/static-file dependency.
use crate::Service;
use axum::{http::header, response::IntoResponse, routing::get, Router};
fn asset(mime: &'static str, body: &'static str) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
}
pub fn routes() -> Router<Service> {
    Router::new()
        .route(
            "/factors/library",
            get(|| async { asset("text/html; charset=utf-8", LIBRARY) }),
        )
        .route(
            "/factors/reviews",
            get(|| async { asset("text/html; charset=utf-8", REVIEWS) }),
        )
        .route(
            "/factor-runs/{id}",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/factor-report.html"),
                )
            }),
        )
        .route(
            "/native-factor-report.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../../../web/native/factor-report.js"),
                )
            }),
        )
        .route(
            "/factors",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/index.html"),
                )
            }),
        )
        .route(
            "/factors/{id}",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/index.html"),
                )
            }),
        )
        .route(
            "/simulations",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/simulations.html"),
                )
            }),
        )
        .route(
            "/simulations/{id}",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/report.html"),
                )
            }),
        )
        .route(
            "/native-simulations.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../../../web/native/simulations.js"),
                )
            }),
        )
        .route(
            "/",
            get(|| async { axum::response::Redirect::temporary("/strategies") }),
        )
        .route(
            "/strategies",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/index.html"),
                )
            }),
        )
        .route(
            "/strategies/{id}",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/index.html"),
                )
            }),
        )
        .route(
            "/runs/{id}",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../../../web/native/report.html"),
                )
            }),
        )
        .route(
            "/native-report.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../../../web/native/report.js"),
                )
            }),
        )
        .route(
            "/native-workspace.css",
            get(|| async {
                asset(
                    "text/css; charset=utf-8",
                    include_str!("../../../web/native/workspace.css"),
                )
            }),
        )
        .route(
            "/native-workspace.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../../../web/native/workspace.js"),
                )
            }),
        )
}

const LIBRARY: &str = r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><title>QuantStone · 因子库</title><link rel="stylesheet" href="/native-workspace.css"></head><body><header class="topbar"><a class="brand" href="/strategies"><b>QS</b> QuantStone <small>RESEARCH</small></a><nav><a href="/strategies">策略研究</a><a href="/factors" class="active">因子研究</a><a href="/simulations">模拟交易</a></nav></header><main><nav class="toolbar"><a href="/factors">因子开发</a><strong>因子库</strong><a href="/factors/reviews">入库审批</a></nav><section class="empty">因子库尚未启用。因子计算和检测记录保存在因子开发中。</section></main></body></html>"#;
const REVIEWS: &str = r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><title>QuantStone · 入库审批</title><link rel="stylesheet" href="/native-workspace.css"></head><body><header class="topbar"><a class="brand" href="/strategies"><b>QS</b> QuantStone <small>RESEARCH</small></a><nav><a href="/strategies">策略研究</a><a href="/factors" class="active">因子研究</a><a href="/simulations">模拟交易</a></nav></header><main><nav class="toolbar"><a href="/factors">因子开发</a><a href="/factors/library">因子库</a><strong>入库审批</strong></nav><section class="empty">入库审批尚未启用。</section></main></body></html>"#;
