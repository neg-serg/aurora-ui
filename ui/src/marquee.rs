//! A line's sliding word: the clock behind `fit="marquee"`.
//!
//! A row's title is one line, and a title wider than the row is cut (`fit="middle"`). That is the
//! right answer for every row but one: the row the cursor is on is the row being *read*, and a cut
//! on it is a word nobody can finish. This module is the arithmetic of the second answer — the word
//! slides inside its box once the keys have been quiet for a moment, travels to its end, holds, and
//! comes back.
//!
//! The document decides *which* lines slide (a label with `fit="marquee"` and a `slide` value), and
//! this module decides where in the cycle they are. The value is the time the keys have been quiet:
//! a line whose reader has just moved the cursor stands still for [`HOLD`], which is what keeps the
//! motion from being a flicker beside a moving cursor.
//!
//! Everything here is pure: no font, no clock, no tree. The renderer measures the travel and passes
//! the time the keys have been still, so the motion is tested without a frame.

/// How long the word stands still at each end, in seconds: at the head first, so a reader who has
/// just moved the cursor reads the beginning before anything moves — and at the end, so the tail is
/// readable rather than a drive-by.
pub const HOLD: f32 = 1.0;

/// How fast the word travels, in logical units a second. Slow enough to read: the travel is the
/// length of the word the box could not hold, not the width of the screen.
pub const SPEED: f32 = 36.0;

/// The offset the word is drawn at: `0.0` at its head, `travel` at its end.
///
/// `quiet` is how long the keys have been still and `travel` is how much of the word the box cannot
/// hold. A word that fits never moves, and neither does one whose keys are still warm — motion that
/// starts under a moving cursor is jitter.
pub fn offset(quiet: f32, travel: f32) -> f32 {
    if !(travel > 0.0) {
        return 0.0;
    }
    let leg = travel / SPEED;
    let quiet = quiet.max(0.0);
    if quiet <= HOLD {
        return 0.0;
    }
    // The cycle is: hold at the head, out, hold at the end, back. `quiet` enters it after the first
    // hold, so the word a reader has just landed on does not move at all for `HOLD` seconds.
    let cycle = 2.0 * (HOLD + leg);
    let at = (quiet - HOLD) % cycle;
    if at < leg {
        travel * (at / leg)
    } else if at < leg + HOLD {
        travel
    } else if at < 2.0 * leg + HOLD {
        travel * (1.0 - (at - leg - HOLD) / leg)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_that_fits_never_moves() {
        for quiet in [0.0, HOLD, HOLD + 10.0, 1_000.0] {
            assert_eq!(offset(quiet, 0.0), 0.0);
        }
    }

    #[test]
    fn the_keys_being_warm_holds_the_head() {
        assert_eq!(offset(0.0, 600.0), 0.0);
        assert_eq!(offset(HOLD, 600.0), 0.0, "the hold is the whole first second");
    }

    #[test]
    fn it_travels_reads_the_end_and_comes_back() {
        let travel = 360.0;
        let leg = travel / SPEED;
        assert_eq!(offset(HOLD + leg * 0.5, travel), travel * 0.5);
        assert_eq!(offset(HOLD + leg, travel), travel, "the end is reached");
        assert_eq!(
            offset(HOLD + leg + HOLD * 0.5, travel),
            travel,
            "and held while it is read"
        );
        assert_eq!(
            offset(HOLD + 2.0 * leg + HOLD, travel),
            0.0,
            "then the head comes back"
        );
        assert_eq!(
            offset(HOLD + 2.0 * (HOLD + leg), travel),
            0.0,
            "and the next cycle starts where this one did"
        );
    }

    #[test]
    fn the_offset_never_leaves_the_travel() {
        let travel = 321.0;
        let mut quiet = 0.0;
        while quiet < 40.0 {
            let at = offset(quiet, travel);
            assert!(
                (0.0..=travel).contains(&at),
                "at {quiet}s the word sits at {at}, outside 0..={travel}"
            );
            quiet += 0.05;
        }
    }
}
