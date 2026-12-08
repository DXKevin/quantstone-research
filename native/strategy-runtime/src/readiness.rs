//! Readiness examines new days only; it never fingerprints/replays prior market data.
use crate::{
    engine::runner::{MarketData, Result},
    market::{client, rows, SdkDailyMarket},
    worker::{RuntimeStrategy, Settings},
};
use quantstone_sdk::ReadOptions;
use serde_json::{json, Value};
use std::{collections::BTreeSet, fs, path::Path};
fn err(e: impl ToString) -> String {
    e.to_string()
}
pub fn probe<S: RuntimeStrategy>(
    request: &Value,
    output: &Path,
    strategy: &S,
    settings: &Settings,
) -> Result<()> {
    let after = request["after"].as_str().ok_or("缺少after")?;
    let through = request["through"].as_str().ok_or("缺少through")?;
    let first = chrono::NaiveDate::parse_from_str(after, "%Y-%m-%d")
        .map_err(err)?
        .succ_opt()
        .ok_or("非法日期")?
        .to_string();
    let client = client()?;
    let calendar = rows(
        &client
            .read(
                "tushare.cn.stock.trade_cal",
                &ReadOptions::new().filter("exchange", "SSE"),
            )
            .map_err(err)?,
    )?;
    let complete = calendar
        .iter()
        .filter_map(|r| r.get("cal_date"))
        .max()
        .is_some_and(|d| d.as_str() >= through);
    let days: BTreeSet<String> = calendar
        .iter()
        .filter(|r| r.get("is_open").is_some_and(|v| v == "1"))
        .filter_map(|r| r.get("cal_date"))
        .filter(|d| d.as_str() > after && d.as_str() <= through)
        .cloned()
        .collect();
    fs::create_dir_all(output).map_err(err)?;
    let held = request["positions"].as_array().ok_or("缺少持仓快照")?;
    let held: Vec<String> = held
        .iter()
        .map(|p| {
            p["symbol"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| "持仓缺少证券代码".into())
        })
        .collect::<Result<_>>()?;
    let mut provider = if days.is_empty() {
        None
    } else {
        Some(SdkDailyMarket::open(
            &first,
            through,
            output.join("sdk-cache"),
        )?)
    };
    let benchmark_days: BTreeSet<String> = if let Some(symbol) = &settings.benchmark {
        rows(
            &client
                .read(
                    "tushare.cn.index.index_daily",
                    &ReadOptions::new()
                        .start(&first)
                        .end(through)
                        .filter("ts_code", symbol),
                )
                .map_err(err)?,
        )?
        .into_iter()
        .filter(|r| {
            r.get("close")
                .and_then(|v| v.parse::<f64>().ok())
                .is_some_and(|v| v.is_finite() && v > 0.)
        })
        .filter_map(|r| r.get("trade_date").cloned())
        .collect()
    } else {
        BTreeSet::new()
    };
    let mut reports = vec![];
    let mut blocked = false;
    for day in days {
        if blocked {
            reports.push(json!({"date":day,"missing":["等待前序交易日数据，本日尚未检查"]}));
            continue;
        }
        let mut missing = strategy.missing_inputs(&day)?;
        if settings.benchmark.is_some() && !benchmark_days.contains(&day) {
            missing.push("基准日线尚未发布或价格无效".into())
        }
        if missing.is_empty() {
            let market = provider.as_mut().unwrap();
            match market.prepare(&day) {
                Err(e) => missing.push(e),
                Ok(()) => {
                    if !market.has_day(&day) {
                        missing.push("日线尚未发布".into())
                    }
                    let mut symbols: BTreeSet<_> =
                        strategy.required_symbols(&day)?.into_iter().collect();
                    symbols.extend(held.iter().cloned());
                    for symbol in symbols {
                        if let Err(e) = market.validate(&symbol, &day) {
                            missing.push(e);
                            continue;
                        }
                        if request["parameters"]["frequency"] == "1m" {
                            for minute in (570..690).chain(780..900) {
                                let at =
                                    crate::engine::runner::stamp(&day, minute / 60, minute % 60)?;
                                if let Err(e) = market.minute_bar(&symbol, &day, at) {
                                    missing.push(e);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        blocked = !missing.is_empty();
        reports.push(json!({"date":day,"missing":missing}));
    }
    let value = json!({"schema_version":1,"execution_id":request["execution_id"],"after":after,"through":through,"calendar_complete":complete,"missing":[],"days":reports});
    fs::write(
        output.join("readiness.json"),
        serde_json::to_vec(&value).map_err(err)?,
    )
    .map_err(err)?;
    Ok(())
}

pub fn latest(request: &Value, output: &Path) -> Result<()> {
    let through = request["through"].as_str().ok_or("缺少截止日期")?;
    let client = client()?;
    let calendar = rows(
        &client
            .read(
                "tushare.cn.stock.trade_cal",
                &ReadOptions::new().filter("exchange", "SSE"),
            )
            .map_err(err)?,
    )?;
    let day = calendar
        .iter()
        .filter(|r| r.get("is_open").is_some_and(|v| v == "1"))
        .filter_map(|r| r.get("cal_date"))
        .filter(|d| d.as_str() <= through)
        .max()
        .ok_or("未找到已收盘交易日")?;
    fs::create_dir_all(output).map_err(err)?;
    fs::write(
        output.join("latest.json"),
        serde_json::to_vec(
            &json!({"schema_version":1,"execution_id":request["execution_id"],"date":day}),
        )
        .map_err(err)?,
    )
    .map_err(err)?;
    Ok(())
}
