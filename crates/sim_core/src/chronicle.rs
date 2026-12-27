//! Chronicle: append-only causal log of what happened and why.
//!
//! A record is a *projection* of state changes, not a separate story system.
//! `caused_by` links effects to their triggering event, which is what makes
//! chains readable ("the granary was built → the shortage never came").
//!
//! Retention: detailed records are kept for the last 10 years only. Older
//! ones are collapsed into per-settlement yearly `YearSummary` records so
//! the chronicle (and the save) cannot grow without bound.

use crate::ids::{EventId, SettlementId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordKind {
    SettlementFounded,
    BuildGranary,
    FoodShortage,
    Migration,
    Harvest,
    Trade,
    Conflict,
    Diplomacy,
    PopulationChange,
    CastEffect,
    Terraform,
    YearSummary,
}

impl RecordKind {
    pub fn disc(&self) -> u8 {
        match self {
            RecordKind::SettlementFounded => 0,
            RecordKind::BuildGranary => 1,
            RecordKind::FoodShortage => 2,
            RecordKind::Migration => 3,
            RecordKind::Harvest => 4,
            RecordKind::Trade => 5,
            RecordKind::Conflict => 6,
            RecordKind::Diplomacy => 7,
            RecordKind::PopulationChange => 8,
            RecordKind::CastEffect => 9,
            RecordKind::Terraform => 10,
            RecordKind::YearSummary => 11,
        }
    }
    pub fn from_disc(d: u8) -> RecordKind {
        match d {
            0 => RecordKind::SettlementFounded,
            1 => RecordKind::BuildGranary,
            2 => RecordKind::FoodShortage,
            3 => RecordKind::Migration,
            4 => RecordKind::Harvest,
            5 => RecordKind::Trade,
            6 => RecordKind::Conflict,
            7 => RecordKind::Diplomacy,
            8 => RecordKind::PopulationChange,
            9 => RecordKind::CastEffect,
            10 => RecordKind::Terraform,
            _ => RecordKind::YearSummary,
        }
    }
    pub fn is_summary(&self) -> bool {
        *self == RecordKind::YearSummary
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChronicleRecord {
    pub tick: u64,
    pub kind: RecordKind,
    pub settlement: Option<SettlementId>,
    /// Generic subject id (npc/event/faction depending on kind).
    pub subject: u64,
    /// Kind-specific signed amount (people moved, milli-food moved, years...).
    pub amount: i32,
    pub caused_by: Option<EventId>,
}

impl ChronicleRecord {
    pub fn new(
        tick: u64,
        kind: RecordKind,
        settlement: Option<SettlementId>,
        subject: u64,
        amount: i32,
        caused_by: Option<EventId>,
    ) -> ChronicleRecord {
        ChronicleRecord { tick, kind, settlement, subject, amount, caused_by }
    }
}

/// Human-readable one-liner. `settlement_name` may be None for world events.
pub fn render(rec: &ChronicleRecord, settlement_name: Option<&str>) -> String {
    let place = settlement_name.unwrap_or("the wilds");
    let cause = match rec.caused_by {
        Some(e) => format!(" (caused by event #{})", e.0),
        None => String::new(),
    };
    let body = match rec.kind {
        RecordKind::SettlementFounded => format!("{} was founded", place),
        RecordKind::BuildGranary => format!("A granary was built in {}", place),
        RecordKind::FoodShortage => {
            format!("Food shortage in {} ({} days of reserves left)", place, rec.amount)
        }
        RecordKind::Migration => {
            format!("{} people migrated to {}", rec.amount, place)
        }
        RecordKind::Harvest => format!("Harvest gathered in {} (+{} food)", place, rec.amount),
        RecordKind::Trade => {
            format!("{} food traded into {}", rec.amount, place)
        }
        RecordKind::Conflict => format!("A conflict erupted near {} (subject {})", place, rec.subject),
        RecordKind::Diplomacy => format!("Diplomacy near {} (shift {})", place, rec.amount),
        RecordKind::PopulationChange => {
            format!("Population of {} changed by {}", place, rec.amount)
        }
        RecordKind::CastEffect => format!("Magic was worked near {} (subject {})", place, rec.subject),
        RecordKind::Terraform => format!("The land itself was reshaped near {}", place),
        RecordKind::YearSummary => {
            format!("{}: {} events summarized for the year", place, rec.amount)
        }
    };
    format!("{}{}", body, cause)
}
