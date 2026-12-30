# Offline parity checks

Start with the [synthetic scenario](../../crates/parity/fixtures/synthetic.toml).
Run from the repository root with local captures and PNGs.

```sh
cargo run -p parity-cli -- check-retail-stability scenario.toml a.cnbrcap b.cnbrcap
cargo run -p parity-cli -- diff-packets scenario.toml a.cnbrcap b.cnbrcap client.cnbrcap
cargo run -p parity-cli -- decode-rects scenario.toml overlay.png --nodes draws.json
cargo run -p parity-cli -- check-probes scenario.toml panels.png
cargo run -p parity-cli -- verify-witness docs/evidence/witnesses/example_fog_reset_offline.toml
```

- Record the same event first in all three v3 captures. List every packet in order.
  The comparator rounds elapsed time to the nearest tick, with ties rounded up.
  Raw body offsets start at zero. Use `map = []` unless a fixed-width session field
  varies between retail runs. Reuse its name wherever the same value occurs.
- Give each control an opaque RGBA8 colour. Omit `--nodes` to print just the visible
  bounds. For comparisons, export one JSON-UI draw per key in pixel coordinates.
  Supply `dest` when clipped and `clip` when smaller than the viewport. Rectangles
  use `[x, y, width, height]`. Pixel and per-channel tolerances default to zero.
- Colour probes check every pixel. The JSON output shows the sample with the largest
  channel deviation in each region. Failure reports the first out-of-tolerance pixel.
- Witnesses name Rust tests as `file.rs::function`, including any inline modules.
  A `retail_verified` build must match the target game version, optionally followed
  by a numeric build component.
  Pass `--fixture PATH` to check the local fixture digest too. Verification checks
  metadata and references. It does not run the test or close a gap.

Only `Exact` and `Mapped` packet comparisons succeed. Keep captures, images, and
raw packet dumps outside Git.
