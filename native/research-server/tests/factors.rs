use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use quantstone_research_server::{router, Config, Service};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::PathBuf};
use tower::ServiceExt;
struct Fixture {
    service: Service,
    root: PathBuf,
    id: String,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("qs-factor-api-{}", uuid::Uuid::new_v4()));
        let service = Service::open(Config {
            root: root.clone(),
            programs: BTreeMap::new(),
        })
        .unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let dir = root.join(&id);
        fs::create_dir_all(dir.join("task")).unwrap();
        fs::write(dir.join("job.json"),json!({"id":id,"kind":"factor_compute","status":"completed","program":"factor-project","created_at":1}).to_string()).unwrap();
        fs::write(
            dir.join("request.json"),
            json!({"parameters":{"start":"2024-01-02","end":"2024-01-02"}}).to_string(),
        )
        .unwrap();
        fs::write(
            dir.join("task/result.json"),
            json!({"rows":4,"valid":3,"symbols":4,"days":1}).to_string(),
        )
        .unwrap();
        fs::write(
            dir.join("task/progress.json"),
            json!({"schema_version":1,"status":"completed"}).to_string(),
        )
        .unwrap();
        let db = rusqlite::Connection::open(dir.join("task/results.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE values_table(symbol TEXT,name TEXT,as_of TEXT,available_at TEXT,day TEXT,value REAL);INSERT INTO values_table VALUES('000001.SZ','甲','2024-01-02T01:25:00+00:00','2024-01-02T01:25:00+00:00','2024-01-02',2),('000002.SZ','乙','2024-01-02T01:25:00+00:00','2024-01-02T01:25:00+00:00','2024-01-02',1),('000003.SZ','丙','2024-01-02T01:25:00+00:00','2024-01-02T01:25:00+00:00','2024-01-02',1),('000004.SZ','丁','2024-01-02T01:25:00+00:00','2024-01-02T01:25:00+00:00','2024-01-02',NULL);").unwrap();
        Self { service, root, id }
    }
    async fn call(&self, method: &str, path: &str) -> (StatusCode, Value) {
        let r = router(self.service.clone())
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = r.status();
        let body = to_bytes(r.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
    fn path(&self, suffix: &str) -> String {
        format!("/api/native/factor-runs/{}{suffix}", self.id)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[tokio::test]
async fn section_paginates_without_changing_tie_ranks() {
    let f = Fixture::new();
    let q = "/section?as_of=2024-01-02T01%3A25%3A00%2B00%3A00&page=2&page_size=1";
    let (code, r) = f.call("GET", &f.path(q)).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(r["total"], 4);
    assert_eq!(r["items"].as_array().unwrap().len(), 1);
    assert_eq!(r["items"][0]["rank"], 2.5);
    assert_eq!(r["stats"]["missing"], 1);
    let (_, search) = f
        .call("GET", &f.path(&(q.to_owned() + "&search=000003")))
        .await;
    assert_eq!(search["total"], 1);
    assert!(search["items"].as_array().unwrap().is_empty());
    let (_, search) = f
        .call(
            "GET",
            &f.path("/section?as_of=2024-01-02T01%3A25%3A00%2B00%3A00&search=000003"),
        )
        .await;
    assert_eq!(search["items"][0]["rank"], 2.5);
    assert_eq!(
        f.call("GET", &f.path("/section?as_of=x&page=0")).await.0,
        StatusCode::CONFLICT
    );
}
#[tokio::test]
async fn calculation_not_in_backtests_and_child_blocks_delete() {
    let f = Fixture::new();
    let (_, jobs) = f.call("GET", "/api/native/runs").await;
    assert_eq!(jobs["total"], 0);
    let (_, jobs) = f.call("GET", "/api/native/factor-runs").await;
    assert_eq!(jobs["items"].as_array().unwrap().len(), 1);
    let child = f.root.join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&child).unwrap();
    fs::write(
        child.join("job.json"),
        json!({"kind":"factor_detection","parent_calculation":f.id,"status":"completed"})
            .to_string(),
    )
    .unwrap();
    let endpoint = format!("/api/native/runs/{}", f.id);
    assert_eq!(f.call("DELETE", &endpoint).await.0, StatusCode::CONFLICT);
    fs::remove_dir_all(child).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(f.root.join(&f.id).join("task/.writer.lock"))
        .unwrap();
    lock.lock().unwrap();
    assert_eq!(f.call("DELETE", &endpoint).await.0, StatusCode::CONFLICT);
    drop(lock);
    assert_eq!(f.call("DELETE", &endpoint).await.0, StatusCode::OK);
}
#[tokio::test]
async fn factor_template_and_input_isolation() {
    let f = Fixture::new();
    let r = router(f.service.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/native/factors/new")
                .header("content-type", "application/json")
                .body(Body::from(json!({"name":"新因子"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::CREATED);
    let v: Value =
        serde_json::from_slice(&to_bytes(r.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(v["draft"]["kind"], "factor");
    assert_eq!(v["draft"]["resumable"], false);
    assert!(v["draft"]["files"]["src/main.rs"]
        .as_str()
        .unwrap()
        .contains("quantstone_factor_runtime::main"));
}

#[tokio::test]
async fn summary_ratio_is_derived_from_validated_counts_in_both_views() {
    let f = Fixture::new();
    let (_, list) = f.call("GET", "/api/native/factor-runs").await;
    assert_eq!(list["items"][0]["summary"]["valid_ratio"], 0.75);
    let (status, report) = f.call("GET", &f.path("")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["summary"]["valid_ratio"], 0.75);
    assert_eq!(report["summary"]["missing"], 1);
    let path = f.root.join(&f.id).join("task/result.json");
    fs::write(
        &path,
        json!({"rows":4,"valid":0,"missing":4,"valid_ratio":0.99}).to_string(),
    )
    .unwrap();
    let (_, report) = f.call("GET", &f.path("")).await;
    assert_eq!(report["summary"]["valid_ratio"], 0.0);
    for invalid in [
        json!({"rows":0,"valid":0}),
        json!({"rows":4,"valid":5}),
        json!({"rows":4}),
        json!({"rows":4,"valid":3,"missing":2}),
    ] {
        fs::write(&path, invalid.to_string()).unwrap();
        assert_eq!(
            f.call("GET", &f.path("")).await.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            f.call("GET", "/api/native/factor-runs").await.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
