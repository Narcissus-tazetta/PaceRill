//! Comparison stretches: while usage data is shared, about one upload or download in ten is left
//! uncontrolled, so that the reports hold the same networks with and without PaceRill.
//!
//! A stretch is drawn once, when it starts, and keeps its draw to the end: switching control on or
//! off inside a transfer would mix both kinds into one record. Stretches begin and end on the same
//! lines as the observation log's records (`observe::QUIET_S`, `observe::GAP_S`), so a record's
//! `holdout_ticks` covers all of it or none.

use crate::observe::{GAP_S, QUIET_S};

/// One in this many stretches is left uncontrolled.
pub const ONE_IN: u32 = 10;

pub fn draw() -> bool {
    unsafe { libc::arc4random_uniform(ONE_IN) == 0 }
}

#[derive(Default)]
pub struct Stretch {
    open: Option<Open>,
    last_wall: Option<f64>,
}

struct Open {
    last_active: f64,
    holdout: bool,
}

impl Stretch {
    /// Feeds one tick; returns whether it belongs to a stretch left uncontrolled. `draw` is called
    /// once at the start of each stretch.
    pub fn feed(&mut self, wall: f64, active: bool, draw: impl FnOnce() -> bool) -> bool {
        if self.last_wall.is_some_and(|w| wall - w > GAP_S) {
            self.open = None;
        }
        self.last_wall = Some(wall);
        if active {
            match &mut self.open {
                Some(o) => o.last_active = wall,
                None => {
                    self.open = Some(Open {
                        last_active: wall,
                        holdout: draw(),
                    })
                }
            }
        }
        if self
            .open
            .as_ref()
            .is_some_and(|o| wall - o.last_active > QUIET_S)
        {
            self.open = None;
        }
        self.open.as_ref().is_some_and(|o| o.holdout)
    }

    /// A transfer is under way (or just paused within QUIET_S).
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The network changed: what runs now is another transfer.
    pub fn end(&mut self) {
        self.open = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_one_stretch_in_ten_is_held_out() {
        let mut s = Stretch::default();
        let (mut stretches, mut held) = (0, 0);
        let mut wall = 0.0;
        for _ in 0..20_000 {
            stretches += 1;
            held += s.feed(wall, true, draw) as u32;
            wall += 2.0 * GAP_S + 1.0;
        }
        let frac = held as f64 / stretches as f64;
        // Binomial sd for 20 000 draws at 0.1 is 0.0021; ±0.01 is almost 5 sd.
        assert!((0.09..=0.11).contains(&frac), "held out {frac}");
    }

    #[test]
    fn a_stretch_keeps_its_draw_through_dips_and_ends_after_quiet() {
        let mut s = Stretch::default();
        let mut draws = 0;
        let mut feed = |s: &mut Stretch, w: f64, a: bool| {
            s.feed(w, a, || {
                draws += 1;
                true
            })
        };
        assert!(feed(&mut s, 0.0, true));
        let mut w = 0.2;
        // A dip shorter than QUIET_S stays in the stretch.
        while w < QUIET_S - 0.5 {
            assert!(feed(&mut s, w, false));
            w += 0.2;
        }
        assert!(feed(&mut s, w, true));
        let last_active = w;
        while w < last_active + QUIET_S - 0.1 {
            assert!(feed(&mut s, w, false));
            w += 0.2;
        }
        assert!(
            !feed(&mut s, last_active + QUIET_S + 0.1, false),
            "quiet for longer than QUIET_S"
        );
        assert!(!s.is_open());
        assert_eq!(draws, 1);
    }

    #[test]
    fn a_sleep_gap_or_a_network_change_starts_a_new_draw() {
        let mut s = Stretch::default();
        assert!(s.feed(0.0, true, || true));
        assert!(!s.feed(GAP_S + 0.5, true, || false), "gap: drawn again");
        s.end();
        assert!(
            s.feed(GAP_S + 0.7, true, || true),
            "network change: drawn again"
        );
    }

    #[test]
    fn nothing_is_drawn_while_idle() {
        let mut s = Stretch::default();
        let mut w = 0.0;
        while w < 60.0 {
            assert!(!s.feed(w, false, || panic!("drawn while idle")));
            w += 0.2;
        }
    }
}
