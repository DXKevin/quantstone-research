//! Native workspace routes serve the independently built frontend files at runtime.
use crate::Service;
use axum::{http::{header, StatusCode}, response::{IntoResponse, Response}, routing::get, Router};
use std::path::PathBuf;

fn web_root() -> PathBuf {
    std::env::var_os("QS_WEB_ROOT").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/native")
    })
}

async fn asset_file(path: &'static str, mime: &'static str) -> Response {
    match tokio::fs::read(web_root().join(path)).await {
        Ok(body) => (
            [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-cache"),
             (header::X_CONTENT_TYPE_OPTIONS, "nosniff")], body).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR,
            format!("frontend asset unavailable: {path}: {error}")).into_response(),
    }
}
pub fn routes() -> Router<Service> {
    Router::new()
        .route(
            "/factors/library",
            get(|| asset_file("library.html", "text/html; charset=utf-8")),
        )
        .route(
            "/factors/reviews",
            get(|| asset_file("reviews.html", "text/html; charset=utf-8")),
        )
        .route(
            "/factor-runs/{id}",
            get(|| asset_file("factor-report.html", "text/html; charset=utf-8")),
        )
        .route(
            "/native-factor-report.js",
            get(|| asset_file("factor-report.js", "text/javascript; charset=utf-8")),
        )
        .route(
            "/factors",
            get(|| asset_file("index.html", "text/html; charset=utf-8")),
        )
        .route(
            "/factors/{id}",
            get(|| asset_file("index.html", "text/html; charset=utf-8")),
        )
        .route(
            "/simulations",
            get(|| asset_file("simulations.html", "text/html; charset=utf-8")),
        )
        .route(
            "/simulations/{id}",
            get(|| asset_file("report.html", "text/html; charset=utf-8")),
        )
        .route(
            "/native-simulations.js",
            get(|| asset_file("simulations.js", "text/javascript; charset=utf-8")),
        )
        .route(
            "/",
            get(|| async { axum::response::Redirect::temporary("/strategies") }),
        )
        .route(
            "/strategies",
            get(|| asset_file("index.html", "text/html; charset=utf-8")),
        )
        .route(
            "/strategies/{id}",
            get(|| asset_file("index.html", "text/html; charset=utf-8")),
        )
        .route(
            "/runs/{id}",
            get(|| asset_file("report.html", "text/html; charset=utf-8")),
        )
        .route(
            "/native-report.js",
            get(|| asset_file("report.js", "text/javascript; charset=utf-8")),
        )
        .route(
            "/native-workspace.css",
            get(|| asset_file("workspace.css", "text/css; charset=utf-8")),
        )
        .route(
            "/native-workspace.js",
            get(|| asset_file("workspace.js", "text/javascript; charset=utf-8")),
        )
}

