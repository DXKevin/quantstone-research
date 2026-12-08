//! SDK-backed detection orchestration; all numerical work stays in Rust.
use crate::{err, write, Result};
use arrow::{
    array::{Array, ArrayRef, BooleanArray, Float64Array, Int32Array, StringArray},
    compute::cast,
    datatypes::{DataType, Field, Schema},
    ipc::{reader::FileReader, writer::FileWriter},
    record_batch::RecordBatch,
};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime};
use quantstone_sdk::{QuantStoneClient, ReadOptions, Table};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    path::Path,
    sync::Arc,
};
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub entry_day: usize,
    pub entry_time: String,
    pub exit_time: String,
    pub holding_days: usize,
    pub signal_every: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub source: String,
    pub groups: usize,
    pub schedule: Schedule,
    #[serde(default = "yes")]
    pub price_limits: bool,
}
fn yes() -> bool {
    true
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        if !(2..=20).contains(&self.groups)
            || self.schedule.entry_day > 1
            || self.schedule.holding_days == 0
            || self.schedule.signal_every == 0
        {
            return Err("分组数量或调仓周期无效".into());
        }
        if [&self.schedule.entry_time, &self.schedule.exit_time]
            .iter()
            .any(|s| !matches!(s.as_str(), "09:30" | "15:00" | "vwap"))
        {
            return Err("买卖价格须为开盘、收盘或全天均价".into());
        }
        Ok(())
    }
}
fn strings(batch: &RecordBatch, name: &str) -> Result<StringArray> {
    let array = cast(
        batch
            .column_by_name(name)
            .ok_or_else(|| format!("缺少列{name}"))?,
        &DataType::Utf8,
    )
    .map_err(err)?;
    Ok(array
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap()
        .clone())
}
fn rows(table: &Table) -> Result<Vec<HashMap<String, String>>> {
    let mut result = vec![];
    for batch in table.batches() {
        let cols = batch
            .schema()
            .fields()
            .iter()
            .map(|f| Ok((f.name().clone(), strings(batch, f.name())?)))
            .collect::<Result<Vec<_>>>()?;
        for i in 0..batch.num_rows() {
            result.push(
                cols.iter()
                    .filter(|(_, a)| !a.is_null(i))
                    .map(|(name, a)| (name.clone(), a.value(i).to_string()))
                    .collect(),
            );
        }
    }
    Ok(result)
}
fn client() -> Result<QuantStoneClient> {
    QuantStoneClient::with_timeout(
        std::env::var("QUANTSTONE_API_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:5173/api/v1".into()),
        std::time::Duration::from_secs(120),
    )
    .map_err(err)
}
fn progress(path: &Path, stage: &str, done: usize, total: usize) -> Result<()> {
    if path.join("cancel.request").exists() {
        return Err("检测已取消".into());
    }
    write(
        &path.join("progress.json"),
        &json!({"schema_version":1,"status":"running","stage":stage,"message":stage,"completed":done,"total":total}),
    )
}
pub fn calculate(path: &Path, c: &Settings) -> Result<Value> {
    c.validate()?;
    progress(path, "读取交易日历与因子值", 0, 0)?;
    let client = client()?;
    let coverage = client.coverage("tushare.cn.stock.daily").map_err(err)?;
    let end = coverage["last_partition"]
        .as_str()
        .ok_or("日线覆盖日期缺失")?;
    let mut calendar = rows(
        &client
            .read(
                "tushare.cn.stock.trade_cal",
                &ReadOptions::new().filter("exchange", "SSE"),
            )
            .map_err(err)?,
    )?
    .into_iter()
    .filter(|r| r.get("is_open").is_some_and(|v| v == "1" || v == "true"))
    .filter_map(|r| r.get("cal_date").cloned())
    .filter(|d| d.as_str() <= end)
    .collect::<Vec<_>>();
    calendar.sort();
    calendar.dedup();
    if c.schedule.holding_days >= calendar.len() { return Err("行情覆盖不足以计算所选调仓周期".into()); }
    let db = Connection::open_with_flags(
        Path::new(&c.source).join("results.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(err)?;
    let mut stmt=db.prepare("SELECT v.day,v.symbol,v.value,v.available_at FROM values_table v JOIN (SELECT day,MAX(as_of) AS as_of FROM values_table GROUP BY day) x ON v.day=x.day AND v.as_of=x.as_of WHERE v.value IS NOT NULL ORDER BY v.day,v.symbol").map_err(err)?;
    let raw = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, f64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(err)?;
    if raw.is_empty() {
        return Err("没有有效因子值".into());
    }
    let first = raw[0].0.clone();
    calendar.retain(|d| d >= &first);
    let positions: HashMap<_, _> = calendar
        .iter()
        .enumerate()
        .map(|(i, d)| (d.clone(), i))
        .collect();
    let mut excluded = 0;
    let mut factors = vec![];
    let zone = FixedOffset::east_opt(28800).unwrap();
    for (day, symbol, value, available) in raw {
        let Some(&d) = positions.get(&day) else {
            continue;
        };
        let Some(entry) = calendar.get(d + c.schedule.entry_day) else {
            continue;
        };
        let clock = if c.schedule.entry_time == "vwap" {
            "09:30"
        } else {
            &c.schedule.entry_time
        };
        let deadline = NaiveDate::parse_from_str(entry, "%Y-%m-%d")
            .map_err(err)?
            .and_time(NaiveTime::parse_from_str(clock, "%H:%M").map_err(err)?)
            .and_local_timezone(zone)
            .single()
            .ok_or("非法交易时间")?;
        if DateTime::parse_from_rfc3339(&available).map_err(err)? > deadline {
            excluded += 1;
            continue;
        }
        factors.push((d, symbol, value));
    }
    if factors.is_empty() {
        return Err("没有在买入时点前可用的因子值".into());
    }
    let last = factors
        .iter()
        .map(|(d, _, _)| {
            d.saturating_add(c.schedule.entry_day)
                .saturating_add(c.schedule.holding_days)
        })
        .max()
        .unwrap()
        .min(calendar.len() - 1);
    calendar.truncate(last + 1);
    let end = calendar[last].clone();
    let symbols = factors
        .iter()
        .map(|(_, s, _)| s.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let ids: HashMap<_, _> = symbols
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), i))
        .collect();
    progress(path, "读取日线、复权因子与涨跌停价格", 0, 3)?;
    let options = ReadOptions::new().start(&first).end(&end);
    let tables = std::thread::scope(|scope| {
        let d = scope.spawn(|| client.read("tushare.cn.stock.daily", &options));
        let a = scope.spawn(|| client.read("tushare.cn.stock.adj_factor", &options));
        let l = scope.spawn(|| {
            if c.price_limits {
                client
                    .read("tushare.cn.stock.stk_limit", &options)
                    .map(Some)
            } else {
                Ok(None)
            }
        });
        Ok::<_, String>((
            d.join().map_err(|_| "日线读取线程中断")?.map_err(err)?,
            a.join().map_err(|_| "复权读取线程中断")?.map_err(err)?,
            l.join().map_err(|_| "涨跌停读取线程中断")?.map_err(err)?,
        ))
    })?;
    progress(path, "构建价格与成交限制", 3, 3)?;
    write(
        &path.join("config.json"),
        &json!({"protocol":1,"symbols":symbols,"entry_time":c.schedule.entry_time,"exit_time":c.schedule.exit_time}),
    )?;
    quantstone_factor_engine::prepare_batches(
        path,
        tables.0.batches(),
        tables.1.batches(),
        tables.2.as_ref().map(|t| t.batches()).unwrap_or(&[]),
    )
    .map_err(err)?;
    drop(tables);
    let mut daily_keys = HashSet::new();
    let mut limit_warnings = vec![];
    for batch in FileReader::try_new(File::open(path.join("prepared.arrow")).map_err(err)?, None)
        .map_err(err)?
    {
        let b = batch.map_err(err)?;
        let s = strings(&b, "symbol")?;
        let d = strings(&b, "day")?;
        let complete = b
            .column_by_name("complete_limit")
            .unwrap()
            .as_any()
            .downcast_ref::<BooleanArray>()
            .unwrap();
        for i in 0..b.num_rows() {
            if !ids.contains_key(s.value(i)) {
                continue;
            }
            daily_keys.insert((s.value(i).to_string(), d.value(i).to_string()));
            if c.price_limits && !complete.value(i) {
                limit_warnings.push(json!({"symbol":s.value(i),"date":d.value(i),"reason":"涨跌停价记录不完整，本日未应用对应涨跌停成交限制"}));
            }
        }
    }
    progress(path, "读取停复牌与退市信息", 0, 0)?;
    let mut grouped: BTreeMap<(String, String), Vec<HashMap<String, String>>> = BTreeMap::new();
    for r in rows(
        &client
            .read("tushare.cn.stock.suspend_d", &options)
            .map_err(err)?,
    )? {
        let s = r.get("ts_code").ok_or("停牌信息缺少代码")?;
        let d = r.get("trade_date").ok_or("停牌信息缺少日期")?;
        if ids.contains_key(s) {
            grouped.entry((s.clone(), d.clone())).or_default().push(r);
        }
    }
    let mut suspensions = vec![];
    let mut conflicts = vec![];
    for ((symbol, day), records) in grouped {
        let stops = records
            .iter()
            .filter(|r| r.get("suspend_type").is_some_and(|v| v == "S"))
            .collect::<Vec<_>>();
        let resumes = records
            .iter()
            .any(|r| r.get("suspend_type").is_some_and(|v| v == "R"));
        if stops.is_empty() {
            continue;
        }
        if !daily_keys.contains(&(symbol.clone(), day.clone()))
            || (!resumes
                && stops
                    .iter()
                    .all(|r| r.get("suspend_timing").is_none_or(|v| v.is_empty())))
        {
            if let (Some(s), Some(d)) = (ids.get(&symbol), positions.get(&day)) {
                suspensions.push((*s, *d));
            }
            if resumes {
                conflicts.push(json!({"symbol":symbol,"date":day,"reason":"日线缺失且同日存在停牌与复牌记录，按全天停牌处理","records":records}));
            }
        }
    }
    let basic = rows(
        &client
            .read("tushare.cn.stock.stock_basic", &ReadOptions::new())
            .map_err(err)?,
    )?;
    let mut delistings = BTreeMap::new();
    let mut names = HashMap::new();
    for r in basic {
        if let Some(s) = r.get("ts_code") {
            names.insert(s.clone(), r.get("name").cloned().unwrap_or_default());
            if let Some(day) = r.get("delist_date").filter(|v| !v.is_empty()) {
                delistings.insert(s.clone(), day.clone());
            }
        }
    }
    let schema = Arc::new(Schema::new(vec![
        Field::new("symbol", DataType::Int32, false),
        Field::new("day", DataType::Int32, false),
        Field::new("value", DataType::Float64, false),
    ]));
    let mut file = FileWriter::try_new(
        File::create(path.join("factors.arrow")).map_err(err)?,
        &schema,
    )
    .map_err(err)?;
    for chunk in factors.chunks(65536) {
        let arrays: Vec<ArrayRef> = vec![
            Arc::new(Int32Array::from(
                chunk
                    .iter()
                    .map(|(_, s, _)| ids[s] as i32)
                    .collect::<Vec<_>>(),
            )),
            Arc::new(Int32Array::from(
                chunk.iter().map(|(d, _, _)| *d as i32).collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                chunk.iter().map(|(_, _, v)| *v).collect::<Vec<_>>(),
            )),
        ];
        file.write(&RecordBatch::try_new(schema.clone(), arrays).map_err(err)?)
            .map_err(err)?;
    }
    file.finish().map_err(err)?;
    write(
        &path.join("engine.json"),
        &json!({"protocol":1,"prepared_path":path.join("prepared.arrow"),"symbols":symbols,"calendar":calendar,"groups":c.groups,"schedule":c.schedule,"return_label":"configured","suspensions":suspensions,"delistings":delistings,"buy_blocks":[],"sell_blocks":[]}),
    )?;
    quantstone_factor_engine::engine::run_with_progress(path, &mut |stage, done, total| {
        progress(path, stage, done, total).map_err(Into::into)
    })
    .map_err(err)?;
    let mut result: Value =
        serde_json::from_slice(&fs::read(path.join("engine-result.json")).map_err(err)?)
            .map_err(err)?;
    result["excluded_availability"] = json!(excluded);
    result["price_limit_warnings"] = json!(limit_warnings);
    result["suspension_conflicts"] = json!(conflicts);
    result["price_limits"] = json!(c.price_limits);
    result["price_coverage_end"] = json!(coverage["last_partition"]);
    result["generated_at"] = json!(chrono::Utc::now().to_rfc3339());
    if let Some(items) = result["delisting_writeoffs"].as_array_mut() {
        for event in items {
            event["name"] = json!(names.get(event["symbol"].as_str().unwrap_or("")));
        }
    }
    let mut db = Connection::open(path.join("warnings.sqlite")).map_err(err)?;
    db.execute_batch("CREATE TABLE warnings(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,payload TEXT NOT NULL); CREATE INDEX warning_kind ON warnings(kind,id);").map_err(err)?;
    let tx = db.transaction().map_err(err)?;
    let mut counts = json!({});
    for key in [
        "trade_constraint_events",
        "missing_market_warnings",
        "delisting_writeoffs",
        "suspension_conflicts",
        "price_limit_warnings",
    ] {
        let records = result
            .as_object_mut()
            .unwrap()
            .remove(key)
            .unwrap_or_else(|| json!([]));
        let records = records.as_array().ok_or("告警格式错误")?;
        counts[key] = json!(records.len());
        let mut stmt = tx
            .prepare("INSERT INTO warnings(kind,payload) VALUES(?1,?2)")
            .map_err(err)?;
        for row in records {
            stmt.execute(rusqlite::params![key, row.to_string()])
                .map_err(err)?;
        }
    }
    tx.commit().map_err(err)?;
    result["warning_counts"] = counts;
    if !c.price_limits {
        result["trading_constraint_policy"] = json!("suspension_cash_only");
    }
    write(&path.join("result.json"), &result)?;
    progress(path, "保存检测结果", 1, 1)?;
    Ok(result)
}
pub fn run(request: &Path, path: &Path) -> Result<()> {
    let request: Value = serde_json::from_slice(&fs::read(request).map_err(err)?).map_err(err)?;
    if request["schema_version"] != 1 {
        return Err("不支持的任务版本".into());
    }
    let config: Settings = serde_json::from_value(request["parameters"].clone()).map_err(err)?;
    config.validate()?;
    fs::create_dir(path).map_err(err)?;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join(".writer.lock"))
        .map_err(err)?;
    lock.try_lock().map_err(err)?;
    match calculate(path, &config) {
        Ok(_) => write(
            &path.join("progress.json"),
            &json!({"schema_version":1,"status":"completed","completed":1,"total":1}),
        ),
        Err(error) => {
            let cancelled = path.join("cancel.request").exists();
            write(
                &path.join("progress.json"),
                &json!({"schema_version":1,"status":if cancelled{"cancelled"}else{"failed"},"error":error}),
            )?;
            if cancelled {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}
