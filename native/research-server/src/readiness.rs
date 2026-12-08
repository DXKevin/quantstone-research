//! Read-only strategy-specific data readiness checks, separate from account execution.
use crate::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Latest {
    pub through: Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Day {
    date: String,
    missing: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Report {
    schema_version: u8,
    execution_id: String,
    after: String,
    through: String,
    calendar_complete: bool,
    days: Vec<Day>,
    missing: Vec<String>,
}
fn valid_date(value: &str) -> ApiResult<()> {
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| conflict("非法就绪检查日期"))?;
    if date.to_string() != value {
        return Err(conflict("日期必须为YYYY-MM-DD"));
    }
    Ok(())
}
pub(crate) fn closed_day(timestamp: u64) -> String {
    let utc = chrono::DateTime::from_timestamp(timestamp as i64, 0).expect("system timestamp");
    let local = utc.with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap());
    let date = if local.time() < chrono::NaiveTime::from_hms_opt(15, 0, 0).unwrap() {
        local.date_naive().pred_opt().unwrap()
    } else {
        local.date_naive()
    };
    date.to_string()
}
fn target(report: &Report, id: &str, after: &str, through: &str) -> ApiResult<Option<String>> {
    if report.schema_version != 1
        || report.execution_id != id
        || report.after != after
        || report.through != through
    {
        return Err(conflict("就绪检查回执与本次请求不匹配"));
    }
    let mut previous = after;
    let mut ready = None;
    let mut blocked = !report.calendar_complete || !report.missing.is_empty();
    for day in &report.days {
        valid_date(&day.date)?;
        if day.date.as_str() <= previous || day.date.as_str() > through {
            return Err(conflict("就绪检查交易日顺序或区间非法"));
        }
        previous = &day.date;
        blocked |= !day.missing.is_empty();
        if !blocked {
            ready = Some(day.date.clone());
        }
    }
    Ok(ready)
}
impl Service {
    pub async fn update_latest(&self, id: &str, through: Option<String>) -> ApiResult<Value> {
        let dir = self.directory(id)?;
        // Per-account guard: a slow SDK check must not block unrelated cancellation/updates.
        let guard = {
            let mut checks = self.0.checks.lock().await;
            checks
                .entry(id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let _check = guard
            .try_lock_owned()
            .map_err(|_| conflict("该模拟盘正在检查数据"))?;
        let job = read(&dir.join("job.json"))?;
        let fresh = job["status"] == "waiting_data" && job["start_mode"] == "fresh";
        if job["kind"] != "simulation" || (job["status"] != "completed" && !fresh) {
            return Err(conflict("仅已完成的模拟盘可以检查更新"));
        }
        if job["readiness"] != true {
            return Err(conflict("该任务程序未声明支持数据就绪检查"));
        }
        let after = if fresh {
            let request = read(&dir.join("request.json"))?;
            let start = request["parameters"]["start"]
                .as_str()
                .ok_or_else(|| conflict("缺少起始日"))?;
            chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d")
                .map_err(internal)?
                .pred_opt()
                .ok_or_else(|| conflict("起始日非法"))?
                .to_string()
        } else {
            TaskReader::new(dir.join("task"))
                .progress()
                .map_err(internal)?["last_completed_date"]
                .as_str()
                .ok_or_else(|| conflict("缺少最后完成日期"))?
                .to_owned()
        };
        let closed = closed_day(now());
        let through = through.unwrap_or(closed.clone());
        valid_date(&through)?;
        if through > closed {
            return Err(conflict("不能检查尚未收盘的未来日期"));
        }
        if through <= after {
            return Ok(job);
        }
        let manifest = read(&dir.join("artifact/manifest.json"))?;
        let worker = dir.join("artifact/worker");
        let expected = manifest["executable"]["sha256"]
            .as_str()
            .ok_or_else(|| conflict("缺少程序摘要"))?
            .to_owned();
        let verify_worker = worker.clone();
        blocking(move || artifact::verify(&verify_worker, &expected)).await?;
        let probe_id = Uuid::new_v4().to_string();
        let probe = dir.join("checks").join(&probe_id);
        fs::create_dir_all(&probe).map_err(internal)?;
        let mut input = read(&dir.join("request.json"))?;
        input["mode"] = json!("probe");
        input["execution_id"] = json!(probe_id);
        input["after"] = json!(after);
        input["through"] = json!(through);
        // Supply holdings as data, never expose a writable checkpoint path to the probe.
        if fresh {
            input["positions"] = json!([]);
        } else {
            let last_day_path = dir.join("task/days").join(format!("{after}.json"));
            let last_day = blocking(move || read(&last_day_path)).await?;
            input["positions"] = last_day["position_history"]["positions"]
                .as_array()
                .ok_or_else(|| conflict("缺少最后完成日持仓，不能判断所需行情"))?
                .clone()
                .into();
        }

        write(&probe.join("request.json"), &input)?;
        let args: Vec<String> =
            serde_json::from_value(manifest["args"].clone()).map_err(internal)?;
        let log = File::create(probe.join("process.log")).map_err(internal)?;
        let outcome = async {
            let mut child = tokio::process::Command::new(worker)
                .args(args)
                .arg(probe.join("request.json"))
                .arg(&probe)
                .stdin(Stdio::null())
                .stdout(log.try_clone().map_err(internal)?)
                .stderr(log)
                .kill_on_drop(true)
                .spawn()
                .map_err(internal)?;
            let exit = tokio::time::timeout(std::time::Duration::from_secs(120), child.wait())
                .await
                .map_err(|_| conflict("数据就绪检查超时"))?
                .map_err(internal)?;
            if !exit.success() {
                return Err(conflict("数据就绪检查失败，详见检查日志"));
            }
            let report: Report =
                serde_json::from_value(read(&probe.join("readiness.json"))?).map_err(internal)?;
            let ready = target(&report, &probe_id, &after, &through)?;
            Ok((report, ready))
        }
        .await;
        let _mutation = self.0.mutation.lock().await;
        let mut current = read(&dir.join("job.json"))?;
        if current["execution_id"] != job["execution_id"] || current["status"] != job["status"] {
            return Err(conflict("检查期间模拟盘状态已改变，请重新检查"));
        }
        let (report, ready) = match outcome {
            Ok(value) => value,
            Err(e) => {
                current["data_readiness"] = json!({"state":"check_failed","checked_at":now(),"check_id":probe_id,"error":e.1});
                write(&dir.join("job.json"), &current)?;
                return Err(e);
            }
        };
        let waiting = !report.calendar_complete
            || !report.missing.is_empty()
            || report.days.iter().any(|d| !d.missing.is_empty());
        current["data_readiness"] = json!({"state":if waiting {"waiting_data"}else if ready.is_some(){"ready"}else{"up_to_date"},"checked_at":now(),"check_id":probe_id,"ready_through":ready,"report":report});
        write(&dir.join("job.json"), &current)?;
        drop(_mutation);
        if let Some(end) = ready {
            if fresh {
                let _mutation = self.0.mutation.lock().await;
                let mut request = read(&dir.join("request.json"))?;
                request["parameters"]["end"] = json!(end);
                write(&dir.join("request.json"), &request)?;
                current["target_end"] = json!(end);
                current["status"] = json!("starting");
                current["execution_id"] = request["execution_id"].clone();
                let args = serde_json::from_value(manifest["args"].clone()).map_err(internal)?;
                return self.launch(dir.clone(), current, args, dir.join("request.json"));
            }
            self.resume(id, ResumeRequest { end }).await
        } else {
            Ok(current)
        }
    }
}
pub async fn update(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(request): Json<Latest>,
) -> ApiResult<Json<Value>> {
    Ok(Json(s.update_latest(&id, request.through).await?))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn report() -> Report {
        Report {
            schema_version: 1,
            execution_id: "check".into(),
            after: "2024-01-01".into(),
            through: "2024-01-05".into(),
            calendar_complete: true,
            missing: vec![],
            days: vec![
                Day {
                    date: "2024-01-02".into(),
                    missing: vec![],
                },
                Day {
                    date: "2024-01-03".into(),
                    missing: vec!["factor".into()],
                },
                Day {
                    date: "2024-01-04".into(),
                    missing: vec![],
                },
            ],
        }
    }
    #[test]
    fn never_skips_a_missing_day() {
        let mut r = report();
        assert_eq!(
            target(&r, "check", &r.after, &r.through).unwrap(),
            Some("2024-01-02".into())
        );
        r.calendar_complete = false;
        assert!(target(&r, "check", &r.after, &r.through).unwrap().is_none());
        r.calendar_complete = true;
        r.missing.push("calendar".into());
        assert!(target(&r, "check", &r.after, &r.through).unwrap().is_none());
    }
    #[test]
    fn rejects_wrong_receipts_or_dates() {
        let mut r = report();
        assert!(target(&r, "other", &r.after, &r.through).is_err());
        r.days[2].date = "2024-01-03".into();
        assert!(target(&r, "check", &r.after, &r.through).is_err());
        r.days[2].date = "2024-01-06".into();
        assert!(target(&r, "check", &r.after, &r.through).is_err());
    }
    #[test]
    fn only_closed_shanghai_dates() {
        let time = |v: &str| chrono::DateTime::parse_from_rfc3339(v).unwrap().timestamp() as u64;
        assert_eq!(closed_day(time("2024-01-02T06:59:59Z")), "2024-01-01");
        assert_eq!(closed_day(time("2024-01-02T07:00:00Z")), "2024-01-02");
    }
}
