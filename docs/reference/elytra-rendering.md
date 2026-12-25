# Elytra rendering

Vanilla rules for the pinned Bedrock resource pack:

| State | Rule |
| --- | --- |
| Equipment | Worn in the chest slot; draw `geometry.elytra` from `models/mobs.json`. Hide the chest skin layer. |
| Texture | Use `textures/models/armor/elytra`; a player cape image replaces the base image. |
| Material | Vanilla `elytra` and `elytra_glint` derive `entity_alphatest` (`materials/entity.material`): alpha-tested and double-sided. Each pack material group keeps its own resolved settings. |
| Enchanted | Use the actor glint image and animated foil shading over the base texture. |
| Perspective | Draw on visible player bodies in third person and on other players. First person omits the worn body. |
| UI player | The HUD paper doll and inventory player draw the actor itself, so they show the same wings, poses and cape image. |
| Cape | Worn wings hide the player's cape. |
| Broken | Worn wings keep the ordinary texture; only the item's sprite changes. |
| Standing and walking | Follow the body bone with folded wings from `animation.elytra.default`. |
| Sneaking and sleeping | Use the corresponding authored wing positions, rotations and scales. |
| Gliding | Use `animation.elytra.gliding`; descending velocity changes wing spread and pitch. Easing holds other players' velocity at zero, so their wings stay spread. |
| Gliding body | Pitch eases in over ten gliding ticks, which only the local player counts, so other players glide nearly upright. |
| Swimming | Use `animation.elytra.swimming`; wing pitch follows the owner's swim blend. |
| Transitions | Evaluate `controller.animation.elytra.default`, including one ordered transition per frame and 0.1-second shortest-path blends. Both states sample current queries; an interrupted blend starts again from the outgoing state. |

Geometry, textures and animations load from runtime carriers. The compiler retains
this legacy model without admitting obsolete humanoid models. Worn and held
attachables keep separate controller state and share the owner's movement queries. UI players
evaluate the wings on their own clock, against the captured UI pose. Menu paper dolls pose no
captured actor and draw no wings; whether native draws worn items there is unverified.

Regression tests cover legacy model admission, chest draw and texture selection,
folded/gliding poses, cape replacement and enchanted material selection, in the world and on UI
players. Neither has a version-matched retail comparison.
