//! Versioned binary snapshot save/load.
//!
//! Hand-rolled on purpose: serde would work too, but a fixed layout makes
//! the format auditable and keeps the core dependency-free. The format is
//! append-only across versions: bump `SAVE_VERSION` and handle old versions
//! in `load` explicitly — never silently reinterpret bytes.
//!
//! A save contains everything needed to continue deterministically:
//! seed, tick, both time modes, RNG version, all entity state, pending
//! calendar entries, cooldowns, and the command log.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use crate::chronicle::{ChronicleRecord, RecordKind};
use crate::command::{Actor, Command, EffectKind, LogEntry, Role};
use crate::events::{EventInstance, EventKind};
use crate::grid::Grid;
use crate::ids::{EventId, FactionId, NpcId, SettlementId};
use crate::npc::{Job, Npc, Skills};
use crate::rng::RNG_VERSION;
use crate::settlement::{Faction, Settlement};
use crate::world::{PlayMode, SimError, TimeMode, WorldState};

pub const SAVE_VERSION: u32 = 1;
const MAGIC: &[u8; 4] = b"SIMW";

// ---------------------------------------------------------------- writer

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i16(&mut self, v: i16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn count(&mut self, n: usize) {
        self.u32(n as u32);
    }
    fn str(&mut self, s: &str) {
        self.count(s.len());
        self.bytes(s.as_bytes());
    }
    fn opt_u32(&mut self, v: Option<u32>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.u32(x);
            }
            None => self.u8(0),
        }
    }
    fn opt_u64(&mut self, v: Option<u64>) {
        match v {
            Some(x) => {
                self.u8(1);
                self.u64(x);
            }
            None => self.u8(0),
        }
    }
}

// ---------------------------------------------------------------- reader

struct R<'a> {
    buf: &'a [u8],
    pos: usize,
}
impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], SimError> {
        if self.pos + n > self.buf.len() {
            return Err(SimError::Corrupt(format!(
                "unexpected end at {} (need {})",
                self.pos, n
            )));
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, SimError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, SimError> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32, SimError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, SimError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i16(&mut self) -> Result<i16, SimError> {
        Ok(i16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, SimError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> Result<i64, SimError> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn count(&mut self) -> Result<usize, SimError> {
        Ok(self.u32()? as usize)
    }
    fn str(&mut self) -> Result<String, SimError> {
        let n = self.count()?;
        let b = self.take(n)?;
        String::from_utf8(b.to_vec()).map_err(|e| SimError::Corrupt(format!("bad utf8: {}", e)))
    }
    fn opt_u32(&mut self) -> Result<Option<u32>, SimError> {
        match self.u8()? {
            1 => Ok(Some(self.u32()?)),
            _ => Ok(None),
        }
    }
    fn opt_u64(&mut self) -> Result<Option<u64>, SimError> {
        match self.u8()? {
            1 => Ok(Some(self.u64()?)),
            _ => Ok(None),
        }
    }
    fn bool(&mut self) -> Result<bool, SimError> {
        Ok(self.u8()? != 0)
    }
}

fn write_command(w: &mut W, cmd: &Command) {
    w.u8(cmd.disc());
    match *cmd {
        Command::AssignJob { npc, job } => {
            w.u32(npc.0);
            w.u8(job.disc());
        }
        Command::BuildGranary { settlement } => w.u32(settlement.0),
        Command::TransferFood { from, to, amount_milli } => {
            w.u32(from.0);
            w.u32(to.0);
            w.i64(amount_milli);
        }
        Command::Negotiate { a, b, delta } => {
            w.u32(a.0);
            w.u32(b.0);
            w.i32(delta);
        }
        Command::Explore { npc, target_cell } => {
            w.u32(npc.0);
            w.u32(target_cell);
        }
        Command::ResolveConflict { attacker, defender } => {
            w.u32(attacker.0);
            w.u32(defender.0);
        }
        Command::CastEffect { npc, cell, kind } => {
            w.u32(npc.0);
            w.u32(cell);
            w.u8(match kind {
                EffectKind::Fertilize => 0,
            });
        }
        Command::Terraform { cell, delta_elev } => {
            w.u32(cell);
            w.i16(delta_elev);
        }
    }
}

fn read_command(r: &mut R) -> Result<Command, SimError> {
    Ok(match r.u8()? {
        0 => Command::AssignJob {
            npc: NpcId(r.u32()?),
            job: Job::from_disc(r.u8()?),
        },
        1 => Command::BuildGranary {
            settlement: SettlementId(r.u32()?),
        },
        2 => Command::TransferFood {
            from: SettlementId(r.u32()?),
            to: SettlementId(r.u32()?),
            amount_milli: r.i64()?,
        },
        3 => Command::Negotiate {
            a: FactionId(r.u32()?),
            b: FactionId(r.u32()?),
            delta: r.i32()?,
        },
        4 => Command::Explore {
            npc: NpcId(r.u32()?),
            target_cell: r.u32()?,
        },
        5 => Command::ResolveConflict {
            attacker: NpcId(r.u32()?),
            defender: NpcId(r.u32()?),
        },
        6 => Command::CastEffect {
            npc: NpcId(r.u32()?),
            cell: r.u32()?,
            kind: match r.u8()? {
                0 => EffectKind::Fertilize,
                _ => EffectKind::Fertilize,
            },
        },
        7 => Command::Terraform {
            cell: r.u32()?,
            delta_elev: r.i16()?,
        },
        d => return Err(SimError::Corrupt(format!("unknown command disc {}", d))),
    })
}

impl WorldState {
    pub fn save(&self) -> Vec<u8> {
        let mut w = W(Vec::new());
        w.bytes(MAGIC);
        w.u32(SAVE_VERSION);
        w.u32(RNG_VERSION);
        w.u64(self.seed);
        w.u64(self.tick);
        w.u8(self.time_mode.disc());
        w.u8(self.play_mode.disc());

        w.u32(self.grid.width);
        w.u32(self.grid.height);
        w.u16(self.grid.sea_level);
        for v in &self.grid.elevation {
            w.u16(*v);
        }
        for v in &self.grid.fertility {
            w.u16(*v);
        }
        for v in &self.grid.moisture {
            w.u16(*v);
        }
        w.bytes(&self.grid.terrain);

        w.opt_u32(self.player.map(|p| p.0));
        w.u32(self.focus_cell);
        w.u32(self.next_npc);
        w.u64(self.next_event);
        w.u64(self.next_seq);
        w.u64(self.next_schedule_seq);

        w.count(self.factions.len());
        for f in &self.factions {
            w.u32(f.id.0);
            w.str(&f.name);
        }
        for row in &self.relations {
            for &v in row {
                w.i32(v);
            }
        }

        w.count(self.settlements.len());
        for s in &self.settlements {
            w.u32(s.id.0);
            w.str(&s.name);
            w.u32(s.faction.0);
            w.u32(s.center_cell);
            w.i64(s.food_milli);
            w.i64(s.timber);
            w.i32(s.morale);
            w.u8(s.granary as u8);
            w.u64(s.founded_tick);
            w.u8(s.alive as u8);
        }

        w.count(self.npcs.len());
        for n in &self.npcs {
            w.u32(n.id.0);
            w.u32(n.settlement.0);
            w.u8(n.alive as u8);
            w.u8(n.job.disc());
            w.u32(n.cell);
            w.opt_u32(n.goal);
            w.u32(n.home_cell);
            w.u32(n.work_cell);
            w.i32(n.hunger);
            w.i32(n.energy);
            w.u32(n.skills.leadership);
            w.u32(n.skills.arcana);
            w.u32(n.skills.combat);
        }

        w.count(self.events.len());
        for e in &self.events {
            w.u64(e.id.0);
            w.u8(e.kind.disc());
            w.u32(e.settlement.0);
            w.u64(e.start_tick);
            w.u32(e.depth);
            w.opt_u64(e.caused_by.map(|c| c.0));
            w.u8(e.active as u8);
        }

        w.count(self.chronicle.len());
        for r in &self.chronicle {
            w.u64(r.tick);
            w.u8(r.kind.disc());
            w.opt_u32(r.settlement.map(|s| s.0));
            w.u64(r.subject);
            w.i32(r.amount);
            w.opt_u64(r.caused_by.map(|c| c.0));
        }

        w.count(self.cooldowns.len());
        for ((kind, sett), last) in &self.cooldowns {
            w.u8(*kind);
            w.u32(*sett);
            w.u64(*last);
        }

        let mut cal: Vec<(u64, u64, u32)> =
            self.calendar.clone().into_iter().map(|r| r.0).collect();
        cal.sort();
        w.count(cal.len());
        for (due, seq, sett) in cal {
            w.u64(due);
            w.u64(seq);
            w.u32(sett);
        }

        w.count(self.command_log.len());
        for e in &self.command_log {
            w.u64(e.tick);
            w.u64(e.seq);
            w.u8(e.actor.disc());
            if let Actor::Npc(id) = e.actor {
                w.u32(id.0);
            }
            w.u8(e.role.disc());
            write_command(&mut w, &e.cmd);
        }

        w.0
    }

    pub fn load(data: &[u8]) -> Result<WorldState, SimError> {
        let mut r = R { buf: data, pos: 0 };
        if r.take(4)? != MAGIC {
            return Err(SimError::Corrupt("bad magic".into()));
        }
        let version = r.u32()?;
        if version != SAVE_VERSION {
            return Err(SimError::UnsupportedVersion(version));
        }
        let rng_ver = r.u32()?;
        if rng_ver != RNG_VERSION {
            return Err(SimError::Corrupt(format!(
                "rng version {} != {}",
                rng_ver, RNG_VERSION
            )));
        }
        let seed = r.u64()?;
        let tick = r.u64()?;
        let time_mode = TimeMode::from_disc(r.u8()?);
        let play_mode = PlayMode::from_disc(r.u8()?);

        let width = r.u32()?;
        let height = r.u32()?;
        let sea_level = r.u16()?;
        let cells = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| SimError::Corrupt("grid size overflow".into()))?;
        let mut grid = Grid::new(width, height, sea_level);
        for i in 0..cells {
            grid.elevation[i] = r.u16()?;
        }
        for i in 0..cells {
            grid.fertility[i] = r.u16()?;
        }
        for i in 0..cells {
            grid.moisture[i] = r.u16()?;
        }
        grid.terrain = r.take(cells)?.to_vec();

        let player = r.opt_u32()?.map(NpcId);
        let focus_cell = r.u32()?;
        let next_npc = r.u32()?;
        let next_event = r.u64()?;
        let next_seq = r.u64()?;
        let next_schedule_seq = r.u64()?;

        let nf = r.count()?;
        let mut factions = Vec::with_capacity(nf);
        for _ in 0..nf {
            let id = FactionId(r.u32()?);
            let name = r.str()?;
            factions.push(Faction { id, name });
        }
        let mut relations = Vec::with_capacity(nf);
        for _ in 0..nf {
            let mut row = Vec::with_capacity(nf);
            for _ in 0..nf {
                row.push(r.i32()?);
            }
            relations.push(row);
        }

        let ns = r.count()?;
        let mut settlements = Vec::with_capacity(ns);
        for _ in 0..ns {
            settlements.push(Settlement {
                id: SettlementId(r.u32()?),
                name: r.str()?,
                faction: FactionId(r.u32()?),
                center_cell: r.u32()?,
                food_milli: r.i64()?,
                timber: r.i64()?,
                morale: r.i32()?,
                granary: r.bool()?,
                founded_tick: r.u64()?,
                alive: r.bool()?,
            });
        }

        let nn = r.count()?;
        let mut npcs = Vec::with_capacity(nn);
        for _ in 0..nn {
            npcs.push(Npc {
                id: NpcId(r.u32()?),
                settlement: SettlementId(r.u32()?),
                alive: r.bool()?,
                job: Job::from_disc(r.u8()?),
                cell: r.u32()?,
                goal: r.opt_u32()?,
                home_cell: r.u32()?,
                work_cell: r.u32()?,
                hunger: r.i32()?,
                energy: r.i32()?,
                skills: Skills {
                    leadership: r.u32()?,
                    arcana: r.u32()?,
                    combat: r.u32()?,
                },
            });
        }

        let ne = r.count()?;
        let mut events = Vec::with_capacity(ne);
        for _ in 0..ne {
            events.push(EventInstance {
                id: EventId(r.u64()?),
                kind: EventKind::from_disc(r.u8()?),
                settlement: SettlementId(r.u32()?),
                start_tick: r.u64()?,
                depth: r.u32()?,
                caused_by: r.opt_u64()?.map(EventId),
                active: r.bool()?,
            });
        }

        let nc = r.count()?;
        let mut chronicle = Vec::with_capacity(nc);
        for _ in 0..nc {
            chronicle.push(ChronicleRecord {
                tick: r.u64()?,
                kind: RecordKind::from_disc(r.u8()?),
                settlement: r.opt_u32()?.map(SettlementId),
                subject: r.u64()?,
                amount: r.i32()?,
                caused_by: r.opt_u64()?.map(EventId),
            });
        }

        let ncd = r.count()?;
        let mut cooldowns = BTreeMap::new();
        for _ in 0..ncd {
            let kind = r.u8()?;
            let sett = r.u32()?;
            let last = r.u64()?;
            cooldowns.insert((kind, sett), last);
        }

        let ncal = r.count()?;
        let mut calendar = BinaryHeap::new();
        for _ in 0..ncal {
            let due = r.u64()?;
            let seq = r.u64()?;
            let sett = r.u32()?;
            calendar.push(Reverse((due, seq, sett)));
        }

        let nlog = r.count()?;
        let mut command_log = Vec::with_capacity(nlog);
        for _ in 0..nlog {
            let tick = r.u64()?;
            let seq = r.u64()?;
            let actor = match r.u8()? {
                0 => Actor::Npc(NpcId(r.u32()?)),
                _ => Actor::System,
            };
            let role = Role::from_disc(r.u8()?);
            let cmd = read_command(&mut r)?;
            command_log.push(LogEntry { tick, seq, actor, role, cmd });
        }

        if r.pos != data.len() {
            return Err(SimError::Corrupt(format!(
                "trailing bytes: {} unread",
                data.len() - r.pos
            )));
        }

        let world = WorldState {
            seed,
            tick,
            time_mode,
            play_mode,
            grid,
            settlements,
            npcs,
            factions,
            relations,
            events,
            chronicle,
            command_log,
            cooldowns,
            calendar,
            player,
            focus_cell,
            next_npc,
            next_event,
            next_seq,
            next_schedule_seq,
        };
        world.validate().map_err(SimError::Corrupt)?;
        Ok(world)
    }
}
