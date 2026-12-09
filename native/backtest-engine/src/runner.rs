//! Independent daily strategy runner. No Python or process-global interpreter.
//! The market provider is private to the runner; callbacks receive only completed bars.
use crate::{
    account::Account, audit::LogRecord, matching::Exchange, models::*, valuation::SessionSnapshot,
};
use chrono::{FixedOffset, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Serialize, Deserialize)]
pub struct DailyBar {
    pub day: String,
    pub open: D,
    pub close: D,
    pub volume: D,
    pub upper: D,
    pub lower: D,
    pub ratio: D,
    pub vwap: Option<D>,
}
impl DailyBar {
    pub fn from_output(row: crate::market::Output) -> Result<Self> {
        let (day, v) = row;
        if v.len() != 9 {
            return Err("非法日线字段数量".into());
        }
        let n = |i: usize| dec(v[i].as_deref().ok_or("缺少行情字段")?);
        Ok(Self {
            day,
            open: n(0)?,
            close: n(3)?,
            volume: n(4)?,
            upper: n(5)?,
            lower: n(6)?,
            ratio: n(7)?,
            vwap: v[8].as_deref().map(dec).transpose()?,
        })
    }
}
#[derive(PartialEq)]
pub enum Status {
    Trading,
    Suspended,
    /// No daily quote and no suspension evidence; do not fabricate executions.
    MissingQuote,
    Delisted,
    Inactive,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct MinuteBar {
    pub start: i64,
    pub end: i64,
    pub open: D,
    pub high: D,
    pub low: D,
    pub close: D,
    pub volume: D,
}
pub trait MarketData {
    fn minute_bar(&mut self, _symbol: &str, _day: &str, _start: i64) -> Result<Option<MinuteBar>> {
        Err("行情提供方未实现分钟数据".into())
    }
    fn minute_history(
        &mut self,
        _symbol: &str,
        _before: i64,
        _count: usize,
    ) -> Result<Vec<MinuteBar>> {
        Err("行情提供方未实现分钟历史".into())
    }

    fn prepare(&mut self, day: &str) -> Result<()>;
    fn bar(&self, symbol: &str, day: &str) -> Result<Option<DailyBar>>;
    fn history(
        &self,
        symbol: &str,
        day: &str,
        include_day: bool,
        count: usize,
    ) -> Result<Vec<DailyBar>>;
    fn validate(&mut self, symbol: &str, day: &str) -> Result<Status>;
}
#[derive(Clone, Copy, PartialEq)]
pub enum Phase {
    Init,
    BeforeTrading,
    BeforeOpen,
    HandleBar,
    AfterTrading,
}
pub fn stamp(day: &str, hour: u32, minute: u32) -> Result<i64> {
    let d = NaiveDate::parse_from_str(day, "%Y-%m-%d").map_err(|e| e.to_string())?;
    Ok(FixedOffset::east_opt(28800)
        .unwrap()
        .from_local_datetime(&d.and_hms_opt(hour, minute, 0).ok_or("非法时间")?)
        .single()
        .ok_or("非法时间")?
        .timestamp_micros())
}
fn clock(day: &str, phase: Phase) -> Result<i64> {
    let (h, m) = match phase {
        Phase::Init | Phase::BeforeTrading => (9, 0),
        Phase::BeforeOpen => (9, 25),
        Phase::HandleBar => (9, 30),
        Phase::AfterTrading => (15, 1),
    };
    stamp(day, h, m)
}
pub trait Strategy {
    fn init(&mut self, _c: &mut Context<'_>) -> Result<()> {
        Ok(())
    }
    fn before_trading(&mut self, _c: &mut Context<'_>) -> Result<()> {
        Ok(())
    }
    fn before_open(&mut self, _c: &mut Context<'_>) -> Result<()> {
        Ok(())
    }
    fn handle_bar(&mut self, c: &mut Context<'_>) -> Result<()>;
    fn after_trading(&mut self, _c: &mut Context<'_>) -> Result<()> {
        Ok(())
    }
}
pub struct Context<'a> {
    day: &'a str,
    timestamp: Option<i64>,
    phase: Phase,
    exchange: &'a mut Exchange,
    market: &'a mut dyn MarketData,
    loaded: &'a mut BTreeSet<String>,
    references: &'a mut HashMap<String, D>,
    warnings: &'a mut Vec<LogRecord>,
}
impl Context<'_> {
    pub fn day(&self) -> &str {
        self.day
    }
    pub fn now(&self) -> i64 {
        self.timestamp
            .unwrap_or_else(|| clock(self.day, self.phase).expect("validated session"))
    }
    pub fn portfolio(&self) -> SessionSnapshot {
        SessionSnapshot::capture(self.day.into(), &self.exchange.account)
    }
    pub fn available_cash(&self) -> D {
        self.exchange.account.available()
    }
    pub fn history(&mut self, symbol: &str, count: usize) -> Result<Vec<DailyBar>> {
        if count == 0 {
            return Err("历史窗口不得为零".into());
        }
        self.ensure(symbol)?;
        self.market
            .history(symbol, self.day, self.daily_closed(), count)
    }
    fn daily_closed(&self) -> bool {
        self.phase == Phase::AfterTrading
            || self
                .timestamp
                .is_some_and(|t| t >= stamp(self.day, 15, 0).unwrap())
    }
    pub fn minute_history(&mut self, symbol: &str, count: usize) -> Result<Vec<MinuteBar>> {
        if count == 0 {
            return Err("历史窗口不得为零".into());
        }
        self.ensure(symbol)?;
        let now = self.now();
        self.market.minute_history(symbol, now, count)
    }
    pub fn current(&mut self, symbol: &str) -> Result<Option<DailyBar>> {
        Ok(self.history(symbol, 1)?.pop())
    }
    pub fn current_minute(&mut self, symbol: &str) -> Result<Option<MinuteBar>> {
        Ok(self.minute_history(symbol, 1)?.pop())
    }
    pub fn log(&mut self, message: impl Into<String>) {
        self.exchange.audit.logs.push(LogRecord {
            time: crate::audit_report::timestamp(self.now()).unwrap(),
            message: message.into().chars().take(4000).collect(),
        });
    }
    pub fn warn(&mut self, message: impl Into<String>) {
        self.warnings.push(LogRecord {
            time: crate::audit_report::timestamp(self.now()).unwrap(),
            message: message.into().chars().take(4000).collect(),
        });
    }
    fn ensure(&mut self, symbol: &str) -> Result<D> {
        let status = self.market.validate(symbol, self.day)?;
        if status == Status::Delisted || status == Status::Inactive {
            return Err(format!("{symbol} {} 不处于上市交易期间", self.day));
        }
        if status == Status::MissingQuote {
            let message = format!("行情缺失告警：{symbol} {}，无停牌或退市依据；暂按停牌处理，沿用最近有效估值，禁止成交", self.day);
            let time = crate::audit_report::timestamp(self.now())?;
            if !self
                .warnings
                .iter()
                .rev()
                .take_while(|w| w.time.starts_with(self.day))
                .any(|w| w.message == message)
            {
                self.warnings.push(LogRecord { time, message });
            }
        }
        self.loaded.insert(symbol.into());
        if let Some(bar) = self
            .market
            .history(symbol, self.day, self.daily_closed(), 1)?
            .last()
        {
            self.references.insert(symbol.into(), bar.close);
        }
        if self.timestamp.is_some() {
            if let Some(bar) = self.market.minute_history(symbol, self.now(), 1)?.last() {
                self.references.insert(symbol.into(), bar.close);
            }
        } else if self.phase == Phase::HandleBar {
            if let Some(bar) = self.market.bar(symbol, self.day)? {
                self.references.insert(symbol.into(), bar.open);
            }
        }
        Ok(*self.references.get(symbol).unwrap_or(&D::ZERO))
    }
    fn submit(
        &mut self,
        symbol: &str,
        side: &str,
        quantity: D,
        kind: &str,
        budget: Option<D>,
        limit: Option<D>,
    ) -> Result<u64> {
        if self.phase != Phase::HandleBar {
            return Err("下单仅允许在 handle_bar 中执行".into());
        }
        let reference = self.ensure(symbol)?;
        let now = self.now();
        Ok(self.exchange.submit(
            Order {
                id: 0,
                symbol: symbol.into(),
                side: side.into(),
                quantity,
                created: now,
                updated: now,
                reference,
                limit,
                status: "accepted".into(),
                reason: String::new(),
                filled: D::ZERO,
                sizing: if budget.is_some() {
                    "cash_budget"
                } else {
                    "fixed"
                }
                .into(),
                price_type: kind.into(),
                budget,
            },
            self.timestamp.is_some(),
        ))
    }
    /// Fixed shares; optional limit is a guard on the execution price, not a fabricated fill.
    pub fn order(
        &mut self,
        symbol: &str,
        side: &str,
        quantity: D,
        price: &str,
        limit: Option<D>,
    ) -> Result<u64> {
        if !matches!(side, "buy" | "sell") || quantity <= D::ZERO {
            return Err("委托方向须为buy/sell，数量必须大于零".into());
        }
        if !matches!(price, "open" | "vwap") || (price == "vwap" && side != "sell") {
            return Err("支持开盘买卖或预先计划的全天均价卖出".into());
        }
        if limit.is_some_and(|v| v <= D::ZERO) {
            return Err("委托限价必须大于零".into());
        }
        self.submit(symbol, side, quantity, price, None, limit)
    }
    pub fn order_value(&mut self, symbol: &str, budget: D) -> Result<u64> {
        if budget <= D::ZERO {
            return Err("买入预算必须大于零".into());
        }
        self.submit(symbol, "buy", D::ZERO, "open", Some(money(budget)), None)
    }
    pub fn sell_all(&mut self, symbol: &str, price: &str) -> Result<u64> {
        if price != "open" && price != "vwap" {
            return Err("非法卖出价格类型".into());
        }
        let quantity = self
            .exchange
            .account
            .position(symbol)
            .map_or(D::ZERO, |p| p.available());
        if quantity <= D::ZERO {
            return Err("没有可卖持仓".into());
        }
        self.submit(symbol, "sell", quantity, price, None, None)
    }
}
#[derive(Serialize, Deserialize)]
pub struct EquityPoint {
    pub date: String,
    pub equity: String,
    pub net_value: String,
}
/// Lifecycle notifications; completed days are the only persistence boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStage {
    Preparing,
    Replaying,
    DayComplete,
    Finalizing,
    Completed,
    Cancelled,
    Failed,
}
#[derive(Clone, Debug, Serialize)]
pub struct RunProgress {
    pub stage: RunStage,
    pub completed: usize,
    pub total: usize,
    pub date: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Completed,
    Cancelled,
}
pub struct DailyRunner<M> {
    pub exchange: Exchange,
    pub market: M,
    pub curve: Vec<EquityPoint>,
    pub warnings: Vec<LogRecord>,
    pub(crate) minute_mode: bool,
    pub(crate) loaded: BTreeSet<String>,
    pub(crate) references: HashMap<String, D>,
    pub(crate) started: bool,
    pub(crate) at_day_end: bool,
    pub(crate) changed_orders: BTreeSet<u64>,
}
impl<M: MarketData> DailyRunner<M> {
    pub fn new(account: Account, market: M) -> Self {
        Self {
            minute_mode: false,
            exchange: Exchange::new(account),
            market,
            curve: vec![],
            warnings: vec![],
            loaded: BTreeSet::new(),
            references: HashMap::new(),
            started: false,
            at_day_end: false,
            changed_orders: BTreeSet::new(),
        }
    }
    pub fn set_minute_mode(&mut self) -> Result<()> {
        if self.started {
            return Err("运行后不能改变回测频率".into());
        }
        self.minute_mode = true;
        Ok(())
    }
    fn callback<S: Strategy>(&mut self, strategy: &mut S, day: &str, phase: Phase) -> Result<()> {
        self.callback_at(strategy, day, phase, None)
    }
    fn callback_at<S: Strategy>(
        &mut self,
        strategy: &mut S,
        day: &str,
        phase: Phase,
        timestamp: Option<i64>,
    ) -> Result<()> {
        let mut c = Context {
            timestamp,
            day,
            phase,
            exchange: &mut self.exchange,
            market: &mut self.market,
            loaded: &mut self.loaded,
            references: &mut self.references,
            warnings: &mut self.warnings,
        };
        match phase {
            Phase::Init => strategy.init(&mut c),
            Phase::BeforeTrading => strategy.before_trading(&mut c),
            Phase::BeforeOpen => strategy.before_open(&mut c),
            Phase::HandleBar => strategy.handle_bar(&mut c),
            Phase::AfterTrading => strategy.after_trading(&mut c),
        }?;
        self.drain();
        Ok(())
    }
    fn drain(&mut self) {
        for event in std::mem::take(&mut self.exchange.events) {
            let (time, message) = match event {
                Event::Fill(f) => (
                    f.timestamp,
                    format!(
                        "撮合成交：{} {} {} 股，成交价 {} 元，成交金额 {} 元，费用 {} 元",
                        if f.side == "buy" { "买入" } else { "卖出" },
                        f.symbol,
                        f.quantity.reduce(),
                        crate::models::quote(f.price),
                        money(mul(f.price, f.quantity)),
                        f.fees.into_iter().fold(D::ZERO, |s, v| s + v)
                    ),
                ),
                Event::Order(o) => {
                    self.changed_orders.insert(o.id);
                    let label = match o.status.as_str() {
                        "rejected" => "撮合失败",
                        "cancelled" => "委托取消",
                        "expired" => "委托到期",
                        _ => continue,
                    };
                    (
                        o.updated,
                        format!(
                            "{label}：{} {} {} 股；原因：{}",
                            if o.side == "buy" { "买入" } else { "卖出" },
                            o.symbol,
                            o.quantity.reduce(),
                            o.reason
                        ),
                    )
                }
            };
            self.exchange.audit.logs.push(LogRecord {
                time: crate::audit_report::timestamp(time).unwrap(),
                message,
            });
        }
    }
    fn execute(&mut self, day: &str, kind: &str) -> Result<()> {
        let time = if kind == "open" {
            stamp(day, 9, 30)?
        } else {
            stamp(day, 15, 0)?
        };
        let mut symbols: BTreeSet<_> = self
            .exchange
            .active
            .values()
            .filter(|o| o.price_type == kind)
            .map(|o| o.symbol.clone())
            .collect();
        if kind == "open" {
            symbols.extend(
                self.exchange
                    .account
                    .positions
                    .iter()
                    .filter(|p| p.quantity != D::ZERO)
                    .map(|p| p.symbol.clone()),
            );
        }
        let mut bars = HashMap::new();
        let mut missing = HashMap::new();
        for symbol in symbols {
            if let Some(b) = self.market.bar(&symbol, day)? {
                bars.insert(
                    symbol,
                    Bar {
                        open: b.open,
                        vwap: b.vwap,
                        upper: Some(b.upper),
                        lower: Some(b.lower),
                        volume: b.volume > D::ZERO,
                        daily: true,
                        end: stamp(day, 15, 0)?,
                    },
                );
            } else {
                let reason = match self.market.validate(&symbol, day)? {
                    Status::MissingQuote => {
                        "行情缺失且无停牌或退市依据，暂按停牌处理，本次委托未成交，不顺延"
                    }
                    Status::Suspended => "已确认停牌，本次委托未成交，不顺延",
                    _ => return Err(format!("{symbol} {day} 缺少可执行行情")),
                };
                missing.insert(symbol, reason.into());
            }
        }
        self.exchange.execute(bars, time, kind, missing);
        self.drain();
        Ok(())
    }
    fn minute_session<S: Strategy>(&mut self, strategy: &mut S, day: &str) -> Result<()> {
        let morning = stamp(day, 9, 30)?;
        let afternoon = stamp(day, 13, 0)?;
        let opens: BTreeSet<i64> = (0..120)
            .map(|i| morning + i * 60_000_000)
            .chain((0..120).map(|i| afternoon + i * 60_000_000))
            .collect();
        let closes: BTreeSet<i64> = opens.iter().map(|t| t + 60_000_000).collect();
        for now in opens.union(&closes).copied() {
            if closes.contains(&now) {
                let held = self
                    .exchange
                    .account
                    .positions
                    .iter()
                    .filter(|p| p.quantity > D::ZERO)
                    .map(|p| p.symbol.clone())
                    .collect::<Vec<_>>();
                for symbol in held {
                    if let Some(bar) = self.market.minute_bar(&symbol, day, now - 60_000_000)? {
                        self.exchange.account.mark(&symbol, bar.close);
                    }
                }
                self.callback_at(strategy, day, Phase::HandleBar, Some(now))?;
            }
            if opens.contains(&now) {
                let symbols: BTreeSet<_> = self
                    .exchange
                    .active
                    .values()
                    .filter(|o| o.price_type == "open")
                    .map(|o| o.symbol.clone())
                    .chain(
                        self.exchange
                            .account
                            .positions
                            .iter()
                            .filter(|p| p.quantity > D::ZERO)
                            .map(|p| p.symbol.clone()),
                    )
                    .collect();
                let mut bars = HashMap::new();
                let mut missing = HashMap::new();
                for symbol in symbols {
                    match self.market.minute_bar(&symbol, day, now)? {
                        Some(b) => {
                            let daily = self
                                .market
                                .bar(&symbol, day)?
                                .ok_or_else(|| format!("{symbol} {day} 分钟行情缺少日线约束"))?;
                            bars.insert(
                                symbol,
                                Bar {
                                    open: b.open,
                                    vwap: None,
                                    upper: Some(daily.upper),
                                    lower: Some(daily.lower),
                                    volume: b.volume > D::ZERO,
                                    daily: false,
                                    end: b.end,
                                },
                            );
                        }
                        None => {
                            let reason = match self.market.validate(&symbol, day)? {
                    Status::MissingQuote => "行情缺失且无停牌或退市依据，暂按停牌处理，本次委托未成交，不顺延",
                    Status::Suspended => "已确认停牌，本次委托未成交，不顺延",
                    _ => return Err(format!("{symbol} {day} 缺少可执行行情")),
                };
                            missing.insert(symbol, reason.into());
                        }
                    }
                }
                self.exchange.execute(bars, now, "open", missing);
                self.drain();
            }
        }
        Ok(())
    }
    pub fn run<S: Strategy>(
        &mut self,
        strategy: &mut S,
        days: &[String],
        mut progress: impl FnMut(usize, usize),
    ) -> Result<()> {
        self.run_controlled(strategy, days, |_, p| {
            if p.stage == RunStage::DayComplete {
                progress(p.completed, p.total);
            }
            Ok(false)
        })
        .map(|_| ())
    }
    /// The observer may request cancellation at Preparing or Replaying. A day
    /// already in progress always finishes before cancellation is observed.
    pub fn run_controlled<S: Strategy>(
        &mut self,
        strategy: &mut S,
        days: &[String],
        observer: impl FnMut(&Self, RunProgress) -> Result<bool>,
    ) -> Result<RunOutcome> {
        if self.started {
            return Err("独立运行器不可重复启动，请使用明确的续跑接口".into());
        }
        self.run_inner(strategy, days, 0, observer)
    }
    /// Supply the entire original trading calendar plus the extension. Its
    /// completed prefix must match exactly; init is never called on resume.
    pub fn resume_controlled<S: Strategy>(
        &mut self,
        strategy: &mut S,
        days: &[String],
        observer: impl FnMut(&Self, RunProgress) -> Result<bool>,
    ) -> Result<RunOutcome> {
        if !self.started || !self.at_day_end || self.curve.is_empty() {
            return Err("只能从完整交易日结束状态续跑".into());
        }
        if days.len() < self.curve.len() || self.curve.iter().zip(days).any(|(p, d)| p.date != *d) {
            return Err("续跑交易日历与已完成历史不一致".into());
        }
        self.run_inner(strategy, days, self.curve.len(), observer)
    }
    fn run_inner<S: Strategy>(
        &mut self,
        strategy: &mut S,
        days: &[String],
        offset: usize,
        mut observer: impl FnMut(&Self, RunProgress) -> Result<bool>,
    ) -> Result<RunOutcome> {
        if days.is_empty() || days.windows(2).any(|w| w[0] >= w[1]) {
            return Err("交易日必须非空且严格递增".into());
        }
        for d in days {
            stamp(d, 9, 0)?;
        }
        self.started = true;
        let progress = |stage, completed: usize, date: Option<&str>| RunProgress {
            stage,
            completed,
            total: days.len(),
            date: date.map(str::to_owned),
        };
        if observer(self, progress(RunStage::Preparing, offset, None))? {
            observer(self, progress(RunStage::Cancelled, offset, None))?;
            return Ok(RunOutcome::Cancelled);
        }
        if offset == 0 {
            self.market.prepare(&days[0])?;
            self.callback(strategy, &days[0], Phase::Init)?;
        }
        for (index, day) in days.iter().enumerate().skip(offset) {
            if observer(self, progress(RunStage::Replaying, index, Some(day)))? {
                observer(self, progress(RunStage::Cancelled, index, None))?;
                return Ok(RunOutcome::Cancelled);
            }
            self.at_day_end = false;
            self.changed_orders.clear();
            self.market.prepare(day)?;
            let now = stamp(day, 9, 0)?;
            let active: BTreeSet<_> = self
                .exchange
                .account
                .positions
                .iter()
                .filter(|p| p.quantity != D::ZERO)
                .map(|p| p.symbol.clone())
                .chain(self.exchange.active.values().map(|o| o.symbol.clone()))
                .collect();
            for s in active {
                match self.market.validate(&s, day)? {
                    Status::Delisted => {
                        self.exchange.cancel_symbol(
                            &s,
                            "已退市，委托取消并按零回收价值减记持仓",
                            now,
                        );
                        if let Some(w) = self.exchange.account.writeoff(&s, now)? {
                            self.warnings.push(LogRecord {
                                time: crate::audit_report::timestamp(now)?,
                                message: format!(
                                    "退市处理告警：{s} {day} 持仓按零回收价值减记，成本损失 {}",
                                    w.cost_loss
                                ),
                            });
                        }
                    }
                    Status::Inactive => return Err(format!("{s} {day} 已有持仓不处于上市期间")),
                    Status::MissingQuote => self.warnings.push(LogRecord {
                        time: crate::audit_report::timestamp(now)?,
                        message: format!("行情缺失告警：{s} {day}，无停牌或退市依据；暂按停牌处理，沿用最近有效估值，禁止成交"),
                    }),
                    Status::Suspended => self.warnings.push(LogRecord {
                        time: crate::audit_report::timestamp(now)?,
                        message: format!("持仓停牌：{s} {day}，沿用最近有效估值"),
                    }),
                    _ => {}
                }
            }
            for s in &self.loaded {
                if let Some(b) = self.market.bar(s, day)? {
                    if b.ratio != D::ONE {
                        self.exchange
                            .cancel_symbol(s, "公司行动生效，原委托已取消", now);
                        let (before, after) = self.exchange.account.reinvest(s, b.ratio);
                        self.exchange.audit.logs.push(LogRecord {
                            time: crate::audit_report::timestamp(now)?,
                            message: format!(
                                "复权调整 {s}：比例 {}，持股 {} → {}（分红再投资）",
                                b.ratio,
                                before.reduce(),
                                after.reduce()
                            ),
                        });
                    }
                }
            }
            self.drain();
            self.exchange.account.new_session();
            self.callback(strategy, day, Phase::BeforeTrading)?;
            self.callback(strategy, day, Phase::BeforeOpen)?;
            if self.minute_mode {
                self.minute_session(strategy, day)?;
            } else {
                self.callback(strategy, day, Phase::HandleBar)?;
                self.execute(day, "open")?;
                self.execute(day, "vwap")?;
            }
            for p in &mut self.exchange.account.positions {
                if p.quantity != D::ZERO {
                    if let Some(b) = self.market.bar(&p.symbol, day)? {
                        p.price = b.close;
                    }
                }
            }
            self.exchange
                .expire(stamp(day, 15, 1)?, "当日执行窗口结束，未成交");
            self.drain();
            self.callback(strategy, day, Phase::AfterTrading)?;
            let (equity, net) = self.exchange.record_session(day.clone());
            self.curve.push(EquityPoint {
                date: day.clone(),
                equity: equity.to_string(),
                net_value: net.to_string(),
            });
            self.at_day_end = true;
            observer(self, progress(RunStage::DayComplete, index + 1, Some(day)))?;
        }
        observer(
            self,
            progress(
                RunStage::Finalizing,
                days.len(),
                days.last().map(String::as_str),
            ),
        )?;
        observer(
            self,
            progress(
                RunStage::Completed,
                days.len(),
                days.last().map(String::as_str),
            ),
        )?;
        Ok(RunOutcome::Completed)
    }
}
