# BDS 1.26.51 movement-diff

The inputs and recorded tick prefixes come from [axolotl-stack](https://github.com/cinnabar-mc/axolotl-stack/tree/fe5e48f2398a34da9a08e16caf5745941864f015)
under [MIT](LICENSE-MIT), copyright 2025 Jeremy Ianne. They pair
`tools/movement-diff/corpus.json` with `crates/bds-sweep/testdata/bds-1.26.51-movement-diff.json`.
`synthetic.json` swaps the horizontal axes of a walk on a smaller floor. It is synthetic.
These server traces establish no retail client result.

Set `CINNABAR_MOVEMENT_DIFF_DIR` to an upstream checkout or a directory with both files.
Run `cargo test -p sim --test it movement_diff -- --nocapture`.
The local replay counts unsupported scenarios separately. It covers stone and air, a
fixed heading, jumps and move vectors of length at most one without speed changes or events.
Positions use wire coordinates. Velocity is checked only where recorded.
