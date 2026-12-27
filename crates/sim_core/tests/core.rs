//! Contract tests for the simulation core.
//!
//! These encode the design promises: determinism (same seed + commands +
//! mode ⇒ same hash), save/load transparency, event causality, permission
//! gates, and bounded chronicle growth. If one fails, the architecture
//! contract broke — not just a balance number.

use sim_core::chronicle::RecordKind;
use sim_core::ids::{NpcId, SettlementId};
use sim_core::npc::Job;
use sim_core::time::TICKS_PER_YEAR;
use sim_core::{
    Actor, Command, GenesisConfig, PlayMode, Role, SimError, WorldState,
};

fn genesis() -> WorldState {
    WorldState::generate(&GenesisConfig::default())
}

fn small(seed: u64) -> WorldState {
    WorldState::generate(&GenesisConfig {
        seed,
        width: 64,
        height: 64,
        settlements: 2,
        total_npcs: 200,
        ..GenesisConfig::default()
    })
}

#[test]
fn genesis_is_deterministic_and_valid() {
    let a = genesis();
    let b = genesis();
    assert_eq!(a.hash(), b.hash());
    a.validate().unwrap();
    assert_eq!(a.settlements.len(), 4);
    assert_eq!(a.npcs.iter().filter(|n| n.alive).count(), 1000);
    let other = WorldState::generate(&GenesisConfig {
        seed: 999,
        ..GenesisConfig::default()
    });
    assert_ne!(a.hash(), other.hash());
}

#[test]
fn detailed_replay_same_commands_same_hash() {
    let run = |extra: bool| -> u64 {
        let mut w = genesis();
        let player = w.player.unwrap();
        w.advance_days_detailed(3);
        w.apply_command(
            Actor::Npc(player),
            Role::Leader,
            Command::BuildGranary { settlement: SettlementId(0) },
        )
        .unwrap();
        if extra {
            let npc = NpcId(7);
            w.apply_command(
                Actor::Npc(player),
                Role::Leader,
                Command::AssignJob { npc, job: Job::Gatherer },
            )
            .unwrap();
        }
        w.advance_days_detailed(9);
        w.hash()
    };
    assert_eq!(run(false), run(false), "replay must be identical");
    assert_ne!(run(false), run(true), "different commands must diverge");
}

#[test]
fn save_load_roundtrip_and_continuation() {
    let mut w = genesis();
    w.fast_forward_years(3);
    let bytes = w.save();
    let mut loaded = WorldState::load(&bytes).expect("load must succeed");
    assert_eq!(w.hash(), loaded.hash());
    assert_eq!(w.save(), loaded.save(), "save must be a fixed point");

    // Continuation after load must match the uninterrupted world,
    // in both time modes.
    w.fast_forward_years(2);
    loaded.fast_forward_years(2);
    assert_eq!(w.hash(), loaded.hash(), "historical continuation diverged");
    w.advance_days_detailed(5);
    loaded.advance_days_detailed(5);
    assert_eq!(w.hash(), loaded.hash(), "detailed continuation diverged");
}

#[test]
fn corrupt_save_is_rejected() {
    let w = genesis();
    let mut bytes = w.save();
    assert!(WorldState::load(&bytes[..bytes.len() / 2]).is_err());
    bytes[10] ^= 0xFF;
    // A flipped byte may or may not be caught structurally; if it loads,
    // the state must still satisfy invariants OR differ — never panic.
    if let Ok(loaded) = WorldState::load(&bytes) {
        loaded.validate().unwrap();
    }
}

#[test]
fn food_shortage_triggers_migration_chain() {
    let mut w = small(7);
    let sid0 = SettlementId(0);
    let pop0 = w.population_of(sid0);
    w.settlement_mut(sid0).unwrap().food_milli = pop0 as i64 * 1000 * 2; // 2 days left

    w.evaluate_events();

    let shortage = w
        .chronicle
        .iter()
        .find(|r| r.kind == RecordKind::FoodShortage && r.settlement == Some(sid0));
    assert!(shortage.is_some(), "expected a FoodShortage record");

    let migration = w
        .chronicle
        .iter()
        .find(|r| r.kind == RecordKind::Migration && r.caused_by.is_some());
    assert!(migration.is_some(), "expected a Migration caused by the shortage");
    assert!(migration.unwrap().amount > 0, "people must actually move");
    assert!(w.events.iter().all(|e| e.depth <= 4), "chain depth cap");
}

#[test]
fn harvest_fires_from_calendar() {
    let mut w = genesis();
    w.fast_forward_years(1);
    let harvests = w
        .chronicle
        .iter()
        .filter(|r| r.kind == RecordKind::Harvest)
        .count();
    assert!(harvests >= 1, "autumn harvest must fill the chronicle");
}

#[test]
fn god_commands_need_creative_mode() {
    let mut w = small(11);
    let cell = w
        .grid
        .elevation
        .iter()
        .position(|&e| e < 700)
        .unwrap() as u32;
    let cmd = Command::Terraform { cell, delta_elev: 100 };

    let err = w
        .apply_command(Actor::Npc(NpcId(0)), Role::God, cmd)
        .unwrap_err();
    assert!(
        matches!(err, SimError::PermissionDenied(_)),
        "god in Simulation mode must be denied, got {:?}",
        err
    );

    w.play_mode = PlayMode::Creative;
    let before = w.grid.elevation[cell as usize];
    w.apply_command(Actor::Npc(NpcId(0)), Role::God, cmd).unwrap();
    assert_eq!(w.grid.elevation[cell as usize], before + 100);
}

#[test]
fn build_granary_costs_timber_and_is_atomic() {
    let mut w = genesis();
    let player = w.player.unwrap();
    let sid = SettlementId(0);
    let timber0 = w.settlement(sid).unwrap().timber;
    w.apply_command(
        Actor::Npc(player),
        Role::Leader,
        Command::BuildGranary { settlement: sid },
    )
    .unwrap();
    assert!(w.settlement(sid).unwrap().granary);
    assert_eq!(w.settlement(sid).unwrap().timber, timber0 - 100);

    // Not enough timber → error, and the world must be untouched.
    let sid1 = SettlementId(1);
    w.settlement_mut(sid1).unwrap().timber = 0;
    let hash_before = w.hash();
    let err = w
        .apply_command(
            Actor::Npc(player),
            Role::Leader,
            Command::BuildGranary { settlement: sid1 },
        )
        .unwrap_err();
    assert!(matches!(err, SimError::InsufficientResource(_)));
    assert_eq!(w.hash(), hash_before, "failed command must not mutate");
}

#[test]
fn leadership_skill_gates_building() {
    let mut w = genesis();
    // NpcId(5) is not the player avatar and has leadership xp 0.
    let err = w
        .apply_command(
            Actor::Npc(NpcId(5)),
            Role::Leader,
            Command::BuildGranary { settlement: SettlementId(0) },
        )
        .unwrap_err();
    assert!(
        matches!(err, SimError::InsufficientSkill { .. }),
        "expected InsufficientSkill, got {:?}",
        err
    );
}

#[test]
fn long_fast_forward_stays_valid_and_chronicle_is_bounded() {
    let mut w = genesis();
    w.fast_forward_years(25);
    w.validate().unwrap();
    let threshold = w.tick - 10 * TICKS_PER_YEAR;
    let stale_detail = w
        .chronicle
        .iter()
        .filter(|r| !r.kind.is_summary() && r.tick < threshold)
        .count();
    assert_eq!(stale_detail, 0, "old detailed records must be summarized");
    // Event caps held throughout: no chain deeper than 4 ever recorded.
    assert!(w.events.iter().all(|e| e.depth <= 4));
}
