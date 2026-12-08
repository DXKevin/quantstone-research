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
