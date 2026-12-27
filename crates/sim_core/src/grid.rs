//! Tile grid: structure-of-arrays storage + deterministic world generation.
//!
//! Storage is deliberately boring: three parallel `Vec<u16>` layers
//! (elevation, fertility, moisture — all permille 0..=1000) plus a derived
//! terrain layer. No per-cell objects, no allocations in the hot loop.
//! 1024x1024 cells = 3 * 2 MiB of u16 layers: the whole continent fits
//! comfortably in RAM and later becomes chunked for delta saves.

use crate::rng::{mix64, Rng};

pub const CHUNK_SIZE: u32 = 32;

pub mod terrain {
    pub const DEEP_WATER: u8 = 0;
    pub const SHALLOW_WATER: u8 = 1;
    pub const BEACH: u8 = 2;
    pub const GRASS: u8 = 3;
    pub const FOREST: u8 = 4;
    pub const HILLS: u8 = 5;
    pub const MOUNTAIN: u8 = 6;

    pub fn name(code: u8) -> &'static str {
        match code {
            DEEP_WATER => "deep water",
            SHALLOW_WATER => "shallow water",
            BEACH => "beach",
            GRASS => "grassland",
            FOREST => "forest",
            HILLS => "hills",
            MOUNTAIN => "mountains",
            _ => "unknown",
        }
    }
}

pub fn terrain_of(elev: u16, fertility: u16, moisture: u16, sea: u16) -> u8 {
    if elev < sea.saturating_sub(150) {
        terrain::DEEP_WATER
    } else if elev < sea {
        terrain::SHALLOW_WATER
    } else if elev < sea + 30 {
        terrain::BEACH
    } else if elev > 900 {
        terrain::MOUNTAIN
    } else if elev > 750 {
        terrain::HILLS
    } else if fertility > 620 && moisture > 580 {
        terrain::FOREST
    } else {
        terrain::GRASS
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub width: u32,
    pub height: u32,
    pub sea_level: u16,
    pub elevation: Vec<u16>,
    pub fertility: Vec<u16>,
    pub moisture: Vec<u16>,
    pub terrain: Vec<u8>,
}

impl Grid {
    pub fn new(width: u32, height: u32, sea_level: u16) -> Grid {
        let n = (width * height) as usize;
        Grid {
            width,
            height,
            sea_level,
            elevation: vec![0; n],
            fertility: vec![0; n],
            moisture: vec![0; n],
            terrain: vec![terrain::DEEP_WATER; n],
        }
    }

    pub fn cell_count(&self) -> usize {
        self.width as usize * self.height as usize
    }

    pub fn idx(&self, x: u32, y: u32) -> usize {
        y as usize * self.width as usize + x as usize
    }

    pub fn xy(&self, idx: usize) -> (u32, u32) {
        let w = self.width as usize;
        ((idx % w) as u32, (idx / w) as u32)
    }

    pub fn contains(&self, x: u32, y: u32) -> bool {
        x < self.width && y < self.height
    }

    pub fn is_water(&self, idx: usize) -> bool {
        self.elevation[idx] < self.sea_level
    }

    pub fn is_land(&self, idx: usize) -> bool {
        !self.is_water(idx)
    }

    pub fn chunks_x(&self) -> u32 {
        self.width.div_ceil(CHUNK_SIZE)
    }
    pub fn chunks_y(&self) -> u32 {
        self.height.div_ceil(CHUNK_SIZE)
    }

    pub fn recompute_terrain_at(&mut self, idx: usize) {
        self.terrain[idx] = terrain_of(
            self.elevation[idx],
            self.fertility[idx],
            self.moisture[idx],
            self.sea_level,
        );
    }
}

// ---------------------------------------------------------------------------
// Deterministic value-noise generation (integer-only, no floats).
// ---------------------------------------------------------------------------

fn lattice(seed: u64, octave: u32, lx: i64, ly: i64) -> i32 {
    let h = mix64(
        seed ^ mix64(octave as u64)
            ^ mix64((lx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ mix64((ly as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)),
    );
    (h % 1001) as i32
}

fn value_noise(seed: u64, octave: u32, x: i32, y: i32, scale: i32) -> i32 {
    let scale = scale.max(1);
    let gx = x.div_euclid(scale);
    let gy = y.div_euclid(scale);
    let fx = x.rem_euclid(scale);
    let fy = y.rem_euclid(scale);
    let x0 = lattice(seed, octave, gx as i64, gy as i64);
    let x1 = lattice(seed, octave, gx as i64 + 1, gy as i64);
    let y0 = lattice(seed, octave, gx as i64, gy as i64 + 1);
    let y1 = lattice(seed, octave, gx as i64 + 1, gy as i64 + 1);
    let tx = fx * 1000 / scale;
    let ty = fy * 1000 / scale;
    let top = x0 + (x1 - x0) * tx / 1000;
    let bot = y0 + (y1 - y0) * tx / 1000;
    top + (bot - top) * ty / 1000
}

fn fbm(seed: u64, x: i32, y: i32, base_scale: i32, octaves: u32) -> i32 {
    let mut sum: i64 = 0;
    let mut weight_sum: i64 = 0;
    let mut scale = base_scale.max(4);
    for o in 0..octaves {
        let w = (octaves - o) as i64;
        sum += value_noise(seed, o, x, y, scale) as i64 * w;
        weight_sum += w;
        scale = (scale / 2).max(2);
    }
    (sum / weight_sum.max(1)) as i32
}

/// Generate a full grid from a seed. Pure function of (seed, w, h, sea):
/// the editor and the generator must produce grids through the same code
/// path so that invariants hold no matter how a world was created.
pub fn generate(seed: u64, width: u32, height: u32, sea_level: u16) -> Grid {
    let mut grid = Grid::new(width, height, sea_level);
    let base = width.max(height) as i32;
    let elev_seed = mix64(seed ^ 0xE1E1_0001);
    let moist_seed = mix64(seed ^ 0xE1E1_0002);
    let fert_seed = mix64(seed ^ 0xE1E1_0003);

    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let idx = grid.idx(x as u32, y as u32);
            // Averaging octaves concentrates values near 500; stretch the
            // contrast so seas/mountains actually appear.
            let raw_elev = fbm(elev_seed, x, y, (base / 2).max(8), 5);
            let elev = (500 + (raw_elev - 500) * 26 / 10).clamp(0, 1000) as u16;
            let moist = fbm(moist_seed, x, y, (base / 3).max(8), 3).clamp(0, 1000) as u16;
            let mut fert = fbm(fert_seed, x, y, (base / 4).max(8), 3).clamp(0, 1000) as u16;
            // Average fertility with moisture slightly: wet lowlands farm best.
            fert = ((fert as u32 * 2 + moist as u32) / 3) as u16;
            if elev < sea_level {
                fert /= 6;
            }
            grid.elevation[idx] = elev;
            grid.moisture[idx] = moist;
            grid.fertility[idx] = fert;
        }
    }
    for i in 0..grid.cell_count() {
        grid.recompute_terrain_at(i);
    }
    grid
}

/// Deterministic procedural settlement/faction names from syllables.
pub fn generate_name(rng: &mut Rng) -> String {
    const A: [&str; 16] = [
        "Al", "Bel", "Cor", "Dal", "El", "Fen", "Gar", "Hal", "Il", "Kel", "Lor", "Mar", "Nor",
        "Ost", "Rin", "Sel",
    ];
    const B: [&str; 16] = [
        "a", "e", "i", "o", "a", "e", "i", "o", "a", "e", "i", "o", "u", "a", "e", "i",
    ];
    const C: [&str; 16] = [
        "dor", "gard", "helm", "wick", "ford", "stead", "mont", "thal", "haven", "crest",
        "mouth", "burg", "feld", "holm", "reach", "ton",
    ];
    let a = A[rng.next_range(16) as usize];
    let b = B[rng.next_range(16) as usize];
    let c = C[rng.next_range(16) as usize];
    if rng.next_range(100) < 50 {
        format!("{}{}", a, c)
    } else {
        format!("{}{}{}", a, b, c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic_and_mixed() {
        let g1 = generate(123, 64, 64, 380);
        let g2 = generate(123, 64, 64, 380);
        assert_eq!(g1, g2);
        let g3 = generate(124, 64, 64, 380);
        assert_ne!(g1.elevation, g3.elevation);

        let land = g1.elevation.iter().filter(|&&e| e >= 380).count();
        let frac = land * 100 / g1.cell_count();
        assert!(frac > 25 && frac < 85, "land fraction {}% implausible", frac);
    }
}
