//! File-backed native task protocol. A task owns a new directory exclusively.
//! Only committed daily chunks are visible; no Python serialization is involved.
use crate::runner::{DailyRunner, MarketData, Result, RunOutcome, RunProgress, RunStage, Strategy};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let temporary = path.with_extension("pending");
    let mut out = BufWriter::new(File::create(&temporary).map_err(|e| e.to_string())?);
    serde_json::to_writer(&mut out, value).map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    out.get_ref().sync_all().map_err(|e| e.to_string())?;
    fs::rename(temporary, path).map_err(|e| e.to_string())
}

pub struct FileTask {
    directory: PathBuf,
    started: Instant,
    logs: usize,
    fills: usize,
    warnings: usize,
    completed: usize,
    used: bool,
}
impl FileTask {
    /// Rejects existing directories, preventing accidental overwrite of a run.
    pub fn create(directory: impl Into<PathBuf>) -> Result<Self> {
        let directory = directory.into();
        fs::create_dir(&directory).map_err(|e| e.to_string())?;
        fs::create_dir(directory.join("days")).map_err(|e| e.to_string())?;
        Ok(Self {
            directory,
            started: Instant::now(),
            logs: 0,
            fills: 0,
            warnings: 0,
            completed: 0,
            used: false,
        })
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    fn status(&self, progress: &RunProgress, error: Option<&str>) -> Result<()> {
        atomic_json(
            &self.directory.join("progress.json"),
            &serde_json::json!({
                "schema_version": 1,
                "status": if error.is_some() { "failed" } else { match progress.stage {
                    RunStage::Completed => "completed", RunStage::Cancelled => "cancelled", _ => "running",
                }},
                "progress": progress,
                "elapsed_seconds": self.started.elapsed().as_secs_f64(),
                "error": error,
            }),
        )
    }
    fn observe<M: MarketData>(&mut self, runner: &DailyRunner<M>, p: RunProgress) -> Result<bool> {
        if p.stage == RunStage::DayComplete {
            let day = p.date.as_deref().ok_or("每日进度缺少日期")?;
            let audit = &runner.exchange.audit;
            // Track only orders changed today, avoiding a scan of all history.
            let orders = runner
                .changed_orders
                .iter()
                .filter_map(|id| audit.orders.get(id))
                .collect();
            #[derive(Serialize)]
            struct Chunk<'a> {
                schema_version: u8,
                date: &'a str,
                orders: Vec<&'a crate::models::Order>,
                trades: &'a [crate::models::Fill],
                logs: &'a [crate::audit::LogRecord],
                warnings: &'a [crate::audit::LogRecord],
                position_history: Option<&'a crate::valuation::SessionSnapshot>,
                equity: Option<&'a crate::runner::EquityPoint>,
            }
            let chunk = Chunk {
                schema_version: 1,
                date: day,
                orders,
                trades: &audit.fills[self.fills..],
                logs: &audit.logs[self.logs..],
                warnings: &runner.warnings[self.warnings..],
                position_history: audit.sessions.last(),
                equity: runner.curve.last(),
            };
            atomic_json(
                &self.directory.join("days").join(format!("{day}.json")),
                &chunk,
            )?;
            self.logs = audit.logs.len();
            self.fills = audit.fills.len();
            self.warnings = runner.warnings.len();
            self.completed = p.completed;
        }
        if p.stage == RunStage::Finalizing {
            self.status(&p, None)?;
            // Daily chunks already contain the authoritative history. Publish a
            // compact manifest rather than serializing the whole audit again.
            atomic_json(
                &self.directory.join("result.json"),
                &serde_json::json!({
                    "schema_version": 1,
                    "format": "daily_chunks",
                    "days": runner.curve.iter().map(|p| format!("days/{}.json", p.date)).collect::<Vec<_>>(),
                    "counts": { "orders": runner.exchange.audit.orders.len(),
                        "trades": runner.exchange.audit.fills.len(), "logs": runner.exchange.audit.logs.len(),
                        "warnings": runner.warnings.len(), "sessions": runner.curve.len() },
                    "equity_curve": runner.curve,
                }),
            )?;
        }
        self.status(&p, None)?;
        Ok(self.directory.join("cancel.request").exists())
    }
    /// Use a fresh runner and strategy. Resume is deliberately not inferred from
    /// daily report chunks: those omit strategy state and are not checkpoints.
    pub fn run<M: MarketData, S: Strategy>(
        &mut self,
        runner: &mut DailyRunner<M>,
        strategy: &mut S,
        days: &[String],
    ) -> Result<RunOutcome> {
        if self.used {
            return Err("任务不可重复运行，请创建新的任务目录".into());
        }
        self.used = true;
        self.started = Instant::now();
        let result = runner.run_controlled(strategy, days, |r, p| self.observe(r, p));
        if let Err(error) = &result {
            self.status(
                &RunProgress {
                    stage: RunStage::Failed,
                    completed: self.completed,
                    total: days.len(),
                    date: runner.curve.last().map(|v| v.date.clone()),
                },
                Some(error),
            )
            .map_err(|e| format!("{error}; 写入失败状态失败: {e}"))?;
        }
        result
    }
}
