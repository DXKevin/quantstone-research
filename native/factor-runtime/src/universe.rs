use crate::{err, Result};
use arrow::{array::Array, util::display::array_value_to_string};
use quantstone_sdk::{QuantStoneClient, ReadOptions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Universe {
    #[serde(default)]
    pub exclude_st: bool,
    #[serde(default)]
    pub exclude_bj: bool,
}
#[derive(Clone)]
pub(crate) struct Name {
    start: String,
    end: String,
    name: String,
}
pub(crate) type Names = BTreeMap<String, Vec<Name>>;
pub(crate) fn load_names() -> Result<Names> {
    let client = QuantStoneClient::new(
        std::env::var("QUANTSTONE_API_URL").unwrap_or("http://127.0.0.1:5173/api/v1".into()),
    )
    .map_err(err)?;
    let table = client
        .read("tushare.cn.stock.namechange", &ReadOptions::new())
        .map_err(err)?;
    let mut result = Names::new();
    for b in table.batches() {
        for i in 0..b.num_rows() {
            let text = |name: &str| -> Result<String> {
                let a = b
                    .column_by_name(name)
                    .ok_or_else(|| format!("名称历史缺少{name}"))?;
                if a.is_null(i) {
                    Ok(String::new())
                } else {
                    array_value_to_string(a.as_ref(), i).map_err(err)
                }
            };
            let symbol = text("ts_code")?;
            let start = text("start_date")?;
            let name = text("name")?;
            if symbol.is_empty() || start.is_empty() || name.is_empty() {
                continue;
            }
            result.entry(symbol).or_default().push(Name {
                start,
                end: text("end_date")?,
                name,
            });
        }
    }
    for rows in result.values_mut() {
        rows.sort_by(|a, b| a.start.cmp(&b.start));
    }
    Ok(result)
}
pub(crate) fn name_at<'a>(names: &'a Names, symbol: &str, day: &str) -> Option<&'a str> {
    names
        .get(symbol)?
        .iter()
        .rev()
        .find(|r| r.start.as_str() <= day && (r.end.is_empty() || day <= r.end.as_str()))
        .map(|r| r.name.as_str())
}
impl Universe {
    pub fn accepts(&self, symbol: &str, name: &str) -> bool {
        !(self.exclude_bj && symbol.ends_with(".BJ")
            || self.exclude_st && name.to_ascii_uppercase().contains("ST"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_name_uses_effective_dates() {
        let names = BTreeMap::from([(
            "000001.SZ".into(),
            vec![
                Name {
                    start: "2024-01-01".into(),
                    end: "2024-04-30".into(),
                    name: "正常".into(),
                },
                Name {
                    start: "2024-05-01".into(),
                    end: String::new(),
                    name: "*ST测试".into(),
                },
            ],
        )]);
        let u = Universe {
            exclude_st: true,
            exclude_bj: true,
        };
        assert!(u.accepts(
            "000001.SZ",
            name_at(&names, "000001.SZ", "2024-04-30").unwrap()
        ));
        assert!(!u.accepts(
            "000001.SZ",
            name_at(&names, "000001.SZ", "2024-05-01").unwrap()
        ));
        assert!(name_at(&names, "000001.SZ", "2023-01-01").is_none());
        assert!(!u.accepts("920001.BJ", "测试"));
    }
}
