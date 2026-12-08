//! Synthetic integration fixture, not a production task/strategy format.
//! Run: cargo run --example daily_replay -- fixture.json output.json
use quantstone_backtest_engine::{account::Account, models::*, runner::*};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Deserialize)]
struct Fixture {
    rows: Vec<(String, DailyBar)>,
    symbols: Vec<String>,
    #[serde(default)]
    missing_days: BTreeSet<String>,
    #[serde(default)]
    report_context: Option<quantstone_backtest_engine::report_context::ReportContext>,
    #[serde(default)]
    resume_report_context: Option<quantstone_backtest_engine::report_context::ReportContext>,
}
struct Market(BTreeMap<(String, String), DailyBar>);
impl MarketData for Market {
    fn prepare(&mut self, _: &str) -> Result<()> {
        Ok(())
    }
    fn bar(&self, s: &str, d: &str) -> Result<Option<DailyBar>> {
        Ok(self.0.get(&(s.into(), d.into())).cloned())
    }
    fn history(&self, s: &str, d: &str, include: bool, count: usize) -> Result<Vec<DailyBar>> {
        let mut rows: Vec<_> = self
            .0
            .iter()
            .filter(|((symbol, day), _)| symbol == s && (day.as_str() < d || (include && day == d)))
            .map(|(_, b)| b.clone())
            .collect();
        rows.drain(..rows.len().saturating_sub(count));
        Ok(rows)
    }
    fn validate(&mut self, s: &str, d: &str) -> Result<Status> {
        if self.0.contains_key(&(s.into(), d.into())) {
            Ok(Status::Trading)
        } else {
            Err(format!("missing {s} {d}"))
        }
    }
}
struct Rotation(Vec<String>);
impl Strategy for Rotation {
    fn handle_bar(&mut self, c: &mut Context) -> Result<()> {
        for p in c.portfolio().positions {
            if p.available() > D::ZERO {
                c.sell_all(&p.symbol, "vwap")?;
            }
        }
        for s in &self.0 {
            c.order_value(s, D::from(10000))?;
        }
        Ok(())
    }
}
impl quantstone_backtest_engine::checkpoint::CheckpointStrategy for Rotation {
    type State = Vec<String>;
    fn checkpoint_state(&self) -> Result<Self::State> {
        Ok(self.0.clone())
    }
    fn restore_state(&mut self, state: Self::State) -> Result<()> {
        self.0 = state;
        Ok(())
    }
}
impl quantstone_backtest_engine::checkpoint::CheckpointMarket for Market {
    type State = ();
    fn checkpoint_state(&self) -> Result<()> {
        Ok(())
    }
    fn restore_state(&mut self, _: (), _: &str) -> Result<()> {
        Ok(())
    }
}
fn run() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() != 3 && args.len() != 4 {
        return Err("expected fixture + output, or fixture + task request + task directory".into());
    }
    let f: Fixture = serde_json::from_slice(&std::fs::read(&args[1]).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let days: Vec<_> = f
        .rows
        .iter()
        .map(|(_, b)| b.day.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let market = Market(
        f.rows
            .into_iter()
            .map(|(s, b)| ((s, b.day.clone()), b))
            .collect(),
    );
    let account = Account::new(
        D::from(1000000),
        [dec("0.0003")?, dec("5")?, dec("0.0005")?, dec("0.00001")?],
    )?;
    let mut runner = DailyRunner::new(account, market);
    if args.len() == 4 {
        // Synthetic API integration worker; fixture path comes from server-side
        // registration, never from a request. No production strategy is embedded.
        let request: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&args[2]).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        if request["schema_version"] != 1
            || !request["parameters"].is_object()
            || request["parameters"]
                .as_object()
                .unwrap()
                .keys()
                .any(|k| k != "end" && k != "start")
        {
            return Err("synthetic worker accepts protocol 1 and optional start/end only".into());
        }
        if request["mode"] == "latest" {
            let through = request["through"]
                .as_str()
                .ok_or("missing latest through")?;
            let day = days
                .iter()
                .filter(|d| d.as_str() <= through)
                .max()
                .ok_or("no closed day")?;
            std::fs::write(std::path::Path::new(&args[3]).join("latest.json"),serde_json::json!({"schema_version":1,"execution_id":request["execution_id"],"date":day}).to_string()).map_err(|e|e.to_string())?;
            return Ok(());
        }
        if request["mode"] == "probe" {
            let after = request["after"].as_str().ok_or("missing probe start")?;
            let through = request["through"].as_str().ok_or("missing probe end")?;
            let report = serde_json::json!({"schema_version":1,"execution_id":request["execution_id"],"after":after,"through":through,
                "calendar_complete":days.last().is_some_and(|d|d.as_str()>=through),"missing":[],
                "days":days.iter().filter(|d|d.as_str()>after && d.as_str()<=through).map(|d|serde_json::json!({"date":d,"missing":if f.missing_days.contains(d){vec!["synthetic input"]}else{vec![]}})).collect::<Vec<_>>()});
            std::fs::write(
                std::path::Path::new(&args[3]).join("readiness.json"),
                report.to_string(),
            )
            .map_err(|e| e.to_string())?;
            return Ok(());
        }
        let days: Vec<_> = days
            .into_iter()
            .filter(|d| {
                request["parameters"]["start"]
                    .as_str()
                    .is_none_or(|start| d.as_str() >= start)
            })
            .filter(|d| {
                request["parameters"]["end"]
                    .as_str()
                    .is_none_or(|end| d.as_str() <= end)
            })
            .collect();
        let directory = std::path::Path::new(&args[3]);
        let identity = quantstone_backtest_engine::checkpoint::CheckpointIdentity {
            strategy_revision: request["executable_sha256"]
                .as_str()
                .unwrap_or("synthetic")
                .into(),
            config_revision: "synthetic-fixed-settings-v1".into(),
            data_revision: String::new(),
        };
        let mut strategy = Rotation(f.symbols);
        let mut task = if request["mode"] == "resume" {
            let restored = DailyRunner::load_checkpoint(
                &directory.join("checkpoint.qsr"),
                &identity,
                runner.market,
                strategy,
            )?;
            runner = restored.0;
            strategy = restored.1;
            quantstone_backtest_engine::task::FileTask::open_for_resume(directory)?
        } else {
            let mut task = quantstone_backtest_engine::task::FileTask::create(directory)?;
            if let Some(context) = &f.report_context {
                task.set_report_context(context)?;
            }
            task
        };
        if request["mode"] == "resume" {
            if let Some(context) = f
                .resume_report_context
                .as_ref()
                .or(f.report_context.as_ref())
            {
                task.set_resume_report_context(context)?;
            }
            task.resume(&mut runner, &mut strategy, &days)?;
        } else {
            task.run(&mut runner, &mut strategy, &days)?;
        }
        let progress = quantstone_backtest_engine::task::TaskReader::new(directory).progress()?;
        if progress["status"] == "completed" {
            task.complete_execution(
                &runner,
                &strategy,
                &identity,
                request["execution_id"]
                    .as_str()
                    .ok_or("missing execution id")?,
            )?;
        }
        return Ok(());
    }
    runner.run(&mut Rotation(f.symbols), &days, |_, _| {})?;
    let mut report: serde_json::Value =
        serde_json::from_slice(&runner.exchange.audit.report_bytes()?)
            .map_err(|e| e.to_string())?;
    report["equity_curve"] = serde_json::to_value(&runner.curve).map_err(|e| e.to_string())?;
    std::fs::write(
        &args[2],
        serde_json::to_vec(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
