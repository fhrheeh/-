//! Vertical-slice demo of the core loop:
//! genesis → player orders → detailed play → 10-year fast-forward →
//! save/load roundtrip → chronicle. This is the loop the Bevy shell mounts.
//!
//! Run: cargo run --release --example demo

use sim_core::time;
use sim_core::{Actor, Command, GenesisConfig, Role, WorldState};

fn main() {
    let mut w = WorldState::generate(&GenesisConfig::default());
    let player = w.player.expect("player avatar");
    println!("seed=0x{:X}  tick=0  date={}", w.seed, time::format_date(w.tick));
    println!("world hash at genesis: {:#018x}", w.hash());
    for s in &w.settlements {
        println!(
            "  {} : pop={} faction={} food_days={} timber={}",
            s.name,
            w.population_of(s.id),
            s.faction,
            s.food_days(w.population_of(s.id)),
            s.timber
        );
    }

    // Player (Leader role) builds a granary in the home settlement,
    // then lets 30 detailed days pass.
    let home = w.npc(player).unwrap().settlement;
    w.apply_command(Actor::Npc(player), Role::Leader, Command::BuildGranary { settlement: home })
        .expect("build granary");
    println!("\ngranary built in {} (home of the player avatar)", w.settlement(home).unwrap().name);

    w.advance_days_detailed(30);
    println!("after 30 days: date={} hash={:#018x}", time::format_date(w.tick), w.hash());
    print_settlements(&w);

    // A villager is ordered to explore; conflict is resolved abstractly.
    let villager = w
        .npcs
        .iter()
        .find(|n| n.alive && n.id != player)
        .map(|n| (n.id, n.home_cell));
    if let Some((vid, target)) = villager {
        w.apply_command(
            Actor::Npc(player),
            Role::Adventurer,
            Command::Explore { npc: vid, target_cell: target },
        )
        .ok();
        println!("villager #{} ordered to explore cell {}", vid, target);
    }

    // Fast-forward a decade in Historical mode.
    let t0 = std::time::Instant::now();
    w.fast_forward_years(10);
    println!(
        "\nfast-forwarded 10 years in {:?}: date={}",
        t0.elapsed(),
        time::format_date(w.tick)
    );
    print_settlements(&w);

    // Save/load must be transparent.
    let bytes = w.save();
    let hash_before = w.hash();
    let loaded = WorldState::load(&bytes).expect("load");
    println!(
        "\nsave = {} bytes; hash preserved across load: {}",
        bytes.len(),
        loaded.hash() == hash_before
    );

    println!("\n--- chronicle (last 15) ---");
    let start = w.chronicle.len().saturating_sub(15);
    for rec in &w.chronicle[start..] {
        println!("{}", w.chronicle_line(rec));
    }
    println!(
        "\ncommands logged: {}, events spawned: {}, chronicle records: {}",
        w.command_log.len(),
        w.events.len(),
        w.chronicle.len()
    );
}

fn print_settlements(w: &WorldState) {
    for s in &w.settlements {
        let pop = w.population_of(s.id);
        println!(
            "  {}: pop={} food_days={} morale={} granary={} timber={} faction_power={}",
            s.name,
            pop,
            s.food_days(pop),
            s.morale,
            s.granary,
            s.timber,
            w.faction_power(s.faction)
        );
    }
}
