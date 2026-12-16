// SPDX-License-Identifier: MPL-2.0
//! What the last frame actually painted, as text.
//!
//! The state dump answers "what does the app think"; this answers "what did it draw". They are
//! deliberately different questions, because the interesting bugs live between them: a title that
//! the layout thought it had room for and the rasteriser truncated, a caption drawn in the wrong
//! ink, a line that only fits because the pane clipped it. A test that asserts on the model can
//! never see any of those; a test that asserts on pixels sees them but cannot name them.
//!
//! So the renderer keeps one record per text run, taken at the single point every string goes
//! through (`Fonts::layout_line`), *after* the truncation — the string recorded is the string
//! rasterised, not the one the caller asked for. Recording is off unless `AURORA_PAINTED` is set,
//! so a normal frame pays one atomic load per text run and nothing else.
//!
//! The dump is JSON Lines: one object per run, in paint order. Order is the contract — the last
//! line drawn over a rect is the one a reader sees — so a check can say "the title of the row is
//! the text that survived", not merely "some text with that prefix exists".

use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

/// One painted text run, in logical units.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    /// What this run *is*, for the checks that care about one element and not about "some text
    /// that looks like a title": `row.title`, `now.track`, `queue.header`. `None` when the caller
    /// drew a line without naming it — the dump then carries no `id` key at all, so a frame that
    /// names nothing produces exactly the bytes it produced before ids existed.
    pub id: Option<&'static str>,
    /// The string that was rasterised — after `fit`/`fit_middle`, so a truncated title appears
    /// here exactly as the user reads it on screen.
    pub text: String,
    /// Left edge of the layout origin.
    pub x: f32,
    /// Top of the line box the run was laid out against.
    pub y: f32,
    /// Width of the longest line the shaper produced, in logical units.
    pub w: f32,
    /// Requested type size in logical units (the atlas quantises the ppem, the layout does not).
    pub size: f32,
    /// Which face the run was set in, by the name the design uses.
    pub face: &'static str,
    /// Whether the run was shaped one weight louder than the frame — the document's
    /// `weight="bold"`. The dump writes the key only when it is set, so every run that did not ask
    /// keeps the bytes it always wrote.
    pub bold: bool,
    /// Where the run's baseline actually landed, in logical units. The tree gives a label a box;
    /// this says which line the glyphs stand on inside it, which is the only way a check can ask
    /// "is the ink optically centred" without guessing at font metrics from pixels.
    pub baseline: f32,
    /// The height of a capital letter in this face and size: the top of the box the eye reads.
    pub cap: f32,
    /// The ink, in the theme's linear-light RGBA.
    pub ink: [f32; 4],
    /// How far the line was turned, in radians around its layout origin. Zero for every horizontal
    /// run; a matrix's column headers are the first lines set up the page.
    pub angle: f32,
    /// The scissor in force when the run was pushed, logical units. `None` means the run could
    /// paint anywhere — anything that crosses a pane edge is invisible on screen and this is what
    /// makes that visible to a check.
    pub clip: Option<[f32; 4]>,
    /// The box the line was *centred in*: `(y, h)` of the exact, unsnapped rect the renderer was
    /// given. `None` for a caller that centres nothing (a panel's line, drawn at its own y).
    ///
    /// The tree's rect is the snapped one — the box the hit test and the plates use — and it can
    /// differ from the exact one by half a pixel at each edge. A check comparing a baseline placed
    /// in the exact box against the snapped box reads that half pixel as a line that is not
    /// centred, which is a defect of the measurement and not of the frame.
    pub box_yh: Option<[f32; 2]>,
}

/// A painted shape worth naming: a rail, a plate, a rule. Text alone cannot carry a claim like
/// "this row wears the accent" — the accent of a playing row lives on its rail, not in its title —
/// so the same record keeps the boxes and inks of the shapes a check needs to point at.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub id: &'static str,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub ink: [f32; 4],
    /// True when the shape is *anchored* rather than centred: a rail hangs off the edge of its
    /// plate and a set of playing bars breathes from the plate's middle, so "is this ink centred in
    /// its box" is not the question they answer. The flag is the drawing saying so, because a check
    /// that had to infer it from the shape's size would be guessing.
    pub anchored: bool,
}

static RUNS: Mutex<Vec<Text>> = Mutex::new(Vec::new());
static SHAPES: Mutex<Vec<Shape>> = Mutex::new(Vec::new());

/// Record one named shape. Same gate as a text run: nothing is kept unless `AURORA_PAINTED` is set.
pub fn shape(shape: Shape) {
    if !enabled() {
        return;
    }
    if let Ok(mut shapes) = SHAPES.lock() {
        shapes.push(shape);
    }
}

thread_local! {
    /// The exact box in force, for the runs drawn inside it: `(y, h)` or nothing.
    static CURRENT_BOX: RefCell<Vec<(f32, f32)>> = const { RefCell::new(Vec::new()) };
    /// The name in force while a group of primitives is pushed. A stack, not a slot, so a named
    /// run may contain another named run (a row's title inside a named row) and the inner name
    /// wins without the outer one having to remember it.
    static CURRENT_ID: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

/// Name everything drawn inside `f` — the hook a draw function uses to say "this is the row's
/// title" without threading a name through every helper it calls.
pub fn with_id<R>(id: &'static str, f: impl FnOnce() -> R) -> R {
    if !enabled() {
        return f();
    }
    CURRENT_ID.with(|stack| stack.borrow_mut().push(id));
    struct Pop;
    impl Drop for Pop {
        fn drop(&mut self) {
            CURRENT_ID.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }
    let _pop = Pop;
    f()
}

/// The innermost name in force, if any.
pub fn current_id() -> Option<&'static str> {
    CURRENT_ID.with(|stack| stack.borrow().last().copied())
}

/// Say which exact box the lines drawn inside `f` are being centred in.
pub fn with_box<R>(y: f32, h: f32, f: impl FnOnce() -> R) -> R {
    if !enabled() {
        return f();
    }
    CURRENT_BOX.with(|stack| stack.borrow_mut().push((y, h)));
    struct Pop;
    impl Drop for Pop {
        fn drop(&mut self) {
            CURRENT_BOX.with(|stack| {
                stack.borrow_mut().pop();
            });
        }
    }
    let _pop = Pop;
    f()
}

/// The innermost box in force, if any.
pub fn current_box() -> Option<[f32; 2]> {
    CURRENT_BOX.with(|stack| stack.borrow().last().map(|(y, h)| [*y, *h]))
}

/// Test hook: `0` follows the environment, `1` forces on, `2` forces off. Without it the gate
/// caches the environment in a `OnceLock`, and a test that wants recording on would pass or fail
/// depending on which test ran first in the same process.
static OVERRIDE: AtomicU8 = AtomicU8::new(0);

pub fn enabled() -> bool {
    match OVERRIDE.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("AURORA_PAINTED").is_ok())
}

/// Test hook: force recording on or off for the rest of the process; `None` returns to the
/// environment. The environment is cached in a `OnceLock`, so without this a test that wants
/// recording on would pass or fail depending on which test ran first in the same process.
#[cfg(test)]
pub fn force(on: Option<bool>) {
    OVERRIDE.store(
        match on {
            Some(true) => 1,
            Some(false) => 2,
            None => 0,
        },
        Ordering::Relaxed,
    );
}

/// Record one run. Called from `Fonts::layout_line` for every line the frame paints.
pub fn text(run: Text) {
    if !enabled() {
        return;
    }
    if let Ok(mut runs) = RUNS.lock() {
        runs.push(run);
    }
}

/// How many runs the last frame recorded — the number a smoke check reads.
pub fn count() -> usize {
    RUNS.lock().map(|runs| runs.len()).unwrap_or(0)
}

/// Forget the recorded runs. Called at the start of a frame when recording is on, so the dump
/// describes one frame rather than the whole run.
pub fn reset() {
    if let Ok(mut runs) = RUNS.lock() {
        runs.clear();
    }
    if let Ok(mut shapes) = SHAPES.lock() {
        shapes.clear();
    }
}

/// Take the runs recorded so far, leaving the buffer empty (tests and one-shot dumps).
pub fn take() -> Vec<Text> {
    RUNS.lock()
        .map(|mut runs| std::mem::take(&mut *runs))
        .unwrap_or_default()
}

/// Drop the recorded runs without serialising them.
///
/// A capture has one frame that matters — the shot. The dump used to format and write the runs of
/// every frame before it, which was most of the cost of a scene run; the record that lands is still
/// the one the PPM shows.
pub fn discard() {
    let _ = take();
    if let Ok(mut shapes) = SHAPES.lock() {
        shapes.clear();
    }
}

/// Write the recorded runs as JSON Lines, in paint order, then the shapes (which carry
/// `"shape":true` so a reader can tell the two apart without a second file).
pub fn dump(path: &str) -> std::io::Result<()> {
    let runs = take();
    let shapes = SHAPES
        .lock()
        .map(|mut v| std::mem::take(&mut *v))
        .unwrap_or_default();
    let mut out = String::new();
    for run in &runs {
        let mut j = crate::json::Obj::new();
        if let Some(id) = run.id {
            j.str("id", id);
        }
        j.str("text", &run.text)
            .num("x", format!("{:.2}", run.x))
            .num("y", format!("{:.2}", run.y))
            .num("w", format!("{:.2}", run.w))
            .num("size", format!("{:.2}", run.size))
            .num("baseline", format!("{:.2}", run.baseline))
            .num("cap", format!("{:.2}", run.cap))
            .str("face", run.face)
            .str(
                "ink",
                &format!(
                    "{:.3},{:.3},{:.3},{:.3}",
                    run.ink[0], run.ink[1], run.ink[2], run.ink[3]
                ),
            );
        // The one key that is written only when it is true: a frame whose runs are all the frame's
        // own weight writes exactly the bytes it wrote before the attribute existed.
        if run.bold {
            j.bool("bold", true);
        }
        if run.angle != 0.0 {
            j.num("angle", format!("{:.3}", run.angle));
        }
        match run.clip {
            // A real JSON array, so a reader never has to know that four numbers were once joined
            // with commas; `null` when nothing clipped the run.
            Some([x, y, w, h]) => {
                j.raw("clip", &format!("[{x:.2},{y:.2},{w:.2},{h:.2}]"));
            }
            None => {
                j.raw("clip", "null");
            }
        }
        match run.box_yh {
            Some([y, h]) => {
                j.raw("box", &format!("[{y:.2},{h:.2}]"));
            }
            None => {}
        }
        out.push_str(&j.finish());
        out.push('\n');
    }
    for shape in &shapes {
        let mut j = crate::json::Obj::new();
        j.str("id", shape.id)
            .bool("shape", true)
            .num("x", format!("{:.2}", shape.x))
            .num("y", format!("{:.2}", shape.y))
            .num("w", format!("{:.2}", shape.w))
            .num("h", format!("{:.2}", shape.h))
            .bool("anchored", shape.anchored)
            .str(
                "ink",
                &format!(
                    "{:.3},{:.3},{:.3},{:.3}",
                    shape.ink[0], shape.ink[1], shape.ink[2], shape.ink[3]
                ),
            );
        out.push_str(&j.finish());
        out.push('\n');
    }
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recorder is process-global: the serial lock and the `Recorder` drop keep each test's
    /// forced-on window, buffer and names to itself.
    static SERIAL: Mutex<()> = Mutex::new(());

    struct Recorder(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl Drop for Recorder {
        fn drop(&mut self) {
            force(None);
            reset();
        }
    }

    fn recorder() -> Recorder {
        let guard = SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        reset();
        force(Some(true));
        Recorder(guard)
    }

    fn run(id: Option<&'static str>, text: &str) -> Text {
        Text {
            id,
            text: text.to_string(),
            x: 1.0,
            y: 2.0,
            w: 3.0,
            size: 4.0,
            face: "ui-medium",
            bold: false,
            baseline: 5.0,
            cap: 6.0,
            ink: [0.1, 0.2, 0.3, 1.0],
            angle: 0.0,
            clip: None,
            box_yh: None,
        }
    }

    #[test]
    fn the_recorder_keeps_paint_order_and_take_empties_it() {
        let _recorder = recorder();
        text(run(Some("row.title"), "one"));
        text(run(None, "two"));
        assert_eq!(count(), 2);
        let taken = take();
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[0].id, Some("row.title"));
        assert_eq!(taken[1].id, None);
        assert_eq!(count(), 0, "take leaves the buffer empty");
        // Off, a run is not recorded at all.
        force(Some(false));
        text(run(Some("x"), "ignored"));
        assert_eq!(count(), 0);
        force(Some(true));
    }

    #[test]
    fn names_and_boxes_nest_and_unwind() {
        let _recorder = recorder();
        assert_eq!(current_id(), None);
        with_id("outer", || {
            assert_eq!(current_id(), Some("outer"));
            with_id("inner", || assert_eq!(current_id(), Some("inner")));
            assert_eq!(current_id(), Some("outer"), "the inner name popped");
            with_box(10.0, 20.0, || {
                assert_eq!(current_box(), Some([10.0, 20.0]));
                with_box(30.0, 40.0, || assert_eq!(current_box(), Some([30.0, 40.0])));
                assert_eq!(current_box(), Some([10.0, 20.0]));
            });
            assert_eq!(current_box(), None);
        });
        assert_eq!(current_id(), None, "the outer name popped");
    }

    #[test]
    fn the_dump_is_json_lines_in_paint_order_shapes_last() {
        let _recorder = recorder();
        text(run(Some("row.title"), "Hello \"world\""));
        text(run(None, "plain"));
        shape(Shape {
            id: "row.rail",
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
            ink: [0.0, 0.5, 1.0, 1.0],
            anchored: true,
        });
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("aurora-painted-{stamp}"));
        dump(&path.to_string_lossy()).expect("the dump");
        let body = std::fs::read_to_string(&path).expect("the dump file");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 3, "{body}");
        assert!(lines[0].contains("\"id\":\"row.title\""), "{}", lines[0]);
        assert!(
            lines[0].contains("\"text\":\"Hello \\\"world\\\"\""),
            "the text is escaped: {}",
            lines[0]
        );
        assert!(lines[0].contains("\"clip\":null"), "{}", lines[0]);
        assert!(
            !lines[1].contains("\"id\":"),
            "an unnamed run carries no id key: {}",
            lines[1]
        );
        assert!(
            lines[2].contains("\"shape\":true") && lines[2].contains("\"id\":\"row.rail\""),
            "{}",
            lines[2]
        );
        assert!(lines[2].contains("\"anchored\":true"), "{}", lines[2]);
        assert_eq!(count(), 0, "the dump took the runs");
        let _ = std::fs::remove_file(&path);
    }
}
