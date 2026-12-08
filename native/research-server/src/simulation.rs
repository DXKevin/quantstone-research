//! Independent simulated accounts forked from completed native runs.
use crate::*;
use quantstone_backtest_engine::task::FileTask;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    source_run: String,
    name: String,
    /// Explicit target supplied by the caller; not a claim of market readiness.
    end: Option<String>,
}
fn date(value: &str) -> ApiResult<()> {
    let d = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| conflict("非法目标日期"))?;
    if d.to_string() != value {
        return Err(conflict("日期必须为YYYY-MM-DD"));
    }
    Ok(())
}
fn copy_tree(source: &FsPath, target: &FsPath) -> ApiResult<()> {
    let meta = fs::symlink_metadata(source).map_err(internal)?;
    if meta.is_dir() {
        fs::create_dir(target).map_err(internal)?;
        for entry in fs::read_dir(source).map_err(internal)? {
            let entry = entry.map_err(internal)?;
            copy_tree(&entry.path(), &target.join(entry.file_name()))?;
        }
        File::open(target)
            .and_then(|f| f.sync_all())
            .map_err(internal)?;
    } else if meta.is_file() {
        // Deliberately copy, never hard-link mutable task state to its source.
        fs::copy(source, target).map_err(internal)?;
        File::open(target)
            .and_then(|f| f.sync_all())
            .map_err(internal)?;
    } else {
        return Err(conflict("模拟盘快照不允许符号链接或特殊文件"));
    }
    Ok(())
}
fn fork(s: &Service, r: &Create) -> ApiResult<Value> {
    let source = s.directory(&r.source_run)?;
    let mut job = read(&source.join("job.json"))?;
    if job["kind"] == "simulation" || job["status"] != "completed" || job["resumable"] != true {
        return Err(conflict("仅支持从已完成且可续跑的原生回测创建模拟盘"));
    }
    let _source_lock = FileTask::open_for_resume(source.join("task")).map_err(conflict)?;
    let progress = read(&source.join("task/progress.json"))?;
    let receipt = read(&source.join("task/completion.json"))?;
    if progress["status"] != "completed"
        || receipt["execution_id"] != job["execution_id"]
        || !source.join("task/checkpoint.qsr").is_file()
    {
        return Err(conflict("原回测检查点或完成回执不完整"));
    }
    if source.join("task/report-context.json").exists()
        && receipt["report_context_resume_version"] != 1
    {
        return Err(conflict("原回测程序不支持报告快照扩展"));
    }
    let last = progress["last_completed_date"]
        .as_str()
        .ok_or_else(|| conflict("原回测没有完成日期"))?;
    let requested = job["target_end"].as_str().unwrap_or(last);
    if r.end
        .as_deref()
        .is_some_and(|end| end < last || end < requested)
    {
        return Err(conflict("目标日期不能早于原回测区间"));
    }
    let manifest = read(&source.join("artifact/manifest.json"))?;
    let digest = manifest["executable"]["sha256"]
        .as_str()
        .ok_or_else(|| conflict("缺少程序摘要"))?;
    artifact::verify(&source.join("artifact/worker"), digest)?;
    let id = Uuid::new_v4().to_string();
    let pending = s.0.root.join(format!(".simulation-{id}"));
    let target = s.0.root.join(&id);
    fs::create_dir(&pending).map_err(internal)?;
    let result = (|| {
        copy_tree(&source.join("artifact"), &pending.join("artifact"))?;
        artifact::verify(&pending.join("artifact/worker"), digest)?;
        copy_tree(&source.join("request.json"), &pending.join("request.json"))?;
        fs::create_dir(pending.join("task")).map_err(internal)?;
        for item in [
            "days",
            "checkpoint.qsr",
            "progress.json",
            "result.json",
            "completion.json",
        ] {
            copy_tree(
                &source.join("task").join(item),
                &pending.join("task").join(item),
            )?;
        }
        for item in ["report-context.json", "report-contexts"] {
            if source.join("task").join(item).exists() {
                copy_tree(
                    &source.join("task").join(item),
                    &pending.join("task").join(item),
                )?;
            }
        }
        let lineage = json!({"run_id":r.source_run,"execution_id":job["execution_id"],"last_completed_date":last});
        job["id"] = json!(id);
        job["kind"] = json!("simulation");
        job["name"] = json!(r.name.trim());
        job["source_run"] = json!(r.source_run);
        job["lineage"] = lineage;
        job["created_at"] = json!(now());
        job["resume_count"] = json!(0);
        job["pid"] = Value::Null;
        job["run_mode"] = json!("manual");
        job["start_mode"] = json!("continue");
        if job["report_metadata"].is_object() {
            job["report_metadata"]["name"] = json!(r.name.trim());
        }
        File::open(pending.join("task"))
            .and_then(|f| f.sync_all())
            .map_err(internal)?;
        write(&pending.join("job.json"), &job)?;
        fs::rename(&pending, &target).map_err(internal)?;
        File::open(&s.0.root)
            .and_then(|f| f.sync_all())
            .map_err(internal)?;
        Ok(job)
    })();
    if result.is_err() && pending.exists() {
        let _ = fs::remove_dir_all(pending);
    }
    result
}
pub async fn create(
    State(s): State<Service>,
    Json(r): Json<Create>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if let Some(end) = &r.end {
        date(end)?;
    }
    if r.name.trim().is_empty() {
        return Err(conflict("模拟盘名称不能为空"));
    }
    let end = r.end.clone();
    let job = {
        let _guard = s.0.mutation.lock().await;
        let service = s.clone();
        blocking(move || fork(&service, &r)).await?
    };
    let id = job["id"].as_str().unwrap();
    // Creation succeeds independently of update readiness; retain the new account
    // and return its id even if the update is rejected before worker launch.
    let update = if let Some(end) = end {
        s.resume(id, ResumeRequest { end }).await
    } else {
        s.update_latest(id, None).await
    };
    let updated = match update {
        Ok(job) => job,
        Err(e) => {
            let _guard = s.0.mutation.lock().await;
            let directory = s.directory(id)?;
            let mut latest = read(&directory.join("job.json"))?;
            latest["update_error"] = json!(e.1);
            write(&directory.join("job.json"), &latest)?;
            latest
        }
    };
    Ok((StatusCode::ACCEPTED, Json(updated)))
}
fn require_simulation(s: &Service, id: &str) -> ApiResult<()> {
    if read(&s.directory(id)?.join("job.json"))?["kind"] != "simulation" {
        return Err(ApiError(StatusCode::NOT_FOUND, "模拟盘不存在".into()));
    }
    Ok(())
}
pub async fn update(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(r): Json<ResumeRequest>,
) -> ApiResult<Json<Value>> {
    require_simulation(&s, &id)?;
    Ok(Json(s.resume(&id, r).await?))
}
pub async fn get_one(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    require_simulation(&s, &id)?;
    status(State(s), Path(id)).await
}
pub async fn list_all(
    State(s): State<Service>,
    Query(p): Query<IndexPage>,
) -> ApiResult<Json<Value>> {
    list_kind(s, p, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copies_are_independent_and_links_are_rejected() {
        let root = std::env::temp_dir().join(format!("qs-simulation-copy-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("source")).unwrap();
        fs::write(root.join("source/state"), "original").unwrap();
        copy_tree(&root.join("source"), &root.join("copy")).unwrap();
        fs::write(root.join("copy/state"), "changed").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("source/state")).unwrap(),
            "original"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("source/state"), root.join("link")).unwrap();
            assert!(copy_tree(&root.join("link"), &root.join("bad")).is_err());
            assert!(!root.join("bad").exists());
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn target_dates_are_canonical_calendar_dates() {
        assert!(date("2024-02-29").is_ok());
        for value in ["2023-02-29", "2024-2-1", "today", ""] {
            assert!(date(value).is_err());
        }
    }
}
