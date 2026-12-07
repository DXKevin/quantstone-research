//! Same return conventions as performance.py: initial NAV=1, population variance,
//! 252 trading days, zero risk-free rate. No synthetic benchmark fallback.
use serde_json::{json, Value};
fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}
fn avg(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}
fn variance(v: &[f64]) -> f64 {
    let m = avg(v);
    v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64
}
fn returns(v: &[f64]) -> Option<Vec<f64>> {
    let mut previous = 1.;
    let mut out = Vec::new();
    for x in v {
        if previous == 0. {
            return None;
        }
        let r = x / previous - 1.;
        if !r.is_finite() {
            return None;
        }
        out.push(r);
        previous = *x;
    }
    Some(out)
}
pub fn metrics(rows: &[Value], sells: u64, wins: u64) -> Value {
    let Some(values) = rows
        .iter()
        .map(|r| number(&r["net_value"]))
        .collect::<Option<Vec<_>>>()
    else {
        return json!({});
    };
    if values.is_empty() || values.iter().any(|v| !v.is_finite() || *v < 0.) {
        return json!({});
    }
    let Some(ret) = returns(&values) else {
        return json!({});
    };
    let n = ret.len() as f64;
    let mean = avg(&ret);
    let vol = variance(&ret).sqrt();
    let down = (ret.iter().map(|v| v.min(0.).powi(2)).sum::<f64>() / n).sqrt();
    let (mut peak, mut drawdown) = (1_f64, 0_f64);
    for v in &values {
        peak = peak.max(*v);
        drawdown = drawdown.max(1. - v / peak);
    }
    let mut out = json!({"total_return":values.last().unwrap()-1.,"annualized_return":values.last().unwrap().powf(252./n)-1.,"max_drawdown":drawdown,
        "positive_day_rate":ret.iter().filter(|v|**v>0.).count() as f64/n,"downside_risk":down*252_f64.sqrt(),
        "sortino":if down>0.{Some(mean/down*252_f64.sqrt())}else{None},
        "annualized_volatility":if n>1.{Some(vol*252_f64.sqrt())}else{None},
        "sharpe":if n>1.&&vol>0.{Some(mean/vol*252_f64.sqrt())}else{None}});
    if sells > 0 {
        out["trade_win_rate"] = json!(wins as f64 / sells as f64);
    }
    let Some(b) = rows
        .iter()
        .map(|r| number(&r["benchmark_net_value"]))
        .collect::<Option<Vec<_>>>()
    else {
        return out;
    };
    if b.iter().any(|v| !v.is_finite() || *v <= 0.) {
        return out;
    }
    let Some(br) = returns(&b) else { return out };
    out["benchmark_return"] = json!(b.last().unwrap() - 1.);
    out["benchmark_annualized_return"] = json!(b.last().unwrap().powf(252. / n) - 1.);
    if n < 2. {
        return out;
    }
    let bm = avg(&br);
    let bv = variance(&br);
    if bv > 0. {
        let beta = ret
            .iter()
            .zip(&br)
            .map(|(r, b)| (r - mean) * (b - bm))
            .sum::<f64>()
            / n
            / bv;
        out["beta"] = json!(beta);
        out["alpha"] = json!((mean - beta * bm) * 252.);
    }
    let active: Vec<_> = ret.iter().zip(&br).map(|(a, b)| a - b).collect();
    let tracking = variance(&active).sqrt();
    out["tracking_error"] = json!(tracking * 252_f64.sqrt());
    out["information_ratio"] = json!(if tracking > 0. {
        Some(avg(&active) / tracking * 252_f64.sqrt())
    } else {
        None
    });
    out
}
