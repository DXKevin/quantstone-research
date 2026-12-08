use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use quantstone_research_server::{router, Config, Program, Service};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf};
use tower::ServiceExt;
use uuid::Uuid;
fn setup() -> (Service, PathBuf) {
    let root = std::env::temp_dir().join(format!("qs-api-{}", Uuid::new_v4()));
    let programs = BTreeMap::from([(
        "crash".into(),
        Program {
            executable: PathBuf::from("/bin/false"),
            args: vec![],
            revision: "test-v1".into(),
            sha256: None,
            resumable: false,
            readiness: false,
            source: None,
            report: None,
        },
    )]);
    (
        Service::open(Config {
            root: root.clone(),
            programs,
        })
        .unwrap(),
        root,
    )
}
async fn call(s: &Service, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
    let response = router(s.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
#[tokio::test]
async fn rejects_unknown_program_and_arbitrary_command_and_invalid_ids() {
    let (s, root) = setup();
    assert_eq!(
        call(&s, "POST", "/api/native/runs", json!({"program":"missing"}))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/native/runs",
            json!({"program":"crash","executable":"/bin/sh"})
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        call(&s, "GET", "/api/native/runs/not-an-id", Value::Null)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(Service::open(Config {
        root: root.clone(),
        programs: BTreeMap::new()
    })
    .is_err());
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn process_failure_is_persistent_and_has_no_success_result() {
    let (s, root) = setup();
    let (code, job) = call(&s, "POST", "/api/native/runs", json!({"program":"crash"})).await;
    assert_eq!(code, StatusCode::ACCEPTED);
    let id = job["id"].as_str().unwrap();
    let path = format!("/api/native/runs/{id}");
    let mut done = false;
    for _ in 0..100 {
        let (_, job) = call(&s, "GET", &path, Value::Null).await;
        if job["status"] == "failed" {
            assert!(job["error"].is_string());
            done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(done);
    assert_eq!(
        call(&s, "GET", &format!("{path}/result"), Value::Null)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&s, "POST", &format!("{path}/cancel"), json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    drop(s);
    let reopened = Service::open(Config {
        root: root.clone(),
        programs: BTreeMap::new(),
    })
    .unwrap();
    assert_eq!(
        call(&reopened, "GET", &path, Value::Null).await.1["status"],
        "failed"
    );
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn startup_marks_interrupted_without_relaunch() {
    let (s, root) = setup();
    drop(s);
    let id = Uuid::new_v4().to_string();
    let dir = root.join(&id);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("job.json"),
        json!({"id":id,"status":"running"}).to_string(),
    )
    .unwrap();
    let s = Service::open(Config {
        root: root.clone(),
        programs: BTreeMap::new(),
    })
    .unwrap();
    assert_eq!(
        call(&s, "GET", &format!("/api/native/runs/{id}"), Value::Null)
            .await
            .1["status"],
        "interrupted"
    );
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn continuation_rejects_dates_before_committed_history_without_end_parameter() {
    let (s, root) = setup();
    let id = Uuid::new_v4().to_string();
    let dir = root.join(&id);
    std::fs::create_dir_all(dir.join("task")).unwrap();
    std::fs::write(
        dir.join("job.json"),
        json!({"id":id,"status":"completed","resumable":true}).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join("task/progress.json"),
        json!({"schema_version":1,"status":"completed","last_completed_date":"2026-12-07"})
            .to_string(),
    )
    .unwrap();
    let path = format!("/api/native/runs/{id}/resume");
    assert_eq!(
        call(&s, "POST", &path, json!({"end":"2026-12-06"})).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&s, "POST", &path, json!({"end":"2026-12-07"})).await.1["status"],
        "completed"
    );
    assert!(!dir.join("resume-000001.json").exists());
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}
