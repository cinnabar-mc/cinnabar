# Particle tint and cutout coverage

The pack pinned by `assets/vanilla-source.json` documents particle materials in
`metadata/doc_modules/particles.json`, under Materials. `particles_alpha` draws
colored sprite pixels opaquely and uses sprite alpha for cutout coverage.
`particles_blend` and `particles_add` use tint alpha for their respective blend
modes.

The pinned `particles/redstone_wire_dust.json` and `particles/explosion_level.json`
both author RGB tint gradients with alpha zero and use `particles_alpha`. These
are valid visible effects: the draw-list builder must not discard them because
their tint alpha is zero. It publishes opaque tint alpha for this material while
retaining RGB, billboard geometry, lifetime and the sprite alpha-test flag. The
shader continues to discard transparent sprite texels. Blended and additive
materials retain their authored tint alpha, including fully transparent particles.

This rule applies equally to named particle requests and legacy level events;
it does not depend on a server resource pack or an effect-name exception.

Synthetic regressions cover fixed and gradient colors, zero and partial alpha,
initial bursts with immediate emitter expiry, and particle retirement. The
optional `CINNABAR_CUTOUT_PARTICLE_FIXTURE` test accepts an absolute path to a local
effect definition and verifies named spawning through the draw list. The pinned
redstone dust and explosion definitions pass that check. Matched in-game frames
for redstone trails/rings and white cloud particles remain required; simulation
and draw-list checks do not qualify their complete appearance or motion.

## Pack-declared materials

Every pack's `materials/particles.material` merges, lowest pack first, over the
stock declarations in `crates/particles/src/material.rs`:

| Rule | Effect |
| --- | --- |
| `name:parent` | Splits at the last `:`, so `foo:bar:particles_add` declares `foo:bar`. |
| Same name in a higher pack | Its parent and fields win and the lower pack's other fields stay. |
| Names in different packs | Match up to the first `:`, so merging a higher pack's file collapses a lower pack's `foo:bar` and `foo:baz` into one declaration. |
| Same list in a higher pack | Replaces entries by position; a longer lower list keeps its tail. |
| `states` | Replaces the inherited list. |
| `+states`, `-states` | Add to, then remove from, the inherited list when there is no plain list. |
| File without `"version": "1.0.0"` in its only key, `materials` | Legacy: declarations sit at the root, and plain lists only add. |
| Cycle or undeclared parent | The declaration is ignored. |

`Blending` selects blending, with `blendSrc` and `blendDst` as its colour factors.
Bedrock alpha-tests every particle without it, whatever the material defines, so
`particles_opaque` follows the same cutout rule as `particles_alpha`. A name nobody
declares is classified by its text.

Bedrock blends particles with these factor pairs only:

| `blendSrc` | `blendDst` |
| --- | --- |
| `One` | `Zero`, `One` or `OneMinusSrcAlpha` |
| `SourceAlpha` | `One` or `OneMinusSrcAlpha` |
| `DestColor` | `Zero` or `SourceColor` |
| `OneMinusDestColor` | `OneMinusSrcColor` |

A material with any other pair draws as a cutout.

Only cutouts discard pixels, where the sprite's alpha is below 0.5. Blended pixels are kept
at zero alpha, because every pair without `SourceAlpha` still shows their colour.

Shader packs draw the cutout, alpha-blended and additive lists. Runs with any other
factors always draw natively, after the pack's frame.

Incomplete:

- No retail side-by-side comparison covers any of these rules.
- `+name:parent` declarations are ignored.
- `DisableCulling` is ignored: every particle draws double-sided, while Bedrock draws
  one side of a material without it.
- The cutout fallback for other factor pairs is provisional. Bedrock also draws those
  particles unblended, but in its translucent pass and without writing depth.
- Particles blend in the scene's linear view, while Bedrock blends gamma-encoded colour.
  `DestColor`/`SourceColor` and `OneMinusDestColor`/`OneMinusSrcColor` show it most, coming
  out darker or brighter than retail. Particles need an encoded pass like the one actors use.
