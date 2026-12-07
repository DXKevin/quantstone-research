use quantstone_backtest_engine::{
    models::dec,
    report_context::{Benchmark, NameChange, Names, ReportContext},
    task::FileTask,
};
use serde_json::json;
use std::collections::BTreeMap;
fn context() -> ReportContext {
    ReportContext {
        schema_version: 1,
        start: "2024-01-02".into(),
        end: "2024-01-04".into(),
        datasets: vec![],
        names: vec![],
        benchmark: Some(
            Benchmark::build(
                "000300.SH".into(),
                "2024-01-02",
                &["2023-12-29".into()],
                BTreeMap::from([
                    ("2023-12-29".into(), "100".into()),
                    ("2024-01-02".into(), "102".into()),
                    ("2024-01-04".into(), "99".into()),
                ]),
            )
            .unwrap(),
        ),
    }
}
#[test]
fn first_day_benchmark_prior_close_and_missing_day_carry_match_reference() {
    let c = context();
    let mut row = json!({"date":"2024-01-02","net_value":"1.05"});
    c.enrich_equity(&mut row).unwrap();
    assert_eq!(
        dec(row["benchmark_net_value"].as_str().unwrap()).unwrap(),
        dec("1.02").unwrap()
    );
    assert_eq!(
        c.benchmark
            .as_ref()
            .unwrap()
            .net_value("2024-01-03")
            .unwrap(),
        dec("1.02").unwrap()
    );
    assert!(Benchmark::build(
        "X".into(),
        "2024-01-02",
        &["2023-12-28".into(), "2023-12-29".into()],
        BTreeMap::from([("2023-12-28".into(), "100".into())])
    )
    .is_err());
    assert!(c
        .benchmark
        .as_ref()
        .unwrap()
        .net_value("2023-12-29")
        .is_err());
    let mut bad = c.clone();
    bad.benchmark.as_mut().unwrap().base_close = "NaN".into();
    assert!(bad.validate().is_err());
}
#[test]
fn historical_names_respect_bounds_overlap_and_message_tokens() {
    let names = Names::new(&[
        NameChange {
            ts_code: "000001.SZ".into(),
            name: "旧名称".into(),
            start_date: "2020-01-01".into(),
            end_date: Some("2024-01-02".into()),
        },
        NameChange {
            ts_code: "000001.SZ".into(),
            name: "新名称".into(),
            start_date: "2024-01-02".into(),
            end_date: None,
        },
    ]);
    assert_eq!(names.name("000001.SZ", "2019-12-31"), None);
    assert_eq!(names.name("000001.SZ", "2024-01-01"), Some("旧名称"));
    assert_eq!(names.name("000001.SZ", "2024-01-02"), Some("新名称"));
    let mut row = json!({"time":"2024-01-02T09:30:00+08:00","message":"买入 000001.SZ；000001.SZ 新名称 / x000001.SZ / 000001.SZx"});
    names.enrich_log(&mut row, "2020-01-01");
    assert_eq!(
        row["message"],
        "买入 000001.SZ 新名称；000001.SZ 新名称 / x000001.SZ / 000001.SZx"
    );
    let once = row.clone();
    names.enrich_log(&mut row, "2020-01-01");
    assert_eq!(once, row);
}
#[test]
fn report_snapshot_is_validated_and_write_once() {
    let root = std::env::temp_dir().join(format!(
        "qs-context-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut task = FileTask::create(&root).unwrap();
    let c = context();
    let mut bad = c.clone();
    bad.schema_version = 9;
    assert!(task.set_report_context(&bad).is_err());
    assert!(!root.join("report-context.json").exists());
    task.set_report_context(&c).unwrap();
    let bytes = std::fs::read(root.join("report-context.json")).unwrap();
    assert!(task.set_report_context(&c).is_err());
    assert_eq!(
        std::fs::read(root.join("report-context.json")).unwrap(),
        bytes
    );
    drop(task);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn continuation_requires_new_prices_and_preserves_benchmark_identity() {
    let old = context();
    let mut new = old.clone();
    new.end = "2024-01-05".into();
    let dates = vec!["2024-01-05".into()];
    assert!(new.validate_extension(&old, &dates).is_err());
    new.benchmark
        .as_mut()
        .unwrap()
        .closes
        .insert("2024-01-05".into(), "103".into());
    assert!(new.validate_extension(&old, &dates).is_ok());
    new.benchmark.as_mut().unwrap().base_close = "101".into();
    assert!(new.validate_extension(&old, &dates).is_err());
    new.benchmark = None;
    assert!(new.validate_extension(&old, &dates).is_err());
    new = old.clone();
    new.start = "2024-01-03".into();
    assert!(new.validate_extension(&old, &[]).is_err());
}
#[test]
fn report_context_references_cannot_escape_task_directory() {
    use quantstone_backtest_engine::report_context::load_context;
    for name in [
        "../report-context.json",
        "report-contexts/../../report-context.json",
        "/tmp/x.json",
        "report-contexts/2024-13-99.json",
    ] {
        assert!(load_context(std::path::Path::new("/tmp"), Some(name)).is_err());
    }
}
