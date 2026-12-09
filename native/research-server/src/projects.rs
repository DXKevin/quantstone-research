//! Native multi-file Rust strategy projects. Builds and executions use immutable sources.
use crate::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    #[serde(default = "strategy_kind")]
    pub kind: String,
    #[serde(default = "empty_config")]
    pub configuration: Value,
    pub name: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub entrypoint: String,
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub resumable: bool,
    #[serde(default)]
    pub readiness: bool,
    pub source: String,
    #[serde(default)]
    pub revision: Option<u64>,
}
fn empty_config() -> Value {
    json!({})
}
fn strategy_kind() -> String {
    "strategy".into()
}
fn invalid(message: &str) -> ApiError {
    ApiError(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}
fn validate(d: &Draft) -> ApiResult<()> {
    if !d.configuration.is_object() {
        return Err(invalid("工程配置必须是对象"));
    }
    if !matches!(d.kind.as_str(), "strategy" | "factor") {
        return Err(invalid("工程类型无效"));
    }
    if d.kind == "factor" && (d.resumable || d.readiness) {
        return Err(invalid("因子计算不使用模拟盘续跑协议"));
    }
    if d.name.trim().is_empty()
        || d.entrypoint.is_empty()
        || !d
            .entrypoint
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return Err(invalid(
            "名称不能为空，程序名只能包含字母、数字、下划线与连字符",
        ));
    }
    if !matches!(d.source.as_str(), "sdk" | "demo") {
        return Err(invalid("数据源须为sdk或demo"));
    }
    if !d.files.contains_key("Cargo.toml") {
        return Err(invalid("工程缺少Cargo.toml"));
    }
    for name in d.files.keys() {
        if name.is_empty()
            || name.contains('\\')
            || name.split('/').any(|p| {
                p.is_empty() || p == "." || p == ".." || matches!(p, "target" | ".git" | ".cargo")
            })
            || FsPath::new(name).is_absolute()
        {
            return Err(invalid(
                "文件名必须是工程内的普通相对路径，不能写入构建/配置目录",
            ));
        }
    }
    if d.readiness && !d.resumable {
        return Err(invalid("就绪检查需要启用续跑能力"));
    }
    Ok(())
}
fn digest(d: &Draft) -> String {
    let input = json!({"kind":d.kind,"files":d.files,"entrypoint":d.entrypoint,"source":d.source,"resumable":d.resumable,"readiness":d.readiness});
    format!("{:x}", Sha256::digest(serde_json::to_vec(&input).unwrap()))
}
fn directory(s: &Service, id: &str) -> ApiResult<PathBuf> {
    let id =
        Uuid::parse_str(id).map_err(|_| ApiError(StatusCode::NOT_FOUND, "工程不存在".into()))?;
    let p = s.0.root.join("projects").join(id.to_string());
    if !p.join("project.json").is_file() {
        return Err(ApiError(StatusCode::NOT_FOUND, "工程不存在".into()));
    }
    Ok(p)
}
fn draft(value: &Value) -> ApiResult<Draft> {
    serde_json::from_value(value["draft"].clone()).map_err(internal)
}
fn log_tail(path: &FsPath) -> ApiResult<String> {
    if !path.exists() {
        return Ok(String::new());
    }
    let mut f = File::open(path).map_err(internal)?;
    let size = f.metadata().map_err(internal)?.len();
    f.seek(SeekFrom::Start(size.saturating_sub(128 * 1024)))
        .map_err(internal)?;
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes).map_err(internal)?;
    // A tail may start inside a UTF-8 character or Cargo JSON record.
    let bytes = if size > 128 * 1024 {
        bytes.splitn(2, |b| *b == b'\n').nth(1).unwrap_or(&[])
    } else {
        &bytes
    };
    let text = String::from_utf8_lossy(bytes);
    Ok(text
        .lines()
        .filter_map(|line| match serde_json::from_str::<Value>(line) {
            Ok(v) => v["message"]["rendered"].as_str().map(str::to_owned),
            Err(_) => Some(line.to_owned()),
        })
        .collect::<Vec<_>>()
        .join("\n"))
}
fn build_status(dir: &FsPath) -> ApiResult<Value> {
    let p = dir.join("build.json");
    if !p.exists() {
        return Ok(Value::Null);
    }
    let mut b = read(&p)?;
    let id = b["id"]
        .as_str()
        .ok_or_else(|| internal("missing build id"))?;
    Uuid::parse_str(id).map_err(internal)?;
    b["log"] = json!(log_tail(&dir.join("builds").join(id).join("compiler.log"))?);
    Ok(b)
}
pub fn recover(root: &FsPath) -> ApiResult<()> {
    let root = root.join("projects");
    fs::create_dir_all(&root).map_err(internal)?;
    for e in fs::read_dir(root).map_err(internal)? {
        let p = e.map_err(internal)?.path().join("build.json");
        if !p.is_file() {
            continue;
        }
        let mut b = read(&p)?;
        if b["status"] == "running" {
            b["status"] = json!("interrupted");
            b["error"] = json!("服务重启，编译结果未发布，请重新编译");
            write(&p, &b)?;
        }
    }
    Ok(())
}
pub async fn list(State(s): State<Service>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let mut items = vec![];
        for e in fs::read_dir(s.0.root.join("projects")).map_err(internal)? {
            let dir = e.map_err(internal)?.path();
            if !dir.join("project.json").is_file() {
                continue;
            }
            let mut p = read(&dir.join("project.json"))?;
            p["draft"].as_object_mut().unwrap().remove("files");
            let mut b = if dir.join("build.json").is_file() {
                read(&dir.join("build.json"))?
            } else {
                Value::Null
            };
            if let Some(b) = b.as_object_mut() {
                b.remove("log");
            }
            p["build"] = b;
            items.push(p);
        }
        let mut jobs = vec![];
        for entry in fs::read_dir(&s.0.root).map_err(internal)? {
            let path=entry.map_err(internal)?.path().join("job.json");
            if path.is_file() { jobs.push(read(&path)?); }
        }
        let parents: BTreeMap<String,String> = jobs.iter().filter(|j|j["kind"]=="factor_compute").filter_map(|j|Some((j["id"].as_str()?.into(),j["program"].as_str()?.into()))).collect();
        for project in &mut items {
            let own: Vec<_>=jobs.iter().filter(|j|j.get("strategy_project").unwrap_or(&j["program"])==&project["id"] && matches!(j["kind"].as_str(),Some("backtest"|"factor_compute"))).collect();
            let latest=own.iter().max_by_key(|j|j["created_at"].as_u64().unwrap_or(0));
            let detections=jobs.iter().filter(|j|j["parent_calculation"].as_str().and_then(|id|parents.get(id)).is_some_and(|p|Some(p.as_str())==project["id"].as_str())).count();
            project["activity"]=json!({"count":own.len(),"detections":detections,"status":latest.map(|j|j["status"].clone())});
        }
        items.sort_by_key(|v| std::cmp::Reverse(v["updated_at"].as_u64().unwrap_or(0)));
        Ok(Json(json!({"items":items})))
    })
    .await
}
pub async fn create(
    State(s): State<Service>,
    Json(mut d): Json<Draft>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    validate(&d)?;
    let _lock = s.0.mutation.lock().await;
    d.revision = Some(1);
    let id = Uuid::new_v4().to_string();
    let dir = s.0.root.join("projects").join(&id);
    fs::create_dir(&dir).map_err(internal)?;
    let value = json!({"id":id,"created_at":now(),"updated_at":now(),"draft":d});
    write(&dir.join("project.json"), &value)?;
    Ok((StatusCode::CREATED, Json(value)))
}
pub async fn get_one(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let dir = directory(&s, &id)?;
        let mut p = read(&dir.join("project.json"))?;
        p["build"] = build_status(&dir)?;
        if p["build"].is_object() {
            p["build"]["matches_current"] = json!(p["build"]["digest"] == digest(&draft(&p)?));
        }
        Ok(Json(p))
    })
    .await
}
pub async fn save(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(mut d): Json<Draft>,
) -> ApiResult<Json<Value>> {
    validate(&d)?;
    let _lock = s.0.mutation.lock().await;
    let dir = directory(&s, &id)?;
    let mut p = read(&dir.join("project.json"))?;
    let revision = p["draft"]["revision"].as_u64().unwrap_or(1);
    if d.revision != Some(revision) {
        return Err(conflict("工程已更新，请刷新后再保存"));
    }
    d.revision = Some(revision + 1);
    p["draft"] = json!(d);
    p["updated_at"] = json!(now());
    write(&dir.join("project.json"), &p)?;
    Ok(Json(p))
}
pub async fn copy(
    State(s): State<Service>,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dir = directory(&s, &id)?;
    let mut d = draft(&read(&dir.join("project.json"))?)?;
    d.name.push_str(" · 副本");
    d.revision = None;
    create(State(s), Json(d)).await
}
pub async fn delete(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let _lock = s.0.mutation.lock().await;
    let dir = directory(&s, &id)?;
    if dir.join("build.json").exists() && read(&dir.join("build.json"))?["status"] == "running" {
        return Err(conflict("编译中不能删除工程"));
    }
    // Runs own their executable/source snapshots. Removing a draft never removes reports.
    blocking(move || fs::remove_dir_all(dir).map_err(internal)).await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn build(
    State(s): State<Service>,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let _lock = s.0.mutation.lock().await;
    let dir = directory(&s, &id)?;
    let d = draft(&read(&dir.join("project.json"))?)?;
    validate(&d)?;
    if dir.join("build.json").exists() && read(&dir.join("build.json"))?["status"] == "running" {
        return Err(conflict("工程正在编译"));
    }
    let build_id = Uuid::new_v4().to_string();
    let folder = dir.join("builds").join(&build_id);
    let source = folder.join("source");
    fs::create_dir_all(&source).map_err(internal)?;
    for (name, text) in &d.files {
        let file = source.join(name);
        fs::create_dir_all(file.parent().unwrap()).map_err(internal)?;
        fs::write(file, text).map_err(internal)?;
    }
    let log = File::create(folder.join("compiler.log")).map_err(internal)?;
    let mut child = tokio::process::Command::new("cargo")
        .args([
            "build",
            "--release",
            "--message-format=json-render-diagnostics",
            "--bin",
            &d.entrypoint,
            "--manifest-path",
        ])
        .arg(source.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(dir.join("build-cache"))
        .current_dir(&source)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(internal)?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .map_err(internal)?;
    let status = json!({"id":build_id,"status":"running","digest":digest(&d),"started_at":now(),"revision":d.revision});
    write(&dir.join("build.json"), &status)?;
    let mut finished = status.clone();
    let service = s.clone();
    tokio::spawn(async move {
        let outcome = child.wait().await;
        // Build publication is independent from edits: only an equal current digest can run it.
        let result = (|| -> ApiResult<Value> {
            if !outcome.map_err(internal)?.success() {
                return Err(conflict("编译失败，查看编译日志"));
            }
            let executable = dir.join("build-cache/release").join(&d.entrypoint);
            if !executable.is_file() {
                return Err(conflict("Cargo没有生成指定的可执行程序"));
            }
            fs::copy(&executable, folder.join("worker")).map_err(internal)?;
            let sha = format!(
                "{:x}",
                Sha256::digest(fs::read(folder.join("worker")).map_err(internal)?)
            );
            let mut files: Vec<PathBuf> = d.files.keys().map(PathBuf::from).collect();
            if source.join("Cargo.lock").is_file() && !d.files.contains_key("Cargo.lock") {
                files.push("Cargo.lock".into());
            }
            let manifest = json!({"sha256":sha,"files":files});
            write(&folder.join("manifest.json"), &manifest)?;
            Ok(manifest)
        })();
        finished["finished_at"] = json!(now());
        match result {
            Ok(m) => {
                finished["status"] = json!("completed");
                finished["artifact"] = m;
            }
            Err(e) => {
                finished["status"] = json!("failed");
                finished["error"] = json!(e.1);
            }
        }
        let _guard = service.0.mutation.lock().await;
        if let Err(e) = write(&dir.join("build.json"), &finished) {
            eprintln!("发布编译状态失败: {}", e.1);
        }
    });
    Ok((StatusCode::ACCEPTED, Json(status)))
}
pub fn resolve(s: &Service, id: &str) -> ApiResult<Program> {
    let dir = directory(s, id)?;
    let d = draft(&read(&dir.join("project.json"))?)?;
    if !dir.join("build.json").exists() {
        return Err(conflict("请先编译策略工程"));
    }
    let b = read(&dir.join("build.json"))?;
    if b["status"] != "completed" || b["digest"] != digest(&d) {
        return Err(conflict("当前代码或运行设置尚未通过编译，请重新编译"));
    }
    let folder = dir.join("builds").join(
        b["id"]
            .as_str()
            .ok_or_else(|| internal("missing build id"))?,
    );
    let manifest = read(&folder.join("manifest.json"))?;
    Ok(Program {
        executable: folder.join("worker"),
        args: vec![],
        revision: b["digest"].as_str().unwrap().into(),
        sha256: Some(
            manifest["sha256"]
                .as_str()
                .ok_or_else(|| internal("missing binary digest"))?
                .into(),
        ),
        resumable: d.resumable,
        readiness: d.readiness,
        source: Some(artifact::Source {
            root: folder.join("source"),
            files: serde_json::from_value(manifest["files"].clone()).map_err(internal)?,
        }),
        report: Some(ReportMetadata {
            name: d.name,
            source: d.source,
            frequency: "1d".into(),
        }),
    })
}
pub async fn run(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(parameters): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    // submit holds the project mutation guard through artifact capture.
    let value = s
        .submit(Submission {
            program: id,
            parameters,
        })
        .await?;
    Ok((StatusCode::ACCEPTED, Json(value)))
}

// Caller holds the project mutation guard; the snapshot travels with the run.
pub fn snapshot_metadata(s: &Service, id: &str) -> ApiResult<Value> {
    let dir = directory(s, id)?;
    let d = draft(&read(&dir.join("project.json"))?)?;
    let b = read(&dir.join("build.json"))?;
    Ok(
        json!({"configuration":d.configuration,"kind":d.kind,"name":d.name,"folder":d.folder,"description":d.description,"tags":d.tags,
        "entrypoint":d.entrypoint,"source":d.source,"resumable":d.resumable,"readiness":d.readiness,
        "build_id":b["id"],"started_at":b["started_at"],"finished_at":b["finished_at"],
        "command":["cargo","build","--release","--bin",d.entrypoint]}),
    )
}

pub async fn preview(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(parameters): Json<Value>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let dir = directory(&s, &id)?;
    if read(&dir.join("project.json"))?["draft"]["kind"] == "factor" {
        return Err(conflict("因子编译不运行正式计算"));
    }
    let value = s
        .submit_kind(
            Submission {
                program: id,
                parameters,
            },
            "preview",
            None,
        )
        .await?;
    Ok((StatusCode::ACCEPTED, Json(value)))
}

/// Capture presentation metadata separately from worker parameters. The source manifest
/// defines fields; changing a run's values never changes the compiled code digest.
pub fn experiment(s: &Service, id: &str, parameters: &mut Value) -> ApiResult<Value> {
    let metadata = parameters
        .as_object_mut()
        .unwrap()
        .remove("experiment")
        .unwrap_or(json!({}));
    let name = metadata
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let notes = metadata
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !metadata.is_object() || name.len() > 600 || notes.len() > 12000 {
        return Err(invalid("报告名称或备注格式无效"));
    }
    let schema = if s.0.programs.contains_key(id) {
        json!([])
    } else {
        let d = draft(&read(&directory(s, id)?.join("project.json"))?)?;
        if d.kind == "factor" {
            return Ok(Value::Null);
        }
        match d.files.get("strategy.parameters.json") {
            Some(text) => {
                serde_json::from_str(text).map_err(|_| invalid("策略参数定义不是有效JSON"))?
            }
            None => json!([]),
        }
    };
    let values = parameters.get("params").cloned().unwrap_or(json!({}));
    let summary = validate_parameters(&schema, &values)?;
    Ok(json!({"name":name,"notes":notes,"parameters":values,"parameter_summary":summary}))
}
fn validate_parameters(schema: &Value, values: &Value) -> ApiResult<Vec<Value>> {
    let fields = schema
        .as_array()
        .ok_or_else(|| invalid("策略参数定义必须为数组"))?;
    let params = values
        .as_object()
        .ok_or_else(|| invalid("策略参数必须为对象"))?;
    let mut keys = std::collections::BTreeSet::new();
    let mut summary = Vec::new();
    for field in fields {
        let key = field["key"]
            .as_str()
            .ok_or_else(|| invalid("参数缺少key"))?;
        if !keys.insert(key) {
            return Err(invalid("参数key重复"));
        }
        let value = params.get(key).ok_or_else(|| invalid("缺少策略参数"))?;
        let display = match field["type"].as_str() {
            Some("integer") => {
                let n = value.as_i64().ok_or_else(|| invalid("参数必须是整数"))?;
                if field["min"].as_i64().is_some_and(|m| n < m)
                    || field["max"].as_i64().is_some_and(|m| n > m)
                {
                    return Err(invalid("策略参数超出允许范围"));
                }
                value.clone()
            }
            Some("select") => {
                let options = field["options"]
                    .as_array()
                    .ok_or_else(|| invalid("参数缺少选项"))?;
                options
                    .iter()
                    .find(|o| o["value"] == *value)
                    .ok_or_else(|| invalid("策略参数选项无效"))?["label"]
                    .clone()
            }
            _ => return Err(invalid("不支持的策略参数类型")),
        };
        summary.push(json!({"key":key,"label":field["label"],"value":value,"display":display}));
    }
    if params.keys().any(|key| !keys.contains(key.as_str())) {
        return Err(invalid("存在未声明的策略参数"));
    }
    Ok(summary)
}
#[cfg(test)]
mod parameter_tests {
    use super::*;
    #[test]
    fn validates_parameters_and_preserves_display_snapshot() {
        let schema = json!([{"key":"pool","label":"股票池","type":"select","options":[{"value":"a","label":"测试池"}]},{"key":"count","label":"数量","type":"integer","min":1}]);
        let result = validate_parameters(&schema, &json!({"pool":"a","count":100})).unwrap();
        assert_eq!(result[0]["display"], "测试池");
        for values in [
            json!({"pool":"b","count":100}),
            json!({"pool":"a","count":0}),
            json!({"pool":"a","count":1.5}),
            json!({"pool":"a"}),
            json!({"pool":"a","count":100,"extra":1}),
        ] {
            assert!(validate_parameters(&schema, &values).is_err());
        }
    }
}
