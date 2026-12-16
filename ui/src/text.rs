// SPDX-License-Identifier: MPL-2.0
//! Text shaping (cosmic-text) and glyph rasterisation into a CPU-side alpha atlas.
//!
//! The design prefers Iosevka when the host's database provides it. A host that needs exact faces
//! supplies them through `Fonts::from_files` or `Fonts::from_sources`; `Fonts::new` uses the system
//! database instead of searching for a private per-user installation. The remaining families are
//! the fallback chain for every script the main face has no glyph for.
//!
//! Shaping is cosmic-text's job (buffer, fallback chain, metrics — it shapes with rustybuzz,
//! the HarfBuzz port). There is no C harfbuzz in this build, and that is a choice rather than an
//! oversight: cosmic-text owns the shaper and has no way to hand it over, so a second one would
//! be a `harfbuzz_rs` dependency with another native pkg-config chain — bought for a feature set
//! this UI does not use. The frame is one monospaced
//! family for Latin, Cyrillic and Greek; CJK, Arabic, Hebrew, Devanagari and Thai are drawn by the
//! host's faces through that fallback chain. `fallback_spans` is the one thing the chain cannot
//! do by itself: cosmic-text 0.14 only offers fallback faces of the *requested* weight, and the
//! frame is set in MEDIUM where the script faces are 400.
//!
//! Rasterisation is **FreeType's**, not swash's. The glyph is loaded with `FT_LOAD_TARGET_LIGHT`
//! (the light hinting Pango and GTK use) at a *whole* device ppem, with no subpixel phase and no
//! `FT_Set_Transform`: `layout_line` places the bitmap at an integer device origin, so it lands
//! 1:1 on the surface while the advance stays the layout's exact fractional one (the two rules
//! live there). `AURORA_TEXT_HINT=0` turns hinting off.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(feature = "freetype")]
use std::sync::OnceLock;

use cosmic_text::fontdb;
// The database half of `Fonts` crosses threads (`Fonts::system` / `from_system`), so the type is
// named by a host that builds it on one: re-exported rather than left for a second dependency
// declaration in a binary that only ever passes it along.
pub use cosmic_text::FontSystem;
use cosmic_text::{Attrs, Buffer, Family, Font, Metrics, Shaping, Stretch, Style, Weight, Wrap};
#[cfg(feature = "freetype")]
use freetype::face::{Face as FtFace, LoadFlag};
#[cfg(feature = "freetype")]
use freetype::Library as FtLibrary;
// The fit cuts on grapheme boundaries: a combining mark stays with its base, and a virama stays
// with the consonant it deadens (the trailing one is dropped by `trim_dangling_virama`).
use unicode_segmentation::UnicodeSegmentation;
// `TT_LOAD_TARGET_LIGHT` is the hinting mode Pango uses; freetype-rs keeps the load targets in
// the `ffi` module as raw flags rather than as a typed enum.
#[cfg(feature = "freetype")]
const LOAD_TARGET_LIGHT: i32 = 1 << 16;

use crate::scene::{Atlas, DrawList};
use crate::theme::Face;

/// One rasterised glyph: its coverage bitmap and where its origin sits relative to the pen.
struct Bitmap {
    w: u32,
    h: u32,
    left: i32,
    top: i32,
    data: Vec<u8>,
}

/// Whether glyphs are grid-fitted. On, stems snap to whole pixels, which is what makes 11–18 px
/// text crisp — and what makes it heavier than the outline it came from. Off, the outline keeps
/// its fractional stem widths and small text goes grey. `AURORA_TEXT_HINT=0|1` overrides it, so
/// one capture can be taken both ways.
#[cfg(feature = "freetype")]
fn hinted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("AURORA_TEXT_HINT")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// The weight the whole frame is set in. Iosevka carries three; the UI uses **one**.
///
/// The owner asked for one weight, "about medium": a row's title, a caption and a numeral already
/// say what they are by their size and their ink, and a second weight on top of that only made the
/// rows shout over the ones beside them. So a [`Face`] names a **role** and no longer a loudness —
/// `UiRegular`, `UiMedium` and `UiSemiBold` are the same pixels — and this constant is the one
/// place the frame's weight is written down. The single step left is the skin's: `Theme::bold`
/// (`Fonts::set_bold`) moves every run to `BOLD` together, which is what `vivid` asks for.
const FRAME_WEIGHT: Weight = Weight::MEDIUM;

/// The coverage gamma of a bold run. The frame's 2.2 is tuned for the Medium face; a Bold run
/// carries more ink in the bitmap, so its antialiasing reaches the eye a step softer. The value
/// rides in the glyph vertex and the text shader prefers it over the frame's uniform, which is
/// what lets a second weight be tuned without moving a single box.
const BOLD_GAMMA: f32 = 2.0;

/// The weight a run is drawn in: the frame's one weight, moved to Bold by the skin, and the
/// symbols left where they are.
///
/// Split out of `Fonts::attrs` so the rule is one readable function instead of a table inside a
/// shaping call. A measurement cannot stand in for it: Iosevka is monospaced, so a heavier run has
/// the same advance and a test that compared two widths would pass whatever this returned.
fn frame_weight(face: Face, bold: bool) -> Weight {
    match face {
        // An icon is a shape, not a sentence: the symbols keep the outline's own weight.
        Face::Symbols => Weight::NORMAL,
        _ if bold => Weight::BOLD,
        _ => FRAME_WEIGHT,
    }
}

/// Add the host's font directories to a database that has none of them; returns the faces added.
///
/// `FontSystem::new_with_fonts` gets the system faces from fontdb, but on Linux fontdb reaches
/// them through its own `fontconfig` feature alone. A build without that feature (the crate's
/// `--no-default-features`, which is how the phone and the Windows cross build are built) scans a
/// fixed `/usr/share/fonts` list instead, and on a host whose fonts live in a package store that
/// list is empty: `/etc/fonts/fonts.conf` names them, and only the config knows where they are.
/// NixOS is exactly that host. The dirs are read from the same files fontconfig reads, and only
/// those that no face in the database comes from are loaded, so a build that already has the
/// system fonts pays a `read_dir` and a scan of the face list and does not load a second copy.
fn add_system_dirs(db: &mut fontdb::Database) -> usize {
    let dirs = fontconfig_dirs();
    if dirs.is_empty() {
        return 0;
    }
    let missing: Vec<PathBuf> = dirs
        .into_iter()
        .filter(|dir| dir.is_dir() && !db.faces().any(|face| face_from(face, dir)))
        .collect();
    if missing.is_empty() {
        return 0;
    }
    let before = db.faces().count();
    for dir in &missing {
        db.load_fonts_dir(dir);
    }
    db.faces().count() - before
}

/// Whether a database face was read from `dir`.
fn face_from(face: &fontdb::FaceInfo, dir: &Path) -> bool {
    match &face.source {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => path.starts_with(dir),
        fontdb::Source::Binary(_) => false,
    }
}

/// The font directories the host's fontconfig configuration names.
///
/// `fonts.conf` and `local.conf` are read, and every file in `conf.d` — the directory
/// `fonts.conf` includes, which is where a distribution puts its own `<dir>` list (NixOS writes all
/// of a host's fonts into `conf.d/00-nixos-cache.conf`). Only a plain absolute `<dir>` is taken: an
/// attribute'd or `~`-prefixed one is fontconfig's business, and a host that uses those is a host
/// whose fonts fontdb's own scan already covers. Comments are not parsed, so a `<dir>` inside one
/// would be added; fontconfig's own generated configs do not put them there.
fn fontconfig_dirs() -> Vec<PathBuf> {
    let mut files = vec![
        PathBuf::from("/etc/fonts/fonts.conf"),
        PathBuf::from("/etc/fonts/local.conf"),
    ];
    if let Ok(entries) = std::fs::read_dir("/etc/fonts/conf.d") {
        let mut confs: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect();
        confs.sort();
        files.extend(confs);
    }
    let mut dirs = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for rest in text.split("<dir>").skip(1) {
            let Some(end) = rest.find("</dir>") else {
                continue;
            };
            let path = rest[..end].trim();
            if path.starts_with('/') {
                dirs.push(PathBuf::from(path));
            }
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// The line as spans the shaper can take: characters the frame's own face maps stay at the frame's
/// weight, and a run it does not map is asked for at `Weight::NORMAL`.
///
/// The weight is the whole point. cosmic-text 0.14's fallback iterator only offers faces whose
/// weight equals the requested one (`FontFallbackIter::next_item`, `font_weight_diff == 0`), and
/// the script lists it consults — "Noto Sans Arabic", "Noto Sans CJK SC", "DejaVu Sans" — name
/// faces at 400 (Noto's CJK collection reports 100 here, its text faces 400). The frame is set in
/// `MEDIUM`, so without this split a CJK or Arabic run never meets a script fallback at all: the
/// iterator walks past every Noto and stops at the broadest weight-500 face the host happens to
/// carry (Code2000 on this machine, `.notdef`/a random face where there is none). Asked for at
/// NORMAL, the same run gets exactly the face the script list names, which is what the chain was
/// written for. Latin, Cyrillic and Greek are in Iosevka at every weight and are never split.
///
/// `None` means the whole line is the frame's own face at the frame's weight — the one-span path,
/// untouched. The split is on `char` boundaries, so a combining mark that only a fallback face has
/// would leave its base; interface strings are words and symbols, and the same boundary is what
/// the shaper's own span list uses.
fn fallback_spans<'t>(
    text: &'t str,
    main: &Font,
    attrs: &Attrs<'static>,
) -> Option<Vec<(&'t str, Attrs<'static>)>> {
    let covers = |ch: char| main.rustybuzz().glyph_index(ch).is_some();
    let first = text.chars().next()?;
    if text.chars().all(covers) {
        return None;
    }
    let normal = attrs.clone().weight(Weight::NORMAL);
    let mut spans: Vec<(&'t str, Attrs<'static>)> = Vec::new();
    let mut start = 0;
    let mut covered = covers(first);
    for (index, ch) in text.char_indices().skip(1) {
        let now = covers(ch);
        if now != covered {
            let span_attrs = if covered { attrs.clone() } else { normal.clone() };
            spans.push((&text[start..index], span_attrs));
            start = index;
            covered = now;
        }
    }
    let span_attrs = if covered { attrs.clone() } else { normal };
    spans.push((&text[start..], span_attrs));
    Some(spans)
}

#[derive(Clone, Copy, Default)]
struct GlyphPlacement {
    uv: Option<[f32; 4]>,
    w: u32,
    h: u32,
    left: i32,
    top: i32,
}

/// Glyph identity plus the whole-pixel size it was rasterised at. There is no subpixel phase in
/// the key because there is no subpixel phase: a glyph is drawn at a whole device pixel, so one
/// bitmap serves every occurrence at that size.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    font: fontdb::ID,
    glyph: u16,
    ppem_bits: u32,
}

pub struct Fonts {
    pub font_system: FontSystem,
    /// The family the loaded set actually has: `Iosevka` when the host supplied it, otherwise the
    /// first family whose frame face covers basic Latin, or the first family if none does. A host
    /// that hands over bundled or system faces must not keep asking for a name that is not there.
    ///
    /// Leaked on purpose: it is one short family name per `Fonts`, and `Attrs` borrows it for the
    /// shaping call while the font system is borrowed mutably beside it — a `String` here would be
    /// a self-borrow the compiler refuses, and a reference-counted copy per shaped line would pay
    /// for a name that never changes.
    family: Option<&'static str>,
    /// The face of `family` the frame is set in: the first match at [`FRAME_WEIGHT`] in
    /// cosmic-text's own order (weight distance, then id, Normal style and stretch). Its cmap is
    /// what [`fallback_spans`] asks whether the frame can draw a character at all; the face itself
    /// is loaded by the shaper, so nothing is kept here but the id.
    main_id: Option<fontdb::ID>,
    pub atlas: Atlas,
    /// Bumped whenever new glyphs were added to the atlas, so the GPU copy can be refreshed.
    pub atlas_dirty: bool,
    /// Set the frame's one weight to Bold instead of Medium: the alternative `vivid` theme asks for
    /// a bolder frame, and the weight belongs to the shaping options so the measure pass and the
    /// render pass agree. See [`FRAME_WEIGHT`] for why there is only one.
    bold: bool,
    /// The closest available weights to the design's Medium and Bold, resolved once per family.
    regular_weight: Weight,
    bold_weight: Weight,
    /// GlyphKey -> atlas rect + placement. Without this the atlas would be re-filled every
    /// frame and would fill up (and then stop drawing text entirely) within seconds.
    /// Placements are kept in *physical* pixels, exactly as the atlas stores them.
    glyph_cache: HashMap<GlyphKey, GlyphPlacement>,
    /// Cap metrics per (type size, face, bold), for the optical centring in `cap_metrics`.
    cap_cache: HashMap<(u32, &'static str, bool), (f32, f32)>,
    /// Shaped lines, one per [`RunKey`] — the text, its size, its face and its weight.
    ///
    /// Both questions the renderer asks about a label on **every frame** — how wide is it
    /// ([`Self::measure`]) and where do its glyphs go ([`Self::layout_line`]) — used to rebuild the
    /// same `Buffer` from scratch, and shaping one 20-character label costs 65–145 µs: 26 ms for a
    /// frame's 150 labels, more than a 60 Hz frame's whole budget. The text of a row changes when
    /// the row changes, not when a frame is drawn, so the shaped run is kept and both questions read
    /// it. Dropped when a face's meaning moves (`set_bold`) or the surface scale does.
    shaped: HashMap<RunKey, Buffer>,
    /// Ink metrics per (glyph, size, face, bold), for `glyph_optical_y`. An icon is *one* glyph, and
    /// unlike a line of type its ink box is not the cap box: a note's stem, a square's edge and a
    /// dot's centre are three different shapes in three different places inside one em box, so a
    /// row of marks centred by the em box is a row of marks at three different heights.
    ink_cache: HashMap<(char, u32, &'static str, bool), (f32, f32, f32)>,
    /// FreeType, one face per registered font. Only the render thread rasterises, so a single
    /// library is enough; faces are opened from the same bytes `fontdb` handed out.
    #[cfg(feature = "freetype")]
    ft: FtLibrary,
    #[cfg(feature = "freetype")]
    faces: HashMap<fontdb::ID, FtFace>,
    /// The pure-Rust rasteriser a phone build uses instead: cosmic-text already shapes with
    /// swash, so the mask is one `Scaler` away and the cdylib links no native font library.
    #[cfg(not(feature = "freetype"))]
    swash: cosmic_text::SwashCache,
    /// Device pixels per logical unit. Glyphs are rasterised at `size * scale` and drawn at
    /// whole-pixel origins, so text is crisp at 1x, 2x and every fractional scale in between.
    scale: f32,
}

/// The design's name for a face, for the painted-run record.
/// The identity of a shaped line: the text, the type size (bits, so a NaN size is its own entry
/// rather than a panic in a hash map), the face, and **the weight** — a run set one step louder is
/// shaped into its own advance and its own atlas glyphs, so the two weights cannot share an entry.
type RunKey = (Box<str>, u32, &'static str, bool);

fn shaped_key(text: &str, size: f32, face: Face, bold: bool) -> RunKey {
    (Box::from(text), size.to_bits(), face_name(face), bold)
}

fn face_name(face: Face) -> &'static str {
    match face {
        Face::UiRegular => "ui-regular",
        Face::UiMedium => "ui-medium",
        Face::UiSemiBold => "ui-semibold",
        Face::Mono => "mono",
        Face::MonoMedium => "mono-medium",
        Face::Symbols => "symbols",
    }
}

/// The char offsets a fitted slice may start or end at: one per grapheme boundary, plus the end.
fn grapheme_bounds(chars: &[char]) -> Vec<usize> {
    let text: String = chars.iter().collect();
    let mut bounds = Vec::with_capacity(chars.len() + 1);
    let mut at = 0;
    for grapheme in text.graphemes(true) {
        bounds.push(at);
        at += grapheme.chars().count();
    }
    bounds.push(at);
    bounds
}

/// The last boundary at or before `at` (0 when `at` is inside the first cluster).
fn floor_bound(bounds: &[usize], at: usize) -> usize {
    match bounds.binary_search(&at) {
        Ok(index) => bounds[index],
        Err(index) => bounds[index.saturating_sub(1)],
    }
}

/// The first boundary at or after `at` (the end when `at` is past it).
fn ceil_bound(bounds: &[usize], at: usize) -> usize {
    let index = bounds.partition_point(|bound| *bound < at);
    bounds
        .get(index)
        .copied()
        .unwrap_or_else(|| *bounds.last().unwrap_or(&0))
}

/// The Unicode viramas and joiners a cut must not end on: a dead consonant before the ellipsis
/// reads as a broken syllable. Modern Indic scripts, Thai, Lao, Myanmar, Khmer and Tibetan are
/// listed; a script this build does not carry has no catalog to fit.
fn is_virama_or_joiner(ch: char) -> bool {
    matches!(
        ch as u32,
        0x094D
            | 0x09CD
            | 0x0A4D
            | 0x0ACD
            | 0x0B4D
            | 0x0BCD
            | 0x0C4D
            | 0x0CCD
            | 0x0D3B
            | 0x0D3C
            | 0x0D4D
            | 0x0DCA
            | 0x0E3A
            | 0x0EBA
            | 0x0F84
            | 0x1039
            | 0x103A
            | 0x1714
            | 0x1734
            | 0x17D2
            | 0x1A60
            | 0x1B44
            | 0x1BAA
            | 0x1BAB
            | 0xA806
            | 0xA82C
            | 0xA8C4
            | 0xA953
            | 0xA9C0
            | 0xAAF6
            | 0xABED
            | 0x10A3F
            | 0x11046
            | 0x11070
            | 0x11133
            | 0x111C0
            | 0x11235
            | 0x112EA
            | 0x1134D
            | 0x11442
            | 0x11446
            | 0x114C2
            | 0x115BF
            | 0x1163F
            | 0x116B6
            | 0x1172B
            | 0x11839
            | 0x1193D
            | 0x119E0
            | 0x11A34
            | 0x11A47
            | 0x11A99
            | 0x11C3F
            | 0x11D44
            | 0x11D45
            | 0x11D97
            | 0x200C
            | 0x200D
    )
}

/// Drop a trailing cluster whose last character is a virama or joiner, then re-attach the
/// ellipsis: `हिन्…` becomes `हि…`, not a dead consonant hanging before the cut.
fn trim_dangling_virama(text: &str) -> String {
    let Some(mut prefix) = text.strip_suffix('…') else {
        return text.to_string();
    };
    // A hand-edited or pathological line can end on more than one dead cluster; drop each.
    loop {
        let Some(last) = prefix.graphemes(true).last() else {
            break;
        };
        if !last.chars().last().is_some_and(is_virama_or_joiner) {
            break;
        }
        let end = prefix.len() - last.len();
        prefix = &prefix[..end];
    }
    format!("{prefix}…")
}

/// The face the frame uses for `family`, in the same order as cosmic-text's matches.
///
/// Extended faces are rejected because the frame asks for Normal stretch. Keeping this choice in
/// one place makes the coverage check below describe the face the shaper will actually use.
fn main_face_id(db: &fontdb::Database, family: &str) -> Option<fontdb::ID> {
    db.faces()
        .filter(|face| face.style == Style::Normal && face.stretch == Stretch::Normal)
        .filter(|face| face.families.iter().any(|(name, _)| name == family))
        .min_by_key(|face| (face.weight.0.abs_diff(FRAME_WEIGHT.0), face.id))
        .map(|face| face.id)
}

/// The nearest weight the selected family actually provides. cosmic-text's named-family match
/// requires an exact weight, so requesting Medium from a Regular-only family would leave it.
fn nearest_weight(weights: &[Weight], requested: Weight) -> Weight {
    weights
        .iter()
        .copied()
        .min_by_key(|weight| (weight.0.abs_diff(requested.0), weight.0))
        .unwrap_or(requested)
}

fn family_weight(db: &fontdb::Database, family: &str, requested: Weight) -> Weight {
    let weights: Vec<Weight> = db
        .faces()
        .filter(|face| face.style == Style::Normal && face.stretch == Stretch::Normal)
        .filter(|face| face.families.iter().any(|(name, _)| name == family))
        .map(|face| face.weight)
        .collect();
    nearest_weight(&weights, requested)
}

/// Whether the frame face can draw printable Basic Latin, not just symbols or emoji.
fn family_covers_basic_latin(font_system: &mut FontSystem, family: &str) -> bool {
    main_face_id(font_system.db(), family)
        .and_then(|id| font_system.get_font(id))
        .is_some_and(|font| (' '..='~').all(|ch| font.rustybuzz().glyph_index(ch).is_some()))
}

/// Prefer Iosevka, then a text face; retain the first family when the set has no text face.
fn preferred_family<'a>(
    families: &[&'a str],
    mut covers_basic_latin: impl FnMut(&str) -> bool,
) -> Option<&'a str> {
    families
        .iter()
        .copied()
        .find(|family| *family == "Iosevka")
        .or_else(|| families.iter().copied().find(|family| covers_basic_latin(family)))
        .or_else(|| families.first().copied())
}

impl Fonts {
    pub fn new() -> Self {
        Self::finish(Self::system())
    }

    /// The font database alone, before the rasteriser exists.
    ///
    /// This is the expensive half of `Fonts::new`: fontdb reads and indexes every face the host
    /// offers. It is plain data, `Send` where a `Fonts` is not. A host that draws on one thread can
    /// build it on another and finish here (`from_system`): FreeType's faces are raw pointers and
    /// stay on the thread that rasterises, which is the thread that calls `finish`.
    ///
    /// `FontSystem::new` asks fontdb for the system fonts itself, and with cosmic-text's
    /// `fontconfig` feature fontdb reads fontconfig's config; without it the Linux scan is a fixed
    /// `/usr/share/fonts` list that a store-based host may not fill. `add_system_dirs` closes that
    /// gap from the same configuration file fontconfig reads, and only when the database does not
    /// already hold a face from the dirs it names.
    pub fn system() -> FontSystem {
        let (locale, mut db) = FontSystem::new().into_locale_and_db();
        // The database is rebuilt into a `FontSystem` after the dirs are added rather than mutated
        // under one: the shaper keeps its own lists of the faces it can shape (the monospace ids
        // are scanned in the constructor) and they would not know a face added afterwards.
        let added = add_system_dirs(&mut db);
        if added > 0 {
            eprintln!("[fonts] {added} face(s) added from the host's fontconfig dirs");
        }
        FontSystem::new_with_locale_and_db(locale, db)
    }

    /// `system`'s other half: the FreeType library and the glyph atlas, built on the thread that
    /// will draw. The database is not touched again here beyond reading the faces it indexed.
    pub fn from_system(font_system: FontSystem) -> Self {
        Self::finish(font_system)
    }

    /// A host-supplied stack before the rasteriser exists: the same database `from_sources` uses,
    /// ready to be built on another thread and finished with [`Fonts::from_system`].
    ///
    /// `sources` is what `cosmic_text::fontdb` takes — raw bytes or files. The family that shapes
    /// the UI is chosen from what actually arrived, so an Android host loading `Roboto` gets
    /// `Roboto` rather than a missing-`Iosevka` fallback.
    pub fn system_from_sources(sources: impl IntoIterator<Item = fontdb::Source>) -> FontSystem {
        FontSystem::new_with_fonts(sources)
    }

    /// The path form of [`Fonts::system_from_sources`]. A path fontdb cannot read is skipped; the
    /// caller keeps the list short (three weights, not a whole `/system/fonts`).
    pub fn system_from_files(paths: impl IntoIterator<Item = PathBuf>) -> FontSystem {
        Self::system_from_sources(paths.into_iter().map(fontdb::Source::File))
    }

    /// A font stack supplied by the host instead of found on the machine: the mobile path.
    pub fn from_sources(sources: impl IntoIterator<Item = fontdb::Source>) -> Self {
        Self::finish(Self::system_from_sources(sources))
    }

    /// The same, from paths the host can reach.
    pub fn from_files(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        Self::from_sources(paths.into_iter().map(fontdb::Source::File))
    }

    fn finish(mut font_system: FontSystem) -> Self {
        let family = {
            let mut families = Vec::new();
            for (name, _) in font_system.db().faces().flat_map(|face| &face.families) {
                if !families.contains(name) {
                    families.push(name.clone());
                }
            }
            let names: Vec<&str> = families.iter().map(String::as_str).collect();
            preferred_family(&names, |name| family_covers_basic_latin(&mut font_system, name))
                .map(|name| Box::leak(name.to_owned().into_boxed_str()) as &'static str)
        };
        if let Some(name) = &family {
            if *name != "Iosevka" {
                eprintln!("[fonts] shaping with `{name}`");
            }
        } else {
            eprintln!("[fonts] the loaded set has no family");
        }
        let main_id = family.and_then(|name| main_face_id(font_system.db(), name));
        let regular_weight = family.map_or(FRAME_WEIGHT, |name| {
            family_weight(font_system.db(), name, FRAME_WEIGHT)
        });
        let bold_weight = family.map_or(Weight::BOLD, |name| {
            family_weight(font_system.db(), name, Weight::BOLD)
        });
        Self {
            font_system,
            family,
            main_id,
            atlas: Atlas::new(),
            atlas_dirty: false,
            bold: false,
            regular_weight,
            bold_weight,
            glyph_cache: HashMap::new(),
            cap_cache: HashMap::new(),
            shaped: HashMap::new(),
            ink_cache: HashMap::new(),
            #[cfg(feature = "freetype")]
            ft: FtLibrary::init().expect("freetype"),
            #[cfg(feature = "freetype")]
            faces: HashMap::new(),
            #[cfg(not(feature = "freetype"))]
            swash: cosmic_text::SwashCache::new(),
            scale: 1.0,
        }
    }

    /// Whether the loaded set has any family to shape with. A host with no fonts can still draw a
    /// frame of shapes; it must not ask the shaper to draw a label into an empty database.
    pub fn has_fonts(&self) -> bool {
        self.family.is_some()
    }

    /// Rasterise one glyph at `ppem` device pixels with FreeType, at the given subpixel phase.
    ///
    /// `FT_LOAD_TARGET_LIGHT` is the hinting mode Pango and GTK settle on: vertical stems snap,
    /// horizontals keep their fractional weight, so text stays crisp without getting heavy.
    /// `AURORA_TEXT_HINT=0` swaps it for `NO_HINTING`, which is what a subpixel-positioned run
    /// wants when the glyphs are large.
    #[cfg(feature = "freetype")]
    fn raster(&mut self, font_id: fontdb::ID, glyph_id: u16, ppem: f32) -> Option<Bitmap> {
        let face = self.face(font_id)?;
        face.set_char_size((ppem * 64.0).round() as isize, 0, 72, 72)
            .ok()?;
        let flags = if hinted() {
            LoadFlag::DEFAULT
        } else {
            LoadFlag::NO_HINTING
        };
        let flags = if hinted() {
            LoadFlag::from_bits_truncate(flags.bits() | LOAD_TARGET_LIGHT)
        } else {
            flags
        };
        face.load_glyph(glyph_id as u32, flags | LoadFlag::RENDER).ok()?;
        let glyph = face.glyph();
        let bitmap = glyph.bitmap();
        let (w, h) = (bitmap.width(), bitmap.rows());
        let (w, h) = (w.max(0) as u32, h.max(0) as u32);
        if w == 0 || h == 0 {
            return None;
        }
        let left = glyph.bitmap_left();
        let top = glyph.bitmap_top();
        // FreeType pads rows to `pitch`, which can be wider than the bitmap.
        let pitch = bitmap.pitch();
        let buffer = bitmap.buffer();
        let mut data = Vec::with_capacity((w * h) as usize);
        for row in 0..h as isize {
            let start = row * pitch as isize;
            let end = start + w as isize;
            data.extend_from_slice(&buffer[start as usize..end as usize]);
        }
        Some(Bitmap {
            w,
            h,
            left,
            top,
            data,
        })
    }

    /// One glyph from cosmic-text's own scaler: the mobile rasteriser.
    ///
    /// The hinted mask is what the desktop gets from FreeType's `TT_LOAD_TARGET_LIGHT`; swash
    /// hints with its own engine, so a glyph's ink can differ by a fraction of a pixel, while the
    /// advances — and therefore every layout decision — are the shaped run's and do not change.
    #[cfg(not(feature = "freetype"))]
    fn raster(&mut self, font_id: fontdb::ID, glyph_id: u16, ppem: f32) -> Option<Bitmap> {
        use cosmic_text::{CacheKey, CacheKeyFlags, SwashContent};
        let (key, _, _) = CacheKey::new(
            font_id,
            glyph_id,
            ppem.max(1.0),
            (0.0, 0.0),
            CacheKeyFlags::empty(),
        );
        let image = self.swash.get_image_uncached(&mut self.font_system, key)?;
        let placement = image.placement;
        let (w, h) = (placement.width, placement.height);
        if w == 0 || h == 0 {
            return None;
        }
        let pixels = (w * h) as usize;
        let data: Vec<u8> = match image.content {
            // Coverage, one byte per pixel.
            SwashContent::Mask => image.data,
            // Colour emoji: the atlas is a single alpha sheet, so the picture becomes its
            // coverage. A missing colour emoji is a missing icon; a missing mask is a glyph that
            // draws nothing at all.
            SwashContent::Color => image.data.chunks_exact(4).map(|px| px[3]).collect(),
            // Three-channel coverage (subpixel AA): the union of the three is the mask the atlas
            // can hold, and the desktop path does not use subpixel AA either.
            SwashContent::SubpixelMask => image
                .data
                .chunks_exact(3)
                .map(|px| px[0].max(px[1]).max(px[2]))
                .collect(),
        };
        if data.len() < pixels {
            return None;
        }
        Some(Bitmap {
            w,
            h,
            left: placement.left,
            top: placement.top,
            data: data[..pixels].to_vec(),
        })
    }

    /// The FreeType face for a fontdb face, opened on first use from the same bytes fontdb holds.
    #[cfg(feature = "freetype")]
    fn face(&mut self, font_id: fontdb::ID) -> Option<&mut FtFace> {
        if !self.faces.contains_key(&font_id) {
            let bytes = self
                .font_system
                .db()
                .with_face_data(font_id, |data, _| data.to_vec())?;
            let face = self.ft.new_memory_face(std::rc::Rc::new(bytes), 0).ok()?;
            self.faces.insert(font_id, face);
        }
        self.faces.get_mut(&font_id)
    }

    fn attrs(&self, face: Face, bold: bool) -> Attrs<'static> {
        // One family, **one weight**: a node's face names its role, not a loudness, so the weight
        // is the frame's decision (`frame_weight`), not the document's. The frame's answer is
        // `self.bold` (a skin's step); `bold` is the node's own — a document that asked for
        // `weight="bold"` on the one register it sets louder than the frame beside it.
        let requested = frame_weight(face, self.bold || bold);
        let weight = match face {
            Face::Symbols => requested,
            _ if requested == Weight::BOLD => self.bold_weight,
            _ => self.regular_weight,
        };
        let family = match self.family {
            Some(name) => Family::Name(name),
            None => Family::SansSerif,
        };
        Attrs::new().family(family).weight(weight)
    }

    /// Move the frame to its bold weight (or back to its regular weight), for a skin that asks for
    /// a bolder frame (`Theme::bold`, which is `vivid`).
    ///
    /// The glyph atlas is keyed by the resolved font id, so the two weights coexist; only the
    /// cap/ink measurement caches name the logical face and have to be dropped when the weight
    /// changes, or a line's centring would keep the old face's metrics.
    pub fn set_bold(&mut self, bold: bool) {
        if self.bold != bold {
            self.bold = bold;
            self.cap_cache.clear();
            self.ink_cache.clear();
            // The same run shapes differently one weight heavier, and it is cached by the logical
            // face's name.
            self.shaped.clear();
        }
    }

    pub fn set_scale(&mut self, scale: f32) {
        // No atlas reset here on purpose. A new scale simply misses the cache (the ppem is part
        // of the key) and adds new bitmaps next to the old ones, which is what makes a resize
        // storm harmless: the ratio moves by a fraction of a percent from frame to frame while
        // the compositor settles, and clearing the atlas on every such step would re-rasterise
        // every glyph and leave the frame half-drawn. The atlas is recycled only when it is
        // actually full — see `placement`.
        let scale = scale.max(0.5);
        if (self.scale - scale).abs() > f32::EPSILON {
            // Advances are laid out in logical units, but a scale change is exactly when a stale
            // run would be hardest to explain — drop the shapes rather than argue.
            self.shaped.clear();
        }
        self.scale = scale;
    }

    /// Atlas slot for one glyph. A glyph with no ink (a space) has no slot and that is not an
    /// error; a glyph that *has* ink but got no slot means the atlas is full, and then — and only
    /// then — the atlas is recycled. Retried once, because after a reset the same glyph is alone
    /// in a fresh atlas.
    fn placement(&mut self, key: GlyphKey, ppem: f32) -> GlyphPlacement {
        if let Some(p) = self.glyph_cache.get(&key) {
            return *p;
        }
        let (mut p, full) = self.raster_into(key, ppem);
        if full {
            // Full: the bitmaps of the sizes nothing draws any more are the ones to lose.
            self.atlas = Atlas::new();
            self.glyph_cache.clear();
            self.atlas_dirty = true;
            p = self.raster_into(key, ppem).0;
        }
        self.glyph_cache.insert(key, p);
        p
    }

    /// Rasterise one glyph into the atlas. The flag says whether the atlas refused the bitmap.
    fn raster_into(&mut self, key: GlyphKey, ppem: f32) -> (GlyphPlacement, bool) {
        let mut p = GlyphPlacement::default();
        if let Some(image) = self.raster(key.font, key.glyph, ppem) {
            let (gw, gh) = (image.w, image.h);
            if gw > 0 && gh > 0 {
                p.w = gw;
                p.h = gh;
                p.left = image.left;
                p.top = image.top;
                p.uv = self.atlas.insert(gw, gh, &image.data, gw);
                match p.uv {
                    Some(_) => self.atlas_dirty = true,
                    None => return (p, true),
                }
            }
        }
        (p, false)
    }

    fn buffer(&mut self, text: &str, size: f32, face: Face, bold: bool) -> Buffer {
        let metrics = Metrics::new(size, size * 1.32);
        // The frame's own face, for its cmap only: `get_font` is the call the shaper makes for the
        // default family anyway, and the answer is cached in the font system.
        let main = self.main_id.and_then(|id| self.font_system.get_font(id));
        let attrs = self.attrs(face, bold);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        // No width is the line's own width. cosmic-text lays a right-to-left run out from
        // `line_width` towards zero, and `Some(f32::INFINITY)` — which this passed for "unbounded"
        // — starts that pen at infinity: every Arabic or Hebrew glyph was placed at an infinite x
        // and painted off the frame. `None` still means no wrapping (the wrap is `None` below), and
        // a left-to-right run starts at zero either way, so its glyph positions do not move.
        buffer.set_size(&mut self.font_system, None, Some(size * 2.0));
        buffer.set_wrap(&mut self.font_system, Wrap::None);
        match main.as_ref().and_then(|main| fallback_spans(text, main, &attrs)) {
            Some(spans) => {
                buffer.set_rich_text(&mut self.font_system, spans, &attrs, Shaping::Advanced, None)
            }
            None => buffer.set_text(&mut self.font_system, text, &attrs, Shaping::Advanced),
        }
        buffer.shape_until_scroll(&mut self.font_system, false);
        buffer
    }

    /// The two numbers a label needs to sit *optically* centred in a box: how far the baseline sits
    /// from the top of the line box, and how tall a capital letter stands above that baseline.
    ///
    /// Centring the em box — which is what `(h - size) * 0.5` did — leaves a line of caps about a
    /// pixel and a half high and a line with descenders two pixels low, so one rule read as two and
    /// every pane grew a hand-tuned `text_dy` to argue with it. The cap box is the box the eye
    /// sees: as much room above the caps as below the baseline, with descenders hanging into the
    /// lower gap, which is what type has done for a century.
    ///
    /// Both numbers come from the rasteriser that draws the glyphs, so a face whose cap height
    /// disagrees with its em box is measured rather than assumed. `H` is the probe: flat on both
    /// edges, no overshoot, cap height by definition.
    pub fn cap_metrics(&mut self, size: f32, face: Face) -> (f32, f32) {
        self.cap_metrics_weighted(size, face, false)
    }

    /// [`Self::cap_metrics`] for a run the document set one weight louder: the cap band of a bold
    /// line is its own measurement, because the rasteriser's answer for `H` is the bold face's.
    pub fn cap_metrics_weighted(&mut self, size: f32, face: Face, bold: bool) -> (f32, f32) {
        let key = (size.to_bits(), face_name(face), bold);
        if let Some(found) = self.cap_cache.get(&key) {
            return *found;
        }
        let buffer = self.buffer("H", size, face, bold);
        let ppem = (size * self.scale).round().max(1.0);
        let mut metrics = (size, size * 0.72);
        if let Some((line_y, font_id, glyph_id)) = buffer
            .layout_runs()
            .next()
            .and_then(|run| run.glyphs.first().map(|g| (run.line_y, g.font_id, g.glyph_id)))
        {
            let placement = self.placement(
                GlyphKey {
                    font: font_id,
                    glyph: glyph_id,
                    ppem_bits: ppem.to_bits(),
                },
                ppem,
            );
            if placement.h > 0 {
                // `top` is the bitmap's top-to-baseline distance in device pixels, so it is the
                // cap's ink height; `h - top` is whatever hangs below the baseline (nothing for
                // `H`, and the number a face with a low cap line would show).
                let above = placement.top as f32 / self.scale;
                let below = (placement.h as f32 - placement.top as f32) / self.scale;
                metrics = (line_y, above + below);
            } else {
                metrics = (line_y, size * 0.72);
            }
        }
        self.cap_cache.insert(key, metrics);
        metrics
    }

    /// The cap band of a line of type set at `size` in `face`, as `(cap_top, cap_h)`: where the top
    /// of a capital sits and how tall it stands.
    ///
    /// Both numbers are measured from the line's **baseline**, because the baseline is the one
    /// origin that does not depend on the box the line was given; `cap_top` is therefore negative,
    /// since caps stand above it. [`Fonts::cap_metrics`] is the measurement — this is the same pair
    /// read as a *band*, which is what a mark needs: `anchor="cap"` in a document asks for an
    /// icon's ink to sit on the same optical line as the text beside it, and that line is this band
    /// and not the text's box.
    ///
    /// A caller that knows the box the line was centred in gets there with the rule
    /// [`Fonts::optical_y`] applies:
    ///
    /// ```text
    /// band_top = box_y + (box_h - cap_h) * 0.5   // the band is centred in the box
    /// baseline = band_top - cap_top
    /// band     = [baseline + cap_top, baseline + cap_top + cap_h]
    /// ```
    pub fn cap_band(&mut self, size: f32, face: Face) -> (f32, f32) {
        let (_, cap_h) = self.cap_metrics(size, face);
        (-cap_h, cap_h)
    }

    /// The `y` to hand `layout_line` so a line of type sits *optically* centred in a box: the cap
    /// box in the middle, which is the rule the tree's labels and the hand-drawn panels share.
    ///
    /// Labels and hand-drawn panels share this one formula: both centre the cap box, not the em box.
    /// Keeping the calculation here prevents the two paths from drifting by the em-to-cap
    /// difference.
    ///
    pub fn optical_y(&mut self, box_y: f32, box_h: f32, size: f32, face: Face) -> f32 {
        let (line_y, cap) = self.cap_metrics(size, face);
        box_y + (box_h - cap) * 0.5 + cap - line_y
    }

    /// The `y` to hand [`Fonts::layout_line`] so a *glyph* sits optically centred in a box: the
    /// glyph's own ink, not the em box it was cut from.
    ///
    /// [`Fonts::optical_y`] is the rule for a line of type, and it centres the **cap** box —
    /// right for a label because every capital in a line shares one. An icon is not a line: it is
    /// one glyph, and its ink is wherever the designer put it inside the em — a note's stem rises
    /// high, a dot sits low, a square is centred — so an icon row centred by the em box comes out
    /// as a row of marks at three different heights (measured: the tab strip's seven marks sat
    /// from one pixel above to two below the same line, which is what "the icons are not aligned"
    /// looks like when the boxes are all on one y).
    ///
    /// The ink box is read from the rasteriser's own placement, so it is the bitmap that gets
    /// centred and not a guess about the design of the glyph.
    pub fn glyph_optical_y(&mut self, box_y: f32, box_h: f32, text: &str, size: f32, face: Face) -> f32 {
        let (line_y, above, below) = self.glyph_ink(text, size, face);
        box_y + (box_h - (above + below)) * 0.5 + above - line_y
    }

    /// `(line_y, above the baseline, below the baseline)` for the first glyph of `text`, in
    /// logical units — the numbers `glyph_optical_y` centres and nothing else reads.
    fn glyph_ink(&mut self, text: &str, size: f32, face: Face) -> (f32, f32, f32) {
        let first = text.chars().next().unwrap_or(' ');
        // An icon is a shape, not a sentence: `frame_weight` leaves the symbol face on its own
        // outline whatever the frame or a document asks for, so there is no second weight here.
        let key = (first, size.to_bits(), face_name(face), false);
        if let Some(found) = self.ink_cache.get(&key) {
            return *found;
        }
        let ppem = (size * self.scale).round().max(1.0);
        let buffer = self.buffer(text, size, face, false);
        let mut metrics = (size, size * 0.72, size * 0.28);
        if let Some((line_y, font_id, glyph_id)) = buffer
            .layout_runs()
            .next()
            .and_then(|run| run.glyphs.first().map(|g| (run.line_y, g.font_id, g.glyph_id)))
        {
            let placement = self.placement(
                GlyphKey {
                    font: font_id,
                    glyph: glyph_id,
                    ppem_bits: ppem.to_bits(),
                },
                ppem,
            );
            if placement.h > 0 {
                let above = placement.top as f32 / self.scale;
                let below = (placement.h as f32 - placement.top as f32) / self.scale;
                metrics = (line_y, above, below);
            }
        }
        self.ink_cache.insert(key, metrics);
        metrics
    }
    /// Full run width in logical units, shaped once per (text, size, face).
    ///
    /// Shaping is not cheap at this call site: it is asked for every label of every frame, and one
    /// frame's 150 labels measured 26 ms. The answer depends only on the text, the size and the
    /// face (a weight change or a new scale drops the table), so it is kept.
    pub fn measure(&mut self, text: &str, size: f32, face: Face) -> f32 {
        self.measure_weighted(text, size, face, false)
    }

    /// [`Self::measure`] for a run the document set one weight louder. The advance is shaped, not
    /// scaled, so a bold mono run is its own answer even where the family keeps one advance.
    pub fn measure_weighted(&mut self, text: &str, size: f32, face: Face, bold: bool) -> f32 {
        let key = shaped_key(text, size, face, bold);
        let buffer = self.shaped_run(key.clone(), text, size, face, bold);
        let width = buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter().map(|g| g.w))
            .sum();
        self.keep_shaped(key, buffer);
        width
    }

    /// Measure a one-off fit candidate without touching the persistent shaped cache. Binary-search
    /// candidates are shaped once and never asked again, so inserting them used to flush the whole
    /// hot cache every handful of fitted labels.
    fn measure_uncached(&mut self, text: &str, size: f32, face: Face, bold: bool) -> f32 {
        let buffer = self.buffer(text, size, face, bold);
        buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter().map(|g| g.w))
            .sum()
    }

    /// The shaped run for `text`: the cached one, or a fresh shape.
    ///
    /// Taken *out* of the table rather than borrowed from it: `layout_line` needs `&mut
    /// self.font_system` — the atlas — while it walks the runs, and a borrow of the table would be
    /// a second borrow of `self`. The caller hands it back with [`Self::keep_shaped`].
    fn shaped_run(&mut self, key: RunKey, text: &str, size: f32, face: Face, bold: bool) -> Buffer {
        match self.shaped.remove(&key) {
            Some(buffer) => buffer,
            None => self.buffer(text, size, face, bold),
        }
    }

    /// Hand a shaped run back to the table, dropping the whole table when it is full.
    ///
    /// A prefix computed by `fit` is a one-off and lands here too, so the table is cleared rather
    /// than grown when it fills: every label the interface draws is re-shaped once after a clear,
    /// which is cheaper than a policy that has to know which entries are hot.
    fn keep_shaped(&mut self, key: RunKey, buffer: Buffer) {
        const SHAPED_CACHE: usize = 1_024;
        if self.shaped.len() >= SHAPED_CACHE {
            self.shaped.clear();
        }
        self.shaped.insert(key, buffer);
    }

    /// The most characters a pathological text is allowed to put in front of the search.
    ///
    /// A label is a few hundred pixels wide, so nothing that fits comes anywhere near this; the cap
    /// is what keeps a title of a kilobyte — a tag gone wrong, a stream's ICY line, a path with two
    /// hundred nested folders — from being shaped in full, once per frame, per row. Texts up to
    /// [`Self::FIT_MEASURE`] are handled exactly as they always were, whole.
    const FIT_CHARS: usize = 256;

    /// The longest text that is still measured whole (and so fitted exactly). Four thousand
    /// characters is twenty times the widest label this interface draws; past it the answer is a
    /// prefix by construction.
    const FIT_MEASURE: usize = 4_096;

    /// Truncate with an ellipsis so the text fits `max_w` pixels.
    ///
    /// The candidate is found by **binary search** over the prefix length: the obvious version
    /// (pop one char, reshape) is O(n²) shapes, and measured 20 seconds for an 8 192-character
    /// title — a frame that never finishes. Width only grows with a longer prefix, so the search
    /// is sound, and its cost is `log(n)` shapes of at most `Self::FIT_CHARS` characters.
    pub fn fit(&mut self, text: &str, size: f32, max_w: f32, face: Face) -> String {
        self.fit_weighted(text, size, max_w, face, false)
    }

    /// [`Self::fit`] for a run the document set one weight louder.
    pub fn fit_weighted(&mut self, text: &str, size: f32, max_w: f32, face: Face, bold: bool) -> String {
        let (chars, over_cap) = self.fit_candidate(text);
        if max_w <= 0.0 {
            // No room is no text: returning the whole line was the one answer that did not fit.
            return String::new();
        }
        let sample: String = chars.iter().collect();
        if !over_cap && self.measure_uncached(&sample, size, face, bold) <= max_w {
            return sample;
        }
        let mut best = String::new();
        let bounds = grapheme_bounds(&chars);
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let end = floor_bound(&bounds, mid);
            let candidate: String = chars[..end].iter().collect::<String>() + "…";
            if self.measure_uncached(&candidate, size, face, bold) <= max_w {
                best = candidate;
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        // A prefix may end on a complete cluster that is still a dead consonant; the cut is
        // allowed to lose the syllable, not to leave half of it before the ellipsis.
        trim_dangling_virama(&best)
    }

    /// Like [`Self::fit`], but keeps the tail of the string: track titles share long prefixes
    /// ("CD VII. …"), so cutting from the front-middle keeps them distinguishable.
    pub fn fit_middle(&mut self, text: &str, size: f32, max_w: f32, face: Face) -> String {
        self.fit_middle_weighted(text, size, max_w, face, false)
    }

    /// [`Self::fit_middle`] for a run the document set one weight louder.
    pub fn fit_middle_weighted(
        &mut self,
        text: &str,
        size: f32,
        max_w: f32,
        face: Face,
        bold: bool,
    ) -> String {
        let (chars, over_cap) = self.fit_candidate(text);
        if max_w <= 0.0 {
            return String::new();
        }
        let sample: String = chars.iter().collect();
        if !over_cap && self.measure_uncached(&sample, size, face, bold) <= max_w {
            return sample;
        }
        // The same binary search, over the number of characters *kept* (half at the head, half at
        // the tail). It used to walk `keep` down one at a time and reshape, which is the same
        // quadratic cost as `fit`'s. Both cut points are grapheme boundaries, so a combining mark
        // never loses its base.
        let bounds = grapheme_bounds(&chars);
        let (mut lo, mut hi) = (3usize, chars.len().saturating_sub(1));
        let mut best: Option<String> = None;
        while lo <= hi {
            let keep = (lo + hi) / 2;
            let head = (keep + 1) / 2;
            let tail = keep - head;
            let head_end = floor_bound(&bounds, head);
            let tail_start = ceil_bound(&bounds, chars.len().saturating_sub(tail));
            let candidate: String = if head_end < tail_start {
                chars[..head_end].iter().collect::<String>()
                    + "…"
                    + &chars[tail_start..].iter().collect::<String>()
            } else {
                // Clusters larger than the kept budget: keep the head, the old fallback's answer.
                chars[..head_end].iter().collect::<String>() + "…"
            };
            if self.measure_uncached(&candidate, size, face, bold) <= max_w {
                best = Some(candidate);
                lo = keep + 1;
            } else {
                hi = keep - 1;
            }
        }
        best.unwrap_or_else(|| self.fit_weighted(&sample, size, max_w, face, bold))
    }

    /// Truncate with a *leading* ellipsis so the tail of the text fits `max_w` pixels.
    ///
    /// [`Self::fit`] keeps the head, which is right for a name whose first word identifies it and
    /// wrong for a path: `<artist>/<album>/<track>` is told from its neighbour by its tail, and the
    /// head is the artist every row of that shelf already shares. [`Self::fit_middle`] keeps both
    /// ends, but it spends half the box on a head nobody needs and cuts the tail in half — a row
    /// shown as `Mourn…/2016 - Rust & Bone` still loses the name it was chosen for. So this mode
    /// keeps the end and puts the ellipsis where the dropped head was; the finder's rows, which
    /// *are* paths, ask for it.
    ///
    /// The candidate set is the same bisection as [`Self::fit`], measured from the end: width only
    /// grows with a longer tail, so the search is sound.
    pub fn fit_tail(&mut self, text: &str, size: f32, max_w: f32, face: Face) -> String {
        self.fit_tail_weighted(text, size, max_w, face, false)
    }

    /// [`Self::fit_tail`] for a run the document set one weight louder.
    pub fn fit_tail_weighted(&mut self, text: &str, size: f32, max_w: f32, face: Face, bold: bool) -> String {
        let (chars, over_cap) = self.fit_candidate_tail(text);
        if max_w <= 0.0 {
            // No room is no text, the same answer `fit` gives.
            return String::new();
        }
        let sample: String = chars.iter().collect();
        if !over_cap && self.measure_uncached(&sample, size, face, bold) <= max_w {
            return sample;
        }
        let mut best = String::new();
        let bounds = grapheme_bounds(&chars);
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let start = ceil_bound(&bounds, chars.len().saturating_sub(mid));
            let tail: String = chars[start..].iter().collect();
            let candidate = format!("…{tail}");
            if self.measure_uncached(&candidate, size, face, bold) <= max_w {
                best = candidate;
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        best
    }

    /// The characters a fit is allowed to consider, and whether the text was cut to get them.
    /// The cap is counted in complete grapheme clusters: a 4 096-character line may lose its
    /// tail, not half a cluster at the boundary.
    fn fit_candidate(&self, text: &str) -> (Vec<char>, bool) {
        // Count only up to the threshold: a megabyte-long tag must not be scanned in full just to
        // learn that it is over the cap.
        let mut total = 0usize;
        for _ in text.chars() {
            total += 1;
            if total > Self::FIT_MEASURE {
                break;
            }
        }
        if total <= Self::FIT_MEASURE {
            return (text.chars().collect(), false);
        }
        let mut chars = Vec::with_capacity(Self::FIT_CHARS);
        for grapheme in text.graphemes(true) {
            let n = grapheme.chars().count();
            if chars.len() + n > Self::FIT_CHARS {
                break;
            }
            chars.extend(grapheme.chars());
        }
        (chars, true)
    }

    /// The same candidate set for a tail fit: the *last* characters, because the prefix is what
    /// this mode throws away. Taking the first [`Self::FIT_CHARS`] of a path and then keeping its
    /// tail would keep the tail of the *prefix* — the same string for every row of the album.
    fn fit_candidate_tail(&self, text: &str) -> (Vec<char>, bool) {
        let mut total = 0usize;
        for _ in text.chars() {
            total += 1;
            if total > Self::FIT_MEASURE {
                break;
            }
        }
        if total <= Self::FIT_MEASURE {
            return (text.chars().collect(), false);
        }
        let mut kept: Vec<&str> = Vec::new();
        let mut len = 0;
        for grapheme in text.graphemes(true).rev() {
            let n = grapheme.chars().count();
            if len + n > Self::FIT_CHARS {
                break;
            }
            kept.push(grapheme);
            len += n;
        }
        kept.reverse();
        (kept.concat().chars().collect(), true)
    }

    /// Shape a single line and emit one quad per glyph. Returns the advanced width.
    pub fn layout_line(
        &mut self,
        list: &mut DrawList,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        face: Face,
        color: [f32; 4],
    ) -> f32 {
        self.layout_line_angled(list, text, x, y, size, face, color, 0.0)
    }

    /// [`Self::layout_line`] for a run the document set one weight louder: the glyphs are shaped and
    /// rasterised in the bold face, so the atlas holds both weights side by side.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_line_weighted(
        &mut self,
        list: &mut DrawList,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        face: Face,
        color: [f32; 4],
        bold: bool,
    ) -> f32 {
        self.layout_line_angled_weighted(list, text, x, y, size, face, color, 0.0, bold)
    }

    /// The same line, turned by `angle` radians clockwise around the layout origin `(x, y)`.
    ///
    /// The text is shaped exactly as a horizontal line and each glyph's snapped bitmap rectangle
    /// is then rotated as a whole: the atlas keeps one upright copy of every glyph, and a turned
    /// label costs no second rasterisation. A quarter turn lands on the pixel grid again; any
    /// other angle is sampled by the rasteriser's filter, which is the honest trade for a label
    /// that has to read up the page.
    pub fn layout_line_angled(
        &mut self,
        list: &mut DrawList,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        face: Face,
        color: [f32; 4],
        angle: f32,
    ) -> f32 {
        self.layout_line_angled_weighted(list, text, x, y, size, face, color, angle, false)
    }

    /// [`Self::layout_line_angled`] for a run the document set one weight louder. The turn is a
    /// rotation of the same bitmaps, so the weight only reaches the shaping and the rasterisation.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_line_angled_weighted(
        &mut self,
        list: &mut DrawList,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        face: Face,
        color: [f32; 4],
        angle: f32,
        bold: bool,
    ) -> f32 {
        let key = shaped_key(text, size, face, bold);
        let buffer = self.shaped_run(key.clone(), text, size, face, bold);
        let mut width: f32 = 0.0;
        // The layout is logical, the surface is physical. Two rules make the result crisp at
        // any device scale, fractional ones included:
        //
        // 1. The bitmap is rasterised at a *whole* device ppem. A hinter grid-fits stems onto
        //    pixels of the size it is given, so a fractional ppem (13 px at 1.75x is 22.75) gets
        //    hinted onto a 22.75 px grid, i.e. onto nothing — every stem keeps a fractional
        //    width and comes out grey. Rounding the ppem is what gives a 22 or 23 px bitmap with
        //    integer stems. The advance stays the exact fractional one from the layout, so the
        //    text keeps its size and its letter spacing; only the bitmap is quantised.
        // 2. No subpixel phase, and the origin is a whole device pixel. cosmic-text can bin a
        //    glyph to a quarter-pixel phase and bake that phase into the bitmap; drawing that
        //    bitmap at yet another rounded origin is how a renderer ends up with every stem
        //    smeared over two pixels. Zero phase plus an integer origin means the bitmap lands
        //    1:1 on the surface — no resampling anywhere in the path.
        let ppem = (size * self.scale).round().max(1.0);
        let inv = 1.0 / self.scale;
        // A bold run carries its own coverage gamma; the ordinary run leaves the vertex at
        // zero so the shader keeps the frame's uniform value.
        let glyph_gamma = if bold { BOLD_GAMMA } else { 0.0 };
        // The baseline of the first run, for the painted-run record: a label is one line, and the
        // checks that ask "is this ink centred" need the line the glyphs stood on, not the box.
        let mut first_baseline = y;
        for run in buffer.layout_runs() {
            if width == 0.0 {
                first_baseline = y + run.line_y;
            }
            for glyph in run.glyphs.iter() {
                let key = GlyphKey {
                    font: glyph.font_id,
                    glyph: glyph.glyph_id,
                    ppem_bits: ppem.to_bits(),
                };
                let placement = self.placement(key, ppem);
                if let Some(uv) = placement.uv {
                    // Baseline and pen position in device pixels, both rounded to whole ones;
                    // the bearings (`left`/`top`) are already whole device pixels themselves.
                    let pen = x + glyph.x + glyph.font_size * glyph.x_offset;
                    let baseline = y + run.line_y + (glyph.y - glyph.font_size * glyph.y_offset);
                    let dx = (pen * self.scale).round() + placement.left as f32;
                    let dy = (baseline * self.scale).round() - placement.top as f32;
                    if angle == 0.0 {
                        list.glyph_weighted(
                            dx * inv,
                            dy * inv,
                            placement.w as f32 * inv,
                            placement.h as f32 * inv,
                            uv,
                            color,
                            glyph_gamma,
                        );
                    } else {
                        // The rect is already in device pixels; the pivot is the line's layout
                        // origin, also in device pixels. Rotating there, and never snapping the
                        // result, is what keeps a quarter turn exact and lets any other angle
                        // read as one continuous line instead of letters hopping on a grid.
                        let (px, py) = (x * self.scale, y * self.scale);
                        let (sin, cos) = angle.sin_cos();
                        let rotate = |qx: f32, qy: f32| {
                            let (ox, oy) = (qx - px, qy - py);
                            [px + ox * cos - oy * sin, py + ox * sin + oy * cos]
                        };
                        let (x0, y0) = (dx, dy);
                        let (x1, y1) = (dx + placement.w as f32, dy + placement.h as f32);
                        list.glyph_corners_weighted(
                            [rotate(x0, y0), rotate(x1, y0), rotate(x1, y1), rotate(x0, y1)],
                            uv,
                            color,
                            glyph_gamma,
                        );
                    }
                }
            }
            width = width.max(run.line_w);
        }
        self.keep_shaped(key, buffer);
        // What was drawn, not what was asked for: `text` here is the string the shaper laid out,
        // so a title the caller passed whole but `fit` cut down appears cut down. This is the one
        // choke point every line goes through, which is why the record lives here and not in the
        // draw functions.
        if crate::paint::enabled() {
            crate::paint::text(crate::paint::Text {
                // Whichever name the caller's `paint::with_id` put around this run; `None` when a
                // line was drawn without one, and then the dump has no `id` key for it.
                id: crate::paint::current_id(),
                text: text.to_string(),
                x,
                y,
                w: width,
                size,
                face: face_name(face),
                bold,
                baseline: first_baseline,
                cap: self.cap_metrics_weighted(size, face, bold).1,
                ink: color,
                angle,
                clip: list.clip(),
                box_yh: crate::paint::current_box(),
            });
        }
        width
    }

    pub fn layout_fitted(
        &mut self,
        list: &mut DrawList,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        face: Face,
        color: [f32; 4],
        max_w: f32,
    ) -> f32 {
        let fitted = self.fit_middle(text, size, max_w, face);
        self.layout_line(list, &fitted, x, y, size, face, color)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iosevka_remains_the_preferred_family() {
        let families = ["DejaVu Sans", "Iosevka", "Noto Color Emoji"];
        let selected = preferred_family(&families, |_| {
            panic!("Iosevka is preferred without a coverage probe")
        });
        assert_eq!(selected, Some("Iosevka"));
    }

    #[test]
    fn a_basic_latin_family_beats_an_emoji_only_family() {
        let families = ["Noto Color Emoji", "DejaVu Sans", "Noto Sans"];
        let selected = preferred_family(&families, |family| family == "DejaVu Sans");
        assert_eq!(selected, Some("DejaVu Sans"));

        // A symbols-only host still has a usable family for those symbols.
        let symbols = ["Noto Color Emoji", "Noto Emoji"];
        assert_eq!(preferred_family(&symbols, |_| false), Some(symbols[0]));
    }

    #[test]
    fn the_requested_weight_is_one_the_family_has() {
        let all = [Weight::NORMAL, Weight::MEDIUM, Weight::BOLD];
        assert_eq!(nearest_weight(&all, Weight::MEDIUM), Weight::MEDIUM);
        assert_eq!(nearest_weight(&all, Weight::BOLD), Weight::BOLD);
        assert_eq!(nearest_weight(&[Weight::NORMAL], Weight::MEDIUM), Weight::NORMAL);
        assert_eq!(nearest_weight(&[Weight::MEDIUM], Weight::BOLD), Weight::MEDIUM);
        assert_eq!(nearest_weight(&[], Weight::MEDIUM), Weight::MEDIUM);
    }

    /// A line painted in two inks is measured as **one** string by the view that sizes its box, and
    /// as the **runs** between its marks by the painter (`ui::render::separator_runs`). The two have
    /// to agree inside half a pixel: the queue row's artist box is the whole line's measure, and a
    /// run sum that came out wider would spill the last glyph over the album's gap — the one place
    /// the artist's `fit="none"` trusts the measurement. Measured on the Latin face, its Cyrillic
    /// fallback, a mark inside a name and a long name; the four agree to the thousandth.
    #[test]
    fn a_line_in_two_inks_is_the_sum_of_its_runs() {
        let mut fonts = Fonts::new();
        let (size, face) = (19.0, Face::UiSemiBold);
        for line in [" — Omneon", " — Любэ", " — AC/DC", " — Tommy Flanagan"] {
            let whole = fonts.measure(line, size, face);
            let (space, dash, name) = (" ", "—", &line[" —".len()..]);
            let runs = fonts.measure(space, size, face)
                + fonts.measure(dash, size, face)
                + fonts.measure(name, size, face);
            assert!((runs - whole).abs() < 0.5, "{line:?}: {whole} vs {runs}");
        }
    }

    /// The card's values are the one register above the frame's weight, and the shaper has to keep
    /// the two apart: a bold run and the frame's run of the same string at the same size are two
    /// entries, because one is shaped in another face. Iosevka is monospaced, so the *advance*
    /// cannot tell them apart — the cache's own identity is what this asserts.
    #[test]
    fn a_bold_run_is_shaped_into_its_own_entry() {
        let mut fonts = Fonts::new();
        fonts.measure("2014", 17.0, Face::Mono);
        let frame = fonts.shaped.len();
        let width = fonts.measure_weighted("2014", 17.0, Face::Mono, true);
        assert!(width > 0.0);
        assert_eq!(
            fonts.shaped.len(),
            frame + 1,
            "a bold run and the frame's run are two shapes"
        );
    }

    /// A cut is a cut between clusters, not through one: a base keeps its combining mark, and a
    /// prefix that would end on a dead consonant loses that syllable before the ellipsis.
    #[test]
    fn a_cut_keeps_clusters_whole_and_drops_a_dead_consonant() {
        let e = "e\u{0301}";
        let chars: Vec<char> = format!("{e}x").chars().collect();
        let bounds = grapheme_bounds(&chars);
        assert_eq!(bounds, vec![0, 2, 3]);
        assert_eq!(floor_bound(&bounds, 1), 0);
        assert_eq!(ceil_bound(&bounds, 1), 2);
        // The report's strings: the dead consonant is dropped with its cluster, not left before …
        assert_eq!(trim_dangling_virama("हिन्…"), "हि…");
        assert_eq!(trim_dangling_virama("स्…"), "…");
        assert_eq!(trim_dangling_virama("abc…"), "abc…");
        assert_eq!(trim_dangling_virama("abc"), "abc");
        assert!(is_virama_or_joiner('\u{094D}'));
        assert!(!is_virama_or_joiner('a'));

        // The same through the shaper: a prefix may not end on a bare `e` whose mark was cut.
        let mut fonts = Fonts::new();
        let text = "e\u{0301}x".repeat(24);
        let fitted = fonts.fit(&text, 16.0, 40.0, Face::UiRegular);
        let prefix = fitted.strip_suffix('…').unwrap_or(&fitted);
        for (at, ch) in prefix.char_indices() {
            if ch == 'e' {
                assert!(
                    prefix[at + 1..].starts_with('\u{0301}'),
                    "the cut split {prefix:?}"
                );
            }
        }
    }

    #[test]
    fn a_fitted_line_fits_and_ends_in_an_ellipsis() {
        let mut fonts = Fonts::new();
        let (size, face) = (16.0, Face::UiRegular);
        let long = "The quick brown fox jumps over the lazy dog";
        assert!(fonts.measure(long, size, face) > 100.0);
        let fitted = fonts.fit(long, size, 100.0, face);
        assert!(fonts.measure(&fitted, size, face) <= 100.0, "{fitted:?}");
        assert!(fitted.ends_with('…'), "{fitted:?}");
        // No width is no text, not the whole line untruncated.
        assert_eq!(fonts.fit(long, size, 0.0, face), "");
        assert_eq!(fonts.fit_middle(long, size, 0.0, face), "");
        // Something that fits is unchanged.
        assert_eq!(fonts.fit("AB", size, 1000.0, face), "AB");
        assert_eq!(fonts.fit_middle("AB", size, 1000.0, face), "AB");
        assert_eq!(fonts.fit("", size, 100.0, face), "");
    }

    #[test]
    fn a_middle_fit_keeps_the_head_and_the_tail() {
        let mut fonts = Fonts::new();
        let (size, face) = (16.0, Face::UiRegular);
        let text = "CD VII. A very long track title with a distinctive ending";
        let fitted = fonts.fit_middle(text, size, 120.0, face);
        assert!(fonts.measure(&fitted, size, face) <= 120.0, "{fitted:?}");
        assert!(fitted.contains('…'), "{fitted:?}");
        assert!(fitted.starts_with("CD"), "{fitted:?}");
        // The tail survives: the middle fit exists for titles that share a long prefix.
        assert!(text.ends_with("ending"));
        assert!(!fitted.ends_with('…'), "the tail was dropped: {fitted:?}");
        // The long-text cap takes a prefix, but it still fits and still has the ellipsis.
        let huge = "A".repeat(Fonts::FIT_MEASURE + 5000);
        let fitted = fonts.fit(&huge, size, 200.0, face);
        assert!(fonts.measure(&fitted, size, face) <= 200.0);
        assert!(fitted.ends_with('…'));
    }

    #[test]
    fn a_tail_fit_keeps_the_end_and_leads_with_the_ellipsis() {
        let mut fonts = Fonts::new();
        let (size, face) = (16.0, Face::UiRegular);
        // A path long enough to be cut, whose head is what every row of the shelf shares.
        let path = "Mourning Beloveth/2016 - Rust & Bone/07 - The End of It All.flac";
        let fitted = fonts.fit_tail(path, size, 140.0, face);
        assert!(fonts.measure(&fitted, size, face) <= 140.0, "{fitted:?}");
        assert!(fitted.starts_with('…'), "the head was not cut: {fitted:?}");
        let tail: String = fitted.chars().skip(1).collect();
        assert!(path.ends_with(&tail), "the tail is not the path's: {fitted:?}");
        // The same two answers every fit mode gives: no room is no text, and text that fits is
        // returned whole.
        assert_eq!(fonts.fit_tail(path, size, 0.0, face), "");
        assert_eq!(fonts.fit_tail("AB", size, 1000.0, face), "AB");
        // The cap takes the *end* of a pathological line, not its prefix: a head-first candidate
        // would keep the tail of the prefix, which is the same string for every row of an album.
        let huge = format!("{}-the-end-of-it", "A".repeat(Fonts::FIT_MEASURE + 5000));
        let fitted = fonts.fit_tail(&huge, size, 200.0, face);
        assert!(fonts.measure(&fitted, size, face) <= 200.0);
        assert!(fitted.starts_with('…'), "{fitted:?}");
        assert!(
            fitted.ends_with("the-end-of-it"),
            "the cap dropped the end: {fitted:?}"
        );
    }

    /// The frame is set in **one** weight: a role's name does not change the pixels, and the
    /// skin's `bold` is the only step. The rule is read where it is decided, because Iosevka is
    /// monospaced and an advance cannot carry it (`frame_weight`); the pixels are the scene's.
    #[test]
    fn the_frame_is_one_weight_and_the_skin_is_the_only_step() {
        let text = [
            Face::UiRegular,
            Face::UiMedium,
            Face::UiSemiBold,
            Face::Mono,
            Face::MonoMedium,
        ];
        for face in text {
            assert_eq!(frame_weight(face, false), Weight::MEDIUM, "{face:?}");
            assert_eq!(frame_weight(face, true), Weight::BOLD, "{face:?}");
        }
        // An icon is a shape, not a sentence: the skin leaves it where it is.
        assert_eq!(frame_weight(Face::Symbols, false), Weight::NORMAL);
        assert_eq!(frame_weight(Face::Symbols, true), Weight::NORMAL);
    }

    /// The glyph ids and the family each came from: the two numbers the system fallback is about.
    fn shaped_glyphs(fonts: &mut Fonts, text: &str) -> Vec<(u16, String, Weight)> {
        let buffer = fonts.buffer(text, 14.0, Face::UiRegular, false);
        let mut glyphs = Vec::new();
        for run in buffer.layout_runs() {
            for glyph in run.glyphs {
                let face = fonts.font_system.db().face(glyph.font_id);
                let family = face
                    .and_then(|face| face.families.first().map(|(name, _)| name.clone()))
                    .unwrap_or_default();
                let weight = face.map(|face| face.weight).unwrap_or(Weight::NORMAL);
                glyphs.push((glyph.glyph_id, family, weight));
            }
        }
        glyphs
    }

    /// A right-to-left run is laid out inside its own width, from its right end.
    ///
    /// cosmic-text starts an RTL pen at the line's width and walks it down. [`Fonts::buffer`] used
    /// to pass `Some(f32::INFINITY)` for "no wrapping", and that made the pen start at infinity:
    /// every Arabic and Hebrew glyph was placed at an infinite x, off the frame. With no width the
    /// pen starts at the run's own width instead. The order is also what an end fit relies on — the
    /// first logical character is the rightmost glyph, so the logical tail it gives up is the
    /// visual left end.
    #[test]
    fn a_right_to_left_run_is_laid_out_from_its_right_end() {
        let mut fonts = Fonts::new();
        if !fonts.has_fonts() {
            return;
        }
        let text = "مكتبة";
        let width = fonts.measure(text, 14.0, Face::UiRegular);
        let buffer = fonts.buffer(text, 14.0, Face::UiRegular, false);
        let mut glyphs = Vec::new();
        for run in buffer.layout_runs() {
            assert!(run.rtl, "the paragraph's direction is right to left");
            glyphs.extend(run.glyphs.iter().map(|glyph| (glyph.start, glyph.x, glyph.w)));
        }
        assert!(!glyphs.is_empty());
        assert!(
            glyphs.iter().all(|(_, x, _)| x.is_finite()),
            "a right-to-left glyph was laid out at a non-finite x"
        );
        let first = glyphs
            .iter()
            .find(|(start, ..)| *start == 0)
            .expect("the first character");
        let rightmost = glyphs
            .iter()
            .map(|(_, x, _)| *x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (first.1 - rightmost).abs() < 0.01,
            "the first character stands at {:.2}, the rightmost glyph at {:.2}",
            first.1,
            rightmost
        );
        assert!(
            glyphs.iter().all(|(_, x, w)| *x >= -0.01 && x + w <= width + 0.5),
            "a glyph escaped the run's own width {width:.2}"
        );
    }

    /// Whether the host has a face at NORMAL weight that can draw `ch`.
    ///
    /// The test asks the database the same question [`fallback_spans`] is built on — "is there a
    /// face for this character at the weight the script lists actually publish" — instead of naming
    /// Noto, so a host with a different set of script faces still has a check rather than a copy of
    /// this machine's `fc-list`.
    fn has_normal_cover(fonts: &mut Fonts, ch: char) -> bool {
        let ids: Vec<fontdb::ID> = fonts
            .font_system
            .db()
            .faces()
            .filter(|face| face.weight == Weight::NORMAL)
            .map(|face| face.id)
            .collect();
        ids.into_iter().any(|id| {
            fonts
                .font_system
                .get_font(id)
                .is_some_and(|font| font.rustybuzz().glyph_index(ch).is_some())
        })
    }

    /// Whether the chosen frame face can draw `ch` itself, without fallback.
    fn has_main_cover(fonts: &mut Fonts, ch: char) -> bool {
        fonts
            .main_id
            .and_then(|id| fonts.font_system.get_font(id))
            .is_some_and(|font| font.rustybuzz().glyph_index(ch).is_some())
    }

    /// A script the frame's face has no glyph for is drawn by the host's own face — and by a face at
    /// NORMAL weight, not by whatever broad font happens to sit at the frame's exact weight.
    ///
    /// This is the regression test for the weight split in [`fallback_spans`]: cosmic-text 0.14's
    /// fallback iterator only offers faces whose weight equals the requested one, so at the frame's
    /// MEDIUM the script lists ("Noto Sans Arabic", "Noto Sans CJK SC", "DejaVu Sans") were all
    /// skipped and the line landed on the host's last-resort weight-500 face — Code2000 on this
    /// machine, a random weight-500 face elsewhere. Latin, Cyrillic and Greek must stay in the
    /// frame's face: the split must not move a character it can already draw.
    #[test]
    fn a_script_the_frame_face_cannot_draw_gets_the_hosts_script_face() {
        let mut fonts = Fonts::new();
        let main = fonts.family.unwrap_or("").to_string();
        for (script, text) in [
            ("CJK", "日本語"),
            ("Arabic", "مرحبا"),
            ("Devanagari", "हिन्दी"),
            ("Thai", "ไทย"),
            ("Hebrew", "שלום"),
        ] {
            let first = text.chars().next().unwrap();
            let main_has_cover = has_main_cover(&mut fonts, first);
            if !main_has_cover && !has_normal_cover(&mut fonts, first) {
                // A host with no face for the script has nothing to fall back to; the check that
                // matters is the one where the host does have it.
                eprintln!("[fonts] {script}: the host has no NORMAL-weight face; skipped");
                continue;
            }
            let glyphs = shaped_glyphs(&mut fonts, text);
            assert!(!glyphs.is_empty(), "{script}: nothing was shaped");
            assert!(
                glyphs.iter().all(|(id, _, _)| *id != 0),
                "{script} shaped .notdef: {glyphs:?}"
            );
            eprintln!(
                "[fonts] {script}: {} glyphs, face `{}` at {:?}",
                glyphs.len(),
                glyphs[0].1,
                glyphs[0].2
            );
            if main_has_cover {
                // Arial, for example, can draw Arabic itself; that is not a fallback failure.
                assert_eq!(glyphs[0].1, main, "{script} left the frame's own face");
                continue;
            }
            assert_eq!(
                glyphs[0].2,
                Weight::NORMAL,
                "{script} did not land on a NORMAL-weight face: {glyphs:?}"
            );
            assert_ne!(glyphs[0].1, main, "{script} stayed in the frame's own face");
        }
        for text in ["Hello", "Привет", "Ελληνικά"] {
            let glyphs = shaped_glyphs(&mut fonts, text);
            assert!(
                glyphs.iter().all(|(id, family, _)| *id != 0 && *family == main),
                "{text:?} left the frame face: {glyphs:?}"
            );
        }
    }

    /// The database build is the half of startup the fallback work must not slow down, and its face
    /// count is the evidence that the host's fonts are in it at all. The number is printed on every
    /// run: a regression then has a measurement in the log instead of a feeling.
    #[test]
    fn the_font_database_is_the_hosts_and_starts_in_time() {
        let start = std::time::Instant::now();
        let system = Fonts::system();
        let elapsed = start.elapsed();
        let faces = system.db().faces().count();
        eprintln!("[fonts] Fonts::system(): {elapsed:?}, {faces} faces");
        assert!(
            faces > 3,
            "the database holds the explicit sources alone: {faces} faces"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "the system font database took {elapsed:?}"
        );
    }

    /// The bold run's coverage gamma rides in the glyph vertex; an ordinary run leaves it zero so
    /// the shader keeps the frame's uniform. One channel, one draw call, no moved box.
    #[test]
    fn a_bold_run_carries_its_own_gamma() {
        let mut fonts = Fonts::new();
        if !fonts.has_fonts() {
            return;
        }
        let mut list = DrawList::new();
        list.set_scale(1.0);
        fonts.layout_line_weighted(&mut list, "A", 0.0, 20.0, 19.0, Face::UiRegular, [1.0; 4], true);
        assert!(list
            .vertices
            .iter()
            .any(|vertex| (vertex.params[0] - BOLD_GAMMA).abs() < 1e-6));
        let mut plain = DrawList::new();
        plain.set_scale(1.0);
        fonts.layout_line(&mut plain, "A", 0.0, 20.0, 19.0, Face::UiRegular, [1.0; 4]);
        assert!(plain.vertices.iter().all(|vertex| vertex.params[0] == 0.0));
    }

    #[test]
    fn fitting_candidates_do_not_thrash_the_shaped_cache() {
        let mut fonts = Fonts::new();
        if !fonts.has_fonts() {
            return;
        }
        let _ = fonts.measure("keep", 14.0, Face::UiRegular);
        let before = fonts.shaped.len();
        for width in (40..220).step_by(3) {
            let fitted: String = fonts.fit(
                "a title long enough to need several binary-search candidates",
                14.0,
                width as f32,
                Face::UiRegular,
            );
            assert!(fitted.chars().count() <= 64);
        }
        assert_eq!(
            fonts.shaped.len(),
            before,
            "fit candidates must not insert into the persistent shaped cache"
        );
    }
}
