# Aurora UI

A small document-driven UI toolkit extracted from the Aurora player. XML markup plus a binding
becomes a retained tree; layout, text shaping, hit testing and rendering turn that tree into a
backend-independent `DrawList`.

The repository is a workspace of three crates:

| crate | responsibility |
|---|---|
| [`ui`](ui/) | markup, tree building, taffy layout, text, input dispatch, themes and rendering |
| [`scene`](scene/) | `DrawList`, vertices, batches, atlases and the renderer contract |
| [`canvas`](canvas/) | the small drawing vocabulary shared by documents and plugins |

The toolkit knows nothing about music, MPD, files, albums or Aurora's settings. Images are opaque
keys supplied by the host. It opens no window and contains no GPU backend: a host submits the
resulting `DrawList` through its own renderer.

## Try it

```sh
cargo run -p ui --example standalone
```

For a pure-Rust text rasteriser without system FreeType and fontconfig:

```sh
cargo run -p ui --no-default-features --example standalone
```

The example builds a document, lays it out, reports the missing image key and prints the generated
vertex batches. It needs neither a daemon nor a window.

As a Git dependency:

```toml
[dependencies]
ui = { git = "https://github.com/neg-serg/aurora-ui" }
```

The API is pre-1.0 and may change. Pin a revision for reproducible builds.

## Screenshots

These are 1600×900 frames of the Aurora desktop player drawn through this toolkit, using a
synthetic demo library with generated cover art and artist portraits. The application's screens and
player code are **not** part of this repository.

| Queue | Browse |
|---|---|
| ![Queue screen](docs/screenshots/queue.png) | ![Browse screen](docs/screenshots/browse.png) |
| Search | Settings |
| ![Search screen](docs/screenshots/search.png) | ![Settings screen](docs/screenshots/settings.png) |

## Scope

This is deliberately not a general-purpose GUI framework. The current contract assumes one window,
one font stack and one theme per frame. It has no accessibility tree, input-method protocol, text
selection, platform widget set or built-in windowing backend. See [`ui/README.md`](ui/README.md) for
the document pipeline and the exact crate boundary.

## License and contributions

Source code and the demo screenshots are available under **MPL-2.0**, without the Exhibit B
"Incompatible With Secondary Licenses" notice. See [`LICENSE`](LICENSE).

Contributions are accepted under MPL-2.0 with the Developer Certificate of Origin 1.1; there is no
copyright assignment or CLA. Use `git commit --signoff` and read [`CONTRIBUTING.md`](CONTRIBUTING.md).
The MPL license does not grant rights to Aurora names, trademarks or logos.
