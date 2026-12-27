//! Calendar and time.
//! - 1 tick = 10 game-minutes
//! - 144 ticks per day, 30 days per month, 12 months per year (360 days)
//! - 4 seasons of 90 days
//!
//! Normal play speed: 1 real second = 1 game hour (6 ticks/sec).
//! There is no floating point anywhere: every date is derived from the
//! integer tick by division/modulo, so it is exactly reproducible.

pub const TICKS_PER_HOUR: u64 = 6;
pub const TICKS_PER_DAY: u64 = 144;
pub const DAYS_PER_MONTH: u64 = 30;
pub const MONTHS_PER_YEAR: u64 = 12;
pub const DAYS_PER_YEAR: u64 = 360;
pub const SEASON_DAYS: u64 = 90;
pub const TICKS_PER_MONTH: u64 = TICKS_PER_DAY * DAYS_PER_MONTH; // 4_320
pub const TICKS_PER_YEAR: u64 = TICKS_PER_DAY * DAYS_PER_YEAR; // 51_840

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Season {
    Spring,
    Summer,
    Autumn,
    Winter,
}

impl Season {
    pub fn from_day_of_year(day: u32) -> Season {
        match day {
            0..=89 => Season::Spring,
            90..=179 => Season::Summer,
            180..=269 => Season::Autumn,
            _ => Season::Winter,
        }
    }

    /// Agricultural productivity multiplier, permille.
    /// Winter is the killer: outdoor farming mostly stops, reserves burn.
    pub fn farm_factor_permille(&self) -> i32 {
        match self {
            Season::Spring => 1000,
            Season::Summer => 1100,
            Season::Autumn => 1200,
            Season::Winter => 450,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Season::Spring => "Spring",
            Season::Summer => "Summer",
            Season::Autumn => "Autumn",
            Season::Winter => "Winter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: u64,
    pub month: u32, // 1..=12
    pub day: u32,   // 1..=30
    pub hour: u32,  // 0..=23
    pub minute: u32, // 0,10,...,50
    pub season: Season,
    pub day_of_year: u32, // 0..=359
}

pub fn date_of(tick: u64) -> Date {
    let days = tick / TICKS_PER_DAY;
    let within_day = tick % TICKS_PER_DAY;
    let day_of_year = (days % DAYS_PER_YEAR) as u32;
    Date {
        year: days / DAYS_PER_YEAR,
        month: (day_of_year / DAYS_PER_MONTH as u32) + 1,
        day: (day_of_year % DAYS_PER_MONTH as u32) + 1,
        hour: (within_day / TICKS_PER_HOUR) as u32,
        minute: ((within_day % TICKS_PER_HOUR) * 10) as u32,
        season: Season::from_day_of_year(day_of_year),
        day_of_year,
    }
}

pub fn season_of(tick: u64) -> Season {
    date_of(tick).season
}

pub fn year_start_tick(year: u64) -> u64 {
    year * TICKS_PER_YEAR
}

pub fn month_start_tick(year: u64, month: u32) -> u64 {
    year_start_tick(year) + (month as u64 - 1) * TICKS_PER_MONTH
}

/// Start (day 1, 00:00) of the autumn of `year`.
pub fn autumn_start_tick(year: u64) -> u64 {
    year_start_tick(year) + 180 * TICKS_PER_DAY
}

/// First autumn start strictly after `tick` (used to schedule harvests).
pub fn next_autumn_start(tick: u64) -> u64 {
    let year = date_of(tick).year;
    let this = autumn_start_tick(year);
    if this > tick {
        this
    } else {
        autumn_start_tick(year + 1)
    }
}

pub fn format_date(tick: u64) -> String {
    let d = date_of(tick);
    format!(
        "Y{} M{:02} D{:02} {:02}:{:02} ({})",
        d.year, d.month, d.day, d.hour, d.minute, d.season.name()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_math() {
        let d0 = date_of(0);
        assert_eq!((d0.year, d0.month, d0.day, d0.hour, d0.minute), (0, 1, 1, 0, 0));
        assert_eq!(d0.season, Season::Spring);

        assert_eq!(date_of(TICKS_PER_DAY).day, 2);
        assert_eq!(date_of(TICKS_PER_DAY).hour, 0);

        let y1 = date_of(TICKS_PER_YEAR);
        assert_eq!((y1.year, y1.month, y1.day), (1, 1, 1));

        // Day 300 of year 0 is winter.
        assert_eq!(season_of(300 * TICKS_PER_DAY), Season::Winter);
        // Autumn starts day 180.
        assert_eq!(season_of(180 * TICKS_PER_DAY), Season::Autumn);

        assert_eq!(next_autumn_start(0), autumn_start_tick(0));
        assert_eq!(
            next_autumn_start(autumn_start_tick(0)),
            autumn_start_tick(1)
        );
        assert_eq!(next_autumn_start(autumn_start_tick(0) - 1), autumn_start_tick(0));
    }
}
