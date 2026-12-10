//! Historical sector attribution of committed cash-flow and mark-to-market P&L.
use crate::*;
use arrow::{array::Array, util::display::array_value_to_string};
use quantstone_backtest_engine::models::{dec, money, mul, D};
use quantstone_sdk::{QuantStoneClient, ReadOptions};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex as StdMutex, OnceLock};

const VERSION: u32 = 2;
const CATEGORIES: &str = "tb_lqsj_ths.cn.index.sector_categories";
const MEMBERS: &str = "tb_lqsj_ths.cn.index.constituent_stocks";
static JOBS: OnceLock<StdMutex<HashMap<String, Value>>> = OnceLock::new();
fn jobs() -> &'static StdMutex<HashMap<String, Value>> {
    JOBS.get_or_init(|| StdMutex::new(HashMap::new()))
}
#[derive(Deserialize)]
pub struct Options {
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default)]
    refresh: bool,
    day: Option<String>,
}
fn default_kind() -> String {
    "industry".into()
}

pub async fn get(
    State(s): State<Service>,
    Path(id): Path<String>,
    Query(q): Query<Options>,
) -> ApiResult<Json<Value>> {
    if !["industry", "concept", "region"].contains(&q.kind.as_str()) {
        return Err(conflict("不支持的板块分类"));
    }
    let dir = s.directory(&id)?;
    let job = read(&dir.join("job.json"))?;
    if job["status"] != "completed" {
        return Err(conflict("请在回测或模拟盘本次运行完成后进行收益归因"));
    }
    let task = dir.join("task");
    let progress = TaskReader::new(&task).progress().map_err(internal)?;
    let last = progress["last_completed_date"]
        .as_str()
        .ok_or_else(|| conflict("尚无已提交交易日"))?
        .to_owned();
    if let Some(day) = &q.day {
        if chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .map_err(|_| conflict("日期格式错误"))?
            .to_string()
            != *day
            || day > &last
            || !task.join("days").join(format!("{day}.json")).is_file()
        {
            return Err(conflict("所选日期没有已提交的回测记录"));
        }
    }
    let scope = q.day.as_deref().unwrap_or("all");
    let key = format!("{id}:{}:{last}:{VERSION}:{scope}", q.kind);
    let cache = dir.join(format!("attribution-{}-{scope}.json", q.kind));
    let mut states = jobs().lock().map_err(internal)?;
    if let Some(value) = states.get(&key) {
        if !q.refresh || value["state"] == "loading" {
            return Ok(Json(value.clone()));
        }
    }
    if !q.refresh && cache.exists() {
        let v = read(&cache)?;
        if v["version"] == VERSION && v["end"] == last {
            return Ok(Json(v));
        }
    }
    let loading = json!({"state":"loading","message":"读取回测持仓与成交记录"});
    states.insert(key.clone(), loading.clone());
    drop(states);
    tokio::spawn(async move {
        let update_key = key.clone();
        let result = tokio::task::spawn_blocking(move || {
            let result = calculate(&task, &last, &q.kind, q.day.as_deref(), |message| {
                if let Ok(mut states) = jobs().lock() {
                    states.insert(
                        update_key.clone(),
                        json!({"state":"loading","message":message}),
                    );
                }
            })?;
            write(&cache, &result)?;
            Ok::<_, ApiError>(result)
        })
        .await;
        let value = match result {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => json!({"state":"failed","message":e.1}),
            Err(e) => json!({"state":"failed","message":e.to_string()}),
        };
        if let Ok(mut states) = jobs().lock() {
            states.insert(key, value);
        }
    });
    Ok(Json(loading))
}
fn decimal(v: &Value) -> ApiResult<D> {
    let text = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return Err(internal("归因账本缺少金额字段")),
    };
    dec(&text).map_err(internal)
}
fn cents(v: D) -> ApiResult<i64> {
    // The engine records money in cents. Decimal conversion avoids binary float rounding.
    let value = money(v).to_string();
    let (whole, fraction) = value.split_once('.').unwrap_or((&value, ""));
    let sign = if value.starts_with('-') { -1 } else { 1 };
    let whole: i64 = whole.trim_start_matches('-').parse().map_err(internal)?;
    let fraction: i64 = format!("{fraction:0<2}")[..2].parse().map_err(internal)?;
    Ok(sign * (whole * 100 + fraction))
}
fn amount(v: &Value) -> ApiResult<i64> {
    cents(decimal(v)?)
}
#[derive(Default, Clone)]
struct Contribution {
    pnl: i64,
    fees: i64,
    buy: i64,
    sell: i64,
    exposure: i64,
}
#[derive(Default)]
struct Day {
    date: String,
    items: BTreeMap<String, Contribution>,
    pnl: i64,
}
fn ledger(task: &FsPath, last: &str) -> ApiResult<(Vec<Day>, i64)> {
    ledger_range(task, last, None)
}
fn ledger_range(task: &FsPath, last: &str, selected: Option<&str>) -> ApiResult<(Vec<Day>, i64)> {
    let mut paths = fs::read_dir(task.join("days"))
        .map_err(internal)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(internal)?;
    paths.sort_by_key(|p| p.file_name());
    paths.retain(|p| {
        p.path().extension().and_then(|v| v.to_str()) == Some("json")
            && p.file_name().to_string_lossy().as_ref()
                <= format!("{}.json", selected.unwrap_or(last)).as_str()
    });
    if selected.is_some() && paths.len() > 2 {
        paths.drain(..paths.len() - 2);
    }
    let mut prior = BTreeMap::<String, i64>::new();
    let mut previous_equity = None;
    let mut initial = None;
    let mut days = Vec::new();
    for entry in paths {
        let path = entry.path();
        let date = path.file_stem().and_then(|v| v.to_str()).unwrap_or("");
        if path.extension().and_then(|v| v.to_str()) != Some("json") || date > last {
            continue;
        }
        let raw = read(&path)?;
        let capital = amount(&raw["account"]["initial_cash"])?;
        if capital <= 0 || initial.is_some_and(|v| v != capital) {
            return Err(internal("归因初始资金无效或发生变化"));
        }
        initial = Some(capital);
        let equity = amount(&raw["account"]["equity"])?;
        let mut day = Day {
            date: date.into(),
            pnl: equity - previous_equity.unwrap_or(capital),
            ..Day::default()
        };
        for (symbol, mv) in &prior {
            day.items.entry(symbol.clone()).or_default().pnl -= mv;
        }
        let mut current = BTreeMap::new();
        for p in raw["position_history"]["positions"]
            .as_array()
            .ok_or_else(|| internal("缺少每日持仓快照"))?
        {
            let symbol = p["symbol"]
                .as_str()
                .ok_or_else(|| internal("持仓缺少代码"))?;
            let mv = cents(mul(decimal(&p["quantity"])?, decimal(&p["price"])?))?;
            current.insert(symbol.to_string(), mv);
            let row = day.items.entry(symbol.into()).or_default();
            row.pnl += mv;
            row.exposure = mv;
        }
        if selected.is_some_and(|target| date < target) {
            previous_equity = Some(equity);
            prior = current;
            continue;
        }
        for fill in raw["trades"]
            .as_array()
            .ok_or_else(|| internal("缺少成交记录"))?
        {
            let symbol = fill["symbol"]
                .as_str()
                .ok_or_else(|| internal("成交缺少代码"))?;
            let notional = cents(mul(decimal(&fill["quantity"])?, decimal(&fill["price"])?))?;
            let fees = fill["fees"]
                .as_array()
                .ok_or_else(|| internal("缺少成交费用"))?
                .iter()
                .try_fold(0, |sum, v| amount(v).map(|v| sum + v))?;
            let row = day.items.entry(symbol.into()).or_default();
            match fill["side"].as_str() {
                Some("buy") => {
                    row.buy += notional;
                    row.pnl -= notional;
                }
                Some("sell") => {
                    row.sell += notional;
                    row.pnl += notional;
                }
                _ => return Err(internal("未知成交方向")),
            }
            row.fees += fees;
            row.pnl -= fees;
        }
        reconcile(day.items.values().map(|r| r.pnl).sum(), day.pnl, &day.date)?;
        previous_equity = Some(equity);
        prior = current;
        days.push(day);
    }
    if days.is_empty() {
        return Err(conflict("没有可归因的已提交记录"));
    }
    Ok((days, initial.unwrap()))
}
fn reconcile(actual: i64, expected: i64, date: &str) -> ApiResult<()> {
    if actual != expected {
        return Err(internal(format!(
            "{date} 归因与账户盈亏不一致，差额 {:.2} 元；停止展示，请检查账本或外部资金流",
            (actual - expected) as f64 / 100.0
        )));
    }
    Ok(())
}
fn text(batch: &arrow::record_batch::RecordBatch, field: &str, i: usize) -> ApiResult<String> {
    let a = batch
        .column_by_name(field)
        .ok_or_else(|| internal(format!("板块数据缺少字段 {field}")))?;
    if a.is_null(i) {
        return Err(internal(format!("板块字段 {field} 为空")));
    }
    array_value_to_string(a.as_ref(), i).map_err(internal)
}
fn include(kind: &str, code: &str, category: &str) -> bool {
    match kind {
        "industry" => category == "I" && code.starts_with("881"),
        "concept" => category == "N",
        "region" => category == "R",
        _ => false,
    }
}
// Deterministic integer-cent allocation; all sector contributions add to the ledger.
fn split(value: i64, n: usize, i: usize) -> i64 {
    value / n as i64
        + if (i as i64) < (value % n as i64).abs() {
            value.signum()
        } else {
            0
        }
}
#[derive(Default)]
struct Sector {
    sum: Contribution,
    symbols: BTreeSet<String>,
}
fn allocate(
    totals: &mut BTreeMap<String, Sector>,
    symbol: &str,
    item: &Contribution,
    codes: &[String],
) {
    for (i, code) in codes.iter().enumerate() {
        let row = totals.entry(code.clone()).or_default();
        row.symbols.insert(symbol.into());
        row.sum.pnl += split(item.pnl, codes.len(), i);
        row.sum.fees += split(item.fees, codes.len(), i);
        row.sum.buy += split(item.buy, codes.len(), i);
        row.sum.sell += split(item.sell, codes.len(), i);
        row.sum.exposure += split(item.exposure, codes.len(), i);
    }
}
fn calculate(
    task: &FsPath,
    last: &str,
    kind: &str,
    selected: Option<&str>,
    update: impl Fn(String),
) -> ApiResult<Value> {
    let (days, initial) = if selected.is_some() {
        ledger_range(task, last, selected)?
    } else {
        ledger(task, last)?
    };
    let mut stock_rows = Vec::new();
    let mut historical_names = HashMap::new();
    if let Some(date) = selected {
        let context = read(&task.join("report-context.json"))?;
        for row in context["names"].as_array().into_iter().flatten() {
            let start = row["start_date"].as_str().unwrap_or("");
            let end = row["end_date"].as_str().unwrap_or("");
            if start <= date && (end.is_empty() || date <= end) {
                historical_names.insert(
                    row["ts_code"].as_str().unwrap_or("").to_string(),
                    row["name"].as_str().unwrap_or("").to_string(),
                );
            }
        }
    }
    let client = QuantStoneClient::with_timeout(
        std::env::var("QUANTSTONE_API_URL").unwrap_or("http://127.0.0.1:5173/api/v1".into()),
        std::time::Duration::from_secs(120),
    )
    .map_err(internal)?;
    update("读取同花顺板块分类".into());
    let categories = client
        .read(CATEGORIES, &ReadOptions::new())
        .map_err(internal)?;
    let mut names = BTreeMap::new();
    for b in categories.batches() {
        for i in 0..b.num_rows() {
            let code = text(b, "index_code", i)?;
            if include(kind, &code, &text(b, "type", i)?) {
                names.insert(code, text(b, "name", i)?);
            }
        }
    }
    if names.is_empty() {
        return Err(internal("没有符合分类口径的板块"));
    }
    let mut totals = BTreeMap::<String, Sector>::new();
    let mut months = BTreeMap::<String, Vec<&Day>>::new();
    for day in &days {
        months.entry(day.date[..7].into()).or_default().push(day);
    }
    let mut missing_days = Vec::new();
    let mut unknown = 0;
    let mut overlap = 0;
    let mut exposure = 0i64;
    let mut unknown_exposure = 0i64;
    let mut buy = 0i64;
    for (month, slice) in months {
        update(format!("读取 {month} 历史板块成分并归因"));
        let options = ReadOptions::new()
            .start(&slice[0].date)
            .end(&slice.last().unwrap().date);
        let table = client.read(MEMBERS, &options).map_err(internal)?;
        let wanted: HashMap<&str, &Day> = slice.iter().map(|d| (d.date.as_str(), *d)).collect();
        let mut memberships = HashMap::<(String, String), BTreeSet<String>>::new();
        let mut covered = BTreeSet::new();
        for b in table.batches() {
            for i in 0..b.num_rows() {
                let code = text(b, "index_code", i)?;
                if !names.contains_key(&code) {
                    continue;
                }
                let date = text(b, "trade_date", i)?;
                let Some(day) = wanted.get(date.as_str()) else {
                    continue;
                };
                covered.insert(date.clone());
                let symbol = text(b, "stock_code", i)?;
                if day.items.contains_key(&symbol) {
                    memberships.entry((date, symbol)).or_default().insert(code);
                }
            }
        }
        for day in slice {
            if !covered.contains(&day.date) {
                missing_days.push(day.date.clone());
            }
            for (symbol, item) in &day.items {
                let codes = memberships.get(&(day.date.clone(), symbol.clone()));
                let list: Vec<String> = if let Some(c) = codes {
                    if c.len() > 1 {
                        overlap += 1
                    };
                    c.iter().cloned().collect()
                } else {
                    unknown += 1;
                    unknown_exposure += item.exposure;
                    vec!["unclassified".into()]
                };
                if selected.is_some() {
                    stock_rows.push(json!({"symbol":symbol,"name":historical_names.get(symbol),"net_pnl":item.pnl as f64/100.0,"fees":item.fees as f64/100.0,"buy":item.buy as f64/100.0,"sell":item.sell as f64/100.0,"market_value":item.exposure as f64/100.0,"sectors":list.iter().map(|code| names.get(code).cloned().unwrap_or("未分类".into())).collect::<Vec<_>>()}));
                }
                allocate(&mut totals, symbol, item, &list);
                exposure += item.exposure;
                buy += item.buy;
            }
        }
    }
    stock_rows.sort_by(|a, b| {
        b["net_pnl"]
            .as_f64()
            .unwrap()
            .total_cmp(&a["net_pnl"].as_f64().unwrap())
            .then_with(|| a["symbol"].as_str().cmp(&b["symbol"].as_str()))
    });
    let pnl: i64 = days.iter().map(|d| d.pnl).sum();
    reconcile(totals.values().map(|s| s.sum.pnl).sum(), pnl, last)?;
    names.insert("unclassified".into(), "未分类（无当日归属）".into());
    let cash = |n: i64| n as f64 / 100.0;
    let ratio = |n: i64, d: i64| {
        if d == 0 {
            None
        } else {
            Some(n as f64 / d as f64)
        }
    };
    let mut rows:Vec<Value>=totals.into_iter().map(|(code,s)|json!({
        "code":code,"name":names[&code],"net_pnl":cash(s.sum.pnl),"gross_pnl":cash(s.sum.pnl+s.sum.fees),"fees":cash(s.sum.fees),
        "contribution":s.sum.pnl as f64/initial as f64,"buy":cash(s.sum.buy),"sell":cash(s.sum.sell),
        "buy_share":ratio(s.sum.buy,buy),"average_market_value":cash(s.sum.exposure)/days.len() as f64,
        "exposure_share":ratio(s.sum.exposure,exposure),"symbols":s.symbols.len()
    })).collect();
    rows.sort_by(|a, b| {
        b["net_pnl"]
            .as_f64()
            .unwrap()
            .total_cmp(&a["net_pnl"].as_f64().unwrap())
            .then_with(|| a["code"].as_str().cmp(&b["code"].as_str()))
    });
    Ok(
        json!({"state":"completed","version":VERSION,"kind":kind,"start":days[0].date,"end":last,"days":days.len(),
        "initial_cash":cash(initial),"net_pnl":cash(pnl),"total_return":pnl as f64/initial as f64,"reconciliation_difference":0,
        "unknown_symbol_days":unknown,"overlap_symbol_days":overlap,"missing_dates":missing_days,"unclassified_exposure_share":ratio(unknown_exposure,exposure),
        "stocks":stock_rows,"date":selected,"rows":rows,"generated_at":now(),"classification_note":"使用当日成分；分类名称与类型来自当前分类快照。多重归属按等份分摊到分，未分类单列。贡献为净盈亏除以初始资金，可加总到策略区间收益；非板块独立收益率，也不是相对基准的Brinson归因。"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_preserves_negative_money_and_deduplicated_membership() {
        for value in [-101, -1, 0, 1, 101] {
            assert_eq!((0..3).map(|i| split(value, 3, i)).sum::<i64>(), value);
        }
        let mut totals = BTreeMap::new();
        let item = Contribution {
            pnl: -101,
            fees: 5,
            buy: 1000,
            sell: 0,
            exposure: 899,
        };
        allocate(
            &mut totals,
            "stock",
            &item,
            &["bank".into(), "finance".into()],
        );
        assert_eq!(totals.values().map(|v| v.sum.pnl).sum::<i64>(), -101);
        assert_eq!(totals.values().map(|v| v.sum.fees).sum::<i64>(), 5);
        assert!(reconcile(100, 99, "date").is_err());
        assert!(include("industry", "881155.TI", "I"));
        assert!(!include("industry", "700334.TI", "I"));
    }
    #[test]
    fn ledger_includes_fees_open_positions_corporate_actions_and_writeoff() {
        let dir = std::env::temp_dir().join(format!("attribution-{}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("days")).unwrap();
        let position = |q: &str, p: &str| json!({"symbol":"TEST","quantity":q,"price":p});
        let trade = |side: &str, q: &str, p: &str| json!({"symbol":"TEST","side":side,"quantity":q,"price":p,"fees":["1","0","0"]});
        for (day, equity, positions, trades) in [
            (
                "2025-01-02",
                "1009",
                vec![position("10", "11")],
                vec![trade("buy", "10", "10")],
            ),
            ("2025-01-03", "1019", vec![position("20", "6")], vec![]),
            ("2025-01-06", "1038", vec![], vec![trade("sell", "20", "7")]),
            (
                "2025-01-07",
                "1037",
                vec![position("10", "10")],
                vec![trade("buy", "10", "10")],
            ),
            ("2025-01-08", "937", vec![], vec![]),
        ] {
            write(&dir.join("days").join(format!("{day}.json")),&json!({"account":{"initial_cash":"1000","equity":equity},"position_history":{"positions":positions},"trades":trades})).unwrap();
        }
        let (days, initial) = ledger(&dir, "2025-01-08").unwrap();
        assert_eq!(initial, 100000);
        assert_eq!(
            days.iter().map(|d| d.pnl).collect::<Vec<_>>(),
            vec![900, 1000, 1900, -100, -10000]
        );
        assert_eq!(days.iter().map(|d| d.items["TEST"].fees).sum::<i64>(), 300);
        assert_eq!(cents(dec("-0.01").unwrap()).unwrap(), -1);
        for (index, date) in [
            "2025-01-02",
            "2025-01-03",
            "2025-01-06",
            "2025-01-07",
            "2025-01-08",
        ]
        .iter()
        .enumerate()
        {
            let (single, _) = ledger_range(&dir, "2025-01-08", Some(date)).unwrap();
            assert_eq!(single.len(), 1);
            assert_eq!(single[0].pnl, days[index].pnl);
            assert_eq!(single[0].items["TEST"].pnl, days[index].items["TEST"].pnl);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn daily_review_counts_both_sides_for_same_stock() {
        let dir = std::env::temp_dir().join(format!("review-{}", Uuid::new_v4()));
        fs::create_dir_all(dir.join("days")).unwrap();
        let position = |q: &str, p: &str| json!({"symbol":"TEST","quantity":q,"price":p});
        let trade = |side: &str, q: &str, p: &str| json!({"symbol":"TEST","side":side,"quantity":q,"price":p,"fees":["1"]});
        for (date, equity, position, trades) in [
            (
                "2024-01-02",
                "1009",
                position("10", "11"),
                vec![trade("buy", "10", "10")],
            ),
            (
                "2024-01-03",
                "1022",
                position("5", "21"),
                vec![trade("buy", "5", "20"), trade("sell", "10", "12")],
            ),
        ] {
            write(&dir.join("days").join(format!("{date}.json")), &json!({"account":{"initial_cash":"1000","equity":equity},"position_history":{"positions":[position]},"trades":trades})).unwrap();
        }
        let (days, _) = ledger_range(&dir, "2024-01-03", Some("2024-01-03")).unwrap();
        let item = &days[0].items["TEST"];
        assert_eq!(
            (item.pnl, item.buy, item.sell, item.fees, item.exposure),
            (1300, 10000, 12000, 200, 10500)
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
