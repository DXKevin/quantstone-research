use quantstone_factor_runtime::{run, FactorRow};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static SEQ: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "qs-factor-runtime-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        fs::write(
            p.join("request.json"),
            json!({"schema_version":1,"parameters":{"start":"2024-01-02","end":"2024-01-03"}})
                .to_string(),
        )
        .unwrap();
        Self(p)
    }
    fn request(&self) -> PathBuf {
        self.0.join("request.json")
    }
    fn task(&self) -> PathBuf {
        self.0.join("task")
    }
    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.task().join("progress.json")).unwrap()).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn row(symbol: &str, value: Option<f64>) -> FactorRow {
    FactorRow {
        symbol: symbol.into(),
        name: "测试".into(),
        as_of: "2024-01-02T09:24:57+08:00".into(),
        available_at: "2024-01-02T09:25:00+08:00".into(),
        value,
    }
}
#[test]
fn durable_sql_and_parquet_agree_with_missing_values() {
    let t = Temp::new();
    run(&t.request(), &t.task(), |c| {
        c.emit(&[row("000001.SZ", Some(0.0)), row("000002.SZ", None)])
    })
    .unwrap();
    assert_eq!(t.state()["status"], "completed");
    let db = rusqlite::Connection::open(t.task().join("results.sqlite")).unwrap();
    let values: (i64, i64, String) = db
        .query_row(
            "SELECT COUNT(*),COUNT(value),MIN(as_of) FROM values_table",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(values, (2, 1, "2024-01-02T01:24:57+00:00".into()));
    let parquet = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(
        fs::File::open(t.task().join("output.parquet")).unwrap(),
    )
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(parquet.map(|b| b.unwrap().num_rows()).sum::<usize>(), 2);
}
#[test]
fn duplicate_batch_rolls_back_and_fails() {
    let t = Temp::new();
    assert!(run(&t.request(), &t.task(), |c| c
        .emit(&[row("000001.SZ", Some(1.0)), row("000001.SZ", None)]))
    .is_err());
    assert_eq!(t.state()["status"], "failed");
    let db = rusqlite::Connection::open(t.task().join("results.sqlite")).unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM values_table", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(!t.task().join("result.json").exists());
}
#[test]
fn invalid_times_and_nonfinite_values_fail() {
    for case in 0..4 {
        let t = Temp::new();
        let mut r = row("000001.SZ", Some(1.0));
        match case {
            0 => r.available_at = "2024-01-02T09:20:00+08:00".into(),
            1 => r.as_of = "2023-01-02T09:24:57+08:00".into(),
            2 => r.value = Some(f64::NAN),
            _ => r.as_of = "2024-01-02 09:24:57".into(),
        };
        assert!(run(&t.request(), &t.task(), |c| c.emit(&[r])).is_err());
        assert_eq!(t.state()["status"], "failed");
    }
}
#[test]
fn empty_and_cancelled_finalization_publish_terminal_state() {
    let t = Temp::new();
    assert!(run(&t.request(), &t.task(), |_| Ok(())).is_err());
    assert_eq!(t.state()["status"], "failed");
    let t = Temp::new();
    run(&t.request(), &t.task(), |c| {
        c.emit(&[row("000001.SZ", Some(1.0))])?;
        fs::write(t.task().join("cancel.request"), "").unwrap();
        Ok(())
    })
    .unwrap();
    assert_eq!(t.state()["status"], "cancelled");
    assert!(!t.task().join("result.json").exists());
}

#[test]
fn excluded_rows_do_not_inflate_output_counts() {
    let t = Temp::new();
    let mut request: Value = serde_json::from_slice(&fs::read(t.request()).unwrap()).unwrap();
    request["parameters"]["universe"] = json!({"exclude_bj":true});
    fs::write(t.request(), request.to_string()).unwrap();
    run(&t.request(), &t.task(), |c| {
        c.emit(&[row("920001.BJ", Some(2.)), row("000001.SZ", Some(1.))])
    })
    .unwrap();
    assert_eq!(t.state()["completed"], 1);
    let result: Value =
        serde_json::from_slice(&fs::read(t.task().join("result.json")).unwrap()).unwrap();
    assert_eq!(result["universe_excluded"], 1);
    assert_eq!(result["rows"], 1);
}
