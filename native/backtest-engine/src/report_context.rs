//! Immutable report inputs supplied by a worker's SDK adapter, independent of
//! execution/account state. A missing benchmark is never synthesized.
use crate::models::{dec, div, D};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NameChange {
    pub ts_code: String,
    pub name: String,
    pub start_date: String,
    pub end_date: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Benchmark {
    pub symbol: String,
    pub base_date: String,
    pub base_close: String,
    pub closes: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportContext {
    pub schema_version: u8,
    pub start: String,
    pub end: String,
    pub datasets: Vec<String>,
    pub benchmark: Option<Benchmark>,
    pub names: Vec<NameChange>,
}
fn day(s: &str) -> Result<(), String> {
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| e.to_string())?;
    if d.to_string() != s {
        return Err("日期须为YYYY-MM-DD".into());
    }
    Ok(())
}
impl Benchmark {
    /// The caller supplies exchange-open dates, not just dates present in the
    /// benchmark table: this detects a missing last pre-start trading day.
    pub fn build(
        symbol: String,
        start: &str,
        calendar: &[String],
        closes: BTreeMap<String, String>,
    ) -> Result<Self, String> {
        day(start)?;
        for date in calendar {
            day(date)?;
        }
        let base = calendar
            .iter()
            .filter(|d| d.as_str() < start)
            .max()
            .ok_or("缺少开始日前交易日历")?;
        let close = closes
            .get(base)
            .ok_or("基准缺少回测开始前最后一个交易日收盘价")?
            .clone();
        let out = Self {
            symbol,
            base_date: base.clone(),
            base_close: close,
            closes,
        };
        out.validate()?;
        Ok(out)
    }
    fn validate(&self) -> Result<(), String> {
        day(&self.base_date)?;
        if self.symbol.trim().is_empty() || dec(&self.base_close)? <= D::ZERO {
            return Err("非法基准起点".into());
        }
        if self.closes.get(&self.base_date) != Some(&self.base_close) {
            return Err("基准起点与收盘价不一致".into());
        }
        for (date, close) in &self.closes {
            day(date)?;
            if dec(close)? <= D::ZERO {
                return Err(format!("{date} 基准收盘价必须为正"));
            }
        }
        Ok(())
    }
    pub fn net_value(&self, date: &str) -> Result<D, String> {
        day(date)?;
        if date <= self.base_date.as_str() {
            return Err("收益日期不在基准起点之后".into());
        }
        let (_, close) = self
            .closes
            .range(..=date.to_string())
            .next_back()
            .ok_or("无基准价格")?;
        Ok(div(dec(close)?, dec(&self.base_close)?))
    }
}
impl ReportContext {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("不支持的报告输入版本".into());
        }
        day(&self.start)?;
        day(&self.end)?;
        if self.start > self.end {
            return Err("起止日期颠倒".into());
        }
        if let Some(b) = &self.benchmark {
            b.validate()?;
            if b.base_date >= self.start {
                return Err("基准起点须早于开始日".into());
            }
        }
        for n in &self.names {
            day(&n.start_date)?;
            if let Some(end) = &n.end_date {
                day(end)?;
                if end < &n.start_date {
                    return Err("名称有效区间颠倒".into());
                }
            }
        }
        Ok(())
    }
    pub fn enrich_equity(&self, row: &mut Value) -> Result<(), String> {
        if let Some(b) = &self.benchmark {
            let date = row["date"].as_str().ok_or("净值缺少日期")?;
            let value = b.net_value(date)?;
            let nav = dec(row["net_value"].as_str().ok_or("净值须为十进制字符串")?)?;
            row["benchmark_net_value"] = Value::String(value.to_string());
            row["excess_net_value"] = Value::String(div(nav, value).to_string());
        }
        Ok(())
    }
}
/// Build once per index batch, rather than scanning all stocks for every fill.
pub struct Names(BTreeMap<String, Vec<NameChange>>);
impl Names {
    pub fn new(rows: &[NameChange]) -> Self {
        let mut map: BTreeMap<String, Vec<NameChange>> = BTreeMap::new();
        for row in rows {
            map.entry(row.ts_code.clone())
                .or_default()
                .push(row.clone());
        }
        for rows in map.values_mut() {
            rows.sort_by(|a, b| a.start_date.cmp(&b.start_date));
        }
        Self(map)
    }
    pub fn name(&self, symbol: &str, date: &str) -> Option<&str> {
        self.0
            .get(symbol)?
            .iter()
            .filter(|r| {
                r.start_date.as_str() <= date && r.end_date.as_deref().is_none_or(|end| date <= end)
            })
            .min_by(|a, b| b.start_date.cmp(&a.start_date))
            .map(|r| r.name.trim())
    }
    pub fn enrich_row(&self, row: &mut Value, date: &str) {
        if let Some(name) = row["symbol"].as_str().and_then(|s| self.name(s, date)) {
            if !name.is_empty() {
                row["name"] = Value::String(name.into());
            }
        }
    }
    pub fn enrich_log(&self, row: &mut Value, fallback: &str) {
        let date = row["time"]
            .as_str()
            .and_then(|s| s.get(..10))
            .unwrap_or(fallback);
        let Some(message) = row["message"].as_str() else {
            return;
        };
        static CODE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let regex = CODE.get_or_init(|| regex::Regex::new(r"[0-9]{6}\.(?:SH|SZ)").unwrap());
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
        let mut text = String::new();
        let mut offset = 0;
        for m in regex.find_iter(message) {
            text.push_str(&message[offset..m.end()]);
            offset = m.end();
            if message[..m.start()].chars().next_back().is_some_and(word)
                || message[m.end()..].chars().next().is_some_and(word)
            {
                continue;
            }
            if let Some(name) = self.name(m.as_str(), date) {
                if !name.is_empty() && !message[m.end()..].trim_start().starts_with(name) {
                    text.push(' ');
                    text.push_str(name);
                }
            }
        }
        text.push_str(&message[offset..]);
        row["message"] = Value::String(text);
    }
}

impl ReportContext {
    /// New dates must use actual benchmark prices; the original base remains fixed.
    pub fn validate_extension(&self, previous: &Self, dates: &[String]) -> Result<(), String> {
        self.validate()?;
        previous.validate()?;
        if self.start != previous.start || self.end < previous.end {
            return Err("续跑报告区间不能倒退或改变起点".into());
        }
        match (&previous.benchmark, &self.benchmark) {
            (None, None) => {}
            (Some(old), Some(new))
                if old.symbol == new.symbol
                    && old.base_date == new.base_date
                    && dec(&old.base_close)? == dec(&new.base_close)? =>
            {
                for date in dates {
                    if !new.closes.contains_key(date) {
                        return Err(format!("{date} 基准尚未更新，不能推进报告"));
                    }
                }
            }
            _ => return Err("续跑不能更换基准或基准起点".into()),
        }
        for date in dates {
            day(date)?;
            if date < &self.start || date > &self.end {
                return Err("新增日期超出报告快照范围".into());
            }
        }
        Ok(())
    }
}
/// Only task-local immutable context references are accepted.
pub fn load_context(
    directory: &std::path::Path,
    reference: Option<&str>,
) -> Result<Option<ReportContext>, String> {
    let path = if let Some(reference) = reference {
        let name = reference
            .strip_prefix("report-contexts/")
            .and_then(|s| s.strip_suffix(".json"))
            .ok_or("非法报告快照引用")?;
        day(name)?;
        directory.join(reference)
    } else {
        directory.join("report-context.json")
    };
    if reference.is_none() && !path.exists() {
        return Ok(None);
    }
    let context: ReportContext =
        serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    context.validate()?;
    Ok(Some(context))
}
