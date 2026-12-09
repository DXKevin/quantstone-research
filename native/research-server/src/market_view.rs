//! Read-only chart data through QuantStone SDK; blocking IO never occupies async workers.
use crate::*;
use arrow::{array::Array, util::display::array_value_to_string};
use quantstone_sdk::{QuantStoneClient, ReadOptions};
use std::collections::HashMap;
type Row = HashMap<String, String>;
fn rows(client: &QuantStoneClient, dataset: &str, options: &ReadOptions) -> ApiResult<Vec<Row>> {
    let table = client.read(dataset, options).map_err(internal)?;
    let mut out = vec![];
    for b in table.batches() {
        for i in 0..b.num_rows() {
            let mut r = Row::new();
            for (f, a) in b.schema().fields().iter().zip(b.columns()) {
                if !a.is_null(i) {
                    r.insert(
                        f.name().clone(),
                        array_value_to_string(a.as_ref(), i).map_err(internal)?,
                    );
                }
            }
            out.push(r)
        }
    }
    Ok(out)
}
fn num(r: &Row, k: &str) -> Option<f64> {
    r.get(k)?.parse::<f64>().ok().filter(|v| v.is_finite())
}
fn clock(t: u32) -> ApiResult<String> {
    let h = t / 10000;
    let m = t / 100 % 100;
    let s = t % 100;
    if h > 23 || m > 59 || s > 59 {
        return Err(internal("无效行情时间"));
    }
    Ok(format!("{h:02}:{m:02}:{s:02}"))
}
// Display the morning auction feed, including delayed closing snapshots.
// This boundary is deliberately separate from factor signal availability.
fn auction_frame(r: &Row) -> ApiResult<Option<Value>> {
    let Some(t) = num(r, "event_time").map(|n| n as u32) else {
        return Ok(None);
    };
    if !(91500000..93000000).contains(&t) {
        return Ok(None);
    }
    let volume = num(r, "matched_volume");
    let amount = num(r, "matched_amount");
    let price = volume
        .filter(|v| *v > 0.)
        .zip(amount)
        .map(|(v, a)| a / (v * 100.));
    let mut time = clock(t / 1000)?;
    if t % 1000 != 0 {
        time.push_str(&format!(".{:03}", t % 1000));
    }
    let seconds = t / 10000000 * 3600 + t / 100000 % 100 * 60 + t / 1000 % 100;
    Ok(Some(json!({
        "time": time,
        "offset": seconds as f64 + (t % 1000) as f64 / 1000.,
        "price": price,
        "volume": volume,
        "amount": amount,
        "unmatched": num(r, "unmatched_volume"),
        "side": r.get("book_side").map(String::as_str).unwrap_or("未知")
    })))
}

#[derive(Deserialize)]
pub struct QueryOptions {
    symbol: String,
    day: String,
    view: String,
}
pub async fn get(
    State(s): State<Service>,
    Path(id): Path<String>,
    Query(q): Query<QueryOptions>,
) -> ApiResult<Json<Value>> {
    blocking(move || {
        s.directory(&id)?;
        if q.symbol.len() != 9
            || !q.symbol.as_bytes()[..6].iter().all(u8::is_ascii_digit)
            || !q
                .symbol
                .get(6..)
                .is_some_and(|s| [".SH", ".SZ", ".BJ"].contains(&s))
            || !matches!(q.view.as_str(), "intraday" | "daily")
        {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "行情参数无效".into(),
            ));
        }
        if chrono::NaiveDate::parse_from_str(&q.day, "%Y-%m-%d")
            .map_err(internal)?
            .to_string()
            != q.day
        {
            return Err(internal("日期格式无效"));
        }
        let client = QuantStoneClient::with_timeout(
            std::env::var("QUANTSTONE_API_URL").unwrap_or("http://127.0.0.1:5173/api/v1".into()),
            std::time::Duration::from_secs(45),
        )
        .map_err(internal)?;
        Ok(Json(load(&client, &q)?))
    })
    .await
}
fn load(client: &QuantStoneClient, q: &QueryOptions) -> ApiResult<Value> {
    let mut warnings = vec![];
    let day = &q.day;
    let read = |dataset: &str, start: &str, end: &str| {
        rows(
            client,
            dataset,
            &ReadOptions::new()
                .start(start)
                .end(end)
                .filter("ts_code", &q.symbol),
        )
    };
    if q.view == "intraday" {
        let datasets = [
            ("竞价", "tb_lhsjk.cn.stock.auction_process"),
            ("分钟", "tb_sbkj2077.cn.stock.minute_1m"),
            ("昨收参考", "tushare.cn.stock.daily"),
            ("涨跌停价", "tushare.cn.stock.stk_limit"),
        ];
        let sources = std::thread::scope(|scope| {
            let handles: Vec<_> = datasets
                .iter()
                .map(|(_, source)| scope.spawn(move || read(source, day, day)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(internal("读取线程异常"))))
                .collect::<Vec<_>>()
        });
        let mut source = vec![];
        for ((label, _), result) in datasets.iter().zip(sources) {
            match result {
                Ok(r) => source.push(r),
                Err(e) => {
                    warnings.push(format!("{label}数据读取失败：{}", e.1));
                    source.push(vec![])
                }
            }
        }
        source[0].sort_by(|a, b| {
            num(a, "event_time")
                .partial_cmp(&num(b, "event_time"))
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    num(a, "event_seq")
                        .partial_cmp(&num(b, "event_seq"))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        let mut auction = vec![];
        let mut missing = 0;
        for r in &source[0] {
            if let Some(frame) = auction_frame(r)? {
                if frame["price"].is_null() {
                    missing += 1;
                }
                auction.push(frame);
            }
        }
        if missing > 0 {
            warnings.push(format!(
                "竞价 {} 帧中 {missing} 帧缺少有效匹配价，图中保留断点。",
                auction.len()
            ))
        }
        source[1].sort_by_key(|r| num(r, "bar_time").unwrap_or(0.) as u32);
        let mut minute = vec![];
        let (mut amount, mut volume, mut valid, mut previous, mut opening) =
            (0., 0., true, 0, false);
        for r in &source[1] {
            let Some(t) = num(r, "bar_time").map(|n| n as u32) else {
                continue;
            };
            let a = num(r, "amount");
            let v = num(r, "volume");
            let numbers_valid = a
                .zip(v)
                .is_some_and(|(a, v)| a >= 0. && v >= 0. && (v > 0. || a == 0.));
            if t == 93000 {
                opening = true;
                if numbers_valid {
                    amount += a.unwrap();
                    volume += v.unwrap()
                } else {
                    valid = false
                }
                continue;
            }
            if !((93000 < t && t <= 113000) || (130000 < t && t <= 150000)) {
                continue;
            }
            let slot = (t / 10000) * 60 + t / 100 % 100 - if t >= 130000 { 90 } else { 0 } - 570;
            if slot != previous + 1 || !numbers_valid {
                valid = false
            }
            previous = slot;
            if valid {
                amount += a.unwrap();
                volume += v.unwrap();
            }
            let mut bar = json!({"time":clock(t)?,"average_price":if valid&&volume>0.{Some(amount/(volume*100.))}else{None}});
            for key in ["open", "high", "low", "close", "volume", "amount"] {
                bar[key] = json!(num(r, key));
            }
            minute.push(bar);
        }
        if !minute.is_empty() && !valid {
            warnings.push("分钟成交额、成交量或时段存在缺失，缺失后的累计均价不绘制。".into())
        }
        if !minute.is_empty() && !opening {
            warnings.push("缺少09:30开盘成交记录，均价仅按已提供的盘中分钟成交计算。".into())
        }
        let reference = source[2]
            .iter()
            .find_map(|r| num(r, "pre_close").filter(|n| *n > 0.));
        if reference.is_none() {
            warnings.push("当日行情昨收价缺失，涨跌幅暂不可用。".into())
        }
        let (mut upper, mut lower) = source[3]
            .first()
            .map(|r| (num(r, "up_limit"), num(r, "down_limit")))
            .unwrap_or((None, None));
        if !upper.zip(lower).is_some_and(|(u, l)| l > 0. && u > l) {
            upper = None;
            lower = None;
            warnings.push("当日无有效涨跌停范围，价格轴使用自动范围。".into())
        }
        return Ok(
            json!({"day":day,"symbol":q.symbol,"auction":auction,"minute":minute,"reference_price":reference,"up_limit":upper,"down_limit":lower,"warnings":warnings}),
        );
    }
    let mut calendar = rows(
        client,
        "tushare.cn.stock.trade_cal",
        &ReadOptions::new().filter("exchange", "SSE"),
    )?
    .into_iter()
    .filter(|r| r.get("is_open").is_some_and(|s| s == "1" || s == "true"))
    .filter_map(|r| r.get("cal_date").cloned())
    .collect::<Vec<_>>();
    calendar.sort();
    calendar.dedup();
    let before = calendar
        .iter()
        .filter(|d| *d < day)
        .rev()
        .take(30)
        .cloned()
        .collect::<Vec<_>>();
    let mut dates = before.into_iter().rev().collect::<Vec<_>>();
    dates.push(day.clone());
    dates.extend(calendar.iter().filter(|d| *d > day).take(30).cloned());
    let (daily, adjustments) = std::thread::scope(|scope| {
        let h = scope.spawn(|| read("tushare.cn.stock.daily", &dates[0], dates.last().unwrap()));
        let a = read(
            "tushare.cn.stock.adj_factor",
            &dates[0],
            dates.last().unwrap(),
        );
        (
            h.join()
                .unwrap_or_else(|_| Err(internal("日线读取线程异常"))),
            a,
        )
    });
    let factors: HashMap<_, _> = adjustments?
        .into_iter()
        .filter_map(|r| Some((r.get("trade_date")?.clone(), num(&r, "adj_factor")?)))
        .collect();
    let base = factors.get(day).copied().filter(|n| *n > 0.);
    if base.is_none() {
        warnings.push("所选日复权因子缺失，日 K 全部显示不复权价格。".into())
    }
    let mut bars = vec![];
    for r in daily? {
        let Some(d) = r.get("trade_date") else {
            continue;
        };
        if !dates.contains(d) {
            continue;
        }
        let ratio = if let Some(base) = base {
            factors
                .get(d)
                .copied()
                .filter(|f| *f > 0.)
                .map(|f| f / base)
        } else {
            Some(1.)
        };
        if ratio.is_none() {
            warnings.push(format!("{d} 复权因子缺失，该日 K 线留空。"))
        }
        let mut bar = json!({"time":d,"volume":num(&r,"vol"),"amount":num(&r,"amount")});
        for key in ["open", "high", "low", "close"] {
            bar[key] = json!(num(&r, key).zip(ratio).map(|(p, f)| p * f));
        }
        bars.push(bar)
    }
    bars.sort_by(|a, b| a["time"].as_str().cmp(&b["time"].as_str()));
    Ok(
        json!({"day":day,"symbol":q.symbol,"daily":bars,"dates":dates,"adjusted":base.is_some(),"warnings":warnings}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auction_display_keeps_delayed_close_with_original_timestamp() {
        for (event_time, time, offset) in [
            (92500000, "09:25:00", 33900.0),
            (92502000, "09:25:02", 33902.0),
            (92502123, "09:25:02.123", 33902.123),
        ] {
            let row = Row::from([
                ("event_time".into(), event_time.to_string()),
                ("matched_volume".into(), "100".into()),
                ("matched_amount".into(), "200000".into()),
            ]);
            let frame = auction_frame(&row).unwrap().unwrap();
            assert_eq!(frame["time"], time);
            assert_eq!(frame["offset"], offset);
            assert_eq!(frame["price"], 20.0);
        }
        for event_time in [91459999, 93000000, 150000000] {
            let row = Row::from([("event_time".into(), event_time.to_string())]);
            assert!(auction_frame(&row).unwrap().is_none());
        }
    }
}
