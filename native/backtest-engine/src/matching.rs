//! Order lifecycle and execution rules, entirely in Rust. No Python accounting calls.
use crate::{account::Account, models::*};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
#[derive(Serialize, Deserialize)]
pub struct Exchange {
    pub account: Account,
    pub active: BTreeMap<u64, Order>,
    pub next_order: u64,
    pub next_fill: u64,
    pub events: Vec<Event>,
    #[serde(default)]
    pub audit: crate::audit::Audit,
}
impl Exchange {
    pub fn new(account: Account) -> Self {
        Self {
            account,
            active: BTreeMap::new(),
            next_order: 1,
            next_fill: 1,
            events: vec![],
            audit: crate::audit::Audit::default(),
        }
    }
    fn emit(&mut self, event: Event) {
        self.audit.record(&event);
        self.events.push(event);
    }
    pub fn submit(&mut self, mut o: Order, late_vwap: bool) -> u64 {
        o.id = self.next_order;
        self.next_order += 1;
        let err = self
            .validate(&o, late_vwap)
            .and_then(|_| self.account.reserve(&o));
        if let Err(e) = err {
            o.status = "rejected".into();
            o.reason = e;
        } else {
            self.active.insert(o.id, o.clone());
        }
        let id = o.id;
        self.emit(Event::Order(o));
        id
    }
    fn validate(&self, o: &Order, late_vwap: bool) -> Result<(), String> {
        if o.sizing == "fixed" && o.price_type == "vwap" && late_vwap {
            return Err("全天均价卖单必须在当日交易计划阶段提交，不能追溯全天成交".into());
        }
        if o.reference <= D::ZERO {
            return Err(if o.sizing == "fixed" {
                "无已知参考价，请先等待行情或提供限价"
            } else {
                "无已知参考价，请先等待行情"
            }
            .into());
        }
        if o.sizing == "fixed" {
            let (minimum, step) = crate::account::buy_lot(&o.symbol);
            if o.side == "buy" && (o.quantity < minimum || o.quantity % step != D::ZERO) {
                return Err(format!("买入数量至少 {minimum} 股，递增单位 {step} 股"));
            }
            if o.side == "sell"
                && (o.quantity < minimum || o.quantity % step != D::ZERO)
                && self
                    .account
                    .position(&o.symbol)
                    .is_none_or(|p| o.quantity != p.available())
            {
                return Err("零股卖出必须一次卖完可卖持仓".into());
            }
        }

        if o.sizing == "all_cash" && self.account.available() <= D::ZERO {
            return Err("没有可用资金".into());
        }
        Ok(())
    }
    pub fn finish(&mut self, id: u64, status: &str, reason: &str, time: i64) -> bool {
        if let Some(mut o) = self.active.remove(&id) {
            self.account.release(id);
            o.status = status.into();
            o.reason = reason.into();
            o.updated = time;
            self.emit(Event::Order(o));
            true
        } else {
            false
        }
    }
    pub fn cancel_symbol(&mut self, s: &str, reason: &str, time: i64) {
        let ids: Vec<_> = self
            .active
            .values()
            .filter(|o| o.symbol == s)
            .map(|o| o.id)
            .collect();
        for id in ids {
            self.finish(id, "cancelled", reason, time);
        }
    }
    pub fn expire(&mut self, time: i64, reason: &str) {
        let ids: Vec<_> = self.active.keys().copied().collect();
        for id in ids {
            self.finish(id, "expired", reason, time);
        }
    }
    pub fn execute(
        &mut self,
        bars: HashMap<String, Bar>,
        time: i64,
        kind: &str,
        missing: HashMap<String, String>,
    ) {
        if kind == "open" {
            for (s, b) in &bars {
                self.account.mark(s, b.open);
            }
        }
        let ids: Vec<_> = self
            .active
            .values()
            .filter(|o| o.price_type == kind && o.created <= time)
            .map(|o| o.id)
            .collect();
        for id in ids {
            let mut o = self.active[&id].clone();
            let Some(b) = bars.get(&o.symbol) else {
                self.finish(
                    id,
                    "expired",
                    missing
                        .get(&o.symbol)
                        .map(String::as_str)
                        .unwrap_or("本次执行缺少有效行情，委托不顺延"),
                    time,
                );
                continue;
            };
            if kind == "vwap" && (!b.daily || time != b.end) {
                continue;
            }
            let price = if kind == "open" { Some(b.open) } else { b.vwap };
            let Some(price) = price.filter(|_| kind != "vwap" || b.volume) else {
                self.finish(id, "rejected", "缺少有效全天成交均价或成交量", time);
                continue;
            };
            if let Some(limit) = o.limit {
                if o.side == "buy" && price > limit {
                    self.finish(id, "expired", "本次开盘价高于买入限价", time);
                    continue;
                }
                if o.side == "sell" && price < limit {
                    self.finish(id, "expired", "本次开盘价低于卖出限价", time);
                    continue;
                }
            }
            if o.side == "buy" && b.upper.is_some_and(|v| price >= v) {
                self.finish(id, "expired", "本次价格触及涨停，买入未成交", time);
                continue;
            }
            if o.side == "sell" && b.lower.is_some_and(|v| price <= v) {
                self.finish(id, "expired", "本次价格触及跌停，卖出未成交", time);
                continue;
            }
            if o.sizing != "fixed" {
                o.quantity = self.account.all_cash_quantity(&o, price);
                self.active.get_mut(&id).unwrap().quantity = o.quantity;
                if o.quantity == D::ZERO {
                    self.finish(id, "rejected", "可用资金不足以买入一手", time);
                    continue;
                }
            }
            if !self.account.can_pay(&o, price) {
                self.finish(id, "rejected", "开盘价格变化后资金不足", time);
                continue;
            }
            let fees = self.account.costs(&o.side, money(mul(price, o.quantity)));
            let realized = self.account.apply_fill(&o, price, fees);
            let f = Fill {
                id: self.next_fill,
                order: id,
                symbol: o.symbol.clone(),
                side: o.side.clone(),
                quantity: o.quantity,
                price,
                timestamp: time,
                fees,
                realized,
            };
            self.next_fill += 1;
            self.active.remove(&id);
            o.status = "filled".into();
            o.filled = o.quantity;
            o.updated = time;
            self.emit(Event::Order(o));
            self.emit(Event::Fill(f));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(s: &str) -> D {
        dec(s).unwrap()
    }
    fn exchange() -> Exchange {
        Exchange::new(
            Account::new(d("10000"), [d("0.0003"), d("5"), d("0.0005"), d("0.00001")]).unwrap(),
        )
    }
    fn order(side: &str, q: &str) -> Order {
        Order {
            id: 0,
            symbol: "000001.SZ".into(),
            side: side.into(),
            quantity: d(q),
            created: 0,
            reference: d("10"),
            limit: None,
            status: "accepted".into(),
            reason: String::new(),
            filled: D::ZERO,
            updated: 0,
            sizing: "fixed".into(),
            price_type: "open".into(),
            budget: None,
        }
    }
    fn bars(upper: Option<D>) -> HashMap<String, Bar> {
        HashMap::from([(
            "000001.SZ".into(),
            Bar {
                open: d("10"),
                vwap: Some(d("10.1")),
                upper,
                lower: Some(d("9")),
                volume: true,
                daily: true,
                end: 100,
            },
        )])
    }
    #[test]
    fn fills_t1_fees_and_exactly_once() {
        let mut e = exchange();
        e.submit(order("buy", "100"), false);
        assert_eq!(e.account.frozen, d("1005.01"));
        e.execute(bars(None), 1, "open", HashMap::new());
        assert_eq!(e.account.cash, d("8994.99"));
        assert_eq!(e.account.frozen, D::ZERO);
        e.execute(bars(None), 1, "open", HashMap::new());
        assert_eq!(e.next_fill, 2);
        e.submit(order("sell", "100"), false);
        assert!(e.active.is_empty());
        e.account.new_session();
        e.submit(order("sell", "100"), false);
        e.execute(bars(None), 1, "open", HashMap::new());
        assert_eq!(e.account.cash, d("9989.48"));
        assert_eq!(e.account.realized, d("-10.52"));
        assert_eq!(e.account.total_fees, d("10.52"));
    }
    #[test]
    fn limits_release_cash_and_vwap_timing() {
        let mut e = exchange();
        e.submit(order("buy", "100"), false);
        e.execute(bars(Some(d("10"))), 1, "open", HashMap::new());
        assert_eq!(e.account.cash, d("10000"));
        assert_eq!(e.account.frozen, D::ZERO);
        assert!(e.active.is_empty());
        e.submit(order("buy", "100"), false);
        e.execute(bars(None), 1, "open", HashMap::new());
        e.account.new_session();
        let mut sell = order("sell", "100");
        sell.price_type = "vwap".into();
        e.submit(sell, false);
        e.execute(bars(None), 99, "vwap", HashMap::new());
        assert_eq!(e.active.len(), 1);
        e.execute(bars(None), 100, "vwap", HashMap::new());
        assert!(e.active.is_empty());
        assert_eq!(e.account.cash, d("9999.47"));
    }
    #[test]
    fn fractional_reinvestment_and_delisting() {
        let mut e = exchange();
        e.submit(order("buy", "100"), false);
        e.execute(bars(None), 1, "open", HashMap::new());
        e.account.new_session();
        assert_eq!(
            e.account.reinvest("000001.SZ", d("1.0123456789")).1,
            d("101.234568")
        );
        let p = e.account.position("000001.SZ").unwrap();
        assert_eq!(p.cost, d("1005.01"));
        let w = e.account.writeoff("000001.SZ", 2).unwrap().unwrap();
        assert_eq!(w.cost_loss, d("1005.01"));
        assert_eq!(e.account.cash, d("8994.99"));
        assert_eq!(e.account.realized, d("-1005.01"));
        assert!(e.account.writeoff("000001.SZ", 3).unwrap().is_none());
    }
    #[test]
    fn star_quantity_minimum_budget_fees_and_t1() {
        let mut e = exchange();
        let mut buy = order("buy", "100");
        buy.symbol = "688001.SH".into();
        assert!(e.validate(&buy, false).is_err());
        buy.quantity = d("201");
        assert!(e.validate(&buy, false).is_ok());
        let mut budget = buy.clone();
        budget.sizing = "cash_budget".into();
        budget.budget = Some(d("2005"));
        assert_eq!(e.account.all_cash_quantity(&budget, d("10")), D::ZERO);
        budget.budget = Some(d("2015.02"));
        assert_eq!(e.account.all_cash_quantity(&budget, d("10")), d("201"));
        e.submit(buy.clone(), false);
        let mut market = bars(None);
        let bar = market.remove("000001.SZ").unwrap();
        market.insert(buy.symbol.clone(), bar);
        e.execute(market, 1, "open", HashMap::new());
        assert_eq!(e.account.position(&buy.symbol).unwrap().quantity, d("201"));
        let mut sell = buy.clone();
        sell.side = "sell".into();
        e.submit(sell.clone(), false);
        assert!(e.active.is_empty()); // Today's purchase remains locked by T+1.
        e.account.new_session();
        sell.quantity = d("100");
        assert!(e.validate(&sell, false).is_err());
        sell.quantity = d("201");
        assert!(e.validate(&sell, false).is_ok());
        let i = e.account.symbols[&buy.symbol];
        e.account.positions[i].quantity = d("99");
        e.account.positions[i].settled = d("99");
        sell.quantity = d("99");
        assert!(e.validate(&sell, false).is_ok());
        sell.quantity = d("98");
        assert!(e.validate(&sell, false).is_err());
        buy.symbol = "600001.SH".into();
        assert!(e.validate(&buy, false).is_err()); // Main board still uses 100-share lots.
    }
    #[test]
    fn decimal_half_up() {
        assert_eq!(money(d("1.005")), d("1.01"));
        assert_eq!(money(d("-1.005")), d("-1.01"));
        assert_eq!(shares(d("1.0000005")), d("1.000001"));
    }
}
