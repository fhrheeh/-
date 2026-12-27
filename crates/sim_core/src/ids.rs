//! Stable entity identifiers.
//!
//! IDs are plain counters assigned at creation and never reused within a
//! save's lifetime. They are part of the saved state and of the command log,
//! so they must never depend on memory addresses or hash-map iteration order.

use std::fmt;

macro_rules! id_type {
    ($name:ident, $inner:ty) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub $inner);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(NpcId, u32);
id_type!(SettlementId, u32);
id_type!(FactionId, u32);
id_type!(EventId, u64);
