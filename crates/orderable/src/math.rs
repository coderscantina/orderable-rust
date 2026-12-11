//! Exact integer arithmetic shared by the pricing engine.
//!
//! Formulas follow the "Exact arithmetic" section of the pricing contract.

use crate::{Error, Rate};

/// Divides `numerator` by a positive `denominator`, rounding half up away from
/// zero. A non-positive denominator returns [`Error::Overflow`]; no formula in
/// the crate produces one.
pub(crate) fn round_half_up(numerator: i128, denominator: i128) -> Result<i128, Error> {
    let denominator = u128::try_from(denominator)
        .ok()
        .filter(|d| *d > 0)
        .ok_or(Error::Overflow)?;
    let magnitude = numerator.unsigned_abs();
    let quotient = magnitude / denominator;
    let remainder = magnitude % denominator;
    // remainder < denominator <= i128::MAX, so doubling it cannot overflow.
    let rounded = if remainder * 2 >= denominator {
        quotient + 1
    } else {
        quotient
    };
    let rounded = i128::try_from(rounded).map_err(|_| Error::Overflow)?;
    Ok(if numerator < 0 { -rounded } else { rounded })
}

/// Narrows an exact intermediate result to `i64` minor units.
pub(crate) fn to_i64(value: i128) -> Result<i64, Error> {
    i64::try_from(value).map_err(|_| Error::Overflow)
}

/// `base * rate`, rounded half up.
pub(crate) fn apply_percent(base: i64, rate: Rate) -> Result<i64, Error> {
    let (product, scale_pow) = scaled(base, rate);
    to_i64(round_half_up(product, scale_pow)?)
}

/// Tax included in a gross `base`: `base * rate / (1 + rate)`, rounded half up.
pub(crate) fn extract_tax(base: i64, rate: Rate) -> Result<i64, Error> {
    let (product, scale_pow) = scaled(base, rate);
    to_i64(round_half_up(
        product,
        scale_pow + i128::from(rate.mantissa()),
    )?)
}

/// Percent discount on `base`: `base - round_half_up(base * (1 - rate))`, so
/// the discounted price rounds half up and the discount rounds down at an
/// exact half. Requires `rate <= 1`.
pub(crate) fn percent_off(base: i64, rate: Rate) -> Result<i64, Error> {
    let (product, scale_pow) = scaled(base, rate);
    let kept = round_half_up(i128::from(base) * scale_pow - product, scale_pow)?;
    to_i64(i128::from(base) - kept)
}

/// Tax on the exact fraction `share * paid / unit` of a price, rounded half up
/// once: `share * paid * mantissa / (unit * (10^scale + extra))`, where `extra`
/// is the mantissa when extracting and `0` for a percent. Requires
/// `0 <= share <= unit` and `0 <= paid <= unit`; a zero `unit` gives `0`.
pub(crate) fn fraction_tax(
    share: i64,
    paid: i64,
    unit: i64,
    rate: Rate,
    extract: bool,
) -> Result<i64, Error> {
    if unit == 0 {
        return Ok(0);
    }
    let mantissa = i128::from(rate.mantissa());
    let scale_pow = 10i128.pow(u32::from(rate.scale()));
    let den = if extract {
        scale_pow + mantissa
    } else {
        scale_pow
    };
    let unit = i128::from(unit);
    // share * paid / unit = whole + rest / unit, and whole * mantissa / den =
    // q + r / den, so the result is q + (r * unit + rest * mantissa) / (unit * den).
    // Every intermediate stays below 2^126.
    let product = i128::from(share) * i128::from(paid);
    let (whole, rest) = (product / unit, product % unit);
    let (q, r) = (whole * mantissa / den, whole * mantissa % den);
    to_i64(q + round_half_up(r * unit + rest * mantissa, unit * den)?)
}

/// Returns `base * mantissa` and `10^scale`. Both fit in `i128` because
/// `|base| < 2^63`, `mantissa < 10^18` and `scale <= 18`.
fn scaled(base: i64, rate: Rate) -> (i128, i128) {
    (
        i128::from(base) * i128::from(rate.mantissa()),
        10i128.pow(u32::from(rate.scale())),
    )
}

/// Splits `total` across `weights` by largest remainder.
///
/// Returns one share per entry, in input order. Shares sum to `total` and are
/// never negative. Leftover units go to the largest remainders first; equal
/// remainders go to the smaller key, so the result does not depend on input
/// order. A negative total or weight, or a positive total with all-zero
/// weights, returns [`Error::InvalidAllocation`].
pub(crate) fn allocate<K: Ord>(total: i64, weights: &[(K, i64)]) -> Result<Vec<i64>, Error> {
    if total < 0 || weights.iter().any(|(_, weight)| *weight < 0) {
        return Err(Error::InvalidAllocation);
    }
    let sum: i128 = weights.iter().map(|(_, weight)| i128::from(*weight)).sum();
    if sum == 0 {
        return if total == 0 {
            Ok(vec![0; weights.len()])
        } else {
            Err(Error::InvalidAllocation)
        };
    }

    // total * weight < 2^126, and every share is at most total, so nothing
    // here can overflow.
    let mut shares = Vec::with_capacity(weights.len());
    let mut remainders = Vec::with_capacity(weights.len());
    for (_, weight) in weights {
        let product = i128::from(total) * i128::from(*weight);
        shares.push(product / sum);
        remainders.push(product % sum);
    }
    let leftover = i128::from(total) - shares.iter().sum::<i128>();

    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| {
        remainders[b]
            .cmp(&remainders[a])
            .then_with(|| weights[a].0.cmp(&weights[b].0))
    });
    for &index in order
        .iter()
        .take(usize::try_from(leftover).map_err(|_| Error::Overflow)?)
    {
        shares[index] += 1;
    }
    shares.into_iter().map(to_i64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn rate(input: &str) -> Rate {
        Rate::parse(input).unwrap()
    }

    #[test]
    fn round_half_up_rounds_away_from_zero() {
        assert_eq!(round_half_up(5, 2), Ok(3));
        assert_eq!(round_half_up(-5, 2), Ok(-3));
        assert_eq!(round_half_up(4, 3), Ok(1));
        assert_eq!(round_half_up(-4, 3), Ok(-1));
        assert_eq!(round_half_up(0, 7), Ok(0));
        assert_eq!(round_half_up(i128::MIN, 1), Err(Error::Overflow));
        assert_eq!(round_half_up(i128::MIN, 2), Ok(i128::MIN / 2));
        assert_eq!(round_half_up(i128::MAX, i128::MAX), Ok(1));
        assert_eq!(round_half_up(1, 0), Err(Error::Overflow));
        assert_eq!(round_half_up(1, -1), Err(Error::Overflow));
    }

    #[test]
    fn percent_and_extract_match_contract_vectors() {
        assert_eq!(extract_tax(10_000, rate("0.2")), Ok(1_667));
        assert_eq!(apply_percent(10_000, rate("0.0925")), Ok(925));
        assert_eq!(extract_tax(10_000, rate("0.1")), Ok(909));
        assert_eq!(apply_percent(9_091, rate("0.25")), Ok(2_273));
        assert_eq!(extract_tax(6_000, rate("0.1")), Ok(545));
        assert_eq!(extract_tax(3, rate("0.2")), Ok(1));
        assert_eq!(extract_tax(9, rate("0.2")), Ok(2));
        assert_eq!(apply_percent(-15, rate("0.1")), Ok(-2));
        assert_eq!(extract_tax(i64::MAX, rate("0")), Ok(0));
    }

    #[test]
    fn percent_off_rounds_down_at_an_exact_half() {
        assert_eq!(percent_off(14_405, rate("0.1")), Ok(1_440));
        assert_eq!(percent_off(3_333, rate("0.1")), Ok(333));
        assert_eq!(percent_off(9_999, rate("0.1")), Ok(1_000));
        assert_eq!(percent_off(5, rate("1")), Ok(5));
        assert_eq!(percent_off(i64::MAX, rate("0.5")), Ok(i64::MAX / 2));
    }

    #[test]
    fn fraction_tax_rounds_the_exact_fraction_once() {
        // 6000 of 12000 at 10800 paid is 5400, taxed exactly.
        assert_eq!(
            fraction_tax(6_000, 10_800, 12_000, rate("0.2"), true),
            Ok(900)
        );
        assert_eq!(
            fraction_tax(6_000, 10_800, 12_000, rate("0.1"), true),
            Ok(491)
        );
        // 3333 of 10000 at 8000 paid is 2666.4, extracted at 20% is 444.4.
        assert_eq!(
            fraction_tax(3_333, 8_000, 10_000, rate("0.2"), true),
            Ok(444)
        );
        assert_eq!(
            fraction_tax(3_333, 8_000, 10_000, rate("0.25"), false),
            Ok(667)
        );
        assert_eq!(fraction_tax(0, 0, 0, rate("0.2"), true), Ok(0));
        assert_eq!(
            fraction_tax(
                i64::MAX,
                i64::MAX,
                i64::MAX,
                rate("0.999999999999999999"),
                false
            ),
            Ok(i64::MAX - 9)
        );
    }

    #[test]
    fn apply_percent_overflows_past_i64() {
        assert_eq!(apply_percent(i64::MAX, rate("2")), Err(Error::Overflow));
        assert_eq!(
            apply_percent(i64::MAX, rate("999999999999999999")),
            Err(Error::Overflow)
        );
        assert_eq!(apply_percent(i64::MIN, rate("1")), Ok(i64::MIN));
    }

    #[test]
    fn allocate_splits_by_largest_remainder() {
        assert_eq!(
            allocate(2, &[("c", 500), ("b", 500), ("a", 500)]),
            Ok(vec![0, 1, 1])
        );
        assert_eq!(
            allocate(1_200, &[("standard", 6_000), ("reduced", 6_000)]),
            Ok(vec![600, 600])
        );
        assert_eq!(allocate(10, &[("a", 1), ("b", 2)]), Ok(vec![3, 7]));
        assert_eq!(allocate(0, &[("a", 0), ("b", 0)]), Ok(vec![0, 0]));
        assert_eq!(allocate::<&str>(0, &[]), Ok(vec![]));
        assert_eq!(allocate(1, &[("a", 0)]), Err(Error::InvalidAllocation));
        assert_eq!(allocate::<&str>(1, &[]), Err(Error::InvalidAllocation));
        assert_eq!(allocate(-1, &[("a", 1)]), Err(Error::InvalidAllocation));
        assert_eq!(
            allocate(1, &[("a", -1), ("b", 2)]),
            Err(Error::InvalidAllocation)
        );
        assert_eq!(
            allocate(i64::MAX, &[("a", i64::MAX), ("b", i64::MAX), ("c", 1)]),
            Ok(vec![i64::MAX / 2, i64::MAX / 2, 1])
        );
    }

    fn weights() -> impl Strategy<Value = Vec<(String, i64)>> {
        prop::collection::btree_map("[a-z]{1,4}", 0i64..=i64::MAX, 0..12)
            .prop_map(|map| map.into_iter().collect())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1_000))]

        #[test]
        fn round_half_up_is_within_half_of_exact(n in any::<i64>(), d in 1i64..=i64::MAX) {
            let (n, d) = (i128::from(n), i128::from(d));
            let rounded = round_half_up(n, d).unwrap();
            let diff = (rounded * d - n).abs();
            prop_assert!(diff * 2 <= d);
            prop_assert_eq!(round_half_up(-n, d).unwrap(), -rounded);
        }

        #[test]
        fn allocate_sums_to_total_without_negative_shares(total in 0i64..=i64::MAX, weights in weights()) {
            let all_zero = weights.iter().all(|(_, weight)| *weight == 0);
            match allocate(total, &weights) {
                Ok(shares) => {
                    prop_assert_eq!(shares.len(), weights.len());
                    prop_assert!(shares.iter().all(|share| *share >= 0));
                    prop_assert_eq!(shares.iter().map(|s| i128::from(*s)).sum::<i128>(), i128::from(total));
                }
                Err(error) => {
                    prop_assert!(all_zero && total > 0);
                    prop_assert_eq!(error, Error::InvalidAllocation);
                }
            }
        }

        #[test]
        fn allocate_ignores_input_order(
            total in 0i64..1_000_000,
            weights in prop::collection::btree_map("[a-z]{1,4}", 0i64..20, 1..12),
            seed: u64,
        ) {
            let sorted: Vec<(String, i64)> = weights.into_iter().collect();
            let mut shuffled = sorted.clone();
            // Deterministic Fisher-Yates driven by the generated seed.
            let mut state = seed;
            for i in (1..shuffled.len()).rev() {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                shuffled.swap(i, (state >> 33) as usize % (i + 1));
            }

            let by_key = |entries: &[(String, i64)]| {
                allocate(total, entries).map(|shares| {
                    entries.iter().map(|(key, _)| key.clone()).zip(shares).collect::<std::collections::BTreeMap<_, _>>()
                })
            };
            prop_assert_eq!(by_key(&sorted), by_key(&shuffled));
        }

        #[test]
        fn allocate_ties_go_to_the_smaller_key(keys in prop::collection::btree_set("[a-z]{1,4}", 2..10), extra in 1usize..10) {
            let keys: Vec<String> = keys.into_iter().collect();
            let leftover = extra % keys.len();
            let total = i64::try_from(keys.len() * 7 + leftover).unwrap();
            let mut weights: Vec<(String, i64)> = keys.iter().map(|key| (key.clone(), 1)).collect();
            weights.reverse();
            let shares = allocate(total, &weights).unwrap();
            for ((key, _), share) in weights.iter().zip(shares) {
                let rank = keys.iter().position(|k| k == key).unwrap();
                prop_assert_eq!(share, if rank < leftover { 8 } else { 7 });
            }
        }
    }
}
