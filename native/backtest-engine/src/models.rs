use fastnum::{
    decimal::{Context, RoundingMode},
    D256,
};
use serde::{Deserialize, Serialize};
pub type D = D256;
pub fn dec(s: &str) -> Result<D, String> {
    let value = D::from_str(
        s,
        Context::default().with_rounding_mode(RoundingMode::HalfEven),
    )
    .map_err(|e| format!("非法十进制数 {s}: {e}"))?;
    if !value.is_finite() {
        return Err("数值必须有限".into());
    }
    Ok(value)
}
// Match Python Decimal's default 28-significant-digit arithmetic before the
// explicit HALF_UP cent/share quantization. Wide exponent preserves tiny prices.
pub fn context28(v: D) -> D {
    let excess = v.digits_count() as i16 - 28;
    if excess > 0 {
        v.with_rounding_mode(RoundingMode::HalfEven)
            .round(v.fractional_digits_count() - excess)
    } else {
        v
    }
}
pub fn mul(a: D, b: D) -> D {
    context28(a * b)
}
pub fn div(a: D, b: D) -> D {
    context28(a / b)
}
pub fn money(v: D) -> D {
    v.with_rounding_mode(RoundingMode::HalfUp).rescale(2)
}
pub fn shares(v: D) -> D {
    v.with_rounding_mode(RoundingMode::HalfUp).rescale(6)
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Order {
    pub id: u64,
    pub symbol: String,
    pub side: String,
    pub quantity: D,
    pub created: i64,
    pub reference: D,
    pub limit: Option<D>,
    pub status: String,
    pub reason: String,
    pub filled: D,
    pub updated: i64,
    pub sizing: String,
    pub price_type: String,
    pub budget: Option<D>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Fill {
    pub id: u64,
    pub order: u64,
    pub symbol: String,
    pub side: String,
    pub quantity: D,
    pub price: D,
    pub timestamp: i64,
    pub fees: [D; 3],
    pub realized: D,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Position {
    pub symbol: String,
    pub quantity: D,
    pub settled: D,
    pub frozen: D,
    pub cost: D,
    pub price: D,
}
impl Position {
    pub fn available(&self) -> D {
        self.settled - self.frozen
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct WriteOff {
    pub symbol: String,
    pub timestamp: i64,
    pub quantity: D,
    pub price: D,
    pub market_loss: D,
    pub cost_loss: D,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Event {
    Order(Order),
    Fill(Fill),
}
pub struct Bar {
    pub open: D,
    pub vwap: Option<D>,
    pub upper: Option<D>,
    pub lower: Option<D>,
    pub volume: bool,
    pub daily: bool,
    pub end: i64,
}
