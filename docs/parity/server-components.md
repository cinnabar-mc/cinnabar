# Server components and custom block geometry

## Reference cases for Bedrock 1.26.71

Use the same server registry and resource pack on both clients. Run once with sequential runtime IDs and once with hashed IDs. Save the registry payloads, the pack hash and the client version with each capture. Compare packet bodies, order and tick timing separately from screenshots. Local regression tests cover the cases below. Retail comparisons remain open.

| Case | Expected Cinnabar behavior |
| --- | --- |
| Transformation | Apply scale about SXP/SYP/SZP and then X, Y, Z quarter turns about RXP/RYP/RZP before translating. Pivot and translation values use blocks. Compare the rendered corners, collision and selection boxes. |
| Bone inflation | Set one bone to inflate by one pixel. A cube with an explicit zero keeps its original bounds. Both cubes keep the same UV rectangle. |
| UV lock | Rotate an asymmetric texture on two bones. With a list of bone names, only the named bone locks. A per-face UV dimension of zero omits the face. |
| Culling | Compare adjacent identical states, different permutations, distinct blocks sharing a layer and an opaque cube. Rotate the block and repeat. A later whole-bone rule replaces earlier face rules. |
| Climbing | Start falling, then sneak with each combination of canClimb and canHoldPositionWhileSneaking. Repeat across a permutation change. |
| Liquid detection | Waterlog a block east of a flowing cell. Bit 4 blocks entry on its west side. A lava-only mask leaves the water current unchanged. Liquid storage still comes from the server. |
| Armour | Send a wearable chest item with protection only in minecraft:armor. An explicit minecraft:wearable protection of zero takes precedence. Compare the tooltip and armour bar. |

## Limits

The item registry also retains enchantment slot and value, default dye colour, fire resistance, composting chance, projectile data, record metadata and swing event names. Decoding those values alone does not implement their gameplay, rendering or audio effects. The client does not infer a new equipment slot from an armour texture.

The liquid masks cover directional flow checks. They do not predict fluid placement, touch reactions or clipping. Model compilation still has geometry and pack admission budgets. Built-in models, arbitrary non-cube geometry and sixteen-way visual rotation need separate acceptance cases.

## Registry coverage to check

The reference inputs are Nexly 7cce5f0 and Souhi anticheat 73ad53f. Nexly writes detectionRules with camel-case canContainLiquid and stopsLiquidFromDirection. Souhi also checks snake-case can_contain_liquid. Containment and face blocking are separate properties.

The following Nexly identifiers had no direct text match in non-test Rust sources during the comparison. The common minecraft namespace is omitted. A text match alone does not establish support. Some entries describe server actions and need no client simulation.

| Domain | Identifiers to check |
| --- | --- |
| Item use and damage | chargeable, damage_absorption, durability_sensor, weapon, publisher_on_use_on, kinetic_weapon_kinetic_effect_conditions |
| Block presentation and placement | embedded_visual, flower_pottable, map_color, destruction_particles, connection_rule, support, chest_obstruction |
| Block interactions | breathability, destructible_by_explosion, precipitation_interactions, block_entity, enchantment_power_transmitter, instrument_sound, jukebox_playlist_source, neighbor_change, vibration_properties, loot, movable, tick, entity_fall_on, leashable |
| Redstone | redstone_conductivity, redstone_consumer, redstone_producer |
