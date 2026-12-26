# Shader-pack loading and configuration

`PackSource` loads text and bounded binary assets from a folder, ZIP archive or memory.
`ShaderPack` discovers options, dimension mappings and shader programs, and parses
`shaders.properties` under a caller-supplied `Environment` and option values, typing
program enable rules, buffer sizes, flips, scales, custom texture bindings, custom images
and custom uniform and variable definitions; other keys stay as raw entries.
`CustomUniforms` evaluates the custom uniform and variable expressions each frame as Iris
does (types, built-in functions, `smooth` state). `option_menu` models Iris's option
screens and profiles and reads and writes Iris option files.

`ShaderPack::translate` turns a folder's programs into validated naga modules: Iris-style
includes and option overrides, pp-rs preprocessing, a compatibility-profile to GLSL 4.50
rewrite, then naga's GLSL frontend and validator. Each program carries a
`ProgramReflection` describing the bindings a render host supplies, or diagnostics located
in the pack's own files.

Java world identities come from the pinned Bedrock→Java mappings (`assets`): `IdMaps`
reads `block.properties`, `item.properties` and `entity.properties` (Iris's legacy block
ids when a pack has no block.properties) and resolves them for Bedrock block states,
entities and items; `BiomeUniforms` and the `BIOME_*`/`CAT_*`/`PPT_*` macros describe Java
biomes; `sky_fog` and `BiomeColors` give Java's sky and fog colours.

Every client build includes the experimental shader-pack renderer. Shaders start Off;
pack loading and GPU pipeline creation wait until a pack is selected. The
[rendering ledger](../../docs/evidence/gates/rendering.toml) lists the remaining gaps.

The client runs `shaderpack-worker` (`crates/shaderpack-worker`) beside the core as a
disposable CPU compiler process; `make play` and every package build it. It is separate from
`assetc`, so shader-pack changes leave carrier fingerprints unchanged. The compiler limits
live Rust heap storage, CPU time, elapsed time and result size. The client kills and
reaps a cancelled or expired compiler, and reports a crashed compiler as a pack load
failure. GPU pipelines are built on the client's load thread after CPU translation.
On iOS, `Running` uses an owned compiler thread instead. It checks cancellation,
elapsed time and the live process heap cooperatively, and enforces the same result-size cap.
A running parser or blocking file operation must return before cancellation finishes;
a compiler crash can terminate the app. The IPA installs `BudgetAllocator` for heap accounting.
`ShaderPack::translate` remains an in-process API for trusted fixtures and tools.

```sh
cargo test --locked -p shaderpack -p shaderpack-worker
```
