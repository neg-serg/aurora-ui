// SPDX-License-Identifier: MPL-2.0
//! The frame's value and the backend's contract.
//!
//! `scene` is the CPU-side [`DrawList`](scene::DrawList): one vertex format, batched ranges,
//! scissors, the atlas and the sleeve layers — a whole frame as data, in logical units already
//! snapped to the device grid. `render` is the [`Renderer`](render::Renderer) trait: resize, submit,
//! capabilities, the frame uniforms and the two textures the CPU builds beside the list.
//!
//! This crate has **no dependencies on purpose**. A host backend — native, mobile, web-based or
//! headless — implements the trait and sees nothing else: no application model, UI document system,
//! media client or font stack. A host may re-export both modules without changing their types,
//! while the boundary remains a Cargo fact.

pub mod render;
pub mod scene;
