//! NPCs and player skills.
//!
//! An NPC is a plain record in a `Vec` (index == id, dead NPCs are
//! tombstoned with `alive = false`). Needs (`hunger`, `energy`) are
//! permille 0..=1000. Skills are experience counters; level is derived:
//! `level = floor(sqrt(xp / 100))` — so level 1 at 100 xp, 2 at 400, 3 at 900.

use crate::ids::{NpcId, SettlementId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Idle,
    Farmer,
    Builder,
    Gatherer,
}

impl Job {
    pub fn disc(&self) -> u8 {
        match self {
            Job::Idle => 0,
            Job::Farmer => 1,
            Job::Builder => 2,
            Job::Gatherer => 3,
        }
    }
    pub fn from_disc(d: u8) -> Job {
        match d {
            1 => Job::Farmer,
            2 => Job::Builder,
            3 => Job::Gatherer,
            _ => Job::Idle,
        }
    }
    /// Work schedule in game hours: (start_hour, end_hour).
    pub fn work_hours(&self) -> (u32, u32) {
        match self {
            Job::Idle => (0, 0),
            Job::Farmer => (6, 18),
            Job::Builder => (7, 17),
            Job::Gatherer => (8, 16),
        }
    }
    pub fn is_working_at(&self, hour: u32) -> bool {
        let (s, e) = self.work_hours();
        s != e && hour >= s && hour < e
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillKind {
    Leadership,
    Arcana,
    Combat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skills {
    pub leadership: u32,
    pub arcana: u32,
    pub combat: u32,
}

impl Default for Skills {
    fn default() -> Self {
        Skills { leadership: 0, arcana: 0, combat: 0 }
    }
}

/// Integer square root (floor). No floats anywhere near determinism.
pub fn isqrt(n: u32) -> u32 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// `level = floor(sqrt(xp / 100))`: xp 0→0, 100→1, 400→2, 900→3, 10000→10.
pub fn skill_level(xp: u32) -> u32 {
    isqrt(xp / 100)
}

impl Skills {
    pub fn xp(&self, kind: SkillKind) -> u32 {
        match kind {
            SkillKind::Leadership => self.leadership,
            SkillKind::Arcana => self.arcana,
            SkillKind::Combat => self.combat,
        }
    }
    pub fn level(&self, kind: SkillKind) -> u32 {
        skill_level(self.xp(kind))
    }
    pub fn add_xp(&mut self, kind: SkillKind, amount: u32) {
        match kind {
            SkillKind::Leadership => self.leadership = self.leadership.saturating_add(amount),
            SkillKind::Arcana => self.arcana = self.arcana.saturating_add(amount),
            SkillKind::Combat => self.combat = self.combat.saturating_add(amount),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Npc {
    pub id: NpcId,
    pub settlement: SettlementId,
    pub alive: bool,
    pub job: Job,
    /// Current cell index.
    pub cell: u32,
    /// Personal goal cell (set by Explore / events). Overrides schedule —
    /// an event always wins over a routine.
    pub goal: Option<u32>,
    pub home_cell: u32,
    pub work_cell: u32,
    /// 0 = fed & rested ... 1000 = starving / exhausted. Permille.
    pub hunger: i32,
    pub energy: i32,
    pub skills: Skills,
}

impl Npc {
    pub fn new(
        id: NpcId,
        settlement: SettlementId,
        cell: u32,
        home_cell: u32,
        work_cell: u32,
        job: Job,
    ) -> Npc {
        Npc {
            id,
            settlement,
            alive: true,
            job,
            cell,
            goal: None,
            home_cell,
            work_cell,
            hunger: 200,
            energy: 800,
            skills: Skills::default(),
        }
    }
}
