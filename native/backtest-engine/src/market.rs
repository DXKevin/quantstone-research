//! Daily market store. Native SDK callers pass Arrow batches directly.
use crate::models::{dec, div, mul, D};
use arrow::{
    array::Array, ipc::reader::StreamReader, record_batch::RecordBatch,
    util::display::array_value_to_string,
};
use std::{
    collections::{BTreeMap, HashMap},
    io::Cursor,
};
type Result<T> = std::result::Result<T, String>;
fn error(s: impl ToString) -> String {
    s.to_string()
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Row {
    day: String,
    values: Vec<Option<String>>,
}
// Returned prices are strings: no binary floating-point financial arithmetic.
pub type Output = (String, Vec<Option<String>>);
#[derive(serde::Serialize, serde::Deserialize)]
pub struct DailyMarket {
    rows: HashMap<String, Vec<Row>>,
    start: String,
}
fn decode(data: &[u8]) -> Result<Vec<RecordBatch>> {
    StreamReader::try_new(Cursor::new(data), None)
        .map_err(error)?
        .map(|batch| batch.map_err(error))
        .collect()
}
fn read(batches: &[RecordBatch], names: &[&str]) -> Result<Vec<Vec<Option<String>>>> {
    let mut output = Vec::new();
    for batch in batches {
        let arrays = names
            .iter()
            .map(|n| {
                batch
                    .column_by_name(n)
                    .ok_or_else(|| error(format!("缺少行情字段 {n}")))
            })
            .collect::<Result<Vec<_>>>()?;
        for i in 0..batch.num_rows() {
            output.push(
                arrays
                    .iter()
                    .map(|a| {
                        if a.is_null(i) {
                            Ok(None)
                        } else {
                            array_value_to_string(a.as_ref(), i)
                                .map(Some)
                                .map_err(error)
                        }
                    })
                    .collect::<Result<_>>()?,
            );
        }
    }
    Ok(output)
}
fn required(v: &Option<String>) -> Result<&str> {
    v.as_deref().ok_or_else(|| error("行情必填字段为空"))
}
impl DailyMarket {
    pub fn new(daily: &[u8], limits: &[u8], factors: &[u8], start: String) -> Result<Self> {
        Self::from_batches(&decode(daily)?, &decode(limits)?, &decode(factors)?, start)
    }
    /// Consume SDK Arrow tables without an intermediate IPC encode/decode.
    /// The inputs are borrowed; financial values retain the existing decimal rules.
    pub fn from_batches(
        daily: &[RecordBatch],
        limits: &[RecordBatch],
        factors: &[RecordBatch],
        start: String,
    ) -> Result<Self> {
        let mut ls = HashMap::new();
        for r in read(limits, &["ts_code", "trade_date", "up_limit", "down_limit"])? {
            ls.insert(
                (required(&r[0])?.to_owned(), required(&r[1])?.to_owned()),
                (r[2].clone(), r[3].clone()),
            );
        }
        let mut fs = HashMap::new();
        for r in read(factors, &["ts_code", "trade_date", "adj_factor"])? {
            fs.insert(
                (required(&r[0])?.to_owned(), required(&r[1])?.to_owned()),
                r[2].clone(),
            );
        }
        let mut grouped: BTreeMap<String, Vec<Vec<Option<String>>>> = BTreeMap::new();
        for mut r in read(
            daily,
            &[
                "ts_code",
                "trade_date",
                "open",
                "high",
                "low",
                "close",
                "vol",
                "amount",
            ],
        )? {
            let symbol = required(&r.remove(0))?.to_owned();
            grouped.entry(symbol).or_default().push(r);
        }
        let mut rows = HashMap::new();
        for (symbol, mut raw) in grouped {
            raw.sort_by(|a, b| a[0].cmp(&b[0]));
            let mut out = Vec::new();
            let mut last: Option<String> = None;
            for r in raw {
                let day = required(&r[0])?.to_owned();
                let key = (symbol.clone(), day.clone());
                let factor = fs.get(&key).cloned().flatten();
                let ratio = match (&factor, &last) {
                    (Some(a), Some(b)) if day >= start => match (dec(a), dec(b)) {
                        (Ok(a), Ok(b)) if a > D::ZERO && b > D::ZERO => Some(div(a, b).to_string()),
                        _ => None,
                    },
                    _ => Some("1".into()),
                };
                if factor.is_some() {
                    last = factor.clone();
                }
                let (up, down) = ls.get(&key).cloned().unwrap_or_default();
                // Keep malformed unused securities isolated; validate only on strategy use.
                let vwap = match (&r[5], &r[6]) {
                    (Some(v), Some(a)) => match (dec(v), dec(a)) {
                        (Ok(v), Ok(a)) if v > D::ZERO && a > D::ZERO => {
                            Some(div(mul(a, D::from(10)), v).to_string())
                        }
                        _ => None,
                    },
                    _ => None,
                };
                out.push(Row {
                    day,
                    values: vec![
                        r[1].clone(),
                        r[2].clone(),
                        r[3].clone(),
                        r[4].clone(),
                        r[5].clone(),
                        up,
                        down,
                        ratio,
                        vwap,
                        factor,
                    ],
                });
            }
            rows.insert(symbol, out);
        }
        Ok(Self { rows, start })
    }
    pub fn seed_factors(
        &mut self,
        mut seed: HashMap<String, (String, String)>,
    ) -> HashMap<String, (String, String)> {
        for (symbol, rows) in &mut self.rows {
            if let Some(first) = rows.first_mut() {
                if let Some((day, factor)) = seed.get(symbol) {
                    if day < &first.day && first.day >= self.start {
                        first.values[7] = first.values[9].as_ref().and_then(|value| {
                            match (dec(value), dec(factor)) {
                                (Ok(a), Ok(b)) if a > D::ZERO && b > D::ZERO => {
                                    Some(div(a, b).to_string())
                                }
                                _ => None,
                            }
                        });
                    }
                }
            }
            if let Some(last) = rows.iter().rev().find(|r| r.values[9].is_some()) {
                if seed.get(symbol).is_none_or(|(day, _)| day < &last.day) {
                    seed.insert(
                        symbol.clone(),
                        (last.day.clone(), last.values[9].clone().unwrap()),
                    );
                }
            }
        }
        seed
    }
    pub fn validate(&self, symbol: &str) -> Result<()> {
        if let Some(rows) = self.rows.get(symbol) {
            let mut previous = "";
            for r in rows {
                if r.day == previous {
                    return Err(error("行情存在重复 K 线"));
                }
                previous = &r.day;
                let n = |i: usize| dec(required(&r.values[i])?).map_err(error);
                let (o, h, l, c, v) = (n(0)?, n(1)?, n(2)?, n(3)?, n(4)?);
                if l <= D::ZERO || h < o.max(c) || l > o.min(c) || v < D::ZERO {
                    return Err(error(format!("{symbol} {} 非法OHLC或成交量", r.day)));
                }
                if r.day >= self.start {
                    if r.values[9].is_none() {
                        return Err(error(format!("缺少复权因子：{symbol} {}", r.day)));
                    }
                    if r.values[5].is_none() || r.values[6].is_none() {
                        return Err(error(format!("缺少涨跌停价格：{symbol} {}", r.day)));
                    }
                    if n(5)? < n(6)? || n(6)? <= D::ZERO {
                        return Err(error("非法涨跌停价格"));
                    }
                }
                if n(7)? <= D::ZERO {
                    return Err(error("复权比例必须大于零"));
                }
            }
        }
        Ok(())
    }
    pub fn has_day(&self, day: &str) -> bool {
        self.rows
            .values()
            .any(|rows| rows.binary_search_by(|r| r.day.as_str().cmp(day)).is_ok())
    }
    pub fn bar(&self, symbol: &str, day: &str) -> Option<Output> {
        let rows = self.rows.get(symbol)?;
        let i = rows.binary_search_by(|r| r.day.as_str().cmp(day)).ok()?;
        Some((rows[i].day.clone(), rows[i].values[..9].to_vec()))
    }
    pub fn history(&self, symbol: &str, day: &str, include_day: bool, count: usize) -> Vec<Output> {
        let Some(rows) = self.rows.get(symbol) else {
            return vec![];
        };
        let end = rows.partition_point(|r| r.day.as_str() < day || (include_day && r.day == day));
        rows[end.saturating_sub(count)..end]
            .iter()
            .map(|r| (r.day.clone(), r.values[..9].to_vec()))
            .collect()
    }
    pub fn adjustments(&self, symbols: Vec<String>, day: &str) -> Vec<(String, String)> {
        symbols
            .into_iter()
            .filter_map(|s| {
                let rows = self.rows.get(&s)?;
                let index = rows.binary_search_by(|r| r.day.as_str().cmp(&day)).ok()?;
                let v = rows[index].values[7].as_ref()?;
                if dec(v).ok()? != D::ONE {
                    Some((s, v.clone()))
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn dump(&self) -> Result<Vec<u8>> {
        bincode::serialize(self).map_err(error)
    }
    pub fn restore(data: &[u8]) -> Result<Self> {
        bincode::deserialize(data).map_err(error)
    }
    pub fn extend(&mut self, other: &DailyMarket, after: &str) {
        for (symbol, rows) in &other.rows {
            let dest = self.rows.entry(symbol.clone()).or_default();
            dest.extend(rows.iter().filter(|r| r.day.as_str() > after).cloned());
            dest.sort_by(|a, b| a.day.cmp(&b.day));
            dest.dedup_by(|a, b| a.day == b.day);
        }
    }
    pub fn row_count(&self) -> usize {
        self.rows.values().map(Vec::len).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vwap_precision_matches_decimal() {
        assert_eq!(
            div(
                mul(dec("1270022.062").unwrap(), D::from(10)),
                dec("808407.27").unwrap()
            )
            .to_string(),
            "15.71017615910356669602934175"
        );
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;
    #[test]
    fn adjustment_seed_survives_an_empty_suspension_month() {
        let seed = HashMap::from([("A".to_owned(), ("2026-01-29".to_owned(), "1".to_owned()))]);
        let mut feb = DailyMarket {
            rows: HashMap::new(),
            start: "2026-01-01".into(),
        };
        let mut values = vec![None; 10];
        values[7] = Some("1".into());
        values[9] = Some("1.2".into());
        let mut march = DailyMarket {
            rows: HashMap::from([(
                "A".to_owned(),
                vec![Row {
                    day: "2026-03-02".into(),
                    values,
                }],
            )]),
            start: "2026-01-01".into(),
        };
        let result = march.seed_factors(feb.seed_factors(seed));
        assert_eq!(march.rows["A"][0].values[7].as_deref(), Some("1.2"));
        assert_eq!(result["A"], ("2026-03-02".to_owned(), "1.2".to_owned()));
    }
}
