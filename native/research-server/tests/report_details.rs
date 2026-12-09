use quantstone_research_server::report::{day_summaries, details};
use rusqlite::{params, Connection};
use serde_json::json;

#[test]
fn date_navigation_is_small_and_expansion_returns_the_whole_day() {
    let root = std::env::temp_dir().join(format!("qs-report-days-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("progress.json"),
        json!({"schema_version":1,"last_completed_date":"2025-01-03"}).to_string(),
    )
    .unwrap();
    let db = Connection::open(root.join("web-report.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE days(day TEXT PRIMARY KEY,summary TEXT NOT NULL); CREATE TABLE details(section TEXT,day TEXT,ordinal INTEGER,payload TEXT); PRAGMA user_version=6;").unwrap();
    for (day, count) in [("2025-01-02", 401), ("2025-01-03", 3)] {
        db.execute(
            "INSERT INTO days VALUES(?,?)",
            params![day, json!({"session":{"market_value":12345}}).to_string()],
        )
        .unwrap();
        for i in 0..count {
            db.execute(
                "INSERT INTO details VALUES('trades',?,?,?)",
                params![day, i, json!({"timestamp":day,"ordinal":i}).to_string()],
            )
            .unwrap();
        }
        // Navigation returns only the count, never the holding arrays.
        db.execute(
            "INSERT INTO details VALUES('positions',?,0,?)",
            params![day, json!({"positions": vec![json!({"symbol":"000001.SZ"}); if day == "2025-01-03" { 3 } else { 0 }]}).to_string()],
        )
        .unwrap();
    }
    drop(db);
    let first = day_summaries(&root, "trades", "", "", 1, 1).unwrap();
    assert_eq!(first["total"], 404);
    assert_eq!(first["pages"], 2);
    assert_eq!(first["items"], json!([{"date":"2025-01-03","count":3}]));
    let second = day_summaries(&root, "trades", "", "", 2, 1).unwrap();
    assert_eq!(second["items"][0]["count"], 401);
    let expanded = details(&root, "trades", "2025-01-02", "2025-01-02", 1, 1).unwrap();
    assert_eq!(expanded["items"].as_array().unwrap().len(), 401);
    assert_eq!(expanded["day_counts"]["2025-01-02"], 401);
    let holdings = day_summaries(&root, "positions", "2025-01-03", "2025-01-03", 1, 30).unwrap();
    assert_eq!(
        holdings["items"],
        json!([{"date":"2025-01-03","count":1,"market_value":12345,"position_count":3}])
    );
    assert_eq!(day_summaries(&root, "positions", "2025-01-02", "2025-01-02", 1, 30).unwrap()["items"][0]["position_count"], 0);
    assert!(day_summaries(&root, "logs", "", "", 1, 30).is_err());
    assert_eq!(
        day_summaries(&root, "trades", "2026-01-01", "", 1, 30).unwrap()["items"],
        json!([])
    );
    std::fs::remove_dir_all(root).unwrap();
}
