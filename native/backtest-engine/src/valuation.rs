//! Daily valuation and immutable position snapshots, independent of Python.
use crate::{account::Account, models::*};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct SessionSnapshot {
    pub date: String,
    pub positions: Vec<Position>,
    pub equity: D,
    pub cash: D,
    pub total_pnl: D,
    pub market_value: D,
}
impl SessionSnapshot {
    pub fn capture(date: String, account: &Account) -> Self {
        let positions: Vec<_> = account
            .positions
            .iter()
            .filter(|p| p.quantity != D::ZERO)
            .cloned()
            .collect();
        let market_value = positions.iter().fold(D::ZERO, |sum, p| {
            context28(sum + money(mul(p.price, p.quantity)))
        });
        let equity = context28(account.cash + market_value);
        Self {
            date,
            positions,
            equity,
            cash: account.cash,
            total_pnl: context28(equity - account.initial),
            market_value,
        }
    }
}

impl crate::matching::Exchange {
    /// Capture only the current account; no market reads or future timestamps.
    pub fn record_session(&mut self, date: String) -> (D, D) {
        let snapshot = SessionSnapshot::capture(date, &self.account);
        let equity = snapshot.equity;
        self.audit.sessions.push(snapshot);
        (equity, div(equity, self.account.initial))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_preserve_frozen_fractional_positions_and_empty_days() {
        let mut account = Account::new(dec("10000").unwrap(), [D::ZERO; 4]).unwrap();
        let empty = SessionSnapshot::capture("2026-01-05".into(), &account);
        assert!(empty.positions.is_empty());
        assert_eq!(empty.equity, account.initial);
        let i = account.ensure_position("TEST");
        account.positions[i] = Position {
            symbol: "TEST".into(),
            quantity: dec("101.3333").unwrap(),
            settled: dec("100").unwrap(),
            frozen: dec("20").unwrap(),
            cost: dec("1005.01").unwrap(),
            price: dec("11.234567").unwrap(),
        };
        let saved = SessionSnapshot::capture("2026-01-06".into(), &account);
        assert_eq!(saved.market_value, dec("1138.44").unwrap());
        assert_eq!(saved.positions[0].available(), dec("80").unwrap());
        account.positions[i].quantity = D::ZERO;
        assert_eq!(saved.positions[0].quantity, dec("101.3333").unwrap());
        let next = SessionSnapshot::capture("2026-01-07".into(), &account);
        assert!(next.positions.is_empty());
        assert_eq!(next.market_value, D::ZERO);
    }
}
