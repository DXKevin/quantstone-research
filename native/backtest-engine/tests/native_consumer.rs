//! External-crate integration: market -> matching -> account -> checkpoint,
//! compiled and executed without PyO3 or a Python interpreter.
use arrow::{
    array::{ArrayRef, StringArray},
    datatypes::{DataType, Field, Schema},
    ipc::writer::StreamWriter,
    record_batch::RecordBatch,
};
use quantstone_backtest_engine::{
    account::Account,
    market::DailyMarket,
    matching::Exchange,
    models::{dec, Bar, Event, Order, D},
};
use std::{collections::HashMap, sync::Arc};

fn ipc(columns: &[(&str, Vec<&str>)]) -> Vec<u8> {
    let schema = Arc::new(Schema::new(
        columns
            .iter()
            .map(|(name, _)| Field::new(*name, DataType::Utf8, false))
            .collect::<Vec<_>>(),
    ));
    let batch = RecordBatch::try_new(
        schema.clone(),
        columns
            .iter()
            .map(|(_, values)| Arc::new(StringArray::from(values.clone())) as ArrayRef)
            .collect(),
    )
    .unwrap();
    let mut out = Vec::new();
    {
        let mut w = StreamWriter::try_new(&mut out, &schema).unwrap();
        w.write(&batch).unwrap();
        w.finish().unwrap();
    }
    out
}
fn market() -> DailyMarket {
    let daily = ipc(&[
        ("ts_code", vec!["TEST", "TEST"]),
        ("trade_date", vec!["2024-01-02", "2024-01-03"]),
        ("open", vec!["10", "11"]),
        ("high", vec!["10.5", "11.5"]),
        ("low", vec!["9.5", "10.5"]),
        ("close", vec!["10.2", "11.2"]),
        ("vol", vec!["1000", "1000"]),
        ("amount", vec!["1020", "1120"]),
    ]);
    let limits = ipc(&[
        ("ts_code", vec!["TEST", "TEST"]),
        ("trade_date", vec!["2024-01-02", "2024-01-03"]),
        ("up_limit", vec!["12", "12"]),
        ("down_limit", vec!["8", "8"]),
    ]);
    let factors = ipc(&[
        ("ts_code", vec!["TEST", "TEST"]),
        ("trade_date", vec!["2024-01-02", "2024-01-03"]),
        ("adj_factor", vec!["1", "1"]),
    ]);
    DailyMarket::new(&daily, &limits, &factors, "2024-01-02".into()).unwrap()
}
fn order(side: &str, time: i64) -> Order {
    Order {
        id: 0,
        symbol: "TEST".into(),
        side: side.into(),
        quantity: D::from(100),
        created: time,
        reference: D::from(10),
        limit: None,
        status: "accepted".into(),
        reason: String::new(),
        filled: D::ZERO,
        updated: time,
        sizing: "fixed".into(),
        price_type: "open".into(),
        budget: None,
    }
}
fn execute(e: &mut Exchange, m: &DailyMarket, day: &str, time: i64) {
    let (_, row) = m.bar("TEST", day).unwrap();
    let price = |index: usize| row[index].as_deref().map(|v| dec(v).unwrap());
    e.execute(
        HashMap::from([(
            "TEST".into(),
            Bar {
                open: price(0).unwrap(),
                vwap: price(8),
                upper: price(5),
                lower: price(6),
                volume: true,
                daily: true,
                end: time + 1,
            },
        )]),
        time,
        "open",
        HashMap::new(),
    );
}
#[test]
fn native_market_account_matching_and_resume_without_python() {
    let m = market();
    m.validate("TEST").unwrap();
    assert!(m.history("TEST", "2024-01-02", false, 10).is_empty());
    assert_eq!(m.history("TEST", "2024-01-03", false, 10).len(), 1);
    let restored = DailyMarket::restore(&m.dump().unwrap()).unwrap();
    assert_eq!(
        m.bar("TEST", "2024-01-03"),
        restored.bar("TEST", "2024-01-03")
    );
    let mut e = Exchange::new(Account::new(D::from(10000), [D::ZERO; 4]).unwrap());
    e.submit(order("buy", 1), false);
    execute(&mut e, &m, "2024-01-02", 1);
    assert_eq!(e.account.cash, D::from(9000));
    e.submit(order("sell", 1), false);
    assert!(matches!(e.events.last(), Some(Event::Order(o)) if o.status == "rejected"));
    // Existing wire state stays JSON-compatible; no Python object is needed.
    let mut resumed: Exchange = serde_json::from_slice(&serde_json::to_vec(&e).unwrap()).unwrap();
    resumed.account.new_session();
    resumed.submit(order("sell", 2), false);
    execute(&mut resumed, &restored, "2024-01-03", 2);
    assert_eq!(resumed.account.cash, D::from(10100));
    assert_eq!(resumed.account.realized, D::from(100));
    assert_eq!(
        resumed
            .events
            .iter()
            .filter(|e| matches!(e, Event::Fill(_)))
            .count(),
        2
    );
}
