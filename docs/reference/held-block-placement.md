# Held block placement

These are the Bedrock held-use rules for the matched client version. The hold tracks
successful destinations, an optional placement line, and the initial world click.
The ordinary cube path follows this table; specialized block placement and prediction
remain subject to each item's placement rules.

| Vanilla rules | Behaviour |
| --- | --- |
| First press | Attempt the fresh clicked block and face immediately. Start a new hold with no previous success or line. |
| Evaluation order | A press uses the current frame pick immediately. Held repeats evaluate every accumulated frame pick in order before movement, then consume that buffer once. Catch-up movement ticks do not manufacture more picks. Velocity, resolved motion, sneaking, player position and the collision box come from the previous tick's end state; movement sees admitted placement predictions immediately. |
| Stored-hit refresh | Reclip a stored block hit only as far as its original intercept. A miss uses the full saved ray. Trim the refreshed result against the pre-tick eye using float block-centre or actor-point distance; if it misses, preserve the original block result or a still-live original actor result. Ordinary and liquid-aware observations retain their own availability; a missing ordinary query does not discard a valid liquid result. A retained actor bounds the refreshed segment at its current base-box surface, including the exit face when the saved ray starts inside it. |
| Repeats | Refresh the stored frame picks before simulation. An attempt is due only when elapsed time is strictly greater than the repeat delay; this is not a fixed tick count. |
| Slow delay | 300 ms while sneaking, interacting with a block, or placing before a line has been established. At 20 Hz and an exactly aligned timestamp, the first due opportunity is tick 7. |
| Ordinary delay | 200 ms while still. While moving, truncate `min(900 / speed, 180)` milliseconds, where speed is the length of the actual post-tick movement delta multiplied by 20. Every noncreative mode has a 100 ms minimum. |
| Timing after attempts | Failed attempts retain the previous success time; another stored frame pick may retry in the same tick if the deadline remains due. Successful moving repeats advance the scheduled time, limited to 180 ms of catch-up; stationary success records the current time. |
| Direction before a line | After a successful placement, actor velocity with squared length greater than 0.01 chooses the largest absolute movement axis; ties choose Z. Without sneaking, use the last successful destination as the support and this axis as the face. |
| Qualifying blocks | The held block must allow the placement intention. Ordinary cubes, stairs, slabs, fences, thin fences/panes, walls and carpet qualify, as do soul sand, mud, barriers and chiseled bookshelves through inherited cube properties; a nonzero block runtime ID alone is insufficient. Custom block placers also control whether this intention is enabled. |
| Acquiring a line | An adjacent attempted destination after a previous success fixes the direction and face while use remains held. An attempt can establish the line even if it fails. A successful attempt at the next destination advances that destination by the fixed direction. |
| Target while lined up | Intersect the fresh pick segment with the next unit block cell. If it intersects, use the preceding cell as support and the locked face. A miss uses the full reach segment, allowing continuation beyond a ledge without seeing the support's side. |
| Unlocked target | A direct block pick wins. On a clear block and actor miss, looking down with normalized direction Y strictly below -0.7 permits a two-block downward support ray. A support hit keeps its click point and uses the horizontal look direction as its face; the larger absolute X/Z component wins, with Z winning ties. Replacement rules choose the clicked cell or its face-adjacent cell. |
| Indirect selection | The outline or highlight uses the downward-hit support block and its selection shape. Ordinary overlay eligibility, spectator restrictions and the outline setting still apply. Mining does not use this indirect hit. A first press can use it. Held refresh rechecks the segment to its downward intercept as an ordinary block ray; a new direct hit uses that hit's face and can repeat. An unchanged indirect fallback remains ineligible for an unlined repeat. A locked line tests the segment to the downward intercept. |
| Sneaking | Retain the fresh picked support, apply the movement-selected face, use the slow delay, and do not establish or advance a placement line. Normal sneaking movement prevents walking beyond a supporting edge. |
| Jumping and towering | There is no grounded-only placement check. Indirect support also works while sneaking or slightly airborne if the downward ray finds support within two blocks. Jumping can clear the player's collision box for a block underneath; upward movement can select the upward face and establish a vertical line. Ray, collision, replacement and item rules still apply. |
| Reach | Mouse: 5.7 blocks; gamepad: 5.6. Touch: 6.7 in survival and 12 in creative. The pick segment continues to limit a locked line; there is no second centre-distance filter on the selected support. |
| Click position | A fresh hit keeps its world intercept relative to the selected support, even when the support changes. An indirect support hit keeps its downward-ray intercept, including its top-surface height, despite the horizontal placement face. A miss continuation uses zero. Orientation-sensitive blocks keep the first successful world intercept throughout the hold; relative offsets may therefore lie outside the unit cube. |
| Target type changes | A block, actor or ray miss does not reset the hold. An unusable or occluded pick suspends attempts while preserving the successful destination and line. A block interaction disables placement intention until a qualifying placement resumes it. |
| Movement corrections | A same-session correction pauses attempts until fresh movement evidence is available, preserving the successful destination, line and repeat schedule. |
| Selected stack during continuation | Each repeat reads the current selected stack and applies its placement rules. The continuation itself does not reset retained history by comparing stack identity. A refused repeat does not advance the success clock. |
| Hold reset | Release, attack and blocked gameplay input such as a menu stop the hold. Stop reports the last successful destination; a new press starts fresh. Blocked gameplay also cancels deferred presses. |

Cinnabar retains complete frame observations in arrival order and consumes them at the
simulation boundary. Each observation checks the unchanged repeat deadline, so a failed
attempt leaves the next observation eligible. Empty hands, hoes and pickaxes send due crop
attempts even when the client predicts no local effect, leaving server-owned harvesting
available. Other unpredicted item-specific uses remain suspended until their successful-use
timing is modeled. Bucket repeat eligibility remains incomplete. The same item
category clocks apply to placement and air use, on the same upcoming simulation tick; a refused send cannot start a placement cooldown. Consuming the final item leaves no item on which to start a new timer.

Cinnabar provisionally preserves the successful destination, locked direction/face,
first intercept and repeat schedule across slot or item changes. Unconfirmed selection
pauses attempts and retains deferred presses. Whether native selection callbacks reset
that history or timing remains incomplete; see `gameplay-held-block-placement` in
[the gameplay ledger](../evidence/gates/gameplay.toml).

The delay is measured in milliseconds rather than counted ticks. For example, a
100 ms threshold becomes eligible on the third exactly aligned 50 ms opportunity,
and a 200 ms threshold on the fifth. Actual opportunities depend on simulation timing.

| Outbound rules | Behaviour |
| --- | --- |
| Placement transaction | Every attempted use sends a standalone item-use inventory transaction with action `Place`. Building is not a `PlayerAuthInput` destruction block action. |
| Trigger | The first press uses `PlayerInput`; held repeats use `SimulationTick`. |
| Target evidence | Send the selected support position, face, support runtime ID before prediction, current network player position, and relative click position. |
| Prediction | Report success only when local use succeeds; otherwise report failure. The client cooldown flag is off. |
| First successful use | Send `StartItemUseOn` with the support, calculated destination and face before the swing and transaction. Held repeats do not send another start action. |
| Stopping | Send `StopItemUseOn` with the last successful destination, zero result position and face zero. |
| Survival inventory | Include the selected inventory-slot delta. A nonempty decremented stack receives the predicted negative legacy request ID and matching legacy slot record. An emptied stack has request ID zero and no legacy slot record. |
| Server corrections | Nonempty legacy placement uses negative even IDs and authoritative slot/content restatements. `ItemStackResponse` acceptance/rejection applies to registered negative odd item-stack requests; unknown IDs do not alter inventory. |
| Initial air fallback | After a plain block-use press, attempt air use with the remaining selected stack. There is no air fallback when the stack emptied, and block-item holds do not repeat this air use. |
| Creative inventory | Do not decrement the held count or include a count-change delta. |

See [block placement prediction](block-placement-prediction.md) for destination and
local world prediction admission. The table does not close specialized-block or live
server acceptance gates.

## Experimental off-hand use

The [Bedrock 26.70 release notes](https://www.minecraft.net/en-us/article/minecraft--bedrock-edition-26-70-changelog)
describe the swap binding and the separate Offhand Parity experiment. The default keyboard
binding is **F**. A press requests a swap from the server. Without the experiment the
inventory keeps its usual off-hand restrictions.

Cinnabar reads the current level's `offhand_parity` setting at join. The inventory ledger
owns this setting and clears it on a new session. Direct placement in the off-hand slot
accepts ordinary stacks when enabled. Quick-move keeps its normal destination order.

A targeted block or usable main-hand item gets the first chance to consume the press.
For a predicted main-hand miss followed by a viable off-hand placement, Cinnabar sends
both clicks in order. The [ErodiaPE 26.70 handler](https://github.com/ErodiaPE/PocketMine-MP/blob/ee6134115748d494987a228bf000c3f1f22b7c25/src/network/mcpe/handler/InGamePacketHandler.php#L638-L663)
can suppress the second click when the first one succeeds on the same hit. An off-hand
bucket keeps its separate liquid hit while the primary item targets the solid block.
For actor interactions, only an empty main hand without an offer can yield to an
explicit off-hand interaction.

On a fresh air press with a nonempty main hand and no local action, the client
sends its plain click before a usable off-hand item. This preserves menu items
whose behavior only the server knows. Holding Use does not repeat that first
click. If the send queue is full, a retry checks both original stacks.

The off hand stays idle, on the block and in the air, when only the server knows whether the
main-hand item acts on the block, such as an axe on a log, bone meal, a spawn egg or a boat.
The main hand still sends its plain air click. Once a hold has used a block, held off-hand
throws wait for a new press. These priorities are conservative and
await a retail comparison.

The off-hand transaction names slot zero in its own container. The selected hotbar
index stays unchanged. Prediction commits only after transport admission and yields
to a new inventory write. Pending moves cannot start a use from a speculative stack.
A held use retains its hand through release. Retail packet timing and coverage of
item-specific interactions remain open in the gameplay ledger.
