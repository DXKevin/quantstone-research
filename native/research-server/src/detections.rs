//! Detection records belong to a completed calculation and freeze their settings.
use crate::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    groups: usize,
    schedule: Schedule,
    #[serde(default = "yes")]
    price_limits: bool,
}
fn yes() -> bool {
    true
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    entry_day: usize,
    entry_time: String,
    exit_time: String,
    holding_days: usize,
    signal_every: usize,
}
pub async fn create(
    State(s): State<Service>,
    Path(id): Path<String>,
    Json(c): Json<Settings>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if !(2..=20).contains(&c.groups)
        || c.schedule.entry_day > 1
        || c.schedule.holding_days == 0
        || c.schedule.signal_every == 0
        || [&c.schedule.entry_time, &c.schedule.exit_time]
            .iter()
            .any(|s| !matches!(s.as_str(), "09:30" | "15:00" | "vwap"))
    {
        return Err(conflict("检测配置无效"));
    }
    if !s.0.programs.contains_key("factor-detection") {
        return Err(conflict("尚未安装原生因子检测程序"));
    }
    let guard = {
        let mut checks = s.0.checks.lock().await;
        checks
            .entry(id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _guard = guard.lock_owned().await;
    let source = s.directory(&id)?;
    let job = read(&source.join("job.json"))?;
    if job["kind"] != "factor_compute" || job["status"] != "completed" {
        return Err(conflict("只支持检测已完成的因子计算"));
    }
    let parameters = json!({"source":source.join("task"),"groups":c.groups,"schedule":c.schedule,"price_limits":c.price_limits});
    let job = s
        .submit_kind(
            Submission {
                program: "factor-detection".into(),
                parameters,
            },
            "factor_detection",
            Some(&id),
        )
        .await?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}
pub async fn list(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move||{
 s.directory(&id)?;let mut items=vec![];for entry in fs::read_dir(&s.0.root).map_err(internal)?{let d=entry.map_err(internal)?.path();if !d.join("job.json").is_file(){continue}let mut j=read(&d.join("job.json"))?;if j["kind"]!="factor_detection"||j["parent_calculation"]!=id{continue}j["settings"]=read(&d.join("request.json"))?["parameters"].clone();j["settings"].as_object_mut().unwrap().remove("source");if j["status"]=="completed"{let r=read(&d.join("task/result.json"))?;j["metrics"]=json!({"mean_ic":r["mean_ic"],"icir":r["icir"],"positive_ratio":r["positive_ratio"],"direction":r["direction"],"observations":r["observations"]});}items.push(j);}items.sort_by_key(|r|std::cmp::Reverse(r["created_at"].as_u64().unwrap_or(0)));Ok(Json(json!({"items":items})))
}).await
}
pub async fn get(State(s): State<Service>, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let d = s.directory(&id)?;
        let job = read(&d.join("job.json"))?;
        if job["kind"] != "factor_detection" {
            return Err(conflict("不是检测记录"));
        }
        let progress = if d.join("task/progress.json").exists() {
            read(&d.join("task/progress.json"))?
        } else {
            Value::Null
        };
        let result = if job["status"] == "completed" {
            read(&d.join("task/result.json"))?
        } else {
            Value::Null
        };
        Ok(Json(json!({"job":job,"progress":progress,"result":result})))
    })
    .await
}
#[derive(Deserialize)]
pub struct WarningPage {
    kind: String,
    #[serde(default = "first_page")]
    page: u64,
}
pub async fn warnings(
    State(s): State<Service>,
    Path(id): Path<String>,
    Query(q): Query<WarningPage>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        if q.page == 0 {
            return Err(conflict("页码须大于零"));
        }
        let d = s.directory(&id)?;
        let job = read(&d.join("job.json"))?;
        if job["kind"] != "factor_detection" || job["status"] != "completed" {
            return Err(conflict("检测尚未完成"));
        }
        let db = rusqlite::Connection::open_with_flags(
            d.join("task/warnings.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(internal)?;
        let total: u64 = db
            .query_row(
                "SELECT COUNT(*) FROM warnings WHERE kind=?1",
                [&q.kind],
                |r| r.get(0),
            )
            .map_err(internal)?;
        let offset = (q.page - 1)
            .checked_mul(50)
            .ok_or_else(|| conflict("页码过大"))?;
        let mut stmt = db
            .prepare("SELECT payload FROM warnings WHERE kind=?1 ORDER BY id LIMIT 50 OFFSET ?2")
            .map_err(internal)?;
        let mut items = vec![];
        for r in stmt
            .query_map(rusqlite::params![q.kind, offset], |r| r.get::<_, String>(0))
            .map_err(internal)?
        {
            items.push(serde_json::from_str::<Value>(&r.map_err(internal)?).map_err(internal)?);
        }
        Ok(Json(
            json!({"total":total,"items":items,"page":q.page,"page_size":50}),
        ))
    })
    .await
}
