# Far terrain with shader packs

Far terrain is off under every Java shader pack that does not ask for it: nothing is summarised,
cached, uploaded or drawn, and near terrain meshes every loaded column. A pack opts in through
`shaders.properties`:

```properties
cinnabar.farTerrain=true
```

The value goes through the file's `#if` conditionals, so it can follow a pack option. Only `true`
counts. The player's **Far Terrain** setting still decides
whether any is drawn.

## What an opted-in pack gets

- Solid far terrain, then its water, ice and glass, drawn natively after `final` and before
  tonemapping, wherever the pack's geometry left the depth buffer farther.
- The lighting, fog and colours of far terrain without a pack. No pack program shades it, and it
  is in none of the pack's buffers, depth textures or shadow maps.
- `far` stays the render distance. `fogStart` and `fogEnd` reach the far horizon while
  tiles are drawn past the render distance. A pack that fades its terrain into the sky at `far`
  should turn that fade off when it opts in.

An opted-in pack without a complete set of terrain programs shades a copy of the native scene, which then
already includes far terrain.

## Distant Horizons programs

`dh_terrain`, `dh_water` and the other `dh_*` programs do not opt a pack in. They need Distant
Horizons' own projection, depth textures and vertex data, which Cinnabar does not supply, so they
are not loaded and `DISTANT_HORIZONS` stays undefined.
