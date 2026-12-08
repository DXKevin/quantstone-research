//! Persisted Shanghai-time schedules. Only explicitly enabled simulations run.
use crate::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    automatic: bool,
    time: String,
}
fn parse_time(value: &str) -> ApiResult<chrono::NaiveTime> {
    let t = chrono::NaiveTime::parse_from_str(value, "%H:%M")
        .map_err(|_| conflict("运行时间须为HH:MM"))?;
    if t.format("%H:%M").to_string() != value {
        return Err(conflict("运行时间须为HH:MM"));
    }
    Ok(t)
}
fn due(job: &Value, timestamp: u64) -> bool {
    if job["kind"] != "simulation"
        || (job["status"] != "completed"
            && !(job["status"] == "waiting_data" && job["start_mode"] == "fresh"))
        || job["run_mode"] != "automatic"
        || job["readiness"] != true
    {
        return false;
    }
    if job["next_check_at"].as_u64().unwrap_or(0) > timestamp {
        return false;
    }
    let Some(time) = job["run_time"].as_str().and_then(|v| parse_time(v).ok()) else {
        return false;
    };
    let Some(utc) = chrono::DateTime::from_timestamp(timestamp as i64, 0) else {
        return false;
    };
    utc.with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .time()
        >= time
}
pub async fn settings(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(r): Json<Settings>,
) -> ApiResult<Json<Value>> {
    parse_time(&r.time)?;
    let _guard = s.0.mutation.lock().await;
    let dir = s.directory(&id)?;
    let mut job = read(&dir.join("job.json"))?;
    if job["kind"] != "simulation" {
        return Err(conflict("不是模拟盘"));
    }
    if r.automatic && job["readiness"] != true {
        return Err(conflict("程序不支持就绪检查，不能启用自动运行"));
    }
    job["run_mode"] = json!(if r.automatic { "automatic" } else { "manual" });
    job["run_time"] = json!(r.time);
    job["next_check_at"] = json!(0);
    write(&dir.join("job.json"), &job)?;
    Ok(Json(job))
}
impl Service {
    pub fn start_scheduler(&self) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            loop {
                interval.tick().await;
                let s = service.clone();
                let ids = blocking(move || {
                    let mut ids = Vec::new();
                    for entry in fs::read_dir(&s.0.root).map_err(internal)? {
                        let entry = entry.map_err(internal)?;
                        if Uuid::parse_str(&entry.file_name().to_string_lossy()).is_ok() {
                            let job = read(&entry.path().join("job.json"))?;
                            if due(&job, now()) {
                                ids.push(job["id"].as_str().unwrap_or_default().to_string());
                            }
                        }
                    }
                    Ok(ids)
                })
                .await;
                let ids = match ids {
                    Ok(ids) => ids,
                    Err(e) => {
                        eprintln!("调度扫描失败: {e:?}");
                        continue;
                    }
                };
                for id in ids {
                    let s = service.clone();
                    tokio::spawn(async move {
                        let prepared = async {
                            let _guard = s.0.mutation.lock().await;
                            let dir = s.directory(&id)?;
                            let mut job = read(&dir.join("job.json"))?;
                            if !due(&job, now()) {
                                return Ok(false);
                            }
                            // Persist before checking so restarts do not cause a retry storm.
                            job["next_check_at"] = json!(now() + 300);
                            write(&dir.join("job.json"), &job)?;
                            Ok::<_, ApiError>(true)
                        }
                        .await;
                        if matches!(prepared, Ok(true)) {
                            if let Err(error) = s.update_latest(&id, None).await {
                                eprintln!("模拟盘{id}就绪检查: {error:?}");
                            }
                        }
                    });
                }
            }
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn respects_market_time_mode_retry_and_terminal_state() {
        let at = chrono::DateTime::parse_from_rfc3339("2024-01-02T10:30:00Z")
            .unwrap()
            .timestamp() as u64;
        let mut job = json!({"kind":"simulation","status":"completed","run_mode":"automatic","readiness":true,"run_time":"18:30"});
        assert!(!due(&job, at - 1));
        assert!(due(&job, at));
        job["next_check_at"] = json!(at + 300);
        assert!(!due(&job, at));
        assert!(due(&job, at + 300));
        job["status"] = json!("failed");
        assert!(!due(&job, at + 300));
        job["status"] = json!("completed");
        job["run_mode"] = json!("manual");
        assert!(!due(&job, at + 300));
        assert!(parse_time("8:30").is_err());
        assert!(parse_time("25:00").is_err());
    }
}
