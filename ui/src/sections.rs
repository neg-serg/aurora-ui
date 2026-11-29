// SPDX-License-Identifier: MPL-2.0
//! Alphabetic sections for a list of names, and the rail that walks them.
//!
//! A name list is read one of two ways: by walking it, or by knowing the letter you want. The
//! second is what this module serves. It answers two questions and nothing else:
//!
//! * **where does a run of one letter start?** — [`starts`], the runs of [`Section`]s a list can
//!   draw a divider over and a key can jump to;
//! * **where do the letters of the rail sit?** — [`rail`], one [`Mark`] per distinct letter,
//!   placed evenly along the list's viewport and highlighted at the letter the window is showing.
//!
//! The rail is a *revealed* control, not a permanent column: the request says whether the pointer
//! is near it or the list has just moved, and a hidden rail is absent from the tree (the document
//! says `if="rail.shown"`), so it costs no width and no ink when the reader is just looking.
//!
//! A run is filed under `A`–`Z` or a Cyrillic letter; punctuation, digits and scripts whose order
//! the reader cannot guess share one `#` bucket. That is what keeps a library whose tracks begin
//! with `$`, `2`, `(` and `:` from drawing a divider on every other row — and keeps the rail an
//! alphabet rather than a column of glyphs. The raw first character is still what sorts the list;
//! the filed letter is what the reader navigates by.

use crate::theme::{GEOM, TYPE};

/// One run of names that share a filed letter.
///
/// `start` is a **position in the list as it is drawn**, not an index into a model: the filter
/// renumbers the rows, and a section is about what the reader sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// The filed letter, upper-cased; `#` for everything outside the alphabet.
    pub letter: String,
    /// The first row of the run.
    pub start: usize,
}

/// The raw first character of a name, upper-cased: `Ä` for `Ärger`, `$` for a release that begins
/// with one. `None` for a name that starts with a control character or with nothing at all.
fn raw_letter(name: &str) -> Option<char> {
    let first = name.trim_start().chars().next()?;
    if first.is_control() {
        return None;
    }
    Some(first.to_uppercase().next().unwrap_or(first))
}

/// The letter a name is filed under: its first character, upper-cased.
///
/// Leading air is not part of a name's letter (`" Aphex"` is `A`), and a name that begins with
/// nothing printable files under `#` — the one bucket that means "no letter", the way a file
/// manager shows it.
pub fn letter(name: &str) -> String {
    raw_letter(name)
        .map(|letter| letter.to_string())
        .unwrap_or_else(|| "#".to_string())
}

/// The letter a list **files** a name under, as one character: [`rail_letter`] without a String.
///
/// A list of thousands of names asks this once per row on every frame it draws; the answer is the
/// row's first letter or `#`, and it costs no allocation.
pub fn filed(name: &str) -> char {
    match raw_letter(name) {
        Some(letter) if letter.is_ascii_alphabetic() || ('\u{0400}'..='\u{04ff}').contains(&letter) => letter,
        _ => '#',
    }
}

/// The runs of one **file letter** in `names`, in draw order.
///
/// Filings are the rail's own ([`rail_letter`]): `A`–`Z` and Cyrillic keep their letter; punctuation,
/// digits and scripts whose order the reader cannot guess share `#`. A punctuation run therefore
/// does not get a divider per character, which on a library that starts tracks with `$`, `2`, `(`,
/// `:` is a divider every other row — the group is one boundary, not five.
///
/// A run is *contiguous*: a list that returns to a letter after another one starts a second run
/// of it, which is the truth of the order on screen. A sorted list has one run per letter; a
/// listing sorted by something else (or filtered by a score) still gets dividers exactly where
/// its order changes.
pub fn starts<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for (index, name) in names.into_iter().enumerate() {
        let letter = filed(name);
        match sections.last_mut() {
            Some(last) if last.letter.chars().next() == Some(letter) => {}
            _ => sections.push(Section {
                letter: letter.to_string(),
                start: index,
            }),
        }
    }
    sections
}

/// One letter on the rail.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// The letter the mark prints.
    pub letter: String,
    /// The mark's top inside the rail, in logical units.
    pub top: f32,
    /// The height of the mark's slot. A label is centred in its box, so this is the pitch.
    pub height: f32,
    /// Whether the window (or the hand, which outranks it) is on this letter.
    pub active: bool,
    /// The mark's type size. A magnified mark is a bigger letter in a taller slot; a rail at rest
    /// is [`TYPE::micro`](crate::theme::TYPE) on every mark, exactly as it was before the lens.
    pub size: f32,
    /// The mark's ink token: the hand's letter is the accent, its neighbours read one step down,
    /// and the far marks are the faint rule the alphabet is written in.
    pub ink: &'static str,
}

impl Default for Mark {
    /// The rail's resting mark: the micro letter in the faint ink, which is what a test that only
    /// cares about a mark's place writes.
    fn default() -> Self {
        Mark {
            letter: String::new(),
            top: 0.0,
            height: 0.0,
            active: false,
            size: TYPE.micro,
            ink: "text_faint",
        }
    }
}

/// The letter a run is **filed** under: `A`–`Z`, Cyrillic, and one `#` for everything else.
///
/// This is the letter both the list's divider and the rail print — the run's raw first character
/// (`$`, `Ä`, `嘉`) would draw a divider for every punctuation mark and turn the rail into a column
/// of glyphs. The raw character still decides the *order*; the file letter decides what the reader
/// navigates by.
pub fn rail_letter(letter: &str) -> String {
    let first = letter.trim_start().chars().next();
    match first {
        Some(c) if c.is_ascii_alphabetic() || ('\u{0400}'..='\u{04ff}').contains(&c) => {
            c.to_uppercase().next().unwrap_or(c).to_string()
        }
        _ => "#".to_string(),
    }
}

/// The run each rail mark stands for: one per distinct filed letter, in list order.
///
/// A letter that comes back after another one (`A`, `B`, `A`) keeps one mark — the first run — so
/// the rail stays a map of letters rather than a map of boundaries. `{`/`}` still walks every run.
pub fn rail_targets(sections: &[Section]) -> Vec<usize> {
    let mut letters: Vec<&str> = Vec::new();
    let mut targets = Vec::new();
    for (index, section) in sections.iter().enumerate() {
        if !letters.contains(&section.letter.as_str()) {
            letters.push(section.letter.as_str());
            targets.push(index);
        }
    }
    targets
}

/// Which run a rail mark should land on, given the row the list is showing now.
///
/// A letter can have more than one run: a listing that walks its folders first and its files after
/// is `A…Z` twice, and a filter can return to a letter. Clicking the **current** letter top-aligns
/// the run the reader is in; clicking another letter takes its nearest occurrence at or after the
/// cursor, or the last one above it. `mark` is an index into [`rail_targets`], `position` a row in
/// the same list the sections were built from.
pub fn rail_landing(sections: &[Section], mark: usize, position: usize) -> Option<usize> {
    let first = *rail_targets(sections).get(mark)?;
    let letter = sections.get(first)?.letter.as_str();
    let current = sections.iter().rposition(|section| section.start <= position);
    if let Some(current) = current {
        if sections[current].letter == letter {
            return Some(current);
        }
    }
    sections
        .iter()
        .enumerate()
        .find(|(_, section)| section.letter == letter && section.start > position)
        .map(|(index, _)| index)
        .or_else(|| sections.iter().rposition(|section| section.letter == letter))
}

/// How hard the lens magnifies: how much of the column's index density it takes away at the hand.
///
/// The rail is a map, not a scroll: a hand on it is asking *which letter*, so the column bends
/// around the hand instead of scrolling under it. A hover is the quieter version of the same bend
/// (the reader is aiming), a hold is the full one (the reader is dragging). The number is a
/// *deficit*: a slot near the hand covers a smaller share of the index axis, which makes it a
/// larger share of the drawn column.
pub const LENS_HOVER: f32 = 0.45;
pub const LENS_HOLD: f32 = 0.68;
/// The width of the lens's bell, in **mark slots**: the marks within a couple of slots of the hand
/// grow, and the rest close up. It is a count, not a fraction of the rail, so a rail of forty marks
/// and a rail of six wear the same-sized lens.
const LENS_SIGMA_SLOTS: f32 = 1.5;
/// How much of a hand's travel past an end the column takes, and the most it takes — both as
/// fractions of the rail's own height. A rubber band, not a scroll: the column gives, it does not
/// move.
const LENS_RUBBER_TAKE: f32 = 0.35;
const LENS_RUBBER_MAX: f32 = 0.04;
/// The samples the lens integrates its density over: the warp is a cumulative curve, and a curve
/// is read cheaply.
const LENS_SAMPLES: usize = 96;

/// Where the hand is on the rail, as (its place along the rail, the rubber pull past an end).
///
/// `raw` is the hand's offset over the rail's height: below 0 the hand is above the rail's top,
/// above 1 below its bottom. The place is clamped — the first and last letters are the ends of the
/// alphabet — and the pull is the share of the rail's height the column follows the hand by,
/// damped and capped: negative above the top, positive below the bottom.
pub fn hand(raw: f32) -> (f32, f32) {
    if !raw.is_finite() {
        return (0.0, 0.0);
    }
    let at = raw.clamp(0.0, 1.0);
    let pull = ((raw - at) * LENS_RUBBER_TAKE).clamp(-LENS_RUBBER_MAX, LENS_RUBBER_MAX);
    (at, pull)
}

/// The mark a hand is on, given its travel down the rail (below 0 above the top, above 1 below the
/// bottom). `held` is the strength of the bend: a press magnifies harder than a hover, and the mark
/// under the hand has to be the mark the drawn column puts there or a tap would land on its
/// neighbour.
pub fn hand_mark(count: usize, raw: f32, held: bool) -> usize {
    let strength = if held { LENS_HOLD } else { LENS_HOVER };
    let (at, _) = hand(raw);
    let boundaries = lens_boundaries(count, at, strength);
    let mut focus = 0;
    for (index, boundary) in boundaries.iter().take(count).enumerate() {
        if at >= *boundary {
            focus = index;
        } else {
            break;
        }
    }
    focus
}

/// The warped boundary of every mark slot, in rail fractions: `count + 1` numbers from 0 to 1.
///
/// The lens is a *density* around the hand — one mark per slot everywhere, and more room for the
/// slots near the hand — so the warp is the density's cumulative curve: a uniform boundary
/// `i/count` lands where that share of the density has been used up. Under the hand the slots are
/// tall; away from it they close up, which is what makes the column read as a wheel rather than as
/// a ladder.
fn lens_boundaries(count: usize, at: f32, strength: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(count + 1);
    out.push(0.0);
    if count == 0 {
        return out;
    }
    let step = 1.0 / LENS_SAMPLES as f32;
    let sigma = LENS_SIGMA_SLOTS / count as f32;
    let mut cum = Vec::with_capacity(LENS_SAMPLES + 1);
    cum.push(0.0);
    for i in 0..LENS_SAMPLES {
        let u = (i as f32 + 0.5) * step;
        let bell = (-((u - at) / sigma).powi(2)).exp();
        // The density is what stays of the index axis near the hand: less of it means the slots
        // there take more of the column. The floor keeps the curve invertible.
        cum.push(cum[i] + (1.0 - strength * bell).max(0.05) * step);
    }
    let total = *cum.last().unwrap_or(&1.0);
    for index in 1..count {
        let target = index as f32 / count as f32 * total;
        // The cumulative is monotone, so this is a small binary search and a linear read inside
        // the sample it lands in.
        let sample = match cum.binary_search_by(|value| value.partial_cmp(&target).unwrap()) {
            Ok(found) => found,
            Err(next) => next.saturating_sub(1),
        };
        let (low, high) = (cum[sample.min(LENS_SAMPLES)], cum[(sample + 1).min(LENS_SAMPLES)]);
        let share = if high > low {
            (target - low) / (high - low)
        } else {
            0.0
        };
        let u = (sample as f32 + share) * step;
        out.push(u.clamp(0.0, 1.0));
    }
    out.push(1.0);
    out
}

/// The magnifier's readout: the letter the hand is on, in a plate beside the rail.
#[derive(Clone, Debug, PartialEq)]
pub struct Readout {
    pub letter: String,
    /// The plate's box, in the same pane coordinates as the rail.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The rail's own left edge in a pane of `pane_width`: the column of marks, with the scroll bar's
/// lane kept clear to its right. One function, because the pointer's "is this hand on the rail"
/// and the rail's own placement must not be two copies of the same arithmetic.
pub fn rail_x(pane_width: f32) -> f32 {
    pane_width - GEOM.bar_inset - GEOM.bar_w - GEOM.alphabet_gap - GEOM.alphabet_w
}

/// The revealed alphabet rail beside a list.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Rail {
    pub shown: bool,
    /// The rail's box, in the list's own pane coordinates.
    pub x: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// One mark per distinct letter, in list order.
    pub marks: Vec<Mark>,
    /// The letter under a hand that is *holding* the rail, read out beside it: a hover bends the
    /// column, a hold also says which letter the hand is on.
    pub readout: Option<Readout>,
}

/// What the rail needs to know to place itself.
pub struct RailRequest<'a> {
    /// The list's viewport: its top and height in the pane, and the pane's width.
    pub rows_top: f32,
    pub rows_height: f32,
    pub pane_width: f32,
    /// The first row the window draws, and how many rows the list holds.
    pub first: usize,
    pub total: usize,
    /// How many rows fit: the rail is absent when the list already fits.
    pub viewport: f32,
    /// The runs the list has, in draw order.
    pub sections: &'a [Section],
    /// Show the rail: the list moved, or the pointer is near it.
    pub reveal: bool,
    /// Where the hand is on the rail, in logical units from its top: negative above the rail, past
    /// `rows_height` below it. The lens magnifies around that point and the column gives it its
    /// rubber; `None` is a rail the hand is not on, drawn evenly.
    pub hand: Option<f32>,
    /// The hand *holds* the rail — a press, not a hover. The lens magnifies harder and the letter
    /// under the hand is read out beside the column.
    pub held: bool,
}

/// Place the rail and its marks.
///
/// The marks are **evenly distributed** at rest, like a contacts index: the rail says *where in
/// the alphabet* the list is, not which fraction of its rows a letter owns. That is what keeps a
/// sixty-run library to twenty-six airy marks instead of a second, denser scroll bar; the scroll
/// bar itself still says exactly where the camera is.
///
/// A hand on the rail bends it: the marks near the hand take more of the column and print bigger
/// letters, the far ones close up and fade — the magnifier of a contacts index, with the letter
/// under the hand as the reading. The bend is a function of the hand's own place, so the column is
/// stable under a moving finger; a drag past an end is the rubber band, and a hold also reads the
/// letter out in a plate beside the rail.
///
/// The rail sits inside the pane's right edge, in the lane the scroll bar owns, and never wider
/// than the whole pane: a narrow column has no room for an alphabet and then there is no rail
/// rather than a clipped one.
pub fn rail(request: RailRequest<'_>) -> Rail {
    let sections = request.sections;
    let targets = rail_targets(sections);
    let count = targets.len();
    let width = GEOM.alphabet_w;
    let x = rail_x(request.pane_width);
    let height = request.rows_height.max(0.0);
    let hidden = Rail {
        shown: false,
        x: x.max(0.0),
        top: request.rows_top,
        width,
        height,
        ..Rail::default()
    };
    // A rail needs a letter to have, room to stand in, and a reason to be revealed.
    if count < 2
        || x < 0.0
        || !request.reveal
        || request.rows_height <= 0.0
        || request.total == 0
        || request.viewport >= request.total as f32
    {
        return hidden;
    }

    // The run the window is on, and the letter the rail files it under. The run is the *exact*
    // boundary the dividers show; the mark is the compass letter it belongs to.
    let active_run = sections
        .iter()
        .rposition(|section| section.start <= request.first)
        .unwrap_or(0);
    let active_letter = sections[active_run].letter.clone();
    // The bend: where the hand sits on the rail, how far the column follows it past an end, and
    // where the marks land. `hand_mark` answers "which letter" for the pointer too, so a tap lands
    // on the mark the column draws under the hand.
    let bend = request.hand.map(|offset| {
        let (at, pull) = hand(offset / height);
        let strength = if request.held { LENS_HOLD } else { LENS_HOVER };
        (pull, lens_boundaries(count, at, strength))
    });
    let focus = request
        .hand
        .map(|offset| hand_mark(count, offset / height, request.held));
    let slot = height / count as f32;
    let marks: Vec<Mark> = targets
        .iter()
        .enumerate()
        .map(|(index, section)| {
            let letter = sections[*section].letter.clone();
            // The lens moves the boundaries and the rubber moves the whole column; at rest both
            // are the uniform slots the rail has always drawn.
            let (top, height) = match &bend {
                Some((pull, boundaries)) => (
                    (boundaries[index] + pull) * height,
                    (boundaries[index + 1] - boundaries[index]) * height,
                ),
                None => (index as f32 * slot, slot),
            };
            // A magnified slot prints a letter that fits it: the type follows the room the lens
            // gave the mark *against the room it has at rest*, capped so the hand's letter is the
            // biggest thing on the rail. A mark the lens compressed keeps the small type it has
            // always had — the far letters are the texture of the map, not its reading.
            let size = if bend.is_some() {
                (TYPE.micro * (height / slot).powf(0.85)).clamp(TYPE.micro * 0.72, TYPE.title)
            } else {
                TYPE.micro
            };
            let active = focus
                .map(|focus| focus == index)
                .unwrap_or_else(|| letter == active_letter);
            let ink = match focus {
                Some(focus) if focus == index => "accent",
                Some(focus) if focus.abs_diff(index) <= 1 => "text",
                Some(focus) if focus.abs_diff(index) == 2 => "text_dim",
                Some(_) => "text_faint",
                None if active => "accent",
                None => "text_faint",
            };
            Mark {
                top,
                height,
                active,
                letter,
                size,
                ink,
            }
        })
        .collect();

    // The readout: a hold names the letter the hand is on. It is a *lens over the column* — wider
    // and taller than the strip, centred on the mark it reads — so the letter it prints is the one
    // the hand is on and not a second copy beside it; the plate is clamped inside the rail's own
    // band, so it never leaves the list it maps.
    let readout = match (request.held, focus) {
        (true, Some(focus)) => {
            let mark = &marks[focus.min(count - 1)];
            let w = GEOM.alphabet_readout_w;
            let h = GEOM.alphabet_readout_h;
            // The lens sits under the *hand*, not on the mark's centre: it is a magnifying glass
            // the finger moves, and the mark it is over is the letter it prints — a plate snapping
            // to slot centres would lag the finger it belongs to.
            let centre = match request.hand {
                Some(hand) => request.rows_top + hand.clamp(0.0, height),
                None => request.rows_top + mark.top + mark.height * 0.5,
            };
            let room = (height - h).max(0.0);
            Some(Readout {
                letter: mark.letter.clone(),
                x: x + width * 0.5 - w * 0.5,
                y: (centre - h * 0.5).clamp(request.rows_top, request.rows_top + room),
                w,
                h,
            })
        }
        _ => None,
    };

    Rail {
        shown: true,
        x,
        top: request.rows_top,
        width,
        height: request.rows_height,
        marks,
        readout,
    }
}

impl Rail {
    /// A rail's own values, for a document prefixing them with its pane's name.
    pub fn text(&self, path: &str) -> Option<String> {
        match path {
            "rail.x" => crate::num!(self.x),
            "rail.top" => crate::num!(self.top),
            "rail.w" => crate::num!(self.width),
            "rail.h" => crate::num!(self.height),
            // The readout asks for its box only while it has a letter to print; a hidden plate
            // with a stale or empty box is a node the tree would carry for nothing.
            "rail.letter" => self.readout.as_ref().map(|readout| readout.letter.clone()),
            "rail.letter_size" => crate::num!(TYPE.title),
            "rail.readout_x" => self.readout.as_ref().and_then(|r| crate::num!(r.x)),
            "rail.readout_y" => self.readout.as_ref().and_then(|r| crate::num!(r.y)),
            "rail.readout_w" => self.readout.as_ref().and_then(|r| crate::num!(r.w)),
            "rail.readout_h" => self.readout.as_ref().and_then(|r| crate::num!(r.h)),
            // The plate's own child box starts at its corner; the document refuses a literal `0`.
            "rail.text_x" | "rail.text_y" => Some("0".to_string()),
            _ => None,
        }
    }

    pub fn flag(&self, path: &str) -> Option<bool> {
        match path {
            "rail.shown" => Some(self.shown),
            "rail.readout" => Some(self.readout.is_some()),
            _ => None,
        }
    }

    pub fn count(&self, collection: &str) -> usize {
        match collection {
            "sections" => self.marks.len(),
            _ => 0,
        }
    }

    pub fn scoped_text(&self, collection: &str, index: usize, path: &str) -> Option<String> {
        if collection != "sections" {
            return None;
        }
        let mark = self.marks.get(index)?;
        match path {
            "section.letter" => Some(mark.letter.clone()),
            "section.x" => Some("0".to_string()),
            "section.y" => crate::num!(mark.top),
            "section.h" => crate::num!(mark.height),
            // The magnifier's numbers: a mark's own type size and ink, both the lens's answers.
            "section.size" => crate::num!(mark.size),
            "section.ink" => Some(mark.ink.to_string()),
            _ => None,
        }
    }

    pub fn scoped_flag(&self, collection: &str, index: usize, path: &str) -> Option<bool> {
        if collection != "sections" {
            return None;
        }
        let mark = self.marks.get(index)?;
        match path {
            "section.active" => Some(mark.active),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_starts_where_the_filed_letter_changes() {
        let names = ["Aphex Twin", "Björk", "Bowie", ":golgatha", "$uicideboy$"];
        let sections = starts(names);
        assert_eq!(
            sections,
            vec![
                Section {
                    letter: "A".into(),
                    start: 0
                },
                Section {
                    letter: "B".into(),
                    start: 1
                },
                // `:` and `$` are one `#` run: the file letter is one boundary, not one per
                // punctuation character (which on this library would be a divider every row).
                Section {
                    letter: "#".into(),
                    start: 3
                },
            ]
        );
        // A digit after the punctuation is the same run, not a new one.
        let sections = starts(["10cc", ":golgatha", "$uicideboy$"]);
        assert_eq!(
            sections,
            vec![Section {
                letter: "#".into(),
                start: 0
            }]
        );
    }

    #[test]
    fn a_letter_that_comes_back_is_a_second_run() {
        // A list sorted by something other than the name — a score, a date — can return to a
        // letter. Each return is a divider, because each is a boundary the reader can see.
        let sections = starts(["Abba", "Bowie", "Alice"]);
        assert_eq!(
            sections,
            vec![
                Section {
                    letter: "A".into(),
                    start: 0
                },
                Section {
                    letter: "B".into(),
                    start: 1
                },
                Section {
                    letter: "A".into(),
                    start: 2
                },
            ]
        );
    }

    #[test]
    fn a_letter_is_the_first_printable_character_upper_cased() {
        assert_eq!(letter("aphex"), "A");
        assert_eq!(letter(" Aphex"), "A");
        assert_eq!(letter("Ärger"), "Ä");
        assert_eq!(letter("10cc"), "1");
        assert_eq!(letter(":golgatha"), ":");
        assert_eq!(letter(""), "#");
        assert_eq!(letter("\u{7}ring"), "#");
    }

    fn sections(names: &[&str]) -> Vec<Section> {
        starts(names.iter().copied())
    }

    fn request<'a>(sections: &'a [Section], first: usize, reveal: bool) -> RailRequest<'a> {
        RailRequest {
            rows_top: 6.0,
            rows_height: 600.0,
            pane_width: 900.0,
            first,
            total: 200,
            viewport: 11.0,
            sections,
            reveal,
            hand: None,
            held: false,
        }
    }

    #[test]
    fn a_rail_is_absent_until_it_is_revealed_or_needed() {
        let sections = sections(&["Abba", "Bowie", "Cher"]);
        assert!(!rail(request(&sections, 0, false)).shown);
        assert!(rail(request(&sections, 0, true)).shown);
        // A list that fits has no rail even when it is hot.
        let mut fits = request(&sections, 0, true);
        fits.total = 5;
        fits.viewport = 11.0;
        assert!(!rail(fits).shown);
        // One letter is not an alphabet.
        assert!(!rail(request(&sections[..1], 0, true)).shown);
    }

    #[test]
    fn the_active_mark_is_the_run_the_window_is_on_and_the_hand_outranks_it() {
        let sections = sections(&["Abba", "Bowie", "Cher"]);
        let placed = rail(request(&sections, 0, true));
        assert_eq!(placed.marks.len(), 3);
        assert!(placed.marks[0].active);
        assert!(!placed.marks[1].active);
        // The window has scrolled into the second run.
        let scrolled = rail(request(&sections, 1, true));
        assert!(scrolled.marks[1].active);
        // A hand on the third letter lights it instead: the reader's aim outranks the window.
        let mut aimed = request(&sections, 1, true);
        aimed.hand = Some(500.0);
        let aimed = rail(aimed);
        assert!(aimed.marks[2].active);
        assert!(!aimed.marks[1].active);
    }

    #[test]
    fn the_rail_sits_left_of_the_bar_and_its_marks_divide_its_height() {
        let sections = sections(&["Abba", "Bowie", "Cher"]);
        let placed = rail(request(&sections, 0, true));
        assert!(placed.x + placed.width < 900.0 - GEOM.bar_inset);
        assert_eq!(placed.marks[0].top, 0.0);
        assert!((placed.marks[1].top - 200.0).abs() < 1e-3);
        assert!((placed.marks[1].height - 200.0).abs() < 1e-3);
        // The last mark ends at the rail's foot.
        let last = placed.marks.last().expect("a mark");
        assert!((last.top + last.height - 600.0).abs() < 1e-3);
    }

    #[test]
    fn a_rail_is_one_mark_per_letter_and_a_returning_letter_keeps_the_first_run() {
        // Twenty-six letters, sixty runs: the rail is the alphabet, not the boundaries.
        let names: Vec<String> = (0..60)
            .map(|index| format!("{}{index}", (b'A' + (index % 26) as u8) as char))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let sections = starts(names);
        let targets = rail_targets(&sections);
        assert_eq!(targets.len(), 26);
        assert_eq!(targets[0], 0);
        // The second `A` run is not a second mark.
        assert_eq!(targets[1], 1);
        let mut placed = request(&sections, 0, true);
        placed.rows_height = 520.0;
        placed.total = 500;
        placed.viewport = 4.0;
        let drawn = rail(placed);
        assert_eq!(drawn.marks.len(), 26);
        // Twenty-six letters over 520 units: every mark has 20 units of its own.
        assert!((drawn.marks[1].top - 20.0).abs() < 1e-3);
        assert!(drawn.marks.iter().any(|mark| mark.letter == "Z"));
    }

    #[test]
    fn the_rail_files_punctuation_digits_and_unknown_scripts_under_one_hash() {
        assert_eq!(rail_letter("$"), "#");
        assert_eq!(rail_letter("1"), "#");
        assert_eq!(rail_letter("Ä"), "#");
        assert_eq!(rail_letter("嘉"), "#");
        assert_eq!(rail_letter("a"), "A");
        assert_eq!(rail_letter("B"), "B");
        // The filing is the same rule without a String, for the row loop's per-name ask.
        assert_eq!(filed("$uicideboy$"), '#');
        assert_eq!(filed("10cc"), '#');
        assert_eq!(filed("aphex"), 'A');
        assert_eq!(filed("Борис"), 'Б');
        let sections = starts(["$uicideboy$", "10cc", "Aphex", "Ärger", "嘉"]);
        let targets = rail_targets(&sections);
        // `$`, `1` and `Ä`/`嘉` are one `#` run and one mark; A keeps its own.
        assert_eq!(targets, vec![0, 1]);
        let rail = rail(request(&sections, 0, true));
        assert_eq!(
            rail.marks
                .iter()
                .map(|mark| mark.letter.as_str())
                .collect::<Vec<_>>(),
            vec!["#", "A"]
        );
    }

    #[test]
    fn a_rail_mark_lands_on_the_nearest_run_of_its_letter() {
        // A listing that walks two shelves: A, B, then A again.
        let sections = starts(["A1", "B1", "A2"]);
        // Marks are #? no — A and B, in order; A is mark 0, B mark 1.
        assert_eq!(sections.len(), 3);
        // In the first A: clicking A top-aligns that run, not the second.
        assert_eq!(rail_landing(&sections, 0, 0), Some(0));
        // In the second A: clicking A top-aligns the run the reader is in.
        assert_eq!(rail_landing(&sections, 0, 2), Some(2));
        // In the first A, clicking B takes the first B after the cursor.
        assert_eq!(rail_landing(&sections, 1, 0), Some(1));
        // Past every B, clicking B falls back to the last one.
        assert_eq!(rail_landing(&sections, 1, 2), Some(1));
        // A mark past the end names nothing.
        assert_eq!(rail_landing(&sections, 9, 0), None);
    }

    #[test]
    fn the_binding_answers_the_rail_and_its_marks() {
        let sections = sections(&["Abba", "Bowie"]);
        let placed = rail(request(&sections, 0, true));
        assert_eq!(placed.flag("rail.shown"), Some(true));
        assert!(placed.text("rail.x").is_some());
        assert_eq!(placed.count("sections"), 2);
        assert_eq!(
            placed.scoped_text("sections", 1, "section.letter"),
            Some("B".to_string())
        );
        assert_eq!(placed.scoped_flag("sections", 1, "section.active"), Some(false));
        assert_eq!(placed.scoped_text("sections", 9, "section.letter"), None);
        // At rest every mark is the rail's own micro type in the faint ink, exactly as before the
        // lens: a rail nobody is touching must not change its type because a hand could touch it.
        assert_eq!(
            placed.scoped_text("sections", 0, "section.size"),
            Some(format!("{}", TYPE.micro))
        );
        assert_eq!(placed.marks[0].size, TYPE.micro);
        assert_eq!(
            placed.scoped_text("sections", 0, "section.ink"),
            Some("accent".into())
        );
        assert_eq!(
            placed.scoped_text("sections", 1, "section.ink"),
            Some("text_faint".into())
        );
        assert_eq!(placed.flag("rail.readout"), Some(false));
        assert_eq!(placed.text("rail.letter"), None);
    }

    #[test]
    fn a_hand_bends_the_column_around_it() {
        let sections = sections(&["Abba", "Bowie", "Cher"]);
        let mut hovers = request(&sections, 0, true);
        hovers.hand = Some(300.0);
        let hovered = rail(hovers);
        // The letter under the hand owns more of the column than it does at rest, and prints
        // bigger; the two away from it give their room up.
        assert!(hovered.marks[1].height > 200.0, "the hand's mark grows");
        assert!(hovered.marks[1].size > TYPE.micro, "and prints bigger");
        assert!(hovered.marks[0].height < 200.0);
        assert!(hovered.marks[2].height < 200.0);
        // The slots still cover the column end to end, and never overlap.
        assert!((hovered.marks[0].top - 0.0).abs() < 1e-3);
        let last = hovered.marks.last().expect("the last mark");
        assert!((last.top + last.height - 600.0).abs() < 1e-3);
        for pair in hovered.marks.windows(2) {
            assert!((pair[0].top + pair[0].height - pair[1].top).abs() < 1e-3);
        }
        // The ink says where the hand is: the accent on its letter, one step down beside it.
        assert_eq!(hovered.marks[1].ink, "accent");
        assert_eq!(hovered.marks[0].ink, "text");
        assert_eq!(hovered.marks[2].ink, "text");
        // A hold magnifies harder than a hover and keeps the same letter under the hand.
        let mut holds = request(&sections, 0, true);
        holds.hand = Some(300.0);
        holds.held = true;
        let held = rail(holds);
        assert!(held.marks[1].height > hovered.marks[1].height);
        assert_eq!(held.marks[1].letter, hovered.marks[1].letter);
        // A hand on the rail does not change the letters, only their room.
        let letters: Vec<&str> = held.marks.iter().map(|mark| mark.letter.as_str()).collect();
        assert_eq!(letters, vec!["A", "B", "C"]);
        assert!(held.marks[0].top >= 0.0);
    }

    #[test]
    fn a_hand_past_an_end_keeps_the_alphabet_and_the_column_gives() {
        let sections = sections(&["Abba", "Bowie", "Cher"]);
        let mut above = request(&sections, 0, true);
        above.hand = Some(-40.0);
        let pulled = rail(above);
        // The first letter is still the letter the hand is on...
        assert_eq!(pulled.marks[0].ink, "accent");
        assert_eq!(hand_mark(3, -40.0 / 600.0, false), 0);
        // ...the column has followed the hand part of the way, and no further than its cap.
        assert!(pulled.marks[0].top < 0.0);
        assert!(pulled.marks[0].top > -20.0);
        let mut far = request(&sections, 0, true);
        far.hand = Some(-4000.0);
        let far = rail(far);
        assert!((far.marks[0].top - (-600.0 * LENS_RUBBER_MAX)).abs() < 1e-3);
        // Below the rail the same rule, mirrored: the last letter holds, the column follows down.
        let mut below = request(&sections, 0, true);
        below.hand = Some(640.0);
        let below = rail(below);
        assert_eq!(below.marks[2].ink, "accent");
        assert_eq!(hand_mark(3, 640.0 / 600.0, true), 2);
        assert!(below.marks[0].top > 0.0);
    }

    #[test]
    fn a_hold_reads_the_letter_out_and_a_hover_does_not() {
        let sections = sections(&["Abba", "Bowie", "Cher"]);
        let mut hover = request(&sections, 0, true);
        hover.hand = Some(500.0);
        let hover = rail(hover);
        assert!(hover.readout.is_none(), "a hover only bends the column");
        assert_eq!(hover.flag("rail.readout"), Some(false));
        let mut hold = request(&sections, 0, true);
        hold.hand = Some(500.0);
        hold.held = true;
        let hold = rail(hold);
        let readout = hold.readout.as_ref().expect("a hold reads the letter out");
        assert_eq!(readout.letter, "C");
        assert_eq!(hold.text("rail.letter"), Some("C".to_string()));
        assert_eq!(hold.flag("rail.readout"), Some(true));
        // The plate is a lens *over* the column: wider than the strip and centred on it, so the
        // letter reads once instead of a second copy beside the rail's own small glyph.
        assert!(readout.w > hold.width);
        assert!(readout.x <= hold.x);
        assert!(readout.x + readout.w >= hold.x + hold.width);
        assert!((readout.x + readout.w * 0.5 - (hold.x + hold.width * 0.5)).abs() < 1e-3);
        assert!(readout.y >= hold.top - 1e-3);
        assert!(readout.y + readout.h <= hold.top + hold.height + 1e-3);
        assert_eq!(hold.text("rail.letter_size"), Some(format!("{}", TYPE.title)));
    }

    #[test]
    fn the_letter_a_tap_lands_on_is_the_letter_the_column_draws_under_the_hand() {
        // 26 marks over 600 units: a hand anywhere must resolve to the mark whose slot the bend
        // gives it, or a tap and the drawn column would disagree by one letter.
        let names: Vec<String> = (0..26)
            .map(|index| format!("{}{index}", (b'A' + index as u8) as char))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let sections = starts(names);
        for step in 0..=40 {
            let hand = step as f32 * 15.0;
            let mut held = request(&sections, 0, true);
            held.hand = Some(hand);
            held.held = true;
            let placed = rail(held);
            let mark = hand_mark(26, hand / 600.0, true);
            let drawn = placed
                .marks
                .iter()
                .position(|mark| mark.ink == "accent")
                .expect("the hand's mark");
            assert_eq!(mark, drawn, "at hand {hand}: the pointer and the column agree");
            // And the letter is inside the slot that contains the hand.
            let slot = &placed.marks[mark];
            let at = (hand / 600.0).clamp(0.0, 1.0) * 600.0;
            assert!(at >= slot.top - 1e-3 && at <= slot.top + slot.height + 1e-3);
        }
    }
}
