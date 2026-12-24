# View-bobbing preference and the hand rig

The vanilla hand renderer assigns `variable.bob_animation`.
Cinnabar's authored player animations consume that Molang variable separately
from the camera's bob transform. Disabling only the camera transform leaves the
hand's authored movement running.

The local-player feed therefore carries the camera settings authority's
view-bobbing preference into the actor animation context. Remote actors keep
the default context. The engine variable is set before pack scripts execute;
attachables inherit the evaluated owner's variables through their existing
inheritance path. Attack and equip drivers remain independent of the bob gate.

The regression fixture compiles an independently authored hand animation and
toggles the preference during movement, then verifies an attack still animates
with bobbing disabled. No native source or artwork is copied into the fixture.

## Bedrock hand motion

Bedrock 1.12 and Latest Bedrock share these rules; Java 1.7 mode has
[its own](java-1-7-animations.md#java-17-animation-rules). The hand stack is hurt tilt, walk
bob, airborne tilt, then sway, and View Bobbing Off stops the last three.

| Motion | Rule |
| --- | --- |
| Sway | Each frame of `dt` seconds, at most 0.2: `turn = clamp(0.8·turn + 0.2·Δlook/dt, ±50)` degrees a second, with the yaw change taking the short way round. Then in steps `h` of at most 1/120 s: `v += (90·turn - 900·x - 42·v)·h`, `x += v·h`. The hand turns `Rx(x.pitch)`, then `Ry(x.yaw)`, so a steady turn settles at a tenth of its speed, up to 5°. |
| Airborne tilt | `Rx(tilt)`, where `tilt` eases toward `15°·atan(-0.2·vy)` in the air and zero on the ground, when dead or while riding: 80% a tick in Bedrock 1.12 (and Java 1.7), 40% in Latest Bedrock. |

Easing the tilt to zero while riding, whatever the vertical speed, is Cinnabar's own rule.
Bedrock 1.12 also tilts the world camera while airborne; keeping that view level is an accepted
deviation.

`render-model::hand_sway` owns the spring. A relocated camera restarts from its new heading, so
teleports and beds do not swing the hand. A same-scenario retail capture is outstanding.
