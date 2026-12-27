//! Bevy presentation shell ("the stage"), v0.1.
//!
//! HARD RULE (docs/DESIGN.md): this crate owns no simulation state and no
//! simulation rules. It sends commands into `sim_core`, advances its fixed
//! ticks, and draws what the core reports. Bevy ECS is used only for
//! presentation (camera, text, gizmos) — never for history, because ECS
//! iteration order must not influence the deterministic world.
//!
//! Controls:
//!   Space  pause/resume        1/2/3  speed x1/x4/x16
//!   F      fast-forward 10 years (Historical mode, measured in console)
//!   G      build a granary in the player's home settlement (Leader command)
//!   S      save to `save.bin`  L      load from `save.bin`

use bevy::prelude::*;
use sim_core::ids::SettlementId;
use sim_core::time;
use sim_core::{Actor, Command, GenesisConfig, Role, WorldState};

const TILE: f32 = 6.0;
/// Normal detailed speed: 1 real second = 1 game hour = 6 ticks.
const TICKS_PER_SECOND: f64 = 6.0;
const MAX_TICKS_PER_FRAME: u64 = 4_000;

#[derive(Resource)]
struct Sim {
    world: WorldState,
    accumulator: f64,
    paused: bool,
    speed: f64,
}

fn cell_to_world(world: &WorldState, cell: u32) -> Vec2 {
    let (x, y) = world.grid.xy(cell as usize);
    let wx = (x as f32 - world.grid.width as f32 / 2.0) * TILE;
    let wy = (world.grid.height as f32 / 2.0 - y as f32) * TILE; // Y flip
    Vec2::new(wx, wy)
}

fn main() {
    let world = WorldState::generate(&GenesisConfig::default());
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "Chronicle — sim_core shell".into(),
                resolution: (1024, 768).into(),
                ..default()
            }),
            ..default()
        }))
        .insert_resource(Sim {
            world,
            accumulator: 0.0,
            paused: false,
            speed: 1.0,
        })
        .add_systems(Startup, setup)
        .add_systems(Update, (drive_sim, draw_map, hud))
        .run();
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d::default());
    commands.spawn((
        Text::new("starting…"),
        TextFont {
            font_size: 18.0,
            ..default()
        },
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(12.0),
            left: Val::Px(12.0),
            ..default()
        },
    ));
}

fn drive_sim(mut sim: ResMut<Sim>, time: Res<Time>, keys: Res<ButtonInput<KeyCode>>) {
    if keys.just_pressed(KeyCode::Space) {
        sim.paused = !sim.paused;
    }
    if keys.just_pressed(KeyCode::Digit1) {
        sim.speed = 1.0;
    }
    if keys.just_pressed(KeyCode::Digit2) {
        sim.speed = 4.0;
    }
    if keys.just_pressed(KeyCode::Digit3) {
        sim.speed = 16.0;
    }
    if keys.just_pressed(KeyCode::KeyF) {
        let t0 = std::time::Instant::now();
        sim.world.fast_forward_years(10);
        println!(
            "[shell] fast-forward 10y in {:?} → {}",
            t0.elapsed(),
            time::format_date(sim.world.tick)
        );
    }
    if keys.just_pressed(KeyCode::KeyG) {
        if let Some(player) = sim.world.player {
            let home = sim
                .world
                .npc(player)
                .map(|n| n.settlement)
                .unwrap_or(SettlementId(0));
            match sim.world.apply_command(
                Actor::Npc(player),
                Role::Leader,
                Command::BuildGranary { settlement: home },
            ) {
                Ok(_) => println!(
                    "[shell] granary built in {}",
                    sim.world
                        .settlement(home)
                        .map(|s| s.name.as_str())
                        .unwrap_or("?")
                ),
                Err(e) => println!("[shell] build refused: {}", e),
            }
        }
    }
    if keys.just_pressed(KeyCode::KeyS) {
        let bytes = sim.world.save();
        match std::fs::write("save.bin", &bytes) {
            Ok(()) => println!(
                "[shell] saved {} bytes (hash {:#018x})",
                bytes.len(),
                sim.world.hash()
            ),
            Err(e) => println!("[shell] save failed: {}", e),
        }
    }
    if keys.just_pressed(KeyCode::KeyL) {
        match std::fs::read("save.bin") {
            Ok(bytes) => match WorldState::load(&bytes) {
                Ok(w) => {
                    println!("[shell] loaded (hash {:#018x})", w.hash());
                    sim.world = w;
                    sim.accumulator = 0.0;
                }
                Err(e) => println!("[shell] load refused: {}", e),
            },
            Err(e) => println!("[shell] no save file: {}", e),
        }
    }

    if sim.paused {
        return;
    }
    sim.accumulator += time.delta_secs_f64() * TICKS_PER_SECOND * sim.speed;
    let mut steps = sim.accumulator.floor() as u64;
    if steps > MAX_TICKS_PER_FRAME {
        steps = MAX_TICKS_PER_FRAME;
        sim.accumulator = 0.0;
    } else {
        sim.accumulator -= steps as f64;
    }
    if steps > 0 {
        sim.world.advance_ticks(steps);
    }
}

fn draw_map(sim: Res<Sim>, mut gizmos: Gizmos) {
    const FACTION_COLORS: [Color; 6] = [
        Color::srgb(0.95, 0.45, 0.35),
        Color::srgb(0.35, 0.65, 0.95),
        Color::srgb(0.45, 0.90, 0.50),
        Color::srgb(0.95, 0.85, 0.35),
        Color::srgb(0.75, 0.55, 0.95),
        Color::srgb(0.95, 0.65, 0.90),
    ];
    for s in &sim.world.settlements {
        if !s.alive {
            continue;
        }
        let p = cell_to_world(&sim.world, s.center_cell);
        let color = FACTION_COLORS[s.faction.0 as usize % FACTION_COLORS.len()];
        let r = if s.granary { 20.0 } else { 12.0 };
        gizmos.circle_2d(p, r, color);
        gizmos.line_2d(p + Vec2::new(-r, 0.0), p + Vec2::new(r, 0.0), color);
        gizmos.line_2d(p + Vec2::new(0.0, -r), p + Vec2::new(0.0, r), color);
    }
    // Player focus marker (white cross).
    let f = cell_to_world(&sim.world, sim.world.focus_cell);
    gizmos.line_2d(
        f + Vec2::new(-7.0, -7.0),
        f + Vec2::new(7.0, 7.0),
        Color::WHITE,
    );
    gizmos.line_2d(
        f + Vec2::new(-7.0, 7.0),
        f + Vec2::new(7.0, -7.0),
        Color::WHITE,
    );
}

fn hud(
    sim: Res<Sim>,
    mut texts: Query<&mut Text>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    let alive = sim.world.npcs.iter().filter(|n| n.alive).count();
    let line1 = format!(
        "{}   tick {}   pop {}/{}   speed x{} {}",
        time::format_date(sim.world.tick),
        sim.world.tick,
        alive,
        sim.world.npcs.len(),
        sim.speed as u32,
        if sim.paused { "[PAUSED]" } else { "" }
    );
    let mut sett_lines = String::new();
    for s in &sim.world.settlements {
        let pop = sim.world.population_of(s.id);
        sett_lines.push_str(&format!(
            "\n{} pop={} food_days={} morale={}{}",
            s.name,
            pop,
            s.food_days(pop),
            s.morale,
            if s.granary { " [granary]" } else { "" }
        ));
    }
    let full = format!(
        "{}\n\n[Space] pause  [1/2/3] speed  [F] +10y  [G] granary  [S] save  [L] load{}\n\nlast chronicle:\n{}",
        line1,
        sett_lines,
        sim.world
            .chronicle
            .last()
            .map(|r| sim.world.chronicle_line(r))
            .unwrap_or_else(|| "—".into())
    );
    for mut text in &mut texts {
        text.content = full.clone();
    }
    if let Ok(mut window) = windows.single_mut() {
        window.title = format!("Chronicle — {}", time::format_date(sim.world.tick));
    }
}
