//! Multi-sheet native report export. Text is always written as text (never formulas).
use crate::{internal, report, ApiResult};
use rust_xlsxwriter::{Format, Workbook, Worksheet, XlsxError};
use serde_json::{json, Value};
use std::path::Path;

fn text(v: &Value) -> String {
    v.as_str().map(str::to_owned).unwrap_or_else(|| {
        if v.is_null() {
            String::new()
        } else {
            v.to_string()
        }
    })
}
fn number(v: &Value) -> Value {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite())
        .map_or(Value::Null, |n| json!(n))
}
fn time(v: &Value) -> String {
    text(v).replace('T', " ").chars().take(19).collect()
}
fn header(sheet: &mut Worksheet, name: &str, labels: &[&str]) -> Result<(), XlsxError> {
    sheet
        .set_name(name)?
        .set_freeze_panes(1, 0)?
        .set_screen_gridlines(false);
    let format = Format::new()
        .set_bold()
        .set_font_color("#FFFFFF")
        .set_background_color("#315FB5");
    for (col, label) in labels.iter().enumerate() {
        sheet.write_string_with_format(0, col as u16, *label, &format)?;
        sheet.set_column_width(col as u16, 18)?;
    }
    Ok(())
}
fn row(sheet: &mut Worksheet, index: u32, values: &[Value]) -> Result<(), XlsxError> {
    for (col, v) in values.iter().enumerate() {
        if let Some(n) = v.as_f64() {
            sheet.write_number(index, col as u16, n)?;
        } else if !v.is_null() {
            sheet.write_string(index, col as u16, text(v))?;
        }
    }
    Ok(())
}
// Excel's row limit is per sheet, not a limit on the backtest. Continue in another sheet.
fn table<F>(book: &mut Workbook, name: &str, labels: &[&str], produce: F) -> ApiResult<()>
where
    F: FnOnce(&mut dyn FnMut(Vec<Value>) -> ApiResult<()>) -> ApiResult<()>,
{
    let mut sheet = Worksheet::new();
    header(&mut sheet, name, labels).map_err(internal)?;
    let (mut index, mut part) = (1u32, 1);
    produce(&mut |values| {
        if index == 1_048_576 {
            sheet
                .autofilter(0, 0, index - 1, labels.len() as u16 - 1)
                .map_err(internal)?;
            part += 1;
            book.push_worksheet(std::mem::replace(&mut sheet, Worksheet::new()));
            header(&mut sheet, &format!("{name}_{part}"), labels).map_err(internal)?;
            index = 1;
        }
        row(&mut sheet, index, &values).map_err(internal)?;
        index += 1;
        Ok(())
    })?;
    if index > 1 {
        sheet
            .autofilter(0, 0, index - 1, labels.len() as u16 - 1)
            .map_err(internal)?;
    }
    book.push_worksheet(sheet);
    Ok(())
}
fn each(task: &Path, section: &str, mut emit: impl FnMut(Value) -> ApiResult<()>) -> ApiResult<()> {
    let db = report::index(task)?;
    let mut stmt = db
        .prepare("SELECT payload FROM details WHERE section=? ORDER BY day,ordinal")
        .map_err(internal)?;
    let rows = stmt
        .query_map([section], |r| r.get::<_, String>(0))
        .map_err(internal)?;
    for r in rows {
        emit(serde_json::from_str(&r.map_err(internal)?).map_err(internal)?)?;
    }
    Ok(())
}
pub fn workbook(task: &Path, job: &Value) -> ApiResult<Vec<u8>> {
    let result = report::summary(task)?;
    let curve = result["equity_curve"].as_array();
    let start = result["request"]["start"]
        .as_str()
        .map(|s| json!(s))
        .unwrap_or_else(|| {
            curve
                .and_then(|c| c.first())
                .map(|r| r["date"].clone())
                .unwrap_or(Value::Null)
        });
    let end = result["request"]["end"]
        .as_str()
        .map(|s| json!(s))
        .unwrap_or_else(|| {
            curve
                .and_then(|c| c.last())
                .map(|r| r["date"].clone())
                .unwrap_or(Value::Null)
        });
    let mut book = Workbook::new();
    table(&mut book, "回测信息", &["项目", "值"], |emit| {
        for (label, value) in [
            (
                "策略",
                job["report_metadata"]["name"]
                    .as_str()
                    .map(|s| json!(s))
                    .unwrap_or_else(|| job["program"].clone()),
            ),
            ("开始日期", start),
            ("结束日期", end),
            ("频率", job["report_metadata"]["frequency"].clone()),
            ("品种", job["instrument_type"].clone()),
            ("市场", job["market"].clone()),
            (
                "基准",
                result["benchmark"]["symbol"]
                    .as_str()
                    .map(|s| json!(s))
                    .unwrap_or(json!("未设置")),
            ),
            ("任务编号", job["id"].clone()),
        ] {
            emit(vec![json!(label), value])?;
        }
        for (label, key) in [("创建时间", "created_at"), ("完成时间", "finished_at")] {
            let value = job[key]
                .as_i64()
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
                .map(|t| {
                    t.with_timezone(&chrono::FixedOffset::east_opt(28800).unwrap())
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            emit(vec![json!(label), json!(value)])?;
        }
        Ok(())
    })?;
    let fields = [
        ("total_return", "策略收益", true),
        ("benchmark_return", "基准收益", true),
        ("annualized_return", "策略年化收益率", true),
        ("benchmark_annualized_return", "基准年化收益", true),
        ("alpha", "Alpha", false),
        ("beta", "Beta", false),
        ("sharpe", "Sharpe", false),
        ("sortino", "Sortino", false),
        ("information_ratio", "Information Ratio", false),
        ("annualized_volatility", "Volatility", true),
        ("max_drawdown", "最大回撤", true),
        ("tracking_error", "Tracking Error", true),
        ("downside_risk", "Downside Risk", true),
        ("positive_day_rate", "胜率", true),
        ("trade_win_rate", "次胜率", true),
    ];
    let sheet = book.add_worksheet();
    header(
        sheet,
        "绩效指标",
        &fields.iter().map(|f| f.1).collect::<Vec<_>>(),
    )
    .map_err(internal)?;
    for (col, (key, _, pct)) in fields.iter().enumerate() {
        if let Some(n) = result["performance"][key].as_f64() {
            sheet
                .write_number_with_format(
                    1,
                    col as u16,
                    n,
                    &Format::new().set_num_format(if *pct { "0.00%" } else { "0.00" }),
                )
                .map_err(internal)?;
        } else {
            sheet.write_string(1, col as u16, "—").map_err(internal)?;
        }
    }
    table(&mut book, "账户摘要", &["项目", "值"], |emit| {
        for (key, label) in [
            ("initial_cash", "初始资金"),
            ("available_cash", "可用资金"),
            ("market_value", "持仓市值"),
            ("equity", "账户总资产"),
            ("realized_pnl", "已实现盈亏"),
            ("unrealized_pnl", "未实现盈亏"),
            ("total_pnl", "累计盈亏"),
            ("total_fees", "累计费用"),
            ("net_value", "最新净值"),
        ] {
            emit(vec![json!(label), number(&result["account"][key])])?;
        }
        Ok(())
    })?;
    table(
        &mut book,
        "净值曲线",
        &["日期", "账户权益", "策略净值", "基准净值", "超额净值"],
        |emit| {
            for r in result["equity_curve"].as_array().into_iter().flatten() {
                emit(vec![
                    r["date"].clone(),
                    number(&r["equity"]),
                    number(&r["net_value"]),
                    number(&r["benchmark_net_value"]),
                    number(&r["excess_net_value"]),
                ])?;
            }
            Ok(())
        },
    )?;
    table(
        &mut book,
        "成交明细",
        &[
            "日期",
            "时间",
            "股票代码",
            "股票名称",
            "方向",
            "成交价",
            "成交数量",
            "成交金额",
            "费用",
            "平仓盈亏",
            "委托编号",
            "成交编号",
        ],
        |emit| {
            each(task, "trades", |r| {
                let stamp = time(&r["timestamp"]);
                let (day, hour) = stamp.split_once(' ').unwrap_or((&stamp, ""));
                let amount = number(&r["price"])
                    .as_f64()
                    .zip(number(&r["quantity"]).as_f64())
                    .map(|(p, q)| json!(p * q))
                    .unwrap_or(Value::Null);
                let fees: f64 = r["fees"]
                    .as_object()
                    .into_iter()
                    .flat_map(|o| o.values())
                    .filter_map(|v| number(v).as_f64())
                    .sum();
                emit(vec![
                    json!(day),
                    json!(hour),
                    r["symbol"].clone(),
                    r["name"].clone(),
                    json!(if r["side"] == "buy" {
                        "买入"
                    } else {
                        "卖出"
                    }),
                    number(&r["price"]),
                    number(&r["quantity"]),
                    amount,
                    json!(fees),
                    number(&r["realized_pnl"]),
                    r["order_id"].clone(),
                    r["id"].clone(),
                ])
            })
        },
    )?;
    table(
        &mut book,
        "历史持仓",
        &[
            "日期",
            "总资产",
            "现金",
            "持仓市值",
            "累计盈亏",
            "股票代码",
            "股票名称",
            "数量",
            "可卖数量",
            "成本价",
            "收盘价",
            "市值",
            "浮动盈亏",
        ],
        |emit| {
            each(task, "positions", |r| {
                let empty = vec![json!({})];
                let positions = r["positions"]
                    .as_array()
                    .filter(|p| !p.is_empty())
                    .unwrap_or(&empty);
                for p in positions {
                    emit(vec![
                        r["date"].clone(),
                        number(&r["equity"]),
                        number(&r["cash"]),
                        number(&r["market_value"]),
                        number(&r["total_pnl"]),
                        p["symbol"].clone(),
                        p["name"].clone(),
                        number(&p["quantity"]),
                        number(&p["sellable"]),
                        number(&p["average_cost"]),
                        number(&p["price"]),
                        number(&p["market_value"]),
                        number(&p["unrealized_pnl"]),
                    ])?;
                }
                Ok(())
            })
        },
    )?;
    table(
        &mut book,
        "运行日志",
        &["时间", "来源", "内容"],
        |emit| {
            each(task, "logs", |r| {
                emit(vec![
                    json!(time(&r["time"])),
                    json!("运行日志"),
                    r["message"].clone(),
                ])
            })?;
            for r in result["warnings"].as_array().into_iter().flatten() {
                emit(vec![
                    json!(time(&r["time"])),
                    json!("警告日志"),
                    r["message"].clone(),
                ])?;
            }
            Ok(())
        },
    )?;
    book.save_to_buffer().map_err(internal)
}
