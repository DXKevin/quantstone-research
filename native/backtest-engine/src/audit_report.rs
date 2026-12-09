//! Public report schema produced directly from native audit records, without
//! first reconstructing Python dataclasses and Decimal objects for every row.
use crate::{
    audit::Audit,
    models::{context28, D},
};
use chrono::{DateTime, FixedOffset, SecondsFormat, Utc};
use serde::ser::{Serialize, SerializeSeq, SerializeStruct, Serializer};
use serde_json::{json, Value};
use std::str::FromStr;

pub(crate) fn timestamp(micros: i64) -> Result<String, String> {
    let time = DateTime::<Utc>::from_timestamp_micros(micros)
        .ok_or("非法审计时间")?
        .with_timezone(&FixedOffset::east_opt(8 * 3600).unwrap());
    Ok(time.to_rfc3339_opts(
        if micros.rem_euclid(1_000_000) == 0 {
            SecondsFormat::Secs
        } else {
            SecondsFormat::Micros
        },
        false,
    ))
}
fn quantity(value: D) -> Result<Value, String> {
    if value.is_integral() {
        serde_json::Number::from_str(&value.rescale(0).to_string())
            .map(Value::Number)
            .map_err(|e| e.to_string())
    } else {
        Ok(Value::String(context28(value).reduce().to_string()))
    }
}
struct Orders<'a>(&'a Audit);
impl Serialize for Orders<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut seq = serializer.serialize_seq(Some(self.0.orders.len()))?;
        for o in self.0.orders.values() {
            seq.serialize_element(&json!({
                "id": format!("O{:06}", o.id), "symbol": o.symbol, "side": o.side,
                "quantity": quantity(o.quantity).map_err(S::Error::custom)?,
                "created_at": timestamp(o.created).map_err(S::Error::custom)?,
                "reference_price": o.reference.to_string(),
                "limit_price": o.limit.map(|v| v.to_string()), "status": o.status, "reason": o.reason,
                "filled_quantity": quantity(o.filled).map_err(S::Error::custom)?,
                "updated_at": timestamp(o.updated).map_err(S::Error::custom)?,
                "sizing": o.sizing, "price_type": o.price_type,
                "cash_budget": o.budget.map(|v| v.to_string())
            }))?;
        }
        seq.end()
    }
}
struct Fills<'a>(&'a [crate::models::Fill]);
impl Serialize for Fills<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for f in self.0 {
            seq.serialize_element(&json!({
                "id": format!("F{:06}", f.id), "order_id": format!("O{:06}", f.order),
                "symbol": f.symbol, "side": f.side,
                "quantity": quantity(f.quantity).map_err(S::Error::custom)?,
                "price": f.price.to_string(), "timestamp": timestamp(f.timestamp).map_err(S::Error::custom)?,
                "fees": {"commission": f.fees[0].to_string(), "tax": f.fees[1].to_string(), "transfer": f.fees[2].to_string()},
                "total_fees": crate::models::money(f.fees.iter().copied().sum()).to_string(),
                "realized_pnl": f.realized.to_string()
            }))?;
        }
        seq.end()
    }
}

pub(crate) struct Sessions<'a>(pub &'a [crate::valuation::SessionSnapshot]);
impl Serialize for Sessions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use crate::models::{div, money, mul};
        use serde::ser::Error;
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for row in self.0 {
            let positions = row
                .positions
                .iter()
                .map(|p| {
                    let value = money(mul(p.price, p.quantity));
                    Ok(json!({
                        "symbol": p.symbol,
                        "quantity": quantity(p.quantity)?,
                        "sellable": quantity(p.available())?,
                        "frozen": quantity(p.frozen)?,
                        "cost": p.cost.to_string(),
                        "average_cost": div(p.cost, p.quantity).to_string(),
                        "price": p.price.to_string(),
                        "market_value": value.to_string(),
                        "unrealized_pnl": context28(value - p.cost).to_string()
                    }))
                })
                .collect::<Result<Vec<Value>, String>>()
                .map_err(S::Error::custom)?;
            seq.serialize_element(&json!({
                "date": row.date, "positions": positions,
                "equity": row.equity.to_string(), "cash": row.cash.to_string(),
                "total_pnl": row.total_pnl.to_string(), "market_value": row.market_value.to_string()
            }))?;
        }
        seq.end()
    }
}
struct Report<'a>(&'a Audit);
impl Serialize for Report<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("AuditReport", 4)?;
        object.serialize_field("orders", &Orders(self.0))?;
        object.serialize_field("trades", &Fills(&self.0.fills))?;
        object.serialize_field("logs", &self.0.logs)?;
        object.serialize_field("position_history", &Sessions(&self.0.sessions))?;
        object.end()
    }
}
impl Audit {
    pub fn fill_report_bytes(&self, start: usize, end: usize) -> Result<Vec<u8>, String> {
        let rows = self.fills.get(start..end).ok_or("非法成交记录区间")?;
        serde_json::to_vec(&Fills(rows)).map_err(|e| e.to_string())
    }
    pub fn report_bytes(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&Report(self)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::dec;
    #[test]
    fn report_keeps_microseconds_fractional_shares_and_large_integers() {
        assert_eq!(timestamp(0).unwrap(), "1970-01-01T08:00:00+08:00");
        assert_eq!(timestamp(1).unwrap(), "1970-01-01T08:00:00.000001+08:00");
        assert_eq!(timestamp(-1).unwrap(), "1970-01-01T07:59:59.999999+08:00");
        assert_eq!(
            quantity(dec("0.000001").unwrap()).unwrap(),
            json!("0.000001")
        );
        assert_eq!(quantity(dec("10.000000").unwrap()).unwrap(), json!(10));
        assert_eq!(
            quantity(dec("123456789012345678901234567890").unwrap())
                .unwrap()
                .to_string(),
            "123456789012345678901234567890"
        );
    }
}
