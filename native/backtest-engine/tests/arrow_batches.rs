use arrow::{
    array::{ArrayRef, Float64Array, StringArray},
    ipc::writer::StreamWriter,
    record_batch::RecordBatch,
};
use quantstone_backtest_engine::market::DailyMarket;
use std::{collections::HashMap, sync::Arc};
fn text(v: Vec<&str>) -> ArrayRef {
    Arc::new(StringArray::from(v))
}
fn num(v: Vec<Option<f64>>) -> ArrayRef {
    Arc::new(Float64Array::from(v))
}
fn fixtures() -> [Vec<RecordBatch>; 3] {
    let daily = RecordBatch::try_from_iter(vec![
        ("ts_code", text(vec!["TEST", "TEST"])),
        ("trade_date", text(vec!["2024-01-31", "2024-02-01"])),
        ("open", num(vec![Some(10.), Some(5.)])),
        ("high", num(vec![Some(11.), Some(6.)])),
        ("low", num(vec![Some(9.), Some(4.)])),
        ("close", num(vec![Some(10.), Some(5.)])),
        ("vol", num(vec![Some(1000.), Some(2000.)])),
        ("amount", num(vec![Some(1000.), Some(1000.)])),
    ])
    .unwrap();
    let limits = RecordBatch::try_from_iter(vec![
        ("ts_code", text(vec!["TEST", "TEST"])),
        ("trade_date", text(vec!["2024-01-31", "2024-02-01"])),
        ("up_limit", num(vec![Some(11.), Some(5.5)])),
        ("down_limit", num(vec![Some(9.), Some(4.5)])),
    ])
    .unwrap();
    let factors = RecordBatch::try_from_iter(vec![
        ("ts_code", text(vec!["TEST", "TEST"])),
        ("trade_date", text(vec!["2024-01-31", "2024-02-01"])),
        ("adj_factor", num(vec![Some(1.), Some(2.)])),
    ])
    .unwrap();
    [
        vec![daily.slice(0, 1), daily.slice(1, 1)],
        vec![limits],
        vec![factors],
    ]
}
fn ipc(b: &[RecordBatch]) -> Vec<u8> {
    let mut bytes = vec![];
    {
        let mut w = StreamWriter::try_new(&mut bytes, &b[0].schema()).unwrap();
        for batch in b {
            w.write(batch).unwrap()
        }
        w.finish().unwrap()
    }
    bytes
}
#[test]
fn native_batches_preserve_decimal_adjustments_history_and_validation() {
    let [daily, limits, factors] = fixtures();
    let start = "2024-01-31".to_string();
    let direct = DailyMarket::from_batches(&daily, &limits, &factors, start.clone()).unwrap();
    let encoded =
        DailyMarket::new(&ipc(&daily), &ipc(&limits), &ipc(&factors), start.clone()).unwrap();
    direct.validate("TEST").unwrap();
    for day in ["2024-01-31", "2024-02-01"] {
        assert_eq!(direct.bar("TEST", day), encoded.bar("TEST", day));
    }
    assert_eq!(
        direct.history("TEST", "2024-02-01", false, 20),
        encoded.history("TEST", "2024-02-01", false, 20)
    );
    let row = direct.bar("TEST", "2024-02-01").unwrap().1;
    assert_eq!(row[7].as_deref(), Some("2"));
    assert_eq!(row[8].as_deref(), Some("5"));
    let mut next = DailyMarket::from_batches(&daily[1..], &limits, &factors, start).unwrap();
    let mut previous =
        DailyMarket::from_batches(&daily[..1], &limits, &factors, "2024-01-31".into()).unwrap();
    next.seed_factors(previous.seed_factors(HashMap::new()));
    assert_eq!(
        next.bar("TEST", "2024-02-01"),
        direct.bar("TEST", "2024-02-01")
    );
    let bad = RecordBatch::try_from_iter(vec![("ts_code", text(vec!["TEST"]))]).unwrap();
    assert!(
        DailyMarket::from_batches(&[bad], &limits, &factors, "2024-01-31".into())
            .err()
            .unwrap()
            .contains("trade_date")
    );
    let missing = DailyMarket::from_batches(&daily, &[], &factors, "2024-01-31".into()).unwrap();
    assert!(missing.validate("TEST").unwrap_err().contains("涨跌停"));
}
