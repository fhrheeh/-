//! Settlements and factions.
//!
//! A settlement's food is stored in milli-units: 1000 milli = 1 NPC-day of
//! food (one person fed for one day). Days of reserves:
//! `food_days = food_milli / 1000 / population` — e.g. 500_000 milli with
//! population 250 is 2 days of reserves.
//! All rates in the simulation use this single unit — no floats.

use crate::ids::{FactionId, SettlementId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settlement {
    pub id: SettlementId,
    pub name: String,
    pub faction: FactionId,
    pub center_cell: u32,
    /// Food reserves, milli-units (1000 = one NPC-day).
    pub food_milli: i64,
    /// Timber stockpile (plain units), produced by gatherers/builders,
    /// spent on construction (granaries, later: houses, walls).
    pub timber: i64,
    /// 0..=1000. Drives migration, unrest events, growth.
    pub morale: i32,
    /// Granary: raises storage cap and cuts spoilage. Built via command.
    pub granary: bool,
    pub founded_tick: u64,
    pub alive: bool,
}

impl Settlement {
    pub fn new(
        id: SettlementId,
        name: String,
        faction: FactionId,
        center_cell: u32,
        food_milli: i64,
        timber: i64,
        founded_tick: u64,
    ) -> Settlement {
        Settlement {
            id,
            name,
            faction,
            center_cell,
            food_milli,
            timber,
            morale: 600,
            granary: false,
            founded_tick,
            alive: true,
        }
    }

    /// Days of reserves left: food_milli / 1000 / population.
    pub fn food_days(&self, population: u32) -> i64 {
        if population == 0 {
            return i64::MAX / 2;
        }
        self.food_milli / 1000 / population as i64
    }

    /// Storage cap in milli-units.
    pub fn storage_cap_milli(&self, population: u32) -> i64 {
        let days: i64 = if self.granary { 200 } else { 90 };
        population as i64 * 1000 * days
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Faction {
    pub id: FactionId,
    pub name: String,
}
