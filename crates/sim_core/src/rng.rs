//! Counter-based deterministic RNG.
//!
//! The simulation never uses a single global RNG stream: the result of a
//! random draw must not depend on the order in which systems happen to run.
//! Instead every draw is a pure function of
//! `(world_seed, tick, entity_id, channel)`, so it is reproducible no matter
//! what else happened in the same tick, and stable under parallelisation.
//!
//! Algorithm: SplitMix64 (fast, good-enough avalanche for game purposes).

/// RNG "channels": separate namespaces so unrelated systems don't interfere.
pub mod channel {
    pub const WORLDGEN: u32 = 1;
    pub const SPAWN: u32 = 2;
    pub const DEMOGRAPHY: u32 = 3;
    pub const COMBAT: u32 = 4;
    pub const MIGRATION: u32 = 5;
    pub const TRADE: u32 = 6;
    pub const WANDER: u32 = 7;
    pub const ECONOMY: u32 = 8;
    pub const DIPLOMACY: u32 = 9;
}

/// Bump when the RNG algorithm changes; stored in saves.
pub const RNG_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
}

/// SplitMix64 finaliser: strong avalanche for sequential inputs.
pub fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform value in `0..n`. Uses multiply-high instead of modulo to
    /// avoid modulo bias on the low bits.
    pub fn next_range(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.next_u64();
        ((v as u128 * n as u128) >> 64) as u32
    }

    /// True with probability `permille / 1000` (permille clamped to 0..=1000).
    pub fn chance_permille(&mut self, permille: i32) -> bool {
        if permille <= 0 {
            return false;
        }
        if permille >= 1000 {
            return true;
        }
        self.next_range(1000) < permille as u32
    }
}

/// RNG whose stream is a pure function of (seed, tick, entity, channel).
/// Two calls with the same arguments always produce the same stream,
/// regardless of what else was drawn in between — this is what makes
/// order-of-execution irrelevant (see test `rng_at_is_order_independent`).
pub fn rng_at(seed: u64, tick: u64, entity: u64, channel: u32) -> Rng {
    let mut h = seed;
    h ^= mix64(tick);
    h ^= mix64(entity.wrapping_mul(0xD1B5_4A32_D192_ED03));
    h ^= mix64(channel as u64 + 0x2545_F491_4F6C_DD1D);
    Rng::new(mix64(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_at_is_order_independent() {
        // Draw in one order...
        let mut a = rng_at(42, 100, 7, channel::COMBAT);
        let a1 = a.next_u64();
        let mut b = rng_at(42, 100, 9, channel::WANDER);
        let _ = b.next_u64();
        let a2 = a.next_u64();

        // ...and in a different interleaving: identical results.
        let mut a2nd = rng_at(42, 100, 7, channel::COMBAT);
        assert_eq!(a2nd.next_u64(), a1);
        assert_eq!(a2nd.next_u64(), a2);

        // Different entity/channel/tick => different stream (sanity).
        let mut c = rng_at(42, 100, 8, channel::COMBAT);
        assert_ne!(c.next_u64(), a1);
        let mut d = rng_at(42, 101, 7, channel::COMBAT);
        assert_ne!(d.next_u64(), a1);
    }

    #[test]
    fn range_and_chance_bounds() {
        let mut r = Rng::new(1);
        for _ in 0..10_000 {
            assert!(r.next_range(7) < 7);
        }
        assert!(Rng::new(1).chance_permille(1000));
        assert!(!Rng::new(1).chance_permille(0));
    }
}
