//! Unified command layer — the single interface for every role.
//!
//! The leader assigns jobs and builds. The adventurer explores and fights.
//! The politician negotiates and moves food. The mage casts. The god (in
//! Creative mode) reshapes land. These are NOT separate game systems:
//! they are all `Command`s applied to one `WorldState` through one pipeline
//! with one permission check per mode. Adding a role later means adding
//! commands + permissions, never a second simulation.

use crate::chronicle::RecordKind;
use crate::grid::terrain;
use crate::ids::{FactionId, NpcId, SettlementId};
use crate::npc::{Job, SkillKind};
use crate::rng::{channel, rng_at};
use crate::world::{PlayMode, SimError, WorldState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Npc(NpcId),
    System,
}

impl Actor {
    pub fn disc(&self) -> u8 {
        match self {
            Actor::Npc(_) => 0,
            Actor::System => 1,
        }
    }
}

/// The lens the player acts through. A role grants permissions; it does
/// not own any simulation state of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Leader,
    Adventurer,
    Mage,
    God,
    System,
}

impl Role {
    pub fn disc(&self) -> u8 {
        match self {
            Role::Leader => 0,
            Role::Adventurer => 1,
            Role::Mage => 2,
            Role::God => 3,
            Role::System => 4,
        }
    }
    pub fn from_disc(d: u8) -> Role {
        match d {
            0 => Role::Leader,
            1 => Role::Adventurer,
            2 => Role::Mage,
            3 => Role::God,
            _ => Role::System,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    Fertilize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    AssignJob { npc: NpcId, job: Job },
    BuildGranary { settlement: SettlementId },
    TransferFood { from: SettlementId, to: SettlementId, amount_milli: i64 },
    Negotiate { a: FactionId, b: FactionId, delta: i32 },
    Explore { npc: NpcId, target_cell: u32 },
    ResolveConflict { attacker: NpcId, defender: NpcId },
    CastEffect { npc: NpcId, cell: u32, kind: EffectKind },
    Terraform { cell: u32, delta_elev: i16 },
}

impl Command {
    pub fn disc(&self) -> u8 {
        match self {
            Command::AssignJob { .. } => 0,
            Command::BuildGranary { .. } => 1,
            Command::TransferFood { .. } => 2,
            Command::Negotiate { .. } => 3,
            Command::Explore { .. } => 4,
            Command::ResolveConflict { .. } => 5,
            Command::CastEffect { .. } => 6,
            Command::Terraform { .. } => 7,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub tick: u64,
    pub seq: u64,
    pub actor: Actor,
    pub role: Role,
    pub cmd: Command,
}

pub const GRANARY_TIMBER_COST: i64 = 100;

impl WorldState {
    /// Apply one command through validation → permission → effect → log.
    /// On error nothing is mutated and nothing is logged (atomicity).
    /// Returns the command sequence number on success.
    pub fn apply_command(
        &mut self,
        actor: Actor,
        role: Role,
        cmd: Command,
    ) -> Result<u64, SimError> {
        self.check_permission(actor, role, &cmd)?;
        self.apply_validated(actor, role, &cmd)?;
        let seq = self.next_seq;
        self.next_seq += 1;
        let tick = self.tick;
        self.command_log.push(LogEntry { tick, seq, actor, role, cmd });
        Ok(seq)
    }

    fn check_permission(&self, actor: Actor, role: Role, cmd: &Command) -> Result<(), SimError> {
        // In Simulation mode a "god" actor may not rewrite the shared world:
        // unlimited interventions would make the autonomous history (and any
        // future co-op) meaningless. Creative mode is the sandbox.
        if role == Role::God && self.play_mode == PlayMode::Simulation && actor != Actor::System {
            return Err(SimError::PermissionDenied(
                "god commands require Creative mode".into(),
            ));
        }
        match cmd {
            Command::Terraform { .. } => {
                if role == Role::God || actor == Actor::System {
                    Ok(())
                } else {
                    Err(SimError::PermissionDenied(
                        "terraform requires the God role (Creative mode)".into(),
                    ))
                }
            }
            Command::CastEffect { npc, .. } => {
                if actor == Actor::System {
                    return Ok(());
                }
                if role != Role::Mage && role != Role::God {
                    return Err(SimError::PermissionDenied(
                        "casting requires the Mage role".into(),
                    ));
                }
                match self.npc(*npc) {
                    Some(n) if n.skills.level(SkillKind::Arcana) >= 1 || role == Role::God => Ok(()),
                    Some(_) => Err(SimError::InsufficientSkill {
                        required: "Arcana level 1".into(),
                    }),
                    None => Err(SimError::NotFound("caster npc".into())),
                }
            }
            Command::BuildGranary { .. } => {
                if actor == Actor::System || role == Role::God {
                    return Ok(());
                }
                match actor {
                    Actor::Npc(id) => match self.npc(id) {
                        Some(n) if n.skills.level(SkillKind::Leadership) >= 1 => Ok(()),
                        Some(_) => Err(SimError::InsufficientSkill {
                            required: "Leadership level 1".into(),
                        }),
                        None => Err(SimError::NotFound("actor npc".into())),
                    },
                    Actor::System => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    fn grant_xp(&mut self, actor: Actor, kind: SkillKind, amount: u32) {
        if let Actor::Npc(id) = actor {
            if let Some(n) = self.npc_mut(id) {
                n.skills.add_xp(kind, amount);
            }
        }
    }

    fn apply_validated(&mut self, actor: Actor, role: Role, cmd: &Command) -> Result<(), SimError> {
        match *cmd {
            Command::AssignJob { npc, job } => {
                let n = self
                    .npc_mut(npc)
                    .ok_or_else(|| SimError::NotFound("npc".into()))?;
                if !n.alive {
                    return Err(SimError::InvalidTarget("npc is dead".into()));
                }
                n.job = job;
                self.grant_xp(actor, SkillKind::Leadership, 5);
                Ok(())
            }
            Command::BuildGranary { settlement } => {
                let s = self
                    .settlement_mut(settlement)
                    .ok_or_else(|| SimError::NotFound("settlement".into()))?;
                if !s.alive {
                    return Err(SimError::InvalidTarget("settlement is ruined".into()));
                }
                if s.granary {
                    return Err(SimError::InvalidTarget("granary already built".into()));
                }
                if s.timber < GRANARY_TIMBER_COST {
                    return Err(SimError::InsufficientResource(format!(
                        "granary needs {} timber, has {}",
                        GRANARY_TIMBER_COST, s.timber
                    )));
                }
                s.timber -= GRANARY_TIMBER_COST;
                s.granary = true;
                let tick = self.tick;
                self.push_chronicle(RecordKind::BuildGranary, Some(settlement), actor_subject(actor), 1, None, tick);
                self.grant_xp(actor, SkillKind::Leadership, 25);
                Ok(())
            }
            Command::TransferFood { from, to, amount_milli } => {
                if amount_milli <= 0 {
                    return Err(SimError::InvalidTarget("amount must be positive".into()));
                }
                if from == to {
                    return Err(SimError::InvalidTarget("from == to".into()));
                }
                let from_food = self
                    .settlement(from)
                    .ok_or_else(|| SimError::NotFound("source settlement".into()))?
                    .food_milli;
                if self.settlement(to).is_none() {
                    return Err(SimError::NotFound("destination settlement".into()));
                }
                if from_food < amount_milli {
                    return Err(SimError::InsufficientResource(
                        "source settlement lacks that much food".into(),
                    ));
                }
                self.settlement_mut(from).unwrap().food_milli -= amount_milli;
                self.settlement_mut(to).unwrap().food_milli += amount_milli;
                self.grant_xp(actor, SkillKind::Leadership, 5);
                Ok(())
            }
            Command::Negotiate { a, b, delta } => {
                let n = self.factions.len() as u32;
                if a.0 >= n || b.0 >= n {
                    return Err(SimError::NotFound("faction".into()));
                }
                if a == b {
                    return Err(SimError::InvalidTarget("cannot negotiate with self".into()));
                }
                let d = delta.clamp(-1000, 1000);
                let cur = self.relations[a.0 as usize][b.0 as usize];
                let new = (cur + d).clamp(-1000, 1000);
                self.relations[a.0 as usize][b.0 as usize] = new;
                self.relations[b.0 as usize][a.0 as usize] = new;
                let tick = self.tick;
                self.push_chronicle(RecordKind::Diplomacy, None, a.0 as u64, d, None, tick);
                self.grant_xp(actor, SkillKind::Leadership, 15);
                let _ = role;
                Ok(())
            }
            Command::Explore { npc, target_cell } => {
                if target_cell as usize >= self.grid.cell_count() {
                    return Err(SimError::InvalidTarget("target cell out of bounds".into()));
                }
                if self.grid.is_water(target_cell as usize) {
                    return Err(SimError::InvalidTarget("target cell is water".into()));
                }
                let n = self
                    .npc_mut(npc)
                    .ok_or_else(|| SimError::NotFound("npc".into()))?;
                if !n.alive {
                    return Err(SimError::InvalidTarget("npc is dead".into()));
                }
                n.goal = Some(target_cell);
                self.grant_xp(actor, SkillKind::Combat, 5);
                Ok(())
            }
            Command::ResolveConflict { attacker, defender } => {
                if attacker == defender {
                    return Err(SimError::InvalidTarget("attacker == defender".into()));
                }
                let (a, d) = match (self.npc(attacker), self.npc(defender)) {
                    (Some(a), Some(d)) if a.alive && d.alive => (a, d),
                    _ => return Err(SimError::InvalidTarget("both combatants must be alive".into())),
                };
                let a_lvl = a.skills.level(SkillKind::Combat) as i32;
                let d_lvl = d.skills.level(SkillKind::Combat) as i32;
                let seed = self.seed;
                let tick = self.tick;
                let mut rng = rng_at(seed, tick, attacker.0 as u64, channel::COMBAT);
                let roll = rng.next_range(1000) as i32;
                let chance = 550 + (a_lvl - d_lvl) * 50;
                let attacker_wins = roll < chance;
                let (winner, loser, won) = if attacker_wins {
                    (attacker, defender, 1)
                } else {
                    (defender, attacker, -1)
                };
                let l = self.npc_mut(loser).unwrap();
                l.hunger = (l.hunger + 250).min(1000);
                l.energy = (l.energy - 300).max(0);
                if let Actor::Npc(act) = actor {
                    let _ = act; // xp goes to the winner below
                }
                if let Some(w) = self.npc_mut(winner) {
                    w.skills.add_xp(SkillKind::Combat, 30);
                }
                let shome = self.npc(winner).and_then(|n| Some(n.settlement));
                self.push_chronicle(RecordKind::Conflict, shome, winner.0 as u64, won, None, tick);
                Ok(())
            }
            Command::CastEffect { npc, cell, kind } => {
                let idx = cell as usize;
                if idx >= self.grid.cell_count() {
                    return Err(SimError::InvalidTarget("cell out of bounds".into()));
                }
                if self.grid.is_water(idx) {
                    return Err(SimError::InvalidTarget("cannot cast on water".into()));
                }
                if self.npc(npc).is_none() {
                    return Err(SimError::NotFound("caster npc".into()));
                }
                match kind {
                    EffectKind::Fertilize => {
                        let f = &mut self.grid.fertility[idx];
                        *f = (*f).saturating_add(150).min(1000);
                        self.grid.recompute_terrain_at(idx);
                    }
                }
                let tick = self.tick;
                let home = self.npc(npc).map(|n| n.settlement);
                self.push_chronicle(RecordKind::CastEffect, home, cell as u64, 150, None, tick);
                self.grant_xp(actor, SkillKind::Arcana, 20);
                Ok(())
            }
            Command::Terraform { cell, delta_elev } => {
                let idx = cell as usize;
                if idx >= self.grid.cell_count() {
                    return Err(SimError::InvalidTarget("cell out of bounds".into()));
                }
                let e = &mut self.grid.elevation[idx];
                *e = (*e as i32 + delta_elev as i32).clamp(0, 1000) as u16;
                self.grid.recompute_terrain_at(idx);
                if self.grid.terrain[idx] == terrain::DEEP_WATER {
                    // Terraforming the sea floor is allowed in Creative;
                    // terrain layer already recomputed above.
                }
                let tick = self.tick;
                self.push_chronicle(RecordKind::Terraform, None, cell as u64, delta_elev as i32, None, tick);
                Ok(())
            }
        }
    }
}

fn actor_subject(actor: Actor) -> u64 {
    match actor {
        Actor::Npc(id) => id.0 as u64,
        Actor::System => u64::MAX,
    }
}
