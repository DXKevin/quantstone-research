//! Shared Rust engine. Python is an optional adapter, never a core dependency.
pub mod account;
pub mod audit;
mod audit_report;
#[cfg(feature = "python")]
mod bindings;
pub mod checkpoint;
pub mod market;
#[cfg(feature = "python")]
mod market_bindings;
pub mod matching;
pub mod models;
pub mod report_context;
pub mod runner;
pub mod task;
pub mod valuation;
// Compatibility C ABI for the first-stage active-order scheduler.
// The actual account and matching kernel lives in account.rs and matching.rs.
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Orders(BTreeMap<u64, (u64, u8)>);

#[no_mangle]
pub extern "C" fn qs_orders_new() -> *mut Orders {
    Box::into_raw(Box::new(Orders::default()))
}

/// Caller owns a live pointer returned by qs_orders_new, exclusively.
#[no_mangle]
pub unsafe extern "C" fn qs_orders_free(ptr: *mut Orders) {
    if !ptr.is_null() {
        drop(Box::from_raw(ptr));
    }
}

#[no_mangle]
pub unsafe extern "C" fn qs_orders_add(ptr: *mut Orders, id: u64, symbol: u64, kind: u8) {
    (*ptr).0.insert(id, (symbol, kind));
}

#[no_mangle]
pub unsafe extern "C" fn qs_orders_remove(ptr: *mut Orders, id: u64) {
    (*ptr).0.remove(&id);
}

/// symbol=0 / kind=0 means all. Output is bounded by capacity; return total count.
/// Caller provides capacity writable u64 slots and no concurrent mutation.
#[no_mangle]
pub unsafe extern "C" fn qs_orders_select(
    ptr: *const Orders,
    symbol: u64,
    kind: u8,
    out: *mut u64,
    capacity: usize,
) -> usize {
    let mut count = 0;
    for (&id, &(s, k)) in &(*ptr).0 {
        if (symbol == 0 || symbol == s) && (kind == 0 || kind == k) {
            if count < capacity {
                out.add(count).write(id);
            }
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_filtered_and_bounded() {
        unsafe {
            let p = qs_orders_new();
            qs_orders_add(p, 3, 2, 1);
            qs_orders_add(p, 1, 1, 2);
            qs_orders_add(p, 2, 1, 1);
            let mut out = [99u64; 4];
            assert_eq!(qs_orders_select(p, 0, 0, out.as_mut_ptr(), 2), 3);
            assert_eq!(out, [1, 2, 99, 99]);
            assert_eq!(qs_orders_select(p, 1, 1, out.as_mut_ptr(), 4), 1);
            assert_eq!(out[0], 2);
            qs_orders_remove(p, 2);
            qs_orders_remove(p, 2);
            assert_eq!(qs_orders_select(p, 1, 1, out.as_mut_ptr(), 4), 0);
            qs_orders_free(p);
        }
    }
}
