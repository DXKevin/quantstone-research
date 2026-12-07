//! Compatibility boundary for existing Python workers. No market business logic.
use crate::market::{DailyMarket as Store, Output};
use pyo3::{exceptions::PyValueError, prelude::*, types::PyBytes};
use std::collections::HashMap;

#[pyclass]
pub struct DailyMarket {
    inner: Store,
}
#[pymethods]
impl DailyMarket {
    #[new]
    fn new(daily: &[u8], limits: &[u8], factors: &[u8], start: String) -> PyResult<Self> {
        Ok(Self {
            inner: Store::new(daily, limits, factors, start).map_err(PyValueError::new_err)?,
        })
    }
    fn seed_factors(
        &mut self,
        seed: HashMap<String, (String, String)>,
    ) -> HashMap<String, (String, String)> {
        self.inner.seed_factors(seed)
    }
    fn validate(&self, symbol: &str) -> PyResult<()> {
        self.inner.validate(symbol).map_err(PyValueError::new_err)
    }
    fn bar(&self, symbol: &str, day: &str) -> Option<Output> {
        self.inner.bar(symbol, day)
    }
    fn history(&self, symbol: &str, day: &str, include_day: bool, count: usize) -> Vec<Output> {
        self.inner.history(symbol, day, include_day, count)
    }
    fn adjustments(&self, symbols: Vec<String>, day: &str) -> Vec<(String, String)> {
        self.inner.adjustments(symbols, day)
    }
    fn dump<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyBytes>> {
        Ok(PyBytes::new(
            py,
            &self.inner.dump().map_err(PyValueError::new_err)?,
        ))
    }
    #[staticmethod]
    fn restore(data: &[u8]) -> PyResult<Self> {
        Ok(Self {
            inner: Store::restore(data).map_err(PyValueError::new_err)?,
        })
    }
    fn extend(&mut self, other: &DailyMarket, after: &str) {
        self.inner.extend(&other.inner, after);
    }
    fn replay(&self, py: Python<'_>, days: Vec<String>, callback: Py<PyAny>) -> PyResult<()> {
        // Existing worker lifecycle; the native strategy executor will not use this adapter.
        for (index, day) in days.iter().enumerate() {
            for phase in 0..5usize {
                py.check_signals()?;
                callback.call1(py, (day, index, phase))?;
            }
        }
        Ok(())
    }
    fn row_count(&self) -> usize {
        self.inner.row_count()
    }
}
