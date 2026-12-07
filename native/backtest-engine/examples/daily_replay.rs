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
    report_context: Option<quantstone_backtest_engine::report_context::ReportContext>,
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
        if request["schema_version"] != 1 || request["parameters"] != serde_json::json!({}) {
            return Err("synthetic worker accepts protocol 1 and empty parameters only".into());
        }
        let mut task = quantstone_backtest_engine::task::FileTask::create(&args[3])?;
        if let Some(context) = &f.report_context {
            task.set_report_context(context)?;
        }
        task.run(&mut runner, &mut Rotation(f.symbols), &days)?;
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
