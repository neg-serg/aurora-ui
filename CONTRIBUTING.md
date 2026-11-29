# Contributing

## License and origin

Contributions are accepted under **Mozilla Public License 2.0**. You keep copyright in your
contribution. There is no contributor license agreement and no copyright assignment.

Every commit must carry a `Signed-off-by:` trailer certifying the Developer Certificate of Origin
1.1 in [`DCO`](DCO):

```sh
git commit --signoff
```

Use your real name and an email address you are entitled to use for the contribution. The sign-off
and the public commit record are retained as part of the project history.

DCO is not a relicensing grant: a later license change affecting your contribution may still require
your permission.

## Before sending a change

```sh
python3 tools/check-boundary.py
cargo fmt --all -- --check
cargo test --workspace --no-default-features
cargo run -p ui --no-default-features --example standalone
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --no-default-features
```

On a system with FreeType and fontconfig development files, also run:

```sh
cargo test --workspace
```

Keep the dependency boundary intact: `canvas` and `scene` have no local dependencies; `ui` may depend
on those two crates and the engines already listed in `ui/Cargo.toml`, but not on an application,
window system, GPU backend or plugin runtime.

Do not include personal media libraries, third-party album artwork, credentials or private host
configuration in tests, examples or screenshots.
