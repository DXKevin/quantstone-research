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
