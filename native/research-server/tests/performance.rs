use serde_json::Value;
#[test]
fn matches_existing_python_report_metrics() {
    let cases: Value = serde_json::from_str(include_str!("fixtures/performance.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let actual = quantstone_research_server::performance::metrics(
            case["rows"].as_array().unwrap(),
            case["sells"].as_u64().unwrap(),
            case["wins"].as_u64().unwrap(),
        );
        let expected = &case["expected"];
        assert_eq!(
            actual.as_object().unwrap().len(),
            expected.as_object().unwrap().len()
        );
        for (key, value) in expected.as_object().unwrap() {
            if value.is_null() {
                assert!(actual[key].is_null(), "{key}");
            } else {
                let a = actual[key].as_f64().unwrap();
                let b = value.as_f64().unwrap();
                assert!((a - b).abs() < 1e-10 * (1. + b.abs()), "{key}: {a} vs {b}");
            }
        }
    }
}
