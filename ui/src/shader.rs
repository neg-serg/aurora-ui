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

/// One pass a document can ask for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shader {
    /// The mode the fragment stage branches on (`v_params.x`).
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
        mode: 2,
        scale: 1.6,
        intensity: 1.0,
    };

    /// `flat` — the ground colour. A stack's first pass is usually this, so a second field has a
    /// colour under it instead of whatever the node's surface happened to be.
    pub const NONE: Shader = Shader {
        mode: 0,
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
            mode: 1,
            scale: 1.0,
            intensity: 1.0,
        },
    ),
    ("plasma", Shader::PLASMA),
    (
        // The water: a surface with a swell, a chop and the caustic net the two throw — the one
        // field in this table that is a *plane* with a slope rather than a volume of noise. Its
        // scale is the sea's frequency knob, and its intensity is how much of the ground the water
        // covers: the skins that wear it ask for less than 1, because a field painted under glass
        // has to leave the ink on top of it the brightest thing in the frame.
        "water",
        Shader {
            mode: 5,
            scale: 1.2,
            intensity: 0.6,
        },
    ),
    (
        // The readout: seven-segment digits, the display of a 1980s hi-fi, with no housing under
        // them — an indicator here is virtual, ink and bloom only, and its ink is the frame's
        // accent, so the digits wear the sleeve's hue like everything else decorative. It draws the
        // node's own number (`shader-arg`) instead of a field, and zero draws nothing.
        "vfd",
        Shader {
            mode: 3,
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
        assert_eq!(modes, [0, 2]);
        for _ in 0..(Stack::CAP - 2) {
            assert!(stack.push(Shader::NONE));
        }
        assert!(!stack.push(Shader::NONE), "a fifth pass is refused");
        assert_eq!(stack.len(), Stack::CAP);
    }
}
