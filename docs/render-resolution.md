# Render resolution

Open **Settings > Video > Performance > Render Resolution** to choose the world rendering size,
from 10% to 100% of each output dimension. For example, 50% renders a 1920 × 1080
world at 960 × 540 before upscaling it. Your choice is saved for later sessions.
Video presets preserve it.

Until you choose a value, the default follows your graphics hardware and window size:

| Hardware tier | World pixels to stay near | At 2560 × 1440 | At 3840 × 2160 |
| --- | --- | --- | --- |
| Low | 1920 × 1080 | 75% | 50% |
| Mid | 2560 × 1440 | 100% | 65% |
| High | no limit | 100% | 100% |

It moves in 5% steps, never drops below 50%, uses 100% instead of 95%, and is at
most 75% on Android. Installs from before this default keep 100% (75% on Android).
Reset returns the setting to the automatic value.

## Frame rate and visual detail

In **Settings > Video > Performance**, **Background FPS** limits a visible window
when another app has focus. It defaults to 30 FPS. Choose 1–480 FPS or move the
slider all the way right to remove the extra limit. The regular FPS cap, VSync and
the menu ceiling still apply. A window the system reports as occluded keeps its
20 FPS ceiling. Video presets leave both FPS sliders alone.

**Fast Render** selects one sample per pixel and skips SMAA and motion blur.
Switch it off to restore your saved choices. **Fast Math** uses a small-angle
approximation for interpolated actor poses. Both leave render resolution alone.

In **Graphics**, turning off fog hides **Fog Start** until you turn fog back on.
The selected distance is preserved. **Particles** controls how many spawn
requests are kept. Decreased keeps one in two and Minimal keeps one in eight,
skipping ambient particles and rain splashes. Off clears active particles.
Animation sounds still play, but sounds produced by a particle itself need
that particle to exist.

## Upscaling

**Settings > Video > Performance > Upscaling** chooses how the world is enlarged to the output:

| Choice | Saved value | Work per output pixel |
| --- | --- | --- |
| **Fast** (default) | 2 | One hardware bilinear sample |
| **FSR1** | 0 | FSR1 EASU: 12 gathers and 1 sample |
| **FSR1 + Sharpness** | 1 | EASU, then FSR1 RCAS: 5 more loads in a second pass |

FSR1's cost follows the output size, not the world size, so on high-DPI displays it can cost more
than the smaller world saves. The setting replaced **FSR Sharpness** under the same saved key,
`render_scale_sharpen`; a saved Off (0) or On (1) keeps its FSR1 mode.

Bilinear filtering covers pending or failed FSR pipelines. Upscaling pipelines compile only when
scaling or Dynamic Resolution is enabled; none run at 100%.

## Dynamic Resolution

**Settings > Video > Performance > Dynamic Resolution** is off by default. When on, it lowers
the world resolution while the graphics hardware misses the frame rate, then restores it.
**Render Resolution** is the maximum and is never changed; the lowest value is 50%. At a
Render Resolution of 55% or less there is no lower step, so nothing changes.

- **Target:** the display's refresh rate, or the FPS limit when that is lower.
- **Lowering:** the frame rate is missed, GPU time alone is over the target and CPU time is
  not. It moves through 85, 75, 65, 57 and 50%. A step that does not help is undone.
- **Raising:** one step after 5 seconds in which the measured GPU time leaves room, even if the
  CPU misses the frame rate, or as a trial after 30 seconds without a miss. Failed trials wait
  longer each time, up to 4 minutes.
- **Holding:** menus, loading screens and background windows keep the current size.
- **Not used:** with shader packs, without GPU timing, in the browser client, in
  hidden or fixed-clock developer runs, and when `CINNABAR_RENDER_SCALE` is set.

At 100% it keeps two output-sized UI textures ready (about 17 MB at 1080p, 66 MB at 4K) so
the HUD stays sharp on the first step. The performance report (F3+P) shows the current size
and the maximum.

## What is scaled

Menus, HUD text, crosshairs and inventory previews render at the output's native
resolution. The hand and world-space nametags render with the world, including their
depth tests. Mouse input, picking and aim keep the output's original coordinates
and camera projection. Screenshots and recordings keep native output dimensions
and include the upscaled world and HUD. If native UI composition is unavailable,
the UI draws with the scaled world so Settings remains reachable.

Shader packs receive the scaled view dimensions.
Scaling applies to a single full-window game camera, including HDR views. The
launcher, partial viewports and multiple cameras sharing one output retain their
native rendering size.
