// SPDX-License-Identifier: MPL-2.0
//! The procedural shaders a document may paint under a node.
//!
//! A shader a document names is not a file it can point at: it is a *mode* of a fragment stage the
//! build already embeds. That is the whole contract — markup says `shader="plasma"`, the renderer
//! emits an effect quad with the mode's number, and a skin cannot load code the binary does not
//! have. The table is the one place a name and a number meet, because the display list carries the
//! number and the document carries the name.
//!
//! # Adding a shader
//!
//! A shader of your own is a build-time thing, not a file drop:
//!
//! 1. implement the shader and its pipeline in the host's renderer;
//! 2. add any new draw primitive or shader kind to `scene`;
//! 3. name it below, with the mode the stage branches on and its default scale.
//!
//! The toolkit records the request; the host's renderer owns the platform-specific shader build.
//!
//! A *mode* is cheaper than a new shader: a node that wants a different field usually wants a
//! different number, not a different program.

/// The numbers a pass is drawn with (`v_params.x`), written down once.
///
/// They are wire values, the same contract [`scene::Kind::wire`] is: a mode that leaves the table
/// leaves its number retired, and a new mode takes a fresh one, so nothing is ever renumbered — a
/// document or a plugin that spells a number keeps meaning what it meant.
///
/// The shaders cannot import this file, so `shaders/bg.frag` (and the browser copy generated from
/// it) and `raster/src/effect.wgsl` (the phone) repeat the numbers as `MODE_*` constants, and
/// `tests/shader_modes.rs` in the host is what keeps the three lists one list.
pub mod modes {
    /// The ground colour and nothing else.
    pub const FLAT: u8 = 0;
    /// The log-polar tunnel.
    pub const TUNNEL: u8 = 1;
    /// The warped, folded plasma.
    pub const PLASMA: u8 = 2;
    /// The seven-segment readout; it draws the node's number, not a field.
    pub const VFD: u8 = 3;
    /// The vote's mark, composed by the runtime rather than named by a document.
    pub const HEART: u8 = 4;
    // 5 was `water`, the pass the four sea palettes painted. It retired with the pass and the
    // number stays out of circulation: `tests/shader_modes.rs` refuses to see it in the table.
    /// The first family mark: `canvas::Mark::mode()` is this plus the mark's index.
    pub const MARK_BASE: u8 = 6;
    /// The last family mark, one per `canvas::Mark`.
    pub const MARK_LAST: u8 = MARK_BASE + canvas::MARK_COUNT - 1;
    /// One past the last number in use: the first number a new mode may take.
    pub const NEXT_FREE: u8 = MARK_LAST + 1;
}

/// One pass a document can ask for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shader {
    /// The mode the fragment stage branches on (`v_params.x`): a [`modes`] constant.
    pub mode: u8,
    // A mode that draws *data* reads the node's own number instead of `scale`: the markup says
    // `shader-arg="row.index"` and the renderer puts it in the same slot, because a pass has one
    // number and every other mode uses it for its frequency.
    /// The effect's own frequency knob: cell size for plasma, depth step for the tunnel.
    pub scale: f32,
    /// How much of the plate the effect covers: 1 is opaque, 0 is the ground colour underneath.
    pub intensity: f32,
}

impl Shader {
    /// The table's default: the plasma field at its own tuning.
    pub const PLASMA: Shader = Shader {
        mode: modes::PLASMA,
        scale: 1.6,
        intensity: 1.0,
    };

    /// `flat` — the ground colour. A stack's first pass is usually this, so a second field has a
    /// colour under it instead of whatever the node's surface happened to be.
    pub const NONE: Shader = Shader {
        mode: modes::FLAT,
        scale: 1.0,
        intensity: 1.0,
    };

    /// The name a document knows this pass by — the dump's word for it, not a second table: the
    /// mode number is the identity here, and [`NAMES`] is the one place a name is attached to one.
    pub fn name(self) -> &'static str {
        NAMES
            .iter()
            .find(|(_, known)| known.mode == self.mode)
            .map(|(name, _)| *name)
            .unwrap_or("unknown")
    }
}

/// Every name markup may use, in the order a settings row would step them.
pub const NAMES: &[(&str, Shader)] = &[
    ("flat", Shader::NONE),
    (
        "tunnel",
        Shader {
            mode: modes::TUNNEL,
            scale: 1.0,
            intensity: 1.0,
        },
    ),
    ("plasma", Shader::PLASMA),
    (
        // The readout: seven-segment digits, the display of a 1980s hi-fi, with no housing under
        // them — an indicator here is virtual, ink and bloom only, and its ink is the frame's
        // accent, so the digits wear the sleeve's hue like everything else decorative. It draws the
        // node's own number (`shader-arg`) instead of a field, and zero draws nothing.
        "vfd",
        Shader {
            mode: modes::VFD,
            scale: 0.0,
            intensity: 1.0,
        },
    ),
];

/// Resolve one name, case-insensitively (`Plasma` and `plasma` are one shader — a document is not
/// the place to be strict about case, and the token tables are all lowercase anyway).
pub fn named(name: &str) -> Option<Shader> {
    let name = name.trim();
    NAMES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, shader)| *shader)
}

/// Parse `name` into a pass, or say what the names are. The message is the one a document author
/// reads from `ui::panes::…::build`, so it lists the vocabulary instead of saying "unknown".
pub fn parse(name: &str) -> Result<Shader, String> {
    named(name).ok_or_else(|| {
        let names: Vec<&str> = NAMES.iter().map(|(known, _)| *known).collect();
        format!(
            "`shader=\"{}\"` is not a shader this build has; the names are {}",
            name.trim(),
            names.join(", ")
        )
    })
}

/// The passes one node may paint, in the order its markup named them. Four is the ceiling: a
/// deeper stack is four full-plate passes of a fragment program for one node, and a document that
/// wants that wants a different picture rather than more layers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stack {
    passes: [Shader; Stack::CAP],
    len: u8,
}

impl Default for Stack {
    fn default() -> Self {
        Stack {
            passes: [Shader::NONE; Stack::CAP],
            len: 0,
        }
    }
}

impl Stack {
    pub const CAP: usize = 4;

    pub fn push(&mut self, shader: Shader) -> bool {
        if self.len as usize >= Self::CAP {
            return false;
        }
        self.passes[self.len as usize] = shader;
        self.len += 1;
        true
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// The passes, oldest first: painted in this order, each one over the last.
    pub fn iter(&self) -> impl Iterator<Item = &Shader> {
        self.passes[..self.len as usize].iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_resolves_and_an_unknown_one_says_the_vocabulary() {
        for (name, shader) in NAMES {
            assert_eq!(named(name), Some(*shader), "{name}");
        }
        assert_eq!(named(" Plasma "), Some(Shader::PLASMA));
        let message = parse("waterfall").expect_err("not a shader");
        assert!(message.contains("plasma, tunnel") || message.contains("flat, tunnel, plasma"));
        assert!(message.contains("waterfall"));
    }

    #[test]
    fn a_stack_paints_in_order_and_stops_at_four() {
        let mut stack = Stack::default();
        assert!(stack.is_empty());
        assert!(stack.push(Shader::NONE));
        assert!(stack.push(Shader::PLASMA));
        let modes: Vec<u8> = stack.iter().map(|shader| shader.mode).collect();
        assert_eq!(modes, [modes::FLAT, modes::PLASMA]);
        for _ in 0..(Stack::CAP - 2) {
            assert!(stack.push(Shader::NONE));
        }
        assert!(!stack.push(Shader::NONE), "a fifth pass is refused");
        assert_eq!(stack.len(), Stack::CAP);
    }

    #[test]
    fn the_wire_numbers_are_permanent_and_only_a_new_mode_takes_a_fresh_one() {
        // The four fields a document may name, in the order the settings row steps them. A retired
        // mode keeps its number out of circulation — `water` was 5 — and no field may stray into
        // the family-mark block: the shaders repeat these numbers and `tests/shader_modes.rs` in
        // the host is what proves the three lists agree.
        let numbers: Vec<u8> = NAMES.iter().map(|(_, shader)| shader.mode).collect();
        assert_eq!(numbers, [modes::FLAT, modes::TUNNEL, modes::PLASMA, modes::VFD]);
        assert!(numbers.iter().all(|mode| *mode < modes::MARK_BASE));
        assert!(!numbers.contains(&5), "the retired water number is reused");
        assert_eq!(modes::NEXT_FREE, modes::MARK_LAST + 1);
        assert_eq!(modes::MARK_LAST, modes::MARK_BASE + canvas::MARK_COUNT - 1);
        // The mark block is `canvas`'s to number: the first and last marks land on its ends.
        assert_eq!(canvas::Mark::Bright.mode(), f32::from(modes::MARK_BASE));
        assert_eq!(canvas::Mark::Music.mode(), f32::from(modes::MARK_LAST));
    }
}
