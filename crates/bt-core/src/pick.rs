//! Choosing a strike. libm gives the same answer on every PC.

use libm::{erfc, log};

fn normal(x: f64) -> f64 {
    0.5 * erfc(-x / std::f64::consts::SQRT_2)
}

/// Black-76 call value and delta. `v` is volatility x square root of time.
fn call(f: f64, k: f64, v: f64) -> (f64, f64) {
    let d1 = log(f / k) / v + v / 2.0;
    (f * normal(d1) - k * normal(d1 - v), normal(d1))
}

/// Size of the delta (0 to 1) implied by an option's own price. Time to expiry and volatility are solved together,
/// so no assumption about either is needed. Interest is ignored.
pub(crate) fn delta(forward: f64, strike: f64, price: f64, is_call: bool) -> f64 {
    let as_call = if is_call { price } else { price + forward - strike };
    let (mut lo, mut hi) = (1e-6, 10.0);
    let call_delta = if as_call <= (forward - strike).max(0.0) {
        if forward > strike { 1.0 } else { 0.0 }
    } else {
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            if call(forward, strike, mid).0 < as_call { lo = mid } else { hi = mid }
        }
        call(forward, strike, (lo + hi) / 2.0).1
    };
    if is_call { call_delta } else { 1.0 - call_delta }
}

/// Kept here so tests can build prices.
#[cfg(test)]
pub(crate) fn price(f: f64, k: f64, sigma: f64, years: f64, is_call: bool) -> f64 {
    let c = call(f, k, sigma * libm::sqrt(years)).0;
    if is_call { c } else { c - f + k }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_is_recovered_from_price() {
        for (k, is_call, want) in [(100.0, true, 0.5199), (105.0, true, 0.1788), (95.0, false, 0.1409)] {
            let p = price(100.0, k, 0.2, 0.0625 * 1.0, is_call);
            // Reference: N(d1) worked out directly from the known volatility.
            let d1 = log(100.0 / k) / 0.05 + 0.025;
            let direct = if is_call { normal(d1) } else { 1.0 - normal(d1) };
            assert!((delta(100.0, k, p, is_call) - direct).abs() < 1e-6);
            assert!((direct - want).abs() < 0.02, "{k} {direct}");
        }
        assert_eq!((delta(100.0, 90.0, 9.0, true), delta(100.0, 110.0, 0.0, true)), (1.0, 0.0));
    }
}
