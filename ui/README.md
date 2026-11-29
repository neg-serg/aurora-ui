# ui

The toolkit under the player: a document becomes a tree, the tree becomes a frame.

`ui` is the layer over [`scene`](../scene): the markup parser, the builder that
resolves a document's bindings into a tree, the taffy layout, the hit test, the text stack, the
design tokens, and the renderer that turns the tree into a `DrawList`. One document harness spells
the five steps every screen is made of, so a screen is markup plus a binding.

It does not know what the app is. A document names paths (`row.title`, `row.image`), a binding
answers them, and a picture is an **opaque key** with a `ready` flag: the toolkit collects the keys a
visible frame is missing and hands them out, and the app decides what an album or a file is. The
canvas a plugin paints (`Op`, `Layer`, `Heart`, `SEPARATORS`) is [`canvas`](../canvas),
a leaf crate both this toolkit and the plugin contract depend on.

## Run it without the player

```sh
cargo run -p ui --example standalone
```

The example builds a two-row document from markup, measures and lays it out, asks for the one
picture it does not have, paints it with `theme::DEFAULT`, and prints what came out. It names no
model, no daemon and no window:

```
8 node(s), 4 painted, 1 asset(s) wanted
  want album:Artist\u{1f}Two
102 vertex(es) in 2 batch(es)
```

## The contract

```
document (XML) ──► build ──► Tree ──► measure ──► layout ──► render ──► DrawList
                     ▲                                │
                     └──────────── Bind ──────────────┴──► wants (opaque keys)
```

* [`build`](src/build.rs) — markup plus `Bind` into a `Tree`; a misspelt element or token is a
  `BuildProblem` that names the file and the attribute.
* [`tree`](src/tree.rs) — `Node`, `Kind`, `Props`, `Style`, `State`; a picture is `Props::image`
  (`Image { key, ready }`) and one extra asset ask is `Props::want`.
* [`layout`](src/layout.rs) / [`measure`](src/measure.rs) — taffy and the font stack decide the
  rects; every distance in a document is a `GEOM` token or one the binding publishes through
  `Bind::geom` (the app's chrome table), never a bare number.
* [`events`](src/events.rs) — hit test and dispatch over the laid-out tree.
* [`render`](src/render.rs) — the tree into a `DrawList`, through `Look` (the clock, the opacity,
  the image table, the frame's one picture and its meter).
* [`wants`](src/wants.rs) — the pure pass between layout and paint: the keys the visible frame is
  missing, in tree order, deduplicated. The app decodes them; the toolkit never sees an album.
* [`doc`](src/doc.rs) — the harness: parse, build, measure, layout, record, paint.

## The charter, and what holds it

Depends only on `scene`, `canvas`, `cosmic-text` and `taffy` (`freetype-rs` behind a
feature); names no window, GPU, Wayland, `libc` or process crate; knows no MPD, no config, no
settings, no skin, no pane and no catalog — a host installs its words once through
`i18n::install`, and a consumer that installs none gets the literals as written.
`#![forbid(unsafe_code)]`.

That is not only a paragraph — [`tools/check-boundary.py`](../tools/check-boundary.py) checks the
Cargo graph, the SPDX headers and the absence of child-process calls. The CI tests both text
feature sets. A host still checks its own rendered frames; this repository ships no application
screens or pixel fixtures.

## What it is not

A general GUI toolkit and not a widget set for every platform: one window, one font stack, one
palette contract (`theme::Theme` plus `theme::DEFAULT`; a host owns its skins), no accessibility
tree, no input-method protocol, no text selection. Application screens belong to the host, and this
crate ships no pane.

`publish = false`: reuse is a path or git dependency; crates.io publishing is intentionally disabled.
