//! WorldState: the single source of truth.
//!
//! Everything — generator, editor, player commands, events, future LAN
//! replication — reads and mutates this one structure. The Bevy app later
//! only *presents* it; it never owns simulation state (Bevy ECS is
//! deliberately not used for the deterministic core: ECS iteration order
//! and parallel schedules must not influence history).

use std::collections::{BTreeMap, BinaryHeap};
use std::cmp::Reverse;
use std::fmt;

use crate::chronicle::{render, ChronicleRecord, RecordKind};
use crate::command::LogEntry;
use crate::events::EventInstance;
use crate::grid::{self, Grid};
use crate::ids::{EventId, FactionId, NpcId, SettlementId};
use crate::npc::{Job, Npc};
use crate::rng::{channel, rng_at};
use crate::settlement::{Faction, Settlement};
use crate::time::{self, TICKS_PER_YEAR};

#[derive(Debug, Clone, PartialEq)]
pub enum SimError {
    NotFound(String),
    InvalidTarget(String),
    InsufficientResource(String),
    InsufficientSkill { required: String },
    PermissionDenied(String),
    Corrupt(String),
    UnsupportedVersion(u32),
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimError::NotFound(s) => write!(f, "not found: {}", s),
            SimError::InvalidTarget(s) => write!(f, "invalid target: {}", s),
            SimError::InsufficientResource(s) => write!(f, "insufficient resource: {}", s),
            SimError::InsufficientSkill { required } => {
                write!(f, "insufficient skill: needs {}", required)
            }
            SimError::PermissionDenied(s) => write!(f, "permission denied: {}", s),
            SimError::Corrupt(s) => write!(f, "corrupt save: {}", s),
            SimError::UnsupportedVersion(v) => write!(f, "unsupported save version: {}", v),
        }
    }
}
impl std::error::Error for SimError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeMode {
    /// Real-time play near the player (10-minute ticks).
    Detailed,
    /// Coarse fast-forward over years at month/year granularity.
    Historical,
}
impl TimeMode {
    pub fn disc(&self) -> u8 {
        match self {
            TimeMode::Detailed => 0,
            TimeMode::Historical => 1,
        }
    }
    pub fn from_disc(d: u8) -> TimeMode {
        match d {
            1 => TimeMode::Historical,
            _ => TimeMode::Detailed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    /// Autonomous world: god commands are denied (without them, history
    /// and future co-op have no meaning).
    Simulation,
    /// Creative sandbox: god/editor commands allowed.
    Creative,
}
impl PlayMode {
    pub fn disc(&self) -> u8 {
        match self {
            PlayMode::Simulation => 0,
            PlayMode::Creative => 1,
        }
    }
    pub fn from_disc(d: u8) -> PlayMode {
        match d {
            1 => PlayMode::Creative,
            _ => PlayMode::Simulation,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorldState {
    pub seed: u64,
    pub tick: u64,
    pub time_mode: TimeMode,
    pub play_mode: PlayMode,
    pub grid: Grid,
    pub settlements: Vec<Settlement>,
    pub npcs: Vec<Npc>,
    pub factions: Vec<Faction>,
    /// Symmetric permille relations, `relations[a][b]`, diagonal = 1000.
    pub relations: Vec<Vec<i32>>,
    pub events: Vec<EventInstance>,
    pub chronicle: Vec<ChronicleRecord>,
    /// Every successfully applied command, in order. Excluded from the
    /// world hash (it is history, not state) but included in saves.
    pub command_log: Vec<LogEntry>,
    /// (event kind disc, settlement) -> last firing tick.
    pub cooldowns: BTreeMap<(u8, u32), u64>,
    /// Calendar queue: (due_tick, sequence, settlement).
    pub calendar: BinaryHeap<Reverse<(u64, u64, u32)>>,
    pub player: Option<NpcId>,
    /// Center of the detailed-simulation zone (follows the player avatar).
    pub focus_cell: u32,
    pub next_npc: u32,
    pub next_event: u64,
    pub next_seq: u64,
    pub next_schedule_seq: u64,
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GenesisConfig {
    pub seed: u64,
    pub width: u32,
    pub height: u32,
    pub sea_level: u16,
    pub settlements: usize,
    pub total_npcs: u32,
    pub factions: usize,
    pub player: bool,
    pub play_mode: PlayMode,
}

impl Default for GenesisConfig {
    /// The MVP prototype scale from the design doc: 128x128, ~1000 NPCs,
    /// 4 settlements. Target scale (1024x1024, 50k NPCs) is a parameter
    /// change, not an architecture change — see examples/bench.rs.
    fn default() -> Self {
        GenesisConfig {
            seed: 0xC0FFEE,
            width: 128,
            height: 128,
            sea_level: 380,
            settlements: 4,
            total_npcs: 1000,
            factions: 2,
            player: true,
            play_mode: PlayMode::Simulation,
        }
    }
}

fn find_land_near<F: Fn(&Grid, usize) -> bool>(
    grid: &Grid,
    cx: i32,
    cy: i32,
    max_r: i32,
    pred: F,
) -> Option<usize> {
    for r in 0..=max_r {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dy.abs()) != r {
                    continue;
                }
                let x = cx + dx;
                let y = cy + dy;
                if x < 0 || y < 0 || x >= grid.width as i32 || y >= grid.height as i32 {
                    continue;
                }
                let idx = grid.idx(x as u32, y as u32);
                if pred(grid, idx) {
                    return Some(idx);
                }
            }
        }
    }
    None
}

impl WorldState {
    /// Create a fresh world ("genesis"). Pure function of the config:
    /// same config → identical world, bit for bit.
    pub fn generate(cfg: &GenesisConfig) -> WorldState {
        let grid = grid::generate(cfg.seed, cfg.width, cfg.height, cfg.sea_level);
        let mut rng = rng_at(cfg.seed, 0, 0, channel::WORLDGEN);

        // Factions + symmetric initial relations.
        let nf = cfg.factions.max(1);
        let mut factions = Vec::with_capacity(nf);
        let mut used_names: Vec<String> = Vec::new();
        for i in 0..nf {
            let name = unique_name(&grid::generate_name(&mut rng), &mut used_names);
            factions.push(Faction { id: FactionId(i as u32), name });
        }
        let mut relations = vec![vec![0i32; nf]; nf];
        for a in 0..nf {
            relations[a][a] = 1000;
            for b in (a + 1)..nf {
                let v = rng.next_range(401) as i32 - 200;
                relations[a][b] = v;
                relations[b][a] = v;
            }
        }

        // Settlement placement: fertile land, spaced apart. Spacing derives
        // from the settlement count so both 4 settlements on a 128-map and
        // 200 on a continent fit sensibly.
        let per_settlement = (cfg.width as u64 * cfg.height as u64)
            / (cfg.settlements.max(1) as u64);
        let spacing = crate::npc::isqrt(per_settlement as u32) as i32;
        let min_dist = (spacing * 7 / 10).max(4);
        let mut centers: Vec<usize> = Vec::new();
        let mut attempts = 0;
        while centers.len() < cfg.settlements && attempts < 40_000 {
            attempts += 1;
            let x = rng.next_range(cfg.width) as i32;
            let y = rng.next_range(cfg.height) as i32;
            let idx = grid.idx(x as u32, y as u32);
            if !grid.is_land(idx) || grid.elevation[idx] > 780 || grid.fertility[idx] <= 340 {
                continue;
            }
            let too_close = centers.iter().any(|&c| {
                let (ox, oy) = grid.xy(c);
                let dx = x - ox as i32;
                let dy = y - oy as i32;
                dx * dx + dy * dy < min_dist * min_dist
            });
            if !too_close {
                centers.push(idx);
            }
        }
        // Relaxed fallback pass (tiny/odd maps must still genesis).
        attempts = 0;
        while centers.len() < cfg.settlements && attempts < 40_000 {
            attempts += 1;
            let x = rng.next_range(cfg.width) as i32;
            let y = rng.next_range(cfg.height) as i32;
            let idx = grid.idx(x as u32, y as u32);
            if !grid.is_land(idx) {
                continue;
            }
            let too_close = centers.iter().any(|&c| {
                let (ox, oy) = grid.xy(c);
                (x - ox as i32).abs() < 4 && (y - oy as i32).abs() < 4
            });
            if !too_close {
                centers.push(idx);
            }
        }
        if centers.is_empty() {
            // Degenerate map (all water): place one settlement at the
            // highest cell so genesis never panics. validate() will still
            // pass; the world is just a bad place to live.
            let mut best = 0usize;
            for i in 1..grid.cell_count() {
                if grid.elevation[i] > grid.elevation[best] {
                    best = i;
                }
            }
            centers.push(best);
        }

        let n_sett = centers.len();
        let base_pop = if n_sett > 0 { cfg.total_npcs / n_sett as u32 } else { 0 };
        let remainder = if n_sett > 0 { cfg.total_npcs % n_sett as u32 } else { 0 };

        let mut settlements: Vec<Settlement> = Vec::with_capacity(n_sett);
        for (i, &center) in centers.iter().enumerate() {
            let pop = base_pop + if (i as u32) < remainder { 1 } else { 0 };
            let name = unique_name(&grid::generate_name(&mut rng), &mut used_names);
            settlements.push(Settlement::new(
                SettlementId(i as u32),
                name,
                FactionId((i % nf) as u32),
                center as u32,
                pop as i64 * 1000 * 120, // 120 days of reserves at genesis
                150,                     // starting timber: enough for one granary
                0,
            ));
        }

        // NPCs.
        let mut npcs: Vec<Npc> = Vec::with_capacity(cfg.total_npcs as usize);
        let mut next_id: u32 = 0;
        for s in &settlements {
            let pop = base_pop + if s.id.0 < remainder { 1 } else { 0 };
            let (cx, cy) = grid.xy(s.center_cell as usize);
            let work_cell = find_land_near(&grid, cx as i32, cy as i32, 16, |g, idx| {
                g.is_land(idx) && g.fertility[idx] > 450
            })
            .unwrap_or(s.center_cell as usize) as u32;
            for _ in 0..pop {
                let mut r = rng_at(cfg.seed, 0, next_id as u64, channel::SPAWN);
                let roll = r.next_range(100);
                let job = match roll {
                    0..=39 => Job::Farmer,
                    40..=49 => Job::Builder,
                    50..=69 => Job::Gatherer,
                    _ => Job::Idle,
                };
                let dx = r.next_range(7) as i32 - 3;
                let dy = r.next_range(7) as i32 - 3;
                let cell = find_land_near(&grid, cx as i32 + dx, cy as i32 + dy, 6, |g, idx| {
                    g.is_land(idx)
                })
                .unwrap_or(s.center_cell as usize) as u32;
                npcs.push(Npc::new(
                    NpcId(next_id),
                    s.id,
                    cell,
                    s.center_cell,
                    work_cell,
                    job,
                ));
                next_id += 1;
            }
        }

        // Player avatar: first NPC, starts with Leadership level 1 so the
        // very first orders (build a granary) are legal.
        let player = if cfg.player && !npcs.is_empty() {
            npcs[0].skills.leadership = 100;
            Some(NpcId(0))
        } else {
            None
        };
        let focus_cell = match player {
            Some(pid) => npcs[pid.0 as usize].cell,
            None => settlements.first().map(|s| s.center_cell).unwrap_or(0),
        };

        let mut world = WorldState {
            seed: cfg.seed,
            tick: 0,
            time_mode: TimeMode::Detailed,
            play_mode: cfg.play_mode,
            grid,
            settlements,
            npcs,
            factions,
            relations,
            events: Vec::new(),
            chronicle: Vec::new(),
            command_log: Vec::new(),
            cooldowns: BTreeMap::new(),
            calendar: BinaryHeap::new(),
            player,
            focus_cell,
            next_npc: next_id,
            next_event: 0,
            next_seq: 0,
            next_schedule_seq: 0,
        };

        // Calendar: first harvest for every settlement.
        let first_harvest = time::next_autumn_start(0);
        let ids: Vec<SettlementId> = world.settlements.iter().map(|s| s.id).collect();
        for sid in ids {
            world.schedule(first_harvest, sid);
            let pop = world.population_of(sid);
            world.push_chronicle(
                RecordKind::SettlementFounded,
                Some(sid),
                sid.0 as u64,
                pop as i32,
                None,
                0,
            );
        }
        world
    }

    // -- scheduling ---------------------------------------------------------

    pub fn schedule(&mut self, due_tick: u64, settlement: SettlementId) {
        let seq = self.next_schedule_seq;
        self.next_schedule_seq += 1;
        self.calendar.push(Reverse((due_tick, seq, settlement.0)));
    }

    // -- accessors ----------------------------------------------------------

    pub fn npc(&self, id: NpcId) -> Option<&Npc> {
        self.npcs.get(id.0 as usize)
    }
    pub fn npc_mut(&mut self, id: NpcId) -> Option<&mut Npc> {
        self.npcs.get_mut(id.0 as usize)
    }
    pub fn settlement(&self, id: SettlementId) -> Option<&Settlement> {
        self.settlements.get(id.0 as usize)
    }
    pub fn settlement_mut(&mut self, id: SettlementId) -> Option<&mut Settlement> {
        self.settlements.get_mut(id.0 as usize)
    }

    pub fn population_of(&self, sid: SettlementId) -> u32 {
        self.npcs.iter().filter(|n| n.alive && n.settlement == sid).count() as u32
    }

    /// Alive population per settlement, one pass, indexed by settlement id.
    pub fn population_counts(&self) -> Vec<u32> {
        let mut v = vec![0u32; self.settlements.len()];
        for n in &self.npcs {
            if n.alive {
                v[n.settlement.0 as usize] += 1;
            }
        }
        v
    }

    pub fn faction_power(&self, fid: FactionId) -> i32 {
        let counts = self.population_counts();
        self.settlements
            .iter()
            .filter(|s| s.alive && s.faction == fid)
            .map(|s| counts[s.id.0 as usize] as i32)
            .sum()
    }

    pub fn push_chronicle(
        &mut self,
        kind: RecordKind,
        settlement: Option<SettlementId>,
        subject: u64,
        amount: i32,
        caused_by: Option<EventId>,
        tick: u64,
    ) {
        self.chronicle.push(ChronicleRecord {
            tick,
            kind,
            settlement,
            subject,
            amount,
            caused_by,
        });
    }

    pub fn chronicle_line(&self, rec: &ChronicleRecord) -> String {
        let name = rec
            .settlement
            .and_then(|sid| self.settlement(sid))
            .map(|s| s.name.as_str());
        format!("[{}] {}", time::format_date(rec.tick), render(rec, name))
    }

    /// Collapse detailed records older than 10 years into yearly summaries.
    /// Returns how many records were removed.
    pub fn summarize_chronicle(&mut self) -> usize {
        let threshold = self.tick.saturating_sub(10 * TICKS_PER_YEAR);
        if threshold == 0 {
            return 0;
        }
        let mut old: Vec<ChronicleRecord> = Vec::new();
        let mut kept: Vec<ChronicleRecord> = Vec::new();
        for rec in self.chronicle.drain(..) {
            if rec.tick < threshold && !rec.kind.is_summary() {
                old.push(rec);
            } else {
                kept.push(rec);
            }
        }
        if old.is_empty() {
            self.chronicle = kept;
            return 0;
        }
        // group by (settlement disc, year), BTreeMap keeps deterministic order
        let mut groups: BTreeMap<(u32, u64), (u64, i32)> = BTreeMap::new();
        for rec in &old {
            let disc = rec.settlement.map(|s| s.0).unwrap_or(u32::MAX);
            let year = rec.tick / TICKS_PER_YEAR;
            let e = groups.entry((disc, year)).or_insert((rec.tick, 0));
            if rec.tick < e.0 {
                e.0 = rec.tick;
            }
            e.1 += 1;
        }
        let removed = old.len();
        let mut out: Vec<ChronicleRecord> = Vec::with_capacity(kept.len() + groups.len());
        for ((disc, year), (first_tick, count)) in groups {
            out.push(ChronicleRecord {
                tick: first_tick,
                kind: RecordKind::YearSummary,
                settlement: if disc == u32::MAX { None } else { Some(SettlementId(disc)) },
                subject: year,
                amount: count,
                caused_by: None,
            });
        }
        out.extend(kept);
        self.chronicle = out;
        removed
    }

    // -- invariants -----------------------------------------------------------

    /// Structural sanity: everything the editor/generator/commands produce
    /// must satisfy these, or it never enters the world.
    pub fn validate(&self) -> Result<(), String> {
        let cells = self.grid.cell_count();
        if self.grid.elevation.len() != cells
            || self.grid.fertility.len() != cells
            || self.grid.moisture.len() != cells
            || self.grid.terrain.len() != cells
        {
            return Err("grid layer size mismatch".into());
        }
        for (i, s) in self.settlements.iter().enumerate() {
            if s.id.0 as usize != i {
                return Err(format!("settlement index {} has id {}", i, s.id.0));
            }
            if s.center_cell as usize >= cells {
                return Err(format!("settlement {} center out of bounds", s.id));
            }
            if !(0..=1000).contains(&s.morale) {
                return Err(format!("settlement {} morale out of range", s.id));
            }
            if s.faction.0 as usize >= self.factions.len() {
                return Err(format!("settlement {} faction out of range", s.id));
            }
        }
        for (i, n) in self.npcs.iter().enumerate() {
            if n.id.0 as usize != i {
                return Err(format!("npc index {} has id {}", i, n.id.0));
            }
            if n.cell as usize >= cells {
                return Err(format!("npc {} cell out of bounds", n.id));
            }
            if n.settlement.0 as usize >= self.settlements.len() {
                return Err(format!("npc {} settlement out of range", n.id));
            }
            if !(0..=1000).contains(&n.hunger) || !(0..=1000).contains(&n.energy) {
                return Err(format!("npc {} needs out of range", n.id));
            }
        }
        if self.next_npc as usize != self.npcs.len() {
            return Err("next_npc counter mismatch".into());
        }
        if self.relations.len() != self.factions.len() {
            return Err("relations matrix size mismatch".into());
        }
        for row in &self.relations {
            if row.len() != self.factions.len() {
                return Err("relations row size mismatch".into());
            }
        }
        Ok(())
    }

    // -- hashing --------------------------------------------------------------

    /// FNV-1a 64 over the canonical state. Two worlds with equal hashes are
    /// (practically) the same world: same seed + same commands + same mode
    /// ⇒ same hash. This is the determinism test oracle.
    pub fn hash(&self) -> u64 {
        fn upd(h: &mut u64, bytes: &[u8]) {
            for &b in bytes {
                *h ^= b as u64;
                *h = h.wrapping_mul(0x100_0000_01B3);
            }
        }
        fn u64v(h: &mut u64, v: u64) {
            upd(h, &v.to_le_bytes());
        }
        fn u32v(h: &mut u64, v: u32) {
            upd(h, &v.to_le_bytes());
        }
        fn i64v(h: &mut u64, v: i64) {
            upd(h, &v.to_le_bytes());
        }
        fn i32v(h: &mut u64, v: i32) {
            upd(h, &v.to_le_bytes());
        }

        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        u64v(&mut h, self.seed);
        u64v(&mut h, self.tick);
        upd(&mut h, &[self.time_mode.disc(), self.play_mode.disc()]);
        u32v(&mut h, self.grid.width);
        u32v(&mut h, self.grid.height);
        upd(&mut h, &self.grid.sea_level.to_le_bytes());
        for v in &self.grid.elevation {
            upd(&mut h, &v.to_le_bytes());
        }
        for v in &self.grid.fertility {
            upd(&mut h, &v.to_le_bytes());
        }
        for v in &self.grid.moisture {
            upd(&mut h, &v.to_le_bytes());
        }
        upd(&mut h, &self.grid.terrain);
        u32v(&mut h, self.player.map(|p| p.0).unwrap_or(u32::MAX));
        u32v(&mut h, self.focus_cell);
        u32v(&mut h, self.next_npc);
        u64v(&mut h, self.next_event);
        u64v(&mut h, self.next_seq);
        u64v(&mut h, self.next_schedule_seq);
        for f in &self.factions {
            u32v(&mut h, f.id.0);
            upd(&mut h, f.name.as_bytes());
            upd(&mut h, &[0]);
        }
        for row in &self.relations {
            for &v in row {
                i32v(&mut h, v);
            }
        }
        for s in &self.settlements {
            u32v(&mut h, s.id.0);
            u32v(&mut h, s.faction.0);
            u32v(&mut h, s.center_cell);
            i64v(&mut h, s.food_milli);
            i64v(&mut h, s.timber);
            i32v(&mut h, s.morale);
            upd(&mut h, &[s.granary as u8, s.alive as u8]);
            u64v(&mut h, s.founded_tick);
            upd(&mut h, s.name.as_bytes());
            upd(&mut h, &[0]);
        }
        for n in &self.npcs {
            u32v(&mut h, n.id.0);
            u32v(&mut h, n.settlement.0);
            upd(&mut h, &[n.alive as u8, n.job.disc()]);
            u32v(&mut h, n.cell);
            u32v(&mut h, n.goal.unwrap_or(u32::MAX));
            u32v(&mut h, n.home_cell);
            u32v(&mut h, n.work_cell);
            i32v(&mut h, n.hunger);
            i32v(&mut h, n.energy);
            u32v(&mut h, n.skills.leadership);
            u32v(&mut h, n.skills.arcana);
            u32v(&mut h, n.skills.combat);
        }
        for e in &self.events {
            u64v(&mut h, e.id.0);
            upd(&mut h, &[e.kind.disc()]);
            u32v(&mut h, e.settlement.0);
            u64v(&mut h, e.start_tick);
            u32v(&mut h, e.depth);
            u64v(&mut h, e.caused_by.map(|c| c.0).unwrap_or(u64::MAX));
            upd(&mut h, &[e.active as u8]);
        }
        for ((kind, sett), last) in &self.cooldowns {
            upd(&mut h, &[*kind]);
            u32v(&mut h, *sett);
            u64v(&mut h, *last);
        }
        let mut cal: Vec<(u64, u64, u32)> = self.calendar.clone().into_iter().map(|r| r.0).collect();
        cal.sort();
        for (due, seq, sett) in cal {
            u64v(&mut h, due);
            u64v(&mut h, seq);
            u32v(&mut h, sett);
        }
        u64v(&mut h, self.chronicle.len() as u64);
        for r in &self.chronicle {
            u64v(&mut h, r.tick);
            upd(&mut h, &[r.kind.disc()]);
            u32v(&mut h, r.settlement.map(|s| s.0).unwrap_or(u32::MAX));
            u64v(&mut h, r.subject);
            i32v(&mut h, r.amount);
            u64v(&mut h, r.caused_by.map(|c| c.0).unwrap_or(u64::MAX));
        }
        h
    }
}

fn unique_name(base: &str, used: &mut Vec<String>) -> String {
    let mut name = base.to_string();
    let mut suffix = 2u32;
    while used.contains(&name) {
        name = format!("{} {}", base, suffix);
        suffix += 1;
    }
    used.push(name.clone());
    name
}

// Re-exported for the save module's rng-version field check.
pub fn rng_version() -> u32 {
    crate::rng::RNG_VERSION
}
