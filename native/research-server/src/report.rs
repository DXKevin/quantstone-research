//! Rebuildable incremental read index. Committed native day chunks remain the
//! source of truth. Conversion reuses the engine's established report serializer.
use crate::{internal, ApiResult};
use chrono::{Datelike, NaiveDate};
use quantstone_backtest_engine::{
    audit::Audit,
    models::{context28, mul, D},
    report_context::{load_context, Names},
    task::TaskReader,
};
use rusqlite::{
    params, params_from_iter, types::Value as SqlValue, Connection, TransactionBehavior,
};
use serde_json::{json, Value};
use std::{fs, path::Path, time::Duration};

fn parse(s: String) -> ApiResult<Value> {
    serde_json::from_str(&s).map_err(internal)
}

fn nav(row: &Value, key: &str) -> Option<f64> {
    row.get(key).and_then(|v| {
        v.as_str()
            .and_then(|s| s.parse().ok())
            .or_else(|| v.as_f64())
    })
}

fn daily_returns(curve: &[Value], key: &str) -> Vec<Value> {
    let mut previous = 1.0;
    curve
        .iter()
        .map(|row| {
            let value = nav(row, key);
            let result = value
                .filter(|v| v.is_finite() && *v >= 0.0 && previous > 0.0)
                .map(|v| v / previous - 1.0);
            if let Some(v) = value.filter(|v| v.is_finite() && *v >= 0.0) {
                previous = v;
            }
            json!({"date": row["date"], "value": result})
        })
        .collect()
}

fn aggregate_returns(points: &[Value], period: &str) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for point in points {
        let date = point["date"].as_str().unwrap_or("");
        let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok();
        let key = match (period, parsed) {
            ("year", Some(d)) => d.format("%Y").to_string(),
            ("month", Some(d)) => d.format("%Y-%m").to_string(),
            ("week", Some(d)) => {
                let w = d.iso_week();
                format!("{}-W{:02}", w.year(), w.week())
            }
            _ => date.to_string(),
        };
        let value = point["value"].as_f64();
        if let Some(existing) = out.iter_mut().find(|v| v["key"] == key) {
            let valid = existing["value"].is_number() && value.is_some();
            existing["value"] = if valid {
                json!((1.0 + existing["value"].as_f64().unwrap()) * (1.0 + value.unwrap()) - 1.0)
            } else {
                Value::Null
            };
        } else {
            out.push(json!({"key": key, "date": date, "value": value}));
        }
    }
    out.into_iter()
        .map(|mut v| {
            v.as_object_mut().unwrap().remove("key");
            v
        })
        .collect()
}

fn return_analysis(curve: &[Value]) -> Value {
    let strategy = daily_returns(curve, "net_value");
    let benchmark = daily_returns(curve, "benchmark_net_value");
    let available = benchmark.iter().all(|p| p["value"].as_f64().is_some());
    let benchmark = if available { benchmark } else { Vec::new() };
    let excess: Vec<Value> = if available {
        strategy.iter().zip(&benchmark).map(|(s, b)| json!({"date":s["date"],"value":match (s["value"].as_f64(), b["value"].as_f64()) { (Some(a), Some(bb)) if bb > -1.0 => Some((1.0+a)/(1.0+bb)-1.0), _ => None }})).collect()
    } else {
        Vec::new()
    };
    let make = |points: &[Value]| json!({"daily":points,"week":aggregate_returns(points,"week"),"month":aggregate_returns(points,"month"),"year":aggregate_returns(points,"year")});
    json!({"available":available,"strategy":make(&strategy),"benchmark":make(&benchmark),"excess":make(&excess)})
}

fn sparkline(curve: &[Value]) -> Vec<Value> {
    let start = curve.len().saturating_sub(31);
    let rows = &curve[start..];
    let strategy_base = rows.first().and_then(|r| nav(r, "net_value"));
    let benchmark_base = rows.first().and_then(|r| nav(r, "benchmark_net_value"));
    rows.iter().map(|row| json!({
        "date": row["date"],
        "strategy_return": match (nav(row, "net_value"), strategy_base) { (Some(v), Some(b)) if b > 0.0 => Some(v / b - 1.0), _ => None },
        "benchmark_return": match (nav(row, "benchmark_net_value"), benchmark_base) { (Some(v), Some(b)) if b > 0.0 => Some(v / b - 1.0), _ => None },
    })).collect()
}
pub fn index(task: &Path) -> ApiResult<Connection> {
    let mut db = Connection::open(task.join("web-report.sqlite")).map_err(internal)?;
    db.busy_timeout(Duration::from_secs(30)).map_err(internal)?;
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS days(day TEXT PRIMARY KEY, summary TEXT NOT NULL); CREATE TABLE IF NOT EXISTS details(section TEXT,day TEXT,ordinal INTEGER,payload TEXT); CREATE INDEX IF NOT EXISTS detail_dates ON details(section,day DESC,ordinal);").map_err(internal)?;
    // Re-read progress inside the write transaction, so simultaneous readers
    // cannot duplicate the rows of a newly committed day.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(internal)?;
    let progress = TaskReader::new(task).progress().map_err(internal)?;
    let last = progress["last_completed_date"].as_str().unwrap_or("");
    let version: i64 = tx
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(internal)?;
    if version != 6 {
        tx.execute_batch("DELETE FROM details; DELETE FROM days; CREATE TABLE IF NOT EXISTS metadata(key TEXT PRIMARY KEY,payload TEXT NOT NULL); DELETE FROM metadata; PRAGMA user_version=6;").map_err(internal)?;
    }
    let indexed: Option<String> = tx
        .query_row("SELECT max(day) FROM days", [], |r| r.get(0))
        .map_err(internal)?;
    if indexed.as_deref() == Some(last) {
        tx.commit().map_err(internal)?;
        return Ok(db);
    }
    let mut context = load_context(task, None).map_err(internal)?;
    let mut reference: Option<String> = None;
    let mut names = Names::new(context.as_ref().map(|c| c.names.as_slice()).unwrap_or(&[]));
    if indexed.is_none() {
        tx.execute("INSERT OR REPLACE INTO metadata VALUES('report','{}')", [])
            .map_err(internal)?;
    }
    let mut paths = fs::read_dir(task.join("days"))
        .map_err(internal)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(internal)?;
    paths.sort_by_key(|e| e.file_name());
    for entry in paths {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let day = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| internal("非法日文件"))?;
        if day > last || indexed.as_deref().is_some_and(|d| day <= d) {
            continue;
        }
        let mut raw: Value =
            serde_json::from_slice(&fs::read(&path).map_err(internal)?).map_err(internal)?;
        if raw["schema_version"] != 1 || raw["date"] != day {
            return Err(internal("非法日文件协议"));
        }
        if !raw["report_context"].is_null() && !raw["report_context"].is_string() {
            return Err(internal("非法报告快照引用类型"));
        }
        let current = raw["report_context"].as_str().map(str::to_owned);
        if current != reference {
            context = load_context(task, current.as_deref()).map_err(internal)?;
            names = Names::new(context.as_ref().map(|c| c.names.as_slice()).unwrap_or(&[]));
            reference = current;
        }
        let metadata=context.as_ref().map(|c|{
            let axis_dates=c.benchmark.as_ref().map(|b|b.closes.keys()
                .filter(|d|d.as_str() >= c.start.as_str() && d.as_str() <= c.end.as_str())
                .cloned().collect::<Vec<_>>()).unwrap_or_default();
            json!({"start":c.start,"end":c.end,"datasets":c.datasets,"axis_dates":axis_dates,"benchmark":c.benchmark.as_ref().map(|b|json!({"symbol":b.symbol,"base_date":b.base_date}))})
        }).unwrap_or(json!({}));
        tx.execute(
            "INSERT OR REPLACE INTO metadata VALUES('report',?)",
            [metadata.to_string()],
        )
        .map_err(internal)?;
        let mut audit = Audit::default();
        audit.fills = serde_json::from_value(raw["trades"].clone()).map_err(internal)?;
        audit.logs = serde_json::from_value(raw["logs"].clone()).map_err(internal)?;
        audit
            .sessions
            .push(serde_json::from_value(raw["position_history"].clone()).map_err(internal)?);
        let mut converted: Value =
            serde_json::from_slice(&audit.report_bytes().map_err(internal)?).map_err(internal)?;
        for trade in converted["trades"].as_array_mut().unwrap() {
            names.enrich_row(trade, day);
        }
        for position in converted["position_history"][0]["positions"]
            .as_array_mut()
            .unwrap()
        {
            names.enrich_row(position, day);
        }
        for log in converted["logs"].as_array_mut().unwrap() {
            names.enrich_log(log, day);
        }
        if let Some(warnings) = raw["warnings"].as_array_mut() {
            for warning in warnings {
                names.enrich_log(warning, day);
            }
        }
        if let Some(context) = &context {
            context
                .enrich_equity(&mut raw["equity"])
                .map_err(internal)?;
        }
        for (section, key) in [
            ("trades", "trades"),
            ("logs", "logs"),
            ("positions", "position_history"),
        ] {
            for (i, row) in converted[key]
                .as_array()
                .ok_or_else(|| internal("缺少明细"))?
                .iter()
                .enumerate()
            {
                tx.prepare_cached("INSERT INTO details VALUES(?,?,?,?)")
                    .map_err(internal)?
                    .execute(params![section, day, i as i64, row.to_string()])
                    .map_err(internal)?;
            }
        }
        for (i, row) in raw["warnings"].as_array().into_iter().flatten().enumerate() {
            tx.prepare_cached("INSERT INTO details VALUES(?,?,?,?)")
                .map_err(internal)?
                .execute(params!["warnings", day, i as i64, row.to_string()])
                .map_err(internal)?;
        }
        let (mut buy, mut sell) = (D::ZERO, D::ZERO);
        let (mut sells, mut wins) = (0_u64, 0_u64);
        for fill in &audit.fills {
            let amount = mul(fill.price, fill.quantity);
            if fill.side == "buy" {
                buy = context28(buy + amount);
            } else {
                sell = context28(sell + amount);
                sells += 1;
                if fill.realized > D::ZERO {
                    wins += 1;
                }
            }
        }
        // Holdings already live in paged details. Chart polling must not parse every
        // historical position again just to recover the final account totals.
        let mut session = converted["position_history"][0].clone();
        if let Some(object) = session.as_object_mut() {
            object.remove("positions");
        }
        let summary = json!({"equity":raw["equity"],"session":session,"account":raw["account"],"buy":buy.to_string(),"sell":sell.to_string(),"trade_count":audit.fills.len(),"sells":sells,"wins":wins,"warnings":raw["warnings"]});
        tx.execute(
            "INSERT INTO days VALUES(?,?)",
            params![day, summary.to_string()],
        )
        .map_err(internal)?;
    }
    tx.commit().map_err(internal)?;
    Ok(db)
}
/// Date navigation never loads trade payloads or historical position arrays.
pub fn day_summaries(
    task: &Path,
    section: &str,
    start: &str,
    end: &str,
    page: u64,
    size: u64,
) -> ApiResult<Value> {
    if !["trades", "positions"].contains(&section) || page == 0 || size == 0 || size > 200 {
        return Err(crate::conflict("非法日期摘要请求"));
    }
    if !task.join("progress.json").exists() {
        return Ok(json!({"items":[],"total":0,"page":1,"pages":1,"page_size":size}));
    }
    let db = index(task)?;
    let end = if end.is_empty() { "9999-12-31" } else { end };
    let mut stmt = db.prepare(
        "SELECT day,count(*) FROM details WHERE section=? AND day>=? AND day<=? GROUP BY day ORDER BY day DESC",
    ).map_err(internal)?;
    let counts = stmt
        .query_map(params![section, start, end], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?))
        })
        .map_err(internal)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(internal)?;
    let total: u64 = counts.iter().map(|(_, n)| n).sum();
    let pages = (counts.len() as u64).div_ceil(size).max(1);
    let page = page.min(pages);
    let mut items = Vec::new();
    for (day, count) in counts
        .iter()
        .skip(((page - 1) * size) as usize)
        .take(size as usize)
    {
        let mut item = json!({"date":day,"count":count});
        if section == "positions" {
            let value: String = db
                .query_row("SELECT summary FROM days WHERE day=?", [day], |r| r.get(0))
                .map_err(internal)?;
            item["market_value"] = parse(value)?["session"]["market_value"].clone();
            let position_count: u64 = db.query_row(
                "SELECT json_array_length(payload, '$.positions') FROM details WHERE section='positions' AND day=?",
                [day], |r| r.get(0),
            ).map_err(internal)?;
            item["position_count"] = json!(position_count);
        }
        items.push(item);
    }
    Ok(
        json!({"items":items,"total":total,"page":page,"pages":pages,"page_size":size,"day_total":counts.len()}),
    )
}

pub fn details(
    task: &Path,
    section: &str,
    start: &str,
    end: &str,
    page: u64,
    size: u64,
) -> ApiResult<Value> {
    if !["trades", "positions", "logs", "warnings"].contains(&section)
        || page == 0
        || size == 0
        || size > 200
    {
        return Err(crate::conflict("非法明细类型或页码/每页数量"));
    }
    if !task.join("progress.json").exists() {
        return Ok(json!({"items":[],"total":0,"page":1,"pages":1,"page_size":size}));
    }
    let db = index(task)?;
    let end = if end.is_empty() { "9999-12-31" } else { end };
    let total: u64 = db
        .query_row(
            "SELECT count(*) FROM details WHERE section=? AND day>=? AND day<=?",
            params![section, start, end],
            |r| r.get(0),
        )
        .map_err(internal)?;
    let mut day_counts = serde_json::Map::new();
    let mut count_stmt = db
        .prepare(
            "SELECT day, count(*) FROM details WHERE section=? AND day>=? AND day<=? GROUP BY day",
        )
        .map_err(internal)?;
    let counts = count_stmt
        .query_map(params![section, start, end], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?))
        })
        .map_err(internal)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(internal)?;
    for (day, count) in counts {
        day_counts.insert(day, json!(count));
    }
    let (pages, page, items) = if section == "trades" {
        let day_total: u64 = db
            .query_row(
                "SELECT count(DISTINCT day) FROM details WHERE section=? AND day>=? AND day<=?",
                params![section, start, end],
                |r| r.get(0),
            )
            .map_err(internal)?;
        let pages = day_total.div_ceil(size).max(1);
        let page = page.min(pages);
        let mut day_stmt = db
            .prepare(
                "SELECT DISTINCT day FROM details WHERE section=? AND day>=? AND day<=? ORDER BY day DESC LIMIT ? OFFSET ?",
            )
            .map_err(internal)?;
        let selected_days = day_stmt
            .query_map(params![section, start, end, size, (page - 1) * size], |r| {
                r.get::<_, String>(0)
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        if selected_days.is_empty() {
            (pages, page, Vec::new())
        } else {
            let placeholders = std::iter::repeat("?")
                .take(selected_days.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT payload FROM details WHERE section=? AND day IN ({placeholders}) ORDER BY day DESC,ordinal"
            );
            let mut values = vec![SqlValue::Text(section.to_string())];
            values.extend(selected_days.into_iter().map(SqlValue::Text));
            let mut stmt = db.prepare(&sql).map_err(internal)?;
            let items = stmt
                .query_map(params_from_iter(values), |r| r.get::<_, String>(0))
                .map_err(internal)?
                .map(|r| parse(r.map_err(internal)?))
                .collect::<ApiResult<Vec<_>>>()?;
            (pages, page, items)
        }
    } else {
        let pages = total.div_ceil(size).max(1);
        let page = page.min(pages);
        let mut stmt = db
            .prepare("SELECT payload FROM details WHERE section=? AND day>=? AND day<=? ORDER BY day DESC,ordinal LIMIT ? OFFSET ?")
            .map_err(internal)?;
        let items = stmt
            .query_map(params![section, start, end, size, (page - 1) * size], |r| {
                r.get::<_, String>(0)
            })
            .map_err(internal)?
            .map(|r| parse(r.map_err(internal)?))
            .collect::<ApiResult<Vec<_>>>()?;
        (pages, page, items)
    };
    Ok(json!({
        "items": items,
        "total": total,
        "page": page,
        "pages": pages,
        "page_size": size,
        "day_counts": day_counts
    }))
}
pub fn summary(task: &Path) -> ApiResult<Value> {
    let db = index(task)?;
    let mut stmt = db
        .prepare("SELECT summary FROM days ORDER BY day")
        .map_err(internal)?;
    let days = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(internal)?
        .map(|r| parse(r.map_err(internal)?))
        .collect::<ApiResult<Vec<_>>>()?;
    let mut metadata: Value = parse(
        db.query_row("SELECT payload FROM metadata WHERE key='report'", [], |r| {
            r.get(0)
        })
        .map_err(internal)?,
    )?;
    let mut curve: Vec<_> = days.iter().map(|r| r["equity"].clone()).collect();
    // A resumed context contains only the newly loaded benchmark window.
    // The report axis spans every committed day plus scheduled future dates;
    // a new context must never hide the account's existing history.
    let mut axis_dates = std::collections::BTreeSet::new();
    for date in metadata["axis_dates"].as_array().into_iter().flatten() {
        axis_dates.insert(date.as_str().ok_or_else(|| internal("非法报告日期轴"))?.to_owned());
    }
    for row in &curve {
        axis_dates.insert(row["date"].as_str().ok_or_else(|| internal("历史净值缺少日期"))?.to_owned());
    }
    metadata["axis_dates"] = json!(axis_dates);
    let strategy_daily = daily_returns(&curve, "net_value");
    for (row, point) in curve.iter_mut().zip(&strategy_daily) {
        row["daily_return"] = point["value"].clone();
    }
    let count = |key: &str| {
        days.iter()
            .map(|r| r[key].as_u64().unwrap_or(0))
            .sum::<u64>()
    };
    let performance = crate::performance::metrics(&curve, count("sells"), count("wins"));
    let mut metrics = performance.clone();
    metrics["trade_count"] = json!(count("trade_count"));
    metrics["trading_days"] = json!(curve.len());
    let mut peak = 1_f64;
    let (mut peak_index, mut start, mut end) = (0, 0, 0);
    let mut dd = 0_f64;
    for (i, row) in curve.iter().enumerate() {
        let value = row["net_value"]
            .as_str()
            .and_then(|v| v.parse::<f64>().ok())
            .or_else(|| row["net_value"].as_f64())
            .ok_or_else(|| internal("非法净值"))?;
        if value > peak {
            peak = value;
            peak_index = i;
        }
        let current = 1. - value / peak;
        if current > dd {
            dd = current;
            start = peak_index;
            end = i;
        }
    }
    if !curve.is_empty() {
        metrics["max_drawdown_start"] = curve[start]["date"].clone();
        metrics["max_drawdown_end"] = curve[end]["date"].clone();
    }
    let daily_trade_totals:Vec<_>=days.iter().zip(&strategy_daily).map(|(d, ret)|json!({"date":d["equity"]["date"],"buy":d["buy"],"sell":d["sell"],"trade_count":d["trade_count"],"daily_return":ret["value"]})).collect();
    let mut trades = Vec::new();
    for d in &days {
        for side in ["buy", "sell"] {
            trades.push(
                json!({"timestamp":d["equity"]["date"],"side":side,"price":d[side],"quantity":1}),
            );
        }
    }
    let warnings: Vec<_> = days
        .iter()
        .flat_map(|d| d["warnings"].as_array().into_iter().flatten().cloned())
        .collect();
    // These fields are available directly from the last committed session. Do
    // not invent initial cash, fee totals, benchmark or historical stock names.
    let last = days
        .last()
        .map(|d| d["session"].clone())
        .unwrap_or(json!({}));
    let mut account = json!({"positions":[],"cash":last["cash"],"equity":last["equity"],"market_value":last["market_value"],"total_pnl":last["total_pnl"]});
    if let Some(saved) = days.last().and_then(|d| d["account"].as_object()) {
        account.as_object_mut().unwrap().extend(saved.clone());
    }
    Ok(
        json!({"request":metadata,"benchmark":metadata["benchmark"],"data":{"datasets":metadata["datasets"]},"axis_dates":metadata["axis_dates"],"daily_trade_totals":daily_trade_totals,"return_analysis":return_analysis(&curve),"sparkline":sparkline(&curve),"lazy_details":true,"equity_curve":curve,"performance":performance,"metrics":metrics,"account":account,"trades":trades,"orders":[],"logs":[],"position_history":[],"warnings":warnings}),
    )
}
