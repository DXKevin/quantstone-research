use arrow::{array::Array, ipc::writer::StreamWriter, util::display::array_value_to_string};
use chrono::{Datelike, Duration, NaiveDate};
use quantstone_backtest_engine::checkpoint::CheckpointMarket;
use quantstone_backtest_engine::{market::DailyMarket, runner::*};
use quantstone_sdk::{QuantStoneClient, ReadOptions, Table};
use std::sync::Mutex;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::PathBuf,
    time::Instant,
};
fn err(e: impl ToString) -> String {
    e.to_string()
}
pub(crate) fn rows(t: &Table) -> Result<Vec<HashMap<String, String>>> {
    let mut out = vec![];
    for b in t.batches() {
        for i in 0..b.num_rows() {
            let mut r = HashMap::new();
            for (f, a) in b.schema().fields().iter().zip(b.columns()) {
                if !a.is_null(i) {
                    r.insert(
                        f.name().clone(),
                        array_value_to_string(a.as_ref(), i).map_err(err)?,
                    );
                }
            }
            out.push(r);
        }
    }
    Ok(out)
}
type Seed = HashMap<String, (String, String)>;
pub struct SdkDailyMarket {
    start: String,
    history_floor: String,
    last_day: String,
    latest_quotes: HashMap<String, quantstone_backtest_engine::market::Output>,
    before_seeds: BTreeMap<String, Seed>,
    restored_history: BTreeMap<String, Seed>,
    historical_cache: Mutex<BTreeMap<String, DailyMarket>>,
    first_month: String,
    client: QuantStoneClient,
    chunks: BTreeMap<String, DailyMarket>,
    seed: HashMap<String, (String, String)>,
    validated: HashSet<(String, String)>,
    current: String,
    basic: HashMap<String, HashMap<String, String>>,
    stops: HashMap<(String, String), bool>,
    stop_intervals: HashMap<(String, String), Vec<String>>,
    end: String,
    cache: PathBuf,
    io_seconds: f64,
    minute_cache: HashMap<(String, String), Vec<MinuteBar>>,
    minute_calendar: Option<Vec<String>>,
    minute_floor: Option<String>,
}
impl SdkDailyMarket {
    pub fn open(start: &str, end: &str, cache: PathBuf) -> Result<Self> {
        for day in [start, end] {
            if NaiveDate::parse_from_str(day, "%Y-%m-%d")
                .map_err(err)?
                .to_string()
                != day
            {
                return Err("日期格式应为YYYY-MM-DD".into());
            }
        }
        if start > end {
            return Err("开始日期晚于结束日期".into());
        }
        let client = client()?;
        let basic = rows(
            &client
                .read("tushare.cn.stock.stock_basic", &ReadOptions::new())
                .map_err(err)?,
        )?
        .into_iter()
        .map(|r| Ok((r.get("ts_code").ok_or("缺少证券代码")?.clone(), r)))
        .collect::<Result<_>>()?;
        let suspend = rows(
            &client
                .read(
                    "tushare.cn.stock.suspend_d",
                    &ReadOptions::new().start(start).end(end),
                )
                .map_err(err)?,
        )?;
        let mut grouped: HashMap<(String, String), Vec<_>> = HashMap::new();
        for row in suspend {
            grouped
                .entry((
                    row.get("ts_code").ok_or("缺少停牌证券代码")?.clone(),
                    row.get("trade_date").ok_or("缺少停牌日期")?.clone(),
                ))
                .or_default()
                .push(row);
        }
        let stop_intervals = grouped
            .iter()
            .map(|(key, records)| {
                (
                    key.clone(),
                    records
                        .iter()
                        .filter(|r| r.get("suspend_type").is_some_and(|s| s == "S"))
                        .filter_map(|r| {
                            r.get("suspend_timing")
                                .filter(|s| !s.trim().is_empty())
                                .cloned()
                        })
                        .collect(),
                )
            })
            .collect();
        let stops = grouped
            .into_iter()
            .map(|(key, records)| {
                let stopped: Vec<_> = records
                    .iter()
                    .filter(|r| r.get("suspend_type").is_some_and(|s| s == "S"))
                    .collect();
                let full = !stopped.is_empty()
                    && stopped
                        .iter()
                        .all(|r| r.get("suspend_timing").is_none_or(|s| s.is_empty()))
                    && !records
                        .iter()
                        .any(|r| r.get("suspend_type").is_some_and(|s| s == "R"));
                (key, full)
            })
            .collect();
        fs::create_dir_all(&cache).map_err(err)?;
        Ok(Self {
            stop_intervals,
            start: start.into(),
            history_floor: String::new(),
            last_day: String::new(),
            latest_quotes: HashMap::new(),
            before_seeds: BTreeMap::new(),
            restored_history: BTreeMap::new(),
            historical_cache: Mutex::new(BTreeMap::new()),
            first_month: String::new(),
            client,
            chunks: BTreeMap::new(),
            seed: HashMap::new(),
            validated: HashSet::new(),
            current: String::new(),
            basic,
            stops,
            end: end.into(),
            cache,
            io_seconds: 0.,
            minute_cache: HashMap::new(),
            minute_calendar: None,
            minute_floor: None,
        })
    }
    fn load_minutes(&mut self, symbol: &str, day: &str) -> Result<()> {
        let key = (symbol.to_owned(), day.to_owned());
        if self.minute_cache.contains_key(&key) {
            return Ok(());
        }
        let table = self.read(
            "tb_sbkj2077.cn.stock.minute_1m",
            &ReadOptions::new()
                .start(day)
                .end(day)
                .filter("ts_code", symbol),
        )?;
        let mut result = vec![];
        for row in rows(&table)? {
            let stamp_value = row
                .get("bar_time")
                .ok_or("分钟行情缺少bar_time")?
                .parse::<u32>()
                .map_err(err)?;
            if stamp_value == 93000 {
                continue;
            }
            let hour = stamp_value / 10000;
            let minute = stamp_value / 100 % 100;
            if stamp_value % 100 != 0
                || !((hour == 9 && minute > 30)
                    || (hour == 10)
                    || (hour == 11 && minute <= 30)
                    || (hour == 13 && minute > 0)
                    || (hour == 14)
                    || (hour == 15 && minute == 0))
            {
                return Err(format!("{symbol} {day} 非法分钟结束时间 {stamp_value}"));
            }
            let end = stamp(day, hour, minute)?;
            let number = |name: &str| {
                quantstone_backtest_engine::models::dec(
                    row.get(name).ok_or_else(|| format!("分钟行情缺少{name}"))?,
                )
            };
            let bar = MinuteBar {
                start: end - 60_000_000,
                end,
                open: number("open")?,
                high: number("high")?,
                low: number("low")?,
                close: number("close")?,
                volume: number("volume")? * quantstone_backtest_engine::models::D::from(100),
            };
            if bar.open <= quantstone_backtest_engine::models::D::ZERO
                || bar.close <= quantstone_backtest_engine::models::D::ZERO
                || bar.low <= quantstone_backtest_engine::models::D::ZERO
                || bar.high < bar.open.max(bar.close)
                || bar.low > bar.open.min(bar.close)
                || bar.volume < quantstone_backtest_engine::models::D::ZERO
            {
                return Err(format!("{symbol} {day} 非法分钟OHLC或成交量"));
            }
            result.push(bar);
        }
        result.sort_by_key(|b| b.start);
        if result.windows(2).any(|w| w[0].start == w[1].start) {
            return Err(format!("{symbol} {day} 分钟时间重复"));
        }
        self.minute_cache.insert(key, result);
        Ok(())
    }
    pub fn has_day(&self, day: &str) -> bool {
        self.chunks
            .get(&self.current)
            .is_some_and(|market| market.has_day(day))
    }
    pub fn io_seconds(&self) -> f64 {
        self.io_seconds
    }

    fn read(&self, dataset: &str, options: &ReadOptions) -> Result<Table> {
        self.client.read(dataset, options).map_err(err)
    }
    fn batches(
        &self,
        dataset: &str,
        first: &str,
        last: &str,
    ) -> Result<Vec<arrow::record_batch::RecordBatch>> {
        let file = self.cache.join(format!("{dataset}-{first}-{last}.arrow"));
        if file.exists() {
            return arrow::ipc::reader::StreamReader::try_new(
                std::fs::File::open(file).map_err(err)?,
                None,
            )
            .map_err(err)?
            .map(|b| b.map_err(err))
            .collect();
        }
        let table = self.read(dataset, &ReadOptions::new().start(first).end(last))?;
        let pending = file.with_extension("arrow.pending");
        {
            let mut writer = StreamWriter::try_new(
                std::fs::File::create(&pending).map_err(err)?,
                table.schema(),
            )
            .map_err(err)?;
            for batch in table.batches() {
                writer.write(batch).map_err(err)?;
            }
            writer.finish().map_err(err)?;
        }
        fs::rename(pending, file).map_err(err)?;
        Ok(table.into_batches())
    }
    fn load_month(&self, month: &str, before: &Seed) -> Result<DailyMarket> {
        let d = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").map_err(err)?;
        let first = if month == self.first_month {
            d - Duration::days(45)
        } else {
            d
        };
        let next = if d.month() == 12 {
            NaiveDate::from_ymd_opt(d.year() + 1, 1, 1).unwrap()
        } else {
            d.with_month(d.month() + 1).unwrap()
        };
        let last = (next - Duration::days(1)).to_string().min(self.end.clone());
        let datasets = ["daily", "stk_limit", "adj_factor"];
        let data = std::thread::scope(|s| {
            let handles: Vec<_> = datasets
                .iter()
                .map(|n| {
                    let first = first.to_string();
                    let last = &last;
                    s.spawn(move || self.batches(&format!("tushare.cn.stock.{n}"), &first, last))
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().map_err(|_| "data thread failed".to_string())?)
                .collect::<Result<Vec<_>>>()
        })?;
        let mut m = DailyMarket::from_batches(&data[0], &data[1], &data[2], self.start.clone())?;
        m.seed_factors(before.clone());
        Ok(m)
    }
}
impl MarketData for SdkDailyMarket {
    fn minute_bar(&mut self, symbol: &str, day: &str, start: i64) -> Result<Option<MinuteBar>> {
        if matches!(
            self.validate(symbol, day)?,
            Status::Suspended | Status::MissingQuote
        ) {
            return Ok(None);
        }
        self.load_minutes(symbol, day)?;
        let bars = &self.minute_cache[&(symbol.into(), day.into())];
        let found = bars
            .binary_search_by_key(&start, |b| b.start)
            .ok()
            .map(|i| bars[i].clone());
        if found.is_none() {
            let intervals = self
                .stop_intervals
                .get(&(symbol.into(), day.into()))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if suspension_covers(intervals, day, start, start + 60_000_000)? {
                return Ok(None);
            }
            return Err(format!(
                "{symbol} {day} 分钟行情缺失，且没有覆盖该分钟的停牌依据"
            ));
        }
        Ok(found)
    }
    fn minute_history(
        &mut self,
        symbol: &str,
        before: i64,
        count: usize,
    ) -> Result<Vec<MinuteBar>> {
        if count == 0 {
            return Ok(vec![]);
        }
        if self.minute_floor.is_none() {
            let coverage = self
                .client
                .coverage("tb_sbkj2077.cn.stock.minute_1m")
                .map_err(err)?;
            self.minute_floor = Some(
                coverage["first_partition"]
                    .as_str()
                    .ok_or("分钟数据缺少覆盖起始日期")?
                    .to_owned(),
            );
        }
        if self.minute_calendar.is_none() {
            let mut calendar = rows(&self.read(
                "tushare.cn.stock.trade_cal",
                &ReadOptions::new().filter("exchange", "SSE"),
            )?)?
            .into_iter()
            .filter(|r| r.get("is_open").is_some_and(|v| v == "1" || v == "true"))
            .filter_map(|r| r.get("cal_date").cloned())
            .collect::<Vec<_>>();
            calendar.sort();
            calendar.dedup();
            self.minute_calendar = Some(calendar);
        }
        let day = chrono::DateTime::from_timestamp_micros(before)
            .ok_or("非法时间")?
            .with_timezone(&chrono::FixedOffset::east_opt(28800).unwrap())
            .date_naive()
            .to_string();
        let listing = self
            .basic
            .get(symbol)
            .and_then(|r| r.get("list_date"))
            .cloned()
            .ok_or("缺少上市日期")?;
        let days = self
            .minute_calendar
            .as_ref()
            .unwrap()
            .iter()
            .rev()
            .filter(|d| {
                **d <= day && **d >= listing && d.as_str() >= self.minute_floor.as_deref().unwrap()
            })
            .cloned()
            .collect::<Vec<_>>();
        let mut out = vec![];
        for d in days {
            self.load_minutes(symbol, &d)?;
            for b in self.minute_cache[&(symbol.into(), d)]
                .iter()
                .rev()
                .filter(|b| b.end <= before)
            {
                out.push(b.clone());
                if out.len() == count {
                    out.reverse();
                    return Ok(out);
                }
            }
        }
        out.reverse();
        Ok(out)
    }

    fn prepare(&mut self, day: &str) -> Result<()> {
        if day < self.start.as_str() || day > self.end.as_str() {
            return Err("行情日期超出运行区间".into());
        }
        NaiveDate::parse_from_str(day, "%Y-%m-%d").map_err(err)?;
        self.last_day = day.into();
        let month = day[..7].to_string();
        if self.chunks.contains_key(&month) {
            self.current = month;
            return Ok(());
        }
        let t = Instant::now();
        if self.first_month.is_empty() {
            self.first_month = month.clone();
        }
        let before = self
            .restored_history
            .get(&month)
            .cloned()
            .unwrap_or_else(|| self.seed.clone());
        let mut m = self.load_month(&month, &before)?;
        self.before_seeds.insert(month.clone(), before);
        self.seed = m.seed_factors(std::mem::take(&mut self.seed));
        self.chunks.insert(month.clone(), m);
        self.current = month;
        self.io_seconds += t.elapsed().as_secs_f64();
        Ok(())
    }
    fn bar(&self, s: &str, day: &str) -> Result<Option<DailyBar>> {
        self.chunks
            .get(&self.current)
            .ok_or("行情尚未准备")?
            .bar(s, day)
            .map(DailyBar::from_output)
            .transpose()
    }
    fn history(&self, s: &str, day: &str, include: bool, count: usize) -> Result<Vec<DailyBar>> {
        let mut out = BTreeMap::new();
        if let Some(row) = self.latest_quotes.get(s) {
            if row.0.as_str() < day || (include && row.0 == day) {
                out.insert(row.0.clone(), row.clone());
            }
        }
        for (month, m) in self.chunks.iter().rev() {
            if month.as_str() > &day[..7] {
                continue;
            }
            for row in m.history(s, day, include, count) {
                out.entry(row.0.clone()).or_insert(row);
            }
            if out.len() >= count {
                break;
            }
        }
        if out.len() < count
            && !(count == 1 && !self.history_floor.is_empty() && day > self.history_floor.as_str())
        {
            for (month, before) in self.restored_history.iter().rev() {
                if month.as_str() > &day[..7] || self.chunks.contains_key(month) {
                    continue;
                }
                let mut cache = self.historical_cache.lock().map_err(err)?;
                if !cache.contains_key(month) {
                    cache.insert(month.clone(), self.load_month(month, before)?);
                }
                for row in cache[month].history(s, day, include, count) {
                    out.entry(row.0.clone()).or_insert(row);
                }
                if out.len() >= count {
                    break;
                }
            }
        }
        // Longer lookbacks fetch older months only when requested, stopping at listing.
        if out.len() < count {
            let listed = self
                .basic
                .get(s)
                .and_then(|r| r.get("list_date"))
                .ok_or("缺少上市日期")?;
            let first = self.first_month.as_str();
            let mut month =
                NaiveDate::parse_from_str(&format!("{first}-01"), "%Y-%m-%d").map_err(err)?;
            while out.len() < count && month.to_string().as_str() > listed.as_str() {
                month = (month - Duration::days(1)).with_day(1).ok_or("非法月份")?;
                let key = month.format("%Y-%m").to_string();
                let mut cache = self.historical_cache.lock().map_err(err)?;
                if !cache.contains_key(&key) {
                    cache.insert(key.clone(), self.load_month(&key, &Seed::new())?);
                }
                for row in cache[&key].history(s, day, include, count) {
                    out.entry(row.0.clone()).or_insert(row);
                }
            }
        }
        let skip = out.len().saturating_sub(count);
        out.into_values()
            .skip(skip)
            .map(DailyBar::from_output)
            .collect()
    }
    fn validate(&mut self, s: &str, day: &str) -> Result<Status> {
        let b = self.basic.get(s).ok_or(format!("missing listing {s}"))?;
        let list = b.get("list_date").ok_or(format!("missing list date {s}"))?;
        if b.get("delist_date")
            .is_some_and(|d| !d.is_empty() && day >= d.as_str())
        {
            return Ok(Status::Delisted);
        }
        if day < list.as_str() {
            return Ok(Status::Inactive);
        }
        if self.validated.insert((self.current.clone(), s.into())) {
            self.chunks[&self.current].validate(s)?;
        }
        let halt = self
            .stops
            .get(&(s.into(), day.into()))
            .copied()
            .unwrap_or(false);
        match (self.bar(s, day)?.is_some(), halt) {
            (true, false) => Ok(Status::Trading),
            (false, true) => Ok(Status::Suspended),
            (false, false) => Ok(Status::MissingQuote),
            _ => Err(format!("{s} {day} daily/suspension inconsistency")),
        }
    }
}
impl CheckpointMarket for SdkDailyMarket {
    type State = (
        BTreeMap<String, Seed>,
        Seed,
        String,
        HashMap<String, quantstone_backtest_engine::market::Output>,
        String,
    );
    fn checkpoint_state(&self) -> Result<Self::State> {
        let mut quotes = self.latest_quotes.clone();
        for symbol in self.seed.keys() {
            for m in self.chunks.values().rev() {
                if let Some(row) = m.history(symbol, &self.last_day, true, 1).pop() {
                    if quotes.get(symbol).is_none_or(|old| old.0 < row.0) {
                        quotes.insert(symbol.clone(), row);
                    }
                    break;
                }
            }
        }
        Ok((
            self.before_seeds.clone(),
            self.seed.clone(),
            self.first_month.clone(),
            quotes,
            self.last_day.clone(),
        ))
    }
    fn restore_state(&mut self, state: Self::State, _: &str) -> Result<()> {
        self.chunks.clear();
        self.validated.clear();
        self.current.clear();
        self.before_seeds = state.0.clone();
        self.restored_history = state.0;
        self.seed = state.1;
        self.first_month = state.2;
        self.latest_quotes = state.3;
        self.last_day = state.4;
        self.history_floor = self.last_day.clone();
        self.historical_cache.lock().map_err(err)?.clear();
        Ok(())
    }
}

pub(crate) fn client() -> Result<QuantStoneClient> {
    QuantStoneClient::with_timeout(
        &std::env::var("QUANTSTONE_API_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:5173/api/v1".into()),
        std::time::Duration::from_secs(120),
    )
    .map_err(err)
}

fn suspension_covers(records: &[String], day: &str, start: i64, end: i64) -> Result<bool> {
    use chrono::Timelike;
    let mut intervals = vec![];
    for record in records {
        for interval in record.split([',', ';', '，', '；']) {
            let interval = interval.trim();
            let (left, right) = interval
                .split_once('-')
                .ok_or_else(|| format!("无法解析停牌时段：{record}"))?;
            let parse = |value: &str| -> Result<i64> {
                let t = chrono::NaiveTime::parse_from_str(value.trim(), "%H:%M:%S")
                    .or_else(|_| chrono::NaiveTime::parse_from_str(value.trim(), "%H:%M"))
                    .map_err(|_| format!("无法解析停牌时段：{record}"))?;
                Ok(stamp(day, t.hour(), t.minute())? + t.second() as i64 * 1_000_000)
            };
            let (a, b) = (parse(left)?, parse(right)?);
            if a >= b {
                return Err(format!("非法停牌起止时段：{record}"));
            }
            intervals.push((a, b));
        }
    }
    intervals.sort_unstable();
    let mut covered = start;
    for (a, b) in intervals {
        if a <= covered {
            covered = covered.max(b);
        }
        if covered >= end {
            return Ok(true);
        }
    }
    Ok(false)
}
#[cfg(test)]
mod suspension_tests {
    use super::*;
    #[test]
    fn only_fully_covered_minutes_are_exempt() {
        let start = stamp("2024-01-02", 9, 30).unwrap();
        assert!(suspension_covers(
            &["09:30-10:00".into()],
            "2024-01-02",
            start,
            start + 60_000_000
        )
        .unwrap());
        assert!(!suspension_covers(
            &["09:30:30-10:00:00".into()],
            "2024-01-02",
            start,
            start + 60_000_000
        )
        .unwrap());
        assert!(suspension_covers(
            &["09:30:00-09:30:30;09:30:30-10:00:00".into()],
            "2024-01-02",
            start,
            start + 60_000_000
        )
        .unwrap());
        assert!(
            suspension_covers(&["未知".into()], "2024-01-02", start, start + 60_000_000).is_err()
        );
    }
}
