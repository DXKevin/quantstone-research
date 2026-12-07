//! File-backed native task protocol. A task owns a new directory exclusively.
//! Only committed daily chunks are visible; no Python serialization is involved.
use crate::runner::{DailyRunner, MarketData, Result, RunOutcome, RunProgress, RunStage, Strategy};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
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
    resume_mode: bool,
    context_extension: Option<crate::report_context::ReportContext>,
    context_reference: Option<String>,
    last_completed_date: Option<String>,
    _writer_lock: File,
}
impl FileTask {
    /// Rejects existing directories, preventing accidental overwrite of a run.
    pub fn create(directory: impl Into<PathBuf>) -> Result<Self> {
        let directory = directory.into();
        fs::create_dir(&directory).map_err(|e| e.to_string())?;
        fs::create_dir(directory.join("days")).map_err(|e| e.to_string())?;
        let writer_lock = lock_directory(&directory)?;
        Ok(Self {
            directory,
            started: Instant::now(),
            logs: 0,
            fills: 0,
            warnings: 0,
            completed: 0,
            used: false,
            resume_mode: false,
            context_extension: None,
            context_reference: None,
            last_completed_date: None,
            _writer_lock: writer_lock,
        })
    }
    /// Locks an existing task. Validation is deferred until the restored runner
    /// is supplied to resume; failed validation does not change saved status.
    pub fn open_for_resume(directory: impl Into<PathBuf>) -> Result<Self> {
        let directory = directory.into();
        if !directory.join("days").is_dir() || !directory.join("progress.json").is_file() {
            return Err("不是有效的原生任务目录".into());
        }
        let writer_lock = lock_directory(&directory)?;
        Ok(Self {
            directory,
            started: Instant::now(),
            logs: 0,
            fills: 0,
            warnings: 0,
            completed: 0,
            used: false,
            resume_mode: true,
            context_extension: None,
            context_reference: None,
            last_completed_date: None,
            _writer_lock: writer_lock,
        })
    }
    fn validate_history<M: MarketData>(&mut self, runner: &DailyRunner<M>) -> Result<()> {
        if !runner.at_day_end || runner.curve.is_empty() {
            return Err("续跑需要完整交易日检查点".into());
        }
        let progress = read_json(&self.directory.join("progress.json"))?;
        if progress["schema_version"] != 1
            || progress["progress"]["completed"].as_u64() != Some(runner.curve.len() as u64)
        {
            return Err("任务已提交日期与检查点不一致，拒绝重复或跳过交易日".into());
        }
        let expected_days: BTreeSet<_> = runner
            .curve
            .iter()
            .map(|p| format!("{}.json", p.date))
            .collect();
        let actual_days: BTreeSet<_> = fs::read_dir(self.directory.join("days"))
            .map_err(|e| e.to_string())?
            .map(|e| e.map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.ends_with(".json").then_some(name)
            })
            .collect();
        if expected_days != actual_days {
            return Err("任务日文件缺失或超出检查点范围".into());
        }
        let audit = &runner.exchange.audit;
        let (mut fills, mut logs, mut warnings) = (0, 0, 0);
        let mut order_ids = BTreeSet::new();
        for (index, point) in runner.curve.iter().enumerate() {
            let chunk = read_json(
                &self
                    .directory
                    .join("days")
                    .join(format!("{}.json", point.date)),
            )?;
            if chunk["schema_version"] != 1
                || chunk["date"] != point.date
                || chunk["equity"] != serde_json::to_value(point).map_err(|e| e.to_string())?
                || chunk["position_history"]
                    != serde_json::to_value(audit.sessions.get(index)).map_err(|e| e.to_string())?
            {
                return Err(format!("{} 日持仓或净值与检查点不一致", point.date));
            }
            for value in chunk["orders"].as_array().ok_or("日文件缺少订单")? {
                let id = value["id"].as_u64().ok_or("非法委托编号")?;
                if !order_ids.insert(id)
                    || audit.orders.get(&id).is_none()
                    || *value
                        != serde_json::to_value(&audit.orders[&id]).map_err(|e| e.to_string())?
                {
                    return Err(format!("{} 委托与检查点不一致", point.date));
                }
            }
            verify_slice(&chunk["trades"], &audit.fills, &mut fills, "成交")?;
            verify_slice(&chunk["logs"], &audit.logs, &mut logs, "日志")?;
            verify_slice(&chunk["warnings"], &runner.warnings, &mut warnings, "警告")?;
        }
        if order_ids.len() != audit.orders.len()
            || fills != audit.fills.len()
            || logs != audit.logs.len()
            || warnings != runner.warnings.len()
        {
            return Err("任务历史记录数量与检查点不一致".into());
        }
        self.fills = fills;
        self.logs = logs;
        self.warnings = warnings;
        self.completed = runner.curve.len();
        self.last_completed_date = runner.curve.last().map(|p| p.date.clone());
        Ok(())
    }
    /// Freeze SDK-derived report inputs before execution. Never silently replace
    /// the context of a historical task or a resumed run.
    pub fn set_report_context(
        &mut self,
        context: &crate::report_context::ReportContext,
    ) -> Result<()> {
        if self.used || self.resume_mode || self.directory.join("report-context.json").exists() {
            return Err("报告输入只能在新任务运行前保存一次".into());
        }
        context.validate()?;
        atomic_json(&self.directory.join("report-context.json"), context)
    }
    /// Stage new inputs; publish a separate snapshot only after checkpoint/history validation.
    pub fn set_resume_report_context(
        &mut self,
        context: &crate::report_context::ReportContext,
    ) -> Result<()> {
        if self.used || !self.resume_mode || self.context_extension.is_some() {
            return Err("扩展快照只能在续跑前设置一次".into());
        }
        context.validate()?;
        self.context_extension = Some(context.clone());
        Ok(())
    }
    /// Publish success only after a durable checkpoint; the HTTP supervisor checks this receipt.
    pub fn complete_execution<M, S>(
        &self,
        runner: &DailyRunner<M>,
        strategy: &S,
        identity: &crate::checkpoint::CheckpointIdentity,
        execution_id: &str,
    ) -> Result<()>
    where
        M: crate::checkpoint::CheckpointMarket,
        S: crate::checkpoint::CheckpointStrategy,
    {
        if execution_id.trim().is_empty() || !self.used {
            return Err("完成回执需要有效执行编号与已运行任务".into());
        }
        let progress = TaskReader::new(&self.directory).progress()?;
        if progress["status"] != "completed"
            || runner.curve.len() != self.completed
            || runner.curve.last().map(|p| p.date.as_str()) != self.last_completed_date.as_deref()
        {
            return Err("任务尚未完成或运行器与任务进度不一致".into());
        }
        runner.save_checkpoint(strategy, &self.directory.join("checkpoint.qsr"), identity)?;
        atomic_json(
            &self.directory.join("completion.json"),
            &serde_json::json!({
                "execution_id": execution_id, "report_context_resume_version": 1
            }),
        )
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
                "execution_mode": if self.resume_mode {"resume"} else {"new"},
                "last_completed_date": self.last_completed_date,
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
                account: serde_json::Value,
                #[serde(skip_serializing_if = "Option::is_none")]
                report_context: Option<&'a str>,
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
                account: runner.exchange.account.report_summary(),
                report_context: self.context_reference.as_deref(),
            };
            atomic_json(
                &self.directory.join("days").join(format!("{day}.json")),
                &chunk,
            )?;
            self.logs = audit.logs.len();
            self.fills = audit.fills.len();
            self.warnings = runner.warnings.len();
            self.completed = p.completed;
            self.last_completed_date = Some(day.into());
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
    /// Use a fresh runner and strategy. Existing tasks require resume().
    pub fn run<M: MarketData, S: Strategy>(
        &mut self,
        runner: &mut DailyRunner<M>,
        strategy: &mut S,
        days: &[String],
    ) -> Result<RunOutcome> {
        if self.used || self.resume_mode || !runner.curve.is_empty() {
            return Err("新任务只能使用新的运行器；既有任务应使用续跑入口".into());
        }
        self.used = true;
        self.started = Instant::now();
        let result = runner.run_controlled(strategy, days, |r, p| self.observe(r, p));
        self.finish_attempt(runner, days, result)
    }
    pub fn resume<M: MarketData, S: Strategy>(
        &mut self,
        runner: &mut DailyRunner<M>,
        strategy: &mut S,
        days: &[String],
    ) -> Result<RunOutcome> {
        if self.used || !self.resume_mode {
            return Err("请重新打开既有任务目录以续跑".into());
        }
        self.started = Instant::now();
        self.validate_history(runner)?;
        if days.len() > runner.curve.len() {
            let last = runner.curve.last().ok_or("缺少续跑历史")?;
            let raw = read_json(
                &self
                    .directory
                    .join("days")
                    .join(format!("{}.json", last.date)),
            )?;
            let previous = crate::report_context::load_context(
                &self.directory,
                raw["report_context"].as_str(),
            )?;
            if let Some(previous) = previous {
                let context = self
                    .context_extension
                    .as_ref()
                    .ok_or("续跑必须提供新增日期的报告输入快照")?;
                let dates = &days[runner.curve.len()..];
                context.validate_extension(&previous, dates)?;
                // Prefix validation must precede writing even an unreferenced snapshot.
                if runner.curve.iter().zip(days).any(|(p, d)| &p.date != d) {
                    return Err("续跑日历历史前缀不一致".into());
                }
                let reference = format!("report-contexts/{}.json", dates[0]);
                std::fs::create_dir_all(self.directory.join("report-contexts"))
                    .map_err(|e| e.to_string())?;
                let path = self.directory.join(&reference);
                let value = serde_json::to_value(context).map_err(|e| e.to_string())?;
                if path.exists() {
                    if read_json(&path)? != value {
                        return Err("已存在不同的续跑报告快照".into());
                    }
                } else {
                    atomic_json(&path, context)?;
                }
                self.context_reference = Some(reference);
            } else if self.context_extension.is_some() {
                return Err("不能给无快照历史追加新的基准定义".into());
            }
        }
        self.used = true;
        let result = runner.resume_controlled(strategy, days, |r, p| self.observe(r, p));
        self.finish_attempt(runner, days, result)
    }
    fn finish_attempt<M: MarketData>(
        &self,
        runner: &DailyRunner<M>,
        days: &[String],
        result: Result<RunOutcome>,
    ) -> Result<RunOutcome> {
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

fn lock_directory(directory: &Path) -> Result<File> {
    // Keep the inode after releasing the OS lock, so another writer cannot lock
    // a different file at the same path. Process death releases the lock.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join(".writer.lock"))
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|e| format!("任务目录正在被其他运行器使用: {e}"))?;
    Ok(file)
}
fn read_json(path: &Path) -> Result<serde_json::Value> {
    serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}
fn verify_slice<T: Serialize>(
    value: &serde_json::Value,
    rows: &[T],
    offset: &mut usize,
    name: &str,
) -> Result<()> {
    let count = value.as_array().ok_or(format!("日文件缺少{name}"))?.len();
    let end = offset.checked_add(count).ok_or("历史计数溢出")?;
    if end > rows.len()
        || *value != serde_json::to_value(&rows[*offset..end]).map_err(|e| e.to_string())?
    {
        return Err(format!("{name}与检查点不一致"));
    }
    *offset = end;
    Ok(())
}

/// Read-only query adapter for future API handlers. Reads one committed day's
/// chunk, never the entire audit, and never acquires the writer lock.
#[derive(Clone, Copy)]
pub enum TaskSection {
    Orders,
    Trades,
    Logs,
    Warnings,
    Positions,
}
#[derive(Serialize)]
pub struct TaskPage {
    pub date: String,
    pub offset: usize,
    pub total: usize,
    pub items: Vec<serde_json::Value>,
}
pub struct TaskReader {
    directory: PathBuf,
}
impl TaskReader {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }
    pub fn progress(&self) -> Result<serde_json::Value> {
        let value = read_json(&self.directory.join("progress.json"))?;
        if value["schema_version"] != 1 {
            return Err("不支持的任务状态版本".into());
        }
        Ok(value)
    }
    pub fn page(
        &self,
        day: &str,
        section: TaskSection,
        offset: usize,
        limit: usize,
    ) -> Result<TaskPage> {
        let parsed =
            chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").map_err(|e| e.to_string())?;
        if parsed.to_string() != day || limit == 0 {
            return Err("日期须为YYYY-MM-DD，分页数量须大于零".into());
        }
        let progress = self.progress()?;
        let committed = progress["last_completed_date"]
            .as_str()
            .ok_or("尚无已提交交易日")?;
        if day > committed {
            return Err("该交易日尚未提交".into());
        }
        let chunk = read_json(&self.directory.join("days").join(format!("{day}.json")))?;
        if chunk["schema_version"] != 1 || chunk["date"] != day {
            return Err("非法日文件".into());
        }
        let values = match section {
            TaskSection::Orders => &chunk["orders"],
            TaskSection::Trades => &chunk["trades"],
            TaskSection::Logs => &chunk["logs"],
            TaskSection::Warnings => &chunk["warnings"],
            TaskSection::Positions => &chunk["position_history"]["positions"],
        }
        .as_array()
        .ok_or("日文件缺少查询记录")?;
        let start = offset.min(values.len());
        let end = start.saturating_add(limit).min(values.len());
        Ok(TaskPage {
            date: day.into(),
            offset,
            total: values.len(),
            items: values[start..end].to_vec(),
        })
    }
}
