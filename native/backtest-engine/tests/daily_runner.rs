//! Native strategy -> runner -> matching -> valuation, with no Python adapter.
use quantstone_backtest_engine::{account::Account, models::*, runner::*};
use std::collections::BTreeMap;
fn d(s: &str) -> D {
    dec(s).unwrap()
}
struct Market {
    rows: BTreeMap<String, DailyBar>,
    delist: Option<String>,
}
impl MarketData for Market {
    fn prepare(&mut self, _: &str) -> Result<()> {
        Ok(())
    }
    fn bar(&self, _: &str, day: &str) -> Result<Option<DailyBar>> {
        Ok(self.rows.get(day).cloned())
    }
    fn history(&self, _: &str, day: &str, include: bool, count: usize) -> Result<Vec<DailyBar>> {
        let mut v: Vec<_> = self
            .rows
            .values()
            .filter(|b| b.day.as_str() < day || (include && b.day == day))
            .cloned()
            .collect();
        v.drain(..v.len().saturating_sub(count));
        Ok(v)
    }
    fn validate(&mut self, _: &str, day: &str) -> Result<Status> {
        if self.delist.as_ref().is_some_and(|x| day >= x.as_str()) {
            Ok(Status::Delisted)
        } else if self.rows.contains_key(day) {
            Ok(Status::Trading)
        } else {
            Ok(Status::Suspended)
        }
    }
}
fn market() -> Market {
    let rows = ["2026-01-05", "2026-01-06", "2026-01-07"]
        .into_iter()
        .enumerate()
        .map(|(i, day)| {
            (
                day.into(),
                DailyBar {
                    day: day.into(),
                    open: D::from(10 + i as u32),
                    close: D::from(11 + i as u32),
                    volume: d("10000"),
                    upper: d("20"),
                    lower: d("1"),
                    ratio: D::ONE,
                    vwap: Some(d("11.5")),
                },
            )
        })
        .collect();
    Market { rows, delist: None }
}
fn runner(m: Market) -> DailyRunner<Market> {
    DailyRunner::new(Account::new(d("10000"), [D::ZERO; 4]).unwrap(), m)
}
struct Rotation;
impl Strategy for Rotation {
    fn init(&mut self, c: &mut Context) -> Result<()> {
        assert!(c.order_value("TEST", d("1000")).is_err());
        Ok(())
    }
    fn before_open(&mut self, c: &mut Context) -> Result<()> {
        assert!(c
            .history("TEST", 100)?
            .iter()
            .all(|b| b.day.as_str() < c.day()));
        assert!(c.order_value("TEST", d("1000")).is_err());
        Ok(())
    }
    fn handle_bar(&mut self, c: &mut Context) -> Result<()> {
        assert!(c
            .history("TEST", 100)?
            .iter()
            .all(|b| b.day.as_str() < c.day()));
        for p in c.portfolio().positions {
            if p.available() > D::ZERO {
                c.sell_all(&p.symbol, "vwap")?;
            }
        }
        let cash = c.available_cash();
        c.order_value("TEST", d("1000"))?;
        assert_eq!(c.available_cash(), cash - d("1000")); // No future VWAP proceeds.
        Ok(())
    }
    fn after_trading(&mut self, c: &mut Context) -> Result<()> {
        assert_eq!(c.history("TEST", 1)?[0].day, c.day());
        assert!(c.order_value("TEST", d("1000")).is_err());
        Ok(())
    }
}
#[test]
fn phases_history_cash_t1_and_daily_audit() {
    let mut r = runner(market());
    let days = vec![
        "2026-01-05".into(),
        "2026-01-06".into(),
        "2026-01-07".into(),
    ];
    let mut progress = vec![];
    r.run(&mut Rotation, &days, |n, t| progress.push((n, t)))
        .unwrap();
    assert_eq!(progress, vec![(1, 3), (2, 3), (3, 3)]);
    assert_eq!(r.exchange.audit.fills.len(), 2); // Second/third buy budget cannot afford 100 shares.
    assert_eq!(
        r.exchange.audit.fills[1].timestamp,
        stamp("2026-01-06", 15, 0).unwrap()
    );
    assert_eq!(
        r.exchange.audit.sessions[0].positions[0].available(),
        D::ZERO
    );
    assert_eq!(r.exchange.audit.sessions[0].equity, d("10100"));
    assert_eq!(r.exchange.audit.sessions[1].cash, d("10150"));
    assert!(r.exchange.audit.sessions[1].positions.is_empty());
    assert!(r.exchange.events.is_empty());
}
struct BuyOnce;
impl Strategy for BuyOnce {
    fn handle_bar(&mut self, c: &mut Context) -> Result<()> {
        if c.day() == "2026-01-05" {
            c.order_value("TEST", d("1000"))?;
        }
        Ok(())
    }
}
#[test]
fn reinvest_suspension_and_delisting_do_not_invent_sale_cash() {
    let mut m = market();
    m.rows.get_mut("2026-01-06").unwrap().ratio = d("1.013333");
    m.rows.remove("2026-01-07");
    m.delist = Some("2026-01-08".into());
    let mut r = runner(m);
    r.run(
        &mut BuyOnce,
        &[
            "2026-01-05".into(),
            "2026-01-06".into(),
            "2026-01-07".into(),
            "2026-01-08".into(),
        ],
        |_, _| {},
    )
    .unwrap();
    let s = &r.exchange.audit.sessions;
    assert_eq!(s[1].positions[0].quantity, d("101.333300"));
    assert_eq!(s[1].equity, s[2].equity);
    assert!(s[3].positions.is_empty());
    assert_eq!(s[3].cash, d("9000"));
    assert_eq!(r.exchange.audit.fills.len(), 1);
    assert_eq!(r.exchange.account.writeoffs.len(), 1);
    assert_eq!(r.warnings.len(), 2);
}
#[test]
fn invalid_calendar_stops_before_strategy() {
    let mut r = runner(market());
    assert!(r.run(&mut BuyOnce, &[], |_, _| {}).is_err());
    assert!(r
        .run(
            &mut BuyOnce,
            &["2026-01-05".into(), "2026-01-05".into()],
            |_, _| {}
        )
        .is_err());
    assert!(r.exchange.audit.orders.is_empty());
}

#[test]
fn successful_runner_cannot_repeat_and_duplicate_the_account() {
    let mut r = runner(market());
    let days = vec!["2026-01-05".into()];
    r.run(&mut BuyOnce, &days, |_, _| {}).unwrap();
    let count = r.exchange.audit.orders.len();
    assert!(r.run(&mut BuyOnce, &days, |_, _| {}).is_err());
    assert_eq!(r.exchange.audit.orders.len(), count);
}

#[test]
fn malformed_quote_shape_returns_error_instead_of_panicking() {
    assert!(DailyBar::from_output(("2026-01-05".into(), vec![])).is_err());
}

fn task_dir(label: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "qs-task-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}
#[test]
fn file_task_commits_daily_results_and_final_status() {
    use quantstone_backtest_engine::task::FileTask;
    let path = task_dir("complete");
    let mut task = FileTask::create(&path).unwrap();
    assert!(FileTask::create(&path).is_err());
    let mut r = runner(market());
    let days = vec!["2026-01-05".into(), "2026-01-06".into()];
    assert_eq!(
        task.run(&mut r, &mut Rotation, &days).unwrap(),
        RunOutcome::Completed
    );
    assert!(task.run(&mut r, &mut Rotation, &days).is_err());
    let read = |p| serde_json::from_slice::<serde_json::Value>(&std::fs::read(p).unwrap()).unwrap();
    let status = read(path.join("progress.json"));
    assert_eq!(status["status"], "completed");
    assert_eq!(status["progress"]["completed"], 2);
    let result = read(path.join("result.json"));
    assert_eq!(
        result["counts"]["trades"].as_u64().unwrap(),
        r.exchange.audit.fills.len() as u64
    );
    let mut count = 0;
    for day in days {
        let chunk = read(path.join("days").join(format!("{day}.json")));
        count += chunk["trades"].as_array().unwrap().len();
        assert!(chunk["orders"].as_array().unwrap().len() > 0);
        assert_eq!(chunk["equity"]["date"], day);
    }
    assert_eq!(count, r.exchange.audit.fills.len());
    std::fs::remove_dir_all(path).unwrap();
}
#[test]
fn task_pre_cancel_does_not_initialize_or_create_results() {
    use quantstone_backtest_engine::task::FileTask;
    let path = task_dir("cancel");
    let mut task = FileTask::create(&path).unwrap();
    std::fs::write(path.join("cancel.request"), b"").unwrap();
    let mut r = runner(market());
    assert_eq!(
        task.run(&mut r, &mut Rotation, &["2026-01-05".into()])
            .unwrap(),
        RunOutcome::Cancelled
    );
    assert!(r.curve.is_empty());
    assert!(!path.join("result.json").exists());
    let status: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("progress.json")).unwrap()).unwrap();
    assert_eq!(status["status"], "cancelled");
    std::fs::remove_dir_all(path).unwrap();
}
#[test]
fn cancellation_after_one_day_preserves_complete_session() {
    let mut r = runner(market());
    let mut stages = vec![];
    let outcome = r
        .run_controlled(
            &mut Rotation,
            &["2026-01-05".into(), "2026-01-06".into()],
            |_, p| {
                stages.push(p.stage);
                Ok(p.completed == 1)
            },
        )
        .unwrap();
    assert_eq!(outcome, RunOutcome::Cancelled);
    assert_eq!(r.curve.len(), 1);
    assert_eq!(r.exchange.audit.sessions.len(), 1);
    assert!(r.exchange.active.is_empty());
    assert_eq!(stages.last(), Some(&RunStage::Cancelled));
    assert!(!stages.contains(&RunStage::Completed));
}
#[test]
fn strategy_error_is_persisted_as_failure() {
    use quantstone_backtest_engine::task::FileTask;
    struct Broken;
    impl Strategy for Broken {
        fn handle_bar(&mut self, _: &mut Context) -> Result<()> {
            Err("策略失败".into())
        }
    }
    let path = task_dir("failure");
    let mut task = FileTask::create(&path).unwrap();
    let mut r = runner(market());
    assert!(task
        .run(&mut r, &mut Broken, &["2026-01-05".into()])
        .is_err());
    let status: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("progress.json")).unwrap()).unwrap();
    assert_eq!(status["status"], "failed");
    assert_eq!(status["error"], "策略失败");
    assert!(!path.join("result.json").exists());
    assert_eq!(std::fs::read_dir(path.join("days")).unwrap().count(), 0);
    std::fs::remove_dir_all(path).unwrap();
}

use quantstone_backtest_engine::checkpoint::{
    CheckpointIdentity, CheckpointMarket, CheckpointStrategy,
};
impl CheckpointMarket for Market {
    type State = (BTreeMap<String, DailyBar>, Option<String>);
    fn checkpoint_state(&self) -> Result<Self::State> {
        Ok((self.rows.clone(), self.delist.clone()))
    }
    fn restore_state(&mut self, state: Self::State, _: &str) -> Result<()> {
        self.rows = state.0;
        self.delist = state.1;
        Ok(())
    }
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Stateful {
    initialized: usize,
    count: usize,
    budget: D,
    plan: Vec<String>,
}
impl Strategy for Stateful {
    fn init(&mut self, c: &mut Context) -> Result<()> {
        self.initialized += 1;
        self.budget = d("2000");
        self.plan = vec!["TEST".into()];
        c.log("初始化只应调用一次");
        Ok(())
    }
    fn handle_bar(&mut self, c: &mut Context) -> Result<()> {
        for p in c.portfolio().positions {
            if p.available() > D::ZERO {
                c.sell_all(&p.symbol, "vwap")?;
            }
        }
        for s in &self.plan {
            c.order_value(s, self.budget)?;
        }
        c.log(format!("第{}次交易，预算{}", self.count, self.budget));
        Ok(())
    }
    fn after_trading(&mut self, _: &mut Context) -> Result<()> {
        self.count += 1;
        self.budget += d("17.13");
        Ok(())
    }
}
impl CheckpointStrategy for Stateful {
    type State = Self;
    fn checkpoint_state(&self) -> Result<Self> {
        Ok(self.clone())
    }
    fn restore_state(&mut self, state: Self) -> Result<()> {
        *self = state;
        Ok(())
    }
}
fn identity() -> CheckpointIdentity {
    CheckpointIdentity {
        strategy_revision: "test-strategy-v1".into(),
        config_revision: "test-config-v1".into(),
        data_revision: "fixture-v1".into(),
    }
}
fn empty_market() -> Market {
    Market {
        rows: BTreeMap::new(),
        delist: None,
    }
}
#[test]
fn checkpoint_resume_matches_full_run_including_strategy_history_and_ids() {
    let days: Vec<String> = ["2026-01-05", "2026-01-06", "2026-01-07"]
        .map(str::to_owned)
        .into();
    let mut market_data = market();
    market_data.rows.get_mut("2026-01-06").unwrap().ratio = d("1.013333");
    let snapshot = market_data.checkpoint_state().unwrap();
    let mut full = runner(market_data);
    let mut strategy = Stateful::default();
    full.run(&mut strategy, &days, |_, _| {}).unwrap();
    let mut m = empty_market();
    m.restore_state(snapshot, "").unwrap();
    let mut split = runner(m);
    let mut partial = Stateful::default();
    assert_eq!(
        split
            .run_controlled(&mut partial, &days, |_, p| Ok(p.completed == 1))
            .unwrap(),
        RunOutcome::Cancelled
    );
    let path = task_dir("checkpoint");
    split.save_checkpoint(&partial, &path, &identity()).unwrap();
    drop(split);
    drop(partial);
    let (mut resumed, mut restored) =
        DailyRunner::load_checkpoint(&path, &identity(), empty_market(), Stateful::default())
            .unwrap();
    let mut progress = vec![];
    resumed
        .resume_controlled(&mut restored, &days, |_, p| {
            progress.push(p.completed);
            Ok(false)
        })
        .unwrap();
    assert_eq!(progress[0], 1);
    assert_eq!(
        resumed.exchange.audit.report_bytes().unwrap(),
        full.exchange.audit.report_bytes().unwrap()
    );
    assert_eq!(
        serde_json::to_value(&resumed.exchange.account).unwrap(),
        serde_json::to_value(&full.exchange.account).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&resumed.curve).unwrap(),
        serde_json::to_value(&full.curve).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&restored).unwrap(),
        serde_json::to_value(&strategy).unwrap()
    );
    assert_eq!(restored.initialized, 1);
    let count = resumed.exchange.audit.fills.len();
    resumed
        .resume_controlled(&mut restored, &days, |_, _| Ok(false))
        .unwrap();
    assert_eq!(resumed.exchange.audit.fills.len(), count);
    assert_eq!(restored.count, 3);
    assert!(resumed
        .resume_controlled(&mut restored, &days[1..], |_, _| Ok(false))
        .is_err());
    std::fs::remove_file(path).unwrap();
}
#[test]
fn checkpoint_rejects_mismatch_corruption_and_incomplete_day() {
    let path = task_dir("invalid-checkpoint");
    let mut r = runner(market());
    let mut s = Stateful::default();
    assert!(r.save_checkpoint(&s, &path, &identity()).is_err());
    r.run(&mut s, &["2026-01-05".into()], |_, _| {}).unwrap();
    r.save_checkpoint(&s, &path, &identity()).unwrap();
    let original = std::fs::read(&path).unwrap();
    for field in 0..2 {
        let mut mismatch = identity();
        match field {
            0 => mismatch.strategy_revision.push('x'),
            _ => mismatch.config_revision.push('x'),
        }
        assert!(DailyRunner::load_checkpoint(
            &path,
            &mismatch,
            empty_market(),
            Stateful::default()
        )
        .is_err());
    }
    // Both revised data metadata and workers no longer supplying it must resume
    // old checkpoints without changing already committed account/history state.
    for revision in ["revised-and-appended-source", ""] {
        let mut current = identity();
        current.data_revision = revision.into();
        let (restored, _) =
            DailyRunner::load_checkpoint(&path, &current, empty_market(), Stateful::default())
                .unwrap();
        assert_eq!(
            serde_json::to_value(&restored.curve).unwrap(),
            serde_json::to_value(&r.curve).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&restored.exchange.account).unwrap(),
            serde_json::to_value(&r.exchange.account).unwrap()
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
    for end in [4, original.len() / 2, original.len() - 1] {
        std::fs::write(&path, &original[..end]).unwrap();
        assert!(DailyRunner::load_checkpoint(
            &path,
            &identity(),
            empty_market(),
            Stateful::default()
        )
        .is_err());
    }
    let mut corrupt = original.clone();
    let middle = corrupt.len() / 2;
    corrupt[middle] ^= 1;
    std::fs::write(&path, corrupt).unwrap();
    assert!(
        DailyRunner::load_checkpoint(&path, &identity(), empty_market(), Stateful::default())
            .is_err()
    );
    std::fs::write(&path, &original).unwrap();
    // A failed day must not overwrite the prior good checkpoint.
    r.market.rows.get_mut("2026-01-06").unwrap().open = d("0");
    struct Broken;
    impl Strategy for Broken {
        fn handle_bar(&mut self, _: &mut Context) -> Result<()> {
            Err("failure".into())
        }
    }
    assert!(r
        .resume_controlled(
            &mut Broken,
            &["2026-01-05".into(), "2026-01-06".into()],
            |_, _| Ok(false)
        )
        .is_err());
    assert!(r.save_checkpoint(&s, &path, &identity()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(r
        .resume_controlled(
            &mut s,
            &["2026-01-05".into(), "2026-01-06".into()],
            |_, _| Ok(false)
        )
        .is_err());
    std::fs::remove_file(path).unwrap();
}

impl CheckpointStrategy for BuyOnce {
    type State = ();
    fn checkpoint_state(&self) -> Result<()> {
        Ok(())
    }
    fn restore_state(&mut self, _: ()) -> Result<()> {
        Ok(())
    }
}
#[test]
fn checkpoint_continues_suspended_fractional_holding_then_delisting() {
    let mut m = market();
    m.rows.get_mut("2026-01-06").unwrap().ratio = d("1.013333");
    m.rows.remove("2026-01-07");
    m.delist = Some("2026-01-08".into());
    let state = m.checkpoint_state().unwrap();
    let days: Vec<String> = ["2026-01-05", "2026-01-06", "2026-01-07", "2026-01-08"]
        .map(str::to_owned)
        .into();
    let mut full = runner(m);
    full.run(&mut BuyOnce, &days, |_, _| {}).unwrap();
    let mut m = empty_market();
    m.restore_state(state, "").unwrap();
    let mut split = runner(m);
    split.run(&mut BuyOnce, &days[..2], |_, _| {}).unwrap();
    let path = task_dir("suspended");
    split.save_checkpoint(&BuyOnce, &path, &identity()).unwrap();
    let moved = path.with_extension("moved");
    std::fs::rename(path, &moved).unwrap();
    let (mut resumed, mut strategy) =
        DailyRunner::load_checkpoint(&moved, &identity(), empty_market(), BuyOnce).unwrap();
    resumed
        .resume_controlled(&mut strategy, &days, |_, _| Ok(false))
        .unwrap();
    assert_eq!(
        resumed.exchange.audit.report_bytes().unwrap(),
        full.exchange.audit.report_bytes().unwrap()
    );
    assert_eq!(
        serde_json::to_value(&resumed.warnings).unwrap(),
        serde_json::to_value(&full.warnings).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&resumed.exchange.account).unwrap(),
        serde_json::to_value(&full.exchange.account).unwrap()
    );
    assert_eq!(resumed.exchange.account.writeoffs.len(), 1);
    std::fs::remove_file(moved).unwrap();
}

#[test]
fn file_task_resume_keeps_history_and_appends_once_with_live_queries() {
    use quantstone_backtest_engine::task::{FileTask, TaskReader, TaskSection};
    let days: Vec<String> = ["2026-01-05", "2026-01-06", "2026-01-07"]
        .map(str::to_owned)
        .into();
    let path = task_dir("resume-files");
    let mut r = runner(market());
    let mut s = Stateful::default();
    let mut task = FileTask::create(&path).unwrap();
    assert!(task
        .complete_execution(&r, &s, &identity(), "premature")
        .is_err());
    task.run(&mut r, &mut s, &days[..2]).unwrap();
    assert!(FileTask::open_for_resume(&path).is_err()); // OS writer lock.
    let reader = TaskReader::new(&path);
    let page = reader.page(&days[0], TaskSection::Trades, 0, 1).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items.len(), 1);
    assert!(reader.page(&days[2], TaskSection::Trades, 0, 1).is_err());
    assert!(reader
        .page("../2026-01-05", TaskSection::Trades, 0, 1)
        .is_err());
    let old = std::fs::read(path.join("days/2026-01-05.json")).unwrap();
    let checkpoint = path.join("checkpoint.qsr");
    assert!(task.complete_execution(&r, &s, &identity(), "").is_err());
    assert!(!path.join("completion.json").exists());
    task.complete_execution(&r, &s, &identity(), "execution-1")
        .unwrap();
    let receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("completion.json")).unwrap()).unwrap();
    assert_eq!(receipt["execution_id"], "execution-1");
    assert_eq!(receipt["report_context_resume_version"], 1);
    drop(task);
    drop(r);
    drop(s);
    let (mut r, mut s) = DailyRunner::load_checkpoint(
        &checkpoint,
        &identity(),
        empty_market(),
        Stateful::default(),
    )
    .unwrap();
    let mut task = FileTask::open_for_resume(&path).unwrap();
    assert_eq!(
        task.resume(&mut r, &mut s, &days).unwrap(),
        RunOutcome::Completed
    );
    assert_eq!(
        old,
        std::fs::read(path.join("days/2026-01-05.json")).unwrap()
    );
    assert_eq!(reader.progress().unwrap()["execution_mode"], "resume");
    assert_eq!(reader.progress().unwrap()["progress"]["completed"], 3);
    let mut full = runner(market());
    full.run(&mut Stateful::default(), &days, |_, _| {})
        .unwrap();
    assert_eq!(
        r.exchange.audit.report_bytes().unwrap(),
        full.exchange.audit.report_bytes().unwrap()
    );
    let total: usize = days
        .iter()
        .map(|d| {
            reader
                .page(d, TaskSection::Trades, 0, usize::MAX)
                .unwrap()
                .total
        })
        .sum();
    assert_eq!(total, full.exchange.audit.fills.len());
    assert!(reader
        .page(&days[0], TaskSection::Trades, 100, 1)
        .unwrap()
        .items
        .is_empty());
    drop(task);
    // No new days: no orders, no rewritten historical chunks.
    let mut task = FileTask::open_for_resume(&path).unwrap();
    task.resume(&mut r, &mut s, &days).unwrap();
    assert_eq!(
        old,
        std::fs::read(path.join("days/2026-01-05.json")).unwrap()
    );
    drop(task);
    std::fs::remove_dir_all(path).unwrap();
}
#[test]
fn file_task_rejects_stale_checkpoint_or_tampered_history_without_changing_status() {
    use quantstone_backtest_engine::task::FileTask;
    let path = task_dir("resume-mismatch");
    let mut r = runner(market());
    let mut s = Stateful::default();
    let mut task = FileTask::create(&path).unwrap();
    task.run(&mut r, &mut s, &["2026-01-05".into()]).unwrap();
    drop(task);
    let progress = std::fs::read(path.join("progress.json")).unwrap();
    let original = std::fs::read(path.join("days/2026-01-05.json")).unwrap();
    let mut corrupt: serde_json::Value = serde_json::from_slice(&original).unwrap();
    corrupt["logs"][0]["message"] = serde_json::json!("改写历史");
    std::fs::write(
        path.join("days/2026-01-05.json"),
        serde_json::to_vec(&corrupt).unwrap(),
    )
    .unwrap();
    let mut task = FileTask::open_for_resume(&path).unwrap();
    assert!(task
        .resume(&mut r, &mut s, &["2026-01-05".into(), "2026-01-06".into()])
        .is_err());
    assert_eq!(progress, std::fs::read(path.join("progress.json")).unwrap());
    std::fs::write(path.join("days/2026-01-05.json"), &original).unwrap();
    std::fs::write(path.join("days/2026-01-06.json"), &original).unwrap();
    assert!(task
        .resume(&mut r, &mut s, &["2026-01-05".into(), "2026-01-06".into()])
        .is_err());
    assert_eq!(progress, std::fs::read(path.join("progress.json")).unwrap());
    assert_eq!(r.curve.len(), 1);
    drop(task);
    std::fs::remove_dir_all(path).unwrap();
}

// Missing quotes are an explicit warning state, not fabricated executable bars.
struct MissingQuoteMarket(Market);
impl MarketData for MissingQuoteMarket {
    fn prepare(&mut self, day: &str) -> Result<()> {
        self.0.prepare(day)
    }
    fn bar(&self, symbol: &str, day: &str) -> Result<Option<DailyBar>> {
        self.0.bar(symbol, day)
    }
    fn history(
        &self,
        symbol: &str,
        day: &str,
        include: bool,
        count: usize,
    ) -> Result<Vec<DailyBar>> {
        self.0.history(symbol, day, include, count)
    }
    fn validate(&mut self, symbol: &str, day: &str) -> Result<Status> {
        Ok(match self.0.validate(symbol, day)? {
            Status::Suspended => Status::MissingQuote,
            other => other,
        })
    }
}
struct SellAfterPurchase;
impl Strategy for SellAfterPurchase {
    fn handle_bar(&mut self, c: &mut Context) -> Result<()> {
        if c.day() == "2026-01-05" {
            c.order_value("TEST", d("1000"))?;
        } else {
            for p in c.portfolio().positions {
                if p.available() > D::ZERO {
                    c.sell_all(&p.symbol, "vwap")?;
                }
            }
        }
        Ok(())
    }
}
#[test]
fn missing_quotes_warn_hold_value_and_never_execute_until_resumption_or_delisting() {
    for delisted in [false, true] {
        let mut m = market();
        m.rows.remove("2026-01-06");
        if delisted {
            m.rows.remove("2026-01-07");
            m.delist = Some("2026-01-07".into());
        }
        let mut r = DailyRunner::new(
            Account::new(d("10000"), [D::ZERO; 4]).unwrap(),
            MissingQuoteMarket(m),
        );
        r.run(
            &mut SellAfterPurchase,
            &[
                "2026-01-05".into(),
                "2026-01-06".into(),
                "2026-01-07".into(),
            ],
            |_, _| {},
        )
        .unwrap();
        let sessions = &r.exchange.audit.sessions;
        assert_eq!(sessions[0].equity, sessions[1].equity);
        assert_eq!(sessions[0].cash, sessions[1].cash);
        assert_eq!(sessions[1].positions[0].quantity, d("100"));
        assert!(r
            .warnings
            .iter()
            .any(|w| w.message.contains("行情缺失告警：TEST 2026-01-06")));
        assert!(sessions[2].positions.is_empty());
        assert_eq!(r.exchange.audit.fills.len(), if delisted { 1 } else { 2 });
        assert_eq!(
            r.exchange.account.writeoffs.len(),
            if delisted { 1 } else { 0 }
        );
        assert_eq!(
            sessions[2].cash,
            if delisted { d("9000") } else { d("10150") }
        );
    }
}
