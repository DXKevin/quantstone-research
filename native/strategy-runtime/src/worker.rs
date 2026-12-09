//! Native task entrypoint shared by user strategies. No strategy-specific inputs here.
use crate::{
    engine::{
        account::Account,
        checkpoint::{CheckpointIdentity, CheckpointStrategy},
        models::{dec, D},
        report_context::{Benchmark, NameChange, ReportContext},
        runner::{DailyRunner, Result},
        task::{FileTask, TaskReader},
    },
    market::{client, rows, SdkDailyMarket},
};
use quantstone_sdk::ReadOptions;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub enum Frequency {
    #[default]
    #[serde(rename = "1d")]
    Daily,
    #[serde(rename = "1m")]
    Minute,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameters {
    #[serde(default)]
    pub frequency: Frequency,
    pub start: String,
    pub end: String,
    pub initial_cash: String,
    #[serde(default)]
    pub benchmark: Option<String>,
    #[serde(default = "empty_params")]
    pub params: Value,
}
fn empty_params() -> Value {
    serde_json::json!({})
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub benchmark: Option<String>,
    pub fees: [String; 4],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            benchmark: Some("000300.SH".into()),
            fees: [
                "0.0003".into(),
                "5".into(),
                "0.0005".into(),
                "0.00001".into(),
            ],
        }
    }
}
fn effective_settings(parameters: &Parameters, defaults: &Settings) -> Result<Settings> {
    let mut settings = defaults.clone();
    if let Some(symbol) = &parameters.benchmark {
        if symbol.len() != 9
            || !symbol.as_bytes()[..6].iter().all(u8::is_ascii_digit)
            || !matches!(&symbol[6..], ".SH" | ".SZ" | ".BJ")
        {
            return Err("基准指数代码格式错误，例如 000300.SH".into());
        }
        settings.benchmark = Some(symbol.clone());
    }
    Ok(settings)
}

fn err(e: impl ToString) -> String {
    e.to_string()
}
pub fn run<S: RuntimeStrategy>(
    request: &Value,
    output: &Path,
    mut strategy: S,
    settings: &Settings,
) -> Result<()> {
    if request["schema_version"] != 1 {
        return Err("不支持的任务版本".into());
    }
    let parameters: Parameters =
        serde_json::from_value(request["parameters"].clone()).map_err(err)?;
    let settings = effective_settings(&parameters, settings)?;
    let settings = &settings;
    strategy.configure(&parameters.params)?;
    let p = &parameters;
    strategy.validate_frequency(p.frequency)?;
    for day in [&p.start, &p.end] {
        if chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .map_err(err)?
            .to_string()
            != *day
        {
            return Err("日期格式错误".into());
        }
    }
    if p.start > p.end {
        return Err("开始日期晚于结束日期".into());
    }
    let initial = dec(&p.initial_cash)?;
    if initial <= D::ZERO {
        return Err("初始资金必须大于0".into());
    }
    let mode = request["mode"].as_str().unwrap_or("run");
    if mode == "latest" {
        return crate::readiness::latest(request, output);
    }
    if mode == "probe" {
        return crate::readiness::probe(request, output, &strategy, settings);
    }
    if !matches!(mode, "run" | "resume") {
        return Err("此日线入口尚未注册数据就绪检查".into());
    }
    let resume = mode == "resume";
    let client = client()?;
    let calendar_rows = rows(
        &client
            .read(
                "tushare.cn.stock.trade_cal",
                &ReadOptions::new().filter("exchange", "SSE"),
            )
            .map_err(err)?,
    )?;
    let mut calendar: Vec<String> = calendar_rows
        .iter()
        .filter(|r| r.get("is_open").is_some_and(|v| v == "1"))
        .filter_map(|r| r.get("cal_date").cloned())
        .collect();
    calendar.sort();
    calendar.dedup();
    let days: Vec<_> = calendar
        .iter()
        .filter(|d| *d >= &p.start && *d <= &p.end)
        .cloned()
        .collect();
    if days.is_empty() {
        return Err("区间内没有交易日".into());
    }
    let mut task = if resume {
        FileTask::open_for_resume(output)?
    } else {
        FileTask::create(output)?
    };
    let old = if resume {
        Some(
            TaskReader::new(output).progress()?["last_completed_date"]
                .as_str()
                .ok_or("缺少完成日期")?
                .to_string(),
        )
    } else {
        None
    };
    let benchmark = if let Some(symbol) = &settings.benchmark {
        let base = calendar
            .iter()
            .filter(|d| *d < &p.start)
            .last()
            .ok_or("缺少基准起始日前一交易日")?;
        let from = old.as_ref().unwrap_or(base);
        let closes = rows(
            &client
                .read(
                    "tushare.cn.index.index_daily",
                    &ReadOptions::new()
                        .start(from)
                        .end(&p.end)
                        .filter("ts_code", symbol),
                )
                .map_err(err)?,
        )?
        .into_iter()
        .map(|r| {
            Ok((
                r.get("trade_date").ok_or("基准缺少日期")?.clone(),
                r.get("close").ok_or("基准缺少收盘价")?.clone(),
            ))
        })
        .collect::<Result<_>>()?;
        Some(if resume {
            let mut original = crate::engine::report_context::load_context(output, None)?
                .ok_or("缺少报告快照")?
                .benchmark
                .ok_or("缺少基准快照")?;
            original.closes = closes;
            original
                .closes
                .insert(original.base_date.clone(), original.base_close.clone());
            original
        } else {
            Benchmark::build(symbol.clone(), &p.start, &calendar, closes)?
        })
    } else {
        None
    };
    let names = rows(
        &client
            .read("tushare.cn.stock.namechange", &ReadOptions::new())
            .map_err(err)?,
    )?
    .into_iter()
    .map(|r| {
        Ok(NameChange {
            ts_code: r.get("ts_code").ok_or("名称缺少证券代码")?.clone(),
            name: r.get("name").ok_or("缺少名称")?.trim().into(),
            start_date: r.get("start_date").ok_or("名称缺少起始日期")?.clone(),
            end_date: r.get("end_date").cloned().filter(|s| !s.is_empty()),
        })
    })
    .collect::<Result<_>>()?;
    let mut context = ReportContext {
        schema_version: 1,
        start: p.start.clone(),
        end: p.end.clone(),
        benchmark,
        names,
        datasets: vec![
            "tushare.cn.stock.daily".into(),
            "tushare.cn.stock.adj_factor".into(),
            "tushare.cn.stock.stk_limit".into(),
            "tushare.cn.stock.suspend_d".into(),
            "tushare.cn.stock.stock_basic".into(),
            "tushare.cn.stock.trade_cal".into(),
            "tushare.cn.index.index_daily".into(),
            "tushare.cn.stock.namechange".into(),
        ],
    };
    if p.frequency == Frequency::Minute {
        context
            .datasets
            .push("tb_sbkj2077.cn.stock.minute_1m".into());
    }
    if resume {
        task.set_resume_report_context(&context)?;
    } else {
        task.set_report_context(&context)?;
    }
    let provider = SdkDailyMarket::open(&p.start, &p.end, output.join("sdk-cache"))?;
    let identity = CheckpointIdentity {
        strategy_revision: request["executable_sha256"]
            .as_str()
            .ok_or("缺少程序摘要")?
            .into(),
        config_revision: serde_json::to_string(&(
            p.start.clone(),
            p.initial_cash.clone(),
            p.frequency,
            settings,
        ))
        .map_err(err)?,
        data_revision: String::new(),
    };
    let mut fees = [D::ZERO; 4];
    for (i, value) in settings.fees.iter().enumerate() {
        fees[i] = dec(value)?;
    }
    let (mut runner, mut strategy) = if resume {
        DailyRunner::load_checkpoint(
            &output.join("checkpoint.qsr"),
            &identity,
            provider,
            strategy,
        )?
    } else {
        (
            DailyRunner::new(Account::new(initial, fees)?, provider),
            strategy,
        )
    };
    if !resume && p.frequency == Frequency::Minute {
        runner.set_minute_mode()?;
    }
    if resume {
        task.resume(&mut runner, &mut strategy, &days)?;
    } else {
        task.run(&mut runner, &mut strategy, &days)?;
    }
    if TaskReader::new(output).progress()?["status"] == "completed" {
        task.complete_execution(
            &runner,
            &strategy,
            &identity,
            request["execution_id"].as_str().ok_or("缺少执行编号")?,
        )?;
    }
    Ok(())
}
pub fn main<S: RuntimeStrategy>(strategy: S, settings: Settings) {
    let result = (|| {
        let args: Vec<_> = std::env::args().collect();
        if args.len() != 3 {
            return Err("需提供任务请求和输出目录".into());
        }
        let request = serde_json::from_slice(&fs::read(&args[1]).map_err(err)?).map_err(err)?;
        run(&request, &PathBuf::from(&args[2]), strategy, &settings)
    })();
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

/// Declare exactly which candidate instruments and external inputs are needed before execution.
pub trait RuntimeStrategy: CheckpointStrategy {
    /// Called before readiness checks, market loading and checkpoint restoration.
    fn configure(&mut self, params: &Value) -> Result<()> {
        if params.as_object().is_some_and(|p| p.is_empty()) {
            Ok(())
        } else {
            Err("该策略未声明可配置参数".into())
        }
    }
    fn validate_frequency(&self, _frequency: Frequency) -> Result<()> {
        Ok(())
    }
    fn required_symbols(&self, day: &str) -> Result<Vec<String>>;
    fn missing_inputs(&self, _day: &str) -> Result<Vec<String>> {
        Ok(vec![])
    }
}

#[cfg(test)]
mod benchmark_tests {
    use super::*;
    #[test]
    fn explicit_benchmark_overrides_strategy_default_and_missing_keeps_it() {
        let mut p: Parameters = serde_json::from_value(serde_json::json!({
            "start":"2026-01-01", "end":"2026-01-05", "initial_cash":"1000000"
        }))
        .unwrap();
        let defaults = Settings {
            benchmark: Some("399006.SZ".into()),
            ..Settings::default()
        };
        assert_eq!(
            effective_settings(&p, &defaults).unwrap().benchmark,
            defaults.benchmark
        );
        p.benchmark = Some("000905.SH".into());
        assert_eq!(
            effective_settings(&p, &defaults)
                .unwrap()
                .benchmark
                .as_deref(),
            Some("000905.SH")
        );
        for invalid in ["", "000905", "abcdef.SH", "000905.XX"] {
            p.benchmark = Some(invalid.into());
            assert!(effective_settings(&p, &defaults).is_err());
        }
    }
}
