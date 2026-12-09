//! Authoritative decimal ledger: reservations, T+1, fees, cost basis and losses.
use crate::models::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    pub initial: D,
    pub cash: D,
    pub frozen: D,
    pub fees: [D; 4],
    pub total_fees: D,
    pub realized: D,
    pub positions: Vec<Position>,
    pub symbols: HashMap<String, usize>,
    pub reservations: HashMap<u64, D>,
    pub sell_reservations: HashMap<u64, (usize, D)>,
    pub writeoffs: Vec<WriteOff>,
}
/// STAR Market permits single-share increments above a 200-share minimum.
pub(crate) fn buy_lot(symbol: &str) -> (D, D) {
    if symbol.ends_with(".SH") && (symbol.starts_with("688") || symbol.starts_with("689")) {
        (D::from(200), D::ONE)
    } else {
        (D::from(100), D::from(100))
    }
}
impl Account {
    pub fn new(initial: D, fees: [D; 4]) -> Result<Self, String> {
        let initial = money(initial);
        if initial <= D::ZERO {
            return Err("初始资金必须大于零".into());
        }
        Ok(Self {
            initial,
            cash: initial,
            frozen: D::ZERO,
            fees,
            total_fees: D::ZERO,
            realized: D::ZERO,
            positions: vec![],
            symbols: HashMap::new(),
            reservations: HashMap::new(),
            sell_reservations: HashMap::new(),
            writeoffs: vec![],
        })
    }
    pub fn available(&self) -> D {
        self.cash - self.frozen
    }
    pub fn position(&self, s: &str) -> Option<&Position> {
        self.symbols.get(s).map(|&i| &self.positions[i])
    }
    pub fn ensure_position(&mut self, s: &str) -> usize {
        if let Some(&i) = self.symbols.get(s) {
            return i;
        }
        let i = self.positions.len();
        self.positions.push(Position {
            symbol: s.into(),
            ..Position::default()
        });
        self.symbols.insert(s.into(), i);
        i
    }
    pub fn costs(&self, side: &str, notional: D) -> [D; 3] {
        [
            money((mul(notional, self.fees[0])).max(self.fees[1])),
            if side == "sell" {
                money(mul(notional, self.fees[2]))
            } else {
                D::ZERO
            },
            money(mul(notional, self.fees[3])),
        ]
    }
    pub fn fee(&self, side: &str, notional: D) -> D {
        self.costs(side, notional).into_iter().sum()
    }
    pub fn reserve(&mut self, o: &Order) -> Result<(), String> {
        if o.side == "buy" {
            let required = match o.sizing.as_str() {
                "cash_budget" => o.budget.unwrap(),
                "all_cash" => self.available(),
                _ => {
                    let n = money(mul(o.limit.unwrap_or(o.reference), o.quantity));
                    n + self.fee("buy", n)
                }
            };
            if required > self.available() {
                return Err("可用资金不足".into());
            }
            self.reservations.insert(o.id, required);
            self.frozen += required;
        } else {
            let i = *self
                .symbols
                .get(&o.symbol)
                .ok_or("可卖持仓不足（含 T+1 或冻结限制）")?;
            let p = &mut self.positions[i];
            if o.quantity > p.available() {
                return Err("可卖持仓不足（含 T+1 或冻结限制）".into());
            }
            p.frozen += o.quantity;
            self.sell_reservations.insert(o.id, (i, o.quantity));
        }
        Ok(())
    }
    pub fn release(&mut self, id: u64) {
        if let Some(v) = self.reservations.remove(&id) {
            self.frozen -= v;
        }
        if let Some((i, q)) = self.sell_reservations.remove(&id) {
            self.positions[i].frozen -= q;
        }
    }
    pub fn usable(&self, o: &Order) -> D {
        self.available() + self.reservations.get(&o.id).copied().unwrap_or(D::ZERO)
    }
    pub fn can_pay(&self, o: &Order, price: D) -> bool {
        let n = money(mul(price, o.quantity));
        let fee = self.fee(&o.side, n);
        if o.side == "sell" {
            self.cash + n >= fee
        } else {
            n + fee <= self.usable(o)
        }
    }
    pub fn all_cash_quantity(&self, o: &Order, price: D) -> D {
        let usable = o.budget.map_or(self.usable(o), |b| b.min(self.usable(o)));
        let (minimum, step) = buy_lot(&o.symbol);
        let mut lots = (div(usable, mul(price, step))).trunc();
        while lots * step >= minimum {
            let q = lots * step;
            let n = money(mul(price, q));
            if n + self.fee("buy", n) <= usable {
                return q;
            }
            lots -= D::ONE;
        }
        D::ZERO
    }
    pub fn apply_fill(&mut self, o: &Order, price: D, fees: [D; 3]) -> D {
        let n = money(mul(price, o.quantity));
        let fee: D = fees.into_iter().sum();
        let i = self.ensure_position(&o.symbol);
        self.release(o.id);
        let p = &mut self.positions[i];
        let mut realized = D::ZERO;
        if o.side == "buy" {
            self.cash -= n + fee;
            p.cost += n + fee;
            p.quantity += o.quantity;
        } else {
            let removed = if o.quantity == p.quantity {
                p.cost
            } else {
                money(div(mul(p.cost, o.quantity), p.quantity))
            };
            self.cash += n - fee;
            p.cost -= removed;
            p.quantity -= o.quantity;
            p.settled -= o.quantity;
            realized = n - fee - removed;
            self.realized += realized;
        }
        p.price = price;
        self.total_fees += fee;
        realized
    }
    pub fn new_session(&mut self) {
        for p in &mut self.positions {
            p.settled = p.quantity;
        }
    }
    pub fn mark(&mut self, s: &str, price: D) {
        if let Some(&i) = self.symbols.get(s) {
            self.positions[i].price = price;
        }
    }
    pub fn reinvest(&mut self, s: &str, ratio: D) -> (D, D) {
        let mut before = D::ZERO;
        let mut after = D::ZERO;
        if let Some(&i) = self.symbols.get(s) {
            let p = &mut self.positions[i];
            before = p.quantity;
            if p.quantity != D::ZERO {
                p.quantity = shares(mul(p.quantity, ratio));
                p.settled = shares(mul(p.settled, ratio));
                p.frozen = shares(mul(p.frozen, ratio));
            }
            after = p.quantity;
        }
        (before, after)
    }
    pub fn writeoff(&mut self, s: &str, time: i64) -> Result<Option<WriteOff>, String> {
        let Some(&i) = self.symbols.get(s) else {
            return Ok(None);
        };
        let p = &mut self.positions[i];
        if p.quantity == D::ZERO {
            return Ok(None);
        }
        if p.frozen != D::ZERO {
            return Err("退市减记前必须释放持仓委托".into());
        }
        let w = WriteOff {
            symbol: s.into(),
            timestamp: time,
            quantity: p.quantity,
            price: p.price,
            market_loss: money(mul(p.price, p.quantity)),
            cost_loss: p.cost,
        };
        self.realized -= p.cost;
        p.quantity = D::ZERO;
        p.settled = D::ZERO;
        p.frozen = D::ZERO;
        p.cost = D::ZERO;
        p.price = D::ZERO;
        self.writeoffs.push(w.clone());
        Ok(Some(w))
    }
}

impl Account {
    /// Compact financial summary; positions are already stored in each day's session.
    pub fn report_summary(&self) -> serde_json::Value {
        let snapshot = crate::valuation::SessionSnapshot::capture(String::new(), self);
        let unrealized = snapshot.positions.iter().fold(D::ZERO, |sum, p| {
            context28(sum + context28(money(mul(p.price, p.quantity)) - p.cost))
        });
        serde_json::json!({
            "initial_cash": self.initial.to_string(), "cash": self.cash.to_string(),
            "available_cash": self.available().to_string(), "frozen_cash": self.frozen.to_string(),
            "market_value": snapshot.market_value.to_string(), "equity": snapshot.equity.to_string(),
            "net_value": div(snapshot.equity, self.initial).to_string(),
            "realized_pnl": self.realized.to_string(), "unrealized_pnl": unrealized.to_string(),
            "total_pnl": snapshot.total_pnl.to_string(), "total_fees": self.total_fees.to_string()
        })
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;
    #[test]
    fn account_report_uses_ledger_cash_cost_fees_and_fractional_mark() {
        let mut account = Account::new(dec("10000").unwrap(), [D::ZERO; 4]).unwrap();
        account.cash = dec("8990").unwrap();
        account.frozen = dec("200").unwrap();
        account.total_fees = dec("10").unwrap();
        account.realized = dec("-10").unwrap();
        let i = account.ensure_position("TEST");
        account.positions[i] = Position {
            symbol: "TEST".into(),
            quantity: dec("100.5").unwrap(),
            cost: dec("1000").unwrap(),
            price: dec("11.12345").unwrap(),
            ..Position::default()
        };
        let r = account.report_summary();
        for (key, value) in [
            ("initial_cash", "10000"),
            ("available_cash", "8790"),
            ("frozen_cash", "200"),
            ("market_value", "1117.91"),
            ("equity", "10107.91"),
            ("unrealized_pnl", "117.91"),
            ("total_pnl", "107.91"),
            ("total_fees", "10"),
            ("realized_pnl", "-10"),
            ("net_value", "1.010791"),
        ] {
            assert_eq!(
                dec(r[key].as_str().unwrap()).unwrap(),
                dec(value).unwrap(),
                "{key}"
            );
        }
    }
}
