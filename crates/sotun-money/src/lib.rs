//! Exact money rounding for any app. Amounts are integer minor units; every division goes
//! through here so the rounding rule is visible at the call site.
//!
//! - [`Mode::HalfUp`]: ties go away from zero, also for negatives (documents, invoices).
//! - [`Mode::HalfEven`]: ties go to the even neighbour (for example moving-average cost).
//! - [`Mode::Floor`]: rounds toward negative infinity.
//! - Splits use [`allocate`] (largest remainder), so the parts always add up to the total.

use rust_decimal::{Decimal, RoundingStrategy};

/// How to round the quotient of a division.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Nearest, ties away from zero (2.5 -> 3, -2.5 -> -3).
    HalfUp,
    /// Nearest, ties to the even neighbour (2.5 -> 2, 3.5 -> 4, -2.5 -> -2).
    HalfEven,
    /// Toward negative infinity (2.9 -> 2, -2.1 -> -3).
    Floor,
}

/// `n / d` rounded to an integer. Panics when `d == 0` (a programming error, never user input).
pub fn div_round(n: i128, d: i128, mode: Mode) -> i128 {
    assert!(d != 0, "div_round: division by zero");
    let (n, d) = if d < 0 { (-n, -d) } else { (n, d) };
    let q = n.div_euclid(d);
    let r = n.rem_euclid(d); // 0 <= r < d
    if r == 0 {
        return q;
    }
    match mode {
        Mode::Floor => q,
        Mode::HalfUp => {
            let up = d - r; // distance to the next integer
            if r > up {
                q + 1
            } else if r < up {
                q
            } else if n >= 0 {
                q + 1 // tie, positive: away from zero is up
            } else {
                q // tie, negative: floor is already away from zero
            }
        }
        Mode::HalfEven => {
            let up = d - r;
            if r > up {
                q + 1
            } else if r < up || q % 2 == 0 {
                q
            } else {
                q + 1
            }
        }
    }
}

/// Round a decimal to `scale` places with the same modes as [`div_round`].
pub fn round_decimal(x: Decimal, scale: u32, mode: Mode) -> Decimal {
    let strategy = match mode {
        Mode::HalfUp => RoundingStrategy::MidpointAwayFromZero,
        Mode::HalfEven => RoundingStrategy::MidpointNearestEven,
        Mode::Floor => RoundingStrategy::ToNegativeInfinity,
    };
    x.round_dp_with_strategy(scale, strategy)
}

/// `n / d` rounded to `scale` places. `None` when `d` is zero or the result overflows.
pub fn div_round_decimal(n: Decimal, d: Decimal, scale: u32, mode: Mode) -> Option<Decimal> {
    Some(round_decimal(n.checked_div(d)?, scale, mode))
}

/// Split `total` over `weights` by largest remainder. The parts always add up to `total`.
///
/// - Weights must be non-negative (panics otherwise). An empty slice gives an empty result.
/// - When every weight is zero the total is split evenly (as if all weights were 1).
/// - A negative total is split as its absolute value and negated.
/// - Ties on the remainder go to the lower index.
pub fn allocate(total: i128, weights: &[i128]) -> Vec<i128> {
    assert!(
        weights.iter().all(|w| *w >= 0),
        "allocate: weights must be non-negative"
    );
    if weights.is_empty() {
        return vec![];
    }
    if total < 0 {
        return allocate(-total, weights).into_iter().map(|p| -p).collect();
    }
    let ones: Vec<i128>;
    let w: &[i128] = if weights.iter().all(|w| *w == 0) {
        ones = vec![1; weights.len()];
        &ones
    } else {
        weights
    };
    let sum: i128 = w.iter().sum();
    let mut parts: Vec<i128> = Vec::with_capacity(w.len());
    let mut rems: Vec<(i128, usize)> = Vec::with_capacity(w.len());
    for (i, wi) in w.iter().enumerate() {
        let prod = total * wi;
        parts.push(prod.div_euclid(sum));
        rems.push((prod.rem_euclid(sum), i));
    }
    let given: i128 = parts.iter().sum();
    let mut left = total - given;
    // largest remainder first, lower index first on ties
    rems.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, i) in rems {
        if left == 0 {
            break;
        }
        parts[i] += 1;
        left -= 1;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_up_ties_go_away_from_zero() {
        assert_eq!(div_round(5, 2, Mode::HalfUp), 3);
        assert_eq!(div_round(-5, 2, Mode::HalfUp), -3);
        assert_eq!(div_round(7, 2, Mode::HalfUp), 4);
        assert_eq!(div_round(-7, 2, Mode::HalfUp), -4);
        assert_eq!(div_round(4, 3, Mode::HalfUp), 1);
        assert_eq!(div_round(-4, 3, Mode::HalfUp), -1);
        assert_eq!(div_round(5, -2, Mode::HalfUp), -3);
        assert_eq!(div_round(-5, -2, Mode::HalfUp), 3);
        assert_eq!(div_round(6, 3, Mode::HalfUp), 2);
    }

    #[test]
    fn half_even_ties_go_to_even() {
        assert_eq!(div_round(5, 2, Mode::HalfEven), 2);
        assert_eq!(div_round(7, 2, Mode::HalfEven), 4);
        assert_eq!(div_round(-5, 2, Mode::HalfEven), -2);
        assert_eq!(div_round(-7, 2, Mode::HalfEven), -4);
        assert_eq!(div_round(1, 2, Mode::HalfEven), 0);
        assert_eq!(div_round(3, 2, Mode::HalfEven), 2);
        assert_eq!(div_round(8, 3, Mode::HalfEven), 3);
        assert_eq!(div_round(-8, 3, Mode::HalfEven), -3);
    }

    #[test]
    fn floor_goes_to_negative_infinity() {
        assert_eq!(div_round(5, 2, Mode::Floor), 2);
        assert_eq!(div_round(-5, 2, Mode::Floor), -3);
        assert_eq!(div_round(-4, 2, Mode::Floor), -2);
        assert_eq!(div_round(1, -2, Mode::Floor), -1);
    }

    #[test]
    #[should_panic(expected = "division by zero")]
    fn zero_divisor_panics() {
        let _ = div_round(1, 0, Mode::HalfUp);
    }

    #[test]
    fn decimal_rounding_modes() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert_eq!(round_decimal(d("2.5"), 0, Mode::HalfUp), d("3"));
        assert_eq!(round_decimal(d("-2.5"), 0, Mode::HalfUp), d("-3"));
        assert_eq!(round_decimal(d("2.5"), 0, Mode::HalfEven), d("2"));
        assert_eq!(round_decimal(d("-2.1"), 0, Mode::Floor), d("-3"));
        assert_eq!(round_decimal(d("1.005"), 2, Mode::HalfUp), d("1.01"));
        assert_eq!(
            div_round_decimal(d("10"), d("4"), 0, Mode::HalfUp),
            Some(d("3"))
        );
        assert_eq!(div_round_decimal(d("1"), d("0"), 0, Mode::HalfUp), None);
    }

    #[test]
    fn allocate_sums_to_total() {
        let p = allocate(100, &[1, 1, 1]);
        assert_eq!(p, vec![34, 33, 33]);
        assert_eq!(p.iter().sum::<i128>(), 100);
        let p = allocate(10, &[3, 3, 4]);
        assert_eq!(p.iter().sum::<i128>(), 10);
        assert_eq!(p, vec![3, 3, 4]);
        let p = allocate(-100, &[1, 1, 1]);
        assert_eq!(p, vec![-34, -33, -33]);
        let p = allocate(7, &[0, 0]);
        assert_eq!(p, vec![4, 3]);
        let p = allocate(5, &[0, 5]);
        assert_eq!(p, vec![0, 5]);
        assert!(allocate(5, &[]).is_empty());
        for total in [0i128, 1, 2, 99, 1000, 123_456_789] {
            for ws in [vec![1, 2, 3], vec![7, 0, 5, 11], vec![1; 13]] {
                assert_eq!(allocate(total, &ws).iter().sum::<i128>(), total);
            }
        }
    }
}
