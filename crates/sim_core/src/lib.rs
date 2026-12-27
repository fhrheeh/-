//! `sim_core` — deterministic world simulation, independent of any engine.
//!
//! Design contract (see docs/DESIGN.md):
//! - One `WorldState`, mutated only through `Command`s and the simulation
//!   drivers in `simulate`. Every role (leader, adventurer, politician,
//!   mage, god) is a permission lens over the same command set.
//! - Integer-only state (permille rates), counter-based RNG keyed by
//!   `(seed, tick, entity, channel)`, stable IDs in creation order.
//!   ⇒ same seed + same command log + same time mode ⇒ identical world
//!   hash and identical save bytes. Parallelism cannot change history.
//! - Hierarchical time: Detailed ticks near the player, monthly regional
//!   economy, yearly strategic demography. Fast-forward runs the coarse
//!   layers without rendering or pathfinding.

pub mod chronicle;
pub mod command;
pub mod events;
pub mod grid;
pub mod ids;
pub mod npc;
pub mod rng;
pub mod save;
pub mod settlement;
pub mod simulate;
pub mod time;
pub mod world;

pub use command::{Actor, Command, EffectKind, Role};
pub use ids::{EventId, FactionId, NpcId, SettlementId};
pub use npc::{Job, SkillKind};
pub use world::{GenesisConfig, PlayMode, SimError, TimeMode, WorldState};
