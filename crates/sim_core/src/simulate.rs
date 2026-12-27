//! Simulation drivers: detailed ticks, regional monthly economy,
//! strategic yearly demography, and historical fast-forward.
//!
//! Three layers, one set of rules per layer:
//! - Detailed (near the player): per-NPC needs, schedule, movement —
//!   every 10 game-minutes.
//! - Regional (settlements everywhere): food/timber economy settles daily
//!   in Detailed mode or monthly-aggregated in Historical mode, using the
//!   *same* `settle_economy` function — so the world doesn't change its
//!   physics when you fast-forward, it just takes bigger steps.
//! - Strategic (yearly): births/deaths per settlement.
//!
//! Historical mode is a different *resolution*, not a different outcome
//! guarantee: determinism is promised within one mode + one command log,
//! not between "played in real time" and "fast-forwarded".

use std::cmp::Reverse;

use crate::chronicle::RecordKind;
use crate::events::{
    EventKind, EVENT_COOLDOWN_TICKS, MAX_ACTIVE_EVENTS, MAX_CHAIN_DEPTH, MAX_EVENTS_PER_SETTLEMENT,
};
use crate::grid::{terrain, Grid};
use crate::ids::{EventId, NpcId, SettlementId};
use crate::npc::{Job, Npc};
use crate::rng::{channel, rng_at};
use crate::time::{self, Season, TICKS_PER_DAY, TICKS_PER_MONTH, TICKS_PER_YEAR};
use crate::world::{TimeMode, WorldState};

/// Chebyshev radius (cells) around the focus inside which NPCs are simulated
/// individually. 80 cells ≈ a 5x5 chunk area at CHUNK_SIZE=32.
pub const ACTIVE_RADIUS_CELLS: i32 = 80;

/// One farmer feeds 3 NPCs per normal day (3000 milli-units).
pub const FARMER_PRODUCTION_MILLI_PER_DAY: i64 = 3000;
pub const TIMBER_PER_GATHERER_DAY: i64 = 2;
pub const TIMBER_PER_BUILDER_DAY: i64 = 1;

#[derive(Default, Clone, Copy)]
struct Agg {
    pop: u32,
    farmers_eff: u32,
    gatherers: u32,
    builders: u32,
}

fn season_of(tick: u64) -> Season {
    time::season_of(tick)
}

fn morale_target(food_days: i64) -> i32 {
    if food_days > 30 {
        700
    } else if food_days > 10 {
        550
    } else if food_days >= 3 {
        350
    } else {
        150
    }
}

impl WorldState {
    // -- aggregates ---------------------------------------------------------

    fn aggregates(&self) -> Vec<Agg> {
        let mut v = vec![Agg::default(); self.settlements.len()];
        for n in &self.npcs {
            if !n.alive {
                continue;
            }
            let a = &mut v[n.settlement.0 as usize];
            a.pop += 1;
            match n.job {
                // A starving/exhausted farmer barely works.
                Job::Farmer if n.hunger < 800 && n.energy > 100 => a.farmers_eff += 1,
                Job::Farmer => {}
                Job::Gatherer => a.gatherers += 1,
                Job::Builder => a.builders += 1,
                Job::Idle => {}
            }
        }
        v
    }

    // -- detailed ticks -------------------------------------------------------

    /// One 10-minute tick of detailed simulation.
    pub fn step_tick(&mut self) {
        // Focus follows the player avatar.
        if let Some(pid) = self.player {
            if let Some(p) = self.npcs.get(pid.0 as usize) {
                if p.alive {
                    self.focus_cell = p.cell;
                }
            }
        }
        let t = self.tick;
        let counts = self.population_counts();
        let food_days: Vec<i64> = self
            .settlements
            .iter()
            .enumerate()
            .map(|(i, s)| s.food_days(counts[i]))
            .collect();
        let seed = self.seed;
        let grid = &self.grid;
        for npc in self.npcs.iter_mut() {
            if !npc.alive {
                continue;
            }
            let (fx, fy) = grid.xy(self.focus_cell as usize);
            let (x, y) = grid.xy(npc.cell as usize);
            let detailed = (x as i32 - fx as i32).abs() <= ACTIVE_RADIUS_CELLS
                && (y as i32 - fy as i32).abs() <= ACTIVE_RADIUS_CELLS;
            if detailed {
                npc_detailed_tick(grid, seed, npc, t, food_days[npc.settlement.0 as usize]);
            }
        }

        self.tick = t + 1;
        if self.tick % TICKS_PER_DAY == 0 {
            // Day boundary: economy settles, calendar fires, events judge.
            let season = season_of(self.tick - 1);
            self.settle_economy(1, season);
            self.process_calendar_due(self.tick);
            self.evaluate_events();
            if self.tick % TICKS_PER_YEAR == 0 {
                let completed = self.tick / TICKS_PER_YEAR - 1;
                self.on_year_boundary(completed);
                if (completed + 1) % 10 == 0 {
                    self.summarize_chronicle();
                }
            }
        }
    }

    pub fn advance_ticks(&mut self, n: u64) {
        for _ in 0..n {
            self.step_tick();
        }
    }

    pub fn advance_days_detailed(&mut self, days: u64) {
        self.advance_ticks(days * TICKS_PER_DAY);
    }

    // -- economy --------------------------------------------------------------

    /// Settle `days` days of production/consumption for every settlement.
    /// Used identically by Detailed (days=1) and Historical (days=30).
    pub fn settle_economy(&mut self, days: u32, season: Season) {
        if days == 0 {
            return;
        }
        let aggs = self.aggregates();
        let factor = season.farm_factor_permille() as i64;
        let d = days as i64;
        for (i, s) in self.settlements.iter_mut().enumerate() {
            if !s.alive {
                continue;
            }
            let a = &aggs[i];
            if a.pop == 0 {
                continue;
            }
            let produced = a.farmers_eff as i64 * FARMER_PRODUCTION_MILLI_PER_DAY * factor / 1000 * d;
            let consumed = a.pop as i64 * 1000 * d;
            s.food_milli += produced - consumed;
            s.timber += (a.gatherers as i64 * TIMBER_PER_GATHERER_DAY
                + a.builders as i64 * TIMBER_PER_BUILDER_DAY)
                * d;
            // Stockpiles are finite (v1 simplification: clamp, no rot modelling).
            let timber_cap = a.pop as i64 * 50;
            if s.timber > timber_cap {
                s.timber = timber_cap;
            }
            // Spoilage: ~3%/month without granary, ~0.5% with one.
            if s.food_milli > 0 {
                let rate_num: i64 = if s.granary { 1 } else { 6 };
                let spoil = s.food_milli * d * rate_num / 6000;
                s.food_milli -= spoil;
            }
            // Storage cap (excess rots), then floor at zero: a deficit shows
            // up as food_days == 0 and morale collapse, not negative food.
            let cap = s.storage_cap_milli(a.pop);
            if s.food_milli > cap {
                s.food_milli = cap;
            }
            if s.food_milli < 0 {
                s.food_milli = 0;
            }
            let fd = s.food_days(a.pop);
            let target = morale_target(fd);
            let delta = (target - s.morale) * days as i32 / 120;
            s.morale = (s.morale + delta).clamp(0, 1000);
        }
    }

    // -- events -----------------------------------------------------------------

    /// Spawn an event instance if caps/cooldown/depth allow. Returns its id.
    /// Effects are applied by the caller (they differ per template).
    pub fn spawn_event(
        &mut self,
        kind: EventKind,
        settlement: SettlementId,
        depth: u32,
        caused_by: Option<EventId>,
    ) -> Option<EventId> {
        if depth > MAX_CHAIN_DEPTH {
            return None;
        }
        let mut active_total = 0usize;
        let mut active_here = 0usize;
        for e in &self.events {
            if e.active {
                active_total += 1;
                if e.settlement == settlement {
                    active_here += 1;
                }
            }
        }
        if active_total >= MAX_ACTIVE_EVENTS || active_here >= MAX_EVENTS_PER_SETTLEMENT {
            return None;
        }
        let key = (kind.disc(), settlement.0);
        if let Some(&last) = self.cooldowns.get(&key) {
            if self.tick.saturating_sub(last) < EVENT_COOLDOWN_TICKS {
                return None;
            }
        }
        let id = EventId(self.next_event);
        self.next_event += 1;
        self.events.push(crate::events::EventInstance {
            id,
            kind,
            settlement,
            start_tick: self.tick,
            depth,
            caused_by,
            active: true,
        });
        self.cooldowns.insert(key, self.tick);
        Some(id)
    }

    fn deactivate(&mut self, id: EventId) {
        // Instances are single-step in v1 (effect applies at spawn), so they
        // complete immediately but stay in the log as causal history.
        if let Some(e) = self.events.iter_mut().find(|e| e.id == id) {
            e.active = false;
        }
    }

    /// Conditional templates, judged at the layer's settle boundary.
    pub fn evaluate_events(&mut self) {
        let mut counts = self.population_counts();
        let n = self.settlements.len();
        for i in 0..n {
            let sid = SettlementId(i as u32);
            if !self.settlements[i].alive || counts[i] == 0 {
                continue;
            }
            let pop = counts[i];
            let fd = self.settlements[i].food_days(pop);
            if fd < 10 {
                if let Some(eid) = self.spawn_event(EventKind::FoodShortage, sid, 0, None) {
                    {
                        let s = &mut self.settlements[i];
                        s.morale = (s.morale - 200).clamp(0, 1000);
                    }
                    let tick = self.tick;
                    self.push_chronicle(
                        RecordKind::FoodShortage,
                        Some(sid),
                        eid.0,
                        fd.min(i32::MAX as i64) as i32,
                        None,
                        tick,
                    );
                    self.deactivate(eid);
                    if fd < 3 {
                        // Child event: people leave for the best-stocked town.
                        if let Some(mig) = self.spawn_event(EventKind::Migration, sid, 1, Some(eid)) {
                            if let Some(dest) = self.best_destination(sid, &counts) {
                                let want = ((pop as u64 * 5 + 99) / 100) as u32; // ceil(5%)
                                let moved = self.move_npcs(sid, dest, want.max(1));
                                if moved > 0 {
                                    counts[i] -= moved;
                                    counts[dest.0 as usize] += moved;
                                    let tick = self.tick;
                                    self.push_chronicle(
                                        RecordKind::Migration,
                                        Some(dest),
                                        mig.0,
                                        moved as i32,
                                        Some(mig),
                                        tick,
                                    );
                                }
                            }
                            self.deactivate(mig);
                        }
                    }
                }
            } else if fd < 15 {
                // Trade: a rich neighbour sells us food (for morale/prestige).
                if let Some(src) = self.richest_other(sid, &counts, 40) {
                    if let Some(eid) = self.spawn_event(EventKind::Trade, sid, 0, None) {
                        let src_pop = counts[src.0 as usize] as i64;
                        let src_fd = self.settlements[src.0 as usize].food_days(counts[src.0 as usize]);
                        let surplus = ((src_fd - 30) * src_pop * 1000 / 2).max(0);
                        let need = (30 - fd) * pop as i64 * 1000;
                        let amount = surplus.min(need);
                        if amount > 0 {
                            self.settlements[src.0 as usize].food_milli -= amount;
                            self.settlements[i].food_milli += amount;
                            self.settlements[i].morale =
                                (self.settlements[i].morale + 100).clamp(0, 1000);
                            self.settlements[src.0 as usize].morale =
                                (self.settlements[src.0 as usize].morale - 50).clamp(0, 1000);
                            let tick = self.tick;
                            self.push_chronicle(
                                RecordKind::Trade,
                                Some(sid),
                                src.0 as u64,
                                (amount / 1000).min(i32::MAX as i64) as i32,
                                Some(eid),
                                tick,
                            );
                        }
                        self.deactivate(eid);
                    }
                }
            }
        }
    }

    fn best_destination(&self, from: SettlementId, counts: &[u32]) -> Option<SettlementId> {
        let mut best: Option<(i64, SettlementId)> = None;
        for (i, s) in self.settlements.iter().enumerate() {
            if !s.alive || s.id == from || counts[i] == 0 {
                continue;
            }
            let fd = s.food_days(counts[i]);
            if fd > 15 && best.map(|(b, _)| fd > b).unwrap_or(true) {
                best = Some((fd, s.id));
            }
        }
        best.map(|(_, id)| id)
    }

    fn richest_other(&self, from: SettlementId, counts: &[u32], min_days: i64) -> Option<SettlementId> {
        let mut best: Option<(i64, SettlementId)> = None;
        for (i, s) in self.settlements.iter().enumerate() {
            if !s.alive || s.id == from || counts[i] == 0 {
                continue;
            }
            let fd = s.food_days(counts[i]);
            if fd > min_days && best.map(|(b, _)| fd > b).unwrap_or(true) {
                best = Some((fd, s.id));
            }
        }
        best.map(|(_, id)| id)
    }

    fn move_npcs(&mut self, from: SettlementId, to: SettlementId, count: u32) -> u32 {
        let center = self.settlement(to).map(|s| s.center_cell).unwrap_or(0);
        let mut moved = 0u32;
        for n in self.npcs.iter_mut() {
            if moved >= count {
                break;
            }
            if n.alive && n.settlement == from {
                n.settlement = to;
                n.cell = center;
                n.home_cell = center;
                n.work_cell = center;
                n.goal = None;
                moved += 1;
            }
        }
        moved
    }

    // -- calendar ---------------------------------------------------------------

    /// Fire all calendar entries due at or before `up_to` (harvests in v1).
    pub fn process_calendar_due(&mut self, up_to: u64) {
        // One O(N) aggregate pass for the whole call (not one scan per harvest).
        let farmers_here: Vec<u32> = self
            .npcs
            .iter()
            .filter(|n| n.alive && n.job == Job::Farmer)
            .fold(vec![0u32; self.settlements.len()], |mut v, n| {
                v[n.settlement.0 as usize] += 1;
                v
            });
        loop {
            let due = match self.calendar.peek() {
                Some(&Reverse((due, _, _))) if due <= up_to => due,
                _ => break,
            };
            let entry = self.calendar.pop().unwrap().0;
            let (_, _, sett_disc) = entry;
            debug_assert_eq!(entry.0, due);
            let sid = SettlementId(sett_disc);
            // Reschedule next year's harvest first (even if we die out).
            self.schedule(due + TICKS_PER_YEAR, sid);
            let alive = self.settlement(sid).map(|s| s.alive).unwrap_or(false);
            if !alive {
                continue;
            }
            if let Some(eid) = self.spawn_event(EventKind::Harvest, sid, 0, None) {
                let farmers = farmers_here[sid.0 as usize] as i64;
                let bonus = farmers * 1000; // +1 NPC-day per farmer
                if bonus > 0 {
                    let pop = self.population_of(sid);
                    let s = self.settlement_mut(sid).unwrap();
                    s.food_milli += bonus;
                    let cap = s.storage_cap_milli(pop);
                    if s.food_milli > cap {
                        s.food_milli = cap;
                    }
                }
                let tick = self.tick;
                self.push_chronicle(
                    RecordKind::Harvest,
                    Some(sid),
                    eid.0,
                    (bonus / 1000).min(i32::MAX as i64) as i32,
                    None,
                    tick,
                );
                self.deactivate(eid);
            }
        }
    }

    // -- demography ---------------------------------------------------------------

    fn on_year_boundary(&mut self, completed_year: u64) {
        // Plan first, mutate second (no borrows across the plan).
        struct Plan {
            sid: SettlementId,
            births: u32,
            deaths: Vec<NpcId>,
        }
        let counts = self.population_counts();
        let mut plans: Vec<Plan> = Vec::new();
        for s in &self.settlements {
            if !s.alive {
                continue;
            }
            let pop = counts[s.id.0 as usize];
            if pop == 0 {
                continue;
            }
            let fd = s.food_days(pop);
            let mut plan = Plan { sid: s.id, births: 0, deaths: Vec::new() };
            if fd > 45 && pop >= 20 {
                plan.births = (pop / 100).max(1);
            }
            if fd < 2 {
                let seed = self.seed;
                let tick = self.tick;
                for n in &self.npcs {
                    if n.alive && n.settlement == s.id {
                        let mut r = rng_at(seed, tick, n.id.0 as u64, channel::DEMOGRAPHY);
                        if r.chance_permille(20) {
                            plan.deaths.push(n.id);
                        }
                    }
                }
                let _ = completed_year;
            }
            plans.push(plan);
        }
        // First alive NPC's work cell per settlement, one pass.
        let mut first_work: Vec<Option<u32>> = vec![None; self.settlements.len()];
        for n in &self.npcs {
            if n.alive {
                let slot = &mut first_work[n.settlement.0 as usize];
                if slot.is_none() {
                    *slot = Some(n.work_cell);
                }
            }
        }
        for plan in plans {
            let center = self.settlement(plan.sid).map(|s| s.center_cell).unwrap_or(0);
            let work = first_work[plan.sid.0 as usize].unwrap_or(center);
            let deaths = plan.deaths.len() as i32;
            for id in &plan.deaths {
                if let Some(n) = self.npc_mut(*id) {
                    n.alive = false;
                }
            }
            for k in 0..plan.births {
                let id = NpcId(self.next_npc);
                self.next_npc += 1;
                let job = if k % 3 == 0 { Job::Gatherer } else { Job::Idle };
                self.npcs.push(Npc::new(id, plan.sid, center, center, work, job));
            }
            let net = plan.births as i32 - deaths;
            if net != 0 {
                let tick = self.tick;
                self.push_chronicle(
                    RecordKind::PopulationChange,
                    Some(plan.sid),
                    completed_year,
                    net,
                    None,
                    tick,
                );
            }
        }
    }

    // -- historical fast-forward ---------------------------------------------------

    fn step_to_month_boundary(&mut self, end: u64) {
        let days = ((end - self.tick) / TICKS_PER_DAY) as u32;
        let mid = self.tick + (end - self.tick) / 2;
        let season = season_of(mid);
        self.settle_economy(days, season);
        self.tick = end;
        self.process_calendar_due(end);
        self.evaluate_events();
        if end % TICKS_PER_YEAR == 0 {
            let completed = end / TICKS_PER_YEAR - 1;
            self.on_year_boundary(completed);
        }
    }

    /// Coarse simulation from now to `target_tick` (Historical mode core).
    pub fn fast_forward_to(&mut self, target: u64) {
        if target <= self.tick {
            return;
        }
        let prev = self.time_mode;
        self.time_mode = TimeMode::Historical;
        while self.tick < target {
            let next_month = (self.tick / TICKS_PER_MONTH + 1) * TICKS_PER_MONTH;
            let end = next_month.min(target);
            // `end` may cut a month short if target is mid-month: settle
            // the partial days with the same monthly code path.
            self.step_to_month_boundary(end);
        }
        self.time_mode = prev;
        self.summarize_chronicle();
    }

    /// Fast-forward whole years (the "press FF" button).
    pub fn fast_forward_years(&mut self, years: u64) {
        let target = self.tick.saturating_add(years * TICKS_PER_YEAR);
        self.fast_forward_to(target);
    }
}

// ---------------------------------------------------------------------------
// Per-NPC detailed behaviour (free function: borrows grid immutably,
// mutates exactly one NPC).
// ---------------------------------------------------------------------------

fn step_toward(grid: &Grid, from: u32, to: u32, prefer_x: bool) -> u32 {
    let (fx, fy) = grid.xy(from as usize);
    let (tx, ty) = grid.xy(to as usize);
    if fx == tx && fy == ty {
        return from;
    }
    let step_x = (tx as i32 - fx as i32).signum();
    let step_y = (ty as i32 - fy as i32).signum();
    let cand_x = if step_x != 0 {
        Some(grid.idx((fx as i32 + step_x) as u32, fy))
    } else {
        None
    };
    let cand_y = if step_y != 0 {
        Some(grid.idx(fx, (fy as i32 + step_y) as u32))
    } else {
        None
    };
    let order: [Option<usize>; 2] = if prefer_x {
        [cand_x, cand_y]
    } else {
        [cand_y, cand_x]
    };
    for c in order.into_iter().flatten() {
        if grid.terrain[c] != terrain::DEEP_WATER {
            return c as u32;
        }
    }
    from
}

fn npc_detailed_tick(grid: &Grid, seed: u64, npc: &mut Npc, tick: u64, food_days_here: i64) {
    let hour = ((tick % TICKS_PER_DAY) / 6) as u32;

    // Needs.
    npc.hunger = (npc.hunger + 4).min(1000); // +576/day; noon meal resets ~650
    if hour == 12 && tick % 6 == 0 && npc.hunger > 300 && food_days_here > 0 {
        npc.hunger = (npc.hunger - 650).max(0);
    }
    let sleeping = hour >= 22 || hour < 6;
    if sleeping {
        npc.energy = (npc.energy + 45).min(1000);
    } else {
        npc.energy = (npc.energy - 3).max(0);
    }

    // Event/goal beats schedule.
    if let Some(goal) = npc.goal {
        let mut r = rng_at(seed, tick, npc.id.0 as u64, channel::WANDER);
        npc.cell = step_toward(grid, npc.cell, goal, r.next_range(2) == 0);
        if npc.cell == goal {
            npc.goal = None;
        }
        return;
    }

    if sleeping {
        return; // stay home and sleep
    }

    if npc.job.is_working_at(hour) {
        let mut r = rng_at(seed, tick, npc.id.0 as u64, channel::WANDER);
        npc.cell = step_toward(grid, npc.cell, npc.work_cell, r.next_range(2) == 0);
    } else {
        // Off hours: occasional wander to a neighbouring land cell.
        let mut r = rng_at(seed, tick, npc.id.0 as u64, channel::WANDER);
        if r.chance_permille(25) {
            let (x, y) = grid.xy(npc.cell as usize);
            let dirs: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
            let (dx, dy) = dirs[r.next_range(4) as usize];
            let nx = x as i32 + dx;
            let ny = y as i32 + dy;
            if nx >= 0 && ny >= 0 && nx < grid.width as i32 && ny < grid.height as i32 {
                let idx = grid.idx(nx as u32, ny as u32);
                if grid.terrain[idx] != terrain::DEEP_WATER {
                    npc.cell = idx as u32;
                }
            }
        }
    }
}
