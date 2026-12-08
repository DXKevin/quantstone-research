use quantstone_backtest_engine::{account::Account, models::*, runner::*};
struct Market;
impl MarketData for Market {
    fn prepare(&mut self, _: &str) -> Result<()> {
        Ok(())
    }
    fn bar(&self, _: &str, day: &str) -> Result<Option<DailyBar>> {
        Ok(Some(DailyBar {
            day: day.into(),
            open: D::from(10),
            close: D::from(11),
            volume: D::from(100000),
            upper: D::from(100),
            lower: D::ONE,
            ratio: D::ONE,
            vwap: Some(D::from(10)),
        }))
    }
    fn history(&self, s: &str, day: &str, include: bool, _: usize) -> Result<Vec<DailyBar>> {
        Ok(vec![self
            .bar(s, if include { day } else { "2024-01-01" })?
            .unwrap()])
    }
    fn validate(&mut self, _: &str, _: &str) -> Result<Status> {
        Ok(Status::Trading)
    }
    fn minute_bar(&mut self, _: &str, day: &str, start: i64) -> Result<Option<MinuteBar>> {
        Ok(Some(MinuteBar {
            start,
            end: start + 60_000_000,
            open: if start == stamp(day, 9, 30)? {
                D::from(10)
            } else {
                D::from(12)
            },
            high: D::from(12),
            low: D::from(10),
            close: D::from(11),
            volume: D::from(1000),
        }))
    }
    fn minute_history(&mut self, s: &str, before: i64, _: usize) -> Result<Vec<MinuteBar>> {
        Ok(vec![self
            .minute_bar(s, "2024-01-02", before - 60_000_000)?
            .unwrap()])
    }
}
struct Signal {
    times: Vec<i64>,
    at: (u32, u32),
}
impl Strategy for Signal {
    fn handle_bar(&mut self, c: &mut Context<'_>) -> Result<()> {
        self.times.push(c.now());
        let day = c.day().to_owned();
        let history = c.history("TEST", 1)?;
        assert_eq!(
            history[0].day,
            if c.now() == stamp(&day, 15, 0)? {
                day.clone()
            } else {
                "2024-01-01".into()
            }
        );
        let minute = c.current_minute("TEST")?.unwrap();
        assert_eq!(minute.end, c.now());
        assert_eq!(minute.close, D::from(11));
        if c.now() == stamp(&day, self.at.0, self.at.1)? {
            c.order_value("TEST", D::from(10000))?;
        }
        Ok(())
    }
}
fn run(at: (u32, u32)) -> (DailyRunner<Market>, Signal) {
    let mut runner = DailyRunner::new(Account::new(D::from(100000), [D::ZERO; 4]).unwrap(), Market);
    runner.set_minute_mode().unwrap();
    let mut signal = Signal { times: vec![], at };
    runner
        .run(&mut signal, &["2024-01-02".into()], |_, _| {})
        .unwrap();
    (runner, signal)
}
#[test]
fn completed_bar_signal_trades_at_next_open_without_lookahead() {
    let (r, s) = run((9, 31));
    assert_eq!(s.times.len(), 240);
    assert_eq!(s.times[0], stamp("2024-01-02", 9, 31).unwrap());
    assert_eq!(s.times[119], stamp("2024-01-02", 11, 30).unwrap());
    assert_eq!(s.times[120], stamp("2024-01-02", 13, 1).unwrap());
    let fill = &r.exchange.audit.fills[0];
    assert_eq!(fill.timestamp, stamp("2024-01-02", 9, 31).unwrap());
    assert_eq!(fill.price, D::from(12));
    assert_eq!(fill.quantity, D::from(800));
    assert_eq!(r.exchange.account.positions[0].available(), D::ZERO);
    assert!(r.exchange.active.is_empty());
}
#[test]
fn lunch_signal_executes_at_afternoon_open() {
    let (r, _) = run((11, 30));
    assert_eq!(r.exchange.audit.fills.len(), 1);
    assert_eq!(
        r.exchange.audit.fills[0].timestamp,
        stamp("2024-01-02", 13, 0).unwrap()
    );
}
#[test]
fn closing_signal_cannot_trade_back_at_closing_bar() {
    let (r, _) = run((15, 0));
    assert!(r.exchange.audit.fills.is_empty());
    assert!(r.exchange.active.is_empty());
    assert!(r
        .exchange
        .audit
        .logs
        .iter()
        .any(|r| r.message.contains("委托到期")));
    assert_eq!(r.exchange.account.available(), D::from(100000));
}

#[test]
fn fixed_share_order_limit_does_not_fabricate_execution_price() {
    struct Fixed;
    impl Strategy for Fixed {
        fn handle_bar(&mut self, c: &mut Context) -> Result<()> {
            if c.now() == stamp(c.day(), 9, 31)? {
                c.order("TEST", "buy", D::from(100), "open", Some(D::from(11)))?;
                c.order("TEST", "buy", D::from(100), "open", Some(D::from(13)))?;
            }
            Ok(())
        }
    }
    let mut runner = DailyRunner::new(Account::new(D::from(100000), [D::ZERO; 4]).unwrap(), Market);
    runner.set_minute_mode().unwrap();
    runner
        .run(&mut Fixed, &["2024-01-02".into()], |_, _| {})
        .unwrap();
    assert_eq!(runner.exchange.audit.fills.len(), 1);
    assert_eq!(runner.exchange.audit.fills[0].price, D::from(12));
    assert_eq!(runner.exchange.audit.fills[0].quantity, D::from(100));
    assert!(runner.exchange.active.is_empty());
}
