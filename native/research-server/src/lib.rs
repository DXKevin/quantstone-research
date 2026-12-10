pub mod access;
pub mod artifact;
mod comparison;
mod attribution;
mod deletion;
mod detections;
pub mod excel;
mod factors;
mod folders;
mod market_view;
pub mod performance;
mod projects;
mod readiness;
pub mod report;
mod schedule;
mod simulation;
mod snapshot;
mod strategy_template;
mod workspace_web;
// Native task service with incremental report read compatibility.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use quantstone_backtest_engine::task::{TaskReader, TaskSection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;
use uuid::Uuid;

type ApiResult<T> = Result<T, ApiError>;
#[derive(Debug)]
pub struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"detail":self.1}))).into_response()
    }
}
fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}
fn conflict(e: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::CONFLICT, e.to_string())
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn read(path: &FsPath) -> ApiResult<Value> {
    serde_json::from_slice(&fs::read(path).map_err(internal)?).map_err(internal)
}
fn write(path: &FsPath, value: &impl Serialize) -> ApiResult<()> {
    let tmp = path.with_extension("pending");
    let mut file = File::create(&tmp).map_err(internal)?;
    serde_json::to_writer(&mut file, value).map_err(internal)?;
    file.flush().map_err(internal)?;
    file.sync_all().map_err(internal)?;
    fs::rename(tmp, path).map_err(internal)?;
    File::open(path.parent().unwrap())
        .and_then(|f| f.sync_all())
        .map_err(internal)
}

/// Only the server operator registers executables. Requests cannot submit shell
/// commands, executable paths, working directories or environment overrides.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub executable: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    pub revision: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub resumable: bool,
    #[serde(default)]
    pub readiness: bool,
    #[serde(default)]
    pub source: Option<artifact::Source>,
    #[serde(default)]
    pub report: Option<ReportMetadata>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportMetadata {
    pub name: String,
    pub source: String,
    pub frequency: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub root: PathBuf,
    pub programs: BTreeMap<String, Program>,
}
#[derive(Clone)]
pub struct Service(Arc<Inner>);
struct Inner {
    root: PathBuf,
    programs: BTreeMap<String, Program>,
    mutation: Mutex<()>,
    checks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    _lock: File,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub program: String,
    #[serde(default = "empty_object")]
    pub parameters: Value,
}
fn empty_object() -> Value {
    json!({})
}
impl Service {
    pub fn open(config: Config) -> ApiResult<Self> {
        fs::create_dir_all(&config.root).map_err(internal)?;
        let root = fs::canonicalize(config.root).map_err(internal)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(".service.lock"))
            .map_err(internal)?;
        lock.try_lock().map_err(conflict)?;
        for p in config.programs.values() {
            if let Some(meta) = &p.report {
                if !["demo", "sdk"].contains(&meta.source.as_str())
                    || !matches!(meta.frequency.as_str(), "1d" | "1m")
                {
                    return Err(conflict("报告频率须为1d或1m；数据源须为demo或sdk"));
                }
            }

            if !p.executable.is_absolute()
                || !p.executable.is_file()
                || p.revision.trim().is_empty()
            {
                return Err(conflict("程序必须配置绝对可执行文件路径和不可变版本标识"));
            }
        }
        // Never silently re-execute interrupted work: a surviving worker may
        // still hold its task lock. Old reports remain readable.
        for entry in fs::read_dir(&root).map_err(internal)? {
            let entry = entry.map_err(internal)?;
            if Uuid::parse_str(&entry.file_name().to_string_lossy()).is_err() {
                continue;
            }
            let path = entry.path().join("job.json");
            let mut job = read(&path)?;
            if job["kind"] == "preview" {
                let task = entry.path().join("task");
                fs::create_dir_all(&task).map_err(internal)?;
                let writer = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(task.join(".writer.lock"))
                    .map_err(internal)?;
                if writer.try_lock().is_ok() {
                    fs::remove_dir_all(entry.path()).map_err(internal)?;
                    continue;
                }
            }
            if matches!(
                job["status"].as_str(),
                Some("starting" | "running" | "cancelling")
            ) {
                job["status"] = json!("interrupted");
                job["error"] = json!("服务中断；未自动重跑，请核验任务与检查点");
                write(&path, &job)?;
            }
        }
        projects::recover(&root)?;
        Ok(Self(Arc::new(Inner {
            root,
            programs: config.programs,
            mutation: Mutex::new(()),
            checks: Mutex::new(BTreeMap::new()),
            _lock: lock,
        })))
    }
    fn directory(&self, id: &str) -> ApiResult<PathBuf> {
        let uuid = Uuid::parse_str(id)
            .map_err(|_| ApiError(StatusCode::NOT_FOUND, "任务不存在".into()))?;
        let dir = self.0.root.join(uuid.to_string());
        if !dir.join("job.json").is_file() {
            return Err(ApiError(StatusCode::NOT_FOUND, "任务不存在".into()));
        }
        Ok(dir)
    }
    pub async fn submit(&self, request: Submission) -> ApiResult<Value> {
        if request.program == "factor-detection" {
            return Err(conflict("请从计算记录提交因子检测"));
        }
        self.submit_kind(request, "backtest", None).await
    }
    async fn submit_kind(
        &self,
        mut request: Submission,
        kind: &str,
        parent: Option<&str>,
    ) -> ApiResult<Value> {
        if !request.parameters.is_object() {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "parameters必须是对象".into(),
            ));
        }
        let _project_guard = if self.0.programs.contains_key(&request.program) {
            None
        } else {
            Some(self.0.mutation.lock().await)
        };
        let program = match self.0.programs.get(&request.program) {
            Some(p) => p.clone(),
            None => projects::resolve(self, &request.program)?,
        };
        let experiment = if kind == "backtest" {
            projects::experiment(self, &request.program, &mut request.parameters)?
        } else { Value::Null };
        let id = Uuid::new_v4().to_string();
        let dir = self.0.root.join(&id);
        fs::create_dir(&dir).map_err(internal)?;
        let mut job = json!({"kind":kind,"parent_calculation":parent,"id":id,"program":request.program,"revision":program.revision,"status":"starting","created_at":now(),"error":null,"report_metadata":program.report,"execution_id":id,"resumable":program.resumable,"readiness":program.readiness,"target_end":request.parameters["end"]});
        job["experiment"] = experiment;
        if kind == "backtest"
            && request.parameters["frequency"].is_string()
            && job["report_metadata"].is_object()
        {
            job["report_metadata"]["frequency"] = request.parameters["frequency"].clone();
        }
        write(&dir.join("job.json"), &job)?;
        write(
            &dir.join("request.json"),
            &json!({"schema_version":1,"execution_id":id,"program":request.program,"revision":program.revision,"parameters":request.parameters}),
        )?;
        let artifact_program = program.clone();
        let artifact_dir = dir.clone();
        let project_snapshot = if _project_guard.is_some() {
            Some(projects::snapshot_metadata(self, &request.program)?)
        } else {
            None
        };
        let captured = blocking(move || {
            let mut manifest = artifact::capture(&artifact_program, &artifact_dir)?;
            if let Some(project) = project_snapshot {
                manifest["project"] = project;
                manifest["build_origin"] = json!("managed_cargo");
                write(&artifact_dir.join("artifact/manifest.json"), &manifest)?;
            }
            Ok(manifest)
        })
        .await;
        match captured {
            Ok(manifest) => {
                let mut request_snapshot = read(&dir.join("request.json"))?;
                request_snapshot["executable_sha256"] = manifest["executable"]["sha256"].clone();
                write(&dir.join("request.json"), &request_snapshot)?;
                job["kind"] = json!(if kind == "factor_detection" {
                    "factor_detection"
                } else if manifest["project"]["kind"] == "factor" {
                    "factor_compute"
                } else if kind == "preview" {
                    "preview"
                } else {
                    "backtest"
                });
                if matches!(
                    job["kind"].as_str(),
                    Some("factor_compute" | "factor_detection")
                ) {
                    let _sequence_guard = if _project_guard.is_none() {
                        Some(self.0.mutation.lock().await)
                    } else {
                        None
                    };
                    let key = if job["kind"] == "factor_compute" {
                        "C"
                    } else {
                        "D"
                    };
                    let sequence_path = self.0.root.join("record-sequences.json");
                    let mut sequence = if sequence_path.is_file() {
                        read(&sequence_path)?
                    } else {
                        json!({})
                    };
                    let next = sequence[key]
                        .as_u64()
                        .unwrap_or(0)
                        .checked_add(1)
                        .ok_or_else(|| internal("编号溢出"))?;
                    sequence[key] = json!(next);
                    write(&sequence_path, &sequence)?;
                    job["record_number"] = json!(format!("{key}{next:04}"));
                }
                job["artifact"] = manifest;
                write(&dir.join("job.json"), &job)?;
            }
            Err(error) => {
                job["status"] = json!("failed");
                job["error"] = json!(error.1);
                job["finished_at"] = json!(now());
                write(&dir.join("job.json"), &job)?;
                return Ok(job);
            }
        }
        self.launch(dir.clone(), job, program.args, dir.join("request.json"))
    }
    fn launch(
        &self,
        dir: PathBuf,
        mut job: Value,
        args: Vec<String>,
        request_path: PathBuf,
    ) -> ApiResult<Value> {
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("process.log"))
            .map_err(internal)?;
        let spawned = tokio::process::Command::new(dir.join("artifact/worker"))
            .args(&args)
            .arg(request_path)
            .arg(dir.join("task"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(internal)?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                job["status"] = json!("failed");
                job["error"] = json!(error.to_string());
                write(&dir.join("job.json"), &job)?;
                return Ok(job);
            }
        };
        job["status"] = json!("running");
        job["pid"] = json!(child.id());
        write(&dir.join("job.json"), &job)?;
        let service = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(25));
            let exit = loop {
                tokio::select! {
                    exit=child.wait()=>break exit,
                    _=tick.tick()=> {
                        if dir.join("cancel.request").exists() && dir.join("task").is_dir() {
                            if let Err(error)=File::create(dir.join("task/cancel.request")) {
                                eprintln!("无法传递取消请求: {error}");
                            }
                        }
                    }
                }
            };
            let _guard = service.0.mutation.lock().await;
            let outcome = (|| -> ApiResult<()> {
                let mut job = read(&dir.join("job.json"))?;
                let progress = TaskReader::new(dir.join("task")).progress().ok();
                let terminal = progress.as_ref().and_then(|p| p["status"].as_str());
                let success = exit.as_ref().is_ok_and(|s| s.success());
                let receipt_ok = job["resumable"] != true
                    || read(&dir.join("task/completion.json"))
                        .ok()
                        .is_some_and(|r| r["execution_id"] == job["execution_id"]);

                let status = if success
                    && receipt_ok
                    && terminal == Some("completed")
                    && dir.join("task/result.json").is_file()
                {
                    "completed"
                } else if success && terminal == Some("cancelled") {
                    "cancelled"
                } else {
                    "failed"
                };
                job["status"] = json!(status);
                job["finished_at"] = json!(now());
                if status == "failed" {
                    job["error"] = progress
                        .as_ref()
                        .and_then(|p| p.get("error"))
                        .filter(|e| !e.is_null())
                        .cloned()
                        .unwrap_or_else(|| {
                            json!(format!(
                                "原生程序未正常提交结果: {exit:?}；详情见process.log"
                            ))
                        });
                }
                write(&dir.join("job.json"), &job)
            })();
            if let Err(error) = outcome {
                eprintln!("无法记录任务终态: {error:?}");
            }
        });
        Ok(job)
    }
    async fn resume(&self, id: &str, request: ResumeRequest) -> ApiResult<Value> {
        let date = chrono::NaiveDate::parse_from_str(&request.end, "%Y-%m-%d")
            .map_err(|_| conflict("非法结束日期"))?;
        if date.to_string() != request.end {
            return Err(conflict("日期必须为YYYY-MM-DD"));
        }
        let _guard = self.0.mutation.lock().await;
        let dir = self.directory(id)?;
        let mut job = read(&dir.join("job.json"))?;
        if job["resumable"] != true {
            return Err(conflict("该任务程序未声明支持检查点续跑"));
        }
        if job["status"] != "completed" {
            return Err(conflict("仅完整完成的任务可续跑；运行中或异常任务需先核验"));
        }
        if let Some(end) = job["target_end"].as_str() {
            if request.end.as_str() == end {
                return Ok(job);
            }
            if request.end.as_str() < end {
                return Err(conflict("续跑日期不能早于已请求日期"));
            }
        }
        let progress = TaskReader::new(dir.join("task"))
            .progress()
            .map_err(internal)?;
        if let Some(last) = progress["last_completed_date"].as_str() {
            if request.end.as_str() < last {
                return Err(conflict("续跑日期早于已完成交易日"));
            }
            if request.end.as_str() == last {
                return Ok(job);
            }
        }
        if !dir.join("task/checkpoint.qsr").is_file() {
            return Err(conflict("任务没有可续跑检查点"));
        }
        if dir.join("task/report-context.json").exists() {
            let receipt = read(&dir.join("task/completion.json"))?;
            if receipt["report_context_resume_version"] != 1 {
                return Err(conflict("任务程序不支持报告快照扩展，不能续跑"));
            }
        }
        let manifest = read(&dir.join("artifact/manifest.json"))?;
        let worker = dir.join("artifact/worker");
        let expected = manifest["executable"]["sha256"]
            .as_str()
            .ok_or_else(|| conflict("缺少程序摘要"))?
            .to_string();
        blocking(move || artifact::verify(&worker, &expected)).await?;
        let mut input = read(&dir.join("request.json"))?;
        let attempt = job["resume_count"].as_u64().unwrap_or(0) + 1;
        input["mode"] = json!("resume");
        input["execution_id"] = json!(Uuid::new_v4().to_string());
        input["parameters"]["end"] = json!(request.end);
        let request_path = dir.join(format!("resume-{attempt:06}.json"));
        if request_path.exists() {
            return Err(conflict("续跑请求已存在，请核验任务状态"));
        }
        write(&request_path, &input)?;
        for path in [dir.join("cancel.request"), dir.join("task/cancel.request")] {
            if path.exists() {
                fs::remove_file(path).map_err(internal)?;
            }
        }
        job["execution_id"] = input["execution_id"].clone();
        job["status"] = json!("starting");
        job["resume_count"] = json!(attempt);
        job["target_end"] = input["parameters"]["end"].clone();
        job["finished_at"] = Value::Null;
        job["error"] = Value::Null;
        if job["kind"] == "simulation" {
            job["update_error"] = Value::Null;
        }
        write(&dir.join("job.json"), &job)?;
        let args: Vec<String> =
            serde_json::from_value(manifest["args"].clone()).map_err(internal)?;
        self.launch(dir, job, args, request_path)
    }
    async fn cancel(&self, id: &str) -> ApiResult<Value> {
        let _guard = self.0.mutation.lock().await;
        let dir = self.directory(id)?;
        let mut job = read(&dir.join("job.json"))?;
        if !matches!(job["status"].as_str(), Some("running" | "cancelling")) {
            return Err(conflict("任务不在运行"));
        }
        // Persist immediately, including during worker initialization. The
        // supervisor forwards this once the worker creates its task directory.
        File::create(dir.join("cancel.request")).map_err(internal)?;
        job["status"] = json!("cancelling");
        write(&dir.join("job.json"), &job)?;
        Ok(job)
    }
}

pub fn router(service: Service) -> Router {
    Router::new()
        .merge(workspace_web::routes())
        .route(
            "/api/native/factor-runs/{id}/detections",
            get(detections::list).post(detections::create),
        )
        .route("/api/native/detections/{id}", get(detections::get))
        .route(
            "/api/native/detections/{id}/warnings",
            get(detections::warnings),
        )
        .route("/api/native/factors/new", post(factors::create))
        .route("/api/native/factor-runs/{id}/market", get(market_view::get))
        .route("/api/native/factor-tasks", get(factors::active))
        .route("/api/native/factor-runs", get(factors::runs))
        .route("/api/native/factor-runs/{id}", get(factors::summary))
        .route(
            "/api/native/factor-runs/{id}/section",
            get(factors::section),
        )
        .route(
            "/api/native/factor-runs/{id}/export.parquet",
            get(factors::export),
        )
        .route(
            "/api/native/projects",
            get(projects::list).post(projects::create),
        )
        .route(
            "/api/native/projects/{id}",
            get(projects::get_one)
                .put(projects::save)
                .delete(projects::delete),
        )
        .route(
            "/api/native/folders",
            get(folders::list).post(folders::edit),
        )
        .route("/api/native/projects/new", post(strategy_template::create))
        .route("/api/native/projects/{id}/copy", post(projects::copy))
        .route("/api/native/projects/{id}/build", post(projects::build))
        .route("/api/native/projects/{id}/runs", post(projects::run))
        .route("/api/native/projects/{id}/preview", post(projects::preview))
        .route(
            "/health",
            get(|| async { Json(json!({"backend":"rust","protocol":1})) }),
        )
        .route(
            "/api/native/simulations",
            get(simulation::list_all).post(simulation::create),
        )
        .route(
            "/api/native/simulations/{id}",
            get(simulation::get_one).delete(deletion::remove),
        )
        .route(
            "/api/native/simulations/{id}/update",
            post(simulation::update),
        )
        .route(
            "/api/native/simulations/{id}/update-latest",
            post(readiness::update),
        )
        .route(
            "/api/native/simulations/{id}/settings",
            post(schedule::settings),
        )
        .route("/api/native/comparison", post(comparison::run))
        .route("/api/native/runs", get(list).post(submit))
        .route(
            "/api/native/runs/{id}",
            get(status).delete(deletion::remove),
        )
        .route("/api/native/runs/{id}/cancel", post(cancel))
        .route("/api/native/runs/{id}/log", get(factors::log))
        .route("/api/native/runs/{id}/resume", post(resume))
        .route("/api/native/runs/{id}/result", get(result))
        .route("/api/native/runs/{id}/report", get(native_report))
        .route("/api/native/runs/{id}/attribution", get(attribution::get))
        .route("/api/native/runs/{id}/market", get(market_view::get))
        .route("/api/native/runs/{id}/report/{section}", get(web_details))
        .route("/api/native/runs/{id}/export.xlsx", get(export_excel))
        .route("/api/native/runs/{id}/artifact", get(artifact_manifest))
        .route("/api/native/runs/{id}/artifact/file", get(snapshot::file))
        .route(
            "/api/native/runs/{id}/artifact/download",
            get(snapshot::download),
        )
        .route(
            "/api/native/runs/{id}/artifact/project",
            post(snapshot::restore),
        )
        .route("/api/native/runs/{id}/details/{section}", get(details))
        .route("/api/runs/{id}", get(web_status))
        .route("/api/runs/{id}/export.xlsx", get(export_excel))
        .route("/api/runs/{id}/cancel", post(cancel))
        .route("/api/runs/{id}/details/{section}", get(web_details))
        .with_state(service)
}
async fn submit(
    State(s): State<Service>,
    Json(r): Json<Submission>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    Ok((StatusCode::ACCEPTED, Json(s.submit(r).await?)))
}
async fn cancel(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(s.cancel(&id).await?))
}
// File parsing is blocking work; keep it off the async HTTP executor.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(internal)?
}
async fn status(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let dir = s.directory(&id)?;
        let mut job = read(&dir.join("job.json"))?;
        job["runtime"] = if dir.join("task/progress.json").exists() {
            TaskReader::new(dir.join("task"))
                .progress()
                .map_err(internal)?
        } else {
            Value::Null
        };
        Ok(Json(job))
    })
    .await
}
async fn result(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let dir = s.directory(&id)?;
        if read(&dir.join("job.json"))?["status"] != "completed" {
            return Err(conflict("结果尚未完成"));
        }
        Ok(Json(read(&dir.join("task/result.json"))?))
    })
    .await
}
#[derive(Deserialize)]
struct Page {
    date: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "page_size")]
    limit: usize,
}
fn page_size() -> usize {
    50
}
async fn details(
    State(s): State<Service>,
    Path((id, section)): Path<(String, String)>,
    Query(p): Query<Page>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        let section = match section.as_str() {
            "orders" => TaskSection::Orders,
            "trades" => TaskSection::Trades,
            "logs" => TaskSection::Logs,
            "warnings" => TaskSection::Warnings,
            "positions" => TaskSection::Positions,
            _ => return Err(ApiError(StatusCode::NOT_FOUND, "记录类型不存在".into())),
        };
        let reader = TaskReader::new(s.directory(&id)?.join("task"));
        let page = reader
            .page(&p.date, section, p.offset, p.limit)
            .map_err(conflict)?;
        Ok(Json(serde_json::to_value(page).map_err(internal)?))
    })
    .await
}

#[derive(Deserialize)]
struct IndexPage {
    #[serde(default)]
    offset: usize,
    #[serde(default = "page_size")]
    limit: usize,
}
async fn list(State(s): State<Service>, Query(p): Query<IndexPage>) -> ApiResult<Json<Value>> {
    list_kind(s, p, false).await
}
async fn list_kind(s: Service, p: IndexPage, simulations: bool) -> ApiResult<Json<Value>> {
    blocking(move|| {
        if p.limit==0 {return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY,"分页数量须大于零".into()));}
        let mut jobs=Vec::new();
        for entry in fs::read_dir(&s.0.root).map_err(internal)? {
            let entry=entry.map_err(internal)?;
            if Uuid::parse_str(&entry.file_name().to_string_lossy()).is_ok() && entry.path().join("job.json").exists() {
                let mut job=read(&entry.path().join("job.json"))?;
                job["parameters"]=read(&entry.path().join("request.json"))?["parameters"].clone();
                if (job["kind"]=="simulation")==simulations && job["kind"] != "factor_compute" && job["kind"] != "factor_detection" && job["kind"] != "preview" { jobs.push(job); }
            }
        }
        jobs.sort_by(|a,b|b["created_at"].as_u64().cmp(&a["created_at"].as_u64()).then_with(||b["id"].as_str().cmp(&a["id"].as_str())));
        let total=jobs.len();
        Ok(Json(json!({"total":total,"offset":p.offset,"items":jobs.into_iter().skip(p.offset).take(p.limit).collect::<Vec<_>>() })))
    }).await
}

#[derive(Deserialize)]
struct WebPage {
    #[serde(default)]
    days_only: bool,
    #[serde(default)]
    start: String,
    #[serde(default)]
    end: String,
    #[serde(default = "first_page")]
    page: u64,
    #[serde(default = "web_page_size")]
    page_size: u64,
}
fn first_page() -> u64 {
    1
}
fn web_page_size() -> u64 {
    30
}
async fn web_details(
    State(s): State<Service>,
    Path((id, section)): Path<(String, String)>,
    Query(p): Query<WebPage>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        if p.days_only {
            return Ok(Json(report::day_summaries(
                &s.directory(&id)?.join("task"), &section, &p.start, &p.end, p.page, p.page_size,
            )?));
        }
        Ok(Json(report::details(
            &s.directory(&id)?.join("task"),
            &section,
            &p.start,
            &p.end,
            p.page,
            p.page_size,
        )?))
    })
    .await
}
async fn native_report(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let dir = s.directory(&id)?;
        let mut job = read(&dir.join("job.json"))?;
        job["parameters"] = read(&dir.join("request.json"))?["parameters"].clone();
        let task = dir.join("task");
        let progress = if task.join("progress.json").exists() {
            TaskReader::new(&task).progress().map_err(internal)?
        } else {
            Value::Null
        };
        // No day is committed during startup; do not manufacture an empty report index.
        let mut summary = if progress["last_completed_date"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
        {
            report::summary(&task)?
        } else {
            Value::Null
        };
        // Detail payloads are paged separately, never retransmitted with chart polling.
        if let Some(summary) = summary.as_object_mut() {
            for key in [
                "trades",
                "orders",
                "logs",
                "warnings",
                "position_history",
                "account",
            ] {
                summary.remove(key);
            }
        }
        Ok(Json(
            json!({"job":job,"progress":progress,"summary":summary}),
        ))
    })
    .await
}
async fn web_status(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let dir = s.directory(&id)?;
        let mut job = read(&dir.join("job.json"))?;
        let task = dir.join("task");
        job["name"] = job["report_metadata"]["name"]
            .as_str()
            .map(|v| json!(v))
            .unwrap_or(job["program"].clone());
        job["source"] = job["report_metadata"]["source"].clone();
        job["frequency"] = job["report_metadata"]["frequency"].clone();
        job["config"] = read(&dir.join("request.json"))?["parameters"].clone();
        job["error_console"] = job["error"].as_str().map(|v| json!(v)).unwrap_or(json!(""));
        for key in ["created_at", "finished_at"] {
            if let Some(seconds) = job[key].as_i64() {
                job[key] =
                    json!(chrono::DateTime::from_timestamp(seconds, 0).map(|t| t.to_rfc3339()));
            }
        }

        job["live_details"] = json!(true);
        if task.join("progress.json").exists() {
            let runtime = TaskReader::new(&task).progress().map_err(internal)?;
            job["progress"] = runtime["progress"].clone();
            job["elapsed_seconds"] = runtime["elapsed_seconds"].clone();
            let result = report::summary(&task)?;
            let rows = result["equity_curve"]
                .as_array()
                .ok_or_else(|| internal("缺少曲线"))?;
            job["start"] = rows
                .first()
                .map(|r| r["date"].clone())
                .unwrap_or(Value::Null);
            job["end"] = rows
                .last()
                .map(|r| r["date"].clone())
                .unwrap_or(Value::Null);
            if result["request"]["start"].is_string() {
                job["start"] = result["request"]["start"].clone();
                job["end"] = result["request"]["end"].clone();
            }
            if job["status"] == "completed" {
                job["result"] = result;
            } else {
                job["preview"] = json!({"equity_curve":rows});
                job["live_trade_totals"] = result["daily_trade_totals"].clone();
                job["warning_console"] = json!(result["warnings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| format!(
                        "{}  {}",
                        r["time"].as_str().unwrap_or(""),
                        r["message"].as_str().unwrap_or("")
                    ))
                    .collect::<Vec<_>>()
                    .join("\n"));
            }
        }
        Ok(Json(job))
    })
    .await
}

async fn export_excel(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Response> {
    blocking(move || {
        let dir = s.directory(&id)?;
        let job = read(&dir.join("job.json"))?;
        if job["status"] != "completed" {
            return Err(conflict("仅已完成回测可导出"));
        }
        let content = excel::workbook(&dir.join("task"), &job)?;
        Ok((
            [
                (
                    "content-type",
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_owned(),
                ),
                (
                    "content-disposition",
                    format!("attachment; filename=backtest-{id}.xlsx"),
                ),
            ],
            content,
        )
            .into_response())
    })
    .await
}

async fn artifact_manifest(
    State(s): State<Service>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        let dir = s.directory(&id)?;
        let path = dir.join("artifact/manifest.json");
        if !path.is_file() {
            return Err(ApiError(StatusCode::NOT_FOUND, "任务没有工程快照".into()));
        }
        let mut value = read(&path)?;
        value["parameters"] = read(&dir.join("request.json"))?["parameters"].clone();
        Ok(Json(value))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResumeRequest {
    end: String,
}
async fn resume(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(r): Json<ResumeRequest>,
) -> ApiResult<Json<Value>> {
    Ok(Json(s.resume(&id, r).await?))
}
