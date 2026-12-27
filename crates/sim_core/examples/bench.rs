//! Scale/performance probe for the target architecture.
//!
//! Measures: genesis, 100-year historical fast-forward, save size + load.
//! Defaults to the design target (1024x1024, 50k NPCs, 200 settlements);
//! override with args: `bench [width] [height] [npcs] [years] [settlements] [seed]`
//!
//! Run: cargo run --release --example bench -- 1024 1024 50000 100 200

use sim_core::{GenesisConfig, WorldState};
use std::time::Instant;

fn arg(i: usize, default: usize) -> usize {
    std::env::args().nth(i).and_then(|s| s.parse().ok()).unwrap_or(default)
}

fn main() {
    let width = arg(1, 1024) as u32;
    let height = arg(2, 1024) as u32;
    let npcs = arg(3, 50_000) as u32;
    let years = arg(4, 100) as u64;
    let settlements = arg(5, 200);
    let seed = arg(6, 42) as u64;

    let cfg = GenesisConfig {
        seed,
        width,
        height,
        settlements,
        total_npcs: npcs,
        factions: 6,
        ..GenesisConfig::default()
    };

    let t0 = Instant::now();
    let mut w = WorldState::generate(&cfg);
    let genesis_t = t0.elapsed();
    println!(
        "genesis {:.}x{:.} sett={} npcs={} bad={:?} cells_land={} in {:?}",
        width,
        height,
        w.settlements.len(),
        w.npcs.len(),
        w.validate(),
        w.grid.elevation.iter().filter(|&&e| e >= w.grid.sea_level).count(),
        genesis_t
    );

    let t1 = Instant::now();
    w.fast_forward_years(years);
    let ff_t = t1.elapsed();
    println!(
        "fast-forward {}y in {:?} ({:?}/century) — pop now {}, events {}, chronicle {} recs",
        years,
        ff_t,
        ff_t / years.max(1) as u32,
        w.npcs.iter().filter(|n| n.alive).count(),
        w.events.len(),
        w.chronicle.len()
    );

    let t2 = Instant::now();
    let bytes = w.save();
    let save_t = t2.elapsed();
    let t3 = Instant::now();
    let loaded = WorldState::load(&bytes).expect("load bench save");
    let load_t = t3.elapsed();
    assert_eq!(loaded.hash(), w.hash(), "save/load changed the world");
    println!(
        "save {} bytes ({:.1} MiB) in {:?}, load in {:?}, hash OK",
        bytes.len(),
        bytes.len() as f64 / 1_048_576.0,
        save_t,
        load_t
    );

    // Detailed-mode throughput: 2000 active NPCs, 1 game day.
    let t4 = Instant::now();
    w.advance_days_detailed(1);
    println!("1 detailed day ({} npcs, focus zone) in {:?}", w.npcs.len(), t4.elapsed());
}
