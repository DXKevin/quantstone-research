//! Delete only explicitly selected terminal tasks; worker/check locks prevent races.
use crate::*;

pub async fn remove(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let guard = {
        let mut checks = s.0.checks.lock().await;
        checks
            .entry(id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _check = guard
        .try_lock_owned()
        .map_err(|_| conflict("任务正在检查数据，请稍后删除"))?;
    let shared = s.clone();
    let _mutation = shared.0.mutation.lock().await;
    blocking(move || {
        let dir = s.directory(&id)?;
        let job = read(&dir.join("job.json"))?;
        if matches!(
            job["status"].as_str(),
            Some("starting" | "running" | "cancelling")
        ) {
            return Err(conflict("请先停止任务，再删除"));
        }
        for entry in fs::read_dir(&s.0.root).map_err(internal)? {
            let d = entry.map_err(internal)?.path();
            if d.join("job.json").is_file()
                && read(&d.join("job.json"))?["parent_calculation"] == id
            {
                return Err(conflict("请先删除该计算记录下的检测记录"));
            }
        }
        let _task = if dir.join("task").is_dir() {
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join("task/.writer.lock"))
                .map_err(internal)?;
            lock.try_lock()
                .map_err(|_| conflict("任务进程仍在写入，不能删除"))?;
            Some(lock)
        } else {
            None
        };
        let trash = s.0.root.join(format!(".deleted-{}", Uuid::new_v4()));
        fs::rename(&dir, &trash).map_err(internal)?;
        fs::remove_dir_all(trash).map_err(internal)?;
        Ok(Json(json!({"deleted":id})))
    })
    .await
}
