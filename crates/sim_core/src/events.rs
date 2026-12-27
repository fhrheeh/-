//! Event templates and instances.
//!
//! Templates are code-defined for now (a small fixed registry); instances
//! are data. An event is never just text: spawning an instance immediately
//! applies a state change (morale, food, population movement...) and writes
//! a chronicle record with a `caused_by` link. Chains are capped:
//! at most 3 active events per settlement, depth at most 4, and every
//! template has a cooldown — otherwise a starving settlement would emit
//! thousands of identical shortages.

use crate::ids::{EventId, SettlementId};

pub const MAX_ACTIVE_EVENTS: usize = 500;
pub const MAX_EVENTS_PER_SETTLEMENT: usize = 3;
pub const MAX_CHAIN_DEPTH: u32 = 4;
/// 30 days between two firings of the same template in the same settlement.
pub const EVENT_COOLDOWN_TICKS: u64 = 30 * 144;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// Calendar-triggered (autumn): farmers bring in a bonus.
    Harvest,
    /// Conditional: reserves below 10 days.
    FoodShortage,
    /// Conditional child of FoodShortage: reserves below 3 days.
    Migration,
    /// Conditional: neighbour has surplus, we are low.
    Trade,
}

impl EventKind {
    pub fn disc(&self) -> u8 {
        match self {
            EventKind::Harvest => 0,
            EventKind::FoodShortage => 1,
            EventKind::Migration => 2,
            EventKind::Trade => 3,
        }
    }
    pub fn from_disc(d: u8) -> EventKind {
        match d {
            0 => EventKind::Harvest,
            1 => EventKind::FoodShortage,
            2 => EventKind::Migration,
            _ => EventKind::Trade,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInstance {
    pub id: EventId,
    pub kind: EventKind,
    pub settlement: SettlementId,
    pub start_tick: u64,
    pub depth: u32,
    pub caused_by: Option<EventId>,
    pub active: bool,
}
