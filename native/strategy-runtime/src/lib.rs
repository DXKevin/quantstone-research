//! Public Rust strategy runtime: SDK transport, daily data and task lifecycle.
pub use quantstone_backtest_engine as engine;
pub mod market;
pub mod readiness;
pub mod worker;
