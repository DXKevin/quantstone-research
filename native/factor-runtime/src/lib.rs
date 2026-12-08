//! Native factor computation protocol, durable rows and progress. No Python worker.
use arrow::{
    array::{ArrayRef, Float64Array, StringArray},
    datatypes::{DataType, Field, Schema},
    record_batch::RecordBatch,
};
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use parquet::arrow::ArrowWriter;
pub use quantstone_sdk as sdk;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::Arc,
};
pub mod universe;
pub type Result<T> = std::result::Result<T, String>;
fn err(e: impl ToString) -> String {
    e.to_string()
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default)]
    pub universe: universe::Universe,
}
#[derive(Clone)]
pub struct FactorRow {
    pub symbol: String,
    pub name: String,
    pub as_of: String,
    pub available_at: String,
    pub value: Option<f64>,
}
fn write(path: &Path, value: &Value) -> Result<()> {
    let tmp = path.with_extension("pending");
    fs::write(&tmp, serde_json::to_vec(value).map_err(err)?).map_err(err)?;
    fs::rename(tmp, path).map_err(err)
}
pub struct Context {
    _writer_lock: File,
    pub config: Config,
    path: PathBuf,
    db: Connection,
    writer: Option<ArrowWriter<File>>,
    schema: Arc<Schema>,
    count: usize,
    names: Option<universe::Names>,
    excluded: usize,
}
impl Context {
    pub fn new(path: &Path, config: Config) -> Result<Self> {
        for day in [&config.start, &config.end] {
            if NaiveDate::parse_from_str(day, "%Y-%m-%d")
                .map_err(err)?
                .to_string()
                != *day
            {
                return Err("日期格式错误".into());
            }
        }
        if config.start > config.end {
            return Err("开始日期晚于结束日期".into());
        }
        fs::create_dir(path).map_err(err)?;
        let writer_lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.join(".writer.lock"))
            .map_err(err)?;
        writer_lock.try_lock().map_err(err)?;
        let db = Connection::open(path.join("results.sqlite")).map_err(err)?;
        db.execute_batch("CREATE TABLE values_table(symbol TEXT NOT NULL,name TEXT NOT NULL,as_of TEXT NOT NULL,available_at TEXT NOT NULL,day TEXT NOT NULL,value REAL,UNIQUE(symbol,as_of)); CREATE INDEX values_day ON values_table(day,value,symbol); CREATE INDEX values_observation ON values_table(as_of,value,symbol);").map_err(err)?;
        let schema = Arc::new(Schema::new(vec![
            Field::new("symbol", DataType::Utf8, false),
            Field::new("name", DataType::Utf8, false),
            Field::new("as_of", DataType::Utf8, false),
            Field::new("available_at", DataType::Utf8, false),
            Field::new("value", DataType::Float64, true),
        ]));
        let writer = ArrowWriter::try_new(
            File::create(path.join("output.parquet")).map_err(err)?,
            schema.clone(),
            None,
        )
        .map_err(err)?;
        let c = Self {
            _writer_lock: writer_lock,
            config,
            path: path.into(),
            db,
            writer: Some(writer),
            schema,
            count: 0,
            names: None,
            excluded: 0,
        };
        c.progress(0, None, "准备计算")?;
        Ok(c)
    }
    pub fn cancelled(&self) -> bool {
        self.path.join("cancel.request").exists()
    }
    pub fn progress(&self, completed: usize, total: Option<usize>, message: &str) -> Result<()> {
        write(
            &self.path.join("progress.json"),
            &json!({"schema_version":1,"status":"running","stage":"computing","completed":completed,"total":total,"message":message,"rows":self.count}),
        )
    }
    pub fn log(&self, message: &str) {
        println!("{message}");
    }
    pub fn warn(&self, message: &str) -> Result<()> {
        use std::io::Write;
        writeln!(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.path.join("warning.log"))
                .map_err(err)?,
            "{message}"
        )
        .map_err(err)
    }
    /// Filter by the observation day's historical name, never by today's ST status.
    pub fn eligible(&mut self, symbol: &str, day: &str) -> Result<bool> {
        if self.config.universe.exclude_bj && symbol.ends_with(".BJ") {
            return Ok(false);
        }
        if !self.config.universe.exclude_st {
            return Ok(true);
        }
        if self.names.is_none() {
            self.names = Some(universe::load_names()?);
        }
        match universe::name_at(self.names.as_ref().unwrap(), symbol, day) {
            Some(name) => Ok(self.config.universe.accepts(symbol, name)),
            None => {
                self.warn(&format!("{day} {symbol} 历史名称缺失，无法判断 ST，已排除"))?;
                Ok(false)
            }
        }
    }
    pub fn emit(&mut self, rows: &[FactorRow]) -> Result<()> {
        if self.cancelled() {
            return Err("计算已取消".into());
        }
        if rows.is_empty() {
            return Ok(());
        }
        let mut normalized = vec![];
        for row in rows {
            if row.symbol.trim().is_empty() || row.symbol.trim() != row.symbol {
                return Err("证券代码不能为空或带空白".into());
            }
            if row.value.is_some_and(|v| !v.is_finite()) {
                return Err("非有限因子值必须改为缺失值".into());
            }
            let at = DateTime::parse_from_rfc3339(&row.as_of).map_err(err)?;
            let available = DateTime::parse_from_rfc3339(&row.available_at).map_err(err)?;
            if available < at {
                return Err("可用时间不得早于观测时间".into());
            }
            let day = at
                .with_timezone(&FixedOffset::east_opt(28800).unwrap())
                .date_naive()
                .to_string();
            if day < self.config.start || day > self.config.end {
                return Err("因子观测日期超出计算区间".into());
            }
            if !self.eligible(&row.symbol, &day)? {
                self.excluded += 1;
                continue;
            }
            normalized.push((
                row,
                at.with_timezone(&Utc).to_rfc3339(),
                available.with_timezone(&Utc).to_rfc3339(),
                day,
            ));
        }
        if normalized.is_empty() {
            return Ok(());
        }
        let transaction = self.db.transaction().map_err(err)?;
        {
            let mut statement = transaction
                .prepare("INSERT INTO values_table VALUES (?1,?2,?3,?4,?5,?6)")
                .map_err(err)?;
            for (row, at, available, day) in &normalized {
                statement
                    .execute(params![row.symbol, row.name, at, available, day, row.value])
                    .map_err(err)?;
            }
        }
        transaction.commit().map_err(err)?;
        let columns: Vec<ArrayRef> = vec![
            Arc::new(StringArray::from(
                normalized
                    .iter()
                    .map(|(r, _, _, _)| r.symbol.as_str())
                    .collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                normalized
                    .iter()
                    .map(|(r, _, _, _)| r.name.as_str())
                    .collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                normalized
                    .iter()
                    .map(|(_, at, _, _)| at.as_str())
                    .collect::<Vec<_>>(),
            )),
            Arc::new(StringArray::from(
                normalized
                    .iter()
                    .map(|(_, _, available, _)| available.as_str())
                    .collect::<Vec<_>>(),
            )),
            Arc::new(Float64Array::from(
                normalized
                    .iter()
                    .map(|(r, _, _, _)| r.value)
                    .collect::<Vec<_>>(),
            )),
        ];
        self.writer
            .as_mut()
            .ok_or("结果已关闭")?
            .write(&RecordBatch::try_new(self.schema.clone(), columns).map_err(err)?)
            .map_err(err)?;
        self.count += normalized.len();
        self.progress(self.count, None, "输出因子值")
    }
    pub fn finish(mut self) -> Result<Value> {
        if self.cancelled() {
            return Err("计算已取消".into());
        }
        if self.count == 0 {
            return Err("没有输出因子记录".into());
        }
        self.writer.take().unwrap().close().map_err(err)?;
        let stats=self.db.query_row("SELECT COUNT(*),COUNT(value),COUNT(DISTINCT symbol),COUNT(DISTINCT day),AVG(value),MIN(value),MAX(value),MIN(day),MAX(day) FROM values_table",[],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?,r.get::<_,u64>(2)?,r.get::<_,u64>(3)?,r.get::<_,Option<f64>>(4)?,r.get::<_,Option<f64>>(5)?,r.get::<_,Option<f64>>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?))).map_err(err)?;
        let summary = json!({"universe_excluded":self.excluded,"universe":self.config.universe,"rows":stats.0,"valid":stats.1,"missing":stats.0-stats.1,"symbols":stats.2,"days":stats.3,"mean":stats.4,"min":stats.5,"max":stats.6,"start":stats.7,"end":stats.8,"valid_ratio":stats.1 as f64/stats.0 as f64});
        write(&self.path.join("result.json"), &summary)?;
        write(
            &self.path.join("progress.json"),
            &json!({"schema_version":1,"status":"completed","completed":self.count,"total":self.count,"rows":self.count}),
        )?;
        Ok(summary)
    }
}
/// Run one immutable calculation request. Failures, including finalization, publish a terminal state.
pub fn run(
    request: &Path,
    path: &Path,
    compute: impl FnOnce(&mut Context) -> Result<()>,
) -> Result<()> {
    let request: Value = serde_json::from_slice(&fs::read(request).map_err(err)?).map_err(err)?;
    if request["schema_version"] != 1 {
        return Err("不支持的任务版本".into());
    }
    let config = serde_json::from_value(request["parameters"].clone()).map_err(err)?;
    let mut context = Context::new(path, config)?;
    let outcome = compute(&mut context).and_then(|()| context.finish().map(|_| ()));
    match outcome {
        Ok(()) => Ok(()),
        Err(error) => {
            let cancelled = path.join("cancel.request").exists();
            write(
                &path.join("progress.json"),
                &json!({"schema_version":1,"status":if cancelled {"cancelled"} else {"failed"},"error":error}),
            )?;
            if cancelled {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}
pub fn main(compute: fn(&mut Context) -> Result<()>) {
    let args: Vec<_> = std::env::args().collect();
    let result = if args.len() == 3 {
        run(Path::new(&args[1]), Path::new(&args[2]), compute)
    } else {
        Err("需提供任务请求和输出目录".into())
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

pub mod detection;
