//! A small deterministic random number generator (SplitMix64) and a spread
//! sample. Test results must not change with the version of a dependency.

const GOLDEN: u64 = 0x9E37_79B9_7F4A_7C15;

#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
    /// A generator for one purpose, from a seed and the values that name the
    /// purpose.
    pub(crate) fn new(seed: u64, parts: &[u64]) -> Self {
        let mut rng = Rng(seed);
        for &part in parts {
            rng.0 = rng.next() ^ part;
        }
        rng
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(GOLDEN);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value below `limit`. `limit` must not be 0.
    pub(crate) fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

fn greatest_common_divisor(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Element `index` of a seeded order of `0..total`. The first elements of the
/// order are spread evenly over the range. `index` must be below `total`.
pub(crate) fn spread(index: u64, total: u64, seed: u64) -> u64 {
    // A step near the golden section of the range, with no common divisor.
    let mut step = ((u128::from(total) * u128::from(GOLDEN)) >> 64) as u64;
    step = step.max(1);
    while greatest_common_divisor(step, total) != 1 {
        step += 1;
    }
    let position = u128::from(seed % total) + u128::from(index) * u128::from(step);
    (position % u128::from(total)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_is_a_permutation() {
        for total in 1..200 {
            let mut seen: Vec<u64> = (0..total).map(|i| spread(i, total, 12345)).collect();
            seen.sort_unstable();
            assert_eq!(seen, (0..total).collect::<Vec<_>>());
        }
    }

    #[test]
    fn spread_accepts_the_largest_range() {
        assert!(spread(u64::MAX - 1, u64::MAX, u64::MAX) < u64::MAX);
    }

    #[test]
    fn the_start_of_the_order_covers_the_range() {
        let mut quarters = [0; 4];
        for i in 0..40 {
            quarters[(spread(i, 1000, 3) / 250) as usize] += 1;
        }
        assert!(quarters.iter().all(|&count| count >= 8), "{quarters:?}");
    }
}
