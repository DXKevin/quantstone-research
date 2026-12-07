//! Typed Python compatibility boundary; bulk reports bypass Python dataclasses.
use crate::{account::Account, matching::Exchange, models::*};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBytes, PyDict, PyList},
};
use std::collections::HashMap;
fn err(e: String) -> PyErr {
    PyValueError::new_err(e)
}
fn fees(v: Vec<String>) -> PyResult<[D; 4]> {
    if v.len() != 4 {
        return Err(err("需要四个费用参数".into()));
    }
    let d: Vec<D> = v
        .iter()
        .map(|s| dec(s))
        .collect::<Result<_, _>>()
        .map_err(err)?;
    if d.iter().any(|x| *x < D::ZERO) {
        return Err(err("费用参数不得为负".into()));
    }
    Ok([d[0], d[1], d[2], d[3]])
}
fn order<'py>(py: Python<'py>, o: &Order) -> PyResult<Bound<'py, PyDict>> {
    // Construct compatibility objects only for requested records/events.
    let d = PyDict::new(py);
    d.set_item("id", format!("O{:06}", o.id))?;
    d.set_item("symbol", &o.symbol)?;
    d.set_item("side", &o.side)?;
    d.set_item("created_at", o.created)?;
    d.set_item("reference_price", o.reference.to_string())?;
    d.set_item("limit_price", o.limit.map(|v| v.to_string()))?;
    d.set_item("sizing", &o.sizing)?;
    d.set_item("price_type", &o.price_type)?;
    d.set_item("cash_budget", o.budget.map(|v| v.to_string()))?;
    d.set_item("quantity", o.quantity.to_string())?;
    d.set_item("status", &o.status)?;
    d.set_item("reason", &o.reason)?;
    d.set_item("filled_quantity", o.filled.to_string())?;
    d.set_item("updated_at", o.updated)?;
    Ok(d)
}
fn writeoff<'py>(py: Python<'py>, w: &WriteOff) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("symbol", &w.symbol)?;
    d.set_item("time", w.timestamp)?;
    d.set_item("quantity", w.quantity.to_string())?;
    d.set_item("last_price", w.price.to_string())?;
    d.set_item("market_value_loss", w.market_loss.to_string())?;
    d.set_item("cost_loss", w.cost_loss.to_string())?;
    d.set_item("recovery_value", "0")?;
    Ok(d)
}
fn fill<'py>(py: Python<'py>, f: &Fill) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("id", format!("F{:06}", f.id))?;
    d.set_item("order_id", format!("O{:06}", f.order))?;
    d.set_item("symbol", &f.symbol)?;
    d.set_item("side", &f.side)?;
    d.set_item("quantity", f.quantity.to_string())?;
    d.set_item("price", f.price.to_string())?;
    d.set_item("timestamp", f.timestamp)?;
    d.set_item("fees", f.fees.map(|v| v.to_string()))?;
    d.set_item("realized_pnl", f.realized.to_string())?;
    Ok(d)
}
#[pyclass]
pub struct Kernel {
    inner: Exchange,
}
#[pymethods]
impl Kernel {
    #[new]
    fn new(initial: &str, rates: Vec<String>) -> PyResult<Self> {
        Ok(Self {
            inner: Exchange::new(
                Account::new(dec(initial).map_err(err)?, fees(rates)?).map_err(err)?,
            ),
        })
    }
    fn set_fees(&mut self, rates: Vec<String>) -> PyResult<()> {
        self.inner.account.fees = fees(rates)?;
        Ok(())
    }
    fn new_session(&mut self) {
        self.inner.account.new_session();
    }
    fn submit(
        &mut self,
        row: (
            String,
            String,
            String,
            i64,
            String,
            Option<String>,
            String,
            String,
            Option<String>,
            bool,
        ),
    ) -> PyResult<String> {
        let (symbol, side, quantity, created, reference, limit, sizing, price_type, budget, late) =
            row;
        let o = Order {
            id: 0,
            symbol,
            side,
            quantity: dec(&quantity).map_err(err)?,
            created,
            reference: dec(&reference).map_err(err)?,
            limit: limit.map(|s| dec(&s)).transpose().map_err(err)?,
            status: "accepted".into(),
            reason: String::new(),
            filled: D::ZERO,
            updated: created,
            sizing,
            price_type,
            budget: budget.map(|s| dec(&s)).transpose().map_err(err)?,
        };
        Ok(format!("O{:06}", self.inner.submit(o, late)))
    }
    fn cancel(&mut self, id: u64, time: i64) -> bool {
        self.inner.finish(id, "cancelled", "策略撤单", time)
    }
    fn expire(&mut self, time: i64, reason: &str) {
        self.inner.expire(time, reason);
    }
    fn active(&self) -> Vec<u64> {
        self.inner.active.keys().copied().collect()
    }
    fn execute(
        &mut self,
        rows: Vec<(
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
            bool,
            i64,
        )>,
        time: i64,
        kind: &str,
        missing: HashMap<String, String>,
    ) -> PyResult<()> {
        let mut bars = HashMap::new();
        for (s, open, vwap, upper, lower, volume, daily, end) in rows {
            bars.insert(
                s,
                Bar {
                    open: dec(&open).map_err(err)?,
                    vwap: vwap.map(|v| dec(&v)).transpose().map_err(err)?,
                    upper: upper.map(|v| dec(&v)).transpose().map_err(err)?,
                    lower: lower.map(|v| dec(&v)).transpose().map_err(err)?,
                    volume,
                    daily,
                    end,
                },
            );
        }
        self.inner.execute(bars, time, kind, missing);
        Ok(())
    }
    fn reinvest(&mut self, symbol: &str, ratio: &str, time: i64) -> PyResult<(String, String)> {
        let ratio = dec(ratio).map_err(err)?;
        if ratio <= D::ZERO {
            return Err(err("复权比例必须大于零".into()));
        }
        self.inner
            .cancel_symbol(symbol, "公司行动生效，原委托已取消", time);
        let (a, b) = self.inner.account.reinvest(symbol, ratio);
        Ok((a.to_string(), b.to_string()))
    }
    fn write_off<'py>(
        &mut self,
        py: Python<'py>,
        symbol: &str,
        time: i64,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        self.inner
            .cancel_symbol(symbol, "已退市，委托取消并按零回收价值减记持仓", time);
        self.inner
            .account
            .writeoff(symbol, time)
            .map_err(err)?
            .as_ref()
            .map(|w| writeoff(py, w))
            .transpose()
    }
    fn mark(&mut self, rows: Vec<(String, String)>) -> PyResult<()> {
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(s, v)| dec(&v).map(|d| (s, d)))
            .collect::<Result<_, _>>()
            .map_err(err)?;
        for (s, v) in rows {
            self.inner.account.mark(&s, v);
        }
        Ok(())
    }
    fn position(&self, symbol: &str) -> Option<(String, String, String, String, String, String)> {
        self.inner.account.position(symbol).map(|p| {
            (
                p.symbol.clone(),
                p.quantity.to_string(),
                p.settled.to_string(),
                p.frozen.to_string(),
                p.cost.to_string(),
                p.price.to_string(),
            )
        })
    }
    fn held_symbols(&self) -> Vec<String> {
        self.inner
            .account
            .positions
            .iter()
            .filter(|p| p.quantity != D::ZERO)
            .map(|p| p.symbol.clone())
            .collect()
    }
    fn has_position(&self, symbol: &str) -> bool {
        self.inner
            .account
            .position(symbol)
            .is_some_and(|p| p.quantity > D::ZERO)
    }
    fn available_quantity(&self, symbol: &str) -> String {
        self.inner
            .account
            .position(symbol)
            .map_or(D::ZERO, |p| p.available())
            .to_string()
    }
    fn positions(&self) -> Vec<(String, String, String, String, String, String)> {
        self.inner
            .account
            .positions
            .iter()
            .filter(|p| p.quantity != D::ZERO)
            .map(|p| {
                (
                    p.symbol.clone(),
                    p.quantity.to_string(),
                    p.settled.to_string(),
                    p.frozen.to_string(),
                    p.cost.to_string(),
                    p.price.to_string(),
                )
            })
            .collect()
    }
    fn totals(&self) -> Vec<String> {
        let a = &self.inner.account;
        [
            a.initial,
            a.cash,
            a.available(),
            if a.reservations.is_empty() {
                D::ZERO
            } else {
                a.frozen
            },
            a.total_fees,
            a.realized,
        ]
        .iter()
        .map(|v| v.to_string())
        .collect()
    }
    fn writeoffs<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let l = PyList::empty(py);
        for w in &self.inner.account.writeoffs {
            l.append(writeoff(py, w)?)?;
        }
        Ok(l)
    }
    fn drain<'py>(&mut self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let l = PyList::empty(py);
        for e in &self.inner.events {
            match e {
                Event::Order(o) => l.append(("order", order(py, o)?))?,
                Event::Fill(f) => {
                    let d = fill(py, f)?;
                    l.append(("trade", d))?;
                }
            }
        }
        self.inner.events.clear();
        Ok(l)
    }
    fn order_count(&self) -> usize {
        self.inner.audit.orders.len()
    }
    fn fill_count(&self) -> usize {
        self.inner.audit.fills.len()
    }
    fn audit_order<'py>(&self, py: Python<'py>, id: u64) -> PyResult<Option<Bound<'py, PyDict>>> {
        self.inner
            .audit
            .orders
            .get(&id)
            .map(|o| order(py, o))
            .transpose()
    }
    fn audit_fill<'py>(
        &self,
        py: Python<'py>,
        index: usize,
    ) -> PyResult<Option<Bound<'py, PyDict>>> {
        self.inner
            .audit
            .fills
            .get(index)
            .map(|f| fill(py, f))
            .transpose()
    }
    fn trade_rows<'py>(
        &self,
        py: Python<'py>,
        start: usize,
        end: usize,
    ) -> PyResult<Bound<'py, PyBytes>> {
        Ok(PyBytes::new(
            py,
            &self
                .inner
                .audit
                .fill_report_bytes(start, end)
                .map_err(err)?,
        ))
    }
    fn record_session(&mut self, date: String) -> (String, String) {
        let (equity, net_value) = self.inner.record_session(date);
        (equity.to_string(), net_value.to_string())
    }

    fn session_count(&self) -> usize {
        self.inner.audit.sessions.len()
    }
    fn session_rows<'py>(
        &self,
        py: Python<'py>,
        start: usize,
        end: usize,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let rows = self
            .inner
            .audit
            .sessions
            .get(start..end)
            .ok_or_else(|| err("非法持仓区间".into()))?;
        let bytes = serde_json::to_vec(&crate::audit_report::Sessions(rows))
            .map_err(|e| err(e.to_string()))?;
        Ok(PyBytes::new(py, &bytes))
    }
    fn append_log(&mut self, time: String, message: String) {
        self.inner
            .audit
            .logs
            .push(crate::audit::LogRecord { time, message });
    }
    fn log_count(&self) -> usize {
        self.inner.audit.logs.len()
    }
    fn log_rows<'py>(
        &self,
        py: Python<'py>,
        start: usize,
        end: usize,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let rows = self
            .inner
            .audit
            .logs
            .get(start..end)
            .ok_or_else(|| err("非法日志区间".into()))?;
        let bytes = serde_json::to_vec(rows).map_err(|e| err(e.to_string()))?;
        Ok(PyBytes::new(py, &bytes))
    }
    fn audit_report<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        Ok(PyBytes::new(
            py,
            &self.inner.audit.report_bytes().map_err(err)?,
        ))
    }
    fn state_dump<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        Ok(PyBytes::new(py, &self.inner.state_bytes().map_err(err)?))
    }
    fn append_audit(&self, path: &str) -> PyResult<()> {
        self.inner.append_audit(path).map_err(err)
    }
    #[staticmethod]
    fn restore_section(state: &[u8], path: &str, offset: u64, length: u64) -> PyResult<Self> {
        Ok(Self {
            inner: Exchange::restore_audit_section(state, path, offset, length).map_err(err)?,
        })
    }
    fn dump<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        let v = serde_json::to_vec(&self.inner).map_err(|e| err(e.to_string()))?;
        Ok(PyBytes::new(py, &v))
    }
    #[staticmethod]
    fn restore(data: &[u8]) -> PyResult<Self> {
        Ok(Self {
            inner: serde_json::from_slice(data).map_err(|e| err(e.to_string()))?,
        })
    }
}
#[pymodule]
pub fn _backtest_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Kernel>()?;
    m.add_class::<crate::market_bindings::DailyMarket>()?;
    m.add("ABI_VERSION", 7)?;
    Ok(())
}
