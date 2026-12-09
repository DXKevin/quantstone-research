//! Read-only, common-window report comparison. All financial calculations stay here.
use crate::*;
use arrow::{array::Array, util::display::array_value_to_string};
use chrono::{Duration, NaiveDate};
use quantstone_sdk::{QuantStoneClient, ReadOptions};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    runs: Vec<String>,
    benchmark: String,
}
fn invalid(message: impl Into<String>) -> ApiError {
    ApiError(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}
fn number(v: &Value) -> ApiResult<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|v| v.is_finite() && *v >= 0.)
        .ok_or_else(|| invalid("报告含无效净值"))
}
fn date(v: &Value) -> ApiResult<&str> {
    v["date"].as_str().ok_or_else(|| invalid("报告缺少交易日"))
}
fn bounds(curves: &[Vec<Value>]) -> ApiResult<(String, String)> {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for curve in curves {
        if curve.is_empty() {
            return Err(invalid("报告没有净值数据"));
        }
        for pair in curve.windows(2) {
            if date(&pair[0])? >= date(&pair[1])? {
                return Err(invalid("报告交易日不严格递增"));
            }
        }
        starts.push(date(&curve[0])?);
        ends.push(date(curve.last().unwrap())?);
    }
    let start = starts
        .into_iter()
        .max()
        .ok_or_else(|| invalid("未选择报告"))?;
    let end = ends.into_iter().min().unwrap();
    if start > end {
        return Err(invalid("所选报告没有共同日期区间"));
    }
    Ok((start.into(), end.into()))
}
fn compare(curves: &[Vec<Value>], benchmark: &BTreeMap<String, f64>) -> ApiResult<Value> {
    let (start, end) = bounds(curves)?;
    let base = benchmark
        .range(..start.clone())
        .next_back()
        .ok_or_else(|| invalid("基准缺少比较区间开始日前的收盘价"))?;
    if !base.1.is_finite() || *base.1 <= 0. {
        return Err(invalid("基准起始价格无效"));
    }
    let dates: Vec<String> = benchmark
        .range(start.clone()..=end.clone())
        .map(|(d, _)| d.clone())
        .collect();
    if dates.is_empty() {
        return Err(invalid("所选指数在共同区间内没有行情"));
    }
    let mut series = Vec::new();
    for curve in curves {
        let selected: Vec<_> = curve
            .iter()
            .filter(|r| {
                r["date"]
                    .as_str()
                    .is_some_and(|d| d >= start.as_str() && d <= end.as_str())
            })
            .collect();
        let actual: Vec<_> = selected
            .iter()
            .map(|r| date(r).map(str::to_owned))
            .collect::<ApiResult<_>>()?;
        if actual != dates {
            return Err(invalid(
                "报告与所选基准的交易日不一致，不能填补缺失日期进行比较",
            ));
        }
        // Preserve the first included day's return using its preceding NAV.
        let previous = curve
            .iter()
            .take_while(|r| r["date"].as_str().unwrap() < start.as_str())
            .last();
        if let Some(row) = previous {
            if date(row)? != base.0 {
                return Err(invalid("报告缺少比较区间前一交易日净值"));
            }
        }
        let initial = previous
            .map(|r| number(&r["net_value"]))
            .transpose()?
            .unwrap_or(1.);
        if initial <= 0. {
            return Err(invalid("比较区间起始净值必须大于零"));
        }
        let mut peak = 1_f64;
        let mut rows = Vec::new();
        for row in selected {
            let day = date(row)?;
            let price = benchmark[day];
            if !price.is_finite() || price <= 0. {
                return Err(invalid(format!("{day} 基准收盘价无效")));
            }
            let nav = number(&row["net_value"])? / initial;
            let bench = price / base.1;
            peak = peak.max(nav);
            rows.push(
                json!({"date":day,"net_value":nav,"benchmark_net_value":bench,
                "return":nav-1.,"excess_return":nav/bench-1.,"drawdown":nav/peak-1.}),
            );
        }
        let metrics = performance::metrics(&rows, 0, 0);
        series.push(json!({"curve":rows,"metrics":metrics}));
    }
    let reference: Vec<_> = dates
        .iter()
        .map(|day| json!({"date":day,"return":benchmark[day]/base.1-1.}))
        .collect();
    Ok(
        json!({"start":start,"end":end,"base_date":base.0,"dates":dates,"trading_days":dates.len(),"benchmark_curve":reference,"series":series}),
    )
}
pub async fn run(
    State(service): State<Service>,
    Json(request): Json<Request>,
) -> ApiResult<Json<Value>> {
    blocking(move || calculate(service, request)).await
}

fn calculate(service: Service, request: Request) -> ApiResult<Json<Value>> {
    if request.runs.len() < 2 {
        return Err(invalid("请至少选择两份已完成的回测报告"));
    }
    let unique: std::collections::BTreeSet<_> = request.runs.iter().collect();
    if unique.len() != request.runs.len() {
        return Err(invalid("不能重复选择同一份报告"));
    }
    let code = &request.benchmark;
    if code.len() != 9
        || !code.as_bytes()[..6].iter().all(u8::is_ascii_digit)
        || !(code.ends_with(".SH") || code.ends_with(".SZ"))
    {
        return Err(invalid("指数代码格式应为000300.SH或399006.SZ"));
    }
    let mut curves = Vec::new();
    let mut labels = Vec::new();
    for id in &request.runs {
        let directory = service.directory(id)?;
        let job = read(&directory.join("job.json"))?;
        if job["status"] != "completed" || job["kind"] != "backtest" {
            return Err(invalid("只支持已完成的策略回测报告"));
        }
        let summary = report::summary(&directory.join("task"))?;
        curves.push(
            summary["equity_curve"]
                .as_array()
                .ok_or_else(|| invalid("报告缺少净值曲线"))?
                .clone(),
        );
        labels.push(json!({"id":id,"name":job["experiment"]["name"].as_str().filter(|n| !n.is_empty()).map(|n| json!(n)).unwrap_or(job["artifact"]["project"]["name"].clone()),"experiment":job["experiment"],"created_at":job["created_at"]}));
    }
    let (start, end) = bounds(&curves)?;
    let from = (NaiveDate::parse_from_str(&start, "%Y-%m-%d").map_err(internal)?
        - Duration::days(40))
    .to_string();
    let client = QuantStoneClient::with_timeout(
        std::env::var("QUANTSTONE_API_URL").unwrap_or("http://127.0.0.1:5173/api/v1".into()),
        std::time::Duration::from_secs(60),
    )
    .map_err(internal)?;
    let table = client
        .read(
            "tushare.cn.index.index_daily",
            &ReadOptions::new()
                .start(&from)
                .end(&end)
                .filter("ts_code", code),
        )
        .map_err(internal)?;
    let mut prices = BTreeMap::new();
    for batch in table.batches() {
        let days = batch
            .column_by_name("trade_date")
            .ok_or_else(|| invalid("指数行情缺少日期"))?;
        let closes = batch
            .column_by_name("close")
            .ok_or_else(|| invalid("指数行情缺少收盘价"))?;
        for i in 0..batch.num_rows() {
            if days.is_null(i) || closes.is_null(i) {
                return Err(invalid("指数行情含空值"));
            }
            let day = array_value_to_string(days.as_ref(), i).map_err(internal)?;
            let value = array_value_to_string(closes.as_ref(), i)
                .map_err(internal)?
                .parse::<f64>()
                .map_err(internal)?;
            if prices.insert(day, value).is_some() {
                return Err(invalid("指数行情含重复日期"));
            }
        }
    }
    // Require the actual preceding exchange session; never use an older close silently.
    let calendar = client
        .read(
            "tushare.cn.stock.trade_cal",
            &ReadOptions::new().filter("exchange", "SSE"),
        )
        .map_err(internal)?;
    let mut sessions = std::collections::BTreeSet::new();
    for batch in calendar.batches() {
        let dates = batch
            .column_by_name("cal_date")
            .ok_or_else(|| invalid("交易日历缺少日期"))?;
        let open = batch
            .column_by_name("is_open")
            .ok_or_else(|| invalid("交易日历缺少开市标记"))?;
        for i in 0..batch.num_rows() {
            if !open.is_null(i) && array_value_to_string(open.as_ref(), i).map_err(internal)? == "1"
            {
                sessions.insert(array_value_to_string(dates.as_ref(), i).map_err(internal)?);
            }
        }
    }
    let previous = sessions
        .range(..start.clone())
        .next_back()
        .ok_or_else(|| invalid("交易日历缺少起始日前一交易日"))?
        .clone();
    for day in sessions.range(previous.clone()..=end.clone()) {
        if !prices.contains_key(day) {
            return Err(invalid(format!("基准 {code} 缺少 {day} 行情，无法比较")));
        }
    }
    prices.retain(|day, _| day >= &previous);
    let mut result = compare(&curves, &prices)?;
    for (row, label) in result["series"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(labels)
    {
        row["experiment"] = label["experiment"].clone();
        row["id"] = label["id"].clone();
        row["name"] = label["name"].clone();
        row["created_at"] = label["created_at"].clone();
    }
    result["benchmark"] = json!(code);
    Ok(Json(result))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn curves() -> Vec<Vec<Value>> {
        vec![
            vec![
                json!({"date":"2024-01-02","net_value":1.1}),
                json!({"date":"2024-01-03","net_value":1.21}),
            ],
            vec![json!({"date":"2024-01-03","net_value":1.2})],
        ]
    }
    fn prices() -> BTreeMap<String, f64> {
        BTreeMap::from([("2024-01-02".into(), 100.), ("2024-01-03".into(), 110.)])
    }
    #[test]
    fn common_window_preserves_first_return_and_recalculates_benchmark() {
        let r = compare(&curves(), &prices()).unwrap();
        let a = &r["series"][0];
        assert!((a["metrics"]["total_return"].as_f64().unwrap() - 0.1).abs() < 1e-12);
        assert!(a["curve"][0]["excess_return"].as_f64().unwrap().abs() < 1e-12);
        assert!(
            (r["series"][1]["curve"][0]["excess_return"]
                .as_f64()
                .unwrap()
                - (1.2 / 1.1 - 1.))
                .abs()
                < 1e-12
        );
    }
    #[test]
    fn rejects_missing_strategy_base_day() {
        let mut c = curves();
        c[0][0]["date"] = json!("2023-12-29");
        assert!(compare(&c, &prices()).is_err());
    }
    #[test]
    fn rejects_internal_date_gap() {
        let c = vec![vec![
            json!({"date":"2024-01-02","net_value":1.1}),
            json!({"date":"2024-01-04","net_value":1.2}),
        ]];
        let p = BTreeMap::from([
            ("2023-12-29".into(), 100.),
            ("2024-01-02".into(), 101.),
            ("2024-01-03".into(), 102.),
            ("2024-01-04".into(), 103.),
        ]);
        assert!(compare(&c, &p).is_err());
    }
    #[test]
    fn rejects_missing_benchmark_dates_and_zero_base() {
        let mut p = prices();
        p.remove("2024-01-02");
        assert!(compare(&curves(), &p).is_err());
        let mut c = curves();
        c[1][0]["date"] = json!("2025-01-01");
        assert!(compare(&c, &prices()).is_err());
        let mut c = curves();
        c[0][0]["net_value"] = json!(0);
        assert!(compare(&c, &prices()).is_err());
    }
}
