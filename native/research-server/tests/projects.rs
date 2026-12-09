use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use quantstone_research_server::{router, Config, Service};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf};
use tower::ServiceExt;
fn setup() -> (Service, PathBuf) {
    let root = std::env::temp_dir().join(format!("qs-projects-{}", uuid::Uuid::new_v4()));
    let s = Service::open(Config {
        root: root.clone(),
        programs: BTreeMap::new(),
    })
    .unwrap();
    (s, root)
}
async fn call(s: &Service, method: &str, path: &str, value: Value) -> (StatusCode, Value) {
    let r = router(s.clone())
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(value.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = r.status();
    let bytes = to_bytes(r.into_body(), usize::MAX).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
fn draft() -> Value {
    json!({"name":"Rust工程验证","folder":"测试/原生","entrypoint":"fixture","source":"demo","files":{"Cargo.toml":"[package]\nname=\"fixture\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[workspace]\n","src/main.rs":r##"mod signal;
fn main(){let p=std::path::PathBuf::from(std::env::args().nth(2).unwrap());std::fs::create_dir_all(&p).unwrap();
std::fs::write(p.join("progress.json"),r#"{"schema_version":1,"status":"completed","completed":1,"total":1}"#).unwrap();
std::fs::write(p.join("result.json"),format!("{{\"value\":{}}}",signal::value())).unwrap();}"##,"src/signal.rs":"pub fn value()->usize{42}"}})
}
async fn wait(s: &Service, path: &str, build: bool) -> Value {
    for _ in 0..400 {
        let (status, v) = call(s, "GET", path, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        let state = if build {
            &v["build"]["status"]
        } else {
            &v["status"]
        };
        if state == "completed" || state == "failed" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("task timeout")
}
#[tokio::test]
async fn project_build_run_edit_failure_and_immutable_snapshots() {
    let (s, root) = setup();
    let (code, p) = call(&s, "POST", "/api/native/projects", draft()).await;
    assert_eq!(code, StatusCode::CREATED);
    let id = p["id"].as_str().unwrap();
    let path = format!("/api/native/projects/{id}");
    assert_eq!(
        call(&s, "POST", &(path.clone() + "/runs"), json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&s, "POST", &(path.clone() + "/build"), json!({}))
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        call(&s, "POST", &(path.clone() + "/build"), json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&s, "DELETE", &path, Value::Null).await.0,
        StatusCode::CONFLICT
    );
    let built = wait(&s, &path, true).await;
    assert_eq!(built["build"]["status"], "completed", "{built}");
    assert_eq!(built["build"]["matches_current"], true);
    let (code, job) = call(
        &s,
        "POST",
        &(path.clone() + "/runs"),
        json!({"end":"2024-12-31"}),
    )
    .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{job}");
    let jobid = job["id"].as_str().unwrap();
    let (report_code, report) = call(
        &s,
        "GET",
        &format!("/api/native/runs/{jobid}/report"),
        Value::Null,
    )
    .await;
    assert_eq!(report_code, StatusCode::OK);
    assert_eq!(report["job"]["id"], jobid);
    assert!(report["summary"].is_null()); // Fixture has no committed trading day.

    let run = format!("/api/native/runs/{jobid}");
    assert_eq!(wait(&s, &run, false).await["status"], "completed");
    assert_eq!(
        call(&s, "GET", &(run.clone() + "/result"), Value::Null)
            .await
            .1["value"],
        42
    );
    let frozen = root.join(jobid).join("artifact/source/src/signal.rs");
    assert_eq!(
        std::fs::read_to_string(&frozen).unwrap(),
        "pub fn value()->usize{42}"
    );
    let mut changed = p["draft"].clone();
    changed["files"]["src/signal.rs"] = json!("this is invalid rust");
    assert_eq!(
        call(&s, "PUT", &path, changed.clone()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&s, "PUT", &path, changed).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&s, "POST", &(path.clone() + "/runs"), json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let (_, copy) = call(&s, "POST", &(path.clone() + "/copy"), json!({})).await;
    assert_ne!(copy["id"], p["id"]);
    assert_eq!(
        copy["draft"]["files"]["src/signal.rs"],
        "this is invalid rust"
    );
    call(&s, "POST", &(path.clone() + "/build"), json!({})).await;
    let failed = wait(&s, &path, true).await;
    assert_eq!(failed["build"]["status"], "failed");
    assert!(failed["build"]["log"].as_str().unwrap().contains("error"));
    assert_eq!(
        call(&s, "POST", &(path.clone() + "/runs"), json!({}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(&s, "DELETE", &path, Value::Null).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        std::fs::read_to_string(&frozen).unwrap(),
        "pub fn value()->usize{42}"
    );
    assert_eq!(
        call(&s, "GET", &(run + "/result"), Value::Null).await.1["value"],
        42
    );
    let snapshot = format!("/api/native/runs/{jobid}/artifact");
    let (status, m) = call(&s, "GET", &snapshot, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(m["build_origin"], "managed_cargo");
    assert_eq!(m["project"]["entrypoint"], "fixture");
    assert_eq!(m["parameters"]["end"], "2024-12-31");
    let (status, file) = call(
        &s,
        "GET",
        &(snapshot.clone() + "/file?path=src%2Fsignal.rs"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(file["content"], "pub fn value()->usize{42}");
    assert_eq!(
        call(
            &s,
            "GET",
            &(snapshot.clone() + "/file?path=..%2Fjob.json"),
            Value::Null
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &s,
            "GET",
            &(snapshot.clone() + "/file?path=unknown.rs"),
            Value::Null
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let (status, restored) = call(
        &s,
        "POST",
        &(snapshot + "/project"),
        json!({"name":"从快照恢复"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(restored["id"], p["id"]);
    assert_eq!(
        restored["draft"]["files"]["src/signal.rs"],
        "pub fn value()->usize{42}"
    );
    assert!(restored["build"].is_null());
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn rejects_paths_and_recovers_interrupted_builds() {
    let (s, root) = setup();
    for name in [
        "../outside",
        "/tmp/outside",
        "src/../../outside",
        "src\\outside",
        ".cargo/config.toml",
        "target/file",
    ] {
        let mut d = draft();
        d["files"][name] = json!("bad");
        assert_eq!(
            call(&s, "POST", "/api/native/projects", d).await.0,
            StatusCode::UNPROCESSABLE_ENTITY,
            "path: {}",
            name
        )
    }
    let (_, p) = call(&s, "POST", "/api/native/projects", draft()).await;
    let dir = root.join("projects").join(p["id"].as_str().unwrap());
    std::fs::write(dir.join("build.json"), r#"{"status":"running"}"#).unwrap();
    drop(s);
    let s = Service::open(Config {
        root: root.clone(),
        programs: BTreeMap::new(),
    })
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(dir.join("build.json")).unwrap()).unwrap()
            ["status"],
        "interrupted"
    );
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn serves_native_workspace_without_python_assets() {
    let (s, root) = setup();
    for (path, mime) in [
        ("/strategies", "text/html"),
        ("/strategies/unused", "text/html"),
        ("/native-workspace.js", "text/javascript"),
        ("/native-workspace.css", "text/css"),
    ] {
        let r = router(s.clone())
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with(mime));
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert!(!to_bytes(r.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty());
    }
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn native_template_is_an_empty_sdk_strategy() {
    let (s, root) = setup();
    let (status, p) = call(
        &s,
        "POST",
        "/api/native/projects/new",
        json!({"name":"空策略","folder":"验证"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{p}");
    assert_eq!(p["draft"]["source"], "sdk");
    assert_eq!(p["draft"]["resumable"], true);
    assert_eq!(p["draft"]["readiness"], true);
    assert!(p["draft"]["files"]["src/main.rs"]
        .as_str()
        .unwrap()
        .contains("impl worker::RuntimeStrategy"));
    assert!(!p["draft"]["files"]["src/main.rs"]
        .as_str()
        .unwrap()
        .contains("order_value("));
    drop(s);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn folders_keep_empty_entries_and_rename_project_metadata() {
    let (s, root) = setup();
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/native/folders",
            json!({"kind":"factor","name":"研究"})
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, folders) = call(&s, "GET", "/api/native/folders", Value::Null).await;
    assert_eq!(folders["factor"], json!(["研究"]));
    let mut d = draft();
    d["folder"] = json!("目录一");
    d["configuration"] = json!({"start":"2024-01-01","initial_cash":"10000000"});
    let (_, p) = call(&s, "POST", "/api/native/projects", d).await;
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/native/folders",
            json!({"kind":"strategy","name":"目录二","previous":"目录一"})
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, after) = call(
        &s,
        "GET",
        &format!("/api/native/projects/{}", p["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(after["draft"]["folder"], "目录二");
    assert_eq!(after["draft"]["revision"], 2);
    assert_eq!(after["draft"]["configuration"]["initial_cash"], "10000000");
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/native/folders",
            json!({"kind":"strategy","name":"目录二","remove":true})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        call(
            &s,
            "POST",
            "/api/native/folders",
            json!({"kind":"factor","name":"研究","remove":true})
        )
        .await
        .0,
        StatusCode::OK
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn restart_discards_only_unlocked_temporary_previews() {
    let (s, root) = setup();
    for kind in ["preview", "backtest"] {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = root.join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("job.json"),
            json!({"id":id,"kind":kind,"status":"completed"}).to_string(),
        )
        .unwrap();
    }
    drop(s);
    let _s = Service::open(Config {
        root: root.clone(),
        programs: BTreeMap::new(),
    })
    .unwrap();
    let jobs: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|e| e.path().join("job.json"))
        .filter(|p| p.exists())
        .collect();
    assert_eq!(jobs.len(), 1);
    let job: Value = serde_json::from_slice(&std::fs::read(&jobs[0]).unwrap()).unwrap();
    assert_eq!(job["kind"], "backtest");
}

#[tokio::test]
async fn experiments_share_build_but_preserve_independent_run_metadata() {
    let (s, root) = setup();
    let mut d = draft();
    d["files"]["strategy.parameters.json"] =
        json!(r#"[{"key":"count","label":"选股数量","type":"integer","min":1,"default":20}]"#);
    let (_, p) = call(&s, "POST", "/api/native/projects", d).await;
    let path = format!("/api/native/projects/{}", p["id"].as_str().unwrap());
    call(&s, "POST", &(path.clone() + "/build"), json!({})).await;
    assert_eq!(wait(&s, &path, true).await["build"]["status"], "completed");
    let mut ids = vec![];
    for count in [20, 100] {
        let (status, run) = call(&s,"POST",&(path.clone()+"/runs"),json!({"params":{"count":count},"experiment":{"name":format!("前{count}只"),"notes":"独立实验"}})).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        ids.push(run["id"].as_str().unwrap().to_owned());
        wait(
            &s,
            &format!("/api/native/runs/{}", ids.last().unwrap()),
            false,
        )
        .await;
    }
    let read = |id: &str, file: &str| -> Value {
        serde_json::from_slice(&std::fs::read(root.join(id).join(file)).unwrap()).unwrap()
    };
    let a = read(&ids[0], "job.json");
    let b = read(&ids[1], "job.json");
    assert_eq!(a["revision"], b["revision"]);
    assert_eq!(a["experiment"]["parameter_summary"][0]["display"], 20);
    assert_eq!(b["experiment"]["parameter_summary"][0]["display"], 100);
    assert_eq!(a["experiment"]["name"], "前20只");
    let request = read(&ids[0], "request.json");
    assert!(request["parameters"].get("experiment").is_none());
    assert_eq!(request["parameters"]["params"]["count"], 20);
    let (status, _) = call(&s, "POST", &(path + "/runs"), json!({"params":{"count":0}})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    std::fs::remove_dir_all(root).unwrap();
}
